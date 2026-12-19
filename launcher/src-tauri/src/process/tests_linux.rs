use super::*;
use crate::{platform, tests_contract::isolated};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{PermissionsExt, symlink};

fn fake_package(command: &mut Command, root: &Path) {
    let install = root.join("install");
    let linux = install.join("linux");
    let tool = root.join("tools");
    for dir in [
        &linux,
        &tool,
        &install.join("shader-replace"),
        &root.join("GE Proton"),
        &root.join("wine/drive_c"),
        &root.join("wine/dosdevices"),
        &root.join("日本 '$ test/game"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(
        root.join("日本 '$ test/game").join(config::GAME_EXE),
        b"game",
    )
    .unwrap();
    fs::write(install.join("vodka.exe"), b"core").unwrap();
    fs::write(install.join("shader-replace/test.dxil"), b"shader").unwrap();
    fs::write(install.join("d3dcompiler_47.dll"), b"fixture").unwrap();
    let common = include_str!("../../../../linux/common.sh").replace(
        "3e56c1a0867aa04cbca948b3664fcac5d51275865cd044a45a3fd6ce636ee914",
        &format!("{:x}", Sha256::digest(b"fixture")),
    );
    for (name, text) in [
        ("common.sh", common.as_str()),
        ("run.sh", include_str!("../../../../linux/run.sh")),
        ("setup.sh", include_str!("../../../../linux/setup.sh")),
    ] {
        fs::write(linux.join(name), text.replace("\r\n", "\n")).unwrap();
    }
    symlink("/", root.join("wine/dosdevices/z:")).unwrap();
    let mut pe = [0u8; 160];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 128;
    pe[128..134].copy_from_slice(b"PE\0\0\x64\x86");
    pe[152..154].copy_from_slice(b"\x0b\x02");
    for file in ["d3d12.dll", "d3d12core.dll", "dxgi.dll"] {
        fs::write(install.join(file), pe).unwrap();
    }
    for runner in [
        tool.join("umu-run"),
        tool.join("wine"),
        root.join("GE Proton/proton"),
    ] {
        fs::write(&runner,r#"#!/bin/bash
printf '%s\n' "$@" > "$RECORD"
printf '%s\n' "$PWD" "$WINEPREFIX" "$LARP_FSR_PATH" "$LARP_FRAME_RATE" "$LARP_UPSCALER_SCALE" "$LARP_FRAME_GENERATION" "$VKD3D_CONFIG" "$LARP_PIPELINE_WORKERS" "$LARP_GAME_DIR" > "$RECORD.env"
if [[ $2 == prepare-shaders && -f $RECORD.legacy ]]; then echo "unrecognized subcommand 'prepare-shaders'" >&2; exit 2; fi
echo 'prepared 2/2 shaders (2 cached, 0 newly translated, 3 pipelines, 0 skipped)'
"#).unwrap();
        fs::set_permissions(runner, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let hook = root.join("hook");
    fs::write(&hook, "touch \"$HOME/hook-ran\"").unwrap();
    command
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", "relative")
        .env("XDG_DATA_HOME", "relative")
        .env("XDG_CACHE_HOME", "")
        .env("BASH_ENV", hook)
        .env("PATH", format!(":.:{}:/bin:/usr/bin", tool.display()))
        .env("PROTONPATH", root.join("GE Proton"))
        .env("RECORD", root.join("record"))
        .env("WINEPREFIX", root.join("inherited"))
        .env("LARP_FRAME_RATE", "40")
        .env("LARP_PIPELINE_WORKERS", "7")
        .env("LARP_FSR_PATH", "/run/media/test/fsr")
        .env("VKD3D_CONFIG", "custom")
        .env("VODKA_RUNNER", "proton")
        .env_remove("VODKA_DEV_ROOT");
}

#[test]
fn native_argv_environment_checks_and_fallback() {
    isolated(fake_package, |root| {
        let base = root.join(".config/vodka");
        let mut c = Config::initial(&base);
        assert_eq!(c.paths.larp_exe, root.join("install/vodka.exe"));
        assert_eq!(c.paths.data_dir, root.join(".local/share/vodka/data"));
        assert_eq!(c.paths.cache_dir, root.join(".cache/vodka"));
        c.paths.game_dir = root.join("日本 '$ test");
        c.linux.wine_prefix = root.join("wine");
        c.linux
            .pins
            .insert("upscaler_mode".into(), "quality".into());
        assert!(
            dry_check(c.clone())
                .unwrap()
                .contains("Files and launcher found")
        );
        for name in [
            "record",
            "hook-ran",
            "inherited",
            ".local",
            ".cache",
            "日本 '$ test/game/bindings.ini",
        ] {
            assert!(!root.join(name).exists(), "{name}");
        }
        let mut invalid = c.clone();
        invalid.paths.cache_dir = invalid.paths.data_dir.join("inside");
        assert!(dry_check(invalid).is_err());
        let mut invalid = c.clone();
        invalid.paths.larp_exe = root.join("other.exe");
        assert!(dry_check(invalid).is_err());
        symlink(root.join("inherited"), root.join("alias")).unwrap();
        let mut invalid = c.clone();
        invalid.linux.wine_prefix = root.join("alias");
        assert!(dry_check(invalid).is_err());
        assert!(!root.join(".local").exists());
        let mapped = |p: &Path| format!("Z:{}", p.display().to_string().replace('/', "\\"));
        for runner in [platform::Runner::Proton, platform::Runner::Wine] {
            c.linux.runner = runner;
            for (kind, mode) in [
                (Kind::Shaders, "full"),
                (Kind::Shaders, "fast"),
                (Kind::Shaders, "balanced"),
                (Kind::Play, "full"),
            ] {
                c.launch.prepare_mode = mode.into();
                let ctx = LaunchContext::new(&mut c, kind).unwrap();
                let dir = c.paths.larp_exe.parent().unwrap();
                let mut cmd = planned(&ctx, &c, dir, kind, false).unwrap();
                let legacy = root.join("record.legacy");
                if kind == Kind::Shaders {
                    fs::write(&legacy, "").unwrap();
                }
                let out = cmd.output().unwrap();
                let args = || {
                    fs::read_to_string(root.join("record"))
                        .unwrap()
                        .lines()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                let a = args();
                assert_eq!(a[0], mapped(&c.paths.larp_exe));
                if kind == Kind::Shaders {
                    assert_eq!(a[1], "prepare-shaders");
                    assert_eq!(a[2], mapped(&c.paths.game_dir));
                    assert_eq!(&a[3..5], ["--console", "series-s"]);
                    assert_eq!(a[5..], *prepare_args(mode));
                    let report = RunReport {
                        exit: out.status,
                        unknown_prepare: unsupported_preparation(&String::from_utf8_lossy(
                            &out.stderr,
                        )),
                        compatibility_mode: false,
                        pid: 0,
                        started: 0,
                        diagnostics: Default::default(),
                    };
                    let retry = Runner::default().should_translate(kind, &report, mode);
                    if mode == "balanced" {
                        assert!(retry.is_err())
                    } else {
                        assert!(retry.unwrap());
                        assert!(
                            planned(&ctx, &c, dir, kind, true)
                                .unwrap()
                                .output()
                                .unwrap()
                                .status
                                .success()
                        );
                        assert_eq!(args()[1], "translate");
                    }
                    fs::remove_file(legacy).unwrap();
                    assert!(cmd.output().unwrap().status.success());
                } else {
                    assert!(out.status.success());
                    assert_eq!(a[1], "run");
                    assert_eq!(a[2], mapped(&ctx.game));
                    assert_eq!(
                        &a[3..],
                        ["--execute", "--console", "series-s", "--", "-skipToIIS"]
                    );
                }
                let env = fs::read_to_string(root.join("record.env")).unwrap();
                let lines: Vec<_> = env.lines().collect();
                assert_eq!(lines[0], c.paths.data_dir.to_str().unwrap());
                assert_eq!(
                    lines[1],
                    root.join(if runner == platform::Runner::Wine {
                        "wine"
                    } else {
                        "inherited"
                    })
                    .to_str()
                    .unwrap()
                );
                assert_eq!(
                    &lines[2..8],
                    [
                        r"Z:\run\media\test\fsr",
                        "40",
                        "0.6666666666666666",
                        "off",
                        "custom",
                        "7"
                    ]
                );
                assert_eq!(lines[8], mapped(&c.paths.game_dir));
            }
        }
        assert!(!root.join("hook-ran").exists());
    });
}

#[test]
fn migration_is_explicit_once_and_preserves_the_source() {
    isolated(fake_package, |root| {
        let base = root.join(".config/vodka");
        fs::create_dir_all(&base).unwrap();
        let legacy = base.join("launcher.json");
        fs::write(&legacy, "bad").unwrap();
        assert!(platform::prior(&base).is_err());
        assert!(Config::load(&base).is_err());
        assert!(platform::accept(&base, true).is_err());
        assert!(!base.join("launcher-config.json").exists());
        let old = r#"{"runner":"Wine","game":"~/日本 '$ test","future":5,"cache":"~/cache","mode":"Fast","wine_prefix":"~/wine"}"#;
        fs::write(&legacy, old).unwrap();
        assert!(platform::prior(&base).unwrap().is_some());
        assert!(!base.join("launcher-config.json").exists());
        let c = platform::accept(&base, true).unwrap();
        assert_eq!(c.paths.game_dir, root.join("日本 '$ test/game"));
        assert_eq!(c.launch.prepare_mode, "fast");
        assert_eq!(c.paths.cache_dir, root.join("cache"));
        assert_eq!(fs::read_to_string(&legacy).unwrap(), old);
        assert!(platform::accept(&base, true).is_err());
        assert_eq!(Config::load(&base).unwrap(), c);
        let raw = Config::read_saved(&base).unwrap().unwrap();
        assert!(raw.paths.data_dir.as_os_str().is_empty());
        assert!(raw.linux.automatic.is_empty());
        assert_eq!(raw.paths.cache_dir, root.join("cache"));
        let mut chosen = c;
        chosen.paths.data_dir = root.join("custom-data");
        chosen.save(&base).unwrap();
        let loaded = Config::load(&base).unwrap();
        assert_eq!(loaded.paths.data_dir, chosen.paths.data_dir);
        assert!(!loaded.linux.automatic.contains_key("dataDir"));
    });
}

#[test]
fn unsupported_actions_fail_closed() {
    assert!(platform::authorize_update().is_err());
    assert!(platform::install_compiler(false).is_err());
    assert!(LaunchContext::new(&mut Config::default(), Kind::Profile).is_err());
    assert!(!platform::runtime_allowed("agility"));
    for id in ["nvprofile", "hags", "pagefile", "gpupref"] {
        assert!(crate::pcsetup::apply(id, &Config::default(), Path::new("")).is_err());
    }
}

#[test]
fn host_signal_and_exit_do_not_claim_guest_crashes() {
    use std::os::unix::process::ExitStatusExt;
    let t = tempfile::tempdir().unwrap();
    fs::create_dir(t.path().join("7952987A")).unwrap();
    fs::write(
        t.path().join("7952987A/crashes.log"),
        "unix time 17, process 0\nwindows commit limit reached",
    )
    .unwrap();
    for (raw, label) in [(9, "signal 9"), (1 << 8, "runner exited")] {
        let report = RunReport {
            exit: ExitStatus::from_raw(raw),
            pid: 0,
            started: 1,
            unknown_prepare: false,
            compatibility_mode: false,
            diagnostics: Diagnostics::default(),
        };
        let (message, startup, crash) =
            diagnose_exit(Kind::Play, &report, t.path(), t.path(), None);
        assert!(message.contains(label));
        assert!(startup.is_none());
        assert!(crash.is_none());
    }
}

#[test]
fn setup_guards_both_installations_and_rejects_untrusted_fixes() {
    isolated(fake_package, |base| {
        let root = base.join("install");
        let other = base.join("other");
        let mut c = Config::initial(base);
        let pack = other.join("shader-replace");
        fs::create_dir_all(&pack).unwrap();
        let marker = pack.join(".shader-pack-version");
        fs::write(&marker, b"keep").unwrap();
        c.paths.shader_replace = pack;
        let clean = || crate::pcsetup::apply("shaders", &c, &root);
        for target in [&root, &other] {
            let _other = crate::instance::lock_install(target).unwrap();
            assert!(clean().unwrap_err().to_string().contains("already in use"));
            assert_eq!(fs::read(&marker).unwrap(), b"keep");
        }
        clean().unwrap();
        assert!(!marker.exists());
        fs::write(&marker, b"keep").unwrap();
        fs::remove_file(&c.paths.larp_exe).unwrap();
        assert!(clean().is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"keep");
        for id in ["nvprofile", "gpupref"] {
            assert!(
                crate::pcsetup::apply(id, &c, &root)
                    .unwrap_err()
                    .to_string()
                    .contains("Unsupported")
            );
        }
    });
}
