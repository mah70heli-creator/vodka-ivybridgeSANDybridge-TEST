use super::*;
use crate::framewarp::tests::test_view;

const POSITION: [f64; 3] = [4200.0, -3000.0, 23.0];
const SIZE: [u32; 2] = [33, 19];
const SCALE: [f32; 2] = [1.0 / 1920.0, -1.0 / 1080.0];

/// Reference independent of the shader matrices. Construct a world ray from
/// the source camera axes and project it onto the destination camera axes.
fn project(from: &View, to: &View, [u, v]: [f64; 2]) -> [f64; 2] {
    let x = (u * 2.0 - 1.0) / from.to_clip[0][0];
    let y = (1.0 - v * 2.0) / from.to_clip[1][1];
    let ray =
        [0, 1, 2].map(|i| x * from.to_world[0][i] + y * from.to_world[1][i] - from.to_world[2][i]);
    let dot = |axis: usize| (0..3).map(|i| ray[i] * to.to_world[axis][i]).sum::<f64>();
    let w = -dot(2);
    [
        0.5 + 0.5 * dot(0) * to.to_clip[0][0] / w,
        0.5 - 0.5 * dot(1) * to.to_clip[1][1] / w,
    ]
}

#[test]
fn rotation_maps_both_directions_in_normalized_uv() {
    let view = test_view(POSITION, 0.0, 0.0);
    let target = test_view(POSITION, 0.019, 0.011);
    let cb = constants(&view, &target, SIZE, SCALE).unwrap();
    assert_eq!(cb.identity, 0);
    let map = |m: &[f32; 16], [u, v]: [f64; 2]| {
        let c = |i: usize| {
            (2.0 * u - 1.0) * f64::from(m[i])
                + (1.0 - 2.0 * v) * f64::from(m[i + 4])
                + f64::from(m[i + 12])
        };
        [0.5 + 0.5 * c(0) / c(3), 0.5 - 0.5 * c(1) / c(3)]
    };
    for uv in [[0.0, 0.0], [0.5, 0.5], [0.95, 0.07], [1.0, 1.0]] {
        let source = map(&cb.target_to_rendered, uv);
        let shown = map(&cb.rendered_to_target, uv);
        let round_trip = map(&cb.rendered_to_target, source);
        for i in 0..2 {
            assert!((source[i] - project(&target, &view, uv)[i]).abs() < 1e-6);
            assert!((shown[i] - project(&view, &target, uv)[i]).abs() < 1e-6);
            assert!((round_trip[i] - uv[i]).abs() < 1e-6);
        }
    }
    let [u, v] = map(&cb.target_to_rendered, [0.5, 0.5]);
    assert!(u > 0.5 && v < 0.5);
    assert_eq!(constants(&view, &view, SIZE, SCALE).unwrap().identity, 1);
}

#[test]
fn rejects_translation_projection_changes_invalid_scale_and_singular_views() {
    let view = test_view(POSITION, 0.0, 0.0);
    let rejected = |target: &View| constants(&view, target, SIZE, SCALE).is_none();
    let mut target = view;
    target.to_world[3][0] += 0.001;
    assert!(rejected(&target));
    let mut target = view;
    target.to_clip[0][0] *= 1.1;
    assert!(rejected(&target));
    let mut target = view;
    target.from_world[0][0] = f64::NAN;
    assert!(rejected(&target));
    assert!(rejected(&test_view(POSITION, 1.5, 0.0)));
    for bad in [0.0, f32::NAN, f32::INFINITY] {
        assert!(constants(&view, &view, SIZE, [1.0, bad]).is_none());
    }
}

#[test]
fn field_extent_and_root_layout() {
    assert_eq!(field_size([65, 37]), Some(SIZE));
    assert_eq!(field_size([1, 1]), Some([1, 1]));
    assert_eq!(field_size([1920, 1080]), Some([960, 540]));
    assert_eq!(field_size([0, 2]), None);
    assert_eq!(field_size([u32::MAX, 2]), None);
    assert_eq!(WORDS, 36);
    assert_eq!(std::mem::offset_of!(Constants, size), 128);
    assert_eq!(std::mem::offset_of!(Constants, identity), 136);
}

#[test]
fn field_shader_compiles() {
    host::compile(SOURCE, s!("main"), s!("cs_5_1")).expect("distortion shader");
}

fn nvidia_device() -> windows::core::Result<ID3D12Device> {
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::*;

    // SAFETY: DXGI supplies live adapters. Create a standalone device without
    // host initialization, profile updates, NGX or Streamline.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory4>(DXGI_CREATE_FACTORY_FLAGS(0))?;
        for i in 0.. {
            let adapter = factory.EnumAdapters1(i)?;
            let desc = adapter.GetDesc1()?;
            if crate::vendor::Vendor::from(desc.VendorId) != crate::vendor::Vendor::Nvidia
                || desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0
            {
                continue;
            }
            let name = String::from_utf16_lossy(&desc.Description);
            eprintln!("distortion test on {}", name.trim_end_matches('\0'));
            let mut device = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
            return device.ok_or_else(windows::core::Error::empty);
        }
    }
    unreachable!()
}

fn half(bits: u16) -> f64 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let mantissa = f64::from(bits & 0x3ff);
    match i32::from((bits >> 10) & 31) {
        0 => sign * mantissa * 2f64.powi(-24),
        31 => panic!("nonfinite field value {bits:#06x}"),
        exp => sign * (1024.0 + mantissa) * 2f64.powi(exp - 25),
    }
}

#[test]
#[ignore = "requires an NVIDIA D3D12 adapter"]
fn gpu_rotation_and_identity_match_reference() -> windows::core::Result<()> {
    use windows::core::Interface;

    let device = nvidia_device()?;
    let mut slot = None;
    Field::ensure(&mut slot, &device, [65, 37]).expect("field creation");
    let field = slot.unwrap();
    assert_eq!(field.size, SIZE);
    let view = test_view(POSITION, 0.0, 0.0);
    let targets = [test_view(POSITION, 0.019, 0.011), view];
    // SAFETY: the direct list, field, descriptors, allocator and readbacks all
    // live through the blocking fence wait. Each copy uses the device footprint.
    unsafe {
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
            ..Default::default()
        })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
        let list: ID3D12GraphicsCommandList =
            device.CreateCommandList(0, kind, &allocator, None)?;
        let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
        let mut bytes = 0;
        device.GetCopyableFootprints(
            &field.texture.GetDesc(),
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut bytes),
        );
        let pitch = footprint.Footprint.RowPitch as usize;
        let [width, height] = SIZE.map(|v| v as usize);
        assert_eq!(footprint.Offset, 0);
        assert!(pitch >= width * 8 && ((height - 1) * pitch + width * 8) as u64 <= bytes);
        let mut copies = Vec::new();
        for target in &targets {
            let mut buffer: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                    ..crate::poolheap::buffer_desc(bytes)
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )?;
            let buffer = buffer.expect("readback buffer");
            assert!(field.record(&list, &view, target, SCALE));
            let copy = D3D12_RESOURCE_STATE_COPY_SOURCE;
            list.ResourceBarrier(&[transition(&field.texture, REST, copy)]);
            let dst = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(buffer.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: footprint,
                },
            };
            let src = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(field.texture.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
            drop(ManuallyDrop::into_inner(dst.pResource));
            drop(ManuallyDrop::into_inner(src.pResource));
            list.ResourceBarrier(&[transition(&field.texture, copy, REST)]);
            copies.push(buffer);
        }
        list.Close()?;
        queue.ExecuteCommandLists(&[Some(list.cast()?)]);
        queue.Signal(&fence, 1)?;
        fence.SetEventOnCompletion(1, Default::default())?;
        assert_eq!(fence.GetCompletedValue(), 1, "D3D12 device removed");
        for (target, buffer) in targets.iter().zip(copies) {
            let mut data = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut data))?;
            assert!(!data.is_null());
            for y in 0..height {
                let row = std::slice::from_raw_parts(
                    data.cast::<u8>().add(y * pitch).cast::<u16>(),
                    width * 4,
                );
                for x in 0..width {
                    let uv = [
                        (x as f64 + 0.5) / width as f64,
                        (y as f64 + 0.5) / height as f64,
                    ];
                    let rg = project(target, &view, uv);
                    let ba = project(&view, target, uv);
                    for i in 0..4 {
                        let value = half(row[x * 4 + i]);
                        if target.to_world == view.to_world {
                            assert_eq!(value, 0.0, "stale field at {x},{y} channel {i}");
                        } else {
                            let expected = [rg, ba][i / 2][i % 2] - uv[i % 2];
                            let tolerance = 3e-7 + expected.abs() / 1024.0;
                            assert!(
                                (expected - value).abs() <= tolerance,
                                "{x},{y} channel {i}: expected {expected}, read {value}"
                            );
                        }
                    }
                }
            }
            buffer.Unmap(0, Some(&D3D12_RANGE::default()));
        }
    }
    Ok(())
}
