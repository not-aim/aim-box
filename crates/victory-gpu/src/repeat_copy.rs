//! Two-arm measurements of guest buffer refreshes to private CPU staging.
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{LazyLock, Mutex};

pub(crate) static MODE: LazyLock<Option<bool>> = LazyLock::new(|| match std::env::var("NOTAIM_REPEAT_COPY").as_deref() {
    Ok("0") => Some(false),
    Ok("1") => Some(true),
    _ => None,
});

pub(crate) const MAX_BYTES: usize = 256 * 1024;
const RECORD: usize = 32;
pub(crate) static TRACE_REQUESTED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("NOTAIM_REPEAT_TRACE").is_some());

// SAFETY: the entire CPU staging range is initialized and exclusive to this
// refresh. The guest mapping can disappear. The fault handler is installed
// and the caller checked AVX2.
pub(crate) unsafe fn update_records(title: *const u8, staging: *mut u8, len: usize) -> Option<usize> {
    assert!(len <= MAX_BYTES && len % RECORD == 0);
    let records = len / RECORD;
    let mut bits = [0u64; MAX_BYTES / (RECORD * 64)];
    let bits = &mut bits[..records.div_ceil(64)];
    // SAFETY: one initially clear output bit per record, and caller's contract.
    if !unsafe { crate::safecopy::changed(title, staging, records, bits) } {
        return None;
    }
    let stored = bits.iter().map(|v| v.count_ones() as usize * RECORD).sum::<usize>();
    Some(len - stored)
}

#[derive(Clone, Copy, Default)]
struct Stats {
    calls: u64,
    bytes: u64,
    avoided: u64,
    equal: u64,
    faults: u64,
}

impl Stats {
    fn add(&mut self, other: Self) {
        self.calls += other.calls;
        self.bytes += other.bytes;
        self.avoided += other.avoided;
        self.equal += other.equal;
        self.faults += other.faults;
    }
}

// Unique process-lifetime shadow ID, offset inside the shadow, range length.
type Key = (u64, usize, usize);
#[derive(Default)]
struct Bucket {
    eligible: Stats,
    ranges: HashMap<Key, Stats>,
    unlisted: u64,
}

#[repr(align(64))]
struct Counts([AtomicU64; 2]);
const SHARDS: usize = 16;
static TAKEN: [Counts; SHARDS] = [const { Counts([const { AtomicU64::new(0) }; 2]) }; SHARDS];
static BUCKETS: LazyLock<[Mutex<Bucket>; SHARDS]> = LazyLock::new(|| std::array::from_fn(|_| Mutex::default()));

pub(crate) fn take(id: u64, offset: usize, len: usize) {
    let bank = &TAKEN[(id as usize ^ (offset >> 12)) % SHARDS].0;
    bank[0].fetch_add(1, Relaxed);
    bank[1].fetch_add(len as u64, Relaxed);
}

pub(crate) fn note(id: u64, offset: usize, len: usize, avoided: usize, fault: bool) {
    if !*TRACE_REQUESTED { return }
    let key = (id, offset, len);
    let index = (id as usize ^ (offset >> 12) ^ (offset >> 16) ^ (len >> 9)) % SHARDS;
    let mut bucket = BUCKETS[index].lock().unwrap_or_else(|e| e.into_inner());
    let s = Stats { calls: 1, bytes: len as u64, avoided: avoided as u64, equal: u64::from(avoided == len), faults: u64::from(fault) };
    bucket.eligible.add(s);
    if bucket.ranges.len() < 256 {
        bucket.ranges.entry(key).or_default().add(s);
    } else if let Some(row) = bucket.ranges.get_mut(&key) {
        row.add(s);
    } else {
        bucket.unlisted += 1;
    }
}

static TRACE: LazyLock<Mutex<Option<BufWriter<File>>>> = LazyLock::new(|| {
    let file = std::env::var_os("NOTAIM_REPEAT_TRACE").and_then(|p| {
        let opened = File::options().write(true).create_new(true).open(p);
        match opened {
            Ok(file) => Some(BufWriter::new(file)),
            Err(error) => { tracing::warn!(%error, "cannot create repeat-copy trace"); None }
        }
    });
    Mutex::new(file.and_then(|mut w| {
        writeln!(w, "kind,qpc,enabled,take_calls,take_bytes,eligible_calls,eligible_bytes,avoided_bytes,equal_calls,faults,shadow,offset,len,unlisted").ok()?;
        Some(w)
    }))
});

/// One row at every real present. Cumulative counts use the same QPC clock as
/// Windows ETW/Stopwatch. Each range row covers the previous reporting window.
pub(crate) fn present(report_ranges: bool) {
    let Some(enabled) = *MODE else { return };
    if !*TRACE_REQUESTED { return }
    let mut qpc = 0;
    // SAFETY: a pointer to writable storage for this timestamp.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut qpc) };
    let mut total = Stats::default();
    let mut ranges = Vec::new();
    let mut unlisted = 0;
    for bucket in &*BUCKETS {
        let mut b = bucket.lock().unwrap_or_else(|e| e.into_inner());
        total.add(b.eligible);
        if report_ranges {
            unlisted += std::mem::take(&mut b.unlisted);
            ranges.extend(b.ranges.drain());
        }
    }
    let take_calls: u64 = TAKEN.iter().map(|s| s.0[0].load(Relaxed)).sum();
    let take_bytes: u64 = TAKEN.iter().map(|s| s.0[1].load(Relaxed)).sum();
    let mut out = TRACE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = out.as_mut() else { return };
    let arm = u8::from(enabled);
    let write = || -> std::io::Result<()> {
        writeln!(w, "frame,{qpc},{arm},{take_calls},{take_bytes},{},{},{},{},{},,,,", total.calls,total.bytes,total.avoided,total.equal,total.faults)?;
        if report_ranges {
            let rank = |a: &(Key, Stats), b: &(Key, Stats)| {
                let score = |s: Stats| if enabled { s.avoided } else { s.bytes };
                score(b.1).cmp(&score(a.1)).then(a.0.cmp(&b.0))
            };
            ranges.retain(|(_, s)| s.calls >= 2 && (!enabled || s.avoided > 0));
            if ranges.len() > 3 {
                ranges.select_nth_unstable_by(3, rank);
                ranges.truncate(3);
            }
            ranges.sort_unstable_by(rank);
            for ((id, offset, len), s) in ranges {
                writeln!(w, "range,{qpc},{arm},,,{},{},{},{},{},{id},{offset},{len},{unlisted}", s.calls,s.bytes,s.avoided,s.equal,s.faults)?;
            }
            w.flush()?;
        }
        Ok(())
    };
    if let Err(error) = write() {
        tracing::warn!(%error, "cannot write repeat-copy trace");
        *out = None;
    }
}
