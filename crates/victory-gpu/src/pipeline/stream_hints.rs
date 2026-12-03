//! Learn bounded correlations between level archive reads and subsequent first PSO uses.
//! These are offsets into a file, not a world-space map.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt::Write;
use std::fs;
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const BLOCK: u64 = 32 << 20;
const WINDOW: u64 = 24;
const COOLDOWN: u64 = 48;
const REGIONS: usize = 1024;
const KEYS: usize = 32;
const PER_READ: usize = 3;
const PER_FRAME: usize = 6;
type History = BTreeMap<u64, BTreeMap<String, u8>>;

// Deterministic top-K by smallest observed frame distance, then key. The merge
// is idempotent, so a dirty snapshot can safely be retried after contention.
fn offer(h: &mut History, block: u64, key: &str, delay: u8) -> bool {
    if h.len() >= REGIONS && !h.contains_key(&block) { return false; }
    let keys = h.entry(block).or_default();
    if let Some(old) = keys.get_mut(key) {
        if *old <= delay { return false; }
        *old = delay;
    } else {
        if keys.len() >= KEYS {
            let (worst_key, &worst_lag) = keys.iter().max_by_key(|(k, lag)| (*lag, *k)).unwrap();
            if (delay, key) >= (worst_lag, worst_key.as_str()) { return false; }
            let obsolete = worst_key.clone();
            keys.remove(&obsolete);
        }
        keys.insert(key.to_owned(), delay);
    }
    true
}

fn merge(into: &mut History, rows: &History) {
    for (&block, keys) in rows {
        for (key, &delay) in keys { offer(into, block, key, delay); }
    }
}

fn load(path: &Path) -> io::Result<History> {
    let file = match fs::File::open(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(History::new()),
        result => result?,
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid stream PSO history");
    let limit = (REGIONS * KEYS * 64 + 128) as u64;
    let mut text = String::new();
    if file.take(limit + 1).read_to_string(&mut text)? as u64 > limit { return Err(invalid()); }
    let mut rows = History::new();
    for line in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut cols = line.split('\t');
        let block = cols.next().and_then(|s| s.parse().ok()).ok_or_else(invalid)?;
        let key = cols.next().ok_or_else(invalid)?;
        let delay = cols.next().and_then(|s| s.parse::<u8>().ok()).ok_or_else(invalid)?;
        if cols.next().is_some() || key.len() != 32 || !key.bytes().all(|c| c.is_ascii_hexdigit())
            || u64::from(delay) > WINDOW { return Err(invalid()); }
        offer(&mut rows, block, key, delay);
    }
    Ok(rows)
}

fn persist(path: &Path, changes: &History) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let _exclusive = fs::OpenOptions::new().write(true).create(true).truncate(false).share_mode(0)
        .open(path.with_extension("lock"))?;
    let mut all = load(path)?;
    merge(&mut all, changes);
    let mut out = String::from("# 32MiB_block\tpipeline_key\tnearest_first_use_frames\n");
    for (block, keys) in all {
        for (k, lag) in keys { writeln!(&mut out, "{block}\t{k}\t{lag}").unwrap(); }
    }
    super::library::write_atomically(path, out.as_bytes())
}

#[derive(Default)]
struct Session {
    path: PathBuf,
    history: History,
    recent: VecDeque<(u64, u64)>,
    asked: HashMap<u64, u64>,
    frame: u64,
    reserved: usize,
}

impl Session {
    fn read(&mut self, block: u64, frame: u64) -> Option<(Vec<String>, usize)> {
        if self.recent.back() == Some(&(block, frame)) { return None; }
        self.recent.retain(|&(b, at)| b != block && frame.saturating_sub(at) <= WINDOW);
        if self.recent.len() == 3 { self.recent.pop_front(); }
        self.recent.push_back((block, frame));
        let known = self.history.get(&block)?;
        if self.asked.get(&block).is_some_and(|&last| frame.saturating_sub(last) < COOLDOWN) { return None; }
        if self.frame != frame { self.frame = frame; self.reserved = 0; }
        let limit = PER_READ.min(PER_FRAME - self.reserved).min(known.len());
        if limit == 0 { return None; }
        self.asked.insert(block, frame);
        self.reserved += limit;
        let mut ordered: Vec<_> = known.iter().collect();
        ordered.sort_unstable_by_key(|(k, lag)| (*lag, *k));
        Some((ordered.into_iter().map(|(k, _)| k.clone()).collect(), limit))
    }
}

#[derive(Default)]
struct State {
    active: Option<Session>,
    dirty: HashMap<PathBuf, (u64, History)>,
    revision: u64,
    proposals: usize,
    promoted: usize,
}

static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("VICTORY_STREAM_PSO").is_some_and(|v| v == "1"));
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
static SAVING: Mutex<()> = Mutex::new(());

pub(super) fn select(dir: &Path, name: &str) {
    if !*ENABLED { return; }
    let path = dir.join("scenes").join(format!("{name}.stream.tsv")); // validated by scene::activate
    let disk = load(&path);
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match disk {
        Ok(mut history) => {
            if let Some((_, changes)) = s.dirty.get(&path) { merge(&mut history, changes); }
            tracing::info!(scene=name, regions=history.len(), "level archive PSO hints selected");
            s.active = Some(Session {path, history, ..Session::default()});
        }
        Err(error) => {
            s.active = None;
            tracing::warn!(%error, scene=name, "level archive PSO hints unavailable");
        }
    }
}

pub fn level_region_requested(offset: u64) {
    if !*ENABLED { return; }
    let hints = {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        s.active.as_mut().and_then(|a| a.read(offset / BLOCK, crate::frame::current()))
    };
    if let Some((keys, limit)) = hints {
        // The queue takes the scene lock. Never hold our lock across this call.
        let promoted = super::make::prefetch_scene_keys(&keys, limit);
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        s.proposals += 1;
        s.promoted += promoted;
    }
}

pub(super) fn used(key: &str) {
    if !*ENABLED { return; }
    learn(&mut STATE.lock().unwrap_or_else(|e| e.into_inner()), key, crate::frame::current());
}

fn learn(s: &mut State, key: &str, frame: u64) {
    let State {active, dirty, revision, ..} = s;
    let Some(a) = active.as_mut() else { return };
    if dirty.len() >= 4 && !dirty.contains_key(&a.path) { return; }
    for &(block, seen) in &a.recent {
        let delay = frame.saturating_sub(seen);
        if delay <= WINDOW && offer(&mut a.history, block, key, delay as u8) {
            *revision += 1;
            let (version, changes) = dirty.entry(a.path.clone()).or_default();
            *version = *revision;
            offer(changes, block, key, delay as u8);
        }
    }
}

pub(super) fn has_dirty() -> bool {
    if !*ENABLED { return false; }
    let s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    !s.dirty.is_empty() || s.proposals != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn first_use_after_a_read_is_recalled_on_return_and_after_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scenes").join("slot.stream.tsv");
        let mut state = State { active: Some(Session {path: path.clone(), ..Default::default()}), ..Default::default() };
        assert!(state.active.as_mut().unwrap().read(5, 20).is_none());
        learn(&mut state, A, 22);
        learn(&mut state, B, 20 + WINDOW + 1);
        let session = state.active.as_mut().unwrap();
        assert_eq!(session.read(5, 70), Some((vec![A.to_owned()], 1)));
        assert!(session.read(5, 71).is_none());
        persist(&path, &state.dirty[&path].1).unwrap();
        let mut fresh = Session {history: load(&path).unwrap(), ..Default::default()};
        assert!(fresh.read(6, 1).is_none());
        assert_eq!(fresh.read(5, 2), Some((vec![A.to_owned()], 1)));
    }

    #[test]
    fn concurrent_writers_retry_and_merge_without_duplicate_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.stream.tsv");
        let mut one = History::new();
        offer(&mut one, 7, A, 10);
        persist(&path, &one).unwrap();
        let mut two = History::new();
        offer(&mut two, 7, A, 3);
        offer(&mut two, 8, B, 4);
        let held = fs::OpenOptions::new().write(true).share_mode(0).open(path.with_extension("lock")).unwrap();
        assert!(persist(&path, &two).is_err());
        drop(held);
        persist(&path, &two).unwrap();
        persist(&path, &one).unwrap();
        assert_eq!(load(&path).unwrap(), two);
    }

    #[test]
    fn bounded_relevance_and_burst_budget() {
        let mut s = Session::default();
        for block in 0..4 {
            for n in (0..KEYS+5).rev() {
                offer(&mut s.history, block, &format!("{n:032x}"), 10);
            }
            assert_eq!(s.history[&block].len(), KEYS);
            assert!(s.history[&block].contains_key(&format!("{:032x}", 0)));
        }
        assert_eq!(s.read(0, 10).unwrap().1, PER_READ);
        assert_eq!(s.read(1, 10).unwrap().1, PER_READ);
        assert!(s.read(2, 10).is_none());
        assert_eq!(s.read(2, 11).unwrap().1, PER_READ);
        assert!(s.read(0, 20).is_none());
        assert!(s.read(0, 10+COOLDOWN).is_some());
    }
}

pub(super) fn flush() {
    if !*ENABLED { return; }
    let Ok(_saving) = SAVING.try_lock() else { return };
    let changes = {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let (batches, promoted) = (std::mem::take(&mut s.proposals), std::mem::take(&mut s.promoted));
        if batches > 0 || !s.dirty.is_empty() {
            tracing::info!(hint_batches=batches, live_pipelines_promoted=promoted,
                regions=s.active.as_ref().map_or(0, |a| a.history.len()), "level archive PSO hints since save");
        }
        s.dirty.clone()
    };
    for (path, (revision, changes)) in changes {
        match persist(&path, &changes) {
            Ok(()) => {
                let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
                if s.dirty.get(&path).is_some_and(|(v, _)| *v == revision) { s.dirty.remove(&path); }
            }
            Err(error) => tracing::warn!(%error, path=%path.display(), "level archive PSO hints will retry save"),
        }
    }
}
