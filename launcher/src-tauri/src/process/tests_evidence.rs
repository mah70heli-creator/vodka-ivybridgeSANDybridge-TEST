use super::*;

const HOST: &str = "2026-12-12T10:41:33.655710Z ERROR larp_gpu::host: host device: no D3D12 device; command lists will not run error=Fehler (0x887E0003)";
const SDK: &str = "Error: The D3D12 SDK version configuration of the host exe is invalid.";
const INIT: &str = "Error: VODKA could not initialize Direct3D 12 (0x80004005).";
const BARRIERS: &str = "Error: VODKA requires Direct3D 12 enhanced barriers (0x887A0004).";
const PIECES: &str = "Error: no table of the pieces' functions for this build (pieces): streamed buffers cannot be bound";
const THROW: &str =
    "larp: unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc56ca (C++ .J = 0x887e0003 thrown)";
const XDXR: &str = "  title said: D3D12 XDXR Error:";
const CPP: i32 = 0xE06D_7363_u32 as i32;

fn diagnostics_for(kind: Kind, stderr: &[&str]) -> Diagnostics {
    let mut diagnostics = Diagnostics::default();
    let (send, receive) = mpsc::sync_channel(1024);
    read_lines(stderr.join("\r\n").as_bytes(), "stderr", send);
    for line in receive {
        diagnostics.observe(kind, &line, &line.text.to_ascii_lowercase());
    }
    diagnostics
}

fn diagnostics(stderr: &[&str]) -> Diagnostics {
    diagnostics_for(Kind::Play, stderr)
}

fn recovery(kind: Kind, code: i32, stderr: &[&str]) -> Option<StartupError> {
    let d = diagnostics_for(kind, stderr);
    d.startup_error(kind, Some(code), &d.fault.join("\n"))
}

const PACKS_FAILURE: &str = "2026-12-12T12:06:13.169408Z  WARN larp_hle::modules::dstorage: dstorage: request failed: zlib (invalid stored block lengths) options=0x1 archive=\"packs.rpf\" offset=4166680592 source_size=426 read=426 destination_size=672 intermediate_size=0 tag=0 name=\"\" hr=0x8007000d";
const RETRY: &str = "WARN larp_hle::modules::dstorage::inflate_cache: dstorage: retried archive read with zlib-rs archive=\"packs.rpf\" offset=4166680592 requested=426 read=426 trailer_read=0 digest=abcd changed=false written=672 recovered=true";
const BREAK: &str =
    "larp: unhandled exception 0x80000003 at larp-image-b99f876b74d4a77f.dll+0x4da6315";
const BREAK_EXIT: Option<i32> = Some(0x8000_0003_u32 as i32);

#[test]
fn repeated_zero_reads_require_matching_terminal_archive_failures() {
    let zero = PACKS_FAILURE
        .replace(
            "invalid stored block lengths",
            "archive record was all zeros on both reads",
        )
        .replace("packs.rpf", "levels.rpf")
        .replace("4166680592", "36605364336")
        .replace("426", "31");
    let second = zero
        .replace("36605364336", "36605362192")
        .replace("=31 ", "=2136 ");
    let hint = |lines: &[&str]| diagnostics(lines).archive_hint(Kind::Play, BREAK_EXIT);
    let expected = "The game read only zeros from a compressed archive entry twice. Verify your game files and check the storage drive.";
    assert_eq!(hint(&[&zero, &second, BREAK]), Some(expected));
    let terrain = second.replace("levels.rpf", "ttdb_terrain_image_based_0_1.ttpf");
    assert_eq!(hint(&[&terrain, &terrain, BREAK]), Some(expected));
    assert_eq!(hint(&[&zero, BREAK]), None);
    let same_offset = RETRY.replace("4166680592", "36605364336");
    let same_file = RETRY.replace("packs.rpf", "levels.rpf");
    let recovered = same_offset.replace("packs.rpf", "levels.rpf");
    assert_eq!(hint(&[&zero, &second, &recovered, BREAK]), None);
    for other in [RETRY, &same_offset, &same_file] {
        assert_eq!(hint(&[&zero, &second, other, BREAK]), Some(expected));
    }
    let mixed = zero.replace("levels.rpf", "packs.rpf");
    let unrelated = RETRY.replace("4166680592", "4166668784");
    assert_eq!(
        hint(&[&mixed, PACKS_FAILURE, &unrelated, BREAK]),
        hint(&[PACKS_FAILURE, PACKS_FAILURE, BREAK])
    );
    assert_eq!(
        hint(&[&zero, &second, BREAK, "title said: os error 1455"]),
        None
    );
    assert_eq!(hint(&[&zero, PACKS_FAILURE, BREAK]), None);
    for invalid in [
        zero.replace("read=31 ", "read=30 "),
        zero.replace(
            "archive record was all zeros on both reads",
            "unknown compression method",
        ),
        zero.replace("options=0x1", "options=0x400001"),
        zero.replace("levels.rpf", "other.bin"),
        zero.replace("0x8007000d", "0x80070057"),
        format!("INFO title: {zero}"),
    ] {
        assert_eq!(hint(&[&zero, &invalid, BREAK]), None, "{invalid}");
    }
    let d = diagnostics(&[&zero, &second, BREAK]);
    assert_eq!(d.archive_hint(Kind::Shaders, BREAK_EXIT), None);
    assert_eq!(d.archive_hint(Kind::Play, Some(1)), None);
}

#[test]
fn packs_hint_requires_terminal_file_failures_before_the_game_breakpoint() {
    let other = PACKS_FAILURE.replace("4166680592", "4166681024");
    let first = BREAK.replace("unhandled", "first-chance");
    let retry = RETRY.replace(
        "written=672 recovered=true",
        "recovered=false reason=\"invalid stored block lengths\"",
    );
    // Ten failures in #927, each with its own retry on development builds.
    let mut lines = [&retry[..], PACKS_FAILURE, &retry, &other].repeat(5);
    lines.push(&first);
    lines.extend(["  #0  larp-image-b99f876b74d4a77f.dll+0x4da6315"; 40]);
    lines.extend([BREAK, "INFO title: BacktraceBreakpad"]);
    let d = diagnostics(&lines);
    assert_eq!(
        d.archive_hint(Kind::Play, BREAK_EXIT),
        Some("The game could not read packs.rpf. Verify your game files and try again.")
    );
    assert_eq!(d.archive_hint(Kind::Shaders, BREAK_EXIT), None);
    assert_eq!(d.archive_hint(Kind::Profile, BREAK_EXIT), None);
    assert_eq!(
        d.archive_hint(Kind::Play, Some(0xc0000005_u32 as i32)),
        None
    );
    assert_eq!(d.archive_hint(Kind::Play, None), None);
    assert_eq!(d.fault, [BREAK.trim_start_matches("larp: ")]);

    let hint = |lines: &[&str]| diagnostics(lines).archive_hint(Kind::Play, BREAK_EXIT);
    let other_record = RETRY.replace("4166680592", "4166668784");
    assert!(hint(&[PACKS_FAILURE, &other, &other_record, BREAK]).is_some());
    let unrelated = BREAK.replace("4da6315", "4da63150");
    for lines in [
        vec![BREAK],
        vec![PACKS_FAILURE, BREAK],
        vec![&retry, &retry, BREAK],
        vec![RETRY, RETRY, BREAK],
        vec![PACKS_FAILURE, &other, RETRY, BREAK],
        vec![PACKS_FAILURE, &other, &first],
        vec![BREAK, PACKS_FAILURE, &other],
        vec![PACKS_FAILURE, &other, &unrelated, BREAK],
        vec![PACKS_FAILURE, &other, BREAK, &unrelated],
        vec![PACKS_FAILURE, &other, BREAK, "title said: os error 1455"],
    ] {
        assert_eq!(hint(&lines), None, "{lines:?}");
    }
    for failure in [
        PACKS_FAILURE.replace("archive=\"packs.rpf\" ", ""),
        PACKS_FAILURE
            .replace("packs.rpf", "other.rpf")
            .replace("name=\"\"", "name=\"packs.rpf\""),
        PACKS_FAILURE.replace("options=0x1", "options=0x400001"),
        PACKS_FAILURE.replace("0x8007000d", "0x80070057"),
        PACKS_FAILURE.replace("zlib (invalid stored block lengths)", "zlib before BCPack"),
        format!("INFO title: {PACKS_FAILURE}"),
    ] {
        assert_eq!(hint(&[PACKS_FAILURE, &failure, BREAK]), None, "{failure}");
    }
    for fault in [
        unrelated,
        BREAK.replace("larp-image-", "other-"),
        BREAK.replace("0x80000003", "0xc0000005"),
    ] {
        assert_eq!(hint(&[PACKS_FAILURE, &other, &fault]), None, "{fault}");
    }
}

#[test]
fn packs_evidence_is_recent_and_scoped_to_one_childs_stderr() {
    let observe = |d: &mut Diagnostics, source, text: &str| {
        d.observe(
            Kind::Play,
            &Line {
                source,
                text: text.into(),
            },
            &text.to_ascii_lowercase(),
        );
    };
    for stdout in 0..3 {
        let mut d = Diagnostics::default();
        for (i, text) in [PACKS_FAILURE, PACKS_FAILURE, BREAK]
            .into_iter()
            .enumerate()
        {
            observe(&mut d, if i == stdout { "stdout" } else { "stderr" }, text);
        }
        assert_eq!(d.archive_hint(Kind::Play, BREAK_EXIT), None);
    }
    let mut stale = diagnostics(&[PACKS_FAILURE, PACKS_FAILURE]);
    stale.archive_failures[0].as_mut().unwrap().at -= Duration::from_secs(3);
    observe(&mut stale, "stderr", BREAK);
    assert_eq!(stale.archive_hint(Kind::Play, BREAK_EXIT), None);
    let mut busy = diagnostics(&[PACKS_FAILURE, PACKS_FAILURE]);
    for _ in 0..64 {
        observe(&mut busy, "stderr", "INFO title: running");
    }
    observe(&mut busy, "stderr", BREAK);
    assert_eq!(busy.archive_hint(Kind::Play, BREAK_EXIT), None);
    let mut late = diagnostics(&[PACKS_FAILURE, PACKS_FAILURE, BREAK]);
    late.archive_fault.as_mut().unwrap().0 -= Duration::from_secs(16);
    assert_eq!(late.archive_hint(Kind::Play, BREAK_EXIT), None);
}

#[test]
fn startup_recovery_is_separate_from_the_original_process_message() {
    for (error, key) in [
        (Some(StartupError::Agility), serde_json::json!("agility")),
        (
            Some(StartupError::D3d12(0x8000_4005)),
            serde_json::json!({ "d3d12": 0x8000_4005_u32 }),
        ),
        (
            Some(StartupError::EnhancedBarriers),
            serde_json::json!("enhancedBarriers"),
        ),
        (
            Some(StartupError::GameBuild),
            serde_json::json!("gameBuild"),
        ),
        (None, serde_json::Value::Null),
    ] {
        let status = serde_json::to_value(Status {
            kind: Kind::Play,
            active: false,
            failed: true,
            cancelled: false,
            message: THROW.into(),
            done: None,
            total: None,
            startup_error: error,
            crash: None,
        })
        .unwrap();
        assert_eq!(status["message"], THROW);
        assert_eq!(status["startupError"], key);
    }
}

#[test]
fn startup_recovery_requires_the_terminal_stderr_of_the_right_command() {
    for line in [HOST, SDK, &format!("{SDK} (0x887E0003)")] {
        for kind in [Kind::Play, Kind::Shaders] {
            assert_eq!(recovery(kind, 1, &[line]), Some(StartupError::Agility));
        }
    }
    assert_eq!(
        recovery(Kind::Play, 1, &[PIECES]),
        Some(StartupError::GameBuild)
    );
    assert_eq!(recovery(Kind::Shaders, 1, &[PIECES]), None);
    for text in [HOST, SDK, PIECES, INIT, BARRIERS] {
        assert_eq!(recovery(Kind::Profile, 1, &[text]), None);
        assert_eq!(
            recovery(Kind::Play, 1, &[text, "Error: missing file"]),
            None
        );
        assert_eq!(
            recovery(Kind::Play, 1, &["panicked at main.rs:1", text]),
            None
        );
        assert_eq!(recovery(Kind::Play, 1, &[THROW, text]), None);
        for code in [0, 78, 101, 0xC000_0005_u32 as i32, CPP] {
            assert_eq!(recovery(Kind::Play, code, &[text]), None);
        }
        let mut d = Diagnostics::default();
        d.observe(
            Kind::Play,
            &Line {
                source: "stdout",
                text: text.into(),
            },
            &text.to_ascii_lowercase(),
        );
        assert_eq!(d.startup_error(Kind::Play, Some(1), ""), None);
    }
    for text in [
        "build          unknown (abc)",
        "Error: unrelated (0x887E0003)",
        &HOST.replace("887E0003", "887A0005"),
        &format!("INFO title: {HOST}"),
        &format!("title said: {PIECES}"),
        &format!("{PIECES} (ignored)"),
    ] {
        assert_eq!(recovery(Kind::Play, 1, &[text]), None, "{text}");
    }
}

#[test]
fn startup_recovery_matches_explicit_d3d12_play_and_preparation_failures() {
    assert_eq!(
        recovery(Kind::Play, 1, &[HOST, INIT]),
        Some(StartupError::D3d12(0x8000_4005))
    );
    assert_eq!(
        recovery(Kind::Play, 1, &[INIT, BARRIERS]),
        Some(StartupError::EnhancedBarriers)
    );
    let generic = INIT.replace("80004005", "887A0004");
    assert_eq!(
        recovery(Kind::Play, 1, &[&generic]),
        Some(StartupError::D3d12(0x887A_0004))
    );
    for (text, expected) in [
        (INIT, StartupError::D3d12(0x8000_4005)),
        (BARRIERS, StartupError::EnhancedBarriers),
    ] {
        assert_eq!(recovery(Kind::Shaders, 1, &[text]), Some(expected));
        assert_eq!(recovery(Kind::Shaders, 1, &[HOST, text]), Some(expected));
        assert_eq!(recovery(Kind::Shaders, 0, &[text]), None);
        assert_eq!(
            recovery(Kind::Shaders, 1, &[text, "Error: missing file"]),
            None
        );
        for quoted in [
            format!("title said: {text}"),
            format!("INFO title: {text}"),
            format!("  {text}"),
            format!("{text} (ignored)"),
        ] {
            assert_eq!(recovery(Kind::Play, 1, &[&quoted]), None, "{quoted}");
            assert_eq!(recovery(Kind::Shaders, 1, &[&quoted]), None, "{quoted}");
        }
        let d = diagnostics(&[text]);
        assert_eq!(d.startup_error(Kind::Play, Some(1), THROW), None);
    }
    for invalid in [
        INIT.replace("80004005", "8004005"),
        INIT.replace("80004005", "800004005"),
        INIT.replace("80004005", "+0004005"),
        INIT.replace("80004005", "8000400G"),
        BARRIERS.replace("887A0004", "80004005"),
    ] {
        assert_eq!(recovery(Kind::Play, 1, &[&invalid]), None, "{invalid}");
    }
}

#[test]
fn startup_recovery_follows_the_terminal_error_through_an_anyhow_backtrace() {
    let frames = [
        INIT,
        "",
        "Stack backtrace:",
        "   0: anyhow::error",
        "             at src/main.rs:42:9",
        "   1: vodka::main",
    ];
    for kind in [Kind::Shaders, Kind::Play] {
        assert_eq!(
            recovery(kind, 1, &frames),
            Some(StartupError::D3d12(0x8000_4005))
        );
        for other in ["Error: missing file", "   unrelated warning", THROW] {
            let mut lines = frames.to_vec();
            lines.push(other);
            assert_eq!(recovery(kind, 1, &lines), None);
        }
        assert_eq!(recovery(kind, 1, &[INIT, frames[3]]), None);
        assert_eq!(recovery(kind, 1, &[HOST, frames[2], frames[3]]), None);
        assert_eq!(recovery(kind, 0, &frames), None);
    }
}

#[test]
fn offline_adapter_error_keeps_only_the_matching_host_recovery() {
    const ADAPTER: &str = "Error: no compatible D3D12 hardware adapter";
    assert_eq!(
        recovery(Kind::Shaders, 1, &[HOST, ADAPTER]),
        Some(StartupError::Agility)
    );
    assert_eq!(recovery(Kind::Play, 1, &[HOST, ADAPTER]), None);
    assert_eq!(recovery(Kind::Shaders, 0, &[HOST, ADAPTER]), None);
    assert_eq!(recovery(Kind::Shaders, CPP, &[HOST, ADAPTER]), None);
    let other = HOST.replace("887E0003", "887A0005");
    for lines in [
        vec![ADAPTER],
        vec![&other, ADAPTER],
        vec![
            HOST,
            "INFO larp_gpu::host: host device: D3D12 device made",
            ADAPTER,
        ],
        vec![HOST, "Error: missing file", ADAPTER],
        vec![HOST, ADAPTER, "Error: missing file"],
        vec![HOST, THROW, ADAPTER],
    ] {
        assert_eq!(recovery(Kind::Shaders, 1, &lines), None, "{lines:?}");
    }
}

#[test]
fn sdk_recovery_correlates_the_current_host_failure_with_the_final_xdxr_throw() {
    let lines = [
        HOST,
        "INFO title: D3D12 XDXR Error:",
        THROW,
        "  #0 KERNELBASE.dll+0xc56ca",
        XDXR,
        "  title said: Unexpected internal Failure: D3D12SerializeVersionedRootSignature()",
    ];
    assert_eq!(
        recovery(Kind::Play, CPP, &lines),
        Some(StartupError::Agility)
    );
    assert_eq!(
        recovery(Kind::Play, CPP, &[HOST, THROW, XDXR, XDXR]),
        Some(StartupError::Agility)
    );
    assert_eq!(recovery(Kind::Shaders, CPP, &lines), None);
    for index in 0..3 {
        let mut d = Diagnostics::default();
        for (i, text) in [HOST, THROW, XDXR].into_iter().enumerate() {
            let source = if i == index { "stdout" } else { "stderr" };
            d.observe(
                Kind::Play,
                &Line {
                    source,
                    text: text.into(),
                },
                &text.to_ascii_lowercase(),
            );
        }
        assert_eq!(
            d.startup_error(Kind::Play, Some(CPP), &d.fault.join("\n")),
            None
        );
    }
    let tail = diagnostics(&lines).fault.join("\n");
    let message = diagnose_run(Kind::Play, Some(CPP), None, &tail);
    assert!(message.contains("0xE06D7363") && message.contains("D3D12 XDXR Error:"));
    for lines in [
        vec![THROW, XDXR],
        vec![HOST, THROW],
        vec![HOST, XDXR, THROW],
        vec![
            HOST,
            "INFO larp_gpu::host: host device: D3D12 device made",
            THROW,
            XDXR,
        ],
        vec![HOST, "panicked at shader.rs:1", THROW, XDXR],
        vec![HOST, THROW, XDXR, "larp: host GPU failure: device removed"],
        vec![HOST, THROW, XDXR, "title said: os error 1455"],
        vec![HOST, THROW, XDXR, "title said: bad_alloc"],
        vec![HOST, THROW, XDXR, "title said: 0x887a0005"],
        vec![HOST, THROW, XDXR, THROW, XDXR],
        vec![
            HOST,
            THROW,
            XDXR,
            "larp: unhandled exception 0xe06d7363 at other.dll+0x1",
            XDXR,
        ],
    ] {
        assert_eq!(recovery(Kind::Play, CPP, &lines), None, "{lines:?}");
    }
    let other = THROW.replace("887e0003", "8007000e");
    assert_eq!(recovery(Kind::Play, CPP, &[HOST, &other, XDXR]), None);
    let message = diagnose_run(Kind::Play, Some(CPP), None, &format!("{other}\n{XDXR}"));
    assert!(message.contains("out of memory") && !message.contains("Agility"));
    let unrelated =
        "unhandled exception 0xe06d7363 at other.dll+0x1\ntitle said: D3D12 XDXR Error: 0x887E0003";
    assert!(!diagnose_run(Kind::Play, Some(CPP), None, unrelated).contains("Agility"));
}

#[test]
fn matching_crash_file_suppresses_plain_startup_recovery() {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("7952987A");
    fs::create_dir(&data).unwrap();
    let report = RunReport {
        #[cfg(unix)]
        exit: ExitStatus::from_raw(1 << 8),
        #[cfg(windows)]
        exit: ExitStatus::from_raw(1),
        pid: 42,
        started: 17,
        unknown_prepare: false,
        compatibility_mode: false,
        diagnostics: diagnostics(&[PIECES]),
    };
    let diagnose = || diagnose_exit(Kind::Play, &report, temp.path(), Path::new(""), None);
    let log = data.join("crashes.log");
    fs::write(
        &log,
        "unix time 16, process 42\nwindows commit limit reached",
    )
    .unwrap();
    assert_eq!(diagnose().1, Some(StartupError::GameBuild));
    fs::write(
        &log,
        "unix time 17, process 42\nwindows commit limit reached",
    )
    .unwrap();
    let (message, hint, crash) = diagnose();
    assert_eq!(crash.unwrap().id, "commit-limit");
    assert!(message.contains("os error 1455"));
    assert_eq!(hint, None);
}

#[test]
fn breakpoint_hints_require_the_actual_game_fault_site() {
    let diagnose = |tail: &str| diagnose_run(Kind::Play, Some(0x8000_0003_u32 as i32), None, tail);
    let direct = "unhandled exception 0x80000003 at larp-image-test.dll+0x2219650";
    // #485: +0x2219650 was frame 1. The breakpoint was at +0x22106e0.
    let frame = "larp: unhandled exception 0x80000003 at larp-image-test.dll+0x22106e0\n\
                 #1  larp-image-test.dll+0x2219650\n#2  larp-image-test.dll+0x2237178";
    for tail in [
        frame.to_owned(),
        format!("{direct}\n{frame}"),
        format!("{direct}0"),
        direct.replace("larp-image-test", "other"),
        direct.replace("0x80000003", "0xc0000005"),
        direct.replace("unhandled exception", "first-chance exception"),
    ] {
        let message = diagnose(&tail);
        assert!(
            !message.contains("DLAA") && !message.contains("appdata0"),
            "{message}"
        );
    }
    for header in [direct.to_owned(), format!("larp: {direct}")] {
        assert!(diagnose(&header).contains("If you use Native/DLAA"));
    }
}

#[test]
fn crash_record_is_scoped_to_this_process_and_launch() {
    let log = format!(
        "unix time 17, process 42\nlarp: panic on thread \"worker\": os error 1455\n\
         unix time 19, process 42\nlarp: unhandled exception 0xc000001d at vodka.exe+0x28589f\n{}\
         unix time 20, process 142\nlarp: host GPU failure: device removed\n",
        "  #1  other.dll+0x1\n".repeat(40)
    );
    let record = latest_crash_record(&log, 42, 18).unwrap();
    assert!(record.starts_with("larp: unhandled exception"));
    assert!(!record.contains("1455") && !record.contains("device removed"));
    assert_eq!(latest_crash_record(&log, 42, 20), None);
    assert_eq!(latest_crash_record(&log, 2, 18), None);
}

#[test]
fn illegal_instruction_only_reports_a_matching_site() {
    let code = Some(0xC000_001D_u32 as i32);
    let tail = "larp: unhandled exception 0xc000001d at vodka.exe+0x28589f (code 07 85 e9)";
    let message = diagnose_run(Kind::Play, code, None, tail);
    assert!(message.contains("illegal instruction (0xC000001D) at vodka.exe+0x28589f"));
    assert!(!message.contains("07 85"));
    for invalid in [
        String::new(),
        tail.replace("28589f", "xyz"),
        format!("{tail}\nlarp: unhandled exception 0xc0000005 at other.dll+0x1"),
    ] {
        let text = diagnose_run(Kind::Shaders, code, None, &invalid);
        assert!(
            text.starts_with("Prepare Shaders stopped on an illegal instruction (0xC000001D).")
        );
    }
}

const GPU_HUNG: &str = "larp: host GPU failure: host GPU device removed after a submission of 2 lists; \
    no GPU diagnostics requested. Enable GPU crash details in Settings > Advanced to collect DRED data.; \
    device removed: Fehler (0x887A0006); no debug layer messages (LARP_D3D12_DEBUG=1, \
    where the D3D12 has the layer; vkd3d-proton has none, and reports a fault in its own log \
    with VKD3D_CONFIG=fault and VKD3D_DEBUG=err)";
const HUNG_NOTICE: &str = "GPU failure (0x887A0005). DXGI_ERROR_DEVICE_HUNG (0x887A0006).";
const RESET_NOTICE: &str = "GPU failure (0x887A0005). DXGI_ERROR_DEVICE_RESET (0x887A0007).";

#[test]
fn play_removal_preserves_only_the_terminal_device_reason() {
    let code = Some(0x887A_0005_u32 as i32);
    let diagnose = |d: Diagnostics| diagnose_run(Kind::Play, code, None, &d.fault.join("\n"));
    let removed = |lines: &[&str]| diagnose(diagnostics(lines));
    let reset = GPU_HUNG.replace("887A0006", "887A0007");
    let generic = removed(&[]);
    assert_eq!(removed(&[GPU_HUNG]), HUNG_NOTICE);
    assert_eq!(removed(&[&reset]), RESET_NOTICE);
    let quoted = format!("  title said: {GPU_HUNG}");
    let header = reset.split_once("; no debug layer").unwrap().0;
    let debug = format!("{header}; debug layer: previous error (0x887A0006)");
    assert_eq!(removed(&[GPU_HUNG, &debug, &quoted]), RESET_NOTICE);
    assert_eq!(removed(&[&reset, &quoted]), RESET_NOTICE);
    assert_eq!(removed(&[header]), RESET_NOTICE);
    assert_eq!(removed(&[GPU_HUNG, BREAK, &quoted]), generic);
    for invalid in [
        GPU_HUNG.replace("887A0006", "887A00060"),
        GPU_HUNG.replace("887A0006", "887A0005"),
        GPU_HUNG.replace("; device removed:", "; debug layer: noise; device removed:"),
        GPU_HUNG.replace(
            "; device removed:",
            "; device removed: X (0x887A0007); device removed:",
        ),
        GPU_HUNG.replace("Fehler", "X (0x887A0007)"),
        GPU_HUNG.replace("Fehler", "X 0X887A0007"),
        "larp: host GPU failure: device removed".into(),
    ] {
        assert_eq!(removed(&[GPU_HUNG, &invalid]), generic, "{invalid}");
    }
    let stdout = Line {
        source: "stdout",
        text: reset,
    };
    for (mut d, expected) in [
        (Diagnostics::default(), generic.as_str()),
        (diagnostics(&[GPU_HUNG]), HUNG_NOTICE),
    ] {
        d.observe(Kind::Play, &stdout, &stdout.text.to_ascii_lowercase());
        assert_eq!(diagnose(d), expected);
    }
    for (kind, exit) in [
        (Kind::Play, Some(0x887A_0007_u32 as i32)),
        (Kind::Shaders, code),
        (Kind::Profile, code),
    ] {
        assert_eq!(
            diagnose_run(kind, exit, None, GPU_HUNG),
            diagnose_run(kind, exit, None, "")
        );
    }
}

#[cfg(windows)]
#[test]
fn play_removal_uses_only_a_fresh_matching_crash_record_without_a_stderr_fault() {
    use std::os::windows::process::ExitStatusExt;

    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("7952987A");
    fs::create_dir(&data).unwrap();
    let log = data.join("crashes.log");
    let diagnose = |record: &str, stderr: &[&str]| {
        fs::write(&log, record).unwrap();
        let mut report = RunReport {
            exit: ExitStatus::from_raw(0x887A_0005),
            pid: 42,
            started: 17,
            unknown_prepare: false,
            compatibility_mode: false,
            diagnostics: diagnostics(stderr),
        };
        let stdout = Line {
            source: "stdout",
            text: GPU_HUNG.into(),
        };
        report
            .diagnostics
            .observe(Kind::Play, &stdout, &stdout.text.to_ascii_lowercase());
        let (message, startup, _) =
            diagnose_exit(Kind::Play, &report, Path::new(""), temp.path(), None);
        (message, startup)
    };
    let reset = GPU_HUNG.replace("887A0006", "887A0007");
    let stale =
        format!("unix time 16, process 42\n{GPU_HUNG}\nunix time 18, process 142\n{reset}\n");
    let current = format!("{stale}unix time 19, process 42\n{reset}\n  title said: {GPU_HUNG}\n");
    let generic = diagnose("", &[]);
    assert_eq!(diagnose(&stale, &[]), generic);
    assert_eq!(diagnose(&current, &[]), (RESET_NOTICE.into(), None));
    assert_eq!(diagnose(&current, &[GPU_HUNG]), (HUNG_NOTICE.into(), None));
    assert_eq!(diagnose(&current, &[GPU_HUNG, BREAK]), generic);
    assert_eq!(
        diagnose(&current, &["larp: host GPU failure: unknown"]),
        generic
    );
    for later in [
        format!("{current}{BREAK}\n"),
        format!("{current}unix time 20, process 42\n{BREAK}\n  title said: {reset}\n"),
        format!("{current}unix time 20, process 42\nlarp: panic on thread x\n{GPU_HUNG}\n"),
    ] {
        assert_eq!(diagnose(&later, &[]), generic);
    }
}

#[test]
fn gpu_exits_keep_their_code_even_after_a_caught_panic() {
    for code in [0x887A_0005_u32, 0x887A_0006, 0x887A_0007] {
        for kind in [Kind::Play, Kind::Shaders] {
            let text = diagnose_run(kind, Some(code as i32), Some("panicked at mips.rs:42"), "");
            assert!(
                text.starts_with(&format!("GPU failure (0x{code:08X})")),
                "{text}"
            );
        }
    }
}

#[test]
fn fast_fail_needs_evidence_before_identifying_a_cause() {
    let panic = Some("panicked at mips.rs:42");
    let code = Some(0xC000_0409_u32 as i32);
    for exit in [code, Some(101)] {
        let text = diagnose_run(Kind::Play, exit, panic, "");
        assert!(text.contains("internal VODKA error") && text.contains("mips.rs:42"));
        let pagefile = diagnose_run(
            Kind::Play,
            exit,
            panic,
            "The paging file is too small (os error 1455)",
        );
        assert!(pagefile.contains("os error 1455"));
        let memory = diagnose_run(Kind::Play, exit, panic, "LLVM ERROR: out of memory");
        assert!(memory.contains("LLVM") && !memory.contains("1455"));
        let gpu = diagnose_run(
            Kind::Play,
            exit,
            panic,
            "larp: host GPU failure: device removed",
        );
        assert!(gpu.contains("GPU failure") && !gpu.contains("internal VODKA error"));
    }
    let fault = "unhandled exception 0xc0000409 at other.dll+0x1234";
    for text in [
        diagnose_run(Kind::Play, code, None, ""),
        diagnose_run(Kind::Play, code, panic, fault),
        diagnose_run(Kind::Play, Some(0xC000_0005_u32 as i32), panic, ""),
    ] {
        assert!(
            !text.contains("internal VODKA error") && !text.contains("VRAM"),
            "{text}"
        );
    }
}

const IMPORT_TRAP: &str = "larp: unimplemented import libHttpClient.GDK.dll!HCInitialize called";
const FAST_FAIL: Option<i32> = Some(0xC000_0409_u32 as i32);

#[test]
fn import_trap_requires_play_fast_fail_and_the_latest_fault() {
    let d = diagnostics(&[
        "panicked at mips.rs:42",
        IMPORT_TRAP,
        "  title said: loading",
    ]);
    let tail = d.fault.join("\n");
    let message = diagnose_run(Kind::Play, FAST_FAIL, d.panic.as_deref(), &tail);
    assert!(message.contains("libHttpClient.GDK.dll!HCInitialize (0xC0000409)"));
    assert!(!diagnose_run(Kind::Play, Some(101), None, &tail).contains("HCInitialize"));
    for kind in [Kind::Shaders, Kind::Profile] {
        assert!(diagnostics_for(kind, &[IMPORT_TRAP]).fault.is_empty());
        assert!(!diagnose_run(kind, FAST_FAIL, None, &tail).contains("HCInitialize"));
    }
    let later = "larp: unhandled exception 0xc0000409 at other.dll+0x1234";
    let d = diagnostics(&[IMPORT_TRAP, later]);
    let message = diagnose_run(Kind::Play, FAST_FAIL, None, &d.fault.join("\n"));
    assert!(message.contains("This code alone"));
    let mixed = format!("{IMPORT_TRAP}\n{later}");
    assert!(diagnose_run(Kind::Play, FAST_FAIL, None, &mixed).contains("This code alone"));
}

#[test]
fn import_trap_ignores_stdout_warnings_and_quoted_or_malformed_lines() {
    let mut d = Diagnostics::default();
    let line = Line {
        source: "stdout",
        text: IMPORT_TRAP.into(),
    };
    d.observe(Kind::Play, &line, &line.text.to_ascii_lowercase());
    assert!(d.fault.is_empty());
    for text in [
        "WARN larp_loader::thunks: unimplemented import: called, returning 0 dll=x.dll symbol=f",
        "title said: larp: unimplemented import x.dll!f called",
        "unimplemented import x.dll!f called",
        "larp: unimplemented import x.dll! called",
        "larp: unimplemented import !f called",
        "larp: unimplemented import x.dll!f!g called",
        "larp: unimplemented import x.dll!f extra called",
    ] {
        assert!(diagnostics(&[text]).fault.is_empty(), "{text}");
        assert!(diagnose_run(Kind::Play, FAST_FAIL, None, text).contains("This code alone"));
    }
}

#[test]
fn import_trap_distinguishes_multiline_title_output_on_stderr_and_in_crash_log() {
    let title = concat!(
        "  title said: loading\n",
        "  title said: unix time 19, process 42\n",
        "  title said: larp: unimplemented import quoted.dll!f called\n",
        "  title said: \n",
        "  title said: next\n",
    );
    for (header, trapped) in [
        (
            "larp: unhandled exception 0xc0000409 at other.dll+0x1234",
            false,
        ),
        (IMPORT_TRAP, true),
    ] {
        let report = format!("{header}\n{title}");
        let stderr = diagnostics(&[&report]).fault.join("\n");
        let log = format!("unix time 18, process 42\n{report}\n");
        let record = latest_crash_record(&log, 42, 17).unwrap();
        assert_eq!(record, report.trim_end());
        for tail in [stderr.as_str(), record] {
            let message = diagnose_run(Kind::Play, FAST_FAIL, None, tail);
            assert_eq!(
                message.contains("libHttpClient.GDK.dll!HCInitialize"),
                trapped
            );
            assert!(!message.contains("quoted.dll"), "{message}");
        }
    }
}

#[test]
fn import_trap_requires_the_current_childs_crash_header() {
    let diagnose = |log: &str| {
        let tail = latest_crash_record(log, 42, 17).unwrap_or_default();
        diagnose_run(Kind::Play, FAST_FAIL, None, tail)
    };
    let stale = format!(
        "unix time 16, process 42\n{IMPORT_TRAP}\nunix time 18, process 142\n{IMPORT_TRAP}\n"
    );
    assert!(diagnose(&stale).contains("This code alone"));
    let current =
        format!("{stale}unix time 19, process 42\n{IMPORT_TRAP}\n  title said: loading\n");
    assert!(diagnose(&current).contains("libHttpClient.GDK.dll!HCInitialize"));
    let later =
        format!("{current}unix time 20, process 42\nlarp: panic on thread x\n{IMPORT_TRAP}\n");
    assert!(diagnose(&later).contains("This code alone"));
}

#[test]
fn cpp_exceptions_show_what_was_thrown() {
    let tail = "unhandled exception 0xe06d7363 at KERNELBASE.dll+0xc569a (C++ .J = 0x887e0003 thrown)\ntitle said: D3D12 XDXR Error:";
    let message = diagnose_run(Kind::Play, Some(0xE06D_7363_u32 as i32), None, tail);
    assert!(message.contains("0xE06D7363"), "{message}");
    assert!(message.contains("D3D12 XDXR Error:"), "{message}");
    let message = diagnose_run(Kind::Play, Some(0xE06D_7363_u32 as i32), None, "");
    assert!(message.contains("Update your GPU driver"), "{message}");
    assert!(!message.contains("exit code"), "{message}");
}

#[test]
fn shader_prepare_identifies_only_the_faulting_amd_compiler() {
    let code = Some(0xC000_0005_u32 as i32);
    let site = "larp: unhandled exception 0xc0000005 at amdxc64.dll+0xd5aab3 (read 0x0: nothing mapped there)";
    let message = diagnose_run(Kind::Shaders, code, None, site);
    assert!(message.contains("AMD shader compiler"), "{message}");
    assert!(!message.contains("pagefile"));
    for unrelated in [
        "larp: first-chance exception 0xc0000005 at amdxc64.dll+0xd5aab3",
        "larp: unhandled exception 0xc0000005 at other.dll+0x18\n#1 amdxc64.dll+0xd5aab3",
        "larp: unhandled exception 0xc000001d at amdxc64.dll+0xd5aab3",
    ] {
        assert!(!diagnose_run(Kind::Shaders, code, None, unrelated).contains("AMD"));
    }
}

#[test]
fn shader_prepare_crashes_get_their_own_advice() {
    let message = diagnose_run(Kind::Shaders, Some(0xC000_0005_u32 as i32), None, "");
    assert!(message.contains("Prepare Shaders again"), "{message}");
    assert!(!message.contains("MFG"), "{message}");
}

#[test]
fn panics_are_not_reported_as_vram_problems() {
    let text = diagnose_panic(
        Kind::Shaders,
        Some(101),
        "panicked at crates\\larp-shader\\src\\emit\\bitcode\\opt.rs:4211:27:",
    );
    assert!(text.contains("internal VODKA error (0x00000065)"));
    assert!(text.contains("opt.rs:4211"));
    assert!(!text.contains("VRAM"));
}
