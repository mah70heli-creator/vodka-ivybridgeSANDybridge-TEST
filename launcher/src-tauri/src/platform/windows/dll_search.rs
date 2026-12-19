//! Keeps DLLs beside the launcher out of its process.
//!
//! The launcher often sits in a folder that also holds game mods: language
//! patches, mod hosts and unlockers ship as `winmm.dll`, `dxgi.dll`,
//! `d3d12.dll` or `version.dll` proxies. Windows looks in the executable's
//! folder first, so the launcher would load them and crash. All its imports
//! are Windows DLLs, so it needs System32 alone.
//!
//! build.rs covers the static imports, which load before `main`.
//! [`restrict`] covers later loads by name, including those made by Direct3D,
//! WebView2 and graphics drivers in this process. Loads by full path still
//! work. Both limits are per process, so the game keeps the normal search and
//! its mods.

use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};

/// Call first in `main`, before anything can load a DLL or start a thread.
pub(crate) fn restrict() {
    // SAFETY: documented process-local flag; unlike SetDllDirectoryW, this is
    // not inherited by child processes, so vodka.exe keeps normal mod search.
    // If it fails, the launcher still runs with the import protection.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::process::CommandExt, path::PathBuf, process::Command};
    use windows::{
        Win32::{
            Foundation::HMODULE,
            System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, LoadLibraryW},
        },
        core::HSTRING,
    };

    /// Windows DLLs that mods replace. None is on the KnownDLLs list.
    const PROXIES: [&str; 5] = ["winmm.dll", "dxgi.dll", "d3d12.dll", "version.dll", "dinput8.dll"];
    const PROBE: &str = "platform::windows::dll_search::tests::probe_beside_proxies";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn module_path(module: HMODULE) -> PathBuf {
        let mut buffer = [0; 1024];
        // SAFETY: the buffer is live and its length is passed with it.
        let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
        PathBuf::from(String::from_utf16_lossy(&buffer[..length]))
    }

    /// `DependentLoadFlags` of this executable's PE load configuration.
    fn dependent_load_flags() -> u16 {
        // SAFETY: the loader mapped and checked this module's headers, and the
        // MSVC runtime always emits a load configuration with this field.
        unsafe {
            let base = GetModuleHandleW(None).unwrap().0.cast::<u8>();
            let u32_at = |offset: usize| base.add(offset).cast::<u32>().read_unaligned() as usize;
            let optional_header = u32_at(0x3c) + 24;
            let load_config = u32_at(optional_header + 112 + 10 * 8);
            assert_ne!(load_config, 0);
            assert!(u32_at(load_config) >= 80);
            base.add(load_config + 78).cast::<u16>().read_unaligned()
        }
    }

    #[test]
    #[cfg(target_env = "msvc")]
    fn the_linker_limits_static_imports_to_system32() {
        assert_eq!(u32::from(dependent_load_flags()), LOAD_LIBRARY_SEARCH_SYSTEM32.0);
    }

    #[test]
    fn main_restricts_the_search_before_anything_else() {
        let source = include_str!("../../main.rs");
        let body = source.split_once("\nfn main() {").unwrap().1;
        let first: String = body.lines().filter(|line| !line.trim_start().starts_with("//")).take(3).collect();
        assert_eq!(first.split_whitespace().collect::<String>(), "#[cfg(windows)]platform::dll_search::restrict();");
    }

    /// Runs a copy of this executable from a folder of unloadable proxies.
    /// Choosing any of them fails the load, or stops the copy from starting.
    #[test]
    #[cfg(target_env = "msvc")]
    fn proxies_beside_the_launcher_are_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let exe = temp.path().join("probe.exe");
        let this = std::env::current_exe().unwrap();
        if fs::hard_link(&this, &exe).is_err() {
            fs::copy(&this, &exe).unwrap();
        }
        for name in PROXIES {
            fs::write(temp.path().join(name), b"not a Windows library").unwrap();
        }
        let output = Command::new(&exe)
            .args(["--exact", PROBE, "--ignored", "--nocapture"])
            .current_dir(temp.path())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{}\n{text}{}", output.status,
            String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    #[ignore = "run by proxies_beside_the_launcher_are_ignored"]
    fn probe_beside_proxies() {
        restrict();
        // SAFETY: a null buffer is never passed; no library is unloaded here.
        let system = unsafe {
            let mut buffer = [0; 260];
            let length = windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut buffer)) as usize;
            PathBuf::from(String::from_utf16_lossy(&buffer[..length]))
        };
        for name in PROXIES {
            // SAFETY: loads a Windows DLL by name, as Direct3D and drivers do.
            let module = unsafe { LoadLibraryW(&HSTRING::from(name)) }.unwrap_or_else(|error| panic!("{name}: {error}"));
            let path = module_path(module);
            assert!(path.parent().unwrap().as_os_str().eq_ignore_ascii_case(&system), "{}", path.display());
        }
    }
}
