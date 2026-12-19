use super::*;

#[test]
fn windows_check_ids_and_fix_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let pack = root.join("shader-replace");
    fs::create_dir(&pack).unwrap();
    fs::write(pack.join("0000000000000000.pixel.dxil"), "").unwrap();
    let facts = Facts {
        vendor: 0x10de,
        gpu: "NVIDIA".into(),
        vram_gb: 6.0,
        nvidia_driver: Some((572, 15)),
        ram_gb: 8.0,
        ..Default::default()
    };
    let checks = [
        check_gpu(&facts),
        check_driver(&facts).unwrap(),
        check_preset(&facts, "series-x", "default").unwrap(),
        pagefile::pagefile_check(&pagefile::Snapshot {
            raw: Result::Ok(pagefile::RawValue::multi_sz(Vec::new())),
            facts: pagefile::Facts { ram_mib: 8 * 1024, volumes: Vec::new() },
            backup: None,
            boot: 0,
            existing: None,
            system_drive: 'C',
        }),
        cpu_check("Unsupported CPU".into()),
        nvprofile_check(Some(2)),
        gpu_pref_check(Some("GpuPreference=1;")),
        hags_check(Some(1)),
        check_game_files(root),
        check_shader_replace(&Config::default(), root),
        check_controllers(&["ds4windows.exe".into()]),
        check_overlays(&["rtss.exe".into()]).unwrap(),
        check_memory(&facts, Path::new("")),
    ];
    let actual = checks.map(|c| (c.id, c.status, c.fix, c.admin, c.reboot));
    use Status::{Bad, Ok, Warn};
    assert_eq!(
        actual,
        [
            ("gpu", Ok, None, false, false),
            ("driver", Warn, Some("Get the latest driver"), false, false),
            ("preset", Warn, Some("Apply recommended"), false, false),
            // No drive in the fixture can take a pagefile: guidance only.
            ("pagefile", Bad, None, false, false),
            ("cpu", Bad, None, false, false),
            ("nvprofile", Warn, Some("Apply NVIDIA profile"), true, false),
            (
                "gpupref",
                Warn,
                Some("Use High performance GPU"),
                false,
                false
            ),
            ("hags", Warn, Some("Turn on"), true, true),
            ("gamefiles", Bad, None, false, false),
            ("shaders", Bad, Some("Remove foreign shaders"), false, false),
            ("remappers", Warn, None, false, false),
            ("overlays", Warn, None, false, false),
            ("memory", Warn, None, false, false),
        ]
    );
}

#[test]
fn unknown_or_satisfied_probes_do_not_offer_system_changes() {
    let facts = Facts::default();
    let empty = Path::new("");
    assert!(check_nvprofile(&facts, empty, empty).is_none());
    assert!(check_driver(&facts).is_none());
    assert!(check_gpu_preference(&facts, empty).is_none());
    assert!(check_hags(&facts).is_none());
    assert!(check_preset(&facts, "series-s", "default").is_none());
    assert!(check_overlays(&[]).is_none());
    for (check, expected) in [
        (nvprofile_check(Some(0)), Status::Ok),
        (nvprofile_check(Some(3)), Status::Info),
        (nvprofile_check(None), Status::Info),
        (hags_check(Some(2)), Status::Ok),
        (hags_check(None), Status::Info),
        (gpu_pref_check(Some("GpuPreference=2;")), Status::Ok),
        (gpu_pref_check(None), Status::Info),
        (
            pagefile::pagefile_check(&pagefile::Snapshot {
                raw: Ok(pagefile::RawValue::Absent),
                facts: pagefile::Facts::default(),
                backup: None,
                boot: 0,
                existing: None,
                system_drive: 'C',
            }),
            Status::Info,
        ),
    ] {
        assert_eq!(check.status, expected, "{}", check.id);
        assert_eq!((check.fix, check.admin, check.reboot), (None, false, false));
    }
}

#[test]
fn only_system_fix_ids_are_authorized_and_only_two_require_a_runner() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let exe = root.join("custom.exe");
    fs::write(&exe, "").unwrap();
    assert!(matches!(setup_fix("gpupref", &exe), Ok(SetupFix::GpuPref(p)) if p == exe));
    assert!(matches!(setup_fix("nvprofile", &exe), Ok(SetupFix::NvProfile(p)) if p == exe));
    for id in [
        "driver",
        "preset",
        "cpu",
        "gpu",
        "memory",
        "gamefiles",
        "overlays",
        "remappers",
        "HAGS",
        "shaders ",
        "unknown",
        "",
    ] {
        assert!(setup_fix(id, &exe).is_err(), "{id}");
    }
    for name in [
        crate::config::GAME_EXE,
        "vodka-launcher.exe",
        "larp-launcher.exe",
        "custom.dll",
        "missing.exe",
    ] {
        let invalid = root.join(name);
        if name != "missing.exe" {
            fs::write(&invalid, "").unwrap();
        }
        assert!(setup_fix("gpupref", &invalid).is_err());
        assert!(setup_fix("nvprofile", &invalid).is_err());
        assert!(setup_fix("pagefile", &invalid).is_err());
        assert!(setup_fix("dxr", &invalid).is_err());
        assert!(matches!(setup_fix("hags", &invalid), Ok(SetupFix::Hags)));
        assert!(matches!(
            setup_fix("shaders", &invalid),
            Ok(SetupFix::Shaders)
        ));
    }
}
