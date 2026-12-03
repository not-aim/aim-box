//! Scene-local first-use deadlines for host pipeline preparation. A history is
//! updated by actual draws/dispatches, including those which had to wait.
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::make::Pending;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Sample {
    first: u64,
    build_us: u64,
}

type Samples = HashMap<String, Sample>;

fn merge(into: &mut Samples, key: &str, sample: Sample) -> bool {
    if let Some(old) = into.get_mut(key) {
        let combined = Sample {
            first: old.first.min(sample.first),
            build_us: old.build_us.max(sample.build_us),
        };
        if *old == combined {
            return false;
        }
        *old = combined;
    } else {
        into.insert(key.to_owned(), sample);
    }
    true
}

fn manifest(dir: &Path, scene: &str) -> io::Result<PathBuf> {
    if scene.is_empty()
        || scene.len() > 80
        || !scene
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
        || [
            "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
            "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
        ]
        .contains(&scene)
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "invalid pipeline scene name",
        ));
    }
    Ok(dir.join("scenes").join(format!("{scene}.tsv")))
}

fn parse_row(line: &[u8]) -> Option<(&str, Sample)> {
    let mut cols = std::str::from_utf8(line).ok()?.split('\t');
    let key = cols.next()?;
    let first = cols.next()?.parse().ok()?;
    let build_us = cols.next()?.parse().ok()?;
    (key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()) && cols.next().is_none())
        .then_some((key, Sample { first, build_us }))
}

fn read_rows(path: &Path) -> io::Result<(Samples, bool)> {
    let mut result = Samples::new();
    let mut skipped = 0;
    let bytes = fs::read(path)?;
    for line in bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(&bytes)
        .split(|&c| c == b'\n')
    {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line.starts_with(b"#") {
            continue;
        }
        if let Some((key, sample)) = parse_row(line) {
            merge(&mut result, key, sample);
        } else {
            skipped += 1;
        }
    }
    if skipped != 0 {
        tracing::warn!(path = %path.display(), skipped, kept = result.len(), "invalid rows in pipeline scene history");
    }
    Ok((result, skipped != 0))
}

fn read(path: &Path) -> io::Result<Samples> {
    read_rows(path).map(|(samples, _)| samples)
}

fn sorted(samples: Samples) -> Vec<(String, Sample)> {
    let mut rows: Vec<_> = samples.into_iter().collect();
    // Give expensive creations enough lead time for a 30 Hz scene. Break
    // equal deadlines deterministically for both the live queue and CLI.
    rows.sort_unstable_by(|(ka, a), (kb, b)| {
        let rank = |s: &Sample| {
            (
                s.first.saturating_sub(s.build_us.div_ceil(33_333)),
                s.first,
                std::cmp::Reverse(s.build_us),
            )
        };
        rank(a).cmp(&rank(b)).then_with(|| ka.cmp(kb))
    });
    rows
}

/// Pipeline keys in the order they should be prepared for this scene.
pub fn scene_ranks(dir: &Path, scene: &str) -> io::Result<Vec<String>> {
    Ok(sorted(read(&manifest(dir, scene)?)?)
        .into_iter()
        .map(|(k, _)| k)
        .collect())
}

fn persist(dir: &Path, scene: &str, observed: &Samples) -> io::Result<()> {
    use std::fmt::Write;
    let path = manifest(dir, scene)?;
    fs::create_dir_all(dir.join("scenes"))?;
    // Serialize the read/merge/replace across game instances. Sharing
    // violations retain dirty observations and are retried at the next save.
    let _guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(path.with_extension("lock"))?;
    let (mut combined, mut changed) = match read_rows(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => (Samples::new(), false),
        result => result?,
    };
    for (key, sample) in observed {
        changed |= merge(&mut combined, key, *sample);
    }
    if changed {
        let mut text = String::from("# key\tfirst_frame\tbuild_us\n");
        for (key, s) in sorted(combined) {
            writeln!(text, "{key}\t{}\t{}", s.first, s.build_us).unwrap();
        }
        super::library::write_atomically(&path, text.as_bytes())?;
    }
    Ok(())
}

#[derive(Default)]
struct Observed {
    samples: Samples,
    dirty: bool,
}

struct State {
    name: String,
    start_frame: u64,
    ranks: HashMap<String, u64>,
    live: HashMap<String, Weak<Pending>>,
    observed: HashMap<String, Observed>,
}

static REGISTRY: OnceLock<Mutex<State>> = OnceLock::new();
static EPOCH: AtomicU64 = AtomicU64::new(0);
static DIRTY: AtomicBool = AtomicBool::new(false);
static SAVING: Mutex<()> = Mutex::new(());
static SWITCHING: Mutex<()> = Mutex::new(());

pub(super) fn initialize() {
    if let Ok(name) = std::env::var("VICTORY_PSO_SCENE") {
        if let Err(error) = activate(&name) {
            tracing::warn!(%error, scene = name, "could not select pipeline scene");
        }
    }
}

/// Switch at an observed game scene boundary. A scene's first frame is
/// relative to entry, including on a return to a previously recorded area.
pub fn set_scene(name: &str) -> io::Result<()> {
    if REGISTRY.get().is_none() {
        return Ok(());
    }
    activate(name)
}

fn global_save_fallback() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("VICTORY_PSO_GLOBAL_FALLBACK").is_none_or(|v| v != "0")
    })
}

/// A save can open into any area. Optionally prepare other globally used
/// passes after its recorded passes. A cold scene always uses the global history.
fn speculative_rank(
    scene: &str,
    ranks: &HashMap<String, u64>,
    global_save_fallback: bool,
    key: &str,
    previously_used: impl FnOnce(&str) -> bool,
) -> Option<u64> {
    ranks.get(key).copied().or_else(|| {
        let allow_global = ranks.is_empty() || (global_save_fallback && scene.starts_with("save-"));
        (allow_global && previously_used(key)).then_some(u64::MAX)
    })
}

fn activate(name: &str) -> io::Result<()> {
    let _switch = SWITCHING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = super::library::folder()
        .ok_or_else(|| io::Error::other("pipeline cache not configured"))?;
    let registry = REGISTRY.get_or_init(|| {
        Mutex::new(State {
            name: String::new(),
            start_frame: 0,
            ranks: HashMap::new(),
            live: HashMap::new(),
            observed: HashMap::new(),
        })
    });
    let mut state = registry.lock().unwrap_or_else(|e| e.into_inner());
    if state.name == name && EPOCH.load(Ordering::Relaxed) != 0 {
        return Ok(());
    }
    let mut history = match read(&manifest(&dir, name)?) {
        Err(e) if e.kind() == ErrorKind::NotFound => Samples::new(),
        result => result?,
    };
    if let Some(current) = state.observed.get(name) {
        for (k, s) in &current.samples {
            merge(&mut history, k, *s);
        }
    }
    // Rank zero is reserved for an imminent streaming request.
    let ranks: HashMap<_, _> = sorted(history)
        .into_iter()
        .enumerate()
        .map(|(i, (k, _))| (k, i as u64 + 1))
        .collect();
    let global_save_fallback = global_save_fallback();
    let mut fallback = None;
    let mut early = Vec::new();
    state.live.retain(|key, weak| {
        let Some(p) = weak.upgrade() else {
            return false;
        };
        let rank = speculative_rank(name, &ranks, global_save_fallback, key, |key| {
            fallback.get_or_insert_with(super::library::prior_keys).contains(key)
        });
        p.scene_rank.store(rank.unwrap_or(u64::MAX), Ordering::Relaxed);
        if let Some(rank) = rank && p.can_prefetch() {
            early.push((rank, p));
        }
        true
    });
    state.ranks = ranks;
    state.name = name.to_owned();
    super::stream_hints::select(&dir, name);
    state.start_frame = crate::frame::current();
    let count = state.ranks.len();
    EPOCH.fetch_add(1, Ordering::Release);
    drop(state);
    early.sort_unstable_by_key(|(rank, _)| *rank);
    super::make::activate_scene(&early);
    tracing::info!(
        scene = name,
        recorded = count,
        global_save_fallback,
        live = early.len(),
        live_global = early.len() - early.partition_point(|(rank, _)| *rank < u64::MAX),
        "pipeline scene selected"
    );
    Ok(())
}

pub(super) fn epoch() -> u64 {
    EPOCH.load(Ordering::Acquire)
}

/// Called once when the game describes a pipeline, including before the
/// streaming system knows which scene will need it. Weak references let
/// the game release its resources normally.
pub(super) fn register(p: &Arc<Pending>) -> Option<bool> {
    if epoch() == 0 {
        return None;
    }
    let mut state = REGISTRY.get()?.lock().unwrap_or_else(|e| e.into_inner());
    let rank = speculative_rank(
        &state.name,
        &state.ranks,
        global_save_fallback(),
        p.key(),
        super::library::previously_used,
    );
    p.scene_rank.store(rank.unwrap_or(u64::MAX), Ordering::Relaxed);
    state.live.insert(p.key().to_owned(), Arc::downgrade(p));
    Some(rank.is_some())
}

pub(super) fn requested(p: &Pending) -> bool {
    let Some(registry) = REGISTRY.get() else {
        return false;
    };
    let mut state = registry.lock().unwrap_or_else(|e| e.into_inner());
    let epoch = epoch();
    if epoch == 0 || p.last_scene.swap(epoch, Ordering::Relaxed) == epoch {
        return false;
    }
    let first = crate::frame::current().saturating_sub(state.start_frame);
    let sample = Sample {
        first,
        build_us: p.build_us.load(Ordering::Relaxed),
    };
    let State { name, observed, .. } = &mut *state;
    let observed = observed.entry(name.clone()).or_default();
    if merge(&mut observed.samples, p.key(), sample) {
        observed.dirty = true;
        DIRTY.store(true, Ordering::Release);
    }
    true
}

pub(super) fn prefetch(keys: &[String], limit: usize) -> Vec<(u64, Arc<Pending>)> {
    let Some(registry) = REGISTRY.get() else {
        return Vec::new();
    };
    let state = registry.lock().unwrap_or_else(|e| e.into_inner());
    keys.iter()
        .filter_map(|key| {
            let p = state.live.get(key)?.upgrade()?;
            if p.can_prefetch() && p.scene_rank.swap(0, Ordering::Relaxed) != 0 {
                Some((0, p))
            } else {
                None
            }
        })
        .take(limit)
        .collect()
}

pub(super) fn built(p: &Pending, us: u64) {
    let Some(registry) = REGISTRY.get() else {
        return;
    };
    let mut state = registry.lock().unwrap_or_else(|e| e.into_inner());
    p.build_us.store(us, Ordering::Relaxed);
    for observed in state.observed.values_mut() {
        if let Some(s) = observed.samples.get_mut(p.key())
            && s.build_us < us
        {
            s.build_us = us;
            observed.dirty = true;
            DIRTY.store(true, Ordering::Release);
        }
    }
}

pub(super) fn dirty() -> bool {
    DIRTY.load(Ordering::Acquire)
}

pub(super) fn flush() {
    if !dirty() {
        return;
    }
    let _save = SAVING.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(dir), Some(registry)) = (super::library::folder(), REGISTRY.get()) else {
        return;
    };
    let snapshots: Vec<_> = {
        let mut state = registry.lock().unwrap_or_else(|e| e.into_inner());
        DIRTY.store(false, Ordering::Release);
        state
            .observed
            .iter_mut()
            .filter_map(|(name, o)| {
                std::mem::take(&mut o.dirty).then(|| (name.clone(), o.samples.clone()))
            })
            .collect()
    };
    for (name, samples) in snapshots {
        if let Err(error) = persist(&dir, &name, &samples) {
            registry
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .observed
                .get_mut(&name)
                .unwrap()
                .dirty = true;
            DIRTY.store(true, Ordering::Release);
            tracing::warn!(scene = name, %error, "could not persist pipeline scene");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn career_and_unlearned_scenes_append_only_globally_used_passes() {
        let ranks = HashMap::from([("dock".to_owned(), 2)]);
        let used = |key: &str| key == "road";
        let cold = HashMap::new();
        for global in [false, true] {
            for scene in ["frontend", "save-sarc0015"] {
                assert_eq!(speculative_rank(scene, &ranks, global, "dock", used), Some(2));
                assert_eq!(speculative_rank(scene, &ranks, global, "new", used), None);
                assert_eq!(speculative_rank(scene, &cold, global, "road", used), Some(u64::MAX));
                assert_eq!(speculative_rank(scene, &cold, global, "new", used), None);
            }
            assert_eq!(speculative_rank("frontend", &ranks, global, "road", used), None);
            assert_eq!(
                speculative_rank("save-sarc0015", &ranks, global, "road", used),
                global.then_some(u64::MAX),
            );
        }
    }

    #[test]
    fn scene_history_merges_across_visits_and_prioritizes_expensive_upcoming_passes() {
        let dir = tempfile::tempdir().unwrap();
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let c = "c".repeat(32);
        let history = HashMap::from([
            (
                a.clone(),
                Sample {
                    first: 20,
                    build_us: 10,
                },
            ),
            (
                b.clone(),
                Sample {
                    first: 22,
                    build_us: 150_000,
                },
            ),
        ]);
        persist(dir.path(), "harbour", &history).unwrap();
        persist(
            dir.path(),
            "harbour",
            &HashMap::from([(
                a.clone(),
                Sample {
                    first: 25,
                    build_us: 100,
                },
            )]),
        )
        .unwrap();
        persist(
            dir.path(),
            "house",
            &HashMap::from([(
                c.clone(),
                Sample {
                    first: 1,
                    build_us: 90,
                },
            )]),
        )
        .unwrap();
        assert_eq!(scene_ranks(dir.path(), "harbour").unwrap(), [b, a.clone()]);
        assert_eq!(
            read(&manifest(dir.path(), "harbour").unwrap()).unwrap()[&a],
            Sample {
                first: 20,
                build_us: 100
            }
        );
        assert_eq!(scene_ranks(dir.path(), "house").unwrap(), [c]);
        assert_eq!(
            scene_ranks(dir.path(), "unseen").unwrap_err().kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            scene_ranks(dir.path(), "../escape").unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }

    #[test]
    fn a_damaged_row_does_not_hide_good_history_or_block_future_saves() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("scenes")).unwrap();
        let path = manifest(dir.path(), "house").unwrap();
        let a = "a".repeat(32);
        let mut bytes = format!("{a}\t20\t1\r\n").into_bytes();
        bytes.extend_from_slice(b"\xffbad\ntruncated\t2");
        fs::write(&path, bytes).unwrap();
        assert_eq!(scene_ranks(dir.path(), "house").unwrap(), [a.clone()]);
        let s = Sample {
            first: 20,
            build_us: 1,
        };
        persist(dir.path(), "house", &HashMap::from([(a.clone(), s)])).unwrap();
        assert_eq!(read_rows(&path).unwrap(), (HashMap::from([(a, s)]), false));
    }

    #[test]
    fn first_bind_is_recorded_in_each_scene_even_if_build_finishes_after_exit() {
        // Isolate the process-wide active scene and frame clock from GPU tests.
        const CHILD_DIR: &str = "VICTORY_TEST_SCENE_HISTORY_DIR";
        let Some(dir) = std::env::var_os(CHILD_DIR) else {
            let dir = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "pipeline::scene::tests::first_bind_is_recorded_in_each_scene_even_if_build_finishes_after_exit"])
                .env(CHILD_DIR, dir.path())
                .env("VICTORY_PSO_SCENE", "frontend")
                .status().unwrap();
            assert!(status.success());
            assert!(dir.path().join("scenes/house.tsv").is_file());
            return;
        };
        let dir = PathBuf::from(dir);
        super::super::library::use_pipeline_cache(dir.clone());
        let p = Pending::new(Vec::new(), None);
        built(&p, 2);
        flush();
        assert_eq!(
            scene_ranks(&dir, "frontend").unwrap_err().kind(),
            ErrorKind::NotFound
        );

        assert!(requested(&p));
        assert!(!requested(&p));
        set_scene("house").unwrap();
        crate::frame::test_advance();
        assert!(requested(&p));
        built(&p, 1970);
        flush();
        assert_eq!(
            read(&manifest(&dir, "frontend").unwrap()).unwrap()[p.key()],
            Sample {
                first: 0,
                build_us: 1970
            }
        );
        assert_eq!(
            read(&manifest(&dir, "house").unwrap()).unwrap()[p.key()],
            Sample {
                first: 1,
                build_us: 1970
            }
        );
    }
}
