//! D3D12 direct ABI from larpcity/larp#3157 (31cad6e), by @Git-Uzair
//! and @morphberry, for @clshortfuse's openNR compatibility builds.
use super::{Calls, Compatibility, OUT_OF_DATE, Parameters, UNVERIFIED, UPDATE, caller, succeeded};
use crate::dlss::{NGX_VERSION_API, Ngx, Params, export};
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows::core::Interface;
use windows_sys::Win32::Foundation::FreeLibrary;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameW, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};

type Init = unsafe extern "C" fn(u64, *const u16, *mut c_void, u32, *mut Params) -> u32;
type Shutdown = unsafe extern "C" fn(*mut c_void) -> u32;
const APP_ID: u64 = 0x2448_0451;

struct Library(usize);
impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: our one reference from LoadLibraryExW.
        unsafe { FreeLibrary(self.0 as _) };
    }
}

pub(in crate::dlss::nr) struct Session {
    shutdown: Shutdown,
    device: ID3D12Device,
    // Fields drop in declaration order, after Shutdown1. Keep the module
    // loaded through map destruction and restoration of its imports.
    _caps: Parameters,
    _imports: caller::Imports,
    _library: Library,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _held = crate::dlss::lock();
        // SAFETY: successful Init_Ext on this device, after the last feature
        // and every in-flight reference to this session have been retired.
        let result = caller::scoped(|| unsafe { (self.shutdown)(self.device.as_raw()) });
        if !succeeded(result) {
            tracing::warn!(result, "DLSS neural rendering: openNR shutdown failed");
        }
    }
}

impl Session {
    pub(super) fn open(
        compat: &Compatibility,
        device: &ID3D12Device,
        ngx: &Ngx,
    ) -> Result<(Calls, Self), String> {
        // A toggle can open a later session. Never force a direct init if
        // the fresh NGX map now asks for a driver update.
        let caps = Parameters::new(ngx)?;
        if caps.probe().needs_update() {
            return Err(UPDATE.into());
        }
        let path: Vec<_> = compat
            .path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        compat.copy.recheck(&compat.path)?;
        // SAFETY: absolute path to the still-pinned, hash-verified DLL. Its
        // dependencies are system libraries. Do not search its directory,
        // the current directory, PATH or the executable's directory.
        let module = unsafe {
            LoadLibraryExW(
                path.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            tracing::warn!(error = %std::io::Error::last_os_error(), "DLSS neural rendering: openNR load failed");
            return Err("Cannot load openNR. Check Get Runtimes".into());
        }
        let library = Library(module as usize);
        let mut loaded = vec![0u16; 32768];
        // SAFETY: the returned module is live and the buffer is writable.
        let n = unsafe { GetModuleFileNameW(module, loaded.as_mut_ptr(), loaded.len() as u32) }
            as usize;
        if n == 0 || n >= loaded.len() {
            return Err(UNVERIFIED.into());
        }
        let actual = PathBuf::from(OsString::from_wide(&loaded[..n]));
        if !super::same_location(&compat.path, &actual) {
            return Err(UNVERIFIED.into());
        }
        compat.copy.recheck(&actual)?;

        let init = export(library.0, c"NVSDK_NGX_D3D12_Init_Ext")?;
        let create = export(library.0, c"NVSDK_NGX_D3D12_CreateFeature")?;
        let evaluate = export(library.0, c"NVSDK_NGX_D3D12_EvaluateFeature")?;
        let release = export(library.0, c"NVSDK_NGX_D3D12_ReleaseFeature")?;
        let shutdown = export(library.0, c"NVSDK_NGX_D3D12_Shutdown1")?;
        // SAFETY: these are the D3D12 exports on the pinned x64 build.
        let (init, calls, shutdown): (Init, Calls, Shutdown) = unsafe {
            (
                std::mem::transmute::<usize, Init>(init),
                Calls {
                    create: std::mem::transmute::<usize, crate::dlss::CreateFeature>(create),
                    evaluate: std::mem::transmute::<usize, crate::dlss::EvaluateFeature>(evaluate),
                    release: std::mem::transmute::<usize, crate::dlss::ReleaseFeature>(release),
                },
                std::mem::transmute::<usize, Shutdown>(shutdown),
            )
        };
        // SAFETY: imports drops before library, including on every error.
        let imports = unsafe { caller::Imports::install(module) }?;
        let data: Vec<_> = std::env::temp_dir()
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let result = {
            let _held = crate::dlss::lock();
            // SAFETY: live D3D12 device, terminated data path and private
            // capability map retained until after Shutdown1.
            caller::scoped(|| unsafe {
                init(
                    APP_ID,
                    data.as_ptr(),
                    device.as_raw(),
                    NGX_VERSION_API,
                    caps.map.params,
                )
            })
        };
        if result == OUT_OF_DATE {
            return Err(UPDATE.into());
        }
        if !succeeded(result) {
            return Err(format!("openNR init failed ({result:#x}). Check driver"));
        }
        Ok((
            calls,
            Self {
                shutdown,
                device: device.clone(),
                _caps: caps,
                _imports: imports,
                _library: library,
            },
        ))
    }
}
