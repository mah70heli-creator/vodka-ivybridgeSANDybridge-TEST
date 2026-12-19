//! System: checks of the PC that the usual crashes and slowdowns come from
//! (pagefile, NVIDIA shader heap profile, GPU choice, hardware scheduling,
//! driver, game files, remappers and overlays, RAM and disk), each with its
//! fix where one can be applied from here, and the import of saves from a
//! LarpCity install.
//!
//! The graphics preset by VRAM is decided here ([`recommended_preset`]) but
//! applied by the frontend, which owns the launcher config and settings.ini.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::config::Config;

pub(crate) mod dxr;
pub(crate) mod pagefile;
pub(crate) mod shaders;
mod sources;
pub(crate) use crate::platform::checks::*;
pub(crate) use shaders::{
    audit_shader_replace, release_shader_name, resolve_shader_replace_dir,
};
pub(crate) use sources::{SaveSource, find_saves};
include!(concat!(env!("OUT_DIR"), "/shipped_shaders.rs"));

pub(crate) const SHADOW_OD: &str = "nvidia-od/191ecaed66eea3b1.compute.dxil";

// The published v0.7.7 pack (updated water replacement shaders, unchanged in v0.7.8).
// Pin one digest over the sorted release manifest (name, NUL, binary SHA-256), including
// the guarded variant. Regenerate with bundled_shader_fingerprint when shipping changed
// replacements. Launcher-only builds never read Cargo's DXC outputs.
const SHADER_PACK_SHA256: &str = "07c01fdb1554eda6d3cd1116d094bc9f6fa619722bcd6c1bfff40d2850d57ebf";

fn shader_fingerprint(dir: &Path, names: &[&str]) -> Result<String> {
    shader_fingerprint_with(dir, names, |_| None)
}

/// [`shader_fingerprint`], hashing `supplied(name)` for a member that does
/// not exist on disk (and no link stands in its place) instead of failing.
fn shader_fingerprint_with<'a>(
    dir: &Path,
    names: &[&str],
    supplied: impl Fn(&str) -> Option<&'a [u8]>,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::{ErrorKind, Read};

    let mut pack = Sha256::new();
    for &name in names {
        let path = dir.join(name);
        let mut digest = Sha256::new();
        match fs::File::open(&path) {
            Ok(mut file) => {
                let len = file.metadata()?.len();
                anyhow::ensure!((1..=16 * 1024 * 1024).contains(&len), "Invalid size for {name}");
                let read = std::io::copy(&mut file.by_ref().take(len + 1), &mut digest)?;
                anyhow::ensure!(read == len, "Incomplete read of {name}");
            }
            Err(error)
                if error.kind() == ErrorKind::NotFound
                    && fs::symlink_metadata(&path).is_err_and(|e| e.kind() == ErrorKind::NotFound)
                    && let Some(bytes) = supplied(name) =>
            {
                anyhow::ensure!((1..=16 * 1024 * 1024).contains(&bytes.len()), "Invalid size for {name}");
                digest.update(bytes);
            }
            Err(error) => return Err(error).with_context(|| format!("Missing {name}")),
        }
        pack.update(name.as_bytes());
        pack.update([0]);
        pack.update(digest.finalize());
    }
    Ok(format!("{:x}", pack.finalize()))
}

fn bundled_names() -> Vec<&'static str> {
    let mut names = RELEASE_SHADERS.to_vec();
    names.push(SHADOW_OD);
    names.sort_unstable();
    names
}

fn bundled_fingerprint(dir: &Path) -> Result<String> {
    shader_fingerprint(dir, &bundled_names())
}

// The v0.7.1 updater copied the new DXIL but skipped these declarations.
// Keep this migration limited to the files that updater could have missed.
macro_rules! promoted_sidecars {
    (@file $name:expr) => {
        ($name, include_bytes!(concat!("../../../shaders/replace/", $name)))
    };
    ($($stem:literal),+ $(,)?) => {
        &[$(
            promoted_sidecars!(@file concat!($stem, ".cbvs")),
            promoted_sidecars!(@file concat!($stem, ".srvs")),
            promoted_sidecars!(@file concat!($stem, ".tsrvs")),
            promoted_sidecars!(@file concat!($stem, ".tuavs")),
        )+]
    };
}

const PROMOTED_SIDECARS: &[(&str, &[u8])] = promoted_sidecars!(
    "2dc364df5d3278b8.compute",
    "34fb51b8a0312e82.compute",
    "940c2635dc1312f4.compute",
    "f0c91b4d2578f5bf.compute",
);

fn unlinked_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return None; // Includes directory junctions.
        }
    }
    (!meta.is_symlink()).then_some(meta)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CoreMismatch {
    pub launcher_build: &'static str,
    pub selected_build: String,
    pub selected: PathBuf,
    pub bundled: Option<PathBuf>,
}

pub(crate) fn core_mismatch(selected: &Path) -> Option<CoreMismatch> {
    if !cfg!(windows) || env!("VODKA_BUILD_ID") == "dev" {
        return None;
    }
    let launcher = std::env::current_exe().ok()?;
    compare_cores(selected, &launcher.with_file_name("vodka.exe"), env!("VODKA_BUILD_ID"))
}

fn compare_cores(selected: &Path, sibling: &Path, launcher_build: &'static str) -> Option<CoreMismatch> {
    use crate::updater::installed_build_id;

    // An unstamped custom runner isn't evidence of a different release.
    let resolved = selected.canonicalize().ok()?;
    let SelectedRuntime::Unpaired(Some(selected_build)) =
        SelectedRuntime::of(installed_build_id(&resolved), launcher_build)
    else {
        return None;
    };
    // A mixed installation can even have the old core beside the launcher.
    // Offer the picker in that case, never the same file as a replacement.
    let bundled = sibling.canonicalize().ok().filter(|candidate| {
        candidate != &resolved
            && crate::config::validate_path("larpExe", sibling).is_ok()
            && installed_build_id(candidate).as_deref() == Some(launcher_build)
    }).map(|_| sibling.to_owned());
    Some(CoreMismatch { launcher_build, selected_build, selected: selected.to_owned(), bundled })
}

/// Runtimes whose release is known, to name them when they are selected
/// with a newer launcher. v0.6.0 rejects the four newer declaration types.
const KNOWN_OLD_RUNTIMES: &[(&str, &str)] = &[("88d765f72692-20261211220843", "v0.6.0")];

/// Whether the selected runtime comes from the same build as this launcher,
/// which embeds the declarations it may restore.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedRuntime {
    Paired,
    /// Another build (`None`: no readable build stamp).
    Unpaired(Option<String>),
}

impl SelectedRuntime {
    fn of(runtime: Option<String>, launcher: &str) -> Self {
        match runtime {
            Some(id) if id == launcher => Self::Paired,
            other => Self::Unpaired(other),
        }
    }

    fn selected(config: &Config) -> Self {
        Self::of(crate::updater::installed_build_id(&config.paths.larp_exe), env!("VODKA_BUILD_ID"))
    }

    fn describe(&self) -> String {
        match self {
            Self::Paired => format!("build {}", env!("VODKA_BUILD_ID")),
            Self::Unpaired(None) => "a runtime without a readable build ID".to_owned(),
            Self::Unpaired(Some(id)) => match KNOWN_OLD_RUNTIMES.iter().find(|(known, _)| known == id) {
                Some((_, version)) => format!("VODKA {version} (build {id})"),
                None => format!("build {id}"),
            },
        }
    }
}

/// What the missing-declaration migration did to a bundled pack.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SidecarRepair {
    /// Nothing to restore (or not a plain folder).
    Nothing,
    /// Restored this many declarations.
    Restored(usize),
    /// Left untouched: the selected runtime is not this launcher's build.
    OtherRuntime(SelectedRuntime),
    /// Left untouched: even with the missing declarations the folder is not
    /// this release's pack (an older, partial, mixed or changed pack).
    OtherPack,
}

impl SidecarRepair {
    fn note(&self) -> Option<String> {
        match self {
            Self::Nothing | Self::Restored(_) => None,
            Self::OtherRuntime(runtime) => Some(format!(
                ". Missing declarations were not restored because the selected vodka.exe is {} and this launcher is build {}. \
                 Select vodka.exe and shader-replace from the same release as this launcher.",
                runtime.describe(),
                env!("VODKA_BUILD_ID"),
            )),
            Self::OtherPack => Some(
                ". Missing declarations were not restored because the shader-replace folder does not match this \
                 release's shader pack."
                    .to_owned(),
            ),
        }
    }
}

/// The declarations an earlier updater could have skipped that are missing
/// next to their shader, as plain files in a plain folder.
fn missing_promoted_sidecars(dir: &Path, sidecars: &[(&'static str, &'static [u8])]) -> Vec<(&'static str, &'static [u8])> {
    use std::io::ErrorKind;

    if !unlinked_metadata(dir).is_some_and(|m| m.is_dir()) {
        return Vec::new();
    }
    sidecars
        .iter()
        .copied()
        .filter(|&(name, _)| {
            let dest = dir.join(name);
            RELEASE_SHADERS.binary_search(&name).is_ok()
                && fs::symlink_metadata(&dest).is_err_and(|e| e.kind() == ErrorKind::NotFound)
                && unlinked_metadata(&dest.with_extension("dxil")).is_some_and(|m| m.is_file())
        })
        .collect()
}

/// The digest covers required members only. Refuse extra files (including
/// retired shaders and foreign pack markers) and linked files or folders
/// before supplying any missing declarations.
fn only_bundled_members(dir: &Path) -> bool {
    let Ok(mut entries) = fs::read_dir(dir) else { return false };
    entries.all(|entry| {
        let Ok(entry) = entry else { return false };
        let path = entry.path();
        let Some(meta) = unlinked_metadata(&path) else { return false };
        if meta.is_dir() && entry.file_name() == "nvidia-od" {
            let Ok(mut variants) = fs::read_dir(path) else { return false };
            return variants.all(|file| {
                file.is_ok_and(|file| {
                    file.path() == dir.join(SHADOW_OD)
                        && unlinked_metadata(&file.path()).is_some_and(|m| m.is_file())
                })
            });
        }
        meta.is_file() && entry.file_name().to_str().is_some_and(|name| RELEASE_SHADERS.binary_search(&name).is_ok())
    })
}

/// Restore the missing declarations only for this launcher's own runtime
/// and only into this release's pack: the folder must match `expected`
/// with the missing files taken from the launcher. Older, partial, mixed or
/// custom packs, and other runtimes, are left as they are.
fn restore_promoted_sidecars_checked(
    dir: &Path,
    sidecars: &[(&'static str, &'static [u8])],
    expected: &str,
    runtime: impl FnOnce() -> SelectedRuntime,
) -> SidecarRepair {
    use std::io::Write;

    let missing = missing_promoted_sidecars(dir, sidecars);
    if missing.is_empty() {
        return SidecarRepair::Nothing;
    }
    let runtime = runtime();
    if runtime != SelectedRuntime::Paired {
        return SidecarRepair::OtherRuntime(runtime);
    }
    if !only_bundled_members(dir) {
        return SidecarRepair::OtherPack;
    }
    let supplied = |name: &str| missing.iter().find(|(n, _)| *n == name).map(|&(_, bytes)| bytes);
    match shader_fingerprint_with(dir, &bundled_names(), supplied) {
        Ok(hash) if hash == expected => {}
        _ => return SidecarRepair::OtherPack,
    }
    let mut restored = 0;
    for (name, bytes) in missing {
        // Publish complete bytes only, without replacing a concurrently created
        // file or link. The normal audit reports any remaining omissions.
        if let Ok(mut file) = tempfile::NamedTempFile::new_in(dir)
            && file.write_all(bytes).is_ok()
            && file.persist_noclobber(dir.join(name)).is_ok()
        {
            restored += 1;
        }
    }
    SidecarRepair::Restored(restored)
}

fn restore_promoted_sidecars(config: &Config, dir: &Path) -> SidecarRepair {
    restore_promoted_sidecars_checked(dir, PROMOTED_SIDECARS, SHADER_PACK_SHA256, || SelectedRuntime::selected(config))
}

pub(crate) fn repair_bundled_promoted_sidecars(config: &Config, root: &Path) {
    let bundled = root.join("shader-replace");
    if config.paths.shader_replace.as_os_str().is_empty() || config.paths.shader_replace == bundled {
        restore_promoted_sidecars(config, &bundled);
    }
}

// Keep the existing foreign-file cleanup separate. Damaged shipped files
// need to be restored, never offered to the user as safe to delete.
pub(crate) fn check_shader_replace(config: &Config, root: &Path) -> Check {
    if !config.paths.shader_replace.as_os_str().is_empty() {
        return shaders::check_shader_replace(config, root);
    }
    let dir = root.join("shader-replace");
    let repair = restore_promoted_sidecars(config, &dir);
    let mut check = shaders::check_shader_replace(config, root);
    if !dir.is_dir() || check.fix.is_some() || dir.join(".vodka-build").is_dir() {
        return check;
    }
    if check.status != Status::Ok {
        if let Some(note) = repair.note() {
            check.detail.push_str(&note);
        }
        // Distinguish a missing pair from an orphaned declaration.
        if let Some(name) = RELEASE_SHADERS.iter().find(|name| {
            !name.ends_with(".dxil") && dir.join(name).is_file() && !dir.join(name).with_extension("dxil").is_file()
        }) {
            check.detail.push_str(&format!(" Orphaned sidecar {name}."));
        }
        return check;
    }
    let issue = match bundled_fingerprint(&dir) {
        Ok(hash) if hash == SHADER_PACK_SHA256 => {
            if let Some(retired) = SHIPPED_SHADERS.iter().find(|name| {
                RELEASE_SHADERS.binary_search(name).is_err() && dir.join(name).is_file()
            }) {
                check.status = Status::Warn;
                check.detail = format!("Retired shader file {retired} found. Restore shader-replace from the matching release.");
            }
            return check;
        }
        Ok(_) => "One or more files differ from the bundled shader pack.".to_owned(),
        Err(error) => format!("Cannot verify the bundled shader pack ({error})."),
    };
    check.status = Status::Bad;
    check.fix = None;
    check.detail = format!("{issue} Restore the entire shader-replace folder from the matching release.");
    check
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Ok,
    Warn,
    Bad,
    Info,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub id: &'static str,
    pub title: &'static str,
    pub status: Status,
    pub detail: String,
    /// Label of the button that fixes it, when it can be fixed from here.
    pub fix: Option<&'static str>,
    /// The fix asks for administrator rights (one UAC prompt).
    pub admin: bool,
    /// The fix takes effect after a restart of Windows.
    pub reboot: bool,
    /// Label of a button that opens a preview of an exact, reversible change
    /// (never part of a bulk fix). `admin` and `reboot` describe it too.
    pub review: Option<&'static str>,
    /// VODKA's earlier change is still in place and can be undone here,
    /// even when the row is OK.
    pub restore: bool,
    /// A change is configured and waits for a restart of Windows.
    pub pending_restart: bool,
    /// Key of the manual steps the System page shows for this row.
    pub guide: Option<&'static str>,
}

impl Check {
    pub(crate) fn new(
        id: &'static str,
        title: &'static str,
        status: Status,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            id,
            title,
            status,
            detail: detail.into(),
            fix: None,
            admin: false,
            reboot: false,
            review: None,
            restore: false,
            pending_restart: false,
            guide: None,
        }
    }
    pub(crate) fn fix(mut self, label: &'static str, admin: bool, reboot: bool) -> Self {
        if self.status != Status::Ok {
            self.fix = Some(label);
            self.admin = admin;
            self.reboot = reboot;
        }
        self
    }
    pub(crate) fn review(mut self, label: &'static str, admin: bool, reboot: bool) -> Self {
        if self.status != Status::Ok {
            self.review = Some(label);
            self.admin = admin;
            self.reboot = reboot;
        }
        self
    }
    pub(crate) fn guide(mut self, key: &'static str) -> Self {
        self.guide = Some(key);
        self
    }
}

/// Recommended console profile and texture detail for a card with
/// `vram_gb` GB: Series S up to 10 GB, textures two levels down up to 6 GB
/// (suggested, never forced: the Setup tab applies it on request).
pub fn recommended_preset(vram_gb: f64) -> Option<(&'static str, &'static str)> {
    if vram_gb <= 0.0 {
        None
    } else if vram_gb < 7.0 {
        Some(("series-s", "2 levels down"))
    } else if vram_gb < 11.0 {
        Some(("series-s", "default"))
    } else {
        None
    }
}

#[derive(Debug, Default)]
pub(crate) struct Facts {
    #[cfg(windows)]
    pub(crate) gpu: String,
    #[cfg(windows)]
    pub(crate) vendor: u32,
    pub(crate) vram_gb: f64,
    /// NVIDIA's driver version (e.g. 572.16), from the user-mode driver version.
    #[cfg(windows)]
    pub(crate) nvidia_driver: Option<(u32, u32)>,
    /// Hardware (non-software) adapters.
    #[cfg(windows)]
    pub(crate) adapters: usize,
    /// LUID of the card shown by PC Setup (low part, high part).
    #[cfg(windows)]
    pub(crate) luid: Option<(u32, i32)>,
    /// The card shown can make the runtime's host device. False for the
    /// fallback named when no adapter can, whose own DXR tier says nothing
    /// about the game.
    #[cfg(windows)]
    pub(crate) host_usable: bool,
    /// Live scheduling state of the card shown by PC Setup.
    #[cfg(windows)]
    pub(crate) hags: Hags,
    #[cfg(windows)]
    pub(crate) ram_gb: f64,
}

pub(crate) fn check_preset(facts: &Facts, console: &str, texture: &str) -> Option<Check> {
    let (want_console, want_texture) = recommended_preset(facts.vram_gb)?;
    let title = "Settings for your VRAM";
    let ok = console == want_console && (want_texture == "default" || texture == want_texture);
    let wanted = if want_texture == "default" {
        "Series S".to_owned()
    } else {
        "Series S and Texture Detail −2 levels (fixes textures staying black or blurry on 6 GB cards)".to_owned()
    };
    Some(if ok {
        Check::new(
            "preset",
            title,
            Status::Ok,
            format!(
                "Matches the recommendation for {:.0} GB: {wanted}.",
                facts.vram_gb
            ),
        )
    } else {
        Check::new(
            "preset",
            title,
            Status::Warn,
            format!("Recommended for {:.0} GB: {wanted}.", facts.vram_gb),
        )
        .fix("Apply recommended", false, false)
    })
}

/// Files of the game dump whose absence the title asserts on.
const GAME_FILES: &[(&str, &str)] = &[
    (
        "appdata0.rpf",
        "appdata0.rpf next to game_scarlett_master.exe",
    ),
    (
        "data/ttdb/graphics/ttdb_graphics.ttpf",
        "data/ttdb/graphics/ttdb_graphics.ttpf",
    ),
];

pub(crate) fn check_game_files(game_dir: &Path) -> Check {
    use crate::config::GAME_EXE;

    let title = "Game files";
    if game_dir.as_os_str().is_empty() {
        return Check::new(
            "gamefiles",
            title,
            Status::Info,
            "Choose the game folder in Settings → Launcher → Folders first.",
        );
    }
    check_game_executable(&game_dir.join(GAME_EXE))
}

pub(crate) fn check_game_executable(exe: &Path) -> Check {
    use std::io::Read;
    let game_dir = exe.parent().unwrap_or(Path::new(""));
    let title = "Game files";
    let name = exe.file_name().unwrap_or_default().to_string_lossy();
    // Basic DOS header sanity check only. It does not identify supported builds.
    let mut header = [0; 64];
    if fs::File::open(exe)
        .and_then(|mut f| f.read_exact(&mut header))
        .is_err()
        || !header.starts_with(b"MZ")
    {
        return Check::new(
            "gamefiles",
            title,
            Status::Bad,
            format!(
                "Could not read a valid header from {name}. Check the game folder and verify the executable."
            ),
        );
    }
    let missing: Vec<&str> = GAME_FILES
        .iter()
        .filter(|(p, _)| !game_dir.join(p).is_file())
        .map(|(_, l)| *l)
        .collect();
    if missing.is_empty() {
        Check::new(
            "gamefiles",
            title,
            Status::Ok,
            "The files the game checks at start are there.",
        )
    } else {
        Check::new(
            "gamefiles",
            title,
            Status::Bad,
            format!("Missing: {}. Re-copy your game dump.", missing.join(", ")),
        )
    }
}

// Setup can fall back to the launcher directory for unrelated checks. Having
// a root directory therefore says nothing about whether the runner is valid.
#[cfg(windows)]
pub(crate) fn setup_runner(exe: &Path) -> Result<&Path> {
    crate::config::validate_path("larpExe", exe)?;
    Ok(exe)
}

#[cfg(windows)]
pub(crate) fn cpu_check(reason: String) -> Check {
    Check::new("cpu", "CPU", Status::Bad, reason)
}

#[cfg(all(test, windows))]
mod tests_contract;

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn setup_runner_rejects_invalid_checks_and_fixes() {
        let temp = tempfile::tempdir().unwrap();
        let title = temp.path().join(crate::config::GAME_EXE);
        let launcher = temp.path().join("VODKA-Launcher.exe");
        let missing = temp.path().join("missing.exe");
        fs::write(&title, b"fixture").unwrap();
        fs::write(&launcher, b"fixture").unwrap();

        for exe in [
            title.as_path(),
            launcher.as_path(),
            missing.as_path(),
            Path::new("relative.exe"),
        ] {
            assert!(setup_runner(exe).is_err(), "{}", exe.display());
            for id in ["nvprofile", "gpupref"] {
                assert!(setup_fix(id, exe).is_err(), "{id}: {}", exe.display());
            }
        }
        // Pagefile and DXR changes only go through their reviewed preview.
        assert!(setup_fix("pagefile", &title).is_err());
        assert!(setup_fix("dxr", &title).is_err());
        assert!(matches!(setup_fix("hags", &title), Ok(SetupFix::Hags)));
        assert!(matches!(
            setup_fix("shaders", &title),
            Ok(SetupFix::Shaders)
        ));
    }

    #[test]
    fn setup_runner_allows_a_renamed_runner_beside_the_title() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(crate::config::GAME_EXE), b"fixture").unwrap();
        let runner = temp.path().join("portable.EXE");
        fs::write(&runner, b"fixture").unwrap();
        let exe = runner.as_path();
        assert_eq!(setup_runner(exe).unwrap(), exe);
        assert!(matches!(setup_fix("nvprofile", exe), Ok(SetupFix::NvProfile(p)) if p == exe));
        assert!(matches!(setup_fix("gpupref", exe), Ok(SetupFix::GpuPref(p)) if p == exe));
    }

    #[test]
    fn gpu_preference_matches_whole_fields_and_preserves_other_settings() {
        let current = "AutoHDREnable=1;GpuPreference=1;Other=ゲーム;GpuPreference=1;";
        let updated = high_performance_value(current);
        assert_eq!(updated, "GpuPreference=2;AutoHDREnable=1;Other=ゲーム;");
        assert_eq!(high_performance_value(&updated), updated);
        assert_eq!(high_performance_value(""), "GpuPreference=2;");
        for value in [updated.as_str(), "Other=1;gpupreference=2"] {
            let check = gpu_pref_check(Some(value));
            assert_eq!((check.status, check.fix), (Status::Ok, None));
        }
        for value in ["", current, "GpuPreference=20;", "OtherGpuPreference=2;"] {
            let check = gpu_pref_check(Some(value));
            assert_eq!(
                (check.status, check.fix),
                (Status::Warn, Some("Use High performance GPU"))
            );
        }
        let unreadable = gpu_pref_check(None);
        assert_eq!((unreadable.status, unreadable.fix), (Status::Info, None));
    }

    #[test]
    fn only_explicitly_disabled_hags_offers_an_admin_fix() {
        let on = hags_check(Some(2));
        assert_eq!((on.status, on.fix), (Status::Ok, None));
        let off = hags_check(Some(1));
        assert_eq!((off.status, off.fix), (Status::Warn, Some("Turn on")));
        assert!(off.admin && off.reboot);
        for mode in [None, Some(0), Some(3)] {
            let unknown = hags_check(mode);
            assert_eq!((unknown.status, unknown.fix), (Status::Info, None));
            assert!(!unknown.admin && !unknown.reboot);
        }
    }

    #[test]
    fn live_hags_state_wins_over_registry_intent() {
        for mode in [None, Some(0), Some(1), Some(2), Some(3)] {
            let on = hags_status(Hags::Enabled, mode);
            assert_eq!((on.status, on.fix), (Status::Ok, None));
            assert!(!on.admin && !on.reboot);
            let unsupported = hags_status(Hags::Unsupported, mode);
            assert_eq!((unsupported.status, unsupported.fix), (Status::Info, None));
            assert!(!unsupported.admin && !unsupported.reboot);
            assert!(unsupported.detail.contains("does not support"));

            let off = hags_status(Hags::Disabled, mode);
            assert_eq!(off.status, Status::Warn);
            if mode == Some(2) {
                assert!(off.detail.contains("restart Windows"));
                assert!(off.fix.is_none() && !off.admin && !off.reboot);
            } else {
                assert_eq!(off.fix, Some("Turn on"));
                assert!(off.admin && off.reboot);
            }

            let fallback = hags_status(Hags::Unavailable, mode);
            assert!(
                fallback
                    .detail
                    .to_ascii_lowercase()
                    .ends_with("could not be checked.")
            );
            assert_eq!(fallback.fix, (mode == Some(1)).then_some("Turn on"));
            match mode {
                Some(2) => assert_eq!(fallback.status, Status::Ok),
                Some(1) => assert_eq!(fallback.status, Status::Warn),
                _ => assert_eq!(fallback.status, Status::Info),
            }
        }
    }

    #[test]
    fn radeon_does_not_offer_nvidia_fixes() {
        let facts = Facts {
            vendor: 0x1002,
            gpu: "AMD Radeon".into(),
            vram_gb: 12.,
            ..Facts::default()
        };
        let check = check_gpu(&facts);
        assert_eq!(check.status, Status::Info);
        assert!(check.fix.is_none());
        assert!(check_driver(&facts).is_none());
    }

    #[test]
    fn nvidia_versions_come_from_the_umd_version() {
        // 32.0.15.7216
        let umd = (32u64 << 48) | (15 << 16) | 7216;
        assert_eq!(nvidia_version(umd), Some((572, 16)));
        // 32.0.16.2147 → 621.47
        assert_eq!(
            nvidia_version((32u64 << 48) | (16 << 16) | 2147),
            Some((621, 47))
        );
        assert_eq!(nvidia_version(0), None);
        assert_eq!(nvidia_version((15 << 16) | 7242), None);
        assert_eq!(nvidia_version((32u64 << 48) | (15 << 16) | 10000), None);
    }

}

#[cfg(test)]
mod shared_tests {
    use super::*;

    #[test]
    #[ignore = "requires the compiled shader pack built with the release DXC"]
    fn legacy_updater_repairs_the_release_pack_but_cannot_mask_damaged_dxil() {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shader-replace");
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir_all(dir.join("nvidia-od")).unwrap();
        let mut config = Config::default();
        config.paths.shader_replace.clear();
        let mut skipped = Vec::new();
        for name in RELEASE_SHADERS.iter().copied().chain([SHADOW_OD]) {
            if matches!(name.rsplit('.').next(), Some("dxil" | "views" | "interface")) {
                fs::copy(source.join(name), dir.join(name)).unwrap();
            } else {
                skipped.push(name);
            }
        }
        assert_eq!(skipped.len(), 16);
        assert_eq!(shaders::check_shader_replace(&config, temp.path()).status, Status::Warn);
        let paired = || SelectedRuntime::Paired;
        let repair = restore_promoted_sidecars_checked(&dir, PROMOTED_SIDECARS, SHADER_PACK_SHA256, paired);
        assert_eq!(repair, SidecarRepair::Restored(16));
        let check = check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Ok, "{}", check.detail);
        assert_eq!(bundled_fingerprint(&dir).unwrap(), SHADER_PACK_SHA256);

        for name in &skipped {
            fs::remove_file(dir.join(name)).unwrap();
        }
        let shader = dir.join("2dc364df5d3278b8.compute.dxil");
        fs::write(&shader, b"tampered").unwrap();
        let repair = restore_promoted_sidecars_checked(&dir, PROMOTED_SIDECARS, SHADER_PACK_SHA256, paired);
        assert_eq!(repair, SidecarRepair::OtherPack);
        assert!(skipped.iter().all(|name| !dir.join(name).exists()));
        assert_eq!(fs::read(shader).unwrap(), b"tampered");
        assert!(bundled_fingerprint(&dir).is_err(), "missing declarations must stay missing");
        let supplied = |name: &str| embedded(name);
        assert_ne!(shader_fingerprint_with(&dir, &bundled_names(), supplied).unwrap(), SHADER_PACK_SHA256);
    }

    const OLD_RUNTIME: &str = "88d765f72692-20261211220843";

    fn embedded(name: &str) -> Option<&'static [u8]> {
        PROMOTED_SIDECARS.iter().find(|(n, _)| *n == name).map(|&(_, bytes)| bytes)
    }

    /// A complete pack whose declarations are the launcher's own bytes, and
    /// its fingerprint (standing in for the release digest).
    fn fixture_pack(dir: &Path) -> String {
        fs::create_dir_all(dir.join("nvidia-od")).unwrap();
        for name in bundled_names() {
            let fixture = format!("fixture {name}");
            fs::write(dir.join(name), embedded(name).unwrap_or(fixture.as_bytes())).unwrap();
        }
        bundled_fingerprint(dir).unwrap()
    }

    fn remove_sidecars(dir: &Path) -> Vec<&'static str> {
        let names: Vec<_> = PROMOTED_SIDECARS.iter().map(|&(name, _)| name).collect();
        for name in &names {
            fs::remove_file(dir.join(name)).unwrap();
        }
        names
    }

    fn listing(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().is_file())
            .map(|e| (e.path(), fs::read(e.path()).unwrap()))
            .collect();
        files.sort();
        files
    }

    fn repair(dir: &Path, expected: &str, runtime: SelectedRuntime) -> SidecarRepair {
        restore_promoted_sidecars_checked(dir, PROMOTED_SIDECARS, expected, move || runtime)
    }

    #[test]
    fn migration_leaves_a_clean_current_pack_alone() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        let before = listing(&dir);
        let unasked = || -> SelectedRuntime { panic!("a complete pack never reads the runtime") };
        assert_eq!(
            restore_promoted_sidecars_checked(&dir, PROMOTED_SIDECARS, &expected, unasked),
            SidecarRepair::Nothing
        );
        assert_eq!(listing(&dir), before);
    }

    #[test]
    fn migration_restores_the_missing_16_into_a_compatible_pack() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        let removed = remove_sidecars(&dir);
        assert_eq!(removed.len(), 16);
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::Restored(16));
        for name in removed {
            assert_eq!(fs::read(dir.join(name)).unwrap(), embedded(name).unwrap());
        }
        assert_eq!(bundled_fingerprint(&dir).unwrap(), expected);
        // Only some missing: the same verification, the same result.
        fs::remove_file(dir.join("940c2635dc1312f4.compute.tsrvs")).unwrap();
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::Restored(1));
        assert_eq!(bundled_fingerprint(&dir).unwrap(), expected);
    }

    #[test]
    fn migration_leaves_an_old_v060_pack_and_runtime_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        remove_sidecars(&dir);
        // The v0.6.0 inventory: older DXIL bytes, a newer shader and its
        // interface absent, a retired shader present.
        fs::write(dir.join("2dc364df5d3278b8.compute.dxil"), b"v0.6.0 shader").unwrap();
        for name in ["0aa7934094794dbf.compute.dxil", "e4a9f58e3acfcf7b.compute.interface"] {
            if dir.join(name).is_file() {
                fs::remove_file(dir.join(name)).unwrap();
            }
        }
        fs::write(dir.join("6697dff15287e544.compute.dxil"), b"retired").unwrap();
        let before = listing(&dir);

        let old = SelectedRuntime::Unpaired(Some(OLD_RUNTIME.to_owned()));
        let skipped = repair(&dir, &expected, old.clone());
        assert_eq!(skipped, SidecarRepair::OtherRuntime(old));
        let note = skipped.note().unwrap();
        assert!(note.contains("VODKA v0.6.0") && note.contains(OLD_RUNTIME), "{note}");
        assert_eq!(listing(&dir), before);

        // Even a launcher paired with its runtime never writes into it.
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert_eq!(listing(&dir), before);
    }

    #[test]
    fn migration_rejects_extra_members_even_when_all_known_bytes_match() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        let removed = remove_sidecars(&dir);
        for name in [
            ".shader-pack-version",
            "6697dff15287e544.compute.dxil",
            "0123456789abcdef.compute.dxil",
            "nvidia-od/extra.dxil",
        ] {
            let extra = dir.join(name);
            fs::write(&extra, b"custom").unwrap();
            assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack, "{name}");
            assert!(removed.iter().all(|file| !dir.join(file).exists()));
            assert_eq!(fs::read(&extra).unwrap(), b"custom");
            fs::remove_file(extra).unwrap();
        }
    }

    #[test]
    fn migration_leaves_partial_or_mismatched_packs_untouched() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        remove_sidecars(&dir);
        // Mismatched: one unrelated member changed.
        let other = bundled_names()
            .into_iter()
            .find(|name| name.ends_with(".views"))
            .unwrap();
        fs::write(dir.join(other), b"changed").unwrap();
        let before = listing(&dir);
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert_eq!(listing(&dir), before);
        // Partial: that member missing altogether.
        fs::remove_file(dir.join(other)).unwrap();
        let before = listing(&dir);
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert_eq!(listing(&dir), before);
        // An existing declaration is never replaced, even when it differs.
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        let expected = fixture_pack(&dir);
        remove_sidecars(&dir);
        let kept = dir.join("2dc364df5d3278b8.compute.cbvs");
        fs::write(&kept, b"keep").unwrap();
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert_eq!(fs::read(&kept).unwrap(), b"keep");
        assert!(!dir.join("2dc364df5d3278b8.compute.srvs").exists());
    }

    #[test]
    fn migration_never_writes_into_a_custom_pack_or_for_an_unknown_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let custom = temp.path().join("custom");
        fixture_pack(&custom);
        remove_sidecars(&custom);
        let before = listing(&custom);
        let mut config = Config::default();
        config.paths.shader_replace = custom.clone();
        repair_bundled_promoted_sidecars(&config, temp.path());
        check_shader_replace(&config, temp.path());
        assert_eq!(listing(&custom), before);

        // The bundled folder with a runtime this launcher cannot identify.
        let bundled = temp.path().join("shader-replace");
        fixture_pack(&bundled);
        remove_sidecars(&bundled);
        let before = listing(&bundled);
        config.paths.shader_replace.clear();
        config.paths.larp_exe = temp.path().join("vodka.exe");
        repair_bundled_promoted_sidecars(&config, temp.path());
        assert_eq!(listing(&bundled), before);
        let check = check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Warn);
        assert!(check.fix.is_none());
        assert!(
            check.detail.contains("were not restored") && check.detail.contains("without a readable build ID"),
            "{}",
            check.detail
        );
        assert_eq!(listing(&bundled), before);
    }

    #[test]
    fn portable_core_offer_requires_a_different_selected_build_and_a_verified_sibling() {
        const CURRENT: &str = "926b76cb0a93-20261215054955";
        let temp = tempfile::tempdir().unwrap();
        let selected = temp.path().join("custom.exe");
        let sibling = temp.path().join("vodka.exe");
        let stamp = |file: &Path, id: &str| {
            fs::write(file, format!("MZ\0VODKA-BUILD-ID:{id};")).unwrap();
        };
        let check = || compare_cores(&selected, &sibling, CURRENT);
        assert!(check().is_none());
        fs::write(&selected, b"custom").unwrap();
        assert!(check().is_none());
        stamp(&selected, OLD_RUNTIME);
        assert!(check().unwrap().bundled.is_none());
        fs::write(&sibling, b"unreadable stamp").unwrap();
        assert!(check().unwrap().bundled.is_none());
        stamp(&sibling, OLD_RUNTIME);
        assert!(check().unwrap().bundled.is_none());
        assert!(compare_cores(&sibling, &temp.path().join("./vodka.exe"), CURRENT).unwrap().bundled.is_none());
        stamp(&sibling, CURRENT);
        let offer = check().unwrap();
        assert_eq!(offer.selected, selected);
        assert_eq!(offer.selected_build, OLD_RUNTIME);
        assert_eq!(offer.launcher_build, CURRENT);
        assert_eq!(offer.bundled.as_ref(), Some(&sibling));
        stamp(&selected, CURRENT);
        assert!(check().is_none());
    }

    #[test]
    fn selected_runtime_pairs_only_with_the_same_build() {
        let launcher = "926b76cb0a93-20261215054955";
        assert_eq!(SelectedRuntime::of(Some(launcher.to_owned()), launcher), SelectedRuntime::Paired);
        let temp = tempfile::tempdir().unwrap();
        let mut config = Config::default();
        config.paths.larp_exe = temp.path().join("selected.exe");
        fs::write(&config.paths.larp_exe, format!("MZ\0VODKA-BUILD-ID:{OLD_RUNTIME};")).unwrap();
        assert_eq!(SelectedRuntime::selected(&config), SelectedRuntime::Unpaired(Some(OLD_RUNTIME.to_owned())));
        assert_eq!(SelectedRuntime::of(None, launcher), SelectedRuntime::Unpaired(None));
        let old = SelectedRuntime::of(Some(OLD_RUNTIME.to_owned()), launcher);
        assert_eq!(old, SelectedRuntime::Unpaired(Some(OLD_RUNTIME.to_owned())));
        assert_eq!(old.describe(), format!("VODKA v0.6.0 (build {OLD_RUNTIME})"));
        let other = SelectedRuntime::of(Some("0123456789ab-20260101000000".to_owned()), launcher);
        assert_eq!(other.describe(), "build 0123456789ab-20260101000000");
    }

    #[test]
    fn virtual_members_must_be_truly_absent_and_non_empty() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let names = ["0123456789abcdef.compute.dxil", "0123456789abcdef.compute.srvs"];
        fs::write(dir.join(names[0]), b"shader").unwrap();
        fs::write(dir.join(names[1]), b"shift 7").unwrap();
        let on_disk = shader_fingerprint(dir, &names).unwrap();
        fs::remove_file(dir.join(names[1])).unwrap();
        let shift = |name: &str| (name == names[1]).then_some(b"shift 7".as_slice());
        assert_eq!(shader_fingerprint_with(dir, &names, shift).unwrap(), on_disk);
        assert!(shader_fingerprint_with(dir, &names, |_| Some(b"".as_slice())).is_err());
        assert!(shader_fingerprint(dir, &names).is_err());
        // A file on disk always wins over the supplied bytes.
        fs::write(dir.join(names[1]), b"shift 6").unwrap();
        assert_ne!(shader_fingerprint_with(dir, &names, shift).unwrap(), on_disk);
    }

    #[test]
    #[cfg_attr(windows, ignore = "requires permission to create symbolic links")]
    fn legacy_updater_never_follows_linked_pack_or_shader_paths() {
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as symlink_dir, symlink as symlink_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir, symlink_file};

        let temp = tempfile::tempdir().unwrap();
        let other = temp.path().join("other");
        let expected = fixture_pack(&other);
        remove_sidecars(&other);
        let dir = temp.path().join("shader-replace");
        symlink_dir(&other, &dir).unwrap();
        assert_eq!(repair(&dir, &expected, SelectedRuntime::Paired), SidecarRepair::Nothing);
        assert!(PROMOTED_SIDECARS.iter().all(|(name, _)| !other.join(name).exists()));

        let real = temp.path().join("real");
        let expected = fixture_pack(&real);
        remove_sidecars(&real);
        let shader = real.join("2dc364df5d3278b8.compute.dxil");
        fs::remove_file(&shader).unwrap();
        symlink_file(other.join("2dc364df5d3278b8.compute.dxil"), &shader).unwrap();
        // The linked shader's declarations are not candidates, and the pack
        // with them absent is not this release's.
        assert_eq!(repair(&real, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert!(!shader.with_extension("cbvs").exists());
        fs::remove_file(&shader).unwrap();
        fs::copy(other.join("2dc364df5d3278b8.compute.dxil"), &shader).unwrap();
        let missing = other.join("missing");
        let sidecar = shader.with_extension("cbvs");
        symlink_file(&missing, &sidecar).unwrap();
        assert_eq!(repair(&real, &expected, SelectedRuntime::Paired), SidecarRepair::OtherPack);
        assert_eq!(fs::read_link(sidecar).unwrap(), missing);
        assert!(!missing.exists());
        assert!(!shader.with_extension("srvs").exists());
    }

    #[test]
    fn fingerprint_binds_names_and_bytes_and_requires_every_member() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let names = ["0123456789abcdef.compute.dxil", "0123456789abcdef.compute.srvs"];
        fs::write(dir.join(names[0]), b"shader").unwrap();
        assert!(shader_fingerprint(dir, &names).is_err());
        fs::write(dir.join(names[1]), b"shift 7").unwrap();
        let expected = shader_fingerprint(dir, &names).unwrap();
        fs::write(dir.join(names[1]), b"shift 6").unwrap();
        assert_ne!(shader_fingerprint(dir, &names).unwrap(), expected);
        fs::write(dir.join(names[1]), b"shift 7").unwrap();
        fs::write(dir.join(names[0]), b"SHADER").unwrap();
        assert_ne!(shader_fingerprint(dir, &names).unwrap(), expected);
        fs::write(dir.join(names[0]), b"").unwrap();
        assert!(shader_fingerprint(dir, &names).is_err());
    }

    #[test]
    fn bundled_integrity_errors_never_offer_cleanup_or_restrict_custom_packs() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir_all(dir.join("nvidia-od")).unwrap();
        let mut config = Config::default();
        config.paths.shader_replace.clear();
        for name in RELEASE_SHADERS.iter().copied().chain([SHADOW_OD]) {
            fs::write(dir.join(name), b"fixture").unwrap();
        }
        let check = check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Bad);
        assert!(check.fix.is_none() && check.detail.contains("differ"));
        fs::remove_file(dir.join(SHADOW_OD)).unwrap();
        assert!(check_shader_replace(&config, temp.path()).detail.contains(SHADOW_OD));
        fs::remove_file(dir.join("2dc364df5d3278b8.compute.dxil")).unwrap();
        let check = check_shader_replace(&config, temp.path());
        assert!(check.detail.contains("Orphaned") && check.fix.is_none());
        config.paths.shader_replace = dir;
        assert_eq!(check_shader_replace(&config, temp.path()).status, Status::Ok);
    }

    #[test]
    #[ignore = "requires the compiled shader pack built with the release DXC"]
    fn bundled_shader_fingerprint() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shader-replace");
        assert_eq!(bundled_fingerprint(&dir).unwrap(), SHADER_PACK_SHA256);
    }

    #[test]
    fn presets_follow_vram() {
        assert_eq!(recommended_preset(5.9), Some(("series-s", "2 levels down")));
        assert_eq!(recommended_preset(8.0), Some(("series-s", "default")));
        assert_eq!(recommended_preset(10.0), Some(("series-s", "default")));
        assert_eq!(recommended_preset(12.0), None);
        assert_eq!(recommended_preset(0.0), None);
    }

    #[test]
    fn game_files_require_a_readable_dos_header_and_the_startup_files() {
        assert_eq!(check_game_files(Path::new("")).status, Status::Info);
        let temp = tempfile::tempdir().unwrap();
        for (relative, _) in GAME_FILES {
            let file = temp.path().join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, b"fixture").unwrap();
        }
        let exe = temp.path().join(crate::config::GAME_EXE);
        assert_eq!(check_game_files(temp.path()).status, Status::Bad);
        for invalid in [b"".as_slice(), b"MZ", &[0; 64]] {
            fs::write(&exe, invalid).unwrap();
            assert_eq!(check_game_files(temp.path()).status, Status::Bad);
        }
        let mut header = [0; 64];
        header[..2].copy_from_slice(b"MZ");
        fs::write(exe, header).unwrap();
        assert_eq!(check_game_files(temp.path()).status, Status::Ok);
        fs::remove_file(temp.path().join(GAME_FILES[0].0)).unwrap();
        let missing = check_game_files(temp.path());
        assert_eq!(missing.status, Status::Bad);
        assert!(missing.detail.contains(GAME_FILES[0].1));
    }
}
