//! Reviewed, reversible PC Setup changes: the pagefile and NVIDIA's DXR
//! setting for the runner.
//!
//! 1. [`preview`] computes the exact change from live facts and returns it
//!    with a token (the change's fingerprint), remembered for a few minutes.
//! 2. [`apply`] accepts only a token it issued, once, stores a fresh
//!    single-use approval for it (see [`approval`](super::approval)) and
//!    starts the launcher itself as an elevated helper ([`helper_main`])
//!    with a fixed verb, the token, a random operation ID, the approval's
//!    nonce and the launcher's user SID. JS never supplies a registry path,
//!    a script, entries or a backup name.
//! 3. The helper takes the machine-wide helper lock, consumes the approval
//!    (refusing a missing, replayed, mismatched or expired one), recomputes
//!    the change from current facts, refuses anything that differs from the
//!    approved fingerprint, saves and verifies a restore point, writes once
//!    and reads back.
//! 4. The launcher verifies the result again on its own before reporting
//!    success. A declined UAC prompt is reported as such, never as a failure.

use super::approval::{self, Approval, HelperApprovals, LauncherApprovals};
use super::{dxr, pagefile};
use crate::config::Config;
use crate::pcsetup::dxr::{self as dxr_plan, DxrBackupState};
use crate::pcsetup::pagefile::{self as planner, Assessment, BackupState, Elevation, HelperCode, Outcome};
use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub(crate) const HELPER_ARG: &str = "--pc-setup-helper";
const TOKEN_TTL: Duration = Duration::from_secs(10 * 60);
const HELPER_TIMEOUT: Duration = Duration::from_secs(90);

struct Issued {
    id: &'static str,
    restore: bool,
    token: String,
    at: Instant,
}

static ISSUED: Mutex<Vec<Issued>> = Mutex::new(Vec::new());

fn issue(id: &'static str, restore: bool, token: &str) {
    let mut issued = ISSUED.lock().unwrap();
    issued.retain(|i| i.at.elapsed() < TOKEN_TTL && !(i.id == id && i.restore == restore));
    issued.push(Issued { id, restore, token: token.to_owned(), at: Instant::now() });
}

/// One use only, and only while fresh.
fn redeem(id: &str, restore: bool, token: &str) -> bool {
    let mut issued = ISSUED.lock().unwrap();
    let found = issued
        .iter()
        .position(|i| i.id == id && i.restore == restore && i.token == token && i.at.elapsed() < TOKEN_TTL);
    found.map(|index| issued.remove(index)).is_some()
}

/// A valid runner that carries a VODKA build stamp. Driver settings are
/// only ever changed for such an executable.
pub(crate) fn vodka_runner(exe: &Path) -> bool {
    crate::pcsetup::setup_runner(exe).is_ok() && crate::updater::installed_build_id(exe).is_some()
}

fn runner(config: &Config) -> Result<&Path> {
    let exe = crate::pcsetup::setup_runner(&config.paths.larp_exe)?;
    anyhow::ensure!(vodka_runner(exe), "Select a VODKA core (vodka.exe) from a VODKA release first.");
    Ok(exe)
}

fn runner_text(exe: &Path) -> Result<&str> {
    exe.to_str().context("The VODKA core path cannot be used for driver settings.")
}

fn app_name(exe: &Path) -> String {
    exe.file_name().map_or_else(|| "vodka.exe".into(), |n| n.to_string_lossy().into_owned())
}

/// Shown for a restore point that cannot be read (translated in the UI).
const UNREADABLE: &str = "The current setting could not be read, so nothing was changed.";

/// The DXR evidence of `other`, reusing `drs` when it is the selected runner.
fn outstanding_read(other: &str, selected: &str, drs: &dxr_plan::Drs) -> dxr_plan::Drs {
    if other.eq_ignore_ascii_case(selected) { drs.clone() } else { dxr::read(Path::new(other)) }
}

/// The exact change for the System page's preview dialog.
pub(crate) fn preview(id: &str, restore: bool, config: &Config) -> Result<serde_json::Value> {
    let value = match (id, restore) {
        ("pagefile", false) => {
            let snapshot = pagefile::snapshot();
            let Assessment::Review(plan) = planner::assess(&snapshot.raw, &snapshot.facts) else {
                bail!("The pagefile no longer needs this change. Recheck to refresh.");
            };
            let token = planner::fingerprint(&plan);
            issue("pagefile", false, &token);
            serde_json::to_value(planner::apply_preview(&plan, token, pagefile::system_drive()))?
        }
        ("pagefile", true) => {
            // A fixed, translated message; the Win32 error is not one the
            // player can act on here.
            let backup = pagefile::load_backup()
                .map_err(|_| anyhow::anyhow!(UNREADABLE))?
                .filter(|b| b.restorable(&pagefile::read_paging_files()))
                .context("There is no VODKA pagefile change to restore. Recheck to refresh.")?;
            let token = planner::restore_fingerprint(&backup);
            issue("pagefile", true, &token);
            serde_json::to_value(planner::restore_preview(&backup, token))?
        }
        ("dxr", false) => {
            let exe = runner(config)?;
            let text = runner_text(exe)?;
            let drs = dxr::read(exe);
            let plan = dxr_plan::repair_plan(text, &drs)
                .map_err(|_| anyhow::anyhow!("DXR no longer needs this change. Recheck to refresh."))?;
            // Another runner's change still in place: the helper would refuse.
            match dxr::load_backup() {
                Err(_) => bail!(UNREADABLE),
                Ok(Some(old)) if old.outstanding(|other| outstanding_read(other, text, &drs)) => {
                    bail!("An earlier VODKA change is still in place. Restore it first.")
                }
                Ok(_) => {}
            }
            let token = dxr_plan::repair_fingerprint(&plan);
            issue("dxr", false, &token);
            serde_json::to_value(dxr_plan::Preview {
                token,
                kind: "apply",
                app: app_name(exe),
                exe: text.to_owned(),
                profile: plan.profile,
                prior: plan.prior,
            })?
        }
        ("dxr", true) => {
            let exe = runner(config)?;
            let text = runner_text(exe)?;
            let backup = dxr::load_backup()
                .map_err(|_| anyhow::anyhow!(UNREADABLE))?
                .filter(|b| b.restorable(text, &dxr::read(exe)))
                .context("There is no VODKA DXR change to restore. Recheck to refresh.")?;
            let token = dxr_plan::restore_fingerprint(&backup);
            issue("dxr", true, &token);
            serde_json::to_value(dxr_plan::Preview {
                token,
                kind: "restore",
                app: app_name(exe),
                exe: text.to_owned(),
                profile: backup.profile,
                prior: backup.prior,
            })?
        }
        _ => bail!("Nothing to review for {id}"),
    };
    Ok(value)
}

/// Stores a fresh approval for one helper run, starts the helper through
/// one UAC prompt and removes the approval again if the helper did not
/// consume it. `exe` is the runner, for DXR.
fn elevate(verb: &str, token: &str, operation: &str, exe: Option<&str>) -> Elevation {
    let (Some(nonce), Some(sid)) = (approval::random_hex(32), approval::current_sid()) else {
        return Elevation::LaunchFailed(ERROR_INVALID_DATA);
    };
    let record = Approval::new(verb, token, exe, &nonce, pagefile::now_secs());
    if let Err(code) = LauncherApprovals::put(operation, &record) {
        return Elevation::LaunchFailed(code);
    }
    let mut args = vec![verb, token, operation, nonce.as_str(), sid.as_str()];
    args.extend(exe);
    let elevation = run_elevated(&args);
    LauncherApprovals::discard(operation);
    elevation
}

const ERROR_INVALID_DATA: u32 = 13;

/// Runs the approved change through one UAC prompt and reports the outcome.
pub(crate) fn apply(id: &str, restore: bool, token: &str, config: &Config) -> Result<Outcome> {
    if !redeem(id, restore, token) {
        return Ok(Outcome::new("stale"));
    }
    let Some(operation) = approval::random_hex(8) else {
        return Ok(Outcome { outcome: "failed", code: Some(ERROR_INVALID_DATA) });
    };
    let operation = operation.as_str();
    Ok(match (id, restore) {
        ("pagefile", false) => {
            let elevation = elevate("pagefile-apply", token, operation, None);
            planner::classify(elevation, "configured", || {
                matches!(pagefile::load_backup(), Ok(Some(b)) if b.operation == operation
                    && b.state == BackupState::Applied
                    && b.restorable(&pagefile::read_paging_files()))
            })
        }
        ("pagefile", true) => {
            let elevation = elevate("pagefile-restore", token, operation, None);
            planner::classify(elevation, "restored", || {
                matches!(pagefile::load_backup(), Ok(Some(b)) if b.state == BackupState::Restored
                    && planner::restore_fingerprint(&b) == token
                    && pagefile::read_paging_files().as_ref() == Ok(&b.before))
            })
        }
        ("dxr", false) => {
            let exe = runner(config)?;
            let text = runner_text(exe)?;
            let elevation = elevate("dxr-apply", token, operation, Some(text));
            planner::classify(elevation, "configured", || {
                matches!(dxr::load_backup(), Ok(Some(b)) if b.operation == operation
                    && b.state == DxrBackupState::Applied
                    && b.restorable(text, &dxr::read(exe)))
            })
        }
        ("dxr", true) => {
            let exe = runner(config)?;
            let text = runner_text(exe)?;
            let elevation = elevate("dxr-restore", token, operation, Some(text));
            // The launcher's own session must show the saved state on the
            // same profile; an unavailable read is never a confirmation.
            planner::classify(elevation, "restored", || {
                matches!(dxr::load_backup(), Ok(Some(b)) if b.state == DxrBackupState::Restored
                    && dxr_plan::restore_fingerprint(&b) == token
                    && b.restored(text, &dxr::read(exe)))
            })
        }
        _ => bail!("Nothing to apply for {id}"),
    })
}

/// Quotes one argument for the helper's command line. Arguments are fixed
/// verbs, hex values, a SID and a validated runner path, which never contain
/// quotes.
fn quote(arg: &str) -> Option<String> {
    (!arg.contains('"') && !arg.ends_with('\\') && !arg.contains('\0')).then(|| format!("\"{arg}\""))
}

fn command_line(args: &[&str]) -> Option<String> {
    std::iter::once(HELPER_ARG).chain(args.iter().copied()).map(quote).collect::<Option<Vec<_>>>().map(|a| a.join(" "))
}

/// Starts this launcher elevated as the helper and waits for it, off the UI
/// thread. ERROR_CANCELLED at launch is the user declining the prompt.
fn run_elevated(args: &[&str]) -> Elevation {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::{HSTRING, w};

    const ERROR_CANCELLED: u32 = 1223;
    let Ok(exe) = std::env::current_exe() else { return Elevation::LaunchFailed(2) };
    let Some(parameters) = command_line(args) else { return Elevation::LaunchFailed(87) };
    let file = HSTRING::from(exe.as_os_str());
    let parameters = HSTRING::from(parameters);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: windows::core::PCWSTR(file.as_ptr()),
        lpParameters: windows::core::PCWSTR(parameters.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: a sized structure whose strings outlive the call.
    if let Err(error) = unsafe { ShellExecuteExW(&mut info) } {
        // HRESULT_FROM_WIN32: the Win32 code is the low word.
        let code = (error.code().0 as u32) & 0xFFFF;
        return if code == ERROR_CANCELLED { Elevation::Cancelled } else { Elevation::LaunchFailed(code) };
    }
    if info.hProcess.is_invalid() {
        return Elevation::LaunchFailed(0);
    }
    // SAFETY: the process handle this call returned; closed below.
    let result = unsafe {
        match WaitForSingleObject(info.hProcess, HELPER_TIMEOUT.as_millis() as u32) {
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                match GetExitCodeProcess(info.hProcess, &mut code) {
                    Ok(()) => Elevation::Exited(code),
                    Err(error) => Elevation::LaunchFailed((error.code().0 as u32) & 0xFFFF),
                }
            }
            WAIT_TIMEOUT => Elevation::TimedOut,
            _ => Elevation::LaunchFailed(0),
        }
    };
    // SAFETY: as above.
    let _ = unsafe { CloseHandle(info.hProcess) };
    result
}

fn hex(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// One helper run, as its command line names it.
#[derive(Debug, PartialEq, Eq)]
struct Request<'a> {
    verb: &'a str,
    token: &'a str,
    operation: &'a str,
    nonce: &'a str,
    sid: &'a str,
    exe: Option<&'a str>,
}

/// Arguments: verb, token (64 hex), operation (16 to 32 hex), nonce (64
/// hex), the launcher's user SID and, for DXR only, the runner path.
fn parse<'a>(args: &[&'a str]) -> Option<Request<'a>> {
    let [verb, token, operation, nonce, sid, rest @ ..] = args else { return None };
    let exe = match (*verb, rest) {
        ("pagefile-apply" | "pagefile-restore", []) => None,
        ("dxr-apply" | "dxr-restore", [exe]) => Some(*exe),
        _ => return None,
    };
    (token.len() == 64
        && hex(token, 64)
        && (16..=32).contains(&operation.len())
        && hex(operation, 32)
        && nonce.len() == 64
        && hex(nonce, 64)
        && approval::valid_sid(sid))
    .then_some(Request { verb, token, operation, nonce, sid, exe })
}

/// The elevated side. Validates its arguments, takes the helper lock,
/// consumes the launcher's approval and recomputes everything from current
/// facts.
pub(crate) fn helper_main(args: &[OsString]) -> i32 {
    let args: Option<Vec<&str>> = args.iter().map(|a| a.to_str()).collect();
    let Some(request) = args.as_deref().and_then(parse) else { return HelperCode::Usage as i32 };
    if request.exe.is_some_and(|exe| !vodka_runner(Path::new(exe))) {
        return HelperCode::Usage as i32;
    }
    // Held until the transaction ends: no other helper consumes, backs up
    // or writes in between.
    let Some(_lock) = approval::lock(approval::HELPER_LOCK, approval::LOCK_WAIT) else {
        return HelperCode::Busy as i32;
    };
    let approved = approval::consume(
        &mut HelperApprovals { sid: request.sid },
        request.operation,
        request.verb,
        request.token,
        request.exe,
        request.nonce,
        pagefile::now_secs(),
    );
    if !approved {
        return HelperCode::NotApproved as i32;
    }
    run_helper(request.verb, request.token, request.operation, request.exe.as_slice()) as i32
}

fn run_helper(verb: &str, token: &str, operation: &str, rest: &[&str]) -> HelperCode {
    let runner = |exe: &str| vodka_runner(Path::new(exe));
    match (verb, rest) {
        ("pagefile-apply", []) => planner::apply_transaction(
            &mut pagefile::Registry,
            &pagefile::live_facts(),
            token,
            operation,
            pagefile::boot_id(),
            pagefile::now_secs(),
        ),
        ("pagefile-restore", []) => planner::restore_transaction(&mut pagefile::Registry, token, pagefile::boot_id()),
        ("dxr-apply", [exe]) if runner(exe) => dxr_plan::apply_transaction(&mut dxr::LiveDrs, exe, token, operation),
        ("dxr-restore", [exe]) if runner(exe) => dxr_plan::restore_transaction(&mut dxr::LiveDrs, exe, token),
        _ => HelperCode::Usage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_single_use_and_scoped_to_their_change() {
        issue("pagefile", false, "aa");
        assert!(!redeem("pagefile", true, "aa"));
        assert!(!redeem("dxr", false, "aa"));
        assert!(!redeem("pagefile", false, "bb"));
        assert!(redeem("pagefile", false, "aa"));
        assert!(!redeem("pagefile", false, "aa"));
        // A newer preview replaces the older one.
        issue("dxr", true, "one");
        issue("dxr", true, "two");
        assert!(!redeem("dxr", true, "one"));
        assert!(redeem("dxr", true, "two"));
    }

    #[test]
    fn helper_arguments_are_strict() {
        let token = "a".repeat(64);
        let nonce = "b".repeat(64);
        let op = "0123456789abcdef";
        let sid = "S-1-5-21-1-2-3-1001";
        let os = |list: &[&str]| list.iter().map(OsString::from).collect::<Vec<_>>();
        for bad in [
            os(&["pagefile-apply"]),
            os(&["pagefile-apply", &token, op, &nonce]),
            os(&["pagefile-apply", "zz", op, &nonce, sid]),
            os(&["pagefile-apply", &token[..63], op, &nonce, sid]),
            os(&["pagefile-apply", &token, "not-hex-not-hex!", &nonce, sid]),
            os(&["pagefile-apply", &token, "01", &nonce, sid]),
            os(&["pagefile-apply", &token, op, &nonce[..63], sid]),
            os(&["pagefile-apply", &token, op, &nonce, r"S-1-5\..\x"]),
            os(&["pagefile-apply", &token, op, &nonce, sid, "extra"]),
            os(&["regedit", &token, op, &nonce, sid]),
            os(&["dxr-apply", &token, op, &nonce, sid]),
            os(&["dxr-apply", &token, op, &nonce, sid, r"C:\Windows\System32\cmd.exe"]),
        ] {
            // Refused before any lock, approval or write.
            assert_eq!(helper_main(&bad), HelperCode::Usage as i32, "{bad:?}");
        }
        assert_eq!(
            parse(&["dxr-restore", &token, op, &nonce, sid, r"D:\VODKA\vodka.exe"]),
            Some(Request { verb: "dxr-restore", token: &token, operation: op, nonce: &nonce, sid, exe: Some(r"D:\VODKA\vodka.exe") })
        );
        assert_eq!(parse(&["pagefile-restore", &token, op, &nonce, sid]).map(|r| r.exe), Some(None));
        assert_eq!(command_line(&["dxr-apply", &token, "01", r"D:\VODKA\vodka.exe"]).unwrap(),
            format!(r#""{HELPER_ARG}" "dxr-apply" "{token}" "01" "D:\VODKA\vodka.exe""#));
        assert_eq!(command_line(&["x", "a\"b"]), None);
        assert_eq!(command_line(&["x", r"C:\dir\"]), None);
    }
}
