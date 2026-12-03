//! Duration of readback batches on the relay's own queue. The existing
//! CPU consumer waits for the copy before touching mapped staging memory.
use super::*;
use std::io::Write;

pub(super) struct Clock {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    frequency: u64,
    output: std::fs::File,
}

impl Clock {
    pub(super) fn open(host: &Host, copy_queue: Option<&ID3D12CommandQueue>) -> Option<Self> {
        let dest = std::path::PathBuf::from(std::env::var_os("VICTORY_D3D12_PROFILE")?);
        if dest.as_os_str().is_empty() { return None; }
        // SAFETY: feature and queue frequency queries are on the device owning the list.
        unsafe {
            let kind = if copy_queue.is_some() {
                let mut opts = D3D12_FEATURE_DATA_D3D12_OPTIONS3::default();
                host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS3, (&raw mut opts).cast(), size_of_val(&opts) as u32).ok()?;
                if !opts.CopyQueueTimestampQueriesSupported.as_bool() { return None; }
                D3D12_QUERY_HEAP_TYPE_COPY_QUEUE_TIMESTAMP
            } else {
                D3D12_QUERY_HEAP_TYPE_TIMESTAMP
            };
            let frequency = copy_queue.unwrap_or(&host.queue).GetTimestampFrequency().ok().filter(|hz| *hz != 0)?;
            let mut heap = None;
            host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: kind, Count: 2, NodeMask: 0 }, &mut heap).ok()?;
            let mut output = std::fs::File::create(dest.with_extension("relay.tsv")).ok()?;
            writeln!(output, "submit_qpc\trecord_frame\tcopies\tbytes\tticks\tqueue_hz").ok()?;
            Some(Self { heap: heap?, readback: host.read_back_buffer(16)?, frequency, output })
        }
    }

    pub(super) fn begin(&self, list: &ID3D12GraphicsCommandList) {
        // SAFETY: this relay has a single list and waits for its preceding fetch.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0); }
    }

    pub(super) fn end(&self, list: &ID3D12GraphicsCommandList) {
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &self.readback, 0);
        }
    }

    pub(super) fn report(&self, fence: &ID3D12Fence, sent: u64, qpc: i64, frame: u64, copies: usize, bytes: u64) {
        // SAFETY: the ordinary relay fence follows the resolve on this queue.
        unsafe {
            let done = fence.GetCompletedValue();
            if done < sent || done == u64::MAX { return; }
            let mut data = std::ptr::null_mut();
            if self.readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data)).is_err() { return; }
            if !data.is_null() {
                let pair = std::slice::from_raw_parts(data.cast::<u64>(), 2);
                if let Some(elapsed) = pair[1].checked_sub(pair[0]) {
                    let _ = writeln!(&self.output, "{qpc}\t{frame}\t{copies}\t{bytes}\t{elapsed}\t{}", self.frequency);
                }
            }
            self.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
        }
    }
}
