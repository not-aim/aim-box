//! The submission thread only copies completed ticks and tries a bounded send.
//! All aggregation and filesystem I/O happen on this worker.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::{Entry, compute_output, output};

pub(super) struct Batch {
    pub(super) entries: Arc<Vec<Entry>>,
    pub(super) coverage: Arc<BTreeMap<(&'static str, &'static str), (u64, u64)>>,
    pub(super) ticks: Vec<[u64; 2]>,
    pub(super) qpc: i64,
    pub(super) frame: u64,
    pub(super) fence: u64,
    pub(super) hz: u64,
    pub(super) dropped: usize,
    pub(super) superseded: u64,
}

enum Message {
    Samples(Batch),
    Flush(mpsc::Sender<()>),
}

const FLUSH: Duration = Duration::from_millis(200);
static LOST: AtomicU64 = AtomicU64::new(0);
static SENDER: OnceLock<Option<SyncSender<Message>>> = OnceLock::new();

pub(super) fn missed() {
    if LOST.fetch_add(1, Ordering::Relaxed) == 0 {
        tracing::warn!("GPU timing lost a sampled list; consult lost_lists_total in the targeted profile");
    }
}

pub(super) fn submit(batch: Batch) {
    let sender = SENDER.get_or_init(|| {
        let path = output()?.clone();
        let detailed = compute_output().is_some();
        let (sender, receiver) = mpsc::sync_channel(64);
        std::thread::Builder::new().name("gpu-profile-writer".into()).spawn(move || {
            let result = File::create(path).and_then(|file| write_batches(receiver, file, detailed));
            if let Err(error) = result { tracing::warn!(%error, "GPU timing output failed"); }
        }).ok()?;
        // SAFETY: the callback only tries to retire completed reads and
        // flush this process's writer for a bounded time.
        unsafe { atexit(on_exit); }
        Some(sender)
    });
    if !sender.as_ref().is_some_and(|s| s.try_send(Message::Samples(batch)).is_ok()) {
        missed();
    }
}

unsafe extern "C" { fn atexit(callback: extern "C" fn()) -> i32; }

extern "C" fn on_exit() {
    if let Some(Some(host)) = super::super::HOST.get() {
        let deadline = Instant::now() + Duration::from_millis(150);
        while Instant::now() < deadline {
            if let Ok(_lock) = host.submitted.try_lock() {
                super::poll(host);
                if super::PENDING.lock().unwrap_or_else(|e| e.into_inner()).is_empty() { break; }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    flush();
}

pub(super) fn flush() {
    let Some(Some(sender)) = SENDER.get() else { return };
    let (ack, done) = mpsc::channel();
    let mut message = Message::Flush(ack);
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match sender.try_send(message) {
            Ok(()) => { let _ = done.recv_timeout(deadline.saturating_duration_since(Instant::now())); return; }
            Err(TrySendError::Disconnected(_)) => return,
            Err(TrySendError::Full(pending)) => {
                message = pending;
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn write_batches(receiver: Receiver<Message>, file: File, detailed: bool) -> std::io::Result<()> {
    let mut writer = BufWriter::with_capacity(64 * 1024, file);
    let extra = if detailed { "\tissued_calls\targ_records_max\tsuperseded_lists\tlost_lists_total" } else { "" };
    writeln!(writer, "submit_qpc\trecord_frame\tfence\tkind\tpass\tcalls\tknown_bytes\tgpu_ticks\tqueue_hz\tdropped_pairs{extra}")?;
    writer.flush()?;
    let mut wrote = false;
    let mut deadline = Instant::now() + FLUSH;
    loop {
        match receiver.recv_timeout(FLUSH) {
            Ok(Message::Samples(batch)) => {
                write_rows(&mut writer, &batch, detailed)?;
                wrote = true;
            }
            Ok(Message::Flush(ack)) => {
                writer.flush()?;
                wrote = false;
                let _ = ack.send(());
            }
            Err(RecvTimeoutError::Disconnected) => return writer.flush(),
            Err(RecvTimeoutError::Timeout) => (),
        }
        if wrote && Instant::now() >= deadline {
            writer.flush()?;
            wrote = false;
            deadline = Instant::now() + FLUSH;
        }
    }
}

fn write_rows(writer: &mut impl Write, batch: &Batch, detailed: bool) -> std::io::Result<()> {
    let mut rows: BTreeMap<(&str, &str), (u64, u64, u64)> = BTreeMap::new();
    for (op, &[begin, end]) in batch.entries.iter().zip(&batch.ticks) {
        if begin == 0 || end < begin { continue; }
        let row = rows.entry((op.kind, op.name.as_str())).or_default();
        row.0 += 1;
        row.1 += op.bytes;
        row.2 += end - begin;
    }
    for key in batch.coverage.keys() { rows.entry(*key).or_default(); }
    for ((kind, name), (count, bytes, ticks)) in rows {
        write!(writer, "{}\t{}\t{}\t{kind}\t{name}\t{count}\t{bytes}\t{ticks}\t{}\t{}",
            batch.qpc, batch.frame, batch.fence, batch.hz, batch.dropped)?;
        if detailed {
            let (issued, max_records) = batch.coverage.get(&(kind, name)).copied().unwrap_or_default();
            write!(writer, "\t{issued}\t{max_records}\t{}\t{}", batch.superseded, LOST.load(Ordering::Relaxed))?;
        }
        writeln!(writer)?;
    }
    Ok(())
}
