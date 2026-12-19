use super::*;
use std::fs;

fn hardware_fixture() -> hardware::Hardware {
    hardware::Hardware {
        arch: "unknown".into(),
        os: "Test OS".into(),
        driver: Some("UMD 32.0.15.7216".into()),
        driver_version: None,
        additional_adapters: vec![],
        gpu: Some("Test GPU".into()),
        vendor_id: None,
        vram_bytes: Some(8 << 30),
        display_width: None,
        display_height: None,
        logical_cores: 8,
    }
}

#[test]
fn startup_and_report_stamp_each_adapter_with_its_own_driver() {
    let temp = tempfile::tempdir().unwrap();
    let mut hw = hardware_fixture();
    hw.arch = "ampere".into();
    hw.driver = Some("572.42".into());
    hw.driver_version = Some("32.0.15.7242 (NVIDIA 572.42)".into());
    hw.additional_adapters.push(hardware::AdditionalAdapter {
        gpu: "AMD Radeon RX 6750 XT".into(),
        vram_bytes: 12 << 30,
        driver_version: Some("32.0.21001.9024".into()),
    });
    assert_eq!(
        startup_gpu_lines(&hw),
        [
            "GPU: Test GPU | Arch: ampere | VRAM (MiB): 8192 | Driver: 32.0.15.7242 (NVIDIA 572.42)",
            "Additional GPU: AMD Radeon RX 6750 XT | Arch: rdna2 | VRAM (MiB): 12288 | Driver: 32.0.21001.9024",
        ]
    );
    let build = |hw: &hardware::Hardware| {
        report(&Config::default(), temp.path(), &History::default(), 0, hw)
    };
    let text = build(&hw);
    assert!(text.contains("Driver: 32.0.15.7242 (NVIDIA 572.42)\nAdditional GPU: AMD Radeon"));
    assert!(text.contains("Arch: rdna2\nVRAM (MiB): 12288\nDriver: 32.0.21001.9024"));
    hw.driver_version = None;
    assert!(build(&hw).contains("Driver: 572.42\n"));
    hw.driver = None;
    assert!(startup_gpu_lines(&hw)[0].ends_with("Driver: unknown"));
    assert!(build(&hw).contains("Driver: unknown\n"));
    hw.driver_version = Some("32.0.15.7 (NVIDIA 500.07)".into());
    hw.gpu = Some("Test GPU\nInjected".into());
    assert!(!startup_gpu_lines(&hw)[0].contains('\n'));
    assert!(build(&hw).contains("Driver: 32.0.15.7 (NVIDIA 500.07)"));
}

#[test]
fn fit_stamp_uses_saved_features_and_is_quiet_with_headroom() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.paths.data_dir = temp.path().join("data");
    fs::create_dir_all(settings::path(&config.paths.data_dir).parent().unwrap()).unwrap();
    fs::write(
        settings::path(&config.paths.data_dir),
        "ray_reconstruction = on\nframe_generation = 2x\n",
    )
    .unwrap();
    #[cfg(target_os = "linux")]
    config.linux.pins.clear();
    let mut hw = hardware_fixture();
    hw.arch = "ampere".into();
    hw.vendor_id = Some(0x10de);
    config.launch.dlss_preset = "M".into();
    let build = |config: &Config, hw: &hardware::Hardware| {
        report(config, temp.path(), &History::default(), 0, hw)
    };
    hw.display_width = Some(2560);
    hw.display_height = Some(1440);
    config.launch.card_budget = Some(6900);
    let tight = build(&config, &hw);
    assert!(tight.contains("Config fit: tight"), "{tight}");
    assert!(tight.contains("upscaler_mode=default"));
    assert!(!tight.contains("dlss_preset=M"));
    config.launch.console = "series-x".into();
    hw.display_width = None;
    hw.display_height = None;
    config.launch.card_budget = None;
    let over = build(&config, &hw);
    let stamp = over
        .lines()
        .find(|line| line.starts_with("Config fit: over"))
        .unwrap();
    assert!(stamp.contains("7.0 GB usable on 8.0 GB ampere"));
    assert!(stamp.contains("ray_reconstruction, frame_generation=2x"));
    assert!(stamp.contains("resolution=default"));
    assert!(!stamp.contains("dlss_preset=M"));
    let json = over
        .lines()
        .find_map(|line| line.strip_prefix("Current launch settings: "))
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(parsed["configFit"]["verdict"], "over");
    hw.vram_bytes = Some(16 << 30);
    let fits = build(&config, &hw);
    assert!(!fits.contains("Config fit:"));
    assert!(fits.contains("\"verdict\":\"fits\""));

    fs::write(settings::path(&config.paths.data_dir), "").unwrap();
    assert!(build(&config, &hw).contains("dlss_preset=M"));
    config.launch.dlss_int8 = "m-perf".into();
    assert!(build(&config, &hw).contains("dlss_int8=m-perf"));
    for missing in [None, Some(0)] {
        hw.vram_bytes = missing;
        let unknown = build(&config, &hw);
        assert!(!unknown.contains("Config fit:"));
        assert!(unknown.contains("\"verdict\":\"fits\""));
    }
}

#[test]
fn log_payload_preserves_stream_and_adds_filter_fields() {
    for (source, kind, text, failed, category, level) in [
        (
            "stderr",
            Kind::Play,
            "2026-01-01T01:02:03Z  INFO vodka: ready",
            false,
            "game",
            "info",
        ),
        (
            "stderr",
            Kind::Play,
            "2026-01-01T01:02:03Z  WARN larp_gpu::shader_cache: missing",
            false,
            "shaders",
            "warn",
        ),
        (
            "stdout",
            Kind::Play,
            "PROGRESS 1/2",
            false,
            "shaders",
            "info",
        ),
        (
            "stderr",
            Kind::Play,
            "larp: unhandled exception 0xc0000005",
            false,
            "game",
            "error",
        ),
        (
            "stderr",
            Kind::Play,
            "Error: malformed image",
            false,
            "game",
            "error",
        ),
        (
            "launcher",
            Kind::Shaders,
            "Warning: found foreign shaders",
            false,
            "launcher",
            "warn",
        ),
        (
            "stderr",
            Kind::Shaders,
            "ERROR shader",
            false,
            "shaders",
            "error",
        ),
        (
            "launcher",
            Kind::Play,
            "Play ended with exit code 1",
            true,
            "launcher",
            "error",
        ),
        ("stdout", Kind::Profile, "done", false, "launcher", "info"),
    ] {
        let line = Line {
            source,
            text: text.into(),
        };
        assert_eq!(
            serde_json::to_value(LogEvent::new(&line, kind, failed)).unwrap(),
            serde_json::json!({ "source": source, "text": text, "level": level, "category": category })
        );
    }
}

#[test]
fn safe_issue_form_is_allowlisted_and_contains_no_report_data() {
    assert!(crate::COMMUNITY_LINKS.contains(&("report-issue", ISSUE_URL)));
    let url = reqwest::Url::parse(ISSUE_URL).unwrap();
    assert_eq!(url.scheme(), "https");
    assert_eq!(url.host_str(), Some("github.com"));
    assert_eq!(url.path(), "/skuza-oss/vodka/issues/new");
    let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields.len(), 4);
    assert_eq!(fields["template"], "bug_report.yml");
    assert!(!fields["title"].is_empty());
    assert!(fields["what"].contains("diagnostics"));
    assert!(fields["logs"].contains("paste"));
    assert!(ISSUE_URL.len() < 400);
}

#[test]
fn report_uses_validated_settings_and_verified_release_stamp_without_running_it() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path();
    let mut config = Config::default();
    let paths = &mut config.paths;
    paths.data_dir = base.join("data");
    paths.cache_dir = base.join("cache");
    paths.game_dir = base.join("game");
    paths.larp_exe = base.join("vodka.exe");
    config.launch.mfg_unlocker = base.join("private-dll-name.dll");
    let settings = settings::path(&paths.data_dir);
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    fs::write(
        &settings,
        "upscaler_mode = native\nnickname = private-data\n",
    )
    .unwrap();
    let exe = b"MZ...VODKA-BUILD-ID:123456789abc-20261212000000;";
    fs::write(&paths.larp_exe, exe).unwrap();
    let mut history = History::default();
    for (source, kind, path) in [
        ("launcher", Kind::Play, &paths.game_dir),
        ("stderr", Kind::Play, &paths.data_dir),
        ("stdout", Kind::Shaders, &paths.cache_dir),
    ] {
        let line = Line {
            source,
            text: format!("dir={}", path.display()),
        };
        history.record(&[LogEvent::new(&line, kind, false)], None);
    }
    let text = report(&config, base, &history, 1, &hardware_fixture());
    for required in [
        "Launcher ",
        "Runtime ",
        "123456789abc-20261212000000",
        "Test OS",
        "Test GPU",
        "UMD 32.0.15.7216",
        "8192",
        "series-s",
        "upscaler_mode",
        "native",
        "missing",
        "<GAME>",
        "<DATA>",
        "<CACHE>",
    ] {
        assert!(text.contains(required), "missing {required} in {text}");
    }
    assert!(!text.contains("private"));
    assert!(!text.contains(&base.file_name().unwrap().to_string_lossy().to_string()));
    assert_eq!(fs::read(&config.paths.larp_exe).unwrap(), exe);
    assert!(!config.paths.cache_dir.exists());
    assert!(!config.paths.game_dir.exists());
    assert_eq!(runtime_version(Some("id"), "id", "1.2.3"), "1.2.3");
    assert_eq!(runtime_version(Some("id"), "other", "1.2.3"), UNKNOWN);
    assert_eq!(runtime_version(Some("dev"), "dev", "1.2.3"), UNKNOWN);
}

#[test]
fn malformed_or_missing_inputs_produce_no_raw_errors_or_untrusted_settings() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = Config::default();
    config.launch.resolution = "secret".to_owned();
    config.paths.larp_exe = temp.path().join("secret.exe");
    for bytes in [&b"malformed"[..], b"MZ...VODKA-BUILD-ID:123456789abc-20261212000000;VODKA-BUILD-ID:123456789abc-20261212000001;"] {
        fs::write(&config.paths.larp_exe, bytes).unwrap();
        assert_eq!(updater::installed_build_id(&config.paths.larp_exe), None);
    }
    config.paths.larp_exe = temp.path().join("secret-missing.exe");
    let text = report(
        &config,
        temp.path(),
        &History::default(),
        100,
        &hardware_fixture(),
    );
    assert!(text.contains("Runtime unknown (build unknown)"));
    assert!(text.contains("Runtime verification:\nunavailable"));
    assert!(text.contains("Current launch settings: unavailable"));
    assert!(!text.contains("secret"));
}

#[test]
fn source_tails_are_bounded_independent_and_chronological() {
    let temp = tempfile::tempdir().unwrap();
    let mut history = History::default();
    for (source, kind) in [
        ("launcher", Kind::Play),
        ("stdout", Kind::Play),
        ("stderr", Kind::Shaders),
    ] {
        for i in 0..=MAX_LINES {
            let line = Line {
                source,
                text: format!("line-{i} {}", "🦀".repeat(900)),
            };
            history.record(&[LogEvent::new(&line, kind, false)], None);
        }
    }
    assert!(history.lines.iter().all(|q| q.len() == MAX_LINES));
    let build = |n| {
        report(
            &Config::default(),
            temp.path(),
            &history,
            n,
            &hardware_fixture(),
        )
    };
    let report = build(2);
    assert_eq!(report.matches("line-100 ").count(), 3);
    assert_eq!(report.matches("line-99 ").count(), 3);
    assert!(!report.contains("line-98 "));
    assert!(report.find("line-99 ") < report.find("line-100 "));
    assert!(!build(0).contains("line-"));
    let full = build(usize::MAX);
    assert!(full.len() <= REPORT_BYTES);
    assert_eq!(full.matches("line-100 ").count(), 3);
    let huge = Line {
        source: "stdout",
        text: "private".repeat(MAX_LINE_BYTES),
    };
    history.record(&[LogEvent::new(&huge, Kind::Play, false)], None);
    assert!(
        history.lines[Category::Game as usize]
            .back()
            .unwrap()
            .contains("omitted")
    );
}
