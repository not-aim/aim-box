//! Labels for the compute passes measured by the RTX 3060 route profiler.
//! The labels only select reporting buckets; rendering never depends on them.
const CANDIDATES: [&str; 41] = [
    "023439f44041b689",
    "1a77e876755eff12",
    "207bf7d2f14a87e6",
    "2cb480030989538a",
    "3cf39f4495b908d0",
    "409e2cddc90b6d0d",
    "4518151afe8c6c09",
    "60b09004fef7f2f1",
    "64fe9fa3cb71d57f",
    "6b39336022e5e663",
    "71ab19b0a4669299",
    "75bd00da58a1615c",
    "77edaab306206e9a",
    "81dc252c4d183e30",
    "822e62ded676ef45",
    "827b309e779552d7",
    "82a2ad6d07417d36",
    "878933b499cfa14d",
    "8f9eb68d0c6dd5cf",
    "904e7a51e3fab26c",
    "90a0692af4320129",
    "952fd529dd779b27",
    "96d1ef386a0ddcfb",
    "9db486cee396e315",
    "9ffcaff533995118",
    "a567b9ef845fb680",
    "aff8936db59182b7",
    "b5a672a450b321e2",
    "b8e420aac4197681",
    "c7213dc64c67638b",
    "c7aef9c89f12051f",
    "c968414adaaeb93d",
    "ca2c77616107b128",
    "cb90a66c7fe122aa",
    "cd34b8dd52ee5c0c",
    "ced45910ad577dcb",
    "d28b4922384831fe",
    "d3022ba8427bc72c",
    "dd24ff46af3ae6ee",
    "e06a21f3cea46973",
    "f16876929fa64f9f",
];

pub(super) fn label(hash: Option<&str>) -> &'static str {
    match hash {
        Some(hash) => CANDIDATES.binary_search(&hash).map_or("other", |i| CANDIDATES[i]),
        None => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_is_exact_and_searchable() {
        assert!(CANDIDATES.windows(2).all(|pair| pair[0] < pair[1]));
        for hash in CANDIDATES { assert_eq!(label(Some(hash)), hash); }
        assert_eq!(label(Some("3cf39f44")), "other");
        assert_eq!(label(Some("ffffffffffffffff")), "other");
        assert_eq!(label(None), "unknown");
    }

    #[test]
    #[ignore = "requires a D3D12 device and an isolated NOTAIM_DISPATCH_PROFILE output path"]
    fn submitted_dispatch_survives_fence_and_readback() -> windows::core::Result<()> {
        use super::super::{compute_output, host, poll, submitted, HeldPass};
        use windows::Win32::Graphics::Direct3D12::*;
        use windows::core::Interface;

        let out = compute_output().expect("set NOTAIM_DISPATCH_PROFILE for this test process");
        assert!(!out.exists(), "use a fresh path for the test profile");
        let host = host().expect("a D3D12 device");
        let list = host.new_list()?;
        let code = crate::host::compile(r#"[RootSignature("")] [numthreads(1,1,1)] void main() {}"#,
            windows::core::s!("main"), windows::core::s!("cs_5_1"))?;
        let arg_desc = D3D12_INDIRECT_ARGUMENT_DESC { Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH, ..Default::default() };
        let (args, mapped) = host.upload_buffer(32).expect("indirect arguments");
        // SAFETY: args holds two 12-byte Dispatch records and a count at
        // byte 24. Objects referenced by the list live until its fence signals.
        unsafe {
            std::ptr::copy_nonoverlapping([1_u32; 7].as_ptr(), mapped.cast(), 7);
            args.Unmap(0, None);
            let root: ID3D12RootSignature = host.device.CreateRootSignature(0, &code)?;
            let pso: ID3D12PipelineState = host.device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
                ..Default::default()
            })?;
            let mut signature = None;
            host.device.CreateCommandSignature(&D3D12_COMMAND_SIGNATURE_DESC {
                ByteStride: 12, NumArgumentDescs: 1, pArgumentDescs: &arg_desc, NodeMask: 0,
            }, None, &mut signature)?;
            let signature: ID3D12CommandSignature = signature.unwrap();
            list.list.SetComputeRootSignature(&root);
            list.list.SetPipelineState(&pso);
            {
                let _scope = list.compute_region("cs_direct", CANDIDATES[0], 1).unwrap();
                list.list.Dispatch(1, 1, 1);
            }
            {
                let _scope = list.held_region(Some(&HeldPass::Compute(CANDIDATES[0])), 2).unwrap();
                list.list.ExecuteIndirect(&signature, 2, &args, 0, None, 0);
            }
            {
                let _scope = list.compute_region("cs_indirect_counted", "other", 2).unwrap();
                list.list.ExecuteIndirect(&signature, 2, &args, 0, Some(&args), 24);
            }
            list.close();
            host.queue.ExecuteCommandLists(&[Some(list.list.cast()?)]);
            host.queue.Signal(&host.fence, 1)?;
            submitted(&[&list], &[], 1);
            let start = std::time::Instant::now();
            while host.fence.GetCompletedValue() < 1 {
                assert!(start.elapsed().as_secs() < 10, "GPU test fence timed out");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            host.device.GetDeviceRemovedReason()?;
            poll(host);
        }
        super::super::writer::flush();
        let data = std::fs::read_to_string(out).unwrap();
        let rows: Vec<_> = data.lines().skip(1).map(|row| row.split('\t').collect::<Vec<_>>()).collect();
        assert_eq!(rows.len(), 3);
        for (kind, pass, limit) in [("cs_direct", CANDIDATES[0], "1"), ("cs_indirect", CANDIDATES[0], "2"), ("cs_indirect_counted", "other", "2")] {
            let row = rows.iter().find(|row| row[3] == kind).unwrap();
            assert_eq!(row[4], pass);
            assert_eq!(row[5], "1");
            assert!(row[8].parse::<u64>().unwrap() > 0);
            assert_eq!(&row[9..], ["0", "1", limit, "0", "0"]);
        }
        Ok(())
    }
}
