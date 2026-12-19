//! DXR (DirectX Raytracing) readiness without side effects.
//!
//! The adapter supplies two independent pieces of evidence:
//!
//! - the ray tracing tier the selected adapter's D3D12 device reports
//!   (`D3D12_FEATURE_D3D12_OPTIONS5`), or the stage and HRESULT where that
//!   query failed (never folded into tier 0);
//! - the NVIDIA driver settings (DRS) the runner executable resolves to for
//!   setting 0x00DE429A, which NVIDIA Profile Inspector names DXR
//!   (DWORD 0 hides DXR from the application, 1 is the enabled default).
//!
//! The device query runs in the launcher process, whose own driver profile
//! can differ from the runner's, so a DRS Off for the runner always wins
//! over a passing launcher tier. A repair only ever changes this one
//! setting on a profile that holds the runner alone, and Restore puts back
//! exactly what was there (an explicit Off, or inheritance).
#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::pagefile::HelperCode;
use super::{Check, Status};

/// NVIDIA's DRS setting ID for DXR (from NVIDIA Profile Inspector's table).
pub(crate) const DXR_SETTING: u32 = 0x00DE_429A;
/// `D3D12_RAYTRACING_TIER_1_1`.
pub(crate) const TIER_1_1: u32 = 11;
/// `NVAPI_INVALID_USER_PRIVILEGE`.
pub(crate) const INVALID_USER_PRIVILEGE: i32 = -137;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Stage {
    Adapter,
    Device,
    Options5,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Adapter => "adapter",
            Self::Device => "device",
            Self::Options5 => "feature query",
        }
    }
}

/// The device's answer: the raw `RaytracingTier`, or where the query failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TierQuery {
    Tier(u32),
    Failed { stage: Stage, hresult: i32 },
}

/// The runtime ray tracing mode the launcher will start the game with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RtMode {
    Hardware,
    Off,
    Software,
}

impl RtMode {
    /// Unknown values fall back to hardware, as the runtime does.
    pub(crate) fn from_config(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Self::Off,
            "software" => Self::Software,
            _ => Self::Hardware,
        }
    }
}

/// `NVDRS_SETTING_LOCATION` of a read, relative to the queried profile.
pub(crate) const LOCATION_CURRENT: u32 = 0;
pub(crate) const LOCATION_GLOBAL: u32 = 1;
pub(crate) const LOCATION_BASE: u32 = 2;
pub(crate) const LOCATION_DEFAULT: u32 = 3;

/// One `NvAPI_DRS_GetSetting` result for [`DXR_SETTING`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SettingRead {
    pub(crate) value: u32,
    pub(crate) location: u32,
    /// `NVDRS_SETTING_TYPE`; 0 is a DWORD.
    pub(crate) kind: u32,
    /// The driver's own predefined value is the current one.
    pub(crate) current_predefined: bool,
}

impl SettingRead {
    fn is_off(&self) -> bool {
        self.kind == 0 && self.value == 0
    }

    /// `value` as an explicit DWORD on the queried profile itself, set by a
    /// user or tool: not inherited and not the driver's predefined value,
    /// which VODKA never writes, undoes or accepts as its own.
    fn is_user_local(&self, value: u32) -> bool {
        self.kind == 0 && self.value == value && self.location == LOCATION_CURRENT && !self.current_predefined
    }
}

/// What the driver's metadata says about the setting's values, where the
/// driver offers it (`NvAPI_DRS_EnumAvailableSettingValues`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Metadata {
    Unknown,
    /// DWORD values 0 and 1 with default 1, as Profile Inspector documents.
    Agrees,
    Disagrees,
}

/// The runner's profile, as one read-only DRS session saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppProfile {
    pub(crate) name: String,
    pub(crate) predefined: bool,
    /// Applications in the profile, the runner included.
    pub(crate) apps: u32,
    pub(crate) app_predefined: bool,
    /// `None`: no value anywhere (`NVAPI_SETTING_NOT_FOUND`).
    pub(crate) setting: Option<SettingRead>,
    pub(crate) metadata: Metadata,
    /// The driver offers `NvAPI_DRS_DeleteProfileSetting`, which Restore
    /// needs to put an inherited value back.
    pub(crate) can_delete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Drs {
    /// Not an NVIDIA card, or no runner to look up.
    NotApplicable,
    /// NVAPI or one of its calls is unavailable or failed: the call and status.
    Unavailable { call: &'static str, status: i32 },
    /// The runner is in no profile; the global profile's value, if read.
    NoProfile { global: Option<SettingRead> },
    Profile(AppProfile),
}

/// Where a confirmed Off for the runner comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum OffSource {
    /// Set on the runner's own profile by a user or tool.
    Local,
    /// Inherited from the global or base profile.
    Inherited,
    /// The driver's own predefined value.
    Predefined,
    /// The runner is in no profile and the global profile is Off.
    GlobalOnly,
}

pub(crate) fn drs_off(drs: &Drs) -> Option<OffSource> {
    match drs {
        Drs::Profile(profile) => {
            let setting = profile.setting.filter(SettingRead::is_off)?;
            match setting.location {
                LOCATION_CURRENT if setting.current_predefined || profile.app_predefined => {
                    Some(OffSource::Predefined)
                }
                LOCATION_CURRENT => Some(OffSource::Local),
                LOCATION_GLOBAL | LOCATION_BASE => Some(OffSource::Inherited),
                // The driver's default location or an unknown one: not a user's Off.
                _ => Some(OffSource::Predefined),
            }
        }
        Drs::NoProfile { global: Some(global) } if global.is_off() => Some(OffSource::GlobalOnly),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DxrKind {
    /// Tier 1.1 or newer.
    Supported,
    /// The adapter, device or feature query failed. Not the same as tier 0.
    QueryFailed,
    /// A confirmed tier below 1.1 and no driver override that explains it.
    UnsupportedHardware,
    /// The player chose to run without hardware ray tracing.
    UserOverrideOff,
    /// The NVIDIA driver profile hides DXR from the runner.
    DriverProfileDisabled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Dxr {
    pub(crate) kind: DxrKind,
    /// The raw `RaytracingTier`, when the query succeeded.
    pub(crate) tier: Option<u32>,
    pub(crate) failure: Option<(Stage, i32)>,
    pub(crate) off: Option<OffSource>,
}

/// Tiers this build knows: 0 (none), 10 (1.0) and 11 and up (1.1+).
fn known_tier(raw: u32) -> bool {
    raw == 0 || raw == 10 || (TIER_1_1..100).contains(&raw)
}

pub(crate) fn classify(mode: RtMode, tier: TierQuery, drs: &Drs) -> Dxr {
    let (raw, failure) = match tier {
        TierQuery::Tier(raw) if known_tier(raw) => (Some(raw), None),
        // An unexpected value is unknown, not unsupported.
        TierQuery::Tier(raw) => (None, Some((Stage::Options5, raw as i32))),
        TierQuery::Failed { stage, hresult } => (None, Some((stage, hresult))),
    };
    let off = drs_off(drs);
    let kind = if mode != RtMode::Hardware {
        DxrKind::UserOverrideOff
    } else if off.is_some() {
        DxrKind::DriverProfileDisabled
    } else if failure.is_some() {
        DxrKind::QueryFailed
    } else if raw.is_some_and(|t| t >= TIER_1_1) {
        DxrKind::Supported
    } else {
        DxrKind::UnsupportedHardware
    };
    Dxr { kind, tier: raw, failure, off }
}

pub(crate) fn tier_name(raw: u32) -> String {
    format!("{}.{}", raw / 10, raw % 10)
}

/// What a repair replaces, so Restore can put it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Prior {
    /// An explicit Off on the runner's profile: restored with `SetSetting(0)`.
    LocalOff,
    /// Off inherited from the global profile: restored by deleting the
    /// local value, never by copying the inherited zero.
    Inherited,
}

/// The one change a repair makes: DXR On, on the runner's own profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Repair {
    pub(crate) exe: String,
    pub(crate) profile: String,
    pub(crate) prior: Prior,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoRepair {
    NotDisabled,
    /// The runner is in no profile (VODKA never creates one for this).
    NoProfile,
    /// Other applications share the profile.
    SharedProfile,
    /// NVIDIA's own profile, application or value.
    Predefined,
    UnexpectedType,
    MetadataDisagrees,
    /// An inherited Off, but the driver cannot delete a profile setting,
    /// so Restore could not bring the inheritance back.
    NoUndo,
}

/// The repair for a confirmed Off, only on a user profile that holds the
/// runner alone, with a DWORD value the driver's metadata does not contradict.
pub(crate) fn repair_plan(exe: &str, drs: &Drs) -> Result<Repair, NoRepair> {
    let Drs::Profile(profile) = drs else {
        return Err(if matches!(drs_off(drs), Some(OffSource::GlobalOnly)) {
            NoRepair::NoProfile
        } else {
            NoRepair::NotDisabled
        });
    };
    let Some(setting) = profile.setting else { return Err(NoRepair::NotDisabled) };
    if setting.kind != 0 {
        return Err(NoRepair::UnexpectedType);
    }
    let prior = match drs_off(drs) {
        None => return Err(NoRepair::NotDisabled),
        Some(OffSource::Local) => Prior::LocalOff,
        Some(OffSource::Inherited) => Prior::Inherited,
        Some(_) => return Err(NoRepair::Predefined),
    };
    if profile.predefined || profile.app_predefined {
        return Err(NoRepair::Predefined);
    }
    if profile.apps != 1 {
        return Err(NoRepair::SharedProfile);
    }
    if profile.metadata == Metadata::Disagrees {
        return Err(NoRepair::MetadataDisagrees);
    }
    if prior == Prior::Inherited && !profile.can_delete {
        return Err(NoRepair::NoUndo);
    }
    Ok(Repair { exe: exe.to_owned(), profile: profile.name.clone(), prior })
}

fn digest(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part);
    }
    format!("{:x}", digest.finalize())
}

pub(crate) fn repair_fingerprint(repair: &Repair) -> String {
    let prior: &[u8] = match repair.prior {
        Prior::LocalOff => b"local-off",
        Prior::Inherited => b"inherited",
    };
    digest(&[b"vodka-dxr-apply-v1", repair.exe.to_lowercase().as_bytes(), repair.profile.as_bytes(), prior])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum DxrBackupState {
    Pending,
    Applied,
    Unverified,
    Restored,
}

/// The restore point, kept in an administrator-only registry key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DxrBackup {
    pub(crate) version: u32,
    pub(crate) operation: String,
    pub(crate) exe: String,
    pub(crate) profile: String,
    pub(crate) prior: Prior,
    pub(crate) state: DxrBackupState,
}

/// The runner's own user profile, the one a restore point names, holding
/// the runner alone.
fn own_profile<'a>(backup: &DxrBackup, exe: &str, drs: &'a Drs) -> Option<&'a AppProfile> {
    match drs {
        Drs::Profile(p)
            if backup.exe.eq_ignore_ascii_case(exe)
                && p.name == backup.profile
                && p.apps == 1
                && !p.predefined
                && !p.app_predefined =>
        {
            Some(p)
        }
        _ => None,
    }
}

impl DxrBackup {
    /// Restore is offered while the profile still holds exactly VODKA's On:
    /// an explicit user value, never a predefined one, which Restore would
    /// otherwise overwrite or delete.
    pub(crate) fn restorable(&self, exe: &str, drs: &Drs) -> bool {
        self.state != DxrBackupState::Restored
            && own_profile(self, exe, drs).is_some_and(|p| p.setting.is_some_and(|s| s.is_user_local(1)))
    }

    /// The same profile shows exactly what the restore point saved: an
    /// explicit user Off (not a predefined one), or no local value
    /// (inheritance again) with the value read, if any, from the global,
    /// base or default location. Any other read, an unavailable one or an
    /// unknown location included, is not a confirmed restore.
    pub(crate) fn restored(&self, exe: &str, drs: &Drs) -> bool {
        own_profile(self, exe, drs).is_some_and(|p| match self.prior {
            Prior::LocalOff => p.setting.is_some_and(|s| s.is_user_local(0)),
            Prior::Inherited => p
                .setting
                .is_none_or(|s| matches!(s.location, LOCATION_GLOBAL | LOCATION_BASE | LOCATION_DEFAULT)),
        })
    }

    /// Still holds VODKA's On for its own runner, which may not be the one
    /// selected now. `read` reads that runner's profile. An unavailable read
    /// (NVAPI, or the profile's details, so its owner is unknown) counts as
    /// outstanding, so a restore point is never lost on a guess.
    pub(crate) fn outstanding(&self, read: impl FnOnce(&str) -> Drs) -> bool {
        if self.state == DxrBackupState::Restored {
            return false;
        }
        let drs = read(&self.exe);
        matches!(drs, Drs::Unavailable { .. }) || self.restorable(&self.exe, &drs)
    }
}

pub(crate) fn restore_fingerprint(backup: &DxrBackup) -> String {
    digest(&[
        b"vodka-dxr-restore-v1",
        backup.operation.as_bytes(),
        backup.exe.to_lowercase().as_bytes(),
        backup.profile.as_bytes(),
    ])
}

/// Why a guarded driver settings change did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DrsWrite {
    /// The session that would write no longer shows what was approved.
    Changed,
    /// An NVAPI call failed with this status.
    Failed(i32),
}

/// What a guard sees: the runner's profile, read in the session that writes.
pub(crate) type Guard<'a> = &'a dyn Fn(&Drs) -> bool;

/// The driver settings and restore point as the elevated helper sees them.
/// `set_local` and `delete_local` each open one session, read the runner's
/// profile in it, write only when `guard` accepts that read, change only
/// [`DXR_SETTING`] and save once.
pub(crate) trait DrsStore {
    fn read(&mut self, exe: &str) -> Drs;
    fn set_local(&mut self, exe: &str, value: u32, guard: Guard) -> Result<(), DrsWrite>;
    fn delete_local(&mut self, exe: &str, guard: Guard) -> Result<(), DrsWrite>;
    fn load_backup(&mut self) -> Result<Option<DxrBackup>, u32>;
    fn save_backup(&mut self, backup: &DxrBackup) -> Result<(), u32>;
}

fn drs_error(error: DrsWrite, changed: HelperCode) -> HelperCode {
    match error {
        DrsWrite::Changed => changed,
        DrsWrite::Failed(INVALID_USER_PRIVILEGE) => HelperCode::AccessDenied,
        DrsWrite::Failed(_) => HelperCode::WriteFailed,
    }
}

pub(crate) fn apply_transaction(store: &mut impl DrsStore, exe: &str, expected: &str, operation: &str) -> HelperCode {
    let drs = store.read(exe);
    let Ok(plan) = repair_plan(exe, &drs) else { return HelperCode::Stale };
    if repair_fingerprint(&plan) != expected {
        return HelperCode::Stale;
    }
    // Any runner's restore point that still holds VODKA's On is kept: a
    // repair for another runner must not replace it.
    match store.load_backup() {
        Err(_) => return HelperCode::BackupFailed,
        Ok(Some(old))
            if old.outstanding(|other| if other.eq_ignore_ascii_case(exe) { drs.clone() } else { store.read(other) }) =>
        {
            return HelperCode::Outstanding;
        }
        Ok(_) => {}
    }
    let mut backup = DxrBackup {
        version: 1,
        operation: operation.to_owned(),
        exe: exe.to_owned(),
        profile: plan.profile.clone(),
        prior: plan.prior,
        state: DxrBackupState::Pending,
    };
    if store.save_backup(&backup).is_err() || !matches!(store.load_backup(), Ok(Some(saved)) if saved == backup) {
        return HelperCode::BackupFailed;
    }
    // The session that writes checks the profile again: name, single
    // application, no predefined flags and the same prior value.
    let guard = |drs: &Drs| repair_plan(exe, drs).as_ref() == Ok(&plan);
    if let Err(error) = store.set_local(exe, 1, &guard) {
        return drs_error(error, HelperCode::Stale);
    }
    // A fresh session must show On on the same profile.
    if !matches!(store.read(exe), Drs::Profile(p) if p.name == plan.profile
        && p.setting.is_some_and(|s| s.is_user_local(1)))
    {
        backup.state = DxrBackupState::Unverified;
        let _ = store.save_backup(&backup);
        return HelperCode::VerifyFailed;
    }
    backup.state = DxrBackupState::Applied;
    let _ = store.save_backup(&backup);
    HelperCode::Done
}

pub(crate) fn restore_transaction(store: &mut impl DrsStore, exe: &str, expected: &str) -> HelperCode {
    let mut backup = match store.load_backup() {
        Err(_) => return HelperCode::ReadFailed,
        Ok(None) => return HelperCode::NothingToRestore,
        Ok(Some(b)) if b.state == DxrBackupState::Restored => return HelperCode::NothingToRestore,
        Ok(Some(b)) => b,
    };
    if restore_fingerprint(&backup) != expected {
        return HelperCode::Stale;
    }
    if !backup.restorable(exe, &store.read(exe)) {
        return HelperCode::Conflict;
    }
    let guard = |drs: &Drs| backup.restorable(exe, drs);
    let result = match backup.prior {
        Prior::LocalOff => store.set_local(exe, 0, &guard),
        Prior::Inherited => store.delete_local(exe, &guard),
    };
    if let Err(error) = result {
        return drs_error(error, HelperCode::Conflict);
    }
    // A fresh session must show the saved state on the same profile.
    if !backup.restored(exe, &store.read(exe)) {
        return HelperCode::VerifyFailed;
    }
    backup.state = DxrBackupState::Restored;
    let _ = store.save_backup(&backup);
    HelperCode::Done
}

const TITLE: &str = "Ray tracing (DXR)";

/// The System row. `app` is the runner's file name and `gpu` the adapter.
pub(crate) fn dxr_check(dxr: &Dxr, gpu: &str, app: &str, drs: &Drs, repair: bool, restore: bool) -> Check {
    let mut check = match dxr.kind {
        DxrKind::Supported => Check::new(
            "dxr",
            TITLE,
            Status::Ok,
            format!("DXR tier {} on {gpu}.", tier_name(dxr.tier.unwrap_or(TIER_1_1))),
        ),
        DxrKind::QueryFailed => {
            let (stage, hresult) = dxr.failure.unwrap_or((Stage::Options5, 0));
            Check::new(
                "dxr",
                TITLE,
                Status::Info,
                format!("Could not be checked ({}: 0x{:08X}).", stage.label(), hresult as u32),
            )
            .guide("dxr-recheck")
        }
        DxrKind::UnsupportedHardware => Check::new(
            "dxr",
            TITLE,
            Status::Warn,
            match dxr.tier {
                Some(raw) if raw > 0 => format!("{gpu} reports DXR tier {} to VODKA. Its lighting needs tier 1.1.", tier_name(raw)),
                _ => format!("{gpu} reports no DXR support to VODKA. Its lighting needs tier 1.1."),
            },
        )
        .guide("dxr-driver"),
        DxrKind::UserOverrideOff => Check::new(
            "dxr",
            TITLE,
            Status::Info,
            "Turned off in VODKA's launch settings, so lighting is simplified.",
        ),
        DxrKind::DriverProfileDisabled => {
            let detail = match (dxr.off, drs) {
                (Some(OffSource::Local), Drs::Profile(p)) => format!(
                    "The NVIDIA driver profile \"{}\" turns DXR off for {app}, so the game cannot use ray tracing.",
                    p.name
                ),
                (Some(OffSource::Predefined), _) => {
                    format!("An NVIDIA predefined profile turns DXR off for {app}, so the game cannot use ray tracing.")
                }
                _ => format!("{app} inherits DXR Off from the NVIDIA global profile, so the game cannot use ray tracing."),
            };
            let check = Check::new("dxr", TITLE, Status::Bad, detail);
            if repair { check.review("Review fix", true, false) } else { check.guide("dxr-nvidia-manual") }
        }
    };
    check.restore = restore;
    check
}

/// The preview the UI shows before Apply or Restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    pub(crate) token: String,
    /// `apply` or `restore`.
    pub(crate) kind: &'static str,
    pub(crate) app: String,
    pub(crate) exe: String,
    pub(crate) profile: String,
    pub(crate) prior: Prior,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setting(value: u32, location: u32) -> Option<SettingRead> {
        Some(SettingRead { value, location, kind: 0, current_predefined: false })
    }

    fn profile(value: Option<SettingRead>) -> AppProfile {
        AppProfile {
            name: "larp".into(),
            predefined: false,
            apps: 1,
            app_predefined: false,
            setting: value,
            metadata: Metadata::Unknown,
            can_delete: true,
        }
    }

    const EXE: &str = r"D:\VODKA\vodka.exe";

    #[test]
    fn states_are_classified_separately() {
        let none = Drs::NotApplicable;
        let ok = classify(RtMode::Hardware, TierQuery::Tier(11), &none);
        assert_eq!((ok.kind, ok.tier), (DxrKind::Supported, Some(11)));
        assert_eq!(classify(RtMode::Hardware, TierQuery::Tier(12), &none).kind, DxrKind::Supported);
        for low in [0, 10] {
            assert_eq!(classify(RtMode::Hardware, TierQuery::Tier(low), &none).kind, DxrKind::UnsupportedHardware);
        }
        // A failed query is never tier 0.
        let failed = classify(RtMode::Hardware, TierQuery::Failed { stage: Stage::Options5, hresult: -2147024809 }, &none);
        assert_eq!((failed.kind, failed.tier), (DxrKind::QueryFailed, None));
        // An unexpected tier value is unknown too.
        assert_eq!(classify(RtMode::Hardware, TierQuery::Tier(7), &none).kind, DxrKind::QueryFailed);
        // The player's choice wins over everything, and keeps facts visible.
        let off = classify(RtMode::from_config(" OFF "), TierQuery::Tier(11), &none);
        assert_eq!((off.kind, off.tier), (DxrKind::UserOverrideOff, Some(11)));
        assert_eq!(RtMode::from_config("software"), RtMode::Software);
        assert_eq!(RtMode::from_config("garbage"), RtMode::Hardware);
        // The runner's driver profile wins over the launcher's own tier.
        let local = Drs::Profile(profile(setting(0, LOCATION_CURRENT)));
        let disabled = classify(RtMode::Hardware, TierQuery::Tier(11), &local);
        assert_eq!((disabled.kind, disabled.off), (DxrKind::DriverProfileDisabled, Some(OffSource::Local)));
        assert_eq!(
            classify(RtMode::Hardware, TierQuery::Failed { stage: Stage::Device, hresult: 1 }, &local).kind,
            DxrKind::DriverProfileDisabled
        );
    }

    #[test]
    fn drs_locations_decide_the_source_of_an_off() {
        let read = |s| drs_off(&Drs::Profile(profile(s)));
        assert_eq!(read(setting(0, LOCATION_CURRENT)), Some(OffSource::Local));
        assert_eq!(read(setting(0, LOCATION_GLOBAL)), Some(OffSource::Inherited));
        assert_eq!(read(setting(0, LOCATION_BASE)), Some(OffSource::Inherited));
        assert_eq!(read(setting(0, 3)), Some(OffSource::Predefined));
        // Global Off with a local On: enabled for this app.
        assert_eq!(read(setting(1, LOCATION_CURRENT)), None);
        assert_eq!(read(setting(1, LOCATION_GLOBAL)), None);
        // Missing setting or a non-DWORD value is not an Off.
        assert_eq!(read(None), None);
        assert_eq!(read(Some(SettingRead { value: 0, location: 0, kind: 1, current_predefined: false })), None);
        let predefined = Some(SettingRead { value: 0, location: 0, kind: 0, current_predefined: true });
        assert_eq!(read(predefined), Some(OffSource::Predefined));
        let global = |value| Drs::NoProfile { global: setting(value, LOCATION_CURRENT) };
        assert_eq!(drs_off(&global(0)), Some(OffSource::GlobalOnly));
        assert_eq!(drs_off(&global(1)), None);
        assert_eq!(drs_off(&Drs::NoProfile { global: None }), None);
        assert_eq!(drs_off(&Drs::Unavailable { call: "NvAPI_Initialize", status: -6 }), None);
    }

    #[test]
    fn repair_needs_a_dedicated_user_profile_and_a_confirmed_off() {
        let plan = repair_plan(EXE, &Drs::Profile(profile(setting(0, LOCATION_CURRENT)))).unwrap();
        assert_eq!((plan.profile.as_str(), plan.prior), ("larp", Prior::LocalOff));
        let plan = repair_plan(EXE, &Drs::Profile(profile(setting(0, LOCATION_GLOBAL)))).unwrap();
        assert_eq!(plan.prior, Prior::Inherited);

        let with = |f: &dyn Fn(&mut AppProfile)| {
            let mut p = profile(setting(0, LOCATION_CURRENT));
            f(&mut p);
            repair_plan(EXE, &Drs::Profile(p))
        };
        assert_eq!(with(&|p| p.apps = 2), Err(NoRepair::SharedProfile));
        assert_eq!(with(&|p| p.apps = 0), Err(NoRepair::SharedProfile));
        assert_eq!(with(&|p| p.predefined = true), Err(NoRepair::Predefined));
        assert_eq!(with(&|p| p.app_predefined = true), Err(NoRepair::Predefined));
        assert_eq!(with(&|p| p.metadata = Metadata::Disagrees), Err(NoRepair::MetadataDisagrees));
        assert!(with(&|p| p.metadata = Metadata::Agrees).is_ok());
        assert_eq!(with(&|p| p.setting = setting(1, LOCATION_CURRENT)), Err(NoRepair::NotDisabled));
        assert_eq!(with(&|p| p.setting = None), Err(NoRepair::NotDisabled));
        assert_eq!(
            with(&|p| p.setting = Some(SettingRead { value: 0, location: 0, kind: 1, current_predefined: false })),
            Err(NoRepair::UnexpectedType)
        );
        assert_eq!(
            repair_plan(EXE, &Drs::NoProfile { global: setting(0, LOCATION_CURRENT) }),
            Err(NoRepair::NoProfile)
        );
        assert_eq!(repair_plan(EXE, &Drs::NotApplicable), Err(NoRepair::NotDisabled));
    }

    type Edit = dyn Fn(&mut AppProfile);

    /// A DRS database in memory that counts saves.
    struct Mock {
        profile: AppProfile,
        global: u32,
        backup: Option<DxrBackup>,
        saves: usize,
        fail_set: Option<i32>,
        fail_backup: bool,
        ignore_set: bool,
        /// Other runners' profiles, by path.
        others: Vec<(String, Drs)>,
        /// Applied when the writing session opens: a change made by another
        /// tool after the helper's own checks.
        drift_in_session: Option<Box<Edit>>,
        /// Every read after a write is unavailable.
        unavailable_after_write: bool,
        written: bool,
        /// The driver reports each written value as its predefined one.
        predefined_writes: bool,
    }

    impl Mock {
        fn new(local: Option<u32>, global: u32) -> Self {
            Self {
                profile: profile(local.and_then(|v| setting(v, LOCATION_CURRENT))),
                global,
                backup: None,
                saves: 0,
                fail_set: None,
                fail_backup: false,
                ignore_set: false,
                others: Vec::new(),
                drift_in_session: None,
                unavailable_after_write: false,
                written: false,
                predefined_writes: false,
            }
        }

        /// Opens the "session" that writes: drift, then the guard.
        fn session(&mut self, exe: &str, guard: Guard) -> Result<(), DrsWrite> {
            if let Some(drift) = self.drift_in_session.take() {
                drift(&mut self.profile);
            }
            if !guard(&self.read(exe)) {
                return Err(DrsWrite::Changed);
            }
            if let Some(status) = self.fail_set {
                return Err(DrsWrite::Failed(status));
            }
            self.saves += 1;
            self.written = true;
            Ok(())
        }
    }

    impl DrsStore for Mock {
        fn read(&mut self, exe: &str) -> Drs {
            if let Some((_, drs)) = self.others.iter().find(|(path, _)| path.eq_ignore_ascii_case(exe)) {
                return drs.clone();
            }
            if self.unavailable_after_write && self.written {
                return Drs::Unavailable { call: "NvAPI_DRS_LoadSettings", status: -1 };
            }
            let mut profile = self.profile.clone();
            if profile.setting.is_none() {
                profile.setting = setting(self.global, LOCATION_GLOBAL);
            }
            Drs::Profile(profile)
        }
        fn set_local(&mut self, exe: &str, value: u32, guard: Guard) -> Result<(), DrsWrite> {
            self.session(exe, guard)?;
            if !self.ignore_set {
                self.profile.setting = setting(value, LOCATION_CURRENT)
                    .map(|s| SettingRead { current_predefined: self.predefined_writes, ..s });
            }
            Ok(())
        }
        fn delete_local(&mut self, exe: &str, guard: Guard) -> Result<(), DrsWrite> {
            self.session(exe, guard)?;
            self.profile.setting = None;
            Ok(())
        }
        fn load_backup(&mut self) -> Result<Option<DxrBackup>, u32> {
            Ok(self.backup.clone())
        }
        fn save_backup(&mut self, backup: &DxrBackup) -> Result<(), u32> {
            if self.fail_backup {
                return Err(5);
            }
            self.backup = Some(backup.clone());
            Ok(())
        }
    }

    fn token(store: &mut Mock) -> String {
        let drs = store.read(EXE);
        repair_fingerprint(&repair_plan(EXE, &drs).unwrap())
    }

    #[test]
    fn explicit_off_repairs_to_on_and_restores_to_an_explicit_off() {
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        assert_eq!((store.saves, store.profile.setting), (1, setting(1, LOCATION_CURRENT)));
        let backup = store.backup.clone().unwrap();
        assert_eq!((backup.state, backup.prior), (DxrBackupState::Applied, Prior::LocalOff));
        assert!(backup.restorable(EXE, &store.read(EXE)));
        assert!(!backup.restorable(r"D:\Other\vodka.exe", &store.read(EXE)));
        assert_eq!(classify(RtMode::Hardware, TierQuery::Tier(11), &store.read(EXE)).kind, DxrKind::Supported);

        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Done);
        assert_eq!((store.saves, store.profile.setting), (2, setting(0, LOCATION_CURRENT)));
        assert_eq!(store.backup.as_ref().unwrap().state, DxrBackupState::Restored);
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::NothingToRestore);
    }

    #[test]
    fn inherited_off_restores_by_deleting_the_local_value_only() {
        let mut store = Mock::new(None, 0);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        assert_eq!(backup.prior, Prior::Inherited);
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Done);
        // No local zero was copied: the profile inherits again.
        assert_eq!(store.profile.setting, None);
        assert_eq!(drs_off(&store.read(EXE)), Some(OffSource::Inherited));
    }

    #[test]
    fn drift_failures_and_privilege_errors_never_save_unexpectedly() {
        // Fingerprint of another plan.
        let mut store = Mock::new(Some(0), 1);
        assert_eq!(apply_transaction(&mut store, EXE, "stale", "op"), HelperCode::Stale);
        // Already enabled meanwhile.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.profile.setting = setting(1, LOCATION_CURRENT);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Stale);
        // Another app joined the profile.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.profile.apps = 2;
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Stale);
        assert_eq!(store.saves, 0);
        // No restore point, no write.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.fail_backup = true;
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::BackupFailed);
        assert_eq!(store.saves, 0);
        // NVAPI refuses without administrator rights.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.fail_set = Some(INVALID_USER_PRIVILEGE);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::AccessDenied);
        store.fail_set = Some(-158);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::WriteFailed);
        // Saved but a fresh read disagrees.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.ignore_set = true;
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::VerifyFailed);
        assert_eq!(store.backup.unwrap().state, DxrBackupState::Unverified);
    }

    #[test]
    fn restore_refuses_a_profile_changed_outside_vodka() {
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        store.profile.setting = setting(0, LOCATION_CURRENT);
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Conflict);
        store.profile.setting = setting(1, LOCATION_CURRENT);
        store.profile.name = "renamed".into();
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Conflict);
        assert_eq!(restore_transaction(&mut store, EXE, "other"), HelperCode::Stale);
        assert_eq!(store.saves, 1);
        // An outstanding restore point is never replaced by a new repair.
        store.profile.name = "larp".into();
        assert!(backup.restorable(EXE, &store.read(EXE)));
    }

    #[test]
    fn the_writing_session_rechecks_identity_flags_and_prior_value() {
        type Drift = fn(&mut AppProfile);
        let drifts: [(Drift, &str); 5] = [
            (|p| p.name = "renamed".into(), "profile identity"),
            (|p| p.apps = 2, "application count"),
            (|p| p.predefined = true, "predefined profile"),
            (|p| p.app_predefined = true, "predefined application"),
            (|p| p.setting = setting(1, LOCATION_CURRENT), "prior value"),
        ];
        for (drift, what) in drifts {
            // Repair: the helper's own reads pass, the writing session does not.
            let mut store = Mock::new(Some(0), 1);
            let expected = token(&mut store);
            store.drift_in_session = Some(Box::new(drift));
            assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Stale, "{what}");
            assert_eq!(store.saves, 0, "{what}");
            assert_eq!(store.backup.as_ref().unwrap().state, DxrBackupState::Pending, "{what}");
        }
        let undo: [(Drift, &str); 5] = [
            (|p| p.name = "renamed".into(), "profile identity"),
            (|p| p.apps = 2, "application count"),
            (|p| p.predefined = true, "predefined profile"),
            (|p| p.app_predefined = true, "predefined application"),
            (|p| p.setting = setting(0, LOCATION_CURRENT), "prior value"),
        ];
        for (drift, what) in undo {
            let mut store = Mock::new(None, 0);
            let expected = token(&mut store);
            assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
            let backup = store.backup.clone().unwrap();
            store.drift_in_session = Some(Box::new(drift));
            assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Conflict, "{what}");
            assert_eq!(store.saves, 1, "{what}");
        }
    }

    #[test]
    fn an_inherited_off_needs_delete_profile_setting_before_a_repair_is_offered() {
        let mut p = profile(setting(0, LOCATION_GLOBAL));
        p.can_delete = false;
        assert_eq!(repair_plan(EXE, &Drs::Profile(p.clone())), Err(NoRepair::NoUndo));
        // An explicit local Off is restored with SetSetting alone.
        p.setting = setting(0, LOCATION_CURRENT);
        assert!(repair_plan(EXE, &Drs::Profile(p)).is_ok());
    }

    #[test]
    fn a_restore_is_confirmed_only_by_the_same_profile_showing_the_saved_state() {
        for prior in [Prior::LocalOff, Prior::Inherited] {
            let backup = DxrBackup {
                version: 1,
                operation: "op".into(),
                exe: EXE.into(),
                profile: "larp".into(),
                prior,
                state: DxrBackupState::Restored,
            };
            let saved = match prior {
                Prior::LocalOff => setting(0, LOCATION_CURRENT),
                Prior::Inherited => setting(0, LOCATION_GLOBAL),
            };
            assert!(backup.restored(EXE, &Drs::Profile(profile(saved))), "{prior:?}");
            // An unavailable, missing or foreign read is never proof.
            assert!(!backup.restored(EXE, &Drs::Unavailable { call: "NvAPI_Initialize", status: -6 }));
            assert!(!backup.restored(EXE, &Drs::NoProfile { global: None }));
            assert!(!backup.restored(EXE, &Drs::NotApplicable));
            assert!(!backup.restored(r"D:\Other\vodka.exe", &Drs::Profile(profile(saved))));
            let mut renamed = profile(saved);
            renamed.name = "other".into();
            assert!(!backup.restored(EXE, &Drs::Profile(renamed)), "{prior:?}");
            // VODKA's On still in place.
            assert!(!backup.restored(EXE, &Drs::Profile(profile(setting(1, LOCATION_CURRENT)))));
            // Not restorable is not the same as restored.
            assert!(!backup.restorable(EXE, &Drs::Unavailable { call: "x", status: -1 }));
        }
        // A local value on restore of an inherited Off is a mismatch.
        let mut store = Mock::new(None, 0);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        assert!(!backup.restored(EXE, &Drs::Profile(profile(setting(0, LOCATION_CURRENT)))));
        // The helper's own readback is unavailable after the write.
        store.unavailable_after_write = true;
        store.written = false;
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::VerifyFailed);
        assert_ne!(store.backup.unwrap().state, DxrBackupState::Restored);
    }

    #[test]
    fn another_runners_outstanding_restore_point_is_never_replaced() {
        const OLD: &str = r"E:\Old VODKA\vodka.exe";
        let old = DxrBackup {
            version: 1,
            operation: "old".into(),
            exe: OLD.into(),
            profile: "old larp".into(),
            prior: Prior::LocalOff,
            state: DxrBackupState::Applied,
        };
        let mut old_profile = profile(setting(1, LOCATION_CURRENT));
        old_profile.name = "old larp".into();
        for (other, blocked) in [
            (Drs::Profile(old_profile.clone()), true),
            // Unreadable: kept, never replaced on a guess.
            (Drs::Unavailable { call: "NvAPI_DRS_FindApplicationByName", status: -1 }, true),
            // Changed by hand since: no longer VODKA's, may be replaced.
            (Drs::Profile(AppProfile { setting: setting(0, LOCATION_CURRENT), ..old_profile.clone() }), false),
            (Drs::NoProfile { global: None }, false),
        ] {
            let mut store = Mock::new(Some(0), 1);
            store.others.push((OLD.into(), other.clone()));
            store.backup = Some(old.clone());
            let expected = token(&mut store);
            let code = apply_transaction(&mut store, EXE, &expected, "op");
            if blocked {
                assert_eq!((code, store.saves), (HelperCode::Outstanding, 0), "{other:?}");
                assert_eq!(store.backup.as_ref(), Some(&old));
            } else {
                assert_eq!(code, HelperCode::Done, "{other:?}");
                assert_eq!(store.backup.as_ref().unwrap().exe, EXE);
            }
        }
        // A restored point never blocks.
        let restored = DxrBackup { state: DxrBackupState::Restored, ..old };
        assert!(!restored.outstanding(|_| panic!("no read for a restored point")));
    }

    fn predefined(value: u32) -> Option<SettingRead> {
        Some(SettingRead { value, location: LOCATION_CURRENT, kind: 0, current_predefined: true })
    }

    #[test]
    fn undo_never_touches_a_predefined_value_and_a_predefined_off_is_no_restore() {
        // VODKA's On became the driver's predefined On: not VODKA's to undo.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        assert!(backup.restorable(EXE, &store.read(EXE)));
        store.profile.setting = predefined(1);
        assert!(!backup.restorable(EXE, &store.read(EXE)));
        assert!(!backup.outstanding(|_| Drs::Profile(profile(predefined(1)))));
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Conflict);
        assert_eq!((store.saves, store.profile.setting), (1, predefined(1)));
        // The same change seen only by the writing session: nothing written.
        for prior in [Some(0), None] {
            let mut store = Mock::new(prior, 0);
            let expected = token(&mut store);
            assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
            let backup = store.backup.clone().unwrap();
            store.drift_in_session = Some(Box::new(|p: &mut AppProfile| p.setting = predefined(1)));
            assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::Conflict);
            assert_eq!((store.saves, store.profile.setting), (1, predefined(1)), "{prior:?}");
        }
        // A predefined Off read back after a local-Off restore is not the
        // explicit Off the restore point saved.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Done);
        let backup = store.backup.clone().unwrap();
        assert!(!backup.restored(EXE, &Drs::Profile(profile(predefined(0)))));
        assert!(backup.restored(EXE, &Drs::Profile(profile(setting(0, LOCATION_CURRENT)))));
        store.predefined_writes = true;
        assert_eq!(restore_transaction(&mut store, EXE, &restore_fingerprint(&backup)), HelperCode::VerifyFailed);
        assert_ne!(store.backup.as_ref().unwrap().state, DxrBackupState::Restored);
        // Nor is a predefined On read back after a repair VODKA's own On.
        let mut store = Mock::new(Some(0), 1);
        let expected = token(&mut store);
        store.predefined_writes = true;
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::VerifyFailed);
        assert_eq!(store.backup.as_ref().unwrap().state, DxrBackupState::Unverified);
    }

    #[test]
    fn an_unread_profile_owner_keeps_the_restore_point_and_never_confirms_a_restore() {
        let unread = || Drs::Unavailable { call: "NvAPI_DRS_GetProfileInfo", status: -3 };
        let backup = |prior| DxrBackup {
            version: 1,
            operation: "op".into(),
            exe: EXE.into(),
            profile: "larp".into(),
            prior,
            state: DxrBackupState::Applied,
        };
        for prior in [Prior::LocalOff, Prior::Inherited] {
            let backup = backup(prior);
            assert!(backup.outstanding(|_| unread()), "{prior:?}");
            assert!(!backup.restorable(EXE, &unread()));
            assert!(!backup.restored(EXE, &unread()));
        }
        // A repair for this runner is refused while the old point's owner is unread.
        const OLD: &str = r"E:\Old VODKA\vodka.exe";
        let mut store = Mock::new(Some(0), 1);
        store.others.push((OLD.into(), unread()));
        let old = DxrBackup { exe: OLD.into(), ..backup(Prior::Inherited) };
        store.backup = Some(old.clone());
        let expected = token(&mut store);
        assert_eq!(apply_transaction(&mut store, EXE, &expected, "op"), HelperCode::Outstanding);
        assert_eq!((store.saves, store.backup.as_ref()), (0, Some(&old)));

        // Inheritance is confirmed only by no local value on that exact
        // profile, read from a known inherited location or not at all.
        let inherited = backup(Prior::Inherited);
        let at = |location| Drs::Profile(profile(setting(0, location)));
        for location in [LOCATION_GLOBAL, LOCATION_BASE, LOCATION_DEFAULT] {
            assert!(inherited.restored(EXE, &at(location)), "{location}");
        }
        assert!(inherited.restored(EXE, &Drs::Profile(profile(None))));
        for location in [LOCATION_CURRENT, 4, 99] {
            assert!(!inherited.restored(EXE, &at(location)), "{location}");
        }
        assert!(!inherited.restored(EXE, &Drs::Profile(profile(predefined(0)))));
        let mut shared = profile(None);
        shared.apps = 2;
        assert!(!inherited.restored(EXE, &Drs::Profile(shared)));
        let mut renamed = profile(None);
        renamed.name = String::new();
        assert!(!inherited.restored(EXE, &Drs::Profile(renamed)));
        assert!(!inherited.restored(EXE, &Drs::NoProfile { global: setting(0, LOCATION_CURRENT) }));
    }

    #[test]
    fn check_rows_explain_each_state_without_jargon_dashes() {
        let gpu = "NVIDIA GeForce RTX 3070";
        let none = Drs::NotApplicable;
        let row = |tier, drs: &Drs, repair| dxr_check(&classify(RtMode::Hardware, tier, drs), gpu, "vodka.exe", drs, repair, false);
        let ok = row(TierQuery::Tier(11), &none, false);
        assert_eq!((ok.status, ok.detail.as_str()), (Status::Ok, "DXR tier 1.1 on NVIDIA GeForce RTX 3070."));
        let failed = row(TierQuery::Failed { stage: Stage::Device, hresult: 0x887A0004u32 as i32 }, &none, false);
        assert_eq!((failed.status, failed.detail.as_str()), (Status::Info, "Could not be checked (device: 0x887A0004)."));
        assert_eq!(failed.guide, Some("dxr-recheck"));
        let low = row(TierQuery::Tier(10), &none, false);
        assert_eq!((low.status, low.guide), (Status::Warn, Some("dxr-driver")));
        assert!(low.detail.contains("tier 1.0"), "{}", low.detail);
        assert!(row(TierQuery::Tier(0), &none, false).detail.contains("no DXR support"));

        let local = Drs::Profile(profile(setting(0, LOCATION_CURRENT)));
        let bad = row(TierQuery::Tier(11), &local, true);
        assert_eq!((bad.status, bad.review, bad.admin, bad.reboot), (Status::Bad, Some("Review fix"), true, false));
        assert!(bad.detail.contains("\"larp\"") && bad.detail.contains("vodka.exe"), "{}", bad.detail);
        let manual = row(TierQuery::Tier(0), &Drs::NoProfile { global: setting(0, LOCATION_CURRENT) }, false);
        assert_eq!((manual.review, manual.guide), (None, Some("dxr-nvidia-manual")));
        assert!(manual.detail.contains("global profile"), "{}", manual.detail);
        // Restore stays visible after a green result.
        let restored = dxr_check(&classify(RtMode::Hardware, TierQuery::Tier(11), &none), gpu, "vodka.exe", &none, false, true);
        assert_eq!((restored.status, restored.restore), (Status::Ok, true));
        for check in [ok, failed, low, bad, manual] {
            assert!(!check.detail.contains('\u{2014}'), "{}", check.detail);
            assert!(check.fix.is_none(), "{}", check.detail);
        }
    }
}
