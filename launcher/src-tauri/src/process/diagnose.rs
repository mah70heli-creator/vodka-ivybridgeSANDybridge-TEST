use super::*;

/// The loader appends one timestamped record per panic or fault. A stack alone
/// can exceed 24 lines, and the previous run can be just seconds old.
pub(super) fn latest_crash_record(text: &str, pid: u32, started: u64) -> Option<&str> {
    // A title line may itself quote a timestamp. Only a complete header at
    // the start of a line can end the previous report.
    let mut end = text.len();
    text.rmatch_indices("unix time ")
        .find_map(|(start, marker)| {
            if start != 0 && !text[..start].ends_with('\n') {
                return None;
            }
            let (header, body) = text[start + marker.len()..end].split_once('\n')?;
            let (time, process) = header.trim_end().split_once(", process ")?;
            let process = process.parse::<u32>().ok()?;
            let time = time.parse::<u64>().ok()?;
            end = start;
            (process == pid && time >= started).then_some(body.trim())
        })
}

pub(super) fn crash_tail(report: &RunReport, root: &Path, data_dir: &Path) -> String {
    // Prefer the child's own output. It survives a fault before the file was flushed.
    if !report.diagnostics.fault.is_empty() {
        return report.diagnostics.fault.join("\n");
    }
    if report.pid == 0 {
        return String::new();
    }
    [data_dir, root]
        .into_iter()
        .filter(|dir| !dir.as_os_str().is_empty())
        .find_map(|dir| {
            let mut file = File::open(dir.join("7952987A").join("crashes.log")).ok()?;
            let start = file.metadata().ok()?.len().saturating_sub(64 * 1024);
            file.seek(SeekFrom::Start(start)).ok()?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).ok()?;
            latest_crash_record(&String::from_utf8_lossy(&bytes), report.pid, report.started)
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

pub(super) fn diagnose_exit(
    kind: Kind,
    report: &RunReport,
    root: &Path,
    data_dir: &Path,
    vendor: Option<u32>,
) -> (String, Option<StartupError>, Option<crash::Crash>) {
    let tail = crash_tail(report, root, data_dir);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = report.exit.signal() {
            return (
                format!("Linux runner terminated by signal {signal}"),
                None,
                None,
            );
        }
        if tail.is_empty()
            && report.diagnostics.panic.is_none()
            && report.diagnostics.terminal.is_none()
        {
            return (
                format!(
                    "Linux runner exited ({}). Check the launcher log.",
                    report.exit
                ),
                None,
                None,
            );
        }
    }
    let code = guest_code(&tail).or_else(|| report.exit.code());
    let diagnostics = &report.diagnostics;
    // Keep the original diagnosis in launcher.log even when the UI offers recovery.
    let message = diagnose_run(kind, code, diagnostics.panic.as_deref(), &tail);
    let startup = diagnostics.startup_error(kind, code, &tail);
    let crash = (kind == Kind::Play && !report.exit.success())
        .then(|| crash::classify(code, diagnostics, &tail, startup, vendor));
    (message, startup, crash)
}

/// VODKA stopped on an internal error of its own (a Rust panic). Those also
/// end with 0xC0000409 (a panic on a thread that cannot unwind) or exit code
/// 101, which must not be reported as a VRAM, pagefile or GPU problem.
pub(super) fn diagnose_panic(kind: Kind, code: Option<i32>, panic: &str) -> String {
    let code = code
        .map(|raw| format!(" ({:#010x})", raw as u32))
        .unwrap_or_default();
    let mut at: String = panic.chars().take(160).collect();
    if at.len() < panic.len() {
        at.push('…');
    }
    format!(
        "{} stopped on an internal VODKA error{code}: {at}. Update VODKA to the latest version; if it still happens, report it on GitHub with your logs (System → Logs → Open Logs Folder).",
        kind.label()
    )
}

/// The last unhandled exception header: its code and, when it names one,
/// its site `(module, offset)`. Never a caller, a first-chance exception or
/// a quoted line. The loader prints optional details after the site, and
/// registers, frames and title output after the header.
pub(super) fn last_unhandled(lower: &str) -> Option<(u32, Option<(&str, u64)>)> {
    let header = lower.lines().rev().find_map(|line| {
        let line = line.trim();
        line.strip_prefix("larp: ")
            .unwrap_or(line)
            .strip_prefix("unhandled exception ")
    })?;
    let (reported, location) = header.split_once(" at ")?;
    let code = u32::from_str_radix(reported.strip_prefix("0x")?, 16).ok()?;
    let site = location.split_whitespace().next().and_then(|token| {
        let (module, offset) = token.rsplit_once("+0x")?;
        if token.len() > 120 || module.is_empty() || !offset.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some((module, u64::from_str_radix(offset, 16).ok()?))
    });
    Some((code, site))
}

/// Match only the last unhandled exception header, and only if it reported
/// `code`.
pub(super) fn fault_site(lower: &str, code: u32) -> Option<(&str, u64)> {
    match last_unhandled(lower)? {
        (reported, site) if reported == code => site,
        _ => None,
    }
}

/// A child that ends with 0xC0000409 (a fail-fast) after reporting an
/// unhandled exception of another kind: that exception is the primary
/// fault, the exit status only how the process ended. `lower` holds only
/// this child's evidence (its stderr fault, or its own crash record).
pub(super) fn primary_exception(exit: u32, lower: &str) -> Option<(u32, Option<(&str, u64)>)> {
    if exit != 0xC000_0409 {
        return None;
    }
    last_unhandled(lower).filter(|&(code, _)| code != exit)
}

pub(super) fn commit_failure(lower: &str) -> bool {
    lower.contains("os error 1455")
        || lower.contains("paging file is too small")
        || lower.contains("windows commit limit reached")
}

// log_crash writes one header followed only by optional title output. Never
// pick a quoted header or one preceding another fault in the same record.
pub(super) fn loader_failure_header(tail: &str) -> Option<&str> {
    let mut lines = tail.lines();
    let header = lines.next()?;
    lines
        .all(|line| line.trim_start().starts_with("title said:"))
        .then_some(header)
}

// hodenbaer (#1507). host::fail appends GetDeviceRemovedReason after the
// operation and DRED, before any free-form debug message. Keep only the code.
pub(super) fn removal_reason(header: &str) -> Option<&'static str> {
    let failure = header.strip_prefix("larp: host GPU failure: ")?;
    let mut fields = failure.split("; ").skip(1).take_while(|field| {
        !field.starts_with("debug layer:") && !field.starts_with("no debug layer messages")
    });
    let reason = fields.find_map(|field| field.strip_prefix("device removed: "))?;
    // Require one complete HRESULT in the final field, even on localized hosts.
    if fields.next().is_some() {
        return None;
    }
    let (description, code) = reason.rsplit_once(" (0x")?;
    if description.trim().is_empty() || description.contains("0x") || description.contains("0X") {
        return None;
    }
    match code {
        "887A0006)" => Some("DXGI_ERROR_DEVICE_HUNG (0x887A0006)"),
        "887A0007)" => Some("DXGI_ERROR_DEVICE_RESET (0x887A0007)"),
        _ => None,
    }
}

pub(super) fn diagnose_run(
    kind: Kind,
    code: Option<i32>,
    panic: Option<&str>,
    crash_tail: &str,
) -> String {
    let Some(raw) = code else {
        return format!("{} ended unexpectedly", kind.label());
    };
    let hex = raw as u32;
    if kind == Kind::Play
        && hex == 0xC000_0409
        && let Some(import) = loader_failure_header(crash_tail).and_then(trapped_import)
    {
        return format!(
            "VODKA could not resolve the import {import} (0xC0000409). See launcher.log for details."
        );
    }
    // d3d12x::host_gpu_failed exits with DEVICE_REMOVED even when the
    // device reported a more specific reason for this failure.
    if kind == Kind::Play
        && hex == 0x887A_0005
        && let Some(reason) = loader_failure_header(crash_tail).and_then(removal_reason)
    {
        return format!("GPU failure (0x887A0005). {reason}.");
    }
    if matches!(hex, 0x887A_0005..=0x887A_0007) {
        return format!(
            "GPU failure (0x{hex:08X}). Check the driver and see launcher.log for details."
        );
    }
    let lower = crash_tail.to_ascii_lowercase();
    if commit_failure(&lower) {
        return if crate::platform::WRAPPED {
            "The game ran out of virtual memory (os error 1455). Close heavy apps and check RAM and swap in System."
        } else {
            "Windows ran out of virtual memory / pagefile (os error 1455): Your Windows commit limit was exhausted. Set Windows pagefile to System Managed under PC recommendations in System (with 20+ GB free on your Windows drive), close heavy background apps, and restart Windows."
        }.into();
    }
    if lower.contains("llvm error: out of memory") {
        return if crate::platform::WRAPPED {
            format!(
                "{} stopped because LLVM ran out of memory (0x{hex:08X}). Close heavy apps and check RAM and swap in System.",
                kind.label()
            )
        } else {
            format!(
                "{} stopped because LLVM ran out of memory (0x{hex:08X}). Close heavy apps and check the Windows pagefile.",
                kind.label()
            )
        };
    }
    // Mip and audio workers can recover from panics. A subsequent fault,
    // GPU failure or unrelated exit code takes precedence over that panic.
    if matches!(hex, 101 | 0xC000_0409) && !lower.contains("unhandled exception ") {
        if lower.contains("host gpu failure")
            || lower.contains("device removed")
            || ["0x887a0005", "0x887a0006", "0x887a0007"]
                .iter()
                .any(|code| lower.contains(code))
        {
            return format!(
                "{} stopped after a reported GPU failure (exit 0x{hex:08X}). Check launcher.log for the device error.",
                kind.label()
            );
        }
        if let Some(panic) = panic {
            return diagnose_panic(kind, code, panic);
        }
    }
    let site = fault_site(&lower, hex);
    let module = site.map_or("", |(name, _)| name);
    let game_offset = site.and_then(|(name, offset)| {
        (name.starts_with("larp-image-") && name.ends_with(".dll")).then_some(offset)
    });
    match hex {
        0xC000_001D => {
            let location = site
                .map(|(name, offset)| format!(" at {name}+0x{offset:x}"))
                .unwrap_or_default();
            format!(
                "{} stopped on an illegal instruction (0xC000001D){location}. Include your CPU model and launcher.log in the report (System → Logs → Open Logs Folder).",
                kind.label()
            )
        }
        0xC000_0005 if kind == Kind::Shaders && module == "amdxc64.dll" => {
            "AMD shader compiler crashed (0xC0000005). Update your Radeon driver. If it happens again, share launcher.log.".into()
        }
        0xC000_0005 if kind == Kind::Shaders => {
            if crate::platform::WRAPPED {
                "Shader preparation crashed (0xC0000005). Click Prepare Shaders again to resume. Check your GPU driver, RAM and swap if this repeats."
            } else {
                "Shader preparation crashed (0xC0000005). Click Prepare Shaders again: finished shaders are kept, so it continues where it stopped. If it keeps crashing, update your GPU driver, set your Windows pagefile to System Managed, and close other heavy apps."
            }.into()
        }
        0xC000_0005 => {
            if matches!(game_offset, Some(0x2215c35 | 0x23cf683)) {
                "30-Second Hang Watchdog (0xC0000005): A game frame or shader/pipeline compile stalled for over 30s. Click Play again — compiled shaders are already saved. If it happens mid-game, close heavy background apps and check crashes.log.".into()
            } else if module == "amdxc64.dll" {
                "Crash (0xC0000005 in AMD shader compiler): Update your AMD Radeon driver, try Series S, and share launcher.log if the crash repeats.".into()
            } else if matches!(module, "nvwgf2umx.dll" | "sl.interposer.dll") || module.contains("mfgunlocker") {
                "Crash (0xC0000005 in NVIDIA / Frame Gen driver): Try turning off Settings → Graphics → Frame generation → Unlock frame generation or Frame Generation, and update your NVIDIA driver.".into()
            } else if game_offset.is_some() {
                if crate::platform::WRAPPED {
                    "Crash (0xC0000005 inside game code): Check free memory and verify the game files."
                } else {
                    "Crash (0xC0000005 inside game code): Check that your Windows pagefile is System Managed (at least 2x RAM) and verify your game .rpf files are not corrupted."
                }.into()
            } else {
                if crate::platform::WRAPPED {
                    "Crash (0xC0000005 access violation): Try disabling Settings → Graphics → Frame generation → Unlock frame generation and check crashes.log via System → Logs → Open Logs Folder."
                } else {
                    "Crash (0xC0000005 access violation): Try disabling Settings → Graphics → Frame generation → Unlock frame generation, ensure Windows pagefile is System Managed, and check crashes.log via System → Logs → Open Logs Folder."
                }.into()
            }
        }
        // Diagnose the fault itself. The card keeps both codes ([`crash::classify`]),
        // and the message stays the one translated for that fault.
        0xC000_0409 => {
            if let Some((primary, _)) = primary_exception(hex, &lower) {
                return diagnose_run(kind, Some(primary as i32), panic, crash_tail);
            }
            format!("{} stopped unexpectedly (0xC0000409). This code alone does not identify the cause. Check launcher.log for the last error (System → Logs → Open Logs Folder).", kind.label())
        }
        0x8000_0003 => {
            if game_offset == Some(0x3e42541) {
                "Game Assertion (0x80000003): Missing data\\ttdb\\graphics\\ttdb_graphics.ttpf in your game folder. Re-verify your game dump.".into()
            } else if matches!(game_offset, Some(0x2237178 | 0x2237320)) {
                "Game Assertion (0x80000003): Missing or corrupted appdata0.rpf. Ensure game_scarlett_master.exe is in the same folder as your .rpf files.".into()
            } else if game_offset == Some(0x2219650) {
                "Game assertion at +0x2219650 (0x80000003). If you use Native/DLAA on Series S, try Quality or Performance. Otherwise check crashes.log for details.".into()
            } else if matches!(game_offset, Some(0x1ce6e13 | 0x29defb1)) {
                "Game Assertion (0x80000003): Corrupted or truncated .rpf archive in your game folder. Re-copy your game files.".into()
            } else if matches!(game_offset, Some(0x2215c35 | 0x23cf683)) {
                "30-Second Hang Watchdog (0x80000003): First-time shader/pipeline compile took over 30s. Simply click Play again — compiled shaders are already saved!".into()
            } else {
                "Game Assertion / Breakpoint (0x80000003): Check data\\7952987A\\crashes.log for the +0x offset, or verify your game files.".into()
            }
        }
        0xE06D_7363 => diagnose_cpp_exception(kind, crash_tail),
        78 => {
            "Unsupported GPU (exit 78): Your GPU does not support DirectX 12 Hardware Ray Tracing (DXR), which the game requires (RTX 20-series / RX 6000-series or newer).".into()
        }
        _ => format!("{} ended with exit code {raw} ({hex:#010x})", kind.label()),
    }
}

/// An unhandled C++ exception (0xE06D7363): thrown by the game or by a graphics
/// component (driver, Streamline, frame generation). VODKA's crash line names
/// what was thrown; it is shown, with a hint for the causes it points to.
pub(super) fn diagnose_cpp_exception(kind: Kind, crash_tail: &str) -> String {
    let lower = crash_tail.to_ascii_lowercase();
    let thrown = crash_tail
        .lines()
        .find(|l| l.contains("0xe06d7363") || l.contains("0xE06D7363"))
        .and_then(|l| l.split_once("(C++ "))
        .map(|(_, rest)| {
            rest.trim_end_matches(')')
                .trim_end_matches(" thrown")
                .to_owned()
        });
    let said = crash_tail
        .lines()
        .filter_map(|l| l.trim().strip_prefix("title said:"))
        .map(str::trim)
        .find(|l| !l.is_empty());
    let mut message = format!(
        "{} stopped on an error the game or a graphics component did not handle (0xE06D7363)",
        kind.label()
    );
    if let Some(said) = said {
        let said: String = said.chars().take(140).collect();
        message.push_str(&format!(": the game said \"{said}\""));
    } else if let Some(thrown) = thrown {
        message.push_str(&format!(" ({thrown})"));
    }
    message.push_str(". ");
    let hint = if let Some(hint) = cpp_specific_hint(&lower) {
        hint
    } else if lower.lines().next().is_some_and(sdk_throw) {
        if crate::platform::WRAPPED {
            "Direct3D 12 reported an invalid SDK configuration (0x887E0003). Check the runner and vkd3d-proton in System."
        } else {
            "Direct3D 12 reported an invalid SDK configuration (0x887E0003). Check the Agility SDK in System → Runtimes."
        }
    } else {
        "Update your GPU driver, try disabling frame generation and Settings → Graphics → Frame generation → Unlock frame generation, and click Play again. If it keeps happening, report it on GitHub with your logs (System → Logs → Open Logs Folder)."
    };
    message.push_str(hint);
    message
}

pub(super) fn sdk_throw(line: &str) -> bool {
    let header = line.strip_prefix("larp: ").unwrap_or(line);
    header.starts_with("unhandled exception 0xe06d7363 at ")
        && header.ends_with(" (c++ .j = 0x887e0003 thrown)")
}

pub(super) fn cpp_specific_hint(lower: &str) -> Option<&'static str> {
    if lower.contains("887a0005") || lower.contains("887a0006") || lower.contains("887a0007") {
        Some(
            "The GPU driver reset: update your graphics driver, use Series S on 8 GB cards, and close browsers and overlays.",
        )
    } else if lower.contains("8007000e")
        || lower.contains("bad_alloc")
        || lower.contains("out of memory")
    {
        Some(if crate::platform::WRAPPED {
            "The game ran out of memory. Close heavy apps and check available RAM and swap in System."
        } else {
            "Windows ran out of memory: set your pagefile to System Managed and close other heavy apps."
        })
    } else if lower.contains("sl.") || lower.contains("mfgunlocker") || lower.contains("nvngx") {
        Some(
            "It came from DLSS / Frame Generation: turn off Settings → Graphics → Frame generation → Unlock frame generation or Frame Generation and update your NVIDIA driver.",
        )
    } else {
        None
    }
}

fn guest_code(tail: &str) -> Option<i32> {
    if !crate::platform::WRAPPED {
        return None;
    }
    let token = tail
        .lines()
        .next()?
        .strip_prefix("unhandled exception 0x")?
        .split_whitespace()
        .next()?;
    (token.len() == 8)
        .then(|| u32::from_str_radix(token, 16).ok().map(|c| c as i32))
        .flatten()
}

#[cfg(test)]
mod primary_tests {
    use super::*;

    #[test]
    fn primary_exception_reads_only_the_last_unhandled_header() {
        let av = "larp: unhandled exception 0xc0000005 at nvwgf2umx.dll+0x460be7 (read 0x444: unmapped)";
        let tail = format!("{av}\n  rax 0x0\n  #0  nvwgf2umx.dll+0x460be7\n  title said: x\ncrash reporter: done");
        assert_eq!(last_unhandled(&tail), Some((0xc000_0005, Some(("nvwgf2umx.dll", 0x460be7)))));
        assert_eq!(primary_exception(0xc000_0409, &tail), Some((0xc000_0005, Some(("nvwgf2umx.dll", 0x460be7)))));
        assert_eq!(fault_site(&tail, 0xc000_0409), None);
        assert_eq!(fault_site(&tail, 0xc000_0005), Some(("nvwgf2umx.dll", 0x460be7)));
        // Only a fail-fast exit defers to an exception of another code.
        assert_eq!(primary_exception(0xc000_0005, &tail), None);
        assert_eq!(primary_exception(101, &tail), None);
        let own = "unhandled exception 0xc0000409 at vodka.exe+0x10";
        assert_eq!(primary_exception(0xc000_0409, own), None);
        // First-chance and quoted headers are never the fault.
        for text in [
            "larp: first-chance exception 0xc0000005 at nvwgf2umx.dll+0x460be7",
            "  title said: unhandled exception 0xc0000005 at nvwgf2umx.dll+0x460be7",
            "unhandled exception 0xzz at nvwgf2umx.dll+0x1",
        ] {
            assert_eq!(primary_exception(0xc000_0409, text), None, "{text}");
        }
        // A site the header does not name stays unknown, the code does not.
        assert_eq!(
            primary_exception(0xc000_0409, "unhandled exception 0xc0000005 at 0x7ff612340000"),
            Some((0xc000_0005, None))
        );
    }
}
