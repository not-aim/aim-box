//! `victory warm`: host pipelines made ahead of a run (`known_pipelines`), in
//! processes of their own: a compiler that crashes or hangs costs one pipeline.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use victory_hle::known_pipelines as known;

/// Pipelines a process makes before another takes its place: the compiler's
/// and the translations' memory goes with it.
const AT_ONCE: usize = 40;
/// A pipeline that takes longer is taken for one the compiler hangs on.
const LONGEST: Duration = Duration::from_secs(180);

/// As the runs count one that takes long.
const SLOW_MS: f64 = 1000.0;

fn folder() -> Result<PathBuf> {
    let cfg = victory_core::Config::load()?;
    Ok(cfg.cache_subdir("shaders")?.with_file_name("pipelines"))
}

pub fn run(jobs: Option<usize>, limit: Option<usize>, again: bool, used: bool, scenes: &[String], these: Option<String>) -> Result<()> {
    let dir = folder()?;
    if let Some(these) = these {
        return make(&dir, &these);
    }
    let began = Instant::now();
    victory_hle::known_pipelines::use_translations(dir.with_file_name("shaders"));
    let fingerprint = known::fingerprint();
    let done_file = dir.join("warm-done.txt");
    let bad_file = dir.join("warm-bad.txt");
    let keys = known::keys(&dir);
    let listed = std::fs::read_to_string(&done_file).unwrap_or_default();
    let mut done: HashSet<&str> = HashSet::new();
    for line in listed.lines() {
        if let Some((of, key)) = line.split_once(' ')
            && of == fingerprint
        {
            done.insert(key);
        }
    }
    let bad = std::fs::read_to_string(&bad_file).unwrap_or_default();
    // Older entries have no adapter, driver or translator identity. Retry them on this host.
    let bad: HashSet<&str> = bad.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        (fields.next()? == fingerprint).then(|| fields.next()).flatten()
    }).collect();
    let early = std::fs::read_to_string(dir.join("early-pipelines.txt")).unwrap_or_default();
    let early: HashSet<&str> = early.lines().collect();
    let mut ranked = HashMap::new();
    let mut use_global = scenes.is_empty();
    let trace_keys = std::env::var_os("NOTAIM_WARM_TRACE").is_some_and(|v| v == "1");
    let keys_by_name: HashSet<_> = keys.iter().map(String::as_str).collect();
    for name in scenes {
        let order = match known::scene_ranks(&dir, name) {
            Ok(keys) => keys,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading PSO scene {name}")),
        };
        let matches = order.iter().filter(|key| keys_by_name.contains(key.as_str())).count();
        if matches == 0 {
            use_global = true;
            println!("scene {name}: no matching history, warming previously used pipelines");
        } else {
            println!("scene {name}: {matches} matching pipelines, earliest build deadlines first");
            for key in order {
                if trace_keys {
                    let state = if !keys_by_name.contains(key.as_str()) { "no_recipe" }
                        else if bad.contains(key.as_str()) { "quarantined" }
                        else if !again && done.contains(key.as_str()) { "done" }
                        else { "candidate" };
                    println!("warm scene key={key} scene={name} state={state}");
                }
                let next = ranked.len();
                ranked.entry(key).or_insert(next);
            }
        }
    }
    // Those earlier runs drew with first, the others in no order (by key).
    let mut all: Vec<usize> = (0..keys.len())
        .filter(|&n| {
            let key = keys[n].as_str();
            let wanted = !used || ranked.contains_key(key) || (use_global && early.contains(key));
            (again || !done.contains(key)) && !bad.contains(key) && wanted
        })
        .collect();
    all.sort_by_key(|&n| (ranked.get(&keys[n]).copied().unwrap_or(usize::MAX), !early.contains(keys[n].as_str()), &keys[n]));
    all.truncate(limit.unwrap_or(usize::MAX));
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    let jobs = jobs.unwrap_or(cores).max(1);
    println!(
        "{} pipelines known, {} made before ({fingerprint}), {} bad; {} to make, {jobs} processes",
        keys.len(),
        done.len(),
        bad.len(),
        all.len()
    );
    let chunks: Vec<&[usize]> = all.chunks(AT_ONCE).collect();
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let worker_error = Mutex::new(None);
    let state = Mutex::new((Vec::<f64>::new(), 0usize, 0usize));
    let done_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&done_file)?);
    // (Read back by the runs: these are made beside the others, not before.)
    let slow_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(dir.join("slow-pipelines.txt"))?);
    let bad_out = Mutex::new(std::fs::OpenOptions::new().create(true).append(true).open(&bad_file)?);
    std::thread::scope(|s| {
        for _ in 0..jobs.min(chunks.len()) {
            s.spawn(|| {
                while !stop.load(Ordering::Acquire) {
                    let Some(&chunk) = chunks.get(next.fetch_add(1, Ordering::Relaxed)) else { break };
                    let mut rest = chunk;
                    while !rest.is_empty() && !stop.load(Ordering::Acquire) {
                        let outcome = child(rest, |n, ms, there| {
                            if trace_keys {
                                println!("warm result key={} ms={ms:.2} ready={there}", keys[n]);
                            }
                            if ms >= SLOW_MS {
                                let _ = writeln!(lock(&slow_out), "\n{} {ms:.0}", keys[n]);
                            }
                            let mut state = lock(&state);
                            state.0.push(ms);
                            state.1 += usize::from(!there);
                            let count = state.0.len();
                            if count % 10 == 0 || count == all.len() {
                                println!("{count} of {}, {:.0} s", all.len(), began.elapsed().as_secs_f64());
                            }
                            drop(state);
                            if there {
                                let _ = writeln!(lock(&done_out), "{fingerprint} {}", keys[n]);
                            }
                        });
                        let (made, ended) = match outcome {
                            Ok(result) => result,
                            Err(error) => {
                                lock(&worker_error).get_or_insert(error);
                                stop.store(true, Ordering::Release);
                                break;
                            }
                        };
                        rest = &rest[made.min(rest.len())..];
                        match (ended, rest.split_first()) {
                            (Some((why, quarantine)), Some((&n, after))) => {
                                // The worker confirmed that it was compiling this key.
                                println!("pipeline {n} {}: {why}", keys[n]);
                                if quarantine {
                                    let _ = writeln!(lock(&bad_out), "{fingerprint} {} {why}", keys[n]);
                                }
                                lock(&state).2 += 1;
                                rest = after;
                            }
                            _ => break,
                        }
                    }
                }
            });
        }
    });
    if let Some(error) = worker_error.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(error).context("preparing host pipelines; unattempted keys can be retried");
    }
    let (mut times, refused, crashed) = state.into_inner().unwrap_or_else(|e| e.into_inner());
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get((times.len() as f64 * q) as usize).copied().unwrap_or(0.0);
    println!(
        "{} made in {:.0} s ({refused} have no host pipeline, {crashed} ended their process); ms each: median {:.1}, p90 {:.1}, p99 {:.1}, most {:.0}, sum {:.0} s",
        times.len(),
        began.elapsed().as_secs_f64(),
        at(0.5),
        at(0.9),
        at(0.99),
        times.last().copied().unwrap_or(0.0),
        times.iter().sum::<f64>() / 1e3
    );
    Ok(())
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Has a process make `these`; how many it made, and how it ended if not well.
fn child(these: &[usize], mut each: impl FnMut(usize, f64, bool)) -> Result<(usize, Option<(String, bool)>)> {
    let list: Vec<String> = these.iter().map(usize::to_string).collect();
    let spawned = std::env::current_exe().and_then(|exe| {
        use std::os::windows::process::CommandExt;
        const NORMAL_PRIORITY_CLASS: u32 = 0x20;
        Command::new(exe)
            .args(["warm", "--these", &list.join(",")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(NORMAL_PRIORITY_CLASS)
            .spawn()
    });
    let mut process = spawned.context("starting the pipeline warm-up worker")?;
    let out = process.stdout.take().expect("warm worker uses piped stdout");
    let process = Mutex::new(process);
    let (heard, over) = (Mutex::new(Instant::now()), AtomicBool::new(false));
    let hung = AtomicBool::new(false);
    let mut made = 0;
    let mut active = None;
    let mut protocol_ok = true;
    std::thread::scope(|s| {
        s.spawn(|| {
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(500));
                if lock(&heard).elapsed() > LONGEST {
                    hung.store(true, Ordering::Relaxed);
                    let _ = lock(&process).kill();
                    return;
                }
            }
        });
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            let mut words = line.split_whitespace();
            match words.next() {
                Some("at") => {
                    let id = words.next().and_then(|n| n.parse::<usize>().ok());
                    protocol_ok &= id.is_some() && id == these.get(made).copied()
                        && active.is_none() && words.next().is_none();
                    active = id;
                }
                Some("made") => {
                    let id = words.next().and_then(|n| n.parse::<usize>().ok());
                    let ms = words.next().and_then(|n| n.parse::<f64>().ok());
                    let there = words.next();
                    if let (Some(id), Some(ms), Some(there @ ("0" | "1"))) = (id, ms, there)
                        && ms.is_finite() && ms >= 0.0 && active == Some(id)
                        && these.get(made) == Some(&id) && words.next().is_none() && protocol_ok {
                        made += 1;
                        active = None;
                        each(id, ms, there == "1");
                    } else {
                        protocol_ok = false;
                    }
                }
                _ => continue,
            }
            if !protocol_ok {
                let _ = lock(&process).kill();
                break;
            }
            *lock(&heard) = Instant::now();
        }
        over.store(true, Ordering::Relaxed);
    });
    let status = lock(&process).wait();
    let well = status.as_ref().is_ok_and(|s| s.success());
    anyhow::ensure!(protocol_ok, "pipeline warm-up worker reported mismatching keys");
    if well && made == these.len() {
        return Ok((made, None));
    }
    let timed_out = hung.load(Ordering::Relaxed);
    // OOM, user cancellation and unrecognised worker exits stay retryable on the next launch.
    let quarantine = timed_out || status.as_ref().ok().and_then(|s| s.code())
        .is_some_and(|code| matches!(code as u32, 0xC0000005 | 0xC000001D));
    let why = if timed_out {
        format!("hung for {} s", LONGEST.as_secs())
    } else {
        status.map_or_else(|e| e.to_string(), |s| format!("{s}"))
    };
    // A worker can exit during initialization or between two recipes. Only its explicit
    // 'at <key>' allows a crash or timeout to be attributed to an individual pipeline.
    anyhow::ensure!(!well && active.is_some(),
        "pipeline warm-up worker confirmed {made}/{} recipes and stopped ({why})", these.len());
    Ok((made, Some((why, quarantine))))
}

/// What such a process does.
fn make(dir: &Path, these: &str) -> Result<()> {
    let these: Vec<usize> = these.split(',').map(|n| n.parse().context("--these")).collect::<Result<_>>()?;
    let cfg = victory_core::Config::load()?;
    victory_hle::known_pipelines::use_translations(cfg.cache_subdir("shaders")?);
    let mut out = std::io::stdout();
    known::make(dir, &these, |n, came| {
        let told = match came {
            None => writeln!(out, "at {n}"),
            Some((ms, there)) => writeln!(out, "made {n} {ms:.2} {}", u8::from(there)),
        };
        if told.and_then(|()| out.flush()).is_err() {
            // Whoever asked is gone.
            std::process::exit(1);
        }
    });
    // Without what a run's end does (nothing to save, the host's threads).
    let _ = out.flush();
    std::process::exit(0)
}
