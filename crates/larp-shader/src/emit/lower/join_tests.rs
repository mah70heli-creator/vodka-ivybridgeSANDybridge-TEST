//! Descriptor joins after a per-lane skip (VODKA #455, larp-amd #419).

use super::int_image_load_tests::{image_load_2d, image_program, s_load_dwordx8};
use crate::emit::lower::{
    LANE_MASK, Lower, Parts, Shared, TEST_HOST_WAVE32, lower, take_needs, with_lane_pairs,
    with_local_waves, with_split_joins,
};
use crate::emit::{WIDENED, emit, shader::HEAP_HANDLES};
use crate::native::StageIo;
use crate::resource::Source;
use crate::{ShaderError, io, ir, resource, structure};

// The two table entries must differ. Lane 0 enters the skip region and replaces
// s[16:23]. After EXEC is restored all lanes read the image and store to one UAV.
fn check_phi(wave64: bool, host32: bool, threads: u32, retry: bool) {
    let previous = TEST_HOST_WAVE32.replace(Some(host32));
    let (save, or) = if wave64 { (0x24, 0x11) } else { (0x3c, 0x10) };
    let [load, offset] = s_load_dwordx8(16, 6);
    let mut body = vec![
        0x7c00_0000 | 0xc2 << 17 | 128,           // v_cmp_eq_u32 vcc, 0, v0
        0xbe80_0000 | 24 << 16 | save << 8 | 106, // s_and_saveexec s24, vcc
        0xbf88_0002,                              // s_cbranch_execz +2
        load,
        offset | 32,
        0x8000_0000 | or << 23 | 126 << 16 | 24 << 8 | 126, // s_or exec, exec, s24
    ];
    body.extend(image_load_2d(0, 1, 16, 1));
    let mut native = image_program(&body);
    native.wave64 = wave64;
    let StageIo::Cs(cs) = &mut native.io else {
        unreachable!()
    };
    cs.threads = [threads, 1, 1];
    let p = ir::build(&native.code, wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let Source::Phi { args, .. } = &res.descriptors[0].source else {
        panic!("expected a joined image descriptor: {:?}", res.descriptors);
    };
    assert_eq!(args.len(), 2);
    assert_ne!(args[0], args[1]);
    let parts = Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    };
    take_needs();
    let first = lower(&parts);
    let needs = take_needs();
    let uav_promoted = crate::emit::promote_bindings_enabled()
        && crate::emit::abi::promote_table_uavs();
    let expected = |nonuniform: bool| -> Vec<(bool, bool)> {
        if uav_promoted {
            vec![(false, nonuniform)]
        } else {
            vec![(false, nonuniform), (false, false)]
        }
    };
    if retry {
        assert!(matches!(
            first,
            Err(ShaderError::Unsupported {
                what: LANE_MASK,
                ..
            })
        ));
        assert_eq!(needs.len(), 1);
    } else {
        first.unwrap();
        assert!(needs.is_empty());
        assert_eq!(HEAP_HANDLES.take(), expected(true));
    }

    // Check the form actually accepted by the emitter, including its retry.
    let c = crate::dxbc::Container {
        digest: [0; 16],
        version: (0, 0),
        size: 0,
        parts: vec![],
        raw: &[],
    };
    WIDENED.set(0);
    emit(&c, &native, &p, &st, &io, &res).unwrap();
    assert_eq!(WIDENED.get(), usize::from(retry));
    assert_eq!(HEAP_HANDLES.take(), expected(!retry));

    // The fallback must never requeue itself, even on an eligible host.
    with_split_joins(|| lower(&parts)).unwrap();
    assert!(take_needs().is_empty());
    assert_eq!(HEAP_HANDLES.take(), expected(true));
    TEST_HOST_WAVE32.set(previous);
}

#[test]
fn only_a_native_single_wave_retries_the_descriptor_phi() {
    check_phi(false, true, 32, true);
    check_phi(true, false, 64, true);
    check_phi(true, true, 64, false);
    check_phi(false, true, 64, false);
}

// A Select of two loads can carry a waterfall operand. Unlike a Phi it
// contributes no predecessor to widen, so a retry has no seed in this case.
fn check_select(wave64: bool, retry: bool) {
    let previous = TEST_HOST_WAVE32.replace(Some(!wave64));
    let mut native = image_program(&image_load_2d(0, 1, 16, 1));
    native.wave64 = wave64;
    let p = ir::build(&native.code, wave64, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let io = io::raise(&p, &native).unwrap();
    let mut res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let a = res.descriptors[0].source.clone();
    let b = res.descriptors[1].source.clone();
    let Source::Loaded { load, .. } = a else {
        panic!("expected a load")
    };
    res.waterfall.loads.push(load);
    let parts = Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    };
    let shared = Shared::of(&parts);
    let bad = Default::default();
    let empty = Default::default();
    let mut l = Lower::new(&parts, &shared, &bad, &empty, &empty, &empty);
    // Only the sources participate in split_join, before SCC is materialized.
    let alike = Source::Select {
        scc: ir::Value(0),
        args: vec![b.clone(), b.clone()],
    };
    let split = Source::Select {
        scc: ir::Value(0),
        args: vec![a, b],
    };
    take_needs();
    assert_eq!(l.split_join(&alike), Some(false));
    assert_eq!(with_split_joins(|| l.split_join(&alike)), Some(false));
    assert_eq!(with_lane_pairs(|| l.split_join(&split)), Some(true));
    assert_eq!(with_local_waves(|| l.split_join(&split)), Some(true));
    assert_eq!(with_split_joins(|| l.split_join(&split)), Some(true));
    assert!(!l.split_join_needed);
    assert_eq!(l.split_join(&split), if retry { None } else { Some(true) });
    assert_eq!(l.split_join_needed, retry);
    assert!(take_needs().is_empty());
    TEST_HOST_WAVE32.set(previous);
}

#[test]
fn select_only_requests_a_retry_for_a_split_operand() {
    check_select(false, true);
    check_select(true, true);
}
