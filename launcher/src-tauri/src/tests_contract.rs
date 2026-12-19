use super::*;
use config::GAME_EXE;
#[cfg(windows)]
use config::Paths;
use serde_json::{Value, json, to_value};
use std::{env, process::Command};

// Another test can fork while fs::copy still has the fixture open for writing.
// On Linux ETXTBSY lasts only until that unrelated child reaches exec. Retry
// just the failed spawn, never a test that actually started.
pub(crate) fn start_fixture<T>(mut start: impl FnMut() -> std::io::Result<T>) -> T {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match start() {
            Err(error) if cfg!(target_os = "linux")
                && error.kind() == std::io::ErrorKind::ExecutableFileBusy
                && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            result => return result.unwrap(),
        }
    }
}

// Config discovery reads current_exe, cwd and environment. Run just this test
// beside fixture files so parallel tests never see a modified environment.
pub(crate) fn isolated(setup: impl FnOnce(&mut Command, &Path), check: impl FnOnce(&Path)) {
    const FIXTURE: &str = "VODKA_LAUNCHER_CONTRACT_FIXTURE";
    if let Some(root) = env::var_os(FIXTURE) {
        let root = PathBuf::from(root);
        assert_eq!(
            env::current_exe().unwrap(),
            root.join("install/launcher.exe")
        );
        check(&root);
        return;
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("install")).unwrap();
    fs::create_dir(root.join("work")).unwrap();
    let exe = root.join("install/launcher.exe");
    fs::copy(env::current_exe().unwrap(), &exe).unwrap();
    let mut child = Command::new(exe);
    child.current_dir(root.join("work")).env(FIXTURE, root);
    for (key, _) in env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("LARP_")
        {
            child.env_remove(key);
        }
    }
    setup(&mut child, root);
    child.args(["--exact", std::thread::current().name().unwrap()]);
    let output = start_fixture(|| child.output());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[cfg(windows)]
fn empty_config_has_the_windows_wire_defaults() {
    let defaults: serde_json::Value = serde_json::from_str(
        r#"{
        "activeProfile": "Default", "profiles": {},
        "language": "auto",
        "rememberWindowState": true,
        "theme": {"preset": "ember", "colors": {}},
        "paths": {
            "gameDir": "", "larpExe": "", "dataDir": "", "cacheDir": "",
            "bindings": "", "shaderReplace": "", "modsDir": ""
        },
        "launch": {
            "console": "series-s", "resolution": "default", "skipIntro": true,
            "streamBudget": null, "cardBudget": null, "keptMipsMb": null,
            "ultimateEdition": false, "viceCityPack": false,
            "dlssPreset": "default", "dlssInt8": "off", "rt": "hardware", "mipBias": null,
            "subrenderWorkers": 0, "lazyPipelines": false, "prepareMode": "full",
            "perfOverlay": false, "hidePipelineBanner": false, "autoMinimize": true, "autoRuntimes": true,
            "gameLanguage": "auto", "ultrawide": false, "disableNativeMods": false,
            "allowTearing": true, "vsync": false, "asyncCompute": true,
            "weatherFix": false, "rainFix": false, "gpuCrashDiagnostics": false,
            "dsInput": "auto", "dsTriggers": true, "dsTriggerStrength": "strong",
            "dsLightbar": "dynamic", "dsHaptics": true, "dstorageCacheGb": null,
            "useMfgUnlocker": true, "mfgUnlocker": ""
        }
    }"#,
    )
    .unwrap();
    assert_eq!(to_value(Config::default()).unwrap(), defaults);
    assert_eq!(
        to_value(serde_json::from_str::<Config>("{}").unwrap()).unwrap(),
        defaults
    );
}

#[cfg(windows)]
#[test]
fn initial_paths_distinguish_working_directory_portable_and_base() {
    isolated(
        |_, _| {},
        |root| {
            let base = root.join("app config");
            let install = root.join("install");
            let game = root.join("work");
            let initial = || Config::load(&base).unwrap().paths;
            assert_eq!(
                initial(),
                Paths {
                    data_dir: base.join("data"),
                    cache_dir: base.join("cache"),
                    ..Paths::default()
                }
            );

            fs::write(install.join("vodka-portable.txt"), "").unwrap();
            assert!(portable_directory(&install));
            assert!(!use_legacy_directory(&install, false));
            fs::create_dir(install.join("cache")).unwrap();
            fs::create_dir(install.join("data")).unwrap();
            fs::write(install.join("vodka.exe"), "").unwrap();
            fs::write(install.join(GAME_EXE), "").unwrap();
            assert_eq!(initial().game_dir, install);
            assert_eq!(initial().data_dir, install.join("data"));

            fs::write(game.join(GAME_EXE), "").unwrap();
            fs::write(game.join("bindings.ini"), "").unwrap();
            fs::write(game.join("vodka.exe"), "").unwrap();
            fs::create_dir(game.join("data")).unwrap();
            fs::create_dir(game.join("cache")).unwrap();
            assert_eq!(
                initial(),
                Paths {
                    game_dir: game.clone(),
                    larp_exe: install.join("vodka.exe"),
                    bindings: game.join("bindings.ini"),
                    data_dir: game.join("data"),
                    cache_dir: install.join("cache"),
                    ..Paths::default()
                }
            );
            assert!(!base.exists());
        },
    );
}

#[cfg(windows)]
#[test]
fn initial_environment_beats_discovery_but_saved_paths_win_on_reload() {
    isolated(
        |child, root| {
            for (key, dir) in [
                ("LARP_GAME_DIR", "game"),
                ("LARP_DATA_DIR", "profile"),
                ("LARP_CACHE_DIR", "warm cache"),
                ("LARP_MNK_BINDINGS", "keys.ini"),
                ("LARP_SHADER_REPLACE", "pack"),
            ] {
                child.env(key, root.join(dir));
            }
        },
        |root| {
            let base = root.join("install");
            fs::create_dir_all(root.join("game/bin")).unwrap();
            fs::write(root.join("game/bin/larp.exe"), "").unwrap();
            fs::write(root.join("work").join(GAME_EXE), "").unwrap();
            fs::create_dir(base.join("cache")).unwrap();
            fs::create_dir(root.join("game/data")).unwrap();
            let mut config = Config::load(&base).unwrap();
            assert_eq!(
                config.paths,
                Paths {
                    game_dir: root.join("game"),
                    larp_exe: root.join("game/bin/larp.exe"),
                    data_dir: root.join("profile"),
                    cache_dir: root.join("warm cache"),
                    bindings: root.join("keys.ini"),
                    shader_replace: root.join("pack"),
                    ..Paths::default()
                }
            );
            config.paths.data_dir = root.join("saved");
            config.paths.cache_dir = root.join("saved cache");
            config.save(&base).unwrap();
            assert!(portable_directory(&base));
            assert!(use_legacy_directory(&base, false));
            assert_eq!(Config::load(&base).unwrap(), config);
        },
    );
}

#[test]
#[cfg(windows)]
fn migration_prefers_legacy_sibling_and_persists_repairs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("launcher-config.json");
    let old = root.join("old");
    fs::create_dir(&old).unwrap();
    let stamp = format!("MZ\0VODKA-BUILD-ID:{};", env!("VODKA_BUILD_ID"));
    fs::write(old.join("vodka.exe"), &stamp).unwrap();
    fs::write(root.join("vodka.exe"), &stamp).unwrap();
    let mut paths = Paths {
        larp_exe: old.join("LARP.EXE"),
        ..Paths::default()
    };
    assert!(config::migrate_core_exe(&mut paths, Some(root)));
    assert_eq!(paths.larp_exe, old.join("vodka.exe"));
    assert!(!config::migrate_core_exe(&mut paths, Some(root)));
    paths.larp_exe = old.join("missing.exe");
    assert!(config::migrate_core_exe(&mut paths, Some(root)));
    assert_eq!(paths.larp_exe, root.join("vodka.exe"));

    for (workers, clamped) in [(0, 0), (1, 5), (5, 5), (6, 6), (7, 7), (8, 8), (99, 8)] {
        fs::write(
            &file,
            json!({
                "language": "unsupported", "paths": {"larpExe": old.join("larp.exe")},
                "launch": {"subrenderWorkers": workers, "rt": "off", "gameLanguage": "unknown",
                           "dsPreferNative": true, "console": "series-x"}
            })
            .to_string(),
        )
        .unwrap();
        let loaded = Config::load(root).unwrap();
        assert_eq!(loaded.paths.larp_exe, old.join("vodka.exe"));
        assert_eq!(loaded.language, "auto");
        assert_eq!(loaded.launch.game_language, "auto");
        assert_eq!(loaded.launch.rt, "hardware");
        assert_eq!(loaded.launch.console, "series-x");
        assert_eq!(loaded.launch.ds_input, config::PlayStationInput::Native);
        assert_eq!(loaded.launch.subrender_workers, clamped);
        loaded.validate().unwrap();
        let saved: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(saved, to_value(loaded).unwrap());
    }
}

#[test]
fn launcher_palettes_and_legacy_colors_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    for preset in [
        "ember", "obsidian", "paper", "vice", "ocean", "leonida", "zinc", "chalk",
    ] {
        config.theme.preset = preset.into();
        config.save(dir.path()).unwrap();
        assert_eq!(Config::load(dir.path()).unwrap().theme, config.theme);
    }

    // Ink was saved as Obsidian with explicit token overrides.
    config.theme = serde_json::from_value(json!({
        "preset": "obsidian",
        "colors": {
            "bg": "#000000", "bg-elevated": "#080808", "surface": "#111111",
            "surface-hover": "#1d1d1d", "border": "#2c2c2c", "border-strong": "#686868",
            "fg": "#ffffff", "fg-muted": "#c2c2c2", "fg-subtle": "#808080",
            "accent": "#ffffff", "accent-fg": "#000000", "ok": "#ffffff",
            "warn": "#b8b8b8", "danger": "#ffffff"
        }
    }))
    .unwrap();
    config.save(dir.path()).unwrap();
    assert_eq!(Config::load(dir.path()).unwrap().theme, config.theme);
    config.theme.preset = "unknown".into();
    assert!(config.validate().is_err());
}

#[test]
fn unknown_json_survives_a_clean_read_but_is_dropped_on_rewrite() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("launcher-config.json");
    let exe = root.join("custom.exe");
    fs::write(&exe, "").unwrap();
    let mut input = json!({
        "future": {"value": 1}, "launch": {"future": 2},
        "paths": {"larpExe": exe, "future": 3}, "theme": {"future": 4}
    });
    let original = input.to_string();
    fs::write(&file, &original).unwrap();
    let config = Config::load(root).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    // Both ordinary saves and migrations rewrite only fields known to Config.
    config.save(root).unwrap();
    let saved = fs::read(&file).unwrap();
    let json: Value = serde_json::from_slice(&saved).unwrap();
    for object in [&json, &json["launch"], &json["paths"], &json["theme"]] {
        assert!(object.get("future").is_none());
    }
    input["launch"]["rt"] = json!("off");
    fs::write(&file, input.to_string()).unwrap();
    assert_eq!(Config::load(root).unwrap(), config);
    assert_eq!(fs::read(&file).unwrap(), saved);
}

#[test]
fn malformed_json_bootstraps_with_a_notice_without_rewriting_the_file() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("launcher-config.json");
    fs::write(&file, "{").unwrap();
    let bootstrap = load_bootstrap(&Launcher::new(temp.path().to_owned())).unwrap();
    assert_eq!(bootstrap.config_path, file);
    assert!(bootstrap.notice.unwrap().contains("launcher-config.json"));
    assert_eq!(fs::read(&file).unwrap(), b"{");
}

#[test]
fn path_picker_contract_validates_type_extension_and_writable_ancestors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for name in [
        GAME_EXE,
        "custom.EXE",
        "larp-launcher.exe",
        "vodka-launcher.exe",
        "file.INI",
        "file.DLL",
    ] {
        fs::write(root.join(name), "").unwrap();
    }
    for (key, optional, valid, invalid) in [
        ("gameDir", false, root.to_owned(), root.join("missing")),
        (
            "larpExe",
            false,
            root.join("custom.EXE"),
            root.join(GAME_EXE),
        ),
        (
            "cacheDir",
            false,
            root.join("new/cache"),
            root.join("file.INI"),
        ),
        (
            "dataDir",
            false,
            root.join("new/data"),
            root.join("file.DLL/child"),
        ),
        (
            "bindings",
            true,
            root.join("file.INI"),
            root.join("file.DLL"),
        ),
        (
            "mfgUnlocker",
            true,
            root.join("file.DLL"),
            root.join("file.INI"),
        ),
        ("modsDir", true, root.to_owned(), root.join("missing")),
        (
            "shaderReplace",
            true,
            root.to_owned(),
            root.join("file.INI"),
        ),
    ] {
        assert_eq!(
            check_path(key.into(), PathBuf::new()).is_ok(),
            optional,
            "{key}"
        );
        assert!(check_path(key.into(), "relative".into()).is_err(), "{key}");
        // Linux can only use the runtime verified beside this launcher.
        #[cfg(target_os = "linux")]
        if key == "larpExe" {
            assert!(check_path(key.into(), valid).is_err());
            assert!(check_path(key.into(), invalid).is_err());
            continue;
        }
        assert!(check_path(key.into(), valid).is_ok(), "{key}");
        assert!(check_path(key.into(), invalid).is_err(), "{key}");
    }
    for name in [
        "larp-launcher.exe",
        "vodka-launcher.exe",
        "file.INI",
        "missing.exe",
    ] {
        assert!(validate_path("larpExe", &root.join(name)).is_err());
    }
    assert!(validate_path("unknown", root).is_err());
    assert!(!root.join("new").exists());
    fs::write(root.join("7952987A"), "").unwrap();
    assert!(validate_path("dataDir", root).is_err());
    fs::write(root.join(".larp-root"), "").unwrap();
    for key in ["cacheDir", "dataDir"] {
        assert!(validate_path(key, &root.join("new")).is_err());
    }
}

#[test]
fn update_progress_payload() {
    for total in [None, Some(8_000_000_000_u64)] {
        let progress = updater::UpdateProgress {
            stage: "download".into(),
            message: "Downloading".into(),
            bytes: 5_000_000_000,
            total,
        };
        assert_eq!(
            to_value(progress).unwrap(),
            json!({
                "stage": "download", "message": "Downloading", "bytes": 5_000_000_000_u64, "total": total
            })
        );
    }
}
