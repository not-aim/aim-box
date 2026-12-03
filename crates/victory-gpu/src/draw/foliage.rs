//! Bounded draw-time texture audit for the verified foliage material records.
//! On these pixel programs, user dword 14 is the byte offset in table 0+688.
//! The three SRV indices are the first three dwords there (see their DXIL).
use super::{BAKE_UPLOAD, BakeList, BakeSync, HostPipeline, Root, State};
use crate::descriptor::{Heap, View};
use crate::object::This;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

struct Audit {
    dir: PathBuf,
    done: AtomicBool,
    seen: Mutex<HashSet<(u64, String, u32)>>,
}

static AUDIT: LazyLock<Option<Audit>> = LazyLock::new(|| {
    let dir = PathBuf::from(std::env::var_os("VICTORY_FOLIAGE_TEXTURE_MAP")?);
    std::fs::create_dir_all(&dir).ok()?;
    Some(Audit {
        dir,
        done: AtomicBool::new(false),
        seen: Mutex::new(HashSet::new()),
    })
});

const TREE_DETAIL_PIXEL: &str = "6539386abadf88c7";
static REPAIR: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("VICTORY_FOLIAGE_RESIDENCY").is_some_and(|v| v == "1"));

pub(super) fn bind(state: &State, pipeline: &HostPipeline) {
    if AUDIT.is_none() && !*REPAIR {
        return;
    }
    let frame = crate::frame::current();
    let audit = AUDIT
        .as_ref()
        .filter(|a| frame.is_multiple_of(60) && !a.done.load(Ordering::Relaxed));
    if audit.is_none() && !*REPAIR {
        return;
    }
    let Some(stage) = pipeline.stages.iter().find(|s| s.shader.stage == "pixel") else {
        return;
    };
    let hash = stage.shader.hash.as_str();
    let repair = *REPAIR && hash == TREE_DETAIL_PIXEL;
    if audit.is_none() && !repair {
        return;
    }
    let samplers = match hash {
        "d9fcb8a4425fc59b" | "823fea5847ec6d4d" => [82, 67, 67],
        "64ea0f3428db6a24" | "6539386abadf88c7" | "19e772d858b4a688" => [82, 67, 75],
        _ => return,
    };
    let Some(root) = stage
        .translated()
        .host
        .user_data
        .iter()
        .find(|u| u.index == 14)
    else {
        return;
    };
    let offset = state.user_value(false, root.slot, root.root, root.dword);
    let Some(Root::Table(table)) = state.roots_ref(false).first() else {
        return;
    };
    let Some(material_table) = table.checked_add(688 * 4) else { return };
    let Some((base, length)) = crate::descriptor::view(material_table)
        .as_ref()
        .and_then(crate::descriptor::host::buffer_range)
    else {
        return;
    };
    if u64::from(offset) + 12 > length {
        return;
    }
    let Some(address) = base.checked_add(u64::from(offset)) else {
        return;
    };
    let mut record = [0; 12];
    if !crate::host::read_into(address as *const u8, &mut record) {
        return;
    }
    let Some(views) = state
        .heaps
        .iter()
        .copied()
        .filter(|&h| h != 0)
        .map(|h| crate::descriptor::heap(h as This))
        .find(|h| !h.samplers())
    else {
        return;
    };
    if repair {
        // This program loads the auxiliary BC1 SRV from material byte 8.
        restore_detail(state, views, frame, offset, texture_index(&record[8..12]));
    }
    let Some(audit) = audit else { return };
    let sampler_heap = state
        .heaps
        .iter()
        .copied()
        .filter(|&h| h != 0)
        .map(|h| crate::descriptor::heap(h as This))
        .find(|h| h.samplers());
    {
        let mut seen = audit.seen.lock().unwrap_or_else(|e| e.into_inner());
        if !seen.insert((frame / 300, hash.to_owned(), offset)) {
            return;
        }
        if seen.len() >= 128 {
            audit.done.store(true, Ordering::Relaxed);
        }
    }
    for (i, word) in record.chunks_exact(4).enumerate() {
        let value = u32::from_le_bytes(word.try_into().expect("one index"));
        let slot = texture_index(word);
        let sampler = samplers[i];
        let sample = sampler_heap
            .and_then(|h| h.handle(sampler))
            .and_then(crate::descriptor::view);
        let host_sampler = match sample.as_ref() {
            Some(View::ConsoleSampler(words)) => Some(crate::sampler::console(words)),
            Some(View::Sampler(words)) => {
                // The port stores D3D12_SAMPLER_DESC in these 13 words.
                Some(unsafe {
                    words
                        .as_ptr()
                        .cast::<windows::Win32::Graphics::Direct3D12::D3D12_SAMPLER_DESC>()
                        .read_unaligned()
                })
            }
            _ => None,
        };
        let traced = slot_details(views, slot, &audit.dir);
        tracing::info!(frame, shader=hash, material_offset=offset, byte=i*4, value, slot, sampler, ?host_sampler, details=%traced, "foliage material texture");
    }
}

fn texture_index(word: &[u8]) -> u32 {
    u32::from_le_bytes(word.try_into().expect("one material dword")) & 0x07ff_ffff
}

fn restore_detail(state: &State, heap: &Heap, frame: u64, offset: u32, slot: u32) {
    let Some(host) = heap.host() else { return };
    if !host.slot_unmade(slot) {
        return;
    }
    let Some(handle) = heap.handle(slot) else {
        return;
    };
    let Some((View::Placed(false, res, view), key)) = host.prepare_bake_slot(slot, handle) else {
        return;
    };
    let format = if view[0] == 0 { res[8] } else { view[0] };
    if res[0] != 3 || !(70..=72).contains(&format) {
        return;
    }
    // An unmapped streaming page or a failed allocation may become ready later.
    // Retry per descriptor revision, at most once per eight frames.
    static ATTEMPTS: LazyLock<Mutex<(u64, HashSet<(u64, u64)>)>> =
        LazyLock::new(|| Mutex::new((0, HashSet::new())));
    {
        let mut attempts = ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner());
        if attempts.0 != frame / 8 {
            attempts.0 = frame / 8;
            attempts.1.clear();
        }
        if !attempts.1.insert((handle, key)) {
            return;
        }
    }
    let address = u64::from(view[10]) | (u64::from(view[11]) << 32);
    let first = crate::resource::first_mip(&view);
    let Some(len) = crate::resource::placed_bytes_from(&res, first) else {
        return;
    };
    if crate::texture::mapped_bytes(address as *const u8, len as usize) == 0 {
        return;
    }
    let Some(gpu) = crate::host::host() else {
        return;
    };
    let mut owned = BAKE_UPLOAD.lock().unwrap_or_else(|e| e.into_inner());
    if !host.slot_unmade(slot) || !host.slot_still_at(handle, key) {
        return;
    }
    if owned.is_none() {
        let Ok(list) = gpu.new_list() else { return };
        *owned = Some(BakeList(list));
    }
    let Some(BakeList(list)) = owned.as_ref() else {
        return;
    };
    let began = std::time::Instant::now();
    let mut sync = BakeSync {
        publish: Vec::new(),
        keep: Vec::new(),
    };
    let previous = crate::texture::BAKING.replace(true);
    state.bring_indexed_sources(list, heap, host, &mut sync, [slot]);
    crate::texture::BAKING.set(previous);
    sync.finish(gpu, list, host);
    let exact = host.slot_still_at(handle, key) && host.texture_slot_made_from(slot, handle);
    static OBSERVED: AtomicU64 = AtomicU64::new(0);
    let n = OBSERVED.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= 32 || n.is_power_of_two() {
        tracing::info!(
            frame,
            shader = TREE_DETAIL_PIXEL,
            material_offset = offset,
            slot,
            title_address = address,
            width = res[4],
            height = res[6],
            format,
            first,
            before_null = true,
            after_exact = exact,
            elapsed_us = began.elapsed().as_micros() as u64,
            attempt = n,
            "foliage detail at draw"
        );
    }
}

fn slot_details(heap: &Heap, slot: u32, dir: &Path) -> String {
    let Some(handle) = heap.handle(slot) else {
        return "outside title heap".into();
    };
    let Some(view) = crate::descriptor::view(handle) else {
        return "no title view".into();
    };
    let Some(host) = heap.host() else {
        return "no host heap".into();
    };
    let same = host.texture_slot_made_from(slot, handle);
    let shown = if same { "exact" } else if host.slot_unmade(slot) { "null" } else { "other" };
    let (address, desc, width, height, format, first) = match &view {
        View::Placed(false, r, v) if r[0] == 3 => {
            // A complete 56-byte ResourceDesc, as in descriptor::host::placed_texture.
            let desc = unsafe {
                r.as_ptr()
                    .cast::<crate::resource::ResourceDesc>()
                    .read_unaligned()
            };
            (
                u64::from(v[10]) | u64::from(v[11]) << 32,
                desc,
                r[4],
                r[6],
                if v[0] != 0 { v[0] } else { r[8] },
                crate::resource::first_mip(v),
            )
        }
        View::Shader(resource, srv) => {
            let Some((address, desc)) = crate::resource::texture_memory(*resource as This) else {
                return format!("same={same} host={shown} title={view:?}");
            };
            let r = unsafe {
                std::ptr::from_ref(&desc)
                    .cast::<[u32; 14]>()
                    .read_unaligned()
            };
            (
                address as u64,
                desc,
                r[4],
                r[6],
                srv.as_ref().filter(|v| v[0] != 0).map_or(r[8], |v| v[0]),
                srv.as_ref().map_or(0, |v| crate::resource::first_mip(v)),
            )
        }
        _ => return format!("same={same} host={shown} title={view:?}"),
    };
    let preview = material_mip(dir, slot, address, &desc, [width, height], format, first);
    format!(
        "same={same} title_address={address:#x} size={width}x{height} format={format} first={first} host={shown} mip={}",
        preview.as_deref().unwrap_or("unavailable")
    )
}

fn material_mip(
    dir: &Path,
    slot: u32,
    address: u64,
    desc: &crate::resource::ResourceDesc,
    [width, height]: [u32; 2],
    format: u32,
    first: u32,
) -> Option<String> {
    let texture = crate::resource::texture_layout(desc)?;
    let plane = texture.planes.first()?;
    let element = victory_formats::texture::format(format)?;
    let (mip, dimensions) = plane
        .layout
        .mips
        .iter()
        .enumerate()
        .skip(first as usize)
        .find(|(m, _)| (width.max(height) >> *m).max(1) <= 96)?;
    let w = (width >> mip).max(1);
    let h = (height >> mip).max(1);
    let mut blocks = Vec::new();
    let mut pages: HashMap<u64, Box<[u8; 4096]>> = HashMap::new();
    for y in 0..dimensions.height {
        for x in 0..dimensions.width {
            let offset = plane
                .offset
                .checked_add(plane.layout.offset(mip as u32, x, y, 0).ok()?)?;
            let at = address.checked_add(offset)?;
            let base = at & !4095;
            if let std::collections::hash_map::Entry::Vacant(entry) = pages.entry(base) {
                let mut page = Box::new([0; 4096]);
                if !crate::host::read_into(base as *const u8, &mut page[..]) {
                    return None;
                }
                entry.insert(page);
            }
            let start = (at - base) as usize;
            blocks.extend_from_slice(
                pages
                    .get(&base)?
                    .get(start..start + element.bytes as usize)?,
            );
        }
    }
    if blocks.len()
        != (w.div_ceil(element.block) * h.div_ceil(element.block) * element.bytes) as usize
    {
        return None;
    }
    let hash = blake3::hash(&blocks).to_hex();
    let name = format!(
        "slot-{slot}-f{format}-{w}x{h}-m{mip}-{}.blocks",
        &hash[..16]
    );
    let path = dir.join(&name);
    if !path.is_file() {
        std::fs::write(path, blocks).ok()?;
    }
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::*;

    fn read_detail_mip(gpu: &crate::host::Host, copy: &crate::resource::HostTexture) -> Vec<u8> {
        let list = gpu.new_list().expect("a readback list");
        let state = D3D12_RESOURCE_STATES(crate::host::legal_state(
            &copy.texture,
            copy.state.load(Ordering::Relaxed),
        ) as i32);
        let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
        // The test owns this texture and the upload has finished.
        unsafe {
            if state != src {
                list.list
                    .ResourceBarrier(&[crate::host::transition(&copy.texture, state, src)])
            }
        }
        let sub = 4 - copy.base;
        let mut foot = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut size = 0;
        // SAFETY: the source is held by the test. Dest and copy locations live through submission.
        let buffer = unsafe {
            gpu.device.GetCopyableFootprints(&copy.texture.GetDesc(), sub, 1, 0, Some(&mut foot), None, None, Some(&mut size));
            let buffer = gpu.read_back_buffer(size).expect("texture readback");
            let dest = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: foot },
            };
            let source = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&copy.texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: sub },
            };
            list.list.CopyTextureRegion(&dest, 0, 0, 0, &source, None);
            buffer
        };
        unsafe {
            if state != src {
                list.list
                    .ResourceBarrier(&[crate::host::transition(&copy.texture, src, state)])
            }
        }
        list.close();
        gpu.execute_sync_internal(&list);
        assert_eq!((foot.Footprint.Width, foot.Footprint.Height), (64, 64));
        let mut mapped = std::ptr::null_mut();
        let mut blocks = Vec::new();
        // BC1 stores 16 rows of 16 eight-byte blocks in a 64-square mip.
        unsafe {
            buffer
                .Map(0, None, Some(&mut mapped))
                .expect("completed readback");
            for row in 0..16 {
                let offset = foot.Offset as usize + row * foot.Footprint.RowPitch as usize;
                blocks.extend_from_slice(std::slice::from_raw_parts(
                    mapped.cast::<u8>().add(offset),
                    128,
                ));
            }
            buffer.Unmap(0, None);
        }
        blocks
    }

    #[test]
    fn tree_detail_publishes_a_backed_bc1_view_before_its_draw() {
        let Some(gpu) = crate::host::host() else {
            assert!(std::env::var_os("VICTORY_TEST_FOLIAGE_BC1_MIP").is_none(), "D3D12 device required for captured mip validation");
            return;
        };
        // The heap ABI is four description words followed by an optional
        // placement address and size. An ordinary shader-visible view heap.
        let desc = [0u32, 8, 1, 0, 0, 0, 0, 0];
        let mut raw = std::ptr::null();
        assert_eq!(
            crate::descriptor::create_heap(
                std::ptr::null(),
                desc.as_ptr().cast(),
                &crate::resource::PAGEABLE_IIDS[0],
                &mut raw
            ),
            crate::object::S_OK
        );
        let heap = crate::descriptor::heap(raw);
        let host = heap.host().expect("test heap on the host GPU");
        let handle = heap.handle(4).unwrap();
        let mut bytes = vec![0x7eu8; (1 << 20) + (64 << 10)];
        let at = (bytes.as_ptr() as u64).next_multiple_of(64 << 10);
        // The descriptor shape from the observed 1024-square tree detail,
        // including the first resident mip and the six readable levels.
        let resource = [
            3, 0, 0, 0, 1024, 0, 1024, 0x9_0001, 71, 1, 0, 261, 0x30_0000, 0,
        ];
        let blocks: Vec<u8> = match std::env::var_os("VICTORY_TEST_FOLIAGE_BC1_MIP") {
            Some(path) => std::fs::read(path).expect("captured 64-square BC1 mip"),
            None => (0..2048).map(|i| (i ^ (i >> 7)) as u8).collect(),
        };
        assert_eq!(blocks.len(), 2048);
        // Place every block where the title's tiled resource layout specifies.
        let desc = unsafe {
            resource
                .as_ptr()
                .cast::<crate::resource::ResourceDesc>()
                .read_unaligned()
        };
        let layout = crate::resource::texture_layout(&desc).unwrap();
        let plane = &layout.planes[0];
        let start = (at - bytes.as_ptr() as u64 + plane.offset) as usize;
        for (i, block) in blocks.chunks_exact(8).enumerate() {
            let pos = start
                + plane
                    .layout
                    .offset(4, (i % 16) as u32, (i / 16) as u32, 0)
                    .unwrap() as usize;
            bytes[pos..pos + 8].copy_from_slice(block);
        }
        let mut view = [0u32; 16];
        view[..6].copy_from_slice(&[71, 4, 5768, 0, 3, 6]);
        (view[10], view[11]) = (at as u32, (at >> 32) as u32);
        let mut record = [0u32; 8];
        crate::descriptor::create_placed_srv(
            std::ptr::null(),
            &resource,
            &view,
            record.as_mut_ptr() as u64,
        );
        // A title that copies its descriptor as bytes can reach the draw
        // before its corresponding shader-visible host slot has been filled.
        unsafe { std::ptr::copy_nonoverlapping(record.as_ptr(), handle as *mut u32, record.len()) };
        assert!(host.slot_unmade(4));
        let state = State::default();
        restore_detail(&state, heap, 1560, 47589120, 4);
        assert!(host.texture_slot_made_from(4, handle));
        restore_detail(&state, heap, 1560, 47581888, 4);
        assert!(host.texture_slot_made_from(4, handle));
        assert!(host.slot_unmade(5));
        let original = crate::descriptor::view(handle).unwrap();
        let Some(View::Shader(resource, _)) = crate::descriptor::host::placed_texture(&original)
        else {
            panic!("placed texture has no host resource")
        };
        let copy = crate::resource::host_copy(resource as This).unwrap();
        let readback = read_detail_mip(gpu, &copy);
        assert_eq!(
            blake3::hash(&readback),
            blake3::hash(&blocks),
            "GPU copy differs from the source mip"
        );
        eprintln!(
            "D3D12 tree detail: unmade -> exact descriptor; {} bytes read from GPU, BLAKE3 {}",
            readback.len(),
            blake3::hash(&readback)
        );
        crate::object::slot::<extern "system" fn(This) -> u32>(raw, 0x10)(raw);
    }
}
