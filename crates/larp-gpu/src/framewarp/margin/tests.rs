use super::*;

fn desc(format: DXGI_FORMAT) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: 1920,
        Height: 1080,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    }
}

fn inputs() -> [D3D12_RESOURCE_DESC; 3] {
    let color = desc(DXGI_FORMAT_R8G8B8A8_TYPELESS);
    let depth = desc(DXGI_FORMAT_R32_TYPELESS);
    let mut output = desc(DXGI_FORMAT_R8G8B8A8_UNORM);
    output.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    [color, depth, output]
}

#[test]
fn combined_mirror_shader_compiles() {
    let bytecode = crate::host::compile(SHADER, s!("main"), s!("cs_5_1")).unwrap();
    assert!(bytecode.starts_with(b"DXBC"));
}

#[test]
fn centered_crop_preserves_every_pixel_and_reflects_both_sides() {
    let [color, depth, output] = inputs();
    let layout = Layout::new(&color, &depth, &output, [1279, 713], 96).unwrap();
    assert_eq!(layout.constants(), [1920, 1080, 1279, 713, 96, 96, 64, 63]);
    assert_eq!(layout.wide(), [2112, 1272]);
    assert_eq!(layout.wide_depth(), [1407, 839]);
    let crop = layout.crop();
    assert_eq!(
        (crop.left, crop.top, crop.right, crop.bottom),
        (96, 96, 2016, 1176)
    );
    // Independent scalar reference to check the shader's single reflection
    // against a periodic mirror, including a full-width margin.
    for (n, pad) in [(1920i32, 96), (713, 63), (1, 1), (8, 8)] {
        for p in -pad..n + pad {
            let pixel = p.max(-1 - p).min(2 * n - 1 - p);
            let wrapped = p.rem_euclid(2 * n);
            let expected = if wrapped < n {
                wrapped
            } else {
                2 * n - 1 - wrapped
            };
            assert_eq!(pixel, expected);
        }
    }
}

#[test]
fn crop_undoes_projection_scaling_and_keeps_the_camera_inverse() {
    let [color, depth, output] = inputs();
    let layout = Layout::new(&color, &depth, &output, [1280, 720], 96).unwrap();
    let view = crate::framewarp::tests::test_view([1.0, 2.0, 3.0], 0.03, -0.01);
    let wide = layout.camera(&view);
    assert_eq!(wide.to_world, view.to_world);
    assert_eq!(wide.from_world, view.from_world);
    for i in 0..2 {
        for x in [-1.0, -0.25, 0.0, 0.5, 1.0] {
            let projected = x * wide.to_clip[i][i] / view.to_clip[i][i];
            let cropped = (projected + 1.0) * 0.5 * f64::from(layout.wide()[i]) - 96.0;
            assert!((cropped - (x + 1.0) * 0.5 * f64::from(layout.size[i])).abs() < 1e-9);
        }
        assert!((wide.from_clip[i][i] * wide.to_clip[i][i] - 1.0).abs() < 1e-6);
    }
}

#[test]
fn typed_views_are_compatible_with_the_resource_and_the_output() {
    let [mut color, mut depth, mut output] = inputs();
    fn plan(
        c: &D3D12_RESOURCE_DESC,
        d: &D3D12_RESOURCE_DESC,
        o: &D3D12_RESOURCE_DESC,
    ) -> Option<Layout> {
        Layout::new(c, d, o, [1280, 720], 96)
    }
    for (src, srv) in [
        (DXGI_FORMAT_R32_TYPELESS, DEPTH),
        (DXGI_FORMAT_R16_TYPELESS, DXGI_FORMAT_R16_UNORM),
        (
            DXGI_FORMAT_R24G8_TYPELESS,
            DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        ),
        (
            DXGI_FORMAT_R32G8X24_TYPELESS,
            DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        ),
    ] {
        depth.Format = src;
        let layout = plan(&color, &depth, &output).unwrap();
        assert_eq!(layout.depth_srv, srv);
        assert_eq!(layout.format, DXGI_FORMAT_R8G8B8A8_UNORM);
    }
    depth.Format = DXGI_FORMAT_D32_FLOAT;
    assert!(plan(&color, &depth, &output).is_none());
    depth.Format = DEPTH;
    color.Format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
    assert!(plan(&color, &depth, &output).is_none());
    color.Format = DXGI_FORMAT_R16G16B16A16_TYPELESS;
    assert!(plan(&color, &depth, &output).is_none());
    output.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
    assert!(plan(&color, &depth, &output).is_some());
    depth.Flags = D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
    assert!(plan(&color, &depth, &output).is_none());
}

#[test]
fn opt_out_and_invalid_or_excessive_allocations_fall_back() {
    let [mut color, depth, mut output] = inputs();
    for (size, pad) in [
        ([1280, 720], 0),
        ([1280, 720], 257),
        ([0, 720], 96),
        ([1921, 1080], 96),
        ([1, 1], 8),
        ([u32::MAX, 1], u32::MAX),
    ] {
        assert!(Layout::new(&color, &depth, &output, size, pad).is_none());
    }
    color.SampleDesc.Count = 4;
    assert!(Layout::new(&color, &depth, &output, [1280, 720], 96).is_none());
    color.SampleDesc.Count = 1;
    for width in [95, 16384, u64::MAX] {
        color.Width = width;
        output.Width = width;
        assert!(Layout::new(&color, &depth, &output, [1280, 720], 96).is_none());
    }
    color.Width = 8192;
    output.Width = 8192;
    color.Height = 8192;
    output.Height = 8192;
    assert!(Layout::new(&color, &depth, &output, [1280, 720], 96).is_none());
}

#[test]
fn outstanding_guards_block_descriptor_rewrites_and_target_eviction() {
    let slots: [_; SLOTS] = std::array::from_fn(|_| Arc::new(()));
    let mut held = slots.to_vec();
    assert_eq!(free_slot(&slots), None);
    held.remove(3);
    assert_eq!(free_slot(&slots), Some(3));
    let sets = [Some(Arc::new(1)), Some(Arc::new(2))];
    let mut guards = sets.clone();
    assert_eq!(target_slot(&sets, |n| *n == 2), Some(1));
    assert_eq!(target_slot(&sets, |n| *n == 3), None);
    drop(guards[0].take());
    assert_eq!(target_slot(&sets, |n| *n == 3), Some(0));
    assert_eq!(target_slot(&sets, |n| *n == 2), Some(1));
}
