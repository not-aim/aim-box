//! Sample the clock-keeping dispatch on its own compute queue. Its time can
//! overlap graphics and frame generation, so it has a separate output file.
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

pub(super) struct Samples {
    _heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    marked: [Option<ID3D12CommandList>; 1],
    hz: u64,
    pending: Option<(u64, u128)>,
    file: std::fs::File,
}

impl Samples {
    pub(super) fn open(
        device: &ID3D12Device, queue: &ID3D12CommandQueue, allocator: &ID3D12CommandAllocator,
        root: &ID3D12RootSignature, pso: &ID3D12PipelineState, sum: &ID3D12Resource,
    ) -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("VICTORY_D3D12_PROFILE")?).with_extension("awake.tsv");
        if path.file_stem()?.is_empty() { return None; }
        // SAFETY: this list runs one copy of the regular dispatch. Its allocator,
        // root signature, buffer and PSO outlive the loop that submits the list.
        unsafe {
            let hz = queue.GetTimestampFrequency().ok().filter(|hz| *hz != 0)?;
            let mut heap = None;
            device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
                Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0,
            }, &mut heap).ok()?;
            let heap: ID3D12QueryHeap = heap?;
            let mut output = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER, Width: 16, Height: 1,
                    DepthOrArraySize: 1, MipLevels: 1, Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..Default::default()
                }, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut output,
            ).ok()?;
            let readback: ID3D12Resource = output?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(
                0, D3D12_COMMAND_LIST_TYPE_COMPUTE, allocator, pso,
            ).ok()?;
            list.SetComputeRootSignature(root);
            list.SetComputeRootUnorderedAccessView(0, sum.GetGPUVirtualAddress());
            list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            list.Dispatch(1, 1, 1);
            list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &readback, 0);
            list.Close().ok()?;
            let mut file = std::fs::File::create(path).ok()?;
            writeln!(file, "submit_unix_us\tdispatch_index\tticks\tqueue_hz").ok()?;
            Some(Self { _heap: heap, readback, marked: [Some(list.cast().ok()?)], hz, pending: None, file })
        }
    }

    pub(super) fn list(&mut self, next: u64, fence: &ID3D12Fence) -> Option<&[Option<ID3D12CommandList>]> {
        if let Some((sent, at)) = self.pending {
            // SAFETY: read the pair only after the queue signalled behind ResolveQueryData.
            let complete = unsafe { fence.GetCompletedValue() };
            if complete == u64::MAX || complete < sent { return None; }
            self.pending = None;
            let mut data = std::ptr::null_mut();
            unsafe {
                if self.readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 16 }), Some(&mut data)).is_ok() {
                    if !data.is_null() {
                        let ticks = std::slice::from_raw_parts(data.cast::<u64>(), 2);
                        if let Some(elapsed) = ticks[1].checked_sub(ticks[0]) {
                            let _ = writeln!(self.file, "{at}\t{sent}\t{elapsed}\t{}", self.hz);
                        }
                    }
                    self.readback.Unmap(0, Some(&D3D12_RANGE { Begin: 0, End: 0 }));
                }
            }
        }
        if next % 128 != 1 { return None; }
        let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_micros();
        self.pending = Some((next, at));
        Some(&self.marked)
    }
}
