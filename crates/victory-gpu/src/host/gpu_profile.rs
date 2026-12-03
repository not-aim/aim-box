//! Opt-in timestamp pairs on the direct queue. Recording is sampled; ordinary
//! fence signals retire the readbacks and no extra queue waits are introduced.
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use super::{Host, HostList, host};
use crate::pipeline::host::HostPipeline;

mod compute;
mod writer;

const PAIRS: usize = 4096;

fn compute_output() -> Option<&'static std::path::PathBuf> {
    static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("NOTAIM_DISPATCH_PROFILE")
        .filter(|value| !value.is_empty()).map(Into::into)).as_ref()
}

fn output() -> Option<&'static std::path::PathBuf> {
    if let Some(path) = compute_output() { return Some(path); }
    static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| std::env::var_os("VICTORY_D3D12_PROFILE").filter(|v| !v.is_empty()).map(Into::into)).as_ref()
}

pub(super) fn enabled() -> bool { output().is_some() }

pub(crate) fn sampling() -> bool {
    if output().is_none() { return false; }
    static EVERY: OnceLock<u64> = OnceLock::new();
    let every = *EVERY.get_or_init(|| std::env::var("VICTORY_D3D12_PROFILE_EVERY")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(16).max(1));
    crate::frame::current().is_multiple_of(every)
}

struct Buffers {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
}

static FREE: Mutex<Vec<Buffers>> = Mutex::new(Vec::new());

struct Queries(Option<Buffers>);

impl Drop for Queries {
    fn drop(&mut self) {
        let mut pool = FREE.lock().unwrap_or_else(|e| e.into_inner());
        if pool.len() < 96 {
            if let Some(buffers) = self.0.take() { pool.push(buffers); }
        }
    }
}

impl Queries {
    fn take() -> Option<Arc<Self>> {
        if let Some(buffers) = FREE.lock().unwrap_or_else(|e| e.into_inner()).pop() {
            return Some(Arc::new(Self(Some(buffers))));
        }
        let host = host()?;
        let mut heap = None;
        // SAFETY: a new timestamp heap and readback buffer for this device.
        unsafe { host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: (PAIRS * 2) as u32, NodeMask: 0,
        }, &mut heap) }.ok()?;
        Some(Arc::new(Self(Some(Buffers { heap:heap?, back:host.read_back_buffer((16*PAIRS) as u64)? }))))
    }

    fn buffers(&self) -> &Buffers { self.0.as_ref().unwrap() }
}

#[derive(Clone)]
struct Entry { kind: &'static str, name: String, bytes: u64 }

#[derive(Clone)]
struct Packet {
    gpu: Arc<Queries>,
    names: Arc<Vec<Entry>>,
    frame: u64,
    dropped: usize,
    /// Software counts for sampled host commands, including pairs that did
    /// not fit in the heap or whose timestamps were invalid.
    coverage: Arc<BTreeMap<(&'static str, &'static str), (u64, u64)>>,
}

#[derive(Default)]
pub(super) struct Recording { packet: Option<Packet>, closed: bool }

pub(crate) struct Scope<'a> {
    list: &'a ID3D12GraphicsCommandList,
    gpu: Arc<Queries>,
    end: u32,
}

impl Drop for Scope<'_> {
    fn drop(&mut self) {
        // SAFETY: each caller scopes the command markers inside its open list.
        unsafe { self.list.EndQuery(&self.gpu.buffers().heap, D3D12_QUERY_TYPE_TIMESTAMP, self.end); }
    }
}

impl Recording {
    pub(super) fn has_samples(&self) -> bool { self.packet.is_some() }

    pub(super) fn begin<'a>(&mut self, list: &'a ID3D12GraphicsCommandList, kind: &'static str, name: impl FnOnce() -> String, bytes: u64) -> Option<Scope<'a>> {
        if compute_output().is_some() { return None; }
        self.record(list, kind, name, bytes, None)
    }

    fn record<'a>(&mut self, list: &'a ID3D12GraphicsCommandList, kind: &'static str, name: impl FnOnce() -> String, bytes: u64, compute: Option<(&'static str, u32)>) -> Option<Scope<'a>> {
        if self.closed || !sampling() { return None; }
        if self.packet.is_none() {
            let Some(gpu) = Queries::take() else {
                static WARNED: std::sync::Once = std::sync::Once::new();
                WARNED.call_once(|| tracing::warn!("GPU timing allocation failed; dispatch profile coverage is incomplete"));
                return None;
            };
            self.packet = Some(Packet { gpu, names: Arc::new(Vec::new()), frame: crate::frame::current(),
                dropped:0, coverage: Default::default() });
        }
        let p = self.packet.as_mut()?;
        if let Some((hash, max_records)) = compute {
            let counts = Arc::get_mut(&mut p.coverage)?.entry((kind, hash)).or_default();
            counts.0 += 1;
            counts.1 += u64::from(max_records);
        }
        let at = p.names.len();
        if at >= PAIRS { p.dropped += 1; return None; }
        Arc::get_mut(&mut p.names)?.push(Entry { kind, name:name(), bytes });
        let start = 2 * at as u32;
        // SAFETY: timestamp queries have no BeginQuery. Each pair owns two slots.
        unsafe { list.EndQuery(&p.gpu.buffers().heap, D3D12_QUERY_TYPE_TIMESTAMP, start); }
        Some(Scope { list, gpu:p.gpu.clone(), end:start+1 })
    }

    pub(super) fn close(&mut self, list: &ID3D12GraphicsCommandList) {
        if self.closed { return; }
        if let Some(p) = &self.packet {
            let buffers = p.gpu.buffers();
            // SAFETY: the end of the recording; every reserved pair has both stamps.
            unsafe { list.ResolveQueryData(&buffers.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, (p.names.len()*2) as u32, &buffers.back, 0); }
        }
        self.closed = true;
    }
}

impl HostList {
    pub(crate) fn gpu_region(&self, kind: &'static str, name: impl FnOnce() -> String, bytes: u64) -> Option<Scope<'_>> {
        if !sampling() || compute_output().is_some() { return None; }
        self.profile.lock().unwrap_or_else(|e| e.into_inner()).begin(&self.list,kind,name,bytes)
    }

    /// Measure only commands issued to the host. A counted ExecuteIndirect
    /// reads its actual count on the card, so report its upper bound.
    pub(crate) fn shader_region(&self, pipeline: &HostPipeline, indirect: Option<(u32, bool)>) -> Option<Scope<'_>> {
        if !sampling() { return None; }
        if compute_output().is_none() {
            let kind = if indirect.is_some() { "indirect" } else { "dispatch" };
            return self.gpu_region(kind, || pipeline.name.clone(), 0);
        }
        if !pipeline.compute { return None; }
        let label = shader_label(pipeline);
        let (kind, max_records) = match indirect {
            None => ("cs_direct", 1),
            Some((max, false)) => ("cs_indirect", max),
            Some((max, true)) => ("cs_indirect_counted", max),
        };
        self.compute_region(kind, label, max_records)
    }

    pub(crate) fn held_region(&self, pass: Option<&HeldPass>, records: u32) -> Option<Scope<'_>> {
        match pass {
            Some(HeldPass::Compute(label)) => self.compute_region("cs_indirect", label, records),
            Some(HeldPass::General(name)) => self.gpu_region("indirect", || name.clone(), 0),
            None => self.gpu_region("indirect", || "held".into(), 0),
        }
    }

    fn compute_region(&self, kind: &'static str, label: &'static str, max_records: u32) -> Option<Scope<'_>> {
        if !sampling() { return None; }
        self.profile.lock().unwrap_or_else(|e| e.into_inner())
            .record(&self.list, kind, || label.to_owned(), 0, Some((label, max_records)))
    }
}

fn shader_label(pipeline: &HostPipeline) -> &'static str {
    compute::label(pipeline.stages.first().map(|stage| stage.shader.hash.as_str()))
}

pub(crate) enum HeldPass { General(String), Compute(&'static str) }

/// A merged run is sampled when emitted; keep its compute identity even if
/// the first record was prepared before a sampled frame.
pub(crate) fn held_pass(pipeline: &HostPipeline) -> Option<HeldPass> {
    if compute_output().is_some() {
        pipeline.compute.then(|| HeldPass::Compute(shader_label(pipeline)))
    } else {
        sampling().then(|| HeldPass::General(pipeline.name.clone()))
    }
}

struct Submitted { packet: Packet, fence: u64, qpc: i64, superseded: u64 }
static PENDING: LazyLock<Mutex<HashMap<usize,Submitted>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn qpc() -> i64 {
    let mut value = 0;
    // SAFETY: valid output address.
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut value); }
    value
}

/// Copy the completed timestamps while the submission lock excludes replay
/// of the same closed list. The background writer never receives GPU objects.
fn log(host: &Host, item: &Submitted) {
    static FREQ: OnceLock<Option<u64>> = OnceLock::new();
    let Some(hz) = *FREQ.get_or_init(|| unsafe { host.queue.GetTimestampFrequency() }.ok().filter(|&v| v != 0)) else {
        writer::missed();
        return;
    };
    let p = &item.packet;
    let n = p.names.len();
    let range = D3D12_RANGE { Begin: 0, End: n * 16 };
    let back = &p.gpu.buffers().back;
    let mut address = std::ptr::null_mut();
    // SAFETY: the fence has completed and the lock prevents another execution
    // overwriting these particular slots until the CPU copy is complete.
    let ticks = unsafe {
        if back.Map(0, Some(&range), Some(&mut address)).is_err() {
            writer::missed();
            return;
        }
        let ticks = std::slice::from_raw_parts(address.cast::<[u64; 2]>(), n).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        ticks
    };
    writer::submit(writer::Batch {
        entries: p.names.clone(), coverage: p.coverage.clone(), ticks,
        qpc: item.qpc, frame: p.frame, fence: item.fence, hz,
        dropped: p.dropped, superseded: item.superseded,
    });
}

/// Called before a new execution while holding Host::submitted: no GPU wait.
pub(super) fn poll(host: &Host) {
    if output().is_none() { return; }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.is_empty() { return; }
    let completed = unsafe { host.fence.GetCompletedValue() };
    if completed == u64::MAX { return; } // device lost
    pending.retain(|_,item| {
        if item.fence > completed { return true; }
        log(host,item); false
    });
}

/// Register the fence immediately after enqueue. A repeated submission of
/// the same closed list retains only the latest execution on the direct queue.
pub(super) fn submitted(runs: &[&HostList], raw: &[Recording], fence: u64) {
    if output().is_none() { return; }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let tick = qpc();
    let mut remember = |p: &Packet| {
        let key = Arc::as_ptr(&p.gpu) as usize;
        let superseded = pending.get(&key).map_or(0, |previous| previous.superseded + 1);
        pending.insert(key, Submitted { packet:p.clone(), fence, qpc:tick, superseded });
    };
    for r in raw {
        if let Some(p) = &r.packet { remember(p); }
    }
    for list in runs {
        let r = list.profile.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = &r.packet { remember(p); }
    }
}
