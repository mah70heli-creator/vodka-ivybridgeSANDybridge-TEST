pub(crate) use super::pagefile::check_pagefile;
use crate::{
    config::Config,
    pcsetup::{
        Check, Facts, Status, check_game_files, check_preset, check_shader_replace, cpu_check,
        setup_runner,
    },
    process::command,
};
use anyhow::{Context, Result, bail};
use std::path::Path;
use windows::{
    Wdk::Graphics::Direct3D::{
        D3DKMT_CLOSEADAPTER, D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO,
        D3DKMT_WDDM_2_7_CAPS, D3DKMTCloseAdapter, D3DKMTOpenAdapterFromLuid,
        D3DKMTQueryAdapterInfo, KMTQAITYPE_WDDM_2_7_CAPS,
    },
    Win32::Foundation::{LUID, NTSTATUS},
};
// ---------------------------------------------------------------------------
// Small Windows readers, through the tools every Windows has (reg, tasklist).
// ---------------------------------------------------------------------------

pub(crate) fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = command(program).args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Lower-case image names of the running processes.
pub(crate) fn processes() -> Vec<String> {
    run("tasklist.exe", &["/FO", "CSV", "/NH"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix('"')?
                .split('"')
                .next()
                .map(str::to_ascii_lowercase)
        })
        .collect()
}

fn elevated_powershell_command(script: &str) -> String {
    let inner = super::profile::ps_single_quote(script);
    format!(
        "try {{ $p = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ErrorAction Stop -ArgumentList '-NoProfile','-NonInteractive','-Command',{inner} }} catch {{ exit 1223 }}; if (-not $p) {{ exit 1223 }}; exit $p.ExitCode"
    )
}

/// Runs `script` in an elevated PowerShell (one UAC prompt) and waits for it.
/// A declined prompt (Start-Process fails, no process) exits 1223
/// (ERROR_CANCELLED), not `exit $null`, which is 0.
pub(crate) fn elevated_powershell(script: &str) -> Result<()> {
    let outer = elevated_powershell_command(script);
    let status = command("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &outer,
        ])
        .status()
        .context("Starting PowerShell")?;
    if !status.success() {
        bail!("The change was not made (administrator approval canceled or failed).");
    }
    Ok(())
}

/// The adapter the runtime's host device will use, as `crates/larp-gpu`'s
/// `select_device` picks it: in DXGI's high-performance order (software
/// adapters already left out), skip adapters that cannot make its device,
/// and take the first usable discrete one, or else the first usable
/// integrated one. With none usable, the first one is shown, so the row
/// still names a card, marked unusable (`false`): no DXR query runs on it.
fn select_adapter(
    adapters: Vec<super::hardware::Adapter>,
    mut fit: impl FnMut(&super::hardware::Adapter) -> super::dxr::HostFit,
) -> Option<(super::hardware::Adapter, bool)> {
    use super::dxr::HostFit;
    let mut integrated = None;
    let mut first = None;
    for (index, card) in adapters.into_iter().enumerate() {
        match fit(&card) {
            HostFit::Discrete => return Some((card, true)),
            HostFit::Integrated if integrated.is_none() => integrated = Some(card),
            _ if index == 0 => first = Some(card),
            _ => {}
        }
    }
    integrated.map(|card| (card, true)).or(first.map(|card| (card, false)))
}

use crate::pcsetup::dxr::{Stage, TierQuery};

/// `DXGI_ERROR_UNSUPPORTED`: the device the runtime needs cannot be made.
const HOST_UNSUPPORTED: i32 = 0x887A_0004_u32 as i32;

/// The DXR tier for the row. Only a card that can make the runtime's host
/// device is queried; the fallback shown when none can reports that its
/// device is unsupported, never a tier of its own (which could pass).
fn host_tier(facts: &Facts, query: impl FnOnce(Option<(u32, i32)>) -> TierQuery) -> TierQuery {
    if facts.host_usable {
        query(facts.luid)
    } else {
        TierQuery::Failed { stage: Stage::Device, hresult: HOST_UNSUPPORTED }
    }
}

fn adapter_facts(
    adapters: Vec<super::hardware::Adapter>,
    fit: impl FnMut(&super::hardware::Adapter) -> super::dxr::HostFit,
    query: impl FnOnce(LUID) -> Hags,
) -> Facts {
    let mut facts = Facts {
        adapters: adapters.len(),
        ..Facts::default()
    };
    if let Some((card, usable)) = select_adapter(adapters, fit) {
        facts.host_usable = usable;
        facts.gpu = card.gpu;
        facts.vendor = card.vendor;
        facts.vram_gb = card.vram as f64 / (1u64 << 30) as f64;
        facts.luid = Some((card.luid.LowPart, card.luid.HighPart));
        if card.vendor == 0x10de {
            facts.nvidia_driver = card.umd.and_then(nvidia_version);
            facts.hags = query(card.luid);
        }
    }
    facts
}

#[cfg(windows)]
pub(crate) fn facts() -> Facts {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let fit = |card: &super::hardware::Adapter| super::dxr::host_fit((card.luid.LowPart, card.luid.HighPart));
    let mut facts = adapter_facts(super::hardware::adapters(), fit, live_hags);
    // SAFETY: GlobalMemoryStatusEx fills the sized memory structure.
    unsafe {
        let mut memory = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut memory).is_ok() {
            facts.ram_gb = memory.ullTotalPhys as f64 / (1u64 << 30) as f64;
        }
    }
    facts
}

/// NVIDIA's version from the user-mode driver version `a.b.c.d` (e.g.
/// 32.0.15.7216 -> 572.16): the last digit of `c` and the four of `d`.
pub(crate) fn nvidia_version(umd: u64) -> Option<(u32, u32)> {
    let c = ((umd >> 16) & 0xffff) as u32;
    let d = (umd & 0xffff) as u32;
    // Only decode a complete version whose suffix fits the five-digit scheme.
    if umd >> 48 == 0 || c % 10 == 0 || d > 9999 {
        return None;
    }
    let joined = (c % 10) * 10000 + d;
    Some((joined / 100, joined % 100))
}

/// The oldest NVIDIA driver the Setup tab is happy with.
const MIN_NVIDIA_DRIVER: (u32, u32) = (572, 16);

// ---------------------------------------------------------------------------
// Checks
// ---------------------------------------------------------------------------

#[cfg(windows)]
const GPU_PREFS_SUBKEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";

pub(crate) fn check_gpu(facts: &Facts) -> Check {
    let title = "Graphics card";
    if facts.gpu.is_empty() {
        return Check::new("gpu", title, Status::Info, "Could not be read.");
    }
    let vram = format!("{} \u{b7} {:.0} GB VRAM", facts.gpu, facts.vram_gb);
    match facts.vendor {
        0x10de => Check::new("gpu", title, Status::Ok, vram),
        0x1002 => Check::new(
            "gpu",
            title,
            Status::Info,
            format!("{vram} \u{b7} AMD Radeon (Experimental)"),
        ),
        _ => Check::new("gpu", title, Status::Warn, vram),
    }
}

pub(crate) fn check_driver(facts: &Facts) -> Option<Check> {
    let (major, minor) = facts.nvidia_driver?;
    let title = "NVIDIA driver";
    let detail = format!("Version {major}.{minor:02}.");
    Some(if (major, minor) >= MIN_NVIDIA_DRIVER {
        Check::new("driver", title, Status::Ok, detail)
    } else {
        Check::new(
            "driver",
            title,
            Status::Warn,
            format!("{detail} Older than {}.{:02}: update for DLSS 4 / Frame Generation and fewer driver resets.", MIN_NVIDIA_DRIVER.0, MIN_NVIDIA_DRIVER.1),
        )
        .fix("Get the latest driver", false, false)
    })
}

pub(crate) fn check_nvprofile(facts: &Facts, exe: &Path, root: &Path) -> Option<Check> {
    if facts.vendor != 0x10de {
        return None;
    }
    let result = crate::instance::probe(exe.parent()?, || {
        command(exe).current_dir(root).arg("nvprofile").status().ok()?.code()
    });
    Some(match result {
        Err(error) if error.is::<crate::instance::InstallBusy>() => Check::new(
            "nvprofile", "NVIDIA shader cache profile", Status::Info,
            "Check pending. Recheck when the installation is no longer in use.",
        ),
        other => nvprofile_check(other.ok().flatten()),
    })
}

pub(crate) fn nvprofile_check(code: Option<i32>) -> Check {
    let title = "NVIDIA shader cache profile";
    match code {
        Some(0) => Check::new("nvprofile", title, Status::Ok, "The driver's shader heap is raised for vodka.exe (fewer 0x887A0005 device resets)."),
        Some(2) => Check::new("nvprofile", title, Status::Warn, "The driver's shader heap is at its default 512 MB: 8 GB cards can hit 0x887A0005 device resets.")
            .fix("Apply NVIDIA profile", true, false),
        _ => Check::new("nvprofile", title, Status::Info, "Could not be checked."),
    }
}

// Registry value names are full executable paths. Let Windows match them
// case-insensitively without a round trip through the console code page.
#[cfg(windows)]
pub(crate) fn gpu_pref_value(exe: &Path) -> Result<String> {
    use windows::Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
    };
    use windows::core::HSTRING;

    let key = HSTRING::from(GPU_PREFS_SUBKEY);
    let name = HSTRING::from(exe.as_os_str());
    let mut size = 0u32;
    // SAFETY: both names are NUL-terminated. No data buffer on the size query.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(String::new());
    }
    status.ok()?;
    // Allow room for Windows to terminate a stored string missing its final NUL.
    let mut data = vec![0u16; (size as usize).div_ceil(2) + 1];
    size = u32::try_from(std::mem::size_of_val(data.as_slice()))?;
    // SAFETY: size is the writable byte capacity of the UTF-16 buffer.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(data.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .ok()?;
    }
    data.truncate(size as usize / 2);
    Ok(String::from_utf16(&data)?.trim_end_matches('\0').to_owned())
}

pub(crate) fn gpu_preference(field: &str) -> Option<&str> {
    let (key, value) = field.split_once('=')?;
    key.trim()
        .eq_ignore_ascii_case("GpuPreference")
        .then(|| value.trim())
}

// The same REG_SZ can contain other graphics settings for this executable.
#[cfg(any(windows, test))]
pub(crate) fn high_performance_value(current: &str) -> String {
    let mut value = String::from("GpuPreference=2;");
    for field in current.split(';') {
        if !field.trim().is_empty() && gpu_preference(field).is_none() {
            value.push_str(field);
            value.push(';');
        }
    }
    value
}

#[cfg(windows)]
pub(crate) fn set_gpu_pref_high(exe: &Path) -> Result<()> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RegSetKeyValueW};
    use windows::core::HSTRING;

    let value = high_performance_value(&gpu_pref_value(exe)?);
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let size = u32::try_from(std::mem::size_of_val(data.as_slice()))?;
    // SAFETY: names and REG_SZ are NUL-terminated, and size includes the terminator.
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(GPU_PREFS_SUBKEY),
            &HSTRING::from(exe.as_os_str()),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            size,
        )
        .ok()?;
    }
    Ok(())
}

pub(crate) fn check_gpu_preference(facts: &Facts, exe: &Path) -> Option<Check> {
    if facts.adapters < 2 {
        return None;
    }
    Some(gpu_pref_check(gpu_pref_value(exe).as_deref().ok()))
}

pub(crate) fn gpu_pref_check(value: Option<&str>) -> Check {
    let title = "GPU used by vodka.exe";
    let Some(value) = value else {
        return Check::new("gpupref", title, Status::Info, "Could not be checked.");
    };
    if value.split(';').find_map(gpu_preference) == Some("2") {
        Check::new("gpupref", title, Status::Ok, "Set to High performance.")
    } else {
        Check::new(
            "gpupref",
            title,
            Status::Warn,
            "This PC has more than one GPU. Windows may run the game on the integrated one (very slow, or 0xC0000409 crashes).",
        )
        .fix("Use High performance GPU", false, false)
    }
}

#[cfg(windows)]
pub(crate) fn hw_sch_mode() -> Option<u32> {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::w;

    let mut data = 0u32;
    let mut size = std::mem::size_of_val(&data) as u32;
    // SAFETY: the requested type and the buffer are both one DWORD.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers"),
            w!("HwSchMode"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    };
    (status.is_ok() && size == 4).then_some(data)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Hags {
    #[default]
    Unavailable,
    Unsupported,
    Disabled,
    Enabled,
}

fn live_hags(luid: LUID) -> Hags {
    // SAFETY: each synchronous call borrows a correctly sized structure. The caps
    // buffer stays alive until the query returns and the handle belongs to this call.
    query_hags(
        luid,
        |open| unsafe { D3DKMTOpenAdapterFromLuid(open) },
        |query| unsafe { D3DKMTQueryAdapterInfo(query) },
        |close| unsafe { D3DKMTCloseAdapter(close) },
    )
}

fn query_hags(
    luid: LUID,
    open: impl FnOnce(&mut D3DKMT_OPENADAPTERFROMLUID) -> NTSTATUS,
    query: impl FnOnce(&mut D3DKMT_QUERYADAPTERINFO) -> NTSTATUS,
    close: impl FnOnce(&D3DKMT_CLOSEADAPTER) -> NTSTATUS,
) -> Hags {
    let mut adapter = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: luid,
        hAdapter: 0,
    };
    if open(&mut adapter).is_err() {
        return Hags::Unavailable;
    }
    let mut caps = D3DKMT_WDDM_2_7_CAPS::default();
    let status = query(&mut D3DKMT_QUERYADAPTERINFO {
        hAdapter: adapter.hAdapter,
        Type: KMTQAITYPE_WDDM_2_7_CAPS,
        pPrivateDriverData: (&raw mut caps).cast(),
        PrivateDriverDataSize: std::mem::size_of_val(&caps) as u32,
    });
    let _ = close(&D3DKMT_CLOSEADAPTER {
        hAdapter: adapter.hAdapter,
    });
    if status.is_err() {
        return Hags::Unavailable;
    }
    // SAFETY: Value views the initialized WDDM 2.7 bitfield as a DWORD.
    let value = unsafe { caps.Anonymous.Value };
    match value & 0b11 {
        0b11 => Hags::Enabled,  // HwSchSupported and HwSchEnabled
        0b01 => Hags::Disabled, // HwSchSupported only
        _ => Hags::Unsupported,
    }
}

pub(crate) fn check_hags(facts: &Facts) -> Option<Check> {
    (facts.vendor == 0x10de).then(|| hags_status(facts.hags, hw_sch_mode()))
}

const HAGS_TITLE: &str = "Hardware-accelerated GPU scheduling";

pub(crate) fn hags_status(live: Hags, mode: Option<u32>) -> Check {
    let title = HAGS_TITLE;
    match (live, mode) {
        (Hags::Enabled, _) => Check::new(
            "hags",
            title,
            Status::Ok,
            "On (needed for DLSS Frame Generation).",
        ),
        (Hags::Unsupported, _) => Check::new(
            "hags",
            title,
            Status::Info,
            "The graphics card shown here does not support hardware scheduling.",
        ),
        (Hags::Disabled, Some(2)) => Check::new(
            "hags",
            title,
            Status::Warn,
            "Enabled in Windows settings but still inactive on this card. You may need to restart Windows.",
        ),
        (Hags::Disabled, _) => Check::new(
            "hags",
            title,
            Status::Warn,
            "Off: DLSS Frame Generation cannot run without it.",
        )
        .fix("Turn on", true, true),
        (Hags::Unavailable, mode) => hags_check(mode),
    }
}

pub(crate) fn hags_check(mode: Option<u32>) -> Check {
    let title = HAGS_TITLE;
    match mode {
        Some(2) => Check::new(
            "hags",
            title,
            Status::Ok,
            "Enabled in Windows settings. The current state could not be checked.",
        ),
        Some(1) => Check::new(
            "hags",
            title,
            Status::Warn,
            "Disabled in Windows settings. The current state could not be checked.",
        )
        .fix("Turn on", true, true),
        // A missing override, an unknown mode or a failed read cannot establish Off (#269).
        _ => Check::new("hags", title, Status::Info, "Could not be checked."),
    }
}

/// Programs that remap controllers (and can swap or double buttons) and
/// overlays that hook the game's presentation.
const REMAPPERS: &[(&str, &str)] = &[
    ("ds4windows.exe", "DS4Windows"),
    ("dsx.exe", "DSX"),
    ("rewasd.exe", "reWASD"),
    ("rewasdengine.exe", "reWASD"),
    ("x360ce.exe", "x360ce"),
    ("joytokey.exe", "JoyToKey"),
    ("antimicrox.exe", "AntiMicroX"),
];
const OVERLAYS: &[(&str, &str)] = &[
    ("rtss.exe", "RivaTuner Statistics Server"),
    ("msiafterburner.exe", "MSI Afterburner"),
];

pub(crate) fn running(list: &[(&str, &'static str)], procs: &[String]) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = list
        .iter()
        .filter(|(exe, _)| procs.iter().any(|p| p == exe))
        .map(|(_, n)| *n)
        .collect();
    found.dedup();
    found
}

pub(crate) fn check_controllers(procs: &[String]) -> Check {
    let title = "Controller remappers";
    let found = running(REMAPPERS, procs);
    if found.is_empty() {
        Check::new(
            "remappers",
            title,
            Status::Ok,
            "None running. If buttons still feel swapped, turn off Steam Input for VODKA (when added to Steam) and the controller's own remap app (e.g. SCUF).",
        )
    } else {
        Check::new(
            "remappers",
            title,
            Status::Warn,
            format!(
                "{} running: it can swap triggers and bumpers or send each button twice. Close it while playing (VODKA reads Xbox, PlayStation and most pads directly).",
                found.join(", ")
            ),
        )
    }
}

pub(crate) fn check_overlays(procs: &[String]) -> Option<Check> {
    let found = running(OVERLAYS, procs);
    (!found.is_empty()).then(|| {
        Check::new(
            "overlays",
            "Overlays",
            Status::Warn,
            format!("{} running: its overlay can crash Frame Generation or cost frames. Close it if you have problems.", found.join(", ")),
        )
    })
}

#[cfg(windows)]
pub(crate) fn free_gb(path: &Path) -> Option<f64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{Win32::Storage::FileSystem::GetDiskFreeSpaceExW, core::PCWSTR};

    let dir = path.ancestors().find(|p| p.is_dir())?;
    let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
    // GetDiskFreeSpaceExW requires a trailing separator for UNC shares.
    if !wide.ends_with(&[b'\\' as u16]) && !wide.ends_with(&[b'/' as u16]) {
        wide.push(b'\\' as u16);
    }
    wide.push(0);
    let mut free_bytes = 0u64;
    // SAFETY: `wide` is NUL-terminated UTF-16 and `free_bytes` is a valid out pointer.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_bytes), None, None) }.ok()?;
    Some(free_bytes as f64 / (1u64 << 30) as f64)
}

pub(crate) fn check_memory(facts: &Facts, cache_dir: &Path) -> Check {
    let title = "Memory and disk";
    let mut notes = Vec::new();
    let mut status = Status::Ok;
    if facts.ram_gb > 0.0 {
        if facts.ram_gb < 15.0 {
            status = Status::Warn;
            notes.push(format!("{:.0} GB RAM: 16 GB or more is needed; keep the pagefile System Managed and close other apps.", facts.ram_gb));
        } else {
            notes.push(format!("{:.0} GB RAM.", facts.ram_gb));
        }
    }
    if let Some(free) = (!cache_dir.as_os_str().is_empty())
        .then(|| free_gb(cache_dir))
        .flatten()
    {
        if free < 20.0 {
            status = Status::Warn;
            notes.push(format!(
                "Only {free:.0} GB free on the shader cache drive: keep at least 20 GB free."
            ));
        } else {
            notes.push(format!("{free:.0} GB free on the shader cache drive."));
        }
    }
    Check::new("memory", title, status, notes.join(" "))
}

/// DXR readiness of the card shown here, with the runner's NVIDIA driver
/// profile where there is one. Read-only: nothing is created beyond one
/// D3D12 device for the feature query, and no driver setting is written.
pub(crate) fn check_dxr(facts: &Facts, exe: Option<&Path>) -> Option<Check> {
    use crate::pcsetup::dxr::{Drs, RtMode, classify, dxr_check, repair_plan};
    if facts.gpu.is_empty() {
        return None;
    }
    let tier = host_tier(facts, super::dxr::query_tier);
    let text = exe.and_then(Path::to_str);
    let drs = match (facts.vendor, exe) {
        (0x10de, Some(exe)) => super::dxr::read(exe),
        _ => Drs::NotApplicable,
    };
    // The mode the game is actually started with, not the stored setting.
    let dxr = classify(RtMode::from_config(crate::process::LAUNCH_RT), tier, &drs);
    let stamped = || exe.is_some_and(super::review::vodka_runner);
    // An unreadable restore point, or one another runner still needs,
    // blocks a new repair here as it would in the helper.
    let backup = super::dxr::load_backup();
    let free = match (&backup, text) {
        (Ok(None), _) => true,
        (Ok(Some(old)), Some(t)) => {
            !old.outstanding(|other| if other.eq_ignore_ascii_case(t) { drs.clone() } else { super::dxr::read(Path::new(other)) })
        }
        _ => false,
    };
    let repair = text.is_some_and(|t| repair_plan(t, &drs).is_ok()) && stamped() && free;
    let restore = text.is_some_and(|t| backup.as_ref().ok().and_then(Option::as_ref).is_some_and(|b| b.restorable(t, &drs)));
    let app = exe
        .and_then(Path::file_name)
        .map_or_else(|| "vodka.exe".into(), |n| n.to_string_lossy().into_owned());
    Some(dxr_check(&dxr, &facts.gpu, &app, &drs, repair, restore))
}

/// Every check, for the launcher's config and the settings it read.
pub(crate) fn run_checks(config: &Config, root: &Path, console: &str, texture: &str) -> Vec<Check> {
    let facts = facts();
    let procs = processes();
    let mut checks = vec![check_gpu(&facts)];
    checks.extend(check_driver(&facts));
    checks.extend(check_dxr(&facts, setup_runner(&config.paths.larp_exe).ok()));
    checks.extend(check_preset(&facts, console, texture));
    checks.push(check_pagefile());
    if let Ok(exe) = setup_runner(&config.paths.larp_exe) {
        if let Some(reason) = crate::cpu::incompatibility(exe) {
            checks.push(cpu_check(reason));
        } else {
            checks.extend(check_nvprofile(&facts, exe, root));
        }
        checks.extend(check_gpu_preference(&facts, exe));
    }
    checks.extend(check_hags(&facts));
    checks.push(check_game_files(&config.paths.game_dir));
    checks.push(check_shader_replace(config, root));
    checks.push(check_controllers(&procs));
    checks.extend(check_overlays(&procs));
    checks.push(check_memory(&facts, &config.paths.cache_dir));
    checks
}

pub(crate) enum SetupFix<'a> {
    Hags,
    NvProfile(&'a Path),
    GpuPref(&'a Path),
    Shaders,
}

// An explicit fix can arrive independently of the last automatic check.
pub(crate) fn setup_fix<'a>(id: &str, exe: &'a Path) -> Result<SetupFix<'a>> {
    match id {
        // Only through its reviewed preview (pc_setup_preview / pc_setup_apply).
        "pagefile" | "dxr" => bail!("Review this change in System first."),
        "hags" => Ok(SetupFix::Hags),
        "nvprofile" => Ok(SetupFix::NvProfile(setup_runner(exe)?)),
        "gpupref" => Ok(SetupFix::GpuPref(setup_runner(exe)?)),
        "shaders" => Ok(SetupFix::Shaders),
        other => bail!("Nothing to apply for {other}"),
    }
}

/// Applies the system fix of check `id` (the preset is the frontend's).
pub(crate) fn apply(id: &str, config: &Config, root: &Path) -> Result<String> {
    let _installation = crate::instance::lock_setup(id, root, config)?;
    match setup_fix(id, &config.paths.larp_exe)? {
        SetupFix::Hags => {
            elevated_powershell(
                "Set-ItemProperty -Path 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers' -Name HwSchMode -Type DWord -Value 2",
            )?;
            Ok(
                "Hardware-accelerated GPU scheduling turned on. Restart Windows to apply it."
                    .into(),
            )
        }
        SetupFix::NvProfile(exe) => {
            if let Some(reason) = crate::cpu::incompatibility(exe) {
                bail!(reason);
            }
            if crate::process::run_nvprofile_elevated(exe, root) {
                Ok("NVIDIA shader cache profile applied.".into())
            } else {
                bail!(
                    "The NVIDIA profile was not applied (administrator approval canceled or failed)."
                )
            }
        }
        SetupFix::GpuPref(exe) => {
            set_gpu_pref_high(exe).context("Windows refused the GPU preference.")?;
            Ok("vodka.exe now runs on the High performance GPU.".into())
        }
        SetupFix::Shaders => crate::pcsetup::shaders::clean_shaders(config, root),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_nvidia_profile_check_stays_visible_without_running_the_core() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let _guard = crate::instance::lock_install(root).unwrap();
        let facts = Facts { vendor: 0x10de, ..Default::default() };
        let check = check_nvprofile(&facts, &root.join("absent.exe"), root).unwrap();
        assert_eq!(check.id, "nvprofile");
        assert_eq!(check.status, Status::Info);
        assert!(check.detail.contains("Recheck"));
        assert!(check.fix.is_none());
    }

    #[test]
    fn setup_queries_only_the_displayed_nvidia_card_even_without_a_driver_version() {
        let card = |id, vendor, umd| super::super::hardware::Adapter {
            luid: LUID {
                LowPart: id,
                HighPart: -1,
            },
            gpu: format!("Card {id}"),
            vendor,
            vram: 8 << 30,
            umd,
        };
        let second = || card(2, 0x10de, Some((32u64 << 48) | (15 << 16) | 7242));
        let discrete = |_: &super::super::hardware::Adapter| super::super::dxr::HostFit::Discrete;
        let facts = adapter_facts(vec![card(1, 0x10de, None), second()], discrete, |luid| {
            assert_eq!((luid.LowPart, luid.HighPart), (1, -1));
            Hags::Disabled
        });
        assert_eq!(facts.adapters, 2);
        assert_eq!(facts.gpu, "Card 1");
        assert_eq!(facts.nvidia_driver, None);
        assert_eq!(facts.hags, Hags::Disabled);

        let facts = adapter_facts(vec![second(), card(3, 0x8086, None)], discrete, |luid| {
            assert_eq!(luid.LowPart, 2);
            Hags::Unavailable
        });
        assert_eq!(facts.nvidia_driver, Some((572, 42)));
        assert_eq!(facts.hags, Hags::Unavailable);
        for cards in [vec![], vec![card(3, 0x1002, None), second()]] {
            let facts = adapter_facts(cards, discrete, |_| panic!("unexpected live query"));
            assert!(check_hags(&facts).is_none());
        }
    }

    #[test]
    fn setup_shows_the_adapter_the_runtime_host_device_selects() {
        use super::super::dxr::HostFit::{self, Discrete, Integrated, Unusable};
        let card = |id: u32, vendor| super::super::hardware::Adapter {
            luid: LUID { LowPart: id, HighPart: 0 },
            gpu: format!("Card {id}"),
            vendor,
            vram: 8 << 30,
            umd: Some((32u64 << 48) | (15 << 16) | 7242),
        };
        let fits = |table: &'static [(u32, HostFit)]| {
            move |c: &super::super::hardware::Adapter| table.iter().find(|(id, _)| *id == c.luid.LowPart).unwrap().1
        };
        let pick = |cards, table| adapter_facts(cards, fits(table), |_| Hags::Enabled);
        // Hybrid laptop with the integrated GPU listed first: the discrete one.
        let hybrid = pick(vec![card(1, 0x8086), card(2, 0x10de)], &[(1, Integrated), (2, Discrete)]);
        assert_eq!((hybrid.gpu.as_str(), hybrid.vendor, hybrid.luid), ("Card 2", 0x10de, Some((2, 0))));
        assert_eq!((hybrid.adapters, hybrid.hags, hybrid.nvidia_driver), (2, Hags::Enabled, Some((572, 42))));
        // The first adapter cannot make the host device: skipped.
        let failed = pick(vec![card(1, 0x10de), card(2, 0x1002)], &[(1, Unusable), (2, Discrete)]);
        assert_eq!((failed.gpu.as_str(), failed.vendor), ("Card 2", 0x1002));
        // Only integrated GPUs work: the first usable one.
        let uma = pick(vec![card(1, 0x10de), card(2, 0x8086), card(3, 0x1002)], &[(1, Unusable), (2, Integrated), (3, Integrated)]);
        assert_eq!(uma.gpu, "Card 2");
        // DXGI's order decides between discrete GPUs, and probing stops there.
        let mut probed = Vec::new();
        let first = adapter_facts(
            vec![card(1, 0x1002), card(2, 0x10de)],
            |c: &super::super::hardware::Adapter| {
                probed.push(c.luid.LowPart);
                Discrete
            },
            |_| Hags::Enabled,
        );
        assert_eq!((first.gpu.as_str(), probed), ("Card 1", vec![1]));
        // Nothing usable: the first card is still named, marked unusable.
        let none = pick(vec![card(1, 0x10de), card(2, 0x8086)], &[(1, Unusable), (2, Unusable)]);
        assert_eq!((none.gpu.as_str(), none.luid, none.host_usable), ("Card 1", Some((1, 0)), false));
        for usable in [&hybrid, &failed, &uma, &first] {
            assert!(usable.host_usable, "{}", usable.gpu);
        }
        assert!(!pick(vec![], &[]).host_usable);
        assert!(pick(vec![], &[]).gpu.is_empty());
    }

    #[test]
    fn an_unusable_fallback_adapter_is_never_queried_for_dxr() {
        use crate::pcsetup::dxr::{Drs, DxrKind, RtMode, classify};
        let facts = |host_usable| Facts {
            gpu: "Card 1".into(),
            vendor: 0x10de,
            luid: Some((1, 0)),
            host_usable,
            ..Facts::default()
        };
        // The fallback's own device could pass; it is not asked.
        let fallback = host_tier(&facts(false), |_| panic!("DXR query on an unusable fallback adapter"));
        assert_eq!(fallback, TierQuery::Failed { stage: Stage::Device, hresult: 0x887A_0004_u32 as i32 });
        let dxr = classify(RtMode::Hardware, fallback, &Drs::NotApplicable);
        assert_eq!((dxr.kind, dxr.tier), (DxrKind::QueryFailed, None));
        // A default (unknown) card fails closed the same way.
        assert_eq!(host_tier(&Facts::default(), |_| TierQuery::Tier(11)), fallback);
        // The selected usable card is queried by its own LUID.
        let usable = host_tier(&facts(true), |luid| {
            assert_eq!(luid, Some((1, 0)));
            TierQuery::Tier(11)
        });
        assert_eq!(classify(RtMode::Hardware, usable, &Drs::NotApplicable).kind, DxrKind::Supported);
    }

    #[test]
    fn failed_hags_open_never_queries_or_closes() {
        let state = query_hags(
            LUID::default(),
            |_| NTSTATUS(-1),
            |_| panic!("query after failed open"),
            |_| panic!("close after failed open"),
        );
        assert_eq!(state, Hags::Unavailable);
    }

    #[test]
    fn wddm_caps_and_query_failures_close_the_opened_adapter() {
        for (bits, expected) in [
            (None, Hags::Unavailable),
            (Some(0b00), Hags::Unsupported),
            (Some(0b10), Hags::Unsupported),
            (Some(0b01), Hags::Disabled),
            (Some(0b11), Hags::Enabled),
            (Some(0b111), Hags::Enabled),
            (Some(0b101), Hags::Disabled),
        ] {
            let mut closed = false;
            let state = query_hags(
                LUID {
                    LowPart: 5,
                    HighPart: -1,
                },
                |open| {
                    assert_eq!(
                        (open.AdapterLuid.LowPart, open.AdapterLuid.HighPart),
                        (5, -1)
                    );
                    open.hAdapter = 7;
                    NTSTATUS(0)
                },
                |query| {
                    assert_eq!(query.hAdapter, 7);
                    assert_eq!(query.Type, KMTQAITYPE_WDDM_2_7_CAPS);
                    assert_eq!(
                        query.PrivateDriverDataSize as usize,
                        std::mem::size_of::<D3DKMT_WDDM_2_7_CAPS>()
                    );
                    let Some(bits) = bits else {
                        return NTSTATUS(-1);
                    };
                    // SAFETY: query_hags supplies a live, aligned caps buffer of the size above.
                    unsafe {
                        (*query.pPrivateDriverData.cast::<D3DKMT_WDDM_2_7_CAPS>())
                            .Anonymous
                            .Value = bits;
                    }
                    NTSTATUS(0)
                },
                |close| {
                    assert_eq!(close.hAdapter, 7);
                    closed = true;
                    NTSTATUS(0)
                },
            );
            assert!(closed);
            assert_eq!(state, expected);
        }
    }

    #[test]
    fn free_gb_handles_verbatim_paths_missing_leaf_dirs_and_rejects_shell_metachars() {
        let dir = tempfile::tempdir().unwrap();
        let nested_missing = dir.path().join("uncreated").join("cache");
        assert!(free_gb(&nested_missing).is_some_and(|gb| gb >= 0.0));

        let verbatim = dir.path().canonicalize().unwrap();
        assert!(verbatim.to_string_lossy().starts_with(r"\\?\"));
        assert!(free_gb(&verbatim).is_some_and(|gb| gb >= 0.0));

        // Crafted relative path containing quotes/PowerShell syntax must never execute anything.
        assert_eq!(free_gb(Path::new("C'); Start-Process calc; #")), None);
        assert_eq!(free_gb(Path::new("")), None);
    }

    #[test]
    fn elevated_powershell_quotes_unicode_single_quotes() {
        let outer = elevated_powershell_command("Write-Host 'a' \u{2019}b");
        assert!(outer.contains("''a''"), "{outer}");
        assert!(outer.contains("\u{2019}\u{2019}b"), "{outer}");
    }
}
