use super::*;

#[test]
fn playtest_export_matches_full_and_play_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    fs::write(&cfg.paths.larp_exe, b"fixture").unwrap();
    cfg.launch.prepare_mode = "fast".into();
    for kind in [Kind::Shaders, Kind::Play] {
        let dry = playtest_command(cfg.clone(), kind, 0x10de).unwrap();
        assert!(!cfg.paths.cache_dir.exists());
        assert!(!cfg.paths.data_dir.exists());
        assert!(!cfg.paths.game_dir.join("bindings.ini").exists());
        let mut normal = cfg.clone();
        normal.launch.prepare_mode = "full".into();
        configure_for_vendor(&mut normal, kind, Some(0x10de)).unwrap();
        let live = planned(&LaunchContext, &normal, root, kind, false).unwrap();
        assert_eq!(dry.get_program(), live.get_program());
        assert_eq!(dry.get_current_dir(), live.get_current_dir());
        assert!(dry.get_args().eq(live.get_args()));
        assert!(dry.get_envs().eq(live.get_envs()));
        fs::remove_dir_all(&cfg.paths.cache_dir).unwrap();
    }
}

#[test]
fn playtest_migrates_legacy_launch_settings_like_gui_without_saving() {
    for workers in [0, 1, 6, 12] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut cfg = shader_config(root);
        fs::write(&cfg.paths.larp_exe, b"fixture").unwrap();
        cfg.paths.larp_exe = root.join("larp.exe");
        cfg.launch.rt = "off".into();
        cfg.launch.subrender_workers = workers;
        let path = root.join("launcher-config.json");
        let original = serde_json::to_vec(&cfg).unwrap();
        fs::write(&path, &original).unwrap();
        let saved = Config::read_saved(root).unwrap().unwrap();
        let dry = playtest_command(saved, Kind::Play, 0x10de).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);
        let mut gui = Config::load(root).unwrap();
        configure_for_vendor(&mut gui, Kind::Play, Some(0x10de)).unwrap();
        let live = planned(&LaunchContext, &gui, root, Kind::Play, false).unwrap();
        assert_eq!(dry.get_program(), live.get_program());
        assert!(dry.get_args().eq(live.get_args()));
        assert!(dry.get_envs().eq(live.get_envs()));
    }
}

#[test]
fn truekeys_requires_both_loaders_and_the_ini() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path();
    let ini = game.join("truekeys.ini");
    let original = game.join("amd_fidelityfx_loader_xbox_original.dll");
    let loader = game.join("amd_fidelityfx_loader_xbox.dll");
    let check = |dir: &Path, expected: bool| {
        let mut child = command("vodka.exe");
        assert_eq!(
            apply_truekeys_compat(&mut child, Kind::Play, dir, None),
            expected
        );
        let change = child.get_envs().find(|(key, _)| *key == RAW_MOUSE_THREAD);
        if expected {
            assert_eq!(change.unwrap().1, Some("0".as_ref()));
        } else {
            assert!(change.is_none());
        }
    };
    check(Path::new(""), false);
    check(game, false);
    fs::write(&ini, b"").unwrap();
    check(game, false);
    fs::write(&loader, b"restored").unwrap();
    check(game, false); // Uninstalled, with a leftover INI.
    fs::rename(&loader, &original).unwrap();
    check(game, false); // Interrupted before installing the replacement.
    fs::copy(&original, &loader).unwrap();
    check(game, false); // Manual restore kept both the backup and INI.
    fs::write(&loader, []).unwrap();
    check(game, false);
    fs::write(&loader, b"replaced").unwrap();
    check(game, true); // Equal length, different contents.
    fs::write(&loader, b"replacement").unwrap();
    check(game, true);
    fs::remove_file(&ini).unwrap();
    check(game, false);
}

#[test]
fn truekeys_preserves_user_overrides_and_skips_non_play_commands() {
    let temp = tempfile::tempdir().unwrap();
    let game = temp.path();
    for file in [
        "truekeys.ini",
        "amd_fidelityfx_loader_xbox_original.dll",
        "amd_fidelityfx_loader_xbox.dll",
    ] {
        fs::write(game.join(file), file.as_bytes()).unwrap();
    }
    assert!(!is_managed_larp_env(RAW_MOUSE_THREAD));
    for (kind, value) in [
        (Kind::Play, Some("1")),
        (Kind::Play, Some("0")),
        (Kind::Play, Some("")),
        (Kind::Profile, None),
        (Kind::Shaders, None),
    ] {
        let mut child = command("vodka.exe");
        assert!(!apply_truekeys_compat(
            &mut child,
            kind,
            game,
            value.map(AsRef::as_ref)
        ));
        assert!(!child.get_envs().any(|(key, _)| key == RAW_MOUSE_THREAD));
    }
}

#[test]
fn title_executable_is_never_the_runner_for_play_or_preparation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    let folder = cfg.paths.game_dir.clone();
    for name in ["vodka.exe", "larp.exe", "my-runtime.exe"] {
        let runner = folder.join(name);
        fs::write(&runner, b"runner").unwrap();
        assert_eq!(runtime_dir(&runner).unwrap(), folder);
    }

    let title = folder.join(GAME_EXE.to_ascii_uppercase());
    fs::write(&title, b"title").unwrap();
    cfg.paths.larp_exe = title.clone();
    assert!(!config::migrate_core_exe(&mut cfg.paths, Some(&folder)));
    assert_eq!(cfg.paths.larp_exe, title);
    let message = "Check the VODKA core in Settings → Launcher → Folders.";
    assert_eq!(runtime_dir(&title).unwrap_err().to_string(), message);
    for kind in [Kind::Play, Kind::Shaders, Kind::Profile] {
        let err = prepare_command(&cfg, root, kind).unwrap_err();
        assert_eq!(err.to_string(), message);
    }
}

#[test]
fn play_and_prepare_check_the_same_shader_subdirectory_before_launch() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let game = root.join("game");
    let cache = root.join("custom cache");
    fs::create_dir(&game).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::create_dir(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let cfg = Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: root.join("data"),
            cache_dir: cache.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    let shaders = cache.join("shaders");
    fs::write(&shaders, b"existing file").unwrap();
    for kind in [Kind::Shaders, Kind::Play] {
        let error = prepare_command(&cfg, root, kind).unwrap_err();
        assert!(format!("{error:#}").contains(&shaders.display().to_string()));
        assert_eq!(fs::read(&shaders).unwrap(), b"existing file");
    }
    fs::remove_file(&shaders).unwrap();
    for kind in [Kind::Shaders, Kind::Play] {
        let command = prepare_command(&cfg, root, kind).unwrap();
        let path = command
            .get_envs()
            .find(|(key, _)| *key == "LARP_CACHE_DIR")
            .unwrap()
            .1;
        assert_eq!(path, Some(cache.as_os_str()));
        assert!(shaders.is_dir());
    }
}

fn shader_config(root: &Path) -> Config {
    let game = root.join("game");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: root.join("custom profile"),
            cache_dir: root.join("cache"),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn child_env<'a>(child: &'a Command, name: &str) -> Option<&'a std::ffi::OsStr> {
    child
        .get_envs()
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value)
}

fn set_frame_generation(cfg: &Config, generator: &str, multiplier: &str) {
    settings::save(
        &cfg.paths.data_dir,
        &Values::from([
            ("frame_generator".into(), generator.into()),
            ("frame_generation".into(), multiplier.into()),
        ]),
    )
    .unwrap();
}

#[test]
fn shader_preparation_forwards_the_profile_without_creating_it() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    for (mode, warp, shared) in [
        ("fast", None, false),
        ("full", None, false),
        ("balanced", None, true),
        ("balanced", Some("0"), true),
        ("balanced", Some("1"), false),
    ] {
        cfg.launch.prepare_mode = mode.into();
        let child =
            prepare_command_for_adapter(&cfg, root, Kind::Shaders, warp.map(std::ffi::OsStr::new))
                .unwrap();
        assert_eq!(
            child_env(&child, "LARP_DATA_DIR"),
            Some(cfg.paths.data_dir.as_os_str())
        );
        assert_eq!(child_env(&child, "LARP_RT").is_some(), shared);
        assert_eq!(child_env(&child, "LARP_DLSS_PATH").is_some(), shared);
    }
    assert!(!cfg.paths.data_dir.exists());
    assert!(!cfg.paths.game_dir.join("bindings.ini").exists());
}

#[test]
fn auto_resolution_overrides_only_a_different_console_default() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    for (console, resolution, expected) in [
        ("series-s", "default", None),
        ("series-x", "default", Some("1920x1080")),
        ("series-x", "2560x1440", Some("2560x1440")),
    ] {
        cfg.launch.console = console.into();
        cfg.launch.resolution = resolution.into();
        for kind in [Kind::Play, Kind::Shaders] {
            let cmd = build(&LaunchContext, &cfg, root, kind, None, true, Some((1920, 1080))).unwrap();
            assert_eq!(child_env(&cmd, "LARP_RESOLUTION"), expected.map(std::ffi::OsStr::new));
        }
    }
}

#[test]
fn auto_ultrawide_leaves_the_native_display_size_to_the_game() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    for (display, ultrawide, resolution, s, x) in [
        ((3840, 1600), true, "default", None, None),
        ((5120, 2160), true, "default", None, None),
        ((5120, 1440), true, "default", None, None),
        ((3440, 1440), true, "default", None, None),
        ((2560, 1080), true, "default", None, None),
        ((1920, 1080), true, "default", None, None),
        ((3840, 1600), true, "3440x1440", Some("3440x1440"), Some("3440x1440")),
        ((3840, 1600), false, "default", Some("2560x1440"), Some("3440x1440")),
        ((5120, 2160), false, "default", Some("2560x1440"), None),
        ((5120, 1440), false, "default", Some("2560x1440"), Some("3440x1440")),
        ((2560, 1080), false, "default", None, Some("1920x1080")),
    ] {
        cfg.launch.ultrawide = ultrawide;
        cfg.launch.resolution = resolution.into();
        for (console, expected) in [("series-s", s), ("series-x", x)] {
            cfg.launch.console = console.into();
            for kind in [Kind::Play, Kind::Shaders] {
                let cmd = build(&LaunchContext, &cfg, root, kind, None, true, Some(display)).unwrap();
                let case = format!("{display:?} ultrawide={ultrawide} {resolution} {console}");
                assert_eq!(child_env(&cmd, "LARP_RESOLUTION"), expected.map(std::ffi::OsStr::new), "{case}");
                let toggle = if ultrawide { "1" } else { "0" };
                assert_eq!(child_env(&cmd, "LARP_ULTRAWIDE"), Some(std::ffi::OsStr::new(toggle)), "{case}");
            }
        }
    }
}

#[test]
fn balanced_matches_play_manifest_inputs_without_play_side_effects() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    let check = |cfg: &Config, keys: &[&str]| {
        let prep = prepare_command_for_adapter(cfg, root, Kind::Shaders, None).unwrap();
        assert!(prep.get_args().next().is_none());
        assert!(child_env(&prep, "LARP_MNK_BINDINGS").is_none());
        assert!(!root.join(MFG_UI_INI).exists());
        let play = prepare_command(cfg, root, Kind::Play).unwrap();
        for &key in keys {
            let value = child_env(&play, key).unwrap_or_else(|| panic!("Play missing {key}"));
            assert_eq!(child_env(&prep, key), Some(value), "{key}");
        }
    };
    check(
        &cfg,
        &[
            "LARP_RT",
            "LARP_ULTRAWIDE",
            "LARP_DLSS_PATH",
            "LARP_FSR_PATH",
            "LARP_XESS_PATH",
        ],
    );

    for (dir, file) in [
        ("streamline", "sl.interposer.dll"),
        ("mfg", "MFGUnlocker.dll"),
        ("dlss-int8", "dlssg_sm86.dll"),
        ("xess", "libxess_fg.dll"),
    ] {
        let path = cfg.paths.game_dir.join("bin").join(dir);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join(file), b"marker").unwrap();
    }
    cfg.paths.mods_dir = root.join("mods");
    fs::create_dir(&cfg.paths.mods_dir).unwrap();
    cfg.launch.dlss_int8 = "m-int8".into();
    cfg.launch.resolution = "1920x1080".into();
    cfg.launch.ultrawide = true;
    cfg.launch.mip_bias = Some(-0.5);
    cfg.launch.ds_input = PlayStationInput::Native;
    cfg.launch.gpu_crash_diagnostics = true;
    set_frame_generation(&cfg, "dlss", "2x");
    check(
        &cfg,
        &[
            "LARP_STREAMLINE_DIR",
            "LARP_DLSS_INT8_FG",
            "LARP_XESS_PATH",
            "LARP_DLSS_INT8",
            "LARP_DLSS_INT8_DIR",
            "LARP_RESOLUTION",
            "LARP_ULTRAWIDE",
            "LARP_MIP_BIAS",
            "LARP_MODS_DIR",
            "LARP_DUALSENSE",
            "LARP_D3D12_DRED",
        ],
    );
    assert!(!root.join(MFG_UI_INI).exists());
    cfg.launch.dlss_int8 = "off".into();
    check(&cfg, &["LARP_MFG_UNLOCKER"]);
    assert!(root.join(MFG_UI_INI).is_file());
}

#[test]
fn balanced_respects_xess_and_tolerates_missing_play_only_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    cfg.launch.disable_native_mods = true;
    cfg.launch.mfg_unlocker = root.join("missing.dll");
    fs::create_dir(root.join("streamline")).unwrap();
    fs::write(root.join("streamline/sl.interposer.dll"), b"marker").unwrap();
    // A stale path must not block Play while the unlocker is only kept ready.
    for (generator, multiplier) in [("default", "off"), ("fsr", "2x")] {
        set_frame_generation(&cfg, generator, multiplier);
        let child = prepare_command(&cfg, root, Kind::Play).unwrap();
        assert!(child_env(&child, "LARP_MFG_UNLOCKER").is_none());
    }
    set_frame_generation(&cfg, "default", "2x");
    let prep = prepare_command_for_adapter(&cfg, root, Kind::Shaders, None).unwrap();
    assert!(child_env(&prep, "LARP_MFG_UNLOCKER").is_none());
    assert!(prepare_command(&cfg, root, Kind::Play).is_err());

    fs::write(&cfg.launch.mfg_unlocker, b"marker").unwrap();
    let ini = settings::path(&cfg.paths.data_dir);
    fs::create_dir_all(ini.parent().unwrap()).unwrap();
    let saved = b"frame_generator=xess\nframe_generation=2x\n";
    fs::write(&ini, saved).unwrap();
    for kind in [Kind::Shaders, Kind::Play] {
        let child = prepare_command_for_adapter(&cfg, root, kind, None).unwrap();
        assert!(child_env(&child, "LARP_MFG_UNLOCKER").is_none());
        assert_eq!(
            child_env(&child, NATIVE_MODS_OVERRIDE),
            Some(std::ffi::OsStr::new("1"))
        );
    }
    assert_eq!(fs::read(ini).unwrap(), saved);
    assert!(!root.join(MFG_UI_INI).exists());
}

#[test]
fn play_falls_back_only_for_missing_saved_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let game = root.join("game");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let mut config = Config {
        paths: config::Paths {
            game_dir: game.clone(),
            larp_exe: root.join("vodka.exe"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            bindings: root.join("moved").join("bindings.ini"),
            ..Default::default()
        },
        ..Default::default()
    };
    let selected = |cfg: &Config| {
        let child = prepare_command(cfg, root, Kind::Play).unwrap();
        child
            .get_envs()
            .find(|(k, _)| *k == "LARP_MNK_BINDINGS")
            .and_then(|(_, v)| v.map(PathBuf::from))
            .unwrap()
    };
    let default = game.join("bindings.ini");
    assert_eq!(selected(&config), default);
    assert!(default.is_file() && !config.paths.bindings.exists());
    fs::write(&default, b"existing custom bindings").unwrap();
    assert_eq!(selected(&config), default);
    assert_eq!(fs::read(&default).unwrap(), b"existing custom bindings");
    config.paths.bindings = root.join("custom.ini");
    fs::write(&config.paths.bindings, b"custom").unwrap();
    assert_eq!(selected(&config), config.paths.bindings);
    config.paths.bindings = game.join(GAME_EXE);
    let err = prepare_command(&config, root, Kind::Play).unwrap_err();
    assert!(format!("{err:#}").contains("Key bindings file"));
}

#[test]
fn play_and_the_keybinds_tab_use_the_same_default_bindings_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let game = root.join("game");
    fs::create_dir_all(&game).unwrap();
    fs::create_dir_all(root.join("shader-replace")).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let config = Config {
        paths: config::Paths {
            game_dir: game.clone(),
            larp_exe: root.join("vodka.exe"),
            data_dir: root.join("data"),
            cache_dir: root.join("cache"),
            ..Default::default()
        },
        ..Default::default()
    };
    let play = || {
        let child = prepare_command(&config, root, Kind::Play).unwrap();
        child
            .get_envs()
            .find(|(k, _)| *k == "LARP_MNK_BINDINGS")
            .and_then(|(_, v)| v.map(PathBuf::from))
            .unwrap()
    };
    let tab = || {
        let paths = &config.paths;
        crate::bindings::resolve_path(&paths.bindings, &paths.game_dir, &paths.data_dir, root)
    };
    let in_game = game.join("bindings.ini");
    let in_data = config.paths.data_dir.join("bindings.ini");

    // A game folder that takes no bindings.ini (a folder of that name stands in
    // for a read-only one): Play makes the defaults in the data folder, and the
    // Keybinds tab edits them there.
    fs::create_dir(&in_game).unwrap();
    assert_eq!(play(), in_data);
    assert_eq!(tab(), in_data);

    // The file in use stays in use once the game folder can be written again.
    fs::remove_dir(&in_game).unwrap();
    fs::write(&in_data, b"edited bindings").unwrap();
    assert_eq!(play(), in_data);
    assert_eq!(tab(), in_data);
    assert!(!in_game.exists());
    assert_eq!(fs::read(&in_data).unwrap(), b"edited bindings");

    // A file in the game folder comes first for both.
    fs::write(&in_game, b"custom bindings").unwrap();
    assert_eq!(play(), in_game);
    assert_eq!(tab(), in_game);
}

#[test]
fn play_sets_dlss_int8_environment_only_when_enabled() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("launcher");
    let game = temp.path().join("game");
    let runtime = game.join("bin").join("dlss-int8");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let mut config = Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: temp.path().join("data"),
            cache_dir: temp.path().join("cache"),
            ..Default::default()
        },
        ..Default::default()
    };

    let child = prepare_command(&config, &root, Kind::Play).unwrap();
    assert!(child.get_envs().all(|(key, value)| {
        !key.to_string_lossy().starts_with("LARP_DLSS_INT8") || value.is_none()
    }));

    config.launch.dlss_int8 = "m-int8".into();
    let child = prepare_command(&config, &root, Kind::Play).unwrap();
    let env: std::collections::HashMap<_, _> = child.get_envs().collect();
    assert_eq!(
        env[std::ffi::OsStr::new("LARP_DLSS_INT8")],
        Some(std::ffi::OsStr::new("m-int8"))
    );
    assert_eq!(
        env[std::ffi::OsStr::new("LARP_DLSS_INT8_DIR")],
        Some(runtime.as_os_str())
    );
}

#[test]
fn ada_uses_only_one_ngx_hook_when_int8_upscaling_is_selected() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.dlss_int8 = "m-int8".into();
    cfg.launch.mfg_unlocker = root.join("custom.dll");
    fs::write(&cfg.launch.mfg_unlocker, b"marker").unwrap();
    fs::create_dir(root.join("streamline")).unwrap();
    fs::write(root.join("streamline/sl.interposer.dll"), b"marker").unwrap();
    for mult in ["2x", "3x", "4x"] {
        set_frame_generation(&cfg, "dlss", mult);
        let child =
            prepare_command_for_gpu(&cfg, root, Kind::Play, None, || Some("ada".into())).unwrap();
        assert_eq!(
            child_env(&child, "LARP_MFG_UNLOCKER"),
            (mult != "2x").then_some(cfg.launch.mfg_unlocker.as_os_str())
        );
        assert_eq!(child_env(&child, "LARP_DLSS_INT8").is_some(), mult == "2x");
        assert!(child_env(&child, "LARP_DLSS_INT8_FG").is_none());
    }
}

#[test]
fn int8_frame_generation_is_independent_of_the_unlocker_toggle() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    cfg.launch.dlss_int8 = "auto-precision".into();
    cfg.launch.mfg_unlocker = root.join("missing.dll");
    set_frame_generation(&cfg, "dlss", "2x");
    let no_fg = prepare_command(&cfg, root, Kind::Play).unwrap();
    assert!(child_env(&no_fg, "LARP_DLSS_INT8_FG").is_none());
    fs::create_dir(root.join("streamline")).unwrap();
    fs::write(root.join("streamline/sl.interposer.dll"), b"marker").unwrap();
    for (generator, mult, active) in [
        ("dlss", "2x", true),
        ("default", "3x", true),
        // Ready for a live switch in F10. Only XeSS rules Streamline out.
        ("dlss", "off", true),
        ("fsr", "2x", true),
        ("xess", "off", true),
        ("xess", "2x", false),
    ] {
        set_frame_generation(&cfg, generator, mult);
        for enabled in [false, true] {
            cfg.launch.use_mfg_unlocker = enabled;
            for kind in [Kind::Play, Kind::Shaders] {
                let child = prepare_command_for_adapter(&cfg, root, kind, None).unwrap();
                assert_eq!(
                    child_env(&child, "LARP_DLSS_INT8_FG"),
                    active.then_some(std::ffi::OsStr::new("1")),
                    "{generator} {mult} unlocker={enabled} {kind:?}"
                );
                assert!(child_env(&child, "LARP_DLSS_INT8").is_some());
                assert!(child_env(&child, "LARP_MFG_UNLOCKER").is_none());
                assert_eq!(
                    child_env(&child, "LARP_XESS_FG").is_some(),
                    (generator, mult) == ("xess", "2x") && kind == Kind::Play
                );
            }
        }
    }
    assert!(!root.join(MFG_UI_INI).exists());
}

/// F10 can turn frame generation on, and pick DLSS, while the game runs. Both
/// launch kinds must agree, since the plugins are part of the cache identity.
#[test]
fn play_and_preparation_keep_dlss_frame_generation_ready_while_it_is_off() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut cfg = shader_config(root);
    cfg.launch.prepare_mode = "balanced".into();
    for (dir, file) in [
        ("mfg", "MFGUnlocker.dll"),
        ("streamline", "sl.interposer.dll"),
    ] {
        fs::create_dir(root.join(dir)).unwrap();
        fs::write(root.join(dir).join(file), b"marker").unwrap();
    }
    type Arch = fn() -> Option<String>;
    let older: [Arch; 2] = [|| Some("turing".into()), || Some("ampere".into())];
    let others: [Arch; 4] = [
        || Some("ada".into()),
        || Some("blackwell".into()),
        || Some("unknown".into()),
        || None,
    ];
    let unlocker = root.join("mfg").join("MFGUnlocker.dll");
    for (neural, generator, mult, ready) in [
        ("off", "default", "off", true),
        ("off", "dlss", "off", true),
        ("off", "fsr", "2x", true),
        // Auto would pick DLSS and pause openNR, so nothing is loaded ahead.
        ("on", "default", "off", false),
        ("on", "fsr", "2x", false),
        // The player saved DLSS frame generation and was warned about openNR.
        ("on", "dlss", "2x", true),
    ] {
        settings::save(
            &cfg.paths.data_dir,
            &Values::from([
                ("neural_rendering".into(), neural.into()),
                ("frame_generator".into(), generator.into()),
                ("frame_generation".into(), mult.into()),
            ]),
        )
        .unwrap();
        for kind in [Kind::Play, Kind::Shaders] {
            let label = format!("{neural} {generator} {mult} {kind:?}");
            for arch in older {
                let child = prepare_command_for_gpu(&cfg, root, kind, None, arch).unwrap();
                assert_eq!(
                    child_env(&child, "LARP_MFG_UNLOCKER"),
                    ready.then_some(unlocker.as_os_str()),
                    "{label}"
                );
                assert!(child_env(&child, "LARP_DLSS_INT8_FG").is_none());
            }
            for arch in others {
                let child = prepare_command_for_gpu(&cfg, root, kind, None, arch).unwrap();
                assert!(child_env(&child, "LARP_MFG_UNLOCKER").is_none(), "{label}");
                assert!(child_env(&child, "LARP_STREAMLINE_DIR").is_some());
            }
        }
    }
}

/// Linux passes the launcher's own environment on, so a variable can start
/// XeSS whatever the settings say. No DLSS hook may load beside it.
#[test]
fn an_inherited_xess_rate_keeps_every_dlss_hook_out() {
    type Env = &'static [(&'static str, &'static str)];
    const XESS: &str = "LARP_XESS_FG";
    const RATE: &str = "LARP_FRAME_GENERATION";
    const KIND: &str = "LARP_FRAME_GENERATOR";
    let cases: &[(Env, &str, &str, Option<u32>)] = &[
        (&[], "dlss", "2x", None),
        (&[], "xess", "3x", Some(3)),
        (&[], "xess", "off", None),
        // The variable alone, over any saved generator and the Linux pin.
        (&[(XESS, "2")], "dlss", "4x", Some(2)),
        (&[(XESS, " 3X ")], "default", "off", Some(3)),
        (&[(XESS, "4x"), (RATE, "off")], "fsr", "2x", Some(4)),
        // Set to anything else it is off, also over saved XeSS.
        (&[(XESS, "0")], "xess", "2x", None),
        (&[(XESS, "1")], "xess", "2x", None),
        (&[(XESS, "on")], "xess", "2x", None),
        (&[(XESS, "")], "xess", "2x", Some(2)),
        // The general variables, by name or number as the game reads them.
        (&[(RATE, "3")], "xess", "off", Some(3)),
        (&[(RATE, "1")], "xess", "off", Some(2)),
        (&[(RATE, "0")], "xess", "4x", None),
        (&[(RATE, "fast")], "xess", "4x", Some(4)),
        (&[(KIND, "XeSS"), (RATE, "4X")], "dlss", "off", Some(4)),
        (&[(KIND, "1")], "xess", "2x", None),
        // For the generator 3 is not a number the game takes.
        (&[(KIND, "3")], "fsr", "2x", None),
    ];
    for &(env, generator, multiplier, xess) in cases {
        let saved = Values::from([
            ("frame_generator".into(), generator.into()),
            ("frame_generation".into(), multiplier.into()),
        ]);
        let inherited = |key: &str| {
            let (_, value) = env.iter().find(|(name, _)| *name == key)?;
            Some(std::ffi::OsStr::new(*value))
        };
        let choice = FrameGenChoice::resolve(inherited, &saved);
        let label = format!("{env:?} {generator} {multiplier}");
        assert_eq!(choice.xess, xess, "{label}");
        assert!(xess.is_none() || !choice.starts_dlss(), "{label}");
        for arch in ["turing", "ampere", "ada"] {
            for int8 in ["off", "m-int8"] {
                let launch = config::LaunchOptions {
                    dlss_int8: int8.into(),
                    ..Default::default()
                };
                assert!(launch.use_mfg_unlocker);
                let runtime = dlss_fg_runtime(&launch, true, choice, || Some(arch.into()));
                if xess.is_some() {
                    assert_eq!(runtime, DlssFg::NoPlugin, "{label} {arch} {int8}");
                } else if arch != "ada" {
                    assert_ne!(runtime, DlssFg::NoPlugin, "{label} {arch} {int8}");
                }
            }
        }
    }
    // A numeric rate asks for DLSS as the name does.
    let saved = Values::new();
    let choice = FrameGenChoice::resolve(
        |key| (key == RATE).then_some(std::ffi::OsStr::new("3")),
        &saved,
    );
    assert!(choice.starts_dlss() && choice.multiplier == "3x");
}

#[test]
fn mfg_first_launch_menu_is_marked_seen() {
    assert_eq!(
        mfg_menu_marked_seen("").unwrap(),
        "[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
    );
    assert_eq!(
        mfg_menu_marked_seen("[Overlay]\nLayoutScale=1.5\n[Diagnostics]\nLogging=0\n").unwrap(),
        "[Overlay]\r\nLayoutScale=1.5\r\nFirstLaunchMenuShown=1\r\n[Diagnostics]\r\nLogging=0\r\n"
    );
    assert_eq!(
        mfg_menu_marked_seen("[Overlay]\r\nFirstLaunchMenuShown=0\r\n").unwrap(),
        "[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
    );
    assert_eq!(
        mfg_menu_marked_seen("[overlay]\nFirstLaunchMenuShown = 1\n"),
        None
    );
    assert_eq!(
        mfg_menu_marked_seen("[Diagnostics]\nLogging=0").unwrap(),
        "[Diagnostics]\r\nLogging=0\r\n\r\n[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
    );
}

#[test]
fn mfg_unlocker_auto_resolves_and_requires_streamline() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("bin");
    let game = temp.path().join("game");
    let mfg = root.join("mfg").join("MFGUnlocker.dll");
    fs::create_dir_all(mfg.parent().unwrap()).unwrap();
    fs::write(&mfg, b"dll").unwrap();

    let mut launch = config::LaunchOptions::default();
    assert!(launch.use_mfg_unlocker);
    let resolve =
        |launch: &config::LaunchOptions, streamline, arch: Option<&str>, generator: &str, mult: &str| {
            let saved = Values::from([
                ("frame_generator".into(), generator.into()),
                ("frame_generation".into(), mult.into()),
            ]);
            let choice = FrameGenChoice::resolve(|_| None, &saved);
            let runtime =
                dlss_fg_runtime(launch, streamline, choice, || arch.map(str::to_owned));
            resolve_mfg_unlocker(&root, &game, launch, runtime).unwrap()
        };
    for (arch, mult, expected) in [
        ("blackwell", "2x", false),
        ("blackwell", "4x", false),
        ("ada", "2x", false),
        ("ada", "3x", true),
        ("ada", "4x", true),
        ("ampere", "2x", true),
        ("turing", "4x", true),
        ("ampere", "off", true),
        ("turing", "default", true),
        ("ada", "off", false),
        ("blackwell", "off", false),
        ("unknown", "2x", false),
    ] {
        assert_eq!(
            resolve(&launch, true, Some(arch), "dlss", mult),
            expected.then(|| mfg.clone()),
            "{arch} {mult}"
        );
    }
    assert_eq!(resolve(&launch, false, Some("ampere"), "dlss", "2x"), None);
    assert_eq!(resolve(&launch, true, None, "dlss", "2x"), None);
    assert_eq!(
        resolve(&launch, true, Some("ampere"), "fsr", "2x"),
        Some(mfg.clone())
    );
    assert_eq!(resolve(&launch, true, Some("ampere"), "xess", "2x"), None);
    assert_eq!(resolve(&launch, true, Some("ada"), "fsr", "4x"), None);

    launch.use_mfg_unlocker = false;
    assert_eq!(resolve(&launch, true, Some("ada"), "dlss", "3x"), None);
    for mult in ["off", "2x"] {
        assert_eq!(resolve(&launch, true, Some("ampere"), "dlss", mult), None);
    }
    launch.use_mfg_unlocker = true;
    launch.dlss_int8 = "m-int8".into();
    for arch in ["turing", "ampere"] {
        assert_eq!(resolve(&launch, true, Some(arch), "dlss", "2x"), None);
    }
}

/// These overrides pass through unless the user explicitly selects a mode.
const OPTIONAL_OVERRIDES: &[&str] = &["LARP_D3D12_DRED", "LARP_DUALSENSE", "LARP_DS_SDL"];

/// Every `"LARP_*"` key literal in `prepare_command`'s source, so a key added there later
/// without adding it to [`MANAGED_LARP_ENV_KEYS`] fails this test.
fn prepare_command_literal_keys() -> Vec<String> {
    let source = include_str!("environment.rs");
    let start = source
        .find("fn build_for_adapter(")
        .expect("command builder in environment.rs");
    // (up to its closing brace, the first line that is only `}`, whatever the line endings)
    let mut keys = Vec::new();
    let mut closed = false;
    for line in source[start..].lines() {
        if line.trim_end() == "}" {
            closed = true;
            break;
        }
        let mut rest = line;
        while let Some(at) = rest.find("\"LARP_") {
            let tail = &rest[at + 1..];
            let end = tail.find('"').expect("closing quote");
            keys.push(tail[..end].to_owned());
            rest = &tail[end + 1..];
        }
    }
    assert!(closed, "end of prepare_command");
    keys
}

#[test]
fn every_key_prepare_command_sets_is_managed() {
    let literals = prepare_command_literal_keys();
    // (a sanity check that the scan found the body: these are set on every launch)
    for key in [
        "LARP_LOG",
        "LARP_GAME_DIR",
        "LARP_RT",
        "LARP_NO_TEARING",
        "LARP_XESS_FG",
        "LARP_XESS_PATH",
    ] {
        assert!(
            literals.iter().any(|k| k == key),
            "{key} not found in prepare_command"
        );
    }
    for key in &literals {
        if OPTIONAL_OVERRIDES.contains(&key.as_str()) {
            assert!(
                !is_managed_larp_env(key),
                "{key} must pass through by default"
            );
            continue;
        }
        assert!(
            is_managed_larp_env(key),
            "{key} is set by prepare_command but not managed"
        );
    }
    for def in SETTINGS {
        if let Some(key) = def.env {
            assert!(
                is_managed_larp_env(&key.to_ascii_uppercase()),
                "SETTINGS env key {key} not managed"
            );
        }
    }

    // And what a launch with every optional key turned on really sets.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("launcher");
    let game = temp.path().join("game");
    let runtime = game.join("bin").join("dlss-int8");
    fs::create_dir_all(&runtime).unwrap();
    fs::write(runtime.join("dlssg_sm86.dll"), b"marker").unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let mut config = Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: temp.path().join("data"),
            cache_dir: temp.path().join("cache"),
            ..Default::default()
        },
        ..Default::default()
    };
    let launch = &mut config.launch;
    launch.resolution = "1920x1080".into();
    launch.dlss_preset = "k".into();
    launch.dlss_int8 = "m-int8".into();
    launch.ultimate_edition = true;
    launch.allow_tearing = false;
    launch.ds_input = PlayStationInput::Native;
    launch.ds_triggers = false;
    launch.ds_haptics = false;
    launch.ds_trigger_strength = "weak".into();
    launch.ds_lightbar = "off".into();
    launch.mip_bias = Some(-0.5);
    launch.kept_mips_mb = Some(1024);
    launch.dstorage_cache_gb = Some(4);
    launch.gpu_crash_diagnostics = true;
    let child = prepare_command(&config, &root, Kind::Play).unwrap();
    let set: Vec<String> = child
        .get_envs()
        .filter(|(_, value)| value.is_some())
        .map(|(key, _)| key.to_string_lossy().to_ascii_uppercase())
        .filter(|key| key.starts_with("LARP_"))
        .collect();
    for key in [
        "LARP_RESOLUTION",
        "LARP_NO_TEARING",
        "LARP_MIP_BIAS",
        "LARP_KEPT_MIPS_MB",
        "LARP_DSTORAGE_CACHE_GB",
        "LARP_D3D12_DRED",
        "LARP_DUALSENSE",
        "LARP_DS_SDL",
    ] {
        assert!(
            set.iter().any(|k| k == key),
            "{key} not set by the test launch"
        );
    }
    for key in &set {
        if OPTIONAL_OVERRIDES.contains(&key.as_str()) {
            continue;
        }
        assert!(
            is_managed_larp_env(key),
            "{key} is set by prepare_command but not managed"
        );
    }
}

#[test]
fn optional_overrides_preserve_auto_and_route_playstation_independently_of_effects() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("launcher");
    let game = temp.path().join("game");
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let mut config = Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: temp.path().join("data"),
            cache_dir: temp.path().join("cache"),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(!config.launch.gpu_crash_diagnostics, "off by default");
    let launch_env = |child: &Command, name: &str| {
        child
            .get_envs()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .and_then(|(_, value)| value.map(|v| v.to_owned()))
    };
    let child = prepare_command(&config, &root, Kind::Play).unwrap();
    assert_eq!(launch_env(&child, "LARP_D3D12_DRED"), None);
    assert_eq!(config.launch.ds_input, PlayStationInput::Auto);
    for key in ["LARP_DUALSENSE", "LARP_DS_SDL", "LARP_SDL_PATH"] {
        // No explicit assignment or removal, even when inherited.
        assert!(!child.get_envs().any(|(k, _)| k.eq_ignore_ascii_case(key)));
    }
    config.launch.gpu_crash_diagnostics = true;
    for (mode, hid, sdl) in [
        (PlayStationInput::Native, "native", "0"),
        (PlayStationInput::Sdl, "auto", "1"),
    ] {
        config.launch.ds_input = mode;
        for enabled in [true, false] {
            config.launch.ds_triggers = enabled;
            config.launch.ds_haptics = enabled;
            config.launch.ds_trigger_strength = "weak".into();
            config.launch.ds_lightbar = "amber".into();
            let child = prepare_command(&config, &root, Kind::Play).unwrap();
            assert_eq!(launch_env(&child, "LARP_D3D12_DRED"), Some("1".into()));
            assert_eq!(launch_env(&child, "LARP_DUALSENSE"), Some(hid.into()));
            assert_eq!(launch_env(&child, "LARP_DS_SDL"), Some(sdl.into()));
            assert_eq!(
                launch_env(&child, "LARP_DS_TRIGGER_STRENGTH"),
                Some("weak".into())
            );
            assert_eq!(launch_env(&child, "LARP_DS_LIGHTBAR"), Some("amber".into()));
            for key in ["LARP_DS_TRIGGERS", "LARP_DS_HAPTICS"] {
                assert_eq!(launch_env(&child, key), (!enabled).then(|| "0".into()));
            }
        }
    }
}

#[test]
fn unmanaged_larp_overrides_pass_through() {
    for key in [
        "LARP_PIPELINE_WORKERS",
        "LARP_SL_BUFFERS",
        "LARP_RT_FAST_TRACE",
        "LARP_SLFG_NO_CAMERA",
        "LARP_SHADER_OPT",
        "LARP_NO_MODS",
        "LARP_WARP",
        "LARP_D3D12_DRED",
    ] {
        assert!(
            !is_managed_larp_env(key),
            "{key} is a user override and must not be cleared"
        );
    }
    // (a managed key matches whatever case the variable was set in)
    assert!(is_managed_larp_env("LARP_RESOLUTION"));
    assert!(is_managed_larp_env("LARP_CACHE_DIR"));
}

#[test]
fn unreadable_mfg_settings_are_left_alone() {
    // The unlocker's ini can hold bytes that are not UTF-8 (an ANSI or
    // UTF-16 file): a failed read must not replace the user's settings.
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("launcher");
    let game = temp.path().join("game");
    for (dir, file) in [
        ("mfg", "MFGUnlocker.dll"),
        ("streamline", "sl.interposer.dll"),
        ("shader-replace", "x"),
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join(file), b"dll").unwrap();
    }
    fs::create_dir_all(&game).unwrap();
    fs::write(game.join(GAME_EXE), b"exe").unwrap();
    let config = Config {
        paths: config::Paths {
            game_dir: game,
            larp_exe: root.join("vodka.exe"),
            data_dir: temp.path().join("data"),
            cache_dir: temp.path().join("cache"),
            ..Default::default()
        },
        ..Default::default()
    };
    let ini = root.join(MFG_UI_INI);
    let ansi = b"[Overlay]\r\nLayoutScale=1.5\r\nFont=Caf\xe9\r\n[Hotkeys]\r\nMenu=45\r\n";
    fs::write(&ini, ansi).unwrap();
    set_frame_generation(&config, "dlss", "2x");
    let child = prepare_command(&config, &root, Kind::Play).unwrap();
    assert!(
        child
            .get_envs()
            .any(|(key, value)| key == "LARP_MFG_UNLOCKER" && value.is_some())
    );
    assert_eq!(fs::read(&ini).unwrap(), ansi);

    // A missing file is still created, and a readable one still updated.
    fs::remove_file(&ini).unwrap();
    prepare_command(&config, &root, Kind::Play).unwrap();
    assert_eq!(
        fs::read(&ini).unwrap(),
        b"[Overlay]\r\nFirstLaunchMenuShown=1\r\n"
    );
    fs::write(&ini, b"[Overlay]\r\nLayoutScale=1.5\r\n").unwrap();
    prepare_command(&config, &root, Kind::Play).unwrap();
    assert_eq!(
        fs::read(&ini).unwrap(),
        b"[Overlay]\r\nLayoutScale=1.5\r\nFirstLaunchMenuShown=1\r\n"
    );
}

#[test]
fn powershell_quoting_doubles_every_quote_powershell_reads_as_one() {
    assert_eq!(ps_single_quote(r"C:\Games\VODKA 1"), r"'C:\Games\VODKA 1'");
    assert_eq!(ps_single_quote(r"C:\It's"), r"'C:\It''s'");
    // PowerShell also ends a single-quoted string at U+2018, U+2019,
    // U+201A and U+201B, and reads a doubled one as that character.
    assert_eq!(
        ps_single_quote("C:\\O\u{2019}Brien"),
        "'C:\\O\u{2019}\u{2019}Brien'"
    );
    assert_eq!(
        ps_single_quote("\u{2018}a\u{201A}b\u{201B}"),
        "'\u{2018}\u{2018}a\u{201A}\u{201A}b\u{201B}\u{201B}'"
    );
}
