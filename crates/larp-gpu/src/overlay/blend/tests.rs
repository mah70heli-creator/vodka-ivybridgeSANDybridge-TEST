use super::*;
use crate::host::transition;
use windows::core::{Interface, s};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory4};

#[test]
fn overlay_shaders_compile_for_the_present_pass() {
    crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1")).unwrap();
    crate::host::compile(SOURCE, s!("texel"), s!("ps_5_1")).unwrap();
}

// A tiny off-screen WARP draw exercises the actual root signature, viewport,
// scissor, texture addressing, transfer function and hardware blend factors.
#[test]
fn translucent_ink_over_blue_preserves_eight_bit_coverage() -> windows::core::Result<()> {
    // SAFETY: all command resources live through the blocking fence wait.
    unsafe {
        let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>().and_then(|f| f.EnumWarpAdapter::<IDXGIAdapter>()) else {
            eprintln!("no WARP adapter: skipped");
            return Ok(());
        };
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device)?;
        let device = device.unwrap();
        let pass = Pass::new(&device)?;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default())?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
        let rtvs: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV, NumDescriptors: 1, ..Default::default()
        })?;
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
        let make = |format, width, height| -> windows::core::Result<ID3D12Resource> {
            let mut texture = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D, Width: width, Height: height,
                    DepthOrArraySize: 1, MipLevels: 1, Format: format, Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..Default::default()
                }, rt, None, &mut texture,
            )?;
            Ok(texture.unwrap())
        };
        for (i, format) in [DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT].into_iter().enumerate()
        {
            allocator.Reset()?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            let panel = make(DXGI_FORMAT_R8G8B8A8_UNORM, 1, 1)?;
            let view = pass.view(&device, &panel).unwrap();
            let back = make(format, 3, 3)?;
            device.CreateRenderTargetView(&panel, None, rtv);
            // Mid-grey in scRGB distinguishes linearization from copying sRGB.
            let source = if format == DXGI_FORMAT_R16G16B16A16_FLOAT { [0.2, 0.2, 0.2, 0.4] } else { [0.4; 4] };
            list.ClearRenderTargetView(rtv, &source, None);
            list.ResourceBarrier(&[transition(&panel, rt, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE)]);
            device.CreateRenderTargetView(&back, None, rtv);
            list.ClearRenderTargetView(rtv, &[0.0, 0.0, 1.0, 1.0], None);
            let pipeline = pass.make(&device, format)?;
            pass.begin(&list, rtv, &pipeline);
            let white = if format == DXGI_FORMAT_R10G10B10A2_UNORM { 203.0 } else { 0.0 };
            view.draw(&list, Fit { x: 1, y: 1, scale: 1.0, most: 1.0 }, (1, 1), format, white);
            list.ResourceBarrier(&[transition(&back, rt, D3D12_RESOURCE_STATE_COPY_SOURCE)]);
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut bytes = 0;
            device.GetCopyableFootprints(&back.GetDesc(), 0, 1, 0, Some(&mut footprint), None, None, Some(&mut bytes));
            let mut readback: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..crate::poolheap::buffer_desc(bytes) },
                D3D12_RESOURCE_STATE_COPY_DEST, None, &mut readback,
            )?;
            let readback = readback.unwrap();
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&readback),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            let signal = i as u64 + 1;
            queue.Signal(&fence, signal)?;
            fence.SetEventOnCompletion(signal, Default::default())?;
            assert_eq!(fence.GetCompletedValue(), signal);
            let mut data = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut data))?;
            let row = data.cast::<u8>().add(footprint.Footprint.RowPitch as usize);
            let words = std::slice::from_raw_parts(row.cast::<u32>(), 3);
            match format {
                DXGI_FORMAT_R8G8B8A8_UNORM => assert_eq!(words, &[0xffff0000, 0xffff6666, 0xffff0000]),
                DXGI_FORMAT_B8G8R8A8_UNORM => assert_eq!(words, &[0xff0000ff, 0xff6666ff, 0xff0000ff]),
                DXGI_FORMAT_R10G10B10A2_UNORM => {
                    let expected = ((crate::hdr::pq_word([255; 3], white) & 1023) as f32 * 0.4).round() as u32;
                    assert!((words[1] & 1023).abs_diff(expected) <= 1);
                    assert_eq!(words[0], 0xfff00000);
                    assert_eq!(words[2], words[0]);
                }
                _ => {
                    let half = std::slice::from_raw_parts(row.cast::<u16>(), 12);
                    assert_eq!(&half[..4], &[0, 0, 0x3c00, 0x3c00]);
                    assert!(half[4].abs_diff(0x2d7b) <= 1); // sRGB 0.5 in linear light, times 0.4
                    assert_eq!(&half[8..], &half[..4]);
                }
            }
            readback.Unmap(0, Some(&D3D12_RANGE::default()));
        }
    }
    Ok(())
}
