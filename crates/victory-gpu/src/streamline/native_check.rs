use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::{Common::DXGI_FORMAT_R8G8B8A8_UNORM, *};
use windows::core::{Error, Result};

/// Exercise the game's D3D12 device, render-target allocation and submission at the requested
/// extent without initializing NGX. Verify an actual pixel at the lower right of the target.
pub fn native_check(size: [u32; 2]) -> Result<String> {
    use windows::Win32::Foundation::E_FAIL;
    let [width, height] = size;
    if !matches!(size, [1920, 1080] | [2560, 1440] | [3440, 1440]) {
        return Err(Error::new(E_FAIL, "unsupported native output size"));
    }
    let host = crate::host::host().ok_or_else(|| Error::new(E_FAIL, "no host D3D12 device"))?;
    if !host.mesh_shaders() {
        return Err(Error::new(E_FAIL, "the native renderer requires mesh shaders and shader model 6.6"));
    }
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let target = super::texture(&host.device, size, format, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_RENDER_TARGET.0 as u32)?;
    let pitch = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
    let readback = host.read_back_buffer(u64::from(pitch)).ok_or_else(|| Error::new(E_FAIL, "no readback buffer"))?;
    let list = host.new_list()?;
    // SAFETY: the target and readback outlive the submission and its fence. The
    // copy locations borrow their resource pointers and the footprint holds one pixel.
    unsafe {
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&target),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&readback),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT { Format: format, Width: 1, Height: 1, Depth: 1, RowPitch: pitch },
            }},
        };
        let corner = D3D12_BOX { left: width - 1, top: height - 1, front: 0, right: width, bottom: height, back: 1 };
        list.list.ClearRenderTargetView(host.rtv(Some(&target), None), &[1.0, 0.0, 1.0, 1.0], None);
        list.list.ResourceBarrier(&[crate::host::transition(&target, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
        list.list.CopyTextureRegion(&dst, 0, 0, 0, &src, Some(&corner));
        list.close();
        host.execute_sync_internal(&list);
        host.device.GetDeviceRemovedReason()?;
        let mut data = std::ptr::null_mut();
        readback.Map(0, Some(&D3D12_RANGE { Begin: 0, End: 4 }), Some(&mut data))?;
        let valid = !data.is_null() && data.cast::<[u8; 4]>().read() == [255, 0, 255, 255];
        readback.Unmap(0, Some(&D3D12_RANGE::default()));
        if !valid {
            return Err(Error::new(E_FAIL, "native render-target readback mismatch"));
        }
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(host.device.GetAdapterLuid())?;
        let name = adapter.GetDesc1()?.Description;
        Ok(String::from_utf16_lossy(&name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())]))
    }
}
