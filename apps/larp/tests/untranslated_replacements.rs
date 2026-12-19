//! Replacements for programs that do not translate: the build's folder serves one only where
//! its `.interface` file declares what the console layout leaves out
//! (`larp_gpu::shader_replace::without_translation`).
#![cfg(windows)]

use larp_gpu::shader_replace;
use larp_shader::emit::{self, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, USER_GROUP_BASE};
use larp_shader::native::{ComputeIo, StageIo};
use larp_shader::{HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource};

/// `CS_ProjDecalResolve_Scalarized`: on a host of 32-lane waves its translation can be
/// refused (a group of one console wave whose group barriers sit in a loop each lane leaves on
/// its own, and whose lanes do not pair), so its replacement runs without one.
const DECAL_RESOLVE: &str = "e4a9f58e3acfcf7b";

/// A built compute replacement with no `.interface` file: it replaces a translation only.
const NO_INTERFACE: &str = "1250dc0656b3c091";

/// The console layout the replacement's header names: user data 4 the table at root parameter
/// 0, 5 the table at root parameter 1, each holding views.
fn decal_resolve_layout() -> NativeProgram {
    let table = |slot: u8, user_data: u8| RootParam {
        root: RootType::Table,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot,
    };
    let view = |slot: u8, user_data: u8| UsedResource {
        kind: ResourceType::Srv,
        root: RootType::Table,
        table_offset_dwords: 0,
        lower_bound: 0,
        stride: 8,
        dwords: 8,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 0,
        layout: vec![table(0, 4), table(1, 5)],
        used: vec![view(0, 4), view(1, 5)],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 9 << 1,
            threads: [64, 1, 1],
        }),
        code: Vec::new(),
    }
}

// The loader reads its folder once per process: run in a child that names the build's folder,
// so an override in the environment cannot change what is read.
#[test]
fn a_program_that_does_not_translate_takes_its_replacement_only_with_an_interface() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shader-replace");
    if std::env::var_os("LARP_SHADER_REPLACE").as_deref() != Some(dir.as_os_str()) {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "a_program_that_does_not_translate_takes_its_replacement_only_with_an_interface",
            ])
            .env("LARP_SHADER_REPLACE", &dir)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        let err = String::from_utf8_lossy(&child.stderr);
        // (a filter that matches no test passes with nothing checked)
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{err}"
        );
        return;
    }
    shader_replace::open().unwrap();
    assert!(shader_replace::has(NO_INTERFACE, "compute"));
    let native = decal_resolve_layout();
    // The same replacement directory serves both view heap capacities on this branch.
    for limit in [999_999, 2_097_151] {
        emit::set_view_heap_limit(limit);
        let mut host = shader_replace::without_translation(DECAL_RESOLVE, "compute", &native)
            .unwrap_or_else(|| {
                panic!("{DECAL_RESOLVE}: no interface without a translation, heap limit {limit}")
            });
        // The layout's: the two tables at user-data dwords 4 and 5.
        for (index, slot) in [(4, 0), (5, 1)] {
            let table = host.user_data.iter().find(|u| u.index == index);
            assert_eq!(
                table.map(|u| (u.slot, u.root)),
                Some((slot, RootType::Table)),
                "user-data dword {index}"
            );
        }
        // What the `.interface` file adds to the layout's: the group base at user-data dword
        // 8, the stride table, and the immediate sampler s0 of the console's words.
        let group_base = host
            .user_data
            .iter()
            .find(|u| u.root == RootType::Other(USER_GROUP_BASE));
        assert_eq!(group_base.map(|u| u.index), Some(8));
        for slot in [SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES] {
            assert!(
                host.root_srvs.contains(&slot),
                "t{slot} missing: {:?}",
                host.root_srvs
            );
        }
        assert_eq!(host.samplers, vec![[0x92, 0x00c0_0000, 0x1450_0000, 0]]);
        let path = shader_replace::apply(DECAL_RESOLVE, "compute", &mut host)
            .unwrap_or_else(|| panic!("{DECAL_RESOLVE}: replacement refused, heap limit {limit}"));
        let expected = dir.join(format!("{DECAL_RESOLVE}.compute.dxil"));
        assert_eq!(path, expected);
        assert_eq!(host.user_data_dwords(), 12);
        let mut bytes = std::fs::read(&expected).unwrap();
        let digest = emit::container_digest(&bytes);
        bytes[4..20].copy_from_slice(&digest);
        assert!(host.dxil == bytes, "{DECAL_RESOLVE} heap limit {limit}");

        assert!(
            shader_replace::without_translation(NO_INTERFACE, "compute", &native).is_none(),
            "{NO_INTERFACE} has no interface, heap limit {limit}"
        );
    }
}
