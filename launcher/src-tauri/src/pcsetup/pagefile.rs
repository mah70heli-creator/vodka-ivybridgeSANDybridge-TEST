//! Pagefile planning without side effects.
//!
//! Everything here works on facts the Windows adapter collected: the exact
//! bytes of `PagingFiles`, the local volumes and the installed RAM. Nothing
//! reads the registry, the environment or the clock, so each decision (keep,
//! review a change, or guide the user) is covered by fixture tests.
//!
//! The planner never removes or rewrites another drive's entry. A change
//! either appends one system-managed entry on a roomy fixed drive, or turns
//! one undersized fixed entry on a roomy drive into a system-managed one.
//! The previous bytes are kept so Restore can put them back exactly.
#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

use super::{Check, Status};

pub(crate) const REG_MULTI_SZ: u32 = 7;
pub(crate) const MIB: u64 = 1 << 20;
pub(crate) const GIB: u64 = 1 << 30;
/// A system-managed pagefile is healthy while its drive keeps this free.
pub(crate) const HEALTHY_FREE: u64 = 20 * GIB;
/// Room a new target keeps beyond what the pagefile itself may need.
pub(crate) const RESERVE: u64 = 10 * GIB;
/// Boot identities closer than this are the same Windows session.
const BOOT_TOLERANCE_SECS: u64 = 120;

/// A registry value exactly as stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum RawValue {
    Absent,
    Present { kind: u32, bytes: Vec<u8> },
}

impl RawValue {
    pub(crate) fn multi_sz(bytes: Vec<u8>) -> Self {
        Self::Present { kind: REG_MULTI_SZ, bytes }
    }

    /// The entries, one per line, or `None` for a missing or unreadable value.
    pub(crate) fn lines(&self) -> Option<Vec<String>> {
        match self {
            Self::Present { kind: REG_MULTI_SZ, bytes } => decode_multi_sz(bytes).ok(),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Malformed {
    OddLength,
    Unterminated,
    EmptyEntry,
    InvalidUtf16,
}

/// The entries of a `REG_MULTI_SZ`. Accepts the empty encodings Windows
/// writes (no data, one NUL, two NULs) and a list missing only its final
/// NUL. Rejects odd lengths, unterminated text, embedded empty entries and
/// invalid UTF-16.
pub(crate) fn decode_multi_sz(bytes: &[u8]) -> Result<Vec<String>, Malformed> {
    if bytes.len() % 2 != 0 {
        return Err(Malformed::OddLength);
    }
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    if units.len() <= 2 && units.iter().all(|&u| u == 0) {
        return Ok(Vec::new());
    }
    let body = match units.as_slice() {
        [rest @ .., 0, 0] => rest,
        [rest @ .., 0] => rest,
        _ => return Err(Malformed::Unterminated),
    };
    body.split(|&u| u == 0)
        .map(|entry| {
            if entry.is_empty() {
                Err(Malformed::EmptyEntry)
            } else {
                String::from_utf16(entry).map_err(|_| Malformed::InvalidUtf16)
            }
        })
        .collect()
}

/// A terminated multi-string with its final extra NUL.
pub(crate) fn encode_multi_sz(entries: &[String]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for entry in entries {
        units.extend(entry.encode_utf16());
        units.push(0);
    }
    units.push(0);
    if entries.is_empty() {
        units.push(0);
    }
    units.iter().flat_map(|u| u.to_le_bytes()).collect()
}

/// One `PagingFiles` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    /// `?:\pagefile.sys`: Windows manages the pagefile on every drive.
    Auto,
    /// `X:\pagefile.sys 0 0` (or no sizes): system managed on one drive.
    Managed { drive: char, standard: bool },
    /// A custom size in MiB.
    Fixed { drive: char, standard: bool, initial: u64, maximum: u64 },
    /// Anything else. Never changed and never guessed.
    Unknown,
}

impl Entry {
    fn drive(&self) -> Option<char> {
        match self {
            Self::Managed { drive, .. } | Self::Fixed { drive, .. } => Some(*drive),
            _ => None,
        }
    }
}

const NT_PREFIX: &str = r"\??\";

fn strip_nt_prefix(text: &str) -> (&str, &str) {
    match text.get(..NT_PREFIX.len()) {
        Some(prefix) if prefix == NT_PREFIX => (prefix, &text[NT_PREFIX.len()..]),
        _ => ("", text),
    }
}

/// Parses sizes from the right, so spaces inside a path never change it.
pub(crate) fn parse_entry(text: &str) -> Entry {
    let (_, text) = strip_nt_prefix(text.trim());
    let mut path = text.trim_end();
    let mut sizes = Vec::new();
    while sizes.len() < 2 {
        let Some((head, tail)) = path.rsplit_once(char::is_whitespace) else { break };
        let Ok(n) = tail.parse::<u64>() else { break };
        sizes.push(n);
        path = head.trim_end();
    }
    sizes.reverse();
    let bytes = path.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' || bytes[2] != b'\\' {
        return Entry::Unknown;
    }
    let file = &path[3..];
    let standard = file.eq_ignore_ascii_case("pagefile.sys");
    if bytes[0] == b'?' {
        return if standard && sizes.is_empty() { Entry::Auto } else { Entry::Unknown };
    }
    if !bytes[0].is_ascii_alphabetic() || file.is_empty() || file.contains(['\0', '"']) {
        return Entry::Unknown;
    }
    let drive = bytes[0].to_ascii_uppercase() as char;
    match sizes.as_slice() {
        [] | [0, 0] => Entry::Managed { drive, standard },
        &[initial, maximum] if initial > 0 && maximum >= initial => {
            Entry::Fixed { drive, standard, initial, maximum }
        }
        _ => Entry::Unknown,
    }
}

/// A local volume as the adapter saw it. Unknown facts stay `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Volume {
    pub(crate) letter: char,
    pub(crate) fixed: bool,
    pub(crate) ready: bool,
    pub(crate) read_only: bool,
    /// Free bytes on the volume.
    pub(crate) free: Option<u64>,
    /// No seek penalty (an SSD), where Windows reports it.
    pub(crate) ssd: Option<bool>,
    /// The volume's GUID path, so a swapped drive letter is noticed.
    pub(crate) id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) ram_mib: u64,
    pub(crate) volumes: Vec<Volume>,
}

impl Facts {
    fn volume(&self, letter: char) -> Option<&Volume> {
        self.volumes.iter().find(|v| v.letter == letter)
    }
}

/// The launcher's own sizing heuristic: enough commit for the game and the
/// shader compiler (36 GiB) with at least 16 GiB of pagefile.
pub(crate) fn wanted_mib(ram_mib: u64) -> u64 {
    (36 * 1024u64).saturating_sub(ram_mib).max(16 * 1024)
}

/// Free space a drive needs before VODKA proposes a new pagefile on it.
pub(crate) fn target_need(ram_mib: u64) -> u64 {
    HEALTHY_FREE.max(wanted_mib(ram_mib).saturating_mul(MIB)).saturating_add(RESERVE)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// No pagefile at all.
    Off,
    /// Custom sizes that add up to less than the game needs.
    Small { max_mib: u64 },
    /// System managed, but its drive is nearly full.
    Tight { drive: char, free: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Keep {
    Auto,
    Managed { drive: char, free: Option<u64> },
    Custom { max_mib: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Manual {
    Unreadable(u32),
    Missing,
    UnexpectedType(u32),
    Malformed,
    Unrecognized,
    Duplicate,
    Mixed,
    /// A real problem without a drive that can safely take a new pagefile.
    NoTarget(Problem),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlanKind {
    Append,
    Convert,
}

/// A change for the user to review. `after` is exactly what will be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) problem: Problem,
    pub(crate) kind: PlanKind,
    pub(crate) target: Volume,
    pub(crate) before: RawValue,
    pub(crate) before_lines: Vec<String>,
    pub(crate) after_lines: Vec<String>,
    pub(crate) after: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Assessment {
    Keep(Keep),
    Review(Plan),
    Manual(Manual),
}

/// What the current configuration needs. `raw` is the read result
/// (`Err` holds the Win32 error of a failed read).
pub(crate) fn assess(raw: &Result<RawValue, u32>, facts: &Facts) -> Assessment {
    use Assessment::{Keep as K, Manual as M};
    let raw = match raw {
        Ok(raw) => raw,
        Err(code) => return M(Manual::Unreadable(*code)),
    };
    let RawValue::Present { kind, bytes } = raw else {
        return M(Manual::Missing);
    };
    if *kind != REG_MULTI_SZ {
        return M(Manual::UnexpectedType(*kind));
    }
    let Ok(lines) = decode_multi_sz(bytes) else {
        return M(Manual::Malformed);
    };
    let entries: Vec<Entry> = lines.iter().map(|line| parse_entry(line)).collect();
    if entries.contains(&Entry::Unknown) {
        return M(Manual::Unrecognized);
    }
    if entries.contains(&Entry::Auto) {
        return if entries.len() == 1 { K(Keep::Auto) } else { M(Manual::Mixed) };
    }
    let mut used = BTreeSet::new();
    if !entries.iter().filter_map(Entry::drive).all(|d| used.insert(d)) {
        return M(Manual::Duplicate);
    }

    let managed: Vec<char> = entries
        .iter()
        .filter_map(|e| match e {
            Entry::Managed { drive, .. } => Some(*drive),
            _ => None,
        })
        .collect();
    let problem = if !managed.is_empty() {
        let frees: Vec<(char, Option<u64>)> =
            managed.iter().map(|&d| (d, facts.volume(d).and_then(|v| v.free))).collect();
        // Unknown free space is unknown, never a reason to change anything.
        if let Some(&(drive, None)) = frees.iter().find(|(_, free)| free.is_none()) {
            return K(Keep::Managed { drive, free: None });
        }
        let (drive, free) = frees
            .iter()
            .map(|&(d, f)| (d, f.unwrap_or(0)))
            .max_by_key(|&(d, f)| (f, std::cmp::Reverse(d)))
            .expect("at least one managed entry");
        if free >= HEALTHY_FREE {
            return K(Keep::Managed { drive, free: Some(free) });
        }
        Problem::Tight { drive, free }
    } else if entries.is_empty() {
        Problem::Off
    } else {
        let max_mib = entries
            .iter()
            .filter_map(|e| match e {
                Entry::Fixed { maximum, .. } => Some(*maximum),
                _ => None,
            })
            .fold(0u64, u64::saturating_add);
        if max_mib >= wanted_mib(facts.ram_mib) {
            return K(Keep::Custom { max_mib });
        }
        Problem::Small { max_mib }
    };

    let need = target_need(facts.ram_mib);
    let eligible =
        |v: &&Volume| v.fixed && v.ready && !v.read_only && v.free.is_some_and(|free| free >= need);
    let mut targets: Vec<&Volume> =
        facts.volumes.iter().filter(eligible).filter(|v| !used.contains(&v.letter)).collect();
    targets.sort_by_key(|v| (v.ssd != Some(true), std::cmp::Reverse(v.free), v.letter));
    let before = raw.clone();
    if let Some(target) = targets.first() {
        let mut after_lines = lines.clone();
        after_lines.push(format!("{}:\\pagefile.sys 0 0", target.letter));
        return Assessment::Review(Plan {
            problem,
            kind: PlanKind::Append,
            target: (*target).clone(),
            after: encode_multi_sz(&after_lines),
            before,
            before_lines: lines,
            after_lines,
        });
    }
    // Only an undersized custom pagefile on a roomy drive: let Windows
    // manage that one entry instead, keeping every other entry.
    if let Problem::Small { .. } = problem {
        let convertible = entries.iter().enumerate().find_map(|(index, entry)| match entry {
            Entry::Fixed { drive, standard: true, .. } => {
                facts.volume(*drive).filter(|v| eligible(v)).map(|v| (index, v))
            }
            _ => None,
        });
        if let Some((index, target)) = convertible {
            let mut after_lines = lines.clone();
            let (prefix, _) = strip_nt_prefix(lines[index].trim());
            after_lines[index] = format!("{prefix}{}:\\pagefile.sys 0 0", target.letter);
            return Assessment::Review(Plan {
                problem,
                kind: PlanKind::Convert,
                target: target.clone(),
                after: encode_multi_sz(&after_lines),
                before,
                before_lines: lines,
                after_lines,
            });
        }
    }
    M(Manual::NoTarget(problem))
}

fn hash_raw(digest: &mut Sha256, raw: &RawValue) {
    match raw {
        RawValue::Absent => digest.update(b"absent\0"),
        RawValue::Present { kind, bytes } => {
            digest.update(b"present\0");
            digest.update(kind.to_le_bytes());
            digest.update((bytes.len() as u64).to_le_bytes());
            digest.update(bytes);
        }
    }
}

/// Binds an approved preview to the exact bytes and target volume, so the
/// elevated helper refuses anything that changed after the user's review.
pub(crate) fn fingerprint(plan: &Plan) -> String {
    let mut digest = Sha256::new();
    digest.update(b"vodka-pagefile-apply-v1\0");
    hash_raw(&mut digest, &plan.before);
    hash_raw(&mut digest, &RawValue::multi_sz(plan.after.clone()));
    digest.update([plan.target.letter as u8]);
    digest.update(plan.target.id.as_deref().unwrap_or("").as_bytes());
    format!("{:x}", digest.finalize())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum BackupState {
    /// Saved before the write; the write may not have happened.
    Pending,
    Applied,
    /// Written, but the readback did not match.
    Unverified,
    Restored,
}

/// The restore point, kept in an administrator-only registry key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Backup {
    pub(crate) version: u32,
    pub(crate) operation: String,
    pub(crate) before: RawValue,
    pub(crate) after: Vec<u8>,
    pub(crate) target: char,
    pub(crate) target_id: Option<String>,
    /// Boot identity (seconds since the Unix epoch at boot) of the change.
    pub(crate) boot: u64,
    pub(crate) at: u64,
    pub(crate) state: BackupState,
    /// Boot identity of the last state change (the restore, if any).
    pub(crate) state_boot: u64,
}

pub(crate) const BACKUP_VERSION: u32 = 1;

impl Backup {
    /// Restore is offered while the value is still exactly what VODKA wrote.
    pub(crate) fn restorable(&self, current: &Result<RawValue, u32>) -> bool {
        !matches!(self.state, BackupState::Restored)
            && matches!(current, Ok(RawValue::Present { kind: REG_MULTI_SZ, bytes }) if *bytes == self.after)
    }
}

pub(crate) fn restore_fingerprint(backup: &Backup) -> String {
    let mut digest = Sha256::new();
    digest.update(b"vodka-pagefile-restore-v1\0");
    digest.update(backup.operation.as_bytes());
    digest.update([0]);
    hash_raw(&mut digest, &RawValue::multi_sz(backup.after.clone()));
    hash_raw(&mut digest, &backup.before);
    format!("{:x}", digest.finalize())
}

pub(crate) fn same_boot(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= BOOT_TOLERANCE_SECS
}

/// Why a registry change did not report success.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteError {
    /// Windows refused the change (Win32 error). The value should be unchanged,
    /// and the transaction reads it again to make sure.
    Rejected(u32),
    /// The change was accepted, but `RegFlushKey` failed (Win32 error). The
    /// new value may well be in place: only a readback can tell.
    Unflushed(u32),
}

/// The registry and restore point as the elevated helper sees them.
pub(crate) trait Store {
    fn read(&mut self) -> Result<RawValue, u32>;
    fn write(&mut self, kind: u32, bytes: &[u8]) -> Result<(), WriteError>;
    fn delete(&mut self) -> Result<(), WriteError>;
    fn load_backup(&mut self) -> Result<Option<Backup>, u32>;
    fn save_backup(&mut self, backup: &Backup) -> Result<(), u32>;
}

/// The helper's exit code. Only `Done` means the registry holds the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum HelperCode {
    Done = 0,
    Usage = 2,
    Stale = 20,
    BackupFailed = 21,
    WriteFailed = 22,
    VerifyFailed = 23,
    Conflict = 24,
    NothingToRestore = 25,
    AccessDenied = 26,
    Outstanding = 27,
    ReadFailed = 28,
    /// Another helper held the lock for too long.
    Busy = 29,
    /// No valid single-use approval from the launcher for these arguments.
    NotApproved = 30,
}

const ERROR_ACCESS_DENIED: u32 = 5;

fn write_error(code: u32) -> HelperCode {
    if code == ERROR_ACCESS_DENIED { HelperCode::AccessDenied } else { HelperCode::WriteFailed }
}

/// The approved change, recomputed from current facts. Exactly one value
/// write, after a verified restore point; a mismatch anywhere writes nothing.
pub(crate) fn apply_transaction(
    store: &mut impl Store,
    facts: &Facts,
    expected: &str,
    operation: &str,
    boot: u64,
    now: u64,
) -> HelperCode {
    let current = match store.read() {
        Ok(current) => current,
        Err(code) if code == ERROR_ACCESS_DENIED => return HelperCode::AccessDenied,
        Err(_) => return HelperCode::ReadFailed,
    };
    let Assessment::Review(plan) = assess(&Ok(current.clone()), facts) else {
        return HelperCode::Stale;
    };
    if fingerprint(&plan) != expected {
        return HelperCode::Stale;
    }
    match store.load_backup() {
        Err(_) => return HelperCode::BackupFailed,
        // Never overwrite a restore point that still describes the value,
        // unless the value is already back to what it saved.
        Ok(Some(old)) if old.state != BackupState::Restored && old.before != current => {
            return HelperCode::Outstanding;
        }
        Ok(_) => {}
    }
    let mut backup = Backup {
        version: BACKUP_VERSION,
        operation: operation.to_owned(),
        before: current.clone(),
        after: plan.after.clone(),
        target: plan.target.letter,
        target_id: plan.target.id.clone(),
        boot,
        at: now,
        state: BackupState::Pending,
        state_boot: boot,
    };
    if store.save_backup(&backup).is_err() || !matches!(store.load_backup(), Ok(Some(saved)) if saved == backup) {
        return HelperCode::BackupFailed;
    }
    // Check again right before writing: another tool may have changed it.
    if !matches!(store.read(), Ok(again) if again == current) {
        return HelperCode::Stale;
    }
    // A refused write is reported as such only once a readback shows the old
    // value. A failed flush after an accepted write goes on to the readback,
    // so a change that did land is never reported as "nothing changed".
    if let Err(WriteError::Rejected(code)) = store.write(REG_MULTI_SZ, &plan.after) {
        if matches!(store.read(), Ok(now) if now == current) {
            return write_error(code);
        }
        backup.state = BackupState::Unverified;
        let _ = store.save_backup(&backup);
        return HelperCode::VerifyFailed;
    }
    if !matches!(store.read(), Ok(RawValue::Present { kind: REG_MULTI_SZ, bytes }) if bytes == plan.after) {
        backup.state = BackupState::Unverified;
        let _ = store.save_backup(&backup);
        return HelperCode::VerifyFailed;
    }
    backup.state = BackupState::Applied;
    // The value is verified. A failed status update keeps the Pending
    // record, which still restores because its bytes match.
    let _ = store.save_backup(&backup);
    HelperCode::Done
}

/// Puts back the saved bytes, or removes a value that did not exist, only
/// while the value is still exactly what VODKA wrote.
pub(crate) fn restore_transaction(store: &mut impl Store, expected: &str, boot: u64) -> HelperCode {
    let mut backup = match store.load_backup() {
        Err(_) => return HelperCode::ReadFailed,
        Ok(None) => return HelperCode::NothingToRestore,
        Ok(Some(b)) if b.state == BackupState::Restored => return HelperCode::NothingToRestore,
        Ok(Some(b)) => b,
    };
    if restore_fingerprint(&backup) != expected {
        return HelperCode::Stale;
    }
    let current = match store.read() {
        Ok(current) => current,
        Err(code) if code == ERROR_ACCESS_DENIED => return HelperCode::AccessDenied,
        Err(_) => return HelperCode::ReadFailed,
    };
    if !backup.restorable(&Ok(current)) {
        return HelperCode::Conflict;
    }
    let written = match &backup.before {
        RawValue::Present { kind, bytes } => store.write(*kind, bytes),
        RawValue::Absent => store.delete(),
    };
    // As in apply: "nothing changed" only when a readback still shows
    // VODKA's value; a failed flush goes on to the readback below.
    if let Err(WriteError::Rejected(code)) = written {
        return if backup.restorable(&store.read()) { write_error(code) } else { HelperCode::VerifyFailed };
    }
    if !matches!(store.read(), Ok(now) if now == backup.before) {
        return HelperCode::VerifyFailed;
    }
    backup.state = BackupState::Restored;
    backup.state_boot = boot;
    let _ = store.save_backup(&backup);
    HelperCode::Done
}

/// How the administrator step ended, as the launcher saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Elevation {
    /// The user declined the Windows prompt (ERROR_CANCELLED at launch).
    Cancelled,
    /// The helper could not be started (Win32 error).
    LaunchFailed(u32),
    /// No answer in time. The helper may still finish.
    TimedOut,
    Exited(u32),
}

/// The result the UI shows. `code` carries an error number where useful.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Outcome {
    pub(crate) outcome: &'static str,
    pub(crate) code: Option<u32>,
}

impl Outcome {
    pub(crate) fn new(outcome: &'static str) -> Self {
        Self { outcome, code: None }
    }

    #[cfg(test)]
    pub(crate) fn succeeded(&self) -> bool {
        matches!(self.outcome, "configured" | "restored")
    }
}

/// Maps the elevation result to an outcome. `done` names the success
/// outcome, and `verified` re-reads the value independently of the helper.
/// A child's exit code never counts as a canceled prompt.
pub(crate) fn classify(elevation: Elevation, done: &'static str, verified: impl FnOnce() -> bool) -> Outcome {
    let code = |outcome, code| Outcome { outcome, code: Some(code) };
    match elevation {
        Elevation::Cancelled => Outcome::new("cancelled"),
        Elevation::LaunchFailed(c) => code("failed", c),
        Elevation::TimedOut => Outcome::new("timeout"),
        Elevation::Exited(0) if verified() => Outcome::new(done),
        Elevation::Exited(0) => Outcome::new("verifyUnknown"),
        Elevation::Exited(c) => match c {
            20 => Outcome::new("stale"),
            21 => Outcome::new("backupFailed"),
            22 => Outcome::new("writeFailed"),
            23 => Outcome::new("verifyFailed"),
            24 => Outcome::new("conflict"),
            25 => Outcome::new("nothingToRestore"),
            26 => Outcome::new("denied"),
            27 => Outcome::new("outstanding"),
            28 => Outcome::new("readFailed"),
            29 => Outcome::new("busy"),
            30 => Outcome::new("notApproved"),
            other => code("failed", other),
        },
    }
}

/// Everything the System check reads, collected by the adapter.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub(crate) raw: Result<RawValue, u32>,
    pub(crate) facts: Facts,
    pub(crate) backup: Option<Backup>,
    pub(crate) boot: u64,
    /// `ExistingPageFiles`: the pagefiles Windows opened at boot.
    pub(crate) existing: Option<Vec<String>>,
    /// The Windows drive, where `?:\pagefile.sys` puts the pagefile when
    /// `ExistingPageFiles` does not say.
    pub(crate) system_drive: char,
}

/// The drives of the pagefiles Windows opened at boot, in order, once each.
fn active_drives(existing: Option<&[String]>) -> Vec<char> {
    let mut drives = Vec::new();
    for entry in existing.unwrap_or_default() {
        if let Entry::Managed { drive, .. } | Entry::Fixed { drive, .. } = parse_entry(entry)
            && !drives.contains(&drive)
        {
            drives.push(drive);
        }
    }
    drives
}

/// For `?:\pagefile.sys` (Windows manages the pagefile on its own choice of
/// drive): the drive it actually uses with the most free space, when even
/// that one is below [`HEALTHY_FREE`]. The drives come from
/// `ExistingPageFiles`, or the Windows drive when that lists none. Unknown
/// free space is never a warning.
pub(crate) fn auto_tight(existing: Option<&[String]>, system_drive: char, facts: &Facts) -> Option<(char, u64)> {
    let mut drives = active_drives(existing);
    if drives.is_empty() {
        drives.push(system_drive.to_ascii_uppercase());
    }
    let frees: Vec<(char, Option<u64>)> = drives.iter().map(|&d| (d, facts.volume(d).and_then(|v| v.free))).collect();
    if frees.iter().any(|(_, free)| free.is_none()) {
        return None;
    }
    frees
        .into_iter()
        .map(|(d, f)| (d, f.unwrap_or(0)))
        .max_by_key(|&(d, f)| (f, std::cmp::Reverse(d)))
        .filter(|&(_, free)| free < HEALTHY_FREE)
}

const TITLE: &str = "Windows pagefile";

fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / GIB as f64)
}

fn problem_check(problem: &Problem, ram_mib: u64) -> Check {
    match problem {
        Problem::Off => Check::new(
            "pagefile",
            TITLE,
            Status::Bad,
            "Turned off. The game needs one: crashes with os error 1455 are likely.",
        ),
        Problem::Small { max_mib } => Check::new(
            "pagefile",
            TITLE,
            Status::Bad,
            format!(
                "Custom and small (up to {} GB; commit limit ~{} GB). The game and shader compiler can crash with os error 1455 / 0xC0000409 when commit runs out.",
                max_mib / 1024,
                ram_mib.saturating_add(*max_mib) / 1024
            ),
        ),
        Problem::Tight { drive, free } => Check::new(
            "pagefile",
            TITLE,
            Status::Warn,
            format!(
                "System managed, but only {} GB free on {drive}:. Windows needs about 20 GB free to grow the pagefile, or the game can crash with os error 1455.",
                gb(*free)
            ),
        ),
    }
}

/// The System row for the pagefile. Changes are offered as a reviewable
/// preview (`review`), never as a bulk fix, and Restore stays visible while
/// VODKA's change is in place, even when the row is OK.
pub(crate) fn pagefile_check(snapshot: &Snapshot) -> Check {
    let restorable = snapshot.backup.as_ref().filter(|b| b.restorable(&snapshot.raw));
    if let Some(backup) = restorable
        && same_boot(backup.boot, snapshot.boot)
    {
        let mut check = Check::new(
            "pagefile",
            TITLE,
            Status::Info,
            format!("Configured with a system-managed pagefile on {}:. Restart Windows to apply it.", backup.target),
        );
        check.pending_restart = true;
        check.restore = true;
        return check;
    }
    if let Some(backup) = snapshot.backup.as_ref()
        && backup.state == BackupState::Restored
        && same_boot(backup.state_boot, snapshot.boot)
        && matches!(&snapshot.raw, Ok(raw) if *raw == backup.before)
    {
        let mut check = Check::new(
            "pagefile",
            TITLE,
            Status::Info,
            "Previous pagefile settings restored. Restart Windows to apply them.",
        );
        check.pending_restart = true;
        return check;
    }

    let mut check = match assess(&snapshot.raw, &snapshot.facts) {
        // Windows' own choice of drive is never rewritten into a manual
        // entry: a nearly full drive gets a warning and manual steps.
        Assessment::Keep(Keep::Auto) => {
            match auto_tight(snapshot.existing.as_deref(), snapshot.system_drive, &snapshot.facts) {
                Some((drive, free)) => problem_check(&Problem::Tight { drive, free }, snapshot.facts.ram_mib)
                    .guide("pagefile-manual"),
                None => Check::new(
                    "pagefile",
                    TITLE,
                    Status::Ok,
                    "System managed on all drives: Windows grows it when the game needs more memory.",
                ),
            }
        }
        Assessment::Keep(Keep::Managed { .. }) => Check::new(
            "pagefile",
            TITLE,
            Status::Ok,
            "System managed: Windows grows it when the game needs more memory.",
        ),
        Assessment::Keep(Keep::Custom { max_mib }) => {
            Check::new("pagefile", TITLE, Status::Ok, format!("Custom, up to {} GB.", max_mib / 1024))
        }
        Assessment::Review(plan) => {
            problem_check(&plan.problem, snapshot.facts.ram_mib).review("Review fix", true, true)
        }
        Assessment::Manual(Manual::NoTarget(problem)) => {
            problem_check(&problem, snapshot.facts.ram_mib).guide("pagefile-no-drive")
        }
        Assessment::Manual(Manual::Unreadable(_) | Manual::Missing) => {
            Check::new("pagefile", TITLE, Status::Info, "Could not be read.")
        }
        Assessment::Manual(_) => Check::new(
            "pagefile",
            TITLE,
            Status::Info,
            "Set up in a way VODKA does not change automatically. Check it in the Windows Virtual memory settings.",
        )
        .guide("pagefile-manual"),
    };
    if let Some(backup) = restorable {
        check.restore = true;
        // After a restart Windows lists the pagefiles it opened.
        let active = snapshot.existing.as_ref().map(|files| {
            files.iter().any(|f| matches!(parse_entry(f), Entry::Managed { drive, .. } | Entry::Fixed { drive, .. } if drive == backup.target))
        });
        if active == Some(false) {
            check.status = Status::Warn;
            check.detail = format!(
                "Windows did not start the pagefile on {}: after the restart. Check that the drive is connected, or use Restore previous.",
                backup.target
            );
        }
    }
    check
}

/// The preview the UI shows before Apply or Restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub(crate) token: String,
    /// `append`, `convert` or `restore`.
    pub(crate) kind: &'static str,
    pub(crate) target: String,
    pub(crate) target_free_gb: Option<String>,
    /// `None` when the value does not exist.
    pub(crate) before: Option<Vec<String>>,
    pub(crate) after: Option<Vec<String>>,
    /// Indexes of `after` lines that are new or changed.
    pub(crate) changed: Vec<usize>,
    /// `windowsDrive`: no pagefile on the Windows drive afterwards (no crash dumps).
    /// `stillGrows`: the tight drive's managed pagefile can still grow.
    pub(crate) notes: Vec<&'static str>,
}

pub(crate) fn apply_preview(plan: &Plan, token: String, system_drive: char) -> Preview {
    let changed = match plan.kind {
        PlanKind::Append => vec![plan.after_lines.len() - 1],
        PlanKind::Convert => (0..plan.after_lines.len())
            .filter(|&i| plan.before_lines.get(i) != plan.after_lines.get(i))
            .collect(),
    };
    let mut notes = Vec::new();
    let on_windows_drive = plan
        .after_lines
        .iter()
        .any(|line| matches!(parse_entry(line), Entry::Managed { drive, .. } | Entry::Fixed { drive, .. } if drive == system_drive));
    if !on_windows_drive {
        notes.push("windowsDrive");
    }
    if matches!(plan.problem, Problem::Tight { .. }) {
        notes.push("stillGrows");
    }
    Preview {
        token,
        kind: match plan.kind {
            PlanKind::Append => "append",
            PlanKind::Convert => "convert",
        },
        target: format!("{}:", plan.target.letter),
        target_free_gb: plan.target.free.map(gb),
        before: Some(plan.before_lines.clone()),
        after: Some(plan.after_lines.clone()),
        changed,
        notes,
    }
}

pub(crate) fn restore_preview(backup: &Backup, token: String) -> Preview {
    let after = backup.before.lines();
    let current = decode_multi_sz(&backup.after).ok();
    let changed = match (&after, &current) {
        (Some(after), Some(current)) => {
            (0..after.len()).filter(|&i| !current.contains(&after[i])).collect()
        }
        _ => Vec::new(),
    };
    Preview {
        token,
        kind: "restore",
        target: format!("{}:", backup.target),
        target_free_gb: None,
        before: current,
        after: match &backup.before {
            RawValue::Absent => None,
            _ => Some(after.unwrap_or_default()),
        },
        changed,
        notes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(lines: &[&str]) -> Result<RawValue, u32> {
        Ok(RawValue::multi_sz(encode_multi_sz(&lines.iter().map(|s| s.to_string()).collect::<Vec<_>>())))
    }

    fn vol(letter: char, free_gib: u64) -> Volume {
        Volume {
            letter,
            fixed: true,
            ready: true,
            read_only: false,
            free: Some(free_gib * GIB),
            ssd: Some(true),
            id: Some(format!(r"\\?\Volume{{{letter}}}\")),
        }
    }

    fn facts(volumes: Vec<Volume>) -> Facts {
        Facts { ram_mib: 16 * 1024, volumes }
    }

    fn plan(assessment: Assessment) -> Plan {
        match assessment {
            Assessment::Review(plan) => plan,
            other => panic!("expected a plan, got {other:?}"),
        }
    }

    #[test]
    fn multi_sz_round_trips_and_rejects_malformed_data() {
        let lines = vec![r"C:\pagefile.sys 1024 2048".to_owned(), r"H:\pagefile.sys 2048 4096".to_owned()];
        let bytes = encode_multi_sz(&lines);
        assert_eq!(decode_multi_sz(&bytes).unwrap(), lines);
        // Final list NUL present.
        assert!(bytes.ends_with(&[0, 0, 0, 0]));
        for empty in [&[][..], &[0, 0], &[0, 0, 0, 0]] {
            assert_eq!(decode_multi_sz(empty).unwrap(), Vec::<String>::new());
        }
        // Missing only the final NUL is tolerated.
        assert_eq!(decode_multi_sz(&[b'a', 0, 0, 0]).unwrap(), vec!["a"]);
        assert_eq!(decode_multi_sz(&[b'a', 0, 0, 0][..3]), Err(Malformed::OddLength));
        assert_eq!(decode_multi_sz(&[b'a', 0]), Err(Malformed::Unterminated));
        assert_eq!(decode_multi_sz(&[b'a', 0, 0, 0, 0, 0, b'b', 0, 0, 0, 0, 0]), Err(Malformed::EmptyEntry));
        assert_eq!(decode_multi_sz(&[0, 0, 0, 0, 0, 0]), Err(Malformed::EmptyEntry));
        // A lone surrogate.
        assert_eq!(decode_multi_sz(&[0x00, 0xD8, 0, 0, 0, 0]), Err(Malformed::InvalidUtf16));
        assert_eq!(encode_multi_sz(&[]), vec![0, 0, 0, 0]);
    }

    #[test]
    fn entries_parse_sizes_from_the_right_and_fail_closed() {
        assert_eq!(parse_entry(r"?:\pagefile.sys"), Entry::Auto);
        assert_eq!(parse_entry(r"C:\pagefile.sys 0 0"), Entry::Managed { drive: 'C', standard: true });
        assert_eq!(parse_entry(r"\??\f:\PAGEFILE.SYS"), Entry::Managed { drive: 'F', standard: true });
        assert_eq!(
            parse_entry(r"D:\Page Files\one.sys 16 4096"),
            Entry::Fixed { drive: 'D', standard: false, initial: 16, maximum: 4096 }
        );
        for bad in [
            r"?:\pagefile.sys 0 0",
            r"C:\pagefile.sys 4096",
            r"C:\pagefile.sys 4096 16",
            r"C:\pagefile.sys 0 16",
            r"C:pagefile.sys 0 0",
            r"\\server\share\pagefile.sys 0 0",
            r"1:\pagefile.sys 0 0",
            "",
        ] {
            assert_eq!(parse_entry(bad), Entry::Unknown, "{bad}");
        }
    }

    #[test]
    fn low_space_c_with_custom_h_appends_a_managed_pagefile_on_roomy_f() {
        // The design example: 16 GiB RAM, C: 6 GiB free, F: 180 GiB, H: 22 GiB.
        let current = raw(&[r"C:\pagefile.sys 1024 2048", r"H:\pagefile.sys 2048 4096"]);
        let facts = facts(vec![vol('C', 6), vol('F', 180), vol('H', 22)]);
        let plan = plan(assess(&current, &facts));
        assert_eq!(plan.kind, PlanKind::Append);
        assert_eq!(plan.target.letter, 'F');
        assert_eq!(plan.problem, Problem::Small { max_mib: 6144 });
        assert_eq!(
            plan.after_lines,
            [r"C:\pagefile.sys 1024 2048", r"H:\pagefile.sys 2048 4096", r"F:\pagefile.sys 0 0"]
        );
        // The existing entries keep their exact bytes, in order.
        let Ok(RawValue::Present { bytes, .. }) = &current else { unreachable!() };
        assert!(plan.after.starts_with(&bytes[..bytes.len() - 2]));
        let preview = apply_preview(&plan, "t".into(), 'C');
        assert_eq!(preview.changed, vec![2]);
        assert!(preview.notes.is_empty());
    }

    #[test]
    fn a_tight_c_never_gets_a_new_pagefile_when_another_drive_has_room() {
        let current = raw(&[]);
        let facts = facts(vec![vol('C', 25), vol('D', 400)]);
        let plan = plan(assess(&current, &facts));
        assert_eq!((plan.problem.clone(), plan.target.letter), (Problem::Off, 'D'));
        let preview = apply_preview(&plan, "t".into(), 'C');
        assert_eq!(preview.notes, vec!["windowsDrive"]);
        // An SSD wins over a larger hard disk; ties fall back to the letter.
        let mut hdd = vol('E', 900);
        hdd.ssd = Some(false);
        let facts = Facts { ram_mib: 16 * 1024, volumes: vec![hdd, vol('G', 100), vol('F', 100)] };
        assert_eq!(plan_target(&facts), 'F');
        // Unknown speed ranks after a known SSD.
        let mut unknown = vol('D', 800);
        unknown.ssd = None;
        let facts = Facts { ram_mib: 16 * 1024, volumes: vec![unknown, vol('K', 40)] };
        assert_eq!(plan_target(&facts), 'K');
    }

    fn plan_target(facts: &Facts) -> char {
        plan(assess(&raw(&[]), facts)).target.letter
    }

    #[test]
    fn ineligible_volumes_are_never_targets() {
        let mut removable = vol('E', 500);
        removable.fixed = false;
        let mut readonly = vol('R', 500);
        readonly.read_only = true;
        let mut unready = vol('U', 500);
        unready.ready = false;
        let mut unknown = vol('X', 0);
        unknown.free = None;
        // 16 GiB RAM wants 20 GiB of pagefile; 30 GiB free is the minimum.
        let facts = facts(vec![removable, readonly, unready, unknown, vol('C', 29)]);
        assert_eq!(assess(&raw(&[]), &facts), Assessment::Manual(Manual::NoTarget(Problem::Off)));
        let facts = Facts { volumes: vec![vol('C', 30)], ..facts };
        assert_eq!(plan_target(&facts), 'C');
        assert_eq!(target_need(8 * 1024), 28 * GIB + RESERVE);
        assert_eq!(target_need(64 * 1024), HEALTHY_FREE + RESERVE);
    }

    #[test]
    fn healthy_configurations_are_kept_untouched() {
        let roomy = facts(vec![vol('C', 300), vol('F', 300), vol('H', 300)]);
        assert_eq!(assess(&raw(&[r"?:\pagefile.sys"]), &roomy), Assessment::Keep(Keep::Auto));
        assert_eq!(
            assess(&raw(&[r"C:\pagefile.sys 0 0", r"H:\pagefile.sys 8192 32768"]), &roomy),
            Assessment::Keep(Keep::Managed { drive: 'C', free: Some(300 * GIB) })
        );
        assert_eq!(
            assess(&raw(&[r"F:\pagefile.sys 8192 16384", r"H:\pagefile.sys 4096 8192"]), &roomy),
            Assessment::Keep(Keep::Custom { max_mib: 24576 })
        );
        // Unknown free space on a managed drive is never a reason to change.
        let mut unknown = vol('C', 0);
        unknown.free = None;
        assert_eq!(
            assess(&raw(&[r"C:\pagefile.sys 0 0"]), &facts(vec![unknown, vol('F', 300)])),
            Assessment::Keep(Keep::Managed { drive: 'C', free: None })
        );
        // One managed drive with room is enough.
        assert_eq!(
            assess(&raw(&[r"C:\pagefile.sys 0 0", r"F:\pagefile.sys 0 0"]), &facts(vec![vol('C', 5), vol('F', 25)])),
            Assessment::Keep(Keep::Managed { drive: 'F', free: Some(25 * GIB) })
        );
    }

    #[test]
    fn tight_managed_drive_gets_an_extra_drive_and_keeps_its_entry() {
        let plan = plan(assess(&raw(&[r"C:\pagefile.sys 0 0"]), &facts(vec![vol('C', 8), vol('F', 200)])));
        assert_eq!(plan.problem, Problem::Tight { drive: 'C', free: 8 * GIB });
        assert_eq!(plan.after_lines, [r"C:\pagefile.sys 0 0", r"F:\pagefile.sys 0 0"]);
        assert_eq!(apply_preview(&plan, "t".into(), 'C').notes, vec!["stillGrows"]);
    }

    #[test]
    fn only_a_roomy_single_drive_converts_its_own_entry_in_place() {
        let current = raw(&[r"\??\C:\pagefile.sys 16 4096", r"D:\Page Files\x.sys 16 1024"]);
        let plan = plan(assess(&current, &facts(vec![vol('C', 120), vol('D', 12)])));
        assert_eq!(plan.kind, PlanKind::Convert);
        assert_eq!(plan.after_lines, [r"\??\C:\pagefile.sys 0 0", r"D:\Page Files\x.sys 16 1024"]);
        assert_eq!(apply_preview(&plan, "t".into(), 'C').changed, vec![0]);
        // A nonstandard path is never rewritten.
        let current = raw(&[r"C:\swap\big.sys 16 4096"]);
        assert_eq!(
            assess(&current, &facts(vec![vol('C', 120)])),
            Assessment::Manual(Manual::NoTarget(Problem::Small { max_mib: 4096 }))
        );
    }

    #[test]
    fn ambiguous_or_unknown_configurations_only_get_guidance() {
        let roomy = facts(vec![vol('C', 300), vol('F', 300)]);
        for (value, expected) in [
            (Err(5), Manual::Unreadable(5)),
            (Ok(RawValue::Absent), Manual::Missing),
            (Ok(RawValue::Present { kind: 1, bytes: vec![0, 0] }), Manual::UnexpectedType(1)),
            (Ok(RawValue::multi_sz(vec![b'a', 0])), Manual::Malformed),
            (raw(&[r"C:\pagefile.sys 4096"]), Manual::Unrecognized),
            (raw(&[r"C:\pagefile.sys 16 512", r"\??\c:\PAGEFILE.SYS 16 512"]), Manual::Duplicate),
            (raw(&[r"?:\pagefile.sys", r"C:\pagefile.sys 0 0"]), Manual::Mixed),
        ] {
            assert_eq!(assess(&value, &roomy), Assessment::Manual(expected));
        }
        let check = pagefile_check(&snapshot(raw(&[r"C:\pagefile.sys 4096"]), roomy, None));
        assert_eq!((check.status, check.review, check.guide), (Status::Info, None, Some("pagefile-manual")));
    }

    #[test]
    fn automatic_pagefile_warns_when_the_drive_windows_uses_is_nearly_full() {
        let auto = raw(&[r"?:\pagefile.sys"]);
        let lines = |list: &[&str]| Some(list.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let check = |existing: Option<Vec<String>>, system: char, volumes: Vec<Volume>| {
            pagefile_check(&Snapshot { existing, system_drive: system, ..snapshot(auto.clone(), facts(volumes), None) })
        };
        // ExistingPageFiles names G:, which is nearly full, though C: has room.
        let row = check(lines(&[r"\??\G:\pagefile.sys"]), 'C', vec![vol('C', 300), vol('G', 6)]);
        assert_eq!((row.status, row.review, row.guide), (Status::Warn, None, Some("pagefile-manual")));
        assert!(row.detail.contains("6.0 GB free on G:"), "{}", row.detail);
        assert!(!row.detail.contains('\u{2014}'), "{}", row.detail);
        // Several active drives: the roomiest decides.
        let row = check(lines(&[r"\??\G:\pagefile.sys", r"\??\C:\pagefile.sys"]), 'C', vec![vol('C', 300), vol('G', 6)]);
        assert_eq!(row.status, Status::Ok);
        // Nothing listed yet: the Windows drive.
        let row = check(None, 'D', vec![vol('C', 300), vol('D', 12)]);
        assert_eq!(row.status, Status::Warn);
        assert!(row.detail.contains("on D:"), "{}", row.detail);
        assert_eq!(check(Some(vec![]), 'C', vec![vol('C', 300)]).status, Status::Ok);
        // Unknown free space is never a warning.
        let mut unknown = vol('G', 0);
        unknown.free = None;
        assert_eq!(check(lines(&[r"\??\G:\pagefile.sys"]), 'C', vec![unknown]).status, Status::Ok);
        assert_eq!(check(lines(&[r"\??\G:\pagefile.sys"]), 'C', vec![vol('C', 3)]).status, Status::Ok);
        // The automatic entry itself is never turned into a manual one.
        assert_eq!(assess(&auto, &facts(vec![vol('C', 3), vol('F', 300)])), Assessment::Keep(Keep::Auto));
        assert_eq!(auto_tight(None, 'c', &facts(vec![vol('C', 3)])), Some(('C', 3 * GIB)));
    }

    #[test]
    fn fixed_maxima_saturate() {
        let current = raw(&[r"C:\pagefile.sys 16 18446744073709551615", r"D:\pagefile.sys 16 4096"]);
        assert_eq!(assess(&current, &facts(vec![])), Assessment::Keep(Keep::Custom { max_mib: u64::MAX }));
    }

    /// An in-memory registry that counts writes and can fail on demand.
    #[derive(Default)]
    struct Mock {
        value: Option<RawValue>,
        backup: Option<Backup>,
        writes: usize,
        backup_writes: usize,
        fail_write: Option<u32>,
        /// The write lands, then `RegFlushKey` fails with this error.
        fail_flush: Option<u32>,
        /// The write lands but is still reported as refused.
        reject_after_write: bool,
        fail_backup: bool,
        lose_backup: bool,
        drop_write: bool,
        drift_on_read: Option<(usize, RawValue)>,
        reads: usize,
    }

    impl Store for Mock {
        fn read(&mut self) -> Result<RawValue, u32> {
            self.reads += 1;
            if let Some((at, value)) = &self.drift_on_read
                && *at == self.reads
            {
                self.value = Some(value.clone());
            }
            Ok(self.value.clone().unwrap_or(RawValue::Absent))
        }
        fn write(&mut self, kind: u32, bytes: &[u8]) -> Result<(), WriteError> {
            if let Some(code) = self.fail_write {
                return Err(WriteError::Rejected(code));
            }
            self.writes += 1;
            if !self.drop_write {
                self.value = Some(RawValue::Present { kind, bytes: bytes.to_vec() });
            }
            self.landed()
        }
        fn delete(&mut self) -> Result<(), WriteError> {
            if let Some(code) = self.fail_write {
                return Err(WriteError::Rejected(code));
            }
            self.writes += 1;
            self.value = None;
            self.landed()
        }
        fn load_backup(&mut self) -> Result<Option<Backup>, u32> {
            Ok(if self.lose_backup { None } else { self.backup.clone() })
        }
        fn save_backup(&mut self, backup: &Backup) -> Result<(), u32> {
            if self.fail_backup {
                return Err(5);
            }
            self.backup_writes += 1;
            self.backup = Some(backup.clone());
            Ok(())
        }
    }

    impl Mock {
        fn landed(&self) -> Result<(), WriteError> {
            match (self.fail_flush, self.reject_after_write) {
                (Some(code), _) => Err(WriteError::Unflushed(code)),
                (None, true) => Err(WriteError::Rejected(87)),
                (None, false) => Ok(()),
            }
        }
    }

    #[test]
    fn a_failed_flush_after_a_landed_write_is_never_reported_as_nothing_changed() {
        // Apply: the value landed, only the flush failed. The readback decides.
        let (mut store, facts, expected) = example();
        store.fail_flush = Some(1018);
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        assert_eq!(backup.state, BackupState::Applied);
        assert!(backup.restorable(&store.read()));
        // A flush failure where the readback does not show the value either.
        let (mut store, facts, expected) = example();
        store.fail_flush = Some(1018);
        store.drop_write = true;
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::VerifyFailed);
        assert_eq!(store.backup.unwrap().state, BackupState::Unverified);
        // Reported as refused, but the value did change: never "nothing changed".
        let (mut store, facts, expected) = example();
        store.reject_after_write = true;
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::VerifyFailed);
        assert_eq!(store.backup.unwrap().state, BackupState::Unverified);

        // Restore: the same three cases.
        for (flush, drop, reject, code) in [
            (Some(1018), false, false, HelperCode::Done),
            (Some(1018), true, false, HelperCode::VerifyFailed),
            (None, false, true, HelperCode::VerifyFailed),
        ] {
            let (mut store, facts, expected) = example();
            assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Done);
            let backup = store.backup.clone().unwrap();
            (store.fail_flush, store.drop_write, store.reject_after_write) = (flush, drop, reject);
            assert_eq!(restore_transaction(&mut store, &restore_fingerprint(&backup), 1), code, "{flush:?} {drop} {reject}");
        }
        // A refused restore that left VODKA's value in place changed nothing.
        let (mut store, facts, expected) = example();
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        store.fail_write = Some(5);
        assert_eq!(restore_transaction(&mut store, &restore_fingerprint(&backup), 1), HelperCode::AccessDenied);
    }

    fn snapshot(raw: Result<RawValue, u32>, facts: Facts, backup: Option<Backup>) -> Snapshot {
        Snapshot { raw, facts, backup, boot: 1_000_000, existing: None, system_drive: 'C' }
    }

    fn example() -> (Mock, Facts, String) {
        let current = raw(&[r"C:\pagefile.sys 1024 2048", r"H:\pagefile.sys 2048 4096"]).unwrap();
        let facts = facts(vec![vol('C', 6), vol('F', 180), vol('H', 22)]);
        let expected = fingerprint(&plan(assess(&Ok(current.clone()), &facts)));
        (Mock { value: Some(current), ..Mock::default() }, facts, expected)
    }

    #[test]
    fn apply_backs_up_writes_once_verifies_and_restores_byte_exact() {
        let (mut store, facts, expected) = example();
        let original = store.value.clone().unwrap();
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op1", 1_000_000, 5), HelperCode::Done);
        assert_eq!(store.writes, 1);
        let backup = store.backup.clone().unwrap();
        assert_eq!((backup.state, backup.before.clone()), (BackupState::Applied, original.clone()));
        assert_eq!(
            store.value.as_ref().unwrap().lines().unwrap(),
            [r"C:\pagefile.sys 1024 2048", r"H:\pagefile.sys 2048 4096", r"F:\pagefile.sys 0 0"]
        );

        // Same boot: restart pending, Restore offered.
        let snap = Snapshot { raw: Ok(store.value.clone().unwrap()), ..snapshot(Ok(RawValue::Absent), facts.clone(), Some(backup.clone())) };
        let check = pagefile_check(&snap);
        assert!(check.pending_restart && check.restore && check.review.is_none());
        // After a restart with F: active: OK, with Restore still visible.
        let after_boot = Snapshot { boot: 2_000_000, existing: Some(vec![r"\??\F:\pagefile.sys".into()]), ..snap.clone() };
        let check = pagefile_check(&after_boot);
        assert_eq!((check.status, check.restore, check.pending_restart), (Status::Ok, true, false));
        // After a restart without F: active: a warning, with Restore.
        let missing = Snapshot { existing: Some(vec![r"\??\C:\pagefile.sys".into()]), ..after_boot };
        let check = pagefile_check(&missing);
        assert_eq!((check.status, check.restore), (Status::Warn, true));

        // Restore puts back the original bytes exactly.
        let token = restore_fingerprint(&backup);
        assert_eq!(restore_transaction(&mut store, &token, 1_000_100), HelperCode::Done);
        assert_eq!(store.value.clone().unwrap(), original);
        assert_eq!(store.writes, 2);
        let restored = store.backup.clone().unwrap();
        assert_eq!(restored.state, BackupState::Restored);
        let check = pagefile_check(&snapshot(Ok(original), facts, Some(restored)));
        assert!(check.pending_restart && !check.restore);
        // Nothing more to restore.
        assert_eq!(restore_transaction(&mut store, &token, 1_000_100), HelperCode::NothingToRestore);
        assert_eq!(store.writes, 2);
    }

    #[test]
    fn restore_of_an_absent_value_deletes_only_that_value() {
        let backup = Backup {
            version: BACKUP_VERSION,
            operation: "op".into(),
            before: RawValue::Absent,
            after: encode_multi_sz(&[r"F:\pagefile.sys 0 0".into()]),
            target: 'F',
            target_id: None,
            boot: 1,
            at: 1,
            state: BackupState::Applied,
            state_boot: 1,
        };
        let mut store = Mock { value: Some(RawValue::multi_sz(backup.after.clone())), backup: Some(backup.clone()), ..Mock::default() };
        assert_eq!(restore_transaction(&mut store, &restore_fingerprint(&backup), 1), HelperCode::Done);
        assert_eq!(store.value, None);
        let preview = restore_preview(&backup, "t".into());
        assert_eq!((preview.before.unwrap().len(), preview.after), (1, None));
    }

    #[test]
    fn stale_plans_and_outstanding_restore_points_write_nothing() {
        // The preview's fingerprint no longer matches.
        let (mut store, facts, _) = example();
        assert_eq!(apply_transaction(&mut store, &facts, "other", "op", 1, 1), HelperCode::Stale);
        // Free space changed so the target would differ: recomputed plan mismatches.
        let (mut store, mut moved, expected) = example();
        moved.volumes[1].free = Some(GIB);
        assert_eq!(apply_transaction(&mut store, &moved, &expected, "op", 1, 1), HelperCode::Stale);
        // The drive letter now belongs to another volume.
        let (mut store, mut swapped, expected) = example();
        swapped.volumes[1].id = Some("other".into());
        assert_eq!(apply_transaction(&mut store, &swapped, &expected, "op", 1, 1), HelperCode::Stale);
        // Already healthy now.
        let (mut store, facts, expected) = example();
        store.value = raw(&[r"?:\pagefile.sys"]).ok();
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Stale);
        assert_eq!((store.writes, store.backup_writes), (0, 0));

        // An earlier change still in place is never overwritten.
        let (mut store, facts, expected) = example();
        let mut old = Backup {
            version: BACKUP_VERSION,
            operation: "old".into(),
            before: RawValue::Absent,
            after: vec![],
            target: 'G',
            target_id: None,
            boot: 1,
            at: 1,
            state: BackupState::Applied,
            state_boot: 1,
        };
        store.backup = Some(old.clone());
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Outstanding);
        assert_eq!((store.writes, store.backup_writes), (0, 0));
        // Its value was already put back by hand: the old point may be replaced.
        old.before = store.value.clone().unwrap();
        store.backup = Some(old);
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Done);
    }

    #[test]
    fn backup_failures_never_reach_the_pagefile_value() {
        let (mut store, facts, expected) = example();
        store.fail_backup = true;
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::BackupFailed);
        assert_eq!(store.writes, 0);
        // Saved but not read back.
        let (mut store, facts, expected) = example();
        store.lose_backup = true;
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::BackupFailed);
        assert_eq!(store.writes, 0);
    }

    #[test]
    fn drift_write_and_readback_failures_are_reported_distinctly() {
        // Changed by another tool between the backup and the write.
        let (mut store, facts, expected) = example();
        store.drift_on_read = Some((2, raw(&[r"C:\pagefile.sys 0 0"]).unwrap()));
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Stale);
        assert_eq!(store.writes, 0);
        // Windows refused the write.
        for (code, expected_code) in [(5, HelperCode::AccessDenied), (87, HelperCode::WriteFailed)] {
            let (mut store, facts, expected) = example();
            store.fail_write = Some(code);
            assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), expected_code);
            assert_eq!(store.writes, 0);
        }
        // Written but the readback differs: kept as unverified, never rolled back blindly.
        let (mut store, facts, expected) = example();
        store.drop_write = true;
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::VerifyFailed);
        assert_eq!(store.writes, 1);
        assert_eq!(store.backup.unwrap().state, BackupState::Unverified);
    }

    #[test]
    fn restore_refuses_values_changed_outside_vodka() {
        let (mut store, facts, expected) = example();
        assert_eq!(apply_transaction(&mut store, &facts, &expected, "op", 1, 1), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        store.value = raw(&[r"C:\pagefile.sys 0 0"]).ok();
        let writes = store.writes;
        assert_eq!(restore_transaction(&mut store, &restore_fingerprint(&backup), 1), HelperCode::Conflict);
        assert_eq!(restore_transaction(&mut store, "stale", 1), HelperCode::Stale);
        assert_eq!(store.writes, writes);
        assert!(!backup.restorable(&Ok(store.value.clone().unwrap())));
        let check = pagefile_check(&snapshot(Ok(store.value.clone().unwrap()), facts, Some(backup)));
        assert!(!check.restore);
    }

    #[test]
    fn uac_cancel_is_distinct_from_failures_and_child_exit_codes() {
        let never = || -> bool { panic!("no verification without a helper result") };
        assert_eq!(classify(Elevation::Cancelled, "configured", never), Outcome::new("cancelled"));
        assert_eq!(classify(Elevation::LaunchFailed(2), "configured", never), Outcome { outcome: "failed", code: Some(2) });
        assert_eq!(classify(Elevation::TimedOut, "configured", never), Outcome::new("timeout"));
        // A child exiting 1223 is not a canceled prompt.
        assert_eq!(classify(Elevation::Exited(1223), "configured", never), Outcome { outcome: "failed", code: Some(1223) });
        assert_eq!(classify(Elevation::Exited(20), "configured", never), Outcome::new("stale"));
        assert_eq!(classify(Elevation::Exited(26), "configured", never), Outcome::new("denied"));
        assert_eq!(classify(Elevation::Exited(29), "configured", never), Outcome::new("busy"));
        assert_eq!(classify(Elevation::Exited(30), "configured", never), Outcome::new("notApproved"));
        assert_eq!(HelperCode::NotApproved as u32, 30);
        assert_eq!(classify(Elevation::Exited(0), "configured", || true), Outcome::new("configured"));
        assert!(classify(Elevation::Exited(0), "restored", || true).succeeded());
        // The launcher's own readback disagrees with the helper's success.
        assert_eq!(classify(Elevation::Exited(0), "configured", || false), Outcome::new("verifyUnknown"));
    }

    #[test]
    fn check_rows_offer_review_not_bulk_fixes() {
        let check = pagefile_check(&snapshot(raw(&[]), facts(vec![vol('C', 100)]), None));
        assert_eq!((check.status, check.fix, check.review, check.admin, check.reboot), (Status::Bad, None, Some("Review fix"), true, true));
        let check = pagefile_check(&snapshot(raw(&[]), facts(vec![vol('C', 10)]), None));
        assert_eq!((check.status, check.review, check.guide), (Status::Bad, None, Some("pagefile-no-drive")));
        let check = pagefile_check(&snapshot(raw(&[r"C:\pagefile.sys 0 0"]), facts(vec![vol('C', 8), vol('F', 200)]), None));
        assert_eq!((check.status, check.review), (Status::Warn, Some("Review fix")));
        assert!(!check.detail.contains('\u{2014}'), "{}", check.detail);
        for value in [Err(5), Ok(RawValue::Absent)] {
            let check = pagefile_check(&snapshot(value, facts(vec![]), None));
            assert_eq!((check.status, check.review, check.restore), (Status::Info, None, false));
        }
    }
}
