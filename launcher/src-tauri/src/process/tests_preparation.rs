use super::*;

#[test]
fn shader_preparation_uses_legacy_flags_where_supported() {
    assert_eq!(prepare_args("full"), ["--pipelines"]);
    assert!(prepare_args("fast").is_empty());
    assert_eq!(prepare_args("balanced"), ["--prepare-mode", "balanced"]);
    assert!(unsupported_preparation(
        "error: unexpected argument '--prepare-mode' found"
    ));
    assert!(unsupported_preparation(
        "unrecognized subcommand 'prepare-shaders'"
    ));
    assert!(!unsupported_preparation(
        "prepare-shaders failed to open the cache"
    ));
    assert!(!unsupported_preparation("unexpected argument '--workers'"));
}

#[test]
fn preparation_can_process_every_container_without_preparing_any_shader() {
    let empty = |kind, source, text: &str| {
        let mut d = Diagnostics::default();
        d.observe(
            kind,
            &Line {
                source,
                text: text.into(),
            },
            &text.to_ascii_lowercase(),
        );
        d.preparation.no_shaders
    };
    for (total, report) in [
        (0, "prepared     0/0 shaders (no shader containers found)"),
        (
            2,
            "prepared     0/2 shaders (0 cached, 0 newly translated, 0 pipelines, 2 skipped)",
        ),
    ] {
        assert_eq!(empty(Kind::Shaders, "stdout", report), Some(total));
        assert_eq!(empty(Kind::Shaders, "stderr", report), None);
        assert_eq!(empty(Kind::Play, "stdout", report), None);
    }
    for report in [
        "PROGRESS 0/2",
        "PROGRESS 2/2",
        "prepared     1/2 shaders (0 cached, 1 newly translated, 0 pipelines, 1 skipped)",
        "prepared     2/2 shaders (2 cached, 0 newly translated, 2 pipelines, 0 skipped)",
        "prepared     0/unknown shaders",
        "programs     0 translated of 4",
    ] {
        assert_eq!(empty(Kind::Shaders, "stdout", report), None, "{report}");
    }
}

#[test]
fn zero_pipelines_needs_failed_or_unsupported_checks_in_the_same_shader_child() {
    const FAILURE: &str = "Shader preparation: 2 pipeline checks failed. These pipelines may need to compile during play.";
    const UNSUPPORTED: &str =
        "Shader preparation: 1 mesh pipeline checks unsupported on this device.";
    const NONE: &str =
        "prepared     2/2 shaders (2 cached, 0 newly translated, 0 pipelines, 0 skipped)";
    const SKIPPED: &str =
        "prepared     1/2 shaders (0 cached, 1 newly translated, 0 pipelines, 1 skipped)";
    const SOME: &str =
        "prepared     2/2 shaders (2 cached, 0 newly translated, 1 pipelines, 0 skipped)";
    let child = |kind, lines: &[(&'static str, &str)]| {
        let mut diagnostics = Diagnostics::default();
        for &(source, text) in lines {
            diagnostics.observe(
                kind,
                &Line {
                    source,
                    text: text.into(),
                },
                &text.to_ascii_lowercase(),
            );
        }
        diagnostics.preparation
    };
    let shaders = |lines: &[(&'static str, &str)]| child(Kind::Shaders, lines);
    for (report, evidence) in [(NONE, FAILURE), (SKIPPED, UNSUPPORTED), (NONE, UNSUPPORTED)] {
        let lines = [("stdout", report), ("stderr", evidence)];
        let result = shaders(&lines);
        assert!(result.incomplete());
        assert_eq!(result.rejected_pipeline, evidence == FAILURE);
        assert_eq!(result.unsupported_mesh, evidence == UNSUPPORTED);
        assert!(shaders(&[lines[1], lines[0]]).incomplete());
        assert!(!child(Kind::Play, &lines).incomplete());
        assert!(!shaders(&[("stdout", report)]).incomplete());
        assert!(!shaders(&[("stderr", evidence)]).incomplete());
        assert!(!shaders(&[("stderr", report), ("stderr", evidence)]).incomplete());
        assert!(!shaders(&[("stdout", report), ("stdout", evidence)]).incomplete());
        assert!(!shaders(&[("stdout", SOME), ("stderr", evidence)]).incomplete());
    }
    for message in [
        "Shader preparation: 0 mesh pipeline checks unsupported on this device.",
        "Shader preparation: +1 mesh pipeline checks unsupported on this device.",
        "Shader preparation: ? mesh pipeline checks unsupported on this device.",
        "Shader preparation: 1 mesh pipeline checks unsupported on this device. extra",
        "log: Shader preparation: 1 mesh pipeline checks unsupported on this device.",
    ] {
        assert!(!shaders(&[("stdout", NONE), ("stderr", message)]).incomplete());
    }
    for report in [
        "PROGRESS 2/2",
        "prepared ?/2 shaders (0 cached, 1 newly translated, 0 pipelines, 1 skipped)",
        "prepared 1/2 shaders (0 cached, 1 newly translated, 0 pipelines, 0 skipped)",
        "prepared 1/2 shaders (0 cached, 1 newly translated, 0 pipelines, ",
    ] {
        assert!(!shaders(&[("stdout", report), ("stderr", UNSUPPORTED)]).incomplete());
    }
}

#[test]
fn preparation_detects_unsaved_shaders_even_with_successful_pipelines() {
    let mut diagnostics = Diagnostics::default();
    for (kind, source, text, expected) in [
        (
            Kind::Play,
            "stderr",
            "Shader preparation: 2 shader cache errors.",
            false,
        ),
        (
            Kind::Shaders,
            "stdout",
            "Shader preparation: 2 shader cache errors.",
            false,
        ),
        (
            Kind::Shaders,
            "stderr",
            "Shader preparation: 0 shader cache errors.",
            false,
        ),
        (
            Kind::Shaders,
            "stderr",
            "Shader preparation: ? shader cache errors.",
            false,
        ),
        (
            Kind::Shaders,
            "stderr",
            "Shader preparation: 2 shader cache errors.",
            true,
        ),
        (
            Kind::Shaders,
            "stdout",
            "prepared     2/2 shaders (0 cached, 2 newly translated, 2 pipelines, 0 skipped)",
            true,
        ),
    ] {
        diagnostics.observe(
            kind,
            &Line {
                source,
                text: text.into(),
            },
            &text.to_lowercase(),
        );
        assert_eq!(diagnostics.preparation.incomplete(), expected);
    }
}

#[test]
fn shader_progress_accepts_both_cli_formats() {
    assert_eq!(progress("PROGRESS 4/12 compiling"), Some((4, 12)));
    assert_eq!(
        progress("programs     59 translated of 60 (600 IR instructions)"),
        Some((59, 60))
    );
    assert_eq!(progress("PROGRESS 0/0"), None);
    assert_eq!(progress("containers   10 (1 duplicates skipped)"), None);
}

#[test]
fn merged_preparation_stream_preserves_counts_and_warning_priority() {
    let mut p = Preparation::default();
    assert!(p.outcome("full").0);
    let read = |p: &mut Preparation, text: &str| {
        let line = Line {
            source: "stdout",
            text: text.into(),
        };
        p.observe(&line);
        p.combined(&line);
    };
    read(
        &mut p,
        "Shader preparation: 2 mesh pipeline checks unsupported on this device.",
    );
    read(
        &mut p,
        "prepared 3/3 shaders (1 cached, 0 newly translated, 1 pipelines, 0 skipped)",
    );
    assert!(p.outcome("balanced").1.contains("2 mesh"));
    assert!(p.outcome("fast").1.contains("during play"));
    read(
        &mut p,
        "prepared 1/3 shaders (1 cached, 0 newly translated, 1 pipelines, 2 skipped)",
    );
    assert!(p.outcome("full").1.contains("2 skipped"));
    read(&mut p, "Shader preparation: 7 pipeline checks failed.");
    assert!(p.outcome("full").1.contains("7 pipeline"));
    read(&mut p, "Shader preparation: 3 shader cache errors.");
    assert!(p.outcome("full").1.contains("3 shader cache"));
    for invalid in [
        "prepared 2/1 shaders",
        "prepared 0/0 shaders (no shader containers found)",
        "prepared 0/5 shaders (0 cached, 0 newly translated, 0 pipelines, 5 skipped)",
    ] {
        let mut p = Preparation::default();
        read(&mut p, invalid);
        assert!(p.outcome("fast").0);
    }
}

#[test]
fn bounded_reader_drains_oversized_records_under_backpressure() {
    let (send, receive) = mpsc::sync_channel(2);
    let worker = thread::spawn(move || {
        let input = format!("{}\n{}", "x".repeat(1048576), "normal\n".repeat(1000));
        read_lines(input.as_bytes(), "stderr", send);
    });
    assert!(receive.recv().unwrap().text.ends_with("[truncated]"));
    assert_eq!(
        receive.into_iter().filter(|l| l.text == "normal").count(),
        1000
    );
    worker.join().unwrap();
}
