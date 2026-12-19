//! DXR evidence on Windows for `pcsetup::dxr`:
//!
//! - [`query_tier`]: the `RaytracingTier` of a D3D12 device made on the
//!   adapter PC Setup shows (matched by LUID), or the failing stage and
//!   HRESULT. Nothing else is created and nothing is prewarmed.
//! - [`read`]: one read-only NVIDIA driver settings (DRS) session for the
//!   runner executable's profile and the global profile.
//! - [`set_local`] / [`delete_local`]: the only two writes, used only by
//!   the elevated helper after the user approved a preview. Each reads the
//!   runner's profile again in the session that writes, writes only when
//!   the caller's guard accepts that read, changes DXR alone on the
//!   runner's existing profile and saves once.
//!
//! NVAPI is loaded once per process, only from System32, and initialized
//! once ([`api`]); it stays loaded until the process exits.
//!
//! The NVAPI structures and function numbers match `crates/larp-gpu`'s
//! nvprofile.rs and NVIDIA's public `nvapi.h` / `nvapi_interface.h`.

use crate::pcsetup::dxr::{
    AppProfile, DXR_SETTING, Drs, DrsStore, DrsWrite, DxrBackup, Guard, Metadata, SettingRead, Stage, TierQuery,
};
use std::ffi::c_void;
use std::path::Path;
use std::sync::Mutex;

pub(crate) fn query_tier(luid: Option<(u32, i32)>) -> TierQuery {
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_FEATURE_D3D12_OPTIONS5, D3D12_FEATURE_DATA_D3D12_OPTIONS5, D3D12CreateDevice, ID3D12Device,
    };
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIFactory4};

    let failed = |stage, error: windows::core::Error| TierQuery::Failed { stage, hresult: error.code().0 };
    let Some((low, high)) = luid else {
        return TierQuery::Failed { stage: Stage::Adapter, hresult: DXGI_ERROR_NOT_FOUND.0 };
    };
    // SAFETY: DXGI and D3D12 own every object; the feature structure is
    // zeroed, typed and passed with its own size, and read only on success.
    unsafe {
        let factory = match CreateDXGIFactory1::<IDXGIFactory4>() {
            Ok(factory) => factory,
            Err(error) => return failed(Stage::Adapter, error),
        };
        let adapter = match factory.EnumAdapterByLuid::<IDXGIAdapter1>(LUID { LowPart: low, HighPart: high }) {
            Ok(adapter) => adapter,
            Err(error) => return failed(Stage::Adapter, error),
        };
        let mut device: Option<ID3D12Device> = None;
        if let Err(error) = D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device) {
            return failed(Stage::Device, error);
        }
        let Some(device) = device else {
            return TierQuery::Failed { stage: Stage::Device, hresult: windows::Win32::Foundation::E_POINTER.0 };
        };
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
        if let Err(error) = device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS5,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        ) {
            return failed(Stage::Options5, error);
        }
        TierQuery::Tier(options.RaytracingTier.0 as u32)
    }
}

// --- NVAPI driver settings ------------------------------------------------

const INITIALIZE: u32 = 0x0150_E828;
const CREATE_SESSION: u32 = 0x0694_D52E;
const DESTROY_SESSION: u32 = 0xDAD9_CFF8;
const LOAD_SETTINGS: u32 = 0x375D_BD6B;
const SAVE_SETTINGS: u32 = 0xFCBC_7E14;
const FIND_APPLICATION_BY_NAME: u32 = 0xEEE5_66B2;
const GET_SETTING: u32 = 0x73BF_8338;
const SET_SETTING: u32 = 0x577D_D202;
// Optional: without them nothing is written.
const GET_PROFILE_INFO: u32 = 0x61CD_6FD6;
const GET_CURRENT_GLOBAL_PROFILE: u32 = 0x617B_FF9F;
const DELETE_PROFILE_SETTING: u32 = 0xE4A2_6362;
const ENUM_AVAILABLE_SETTING_VALUES: u32 = 0x2EC3_9F90;

const SETTING_NOT_FOUND: i32 = -160;
const EXECUTABLE_NOT_FOUND: i32 = -166;
/// `NVAPI_NO_IMPLEMENTATION`, used here for a missing optional function.
const NO_IMPLEMENTATION: i32 = -3;
const MAX_VALUES: usize = 100;

type Text = [u16; 2048];

#[repr(C)]
struct Profile {
    version: u32,
    name: Text,
    gpu_support: u32,
    is_predefined: u32,
    applications: u32,
    settings: u32,
}

#[repr(C)]
struct Application {
    version: u32,
    is_predefined: u32,
    name: Text,
    friendly_name: Text,
    launcher: Text,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Value {
    dword: u32,
    rest: [u8; 4096],
}

#[repr(C)]
struct Setting {
    version: u32,
    name: Text,
    id: u32,
    kind: u32,
    location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined: Value,
    current: Value,
}

/// `NVDRS_SETTING_VALUES`.
#[repr(C)]
struct SettingValues {
    version: u32,
    count: u32,
    kind: u32,
    default: Value,
    values: [Value; MAX_VALUES],
}

const _: () = assert!(
    size_of::<Profile>() == 4116
        && size_of::<Application>() == 12296
        && size_of::<Setting>() == 12320
        && size_of::<SettingValues>() == 12 + 4100 * (MAX_VALUES + 1)
);

/// `MAKE_NVAPI_VERSION(type, 1)`.
fn version<T>() -> u32 {
    size_of::<T>() as u32 | (1 << 16)
}

fn zeroed<T>() -> Box<T> {
    // SAFETY: only used for the plain-integer structures above.
    unsafe { Box::<T>::new_zeroed().assume_init() }
}

type Handle = *mut c_void;
type Query = unsafe extern "C" fn(u32) -> *mut c_void;

struct Api {
    create_session: unsafe extern "C" fn(*mut Handle) -> i32,
    destroy_session: unsafe extern "C" fn(Handle) -> i32,
    load_settings: unsafe extern "C" fn(Handle) -> i32,
    save_settings: unsafe extern "C" fn(Handle) -> i32,
    find_application_by_name: unsafe extern "C" fn(Handle, *mut u16, *mut Handle, *mut Application) -> i32,
    get_setting: unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32,
    set_setting: unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32,
    get_profile_info: Option<unsafe extern "C" fn(Handle, Handle, *mut Profile) -> i32>,
    get_current_global_profile: Option<unsafe extern "C" fn(Handle, *mut Handle) -> i32>,
    delete_profile_setting: Option<unsafe extern "C" fn(Handle, Handle, u32) -> i32>,
    enum_available_setting_values: Option<unsafe extern "C" fn(u32, *mut u32, *mut SettingValues) -> i32>,
}

/// A failed step: the NVAPI call and its status.
type Failure = (&'static str, i32);

/// `LOAD_LIBRARY_SEARCH_SYSTEM32`: NVIDIA installs nvapi64.dll there, and
/// the elevated helper must never pick up a copy from its own folder, the
/// working directory or `PATH`.
const SYSTEM32_ONLY: u32 = 0x0000_0800;

/// The process's one initialized NVAPI. A failed attempt leaves nothing
/// loaded and is tried again on the next scan; a successful one is kept
/// (and never unloaded) for the life of the process.
fn api() -> Result<&'static Api, Failure> {
    static API: Mutex<Option<&'static Api>> = Mutex::new(None);
    let mut slot = API.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(api) = *slot {
        return Ok(api);
    }
    let api: &'static Api = Box::leak(Box::new(load()?));
    *slot = Some(api);
    Ok(api)
}

/// Loads nvapi64.dll from System32 and initializes it, or unloads it again.
fn load() -> Result<Api, Failure> {
    use windows::Win32::Foundation::FreeLibrary;
    use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_FLAGS, LoadLibraryExW};
    use windows::core::w;
    // SAFETY: a constant library name, no file handle, and a search limited
    // to System32.
    let module = unsafe { LoadLibraryExW(w!("nvapi64.dll"), None, LOAD_LIBRARY_FLAGS(SYSTEM32_ONLY)) }
        .map_err(|_| ("nvapi64.dll", NO_IMPLEMENTATION))?;
    // SAFETY: the module just loaded.
    let api = unsafe { resolve(module) };
    if api.is_err() {
        // SAFETY: the reference this function took; nothing of it is kept.
        let _ = unsafe { FreeLibrary(module) };
    }
    api
}

/// # Safety
/// `module` is a loaded nvapi64.dll.
unsafe fn resolve(module: windows::Win32::Foundation::HMODULE) -> Result<Api, Failure> {
    use windows::Win32::System::LibraryLoader::GetProcAddress;
    use windows::core::s;
    // SAFETY: NVIDIA's driver library and its one export, which maps a
    // function number to the function (or null), then NvAPI_Initialize.
    unsafe {
        let query = GetProcAddress(module, s!("nvapi_QueryInterface")).ok_or(("nvapi_QueryInterface", NO_IMPLEMENTATION))?;
        let query: Query = std::mem::transmute(query);
        let find = |id: u32| {
            let f = query(id);
            (!f.is_null()).then_some(f)
        };
        let need = |id: u32, name: &'static str| find(id).ok_or((name, NO_IMPLEMENTATION));
        // Resolve every required function before initializing, so a failure
        // never leaves an initialized NVAPI behind an unloaded library.
        let initialize: unsafe extern "C" fn() -> i32 = std::mem::transmute(need(INITIALIZE, "NvAPI_Initialize")?);
        let api = Api {
            create_session: std::mem::transmute(need(CREATE_SESSION, "NvAPI_DRS_CreateSession")?),
            destroy_session: std::mem::transmute(need(DESTROY_SESSION, "NvAPI_DRS_DestroySession")?),
            load_settings: std::mem::transmute(need(LOAD_SETTINGS, "NvAPI_DRS_LoadSettings")?),
            save_settings: std::mem::transmute(need(SAVE_SETTINGS, "NvAPI_DRS_SaveSettings")?),
            find_application_by_name: std::mem::transmute(need(
                FIND_APPLICATION_BY_NAME,
                "NvAPI_DRS_FindApplicationByName",
            )?),
            get_setting: std::mem::transmute(need(GET_SETTING, "NvAPI_DRS_GetSetting")?),
            set_setting: std::mem::transmute(need(SET_SETTING, "NvAPI_DRS_SetSetting")?),
            get_profile_info: find(GET_PROFILE_INFO).map(|f| std::mem::transmute(f)),
            get_current_global_profile: find(GET_CURRENT_GLOBAL_PROFILE).map(|f| std::mem::transmute(f)),
            delete_profile_setting: find(DELETE_PROFILE_SETTING).map(|f| std::mem::transmute(f)),
            enum_available_setting_values: find(ENUM_AVAILABLE_SETTING_VALUES).map(|f| std::mem::transmute(f)),
        };
        match initialize() {
            0 => Ok(api),
            status => Err(("NvAPI_Initialize", status)),
        }
    }
}

struct Session<'a> {
    api: &'a Api,
    handle: Handle,
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        // SAFETY: the session this made.
        unsafe { (self.api.destroy_session)(self.handle) };
    }
}

fn ok(status: i32, call: &'static str) -> Result<(), Failure> {
    if status == 0 { Ok(()) } else { Err((call, status)) }
}

impl<'a> Session<'a> {
    /// A fresh session with the saved settings loaded.
    fn open(api: &'a Api) -> Result<Self, Failure> {
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: an out pointer for the session handle.
        ok(unsafe { (api.create_session)(&mut handle) }, "NvAPI_DRS_CreateSession")?;
        let session = Session { api, handle };
        // SAFETY: the session.
        ok(unsafe { (api.load_settings)(session.handle) }, "NvAPI_DRS_LoadSettings")?;
        Ok(session)
    }

    /// The profile the driver applies to `exe`, with its application record.
    fn find(&self, exe: &Path) -> Result<Option<(Handle, Box<Application>)>, Failure> {
        let mut name = text(&exe.to_string_lossy()).ok_or(("the runner path", NO_IMPLEMENTATION))?;
        let mut profile: Handle = std::ptr::null_mut();
        let mut application = zeroed::<Application>();
        application.version = version::<Application>();
        // SAFETY: the session, a terminated NVAPI string and out pointers.
        let status = unsafe {
            (self.api.find_application_by_name)(self.handle, name.as_mut_ptr(), &mut profile, &mut *application)
        };
        match status {
            0 => Ok(Some((profile, application))),
            EXECUTABLE_NOT_FOUND => Ok(None),
            other => Err(("NvAPI_DRS_FindApplicationByName", other)),
        }
    }

    fn get(&self, profile: Handle) -> Result<Option<SettingRead>, Failure> {
        let mut setting = zeroed::<Setting>();
        setting.version = version::<Setting>();
        // SAFETY: the session, a profile handle of it and an out structure.
        match unsafe { (self.api.get_setting)(self.handle, profile, DXR_SETTING, &mut *setting) } {
            0 => Ok(Some(SettingRead {
                value: setting.current.dword,
                location: setting.location,
                kind: setting.kind,
                current_predefined: setting.is_current_predefined != 0,
            })),
            SETTING_NOT_FOUND => Ok(None),
            other => Err(("NvAPI_DRS_GetSetting", other)),
        }
    }

    fn global(&self) -> Option<SettingRead> {
        let get_global = self.api.get_current_global_profile?;
        let mut global: Handle = std::ptr::null_mut();
        // SAFETY: the session and an out handle.
        if unsafe { get_global(self.handle, &mut global) } != 0 {
            return None;
        }
        self.get(global).ok().flatten()
    }

    fn info(&self, profile: Handle) -> Result<Box<Profile>, Failure> {
        const CALL: &str = "NvAPI_DRS_GetProfileInfo";
        let get_info = self.api.get_profile_info.ok_or((CALL, NO_IMPLEMENTATION))?;
        let mut info = zeroed::<Profile>();
        info.version = version::<Profile>();
        // SAFETY: the session, its profile handle and an out structure.
        ok(unsafe { get_info(self.handle, profile, &mut *info) }, CALL)?;
        Ok(info)
    }

    fn save(&self) -> Result<(), Failure> {
        // SAFETY: the session.
        ok(unsafe { (self.api.save_settings)(self.handle) }, "NvAPI_DRS_SaveSettings")
    }
}

fn text(value: &str) -> Option<Box<Text>> {
    let units: Vec<u16> = value.encode_utf16().collect();
    let mut out: Box<Text> = Box::new([0; 2048]);
    out.get_mut(..units.len()).filter(|_| units.len() < 2048)?.copy_from_slice(&units);
    Some(out)
}

fn from_text(value: &Text) -> String {
    let end = value.iter().position(|&u| u == 0).unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end])
}

/// Whether the driver's own description of the setting matches what the
/// repair assumes: a DWORD with values 0 and 1 and default 1.
fn metadata(api: &Api) -> Metadata {
    let Some(enumerate) = api.enum_available_setting_values else { return Metadata::Unknown };
    let mut values = zeroed::<SettingValues>();
    values.version = version::<SettingValues>();
    let mut count = MAX_VALUES as u32;
    // SAFETY: a heap structure of the declared version and its capacity.
    if unsafe { enumerate(DXR_SETTING, &mut count, &mut *values) } != 0 {
        return Metadata::Unknown;
    }
    let count = (count.min(values.count) as usize).min(MAX_VALUES);
    let listed: Vec<u32> = values.values[..count].iter().map(|v| v.dword).collect();
    if values.kind == 0 && values.default.dword == 1 && listed.contains(&0) && listed.contains(&1) {
        Metadata::Agrees
    } else if count == 0 {
        Metadata::Unknown
    } else {
        Metadata::Disagrees
    }
}

/// The runner's profile as `session` sees it, with its handle when there
/// is one.
fn read_in(api: &Api, session: &Session, exe: &Path) -> (Drs, Option<Handle>) {
    let (profile, application) = match session.find(exe) {
        Ok(Some(found)) => found,
        Ok(None) => return (Drs::NoProfile { global: session.global() }, None),
        Err((call, status)) => return (Drs::Unavailable { call, status }, None),
    };
    let setting = match session.get(profile) {
        Ok(setting) => setting,
        Err((call, status)) => return (Drs::Unavailable { call, status }, None),
    };
    let drs = app_profile(
        session.info(profile).as_deref(),
        application.is_predefined != 0,
        setting,
        || metadata(api),
        api.delete_profile_setting.is_some(),
    );
    // An unread profile has no handle to write to.
    let handle = matches!(drs, Drs::Profile(_)).then_some(profile);
    (drs, handle)
}

/// The runner's profile from its details, or, without them, an unavailable
/// read: who owns the profile (its name, predefined flag and applications)
/// is unknown, so nothing is repaired, restored, verified or released on it.
fn app_profile(
    info: Result<&Profile, &Failure>,
    app_predefined: bool,
    setting: Option<SettingRead>,
    metadata: impl FnOnce() -> Metadata,
    can_delete: bool,
) -> Drs {
    match info {
        Ok(info) => Drs::Profile(AppProfile {
            name: from_text(&info.name),
            predefined: info.is_predefined != 0,
            apps: info.applications,
            app_predefined,
            setting,
            metadata: metadata(),
            can_delete,
        }),
        Err(&(call, status)) => Drs::Unavailable { call, status },
    }
}

/// The runner's DXR evidence from one read-only session.
pub(crate) fn read(exe: &Path) -> Drs {
    let api = match api() {
        Ok(api) => api,
        Err((call, status)) => return Drs::Unavailable { call, status },
    };
    match Session::open(api) {
        Ok(session) => read_in(api, &session, exe).0,
        Err((call, status)) => Drs::Unavailable { call, status },
    }
}

/// One session: reads the runner's profile, lets `guard` decide on that
/// read, makes `change` to the same profile handle and saves once.
fn guarded(
    exe: &Path,
    guard: Guard,
    change: impl FnOnce(&Api, &Session, Handle) -> Result<(), Failure>,
) -> Result<(), DrsWrite> {
    let api = api().map_err(|(_, status)| DrsWrite::Failed(status))?;
    let session = Session::open(api).map_err(|(_, status)| DrsWrite::Failed(status))?;
    let (drs, profile) = read_in(api, &session, exe);
    let Some(profile) = profile.filter(|_| guard(&drs)) else { return Err(DrsWrite::Changed) };
    change(api, &session, profile).map_err(|(_, status)| DrsWrite::Failed(status))?;
    session.save().map_err(|(_, status)| DrsWrite::Failed(status))
}

/// Sets DXR on the runner's existing profile and saves once, if `guard`
/// accepts the profile as the writing session reads it.
pub(crate) fn set_local(exe: &Path, value: u32, guard: Guard) -> Result<(), DrsWrite> {
    guarded(exe, guard, |api, session, profile| {
        let mut setting = zeroed::<Setting>();
        setting.version = version::<Setting>();
        setting.id = DXR_SETTING;
        setting.kind = 0;
        setting.current.dword = value;
        // SAFETY: the session, its profile and the setting.
        ok(unsafe { (api.set_setting)(session.handle, profile, &mut *setting) }, "NvAPI_DRS_SetSetting")
    })
}

/// Removes DXR from the runner's profile so it inherits again, and saves
/// once, if `guard` accepts the profile as the writing session reads it.
pub(crate) fn delete_local(exe: &Path, guard: Guard) -> Result<(), DrsWrite> {
    guarded(exe, guard, |api, session, profile| {
        let delete = api.delete_profile_setting.ok_or(("NvAPI_DRS_DeleteProfileSetting", NO_IMPLEMENTATION))?;
        // SAFETY: the session, its profile and a setting ID.
        ok(unsafe { delete(session.handle, profile, DXR_SETTING) }, "NvAPI_DRS_DeleteProfileSetting")
    })
}

const DXR_BACKUP: windows::core::PCWSTR = windows::core::w!("Dxr");

pub(crate) fn load_backup() -> Result<Option<DxrBackup>, u32> {
    super::pagefile::load_record(DXR_BACKUP)
}

/// Usable as the runtime's host device would find the adapter: a D3D12
/// device at feature level 12.0 with Shader Model 6.6 and enhanced
/// barriers, as `crates/larp-gpu`'s `checked_device` requires. Enhanced
/// barriers there also need the device as `ID3D12Device10` and its direct
/// lists as `ID3D12GraphicsCommandList7` (`host.rs` `enhanced_barriers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HostFit {
    Discrete,
    Integrated,
    Unusable,
}

/// [`HostFit`] of the adapter with this LUID. Read-only: one device for the
/// feature queries and one closed, never recorded direct list for the
/// interface check, both released on return.
pub(crate) fn host_fit(luid: (u32, i32)) -> HostFit {
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_COMMAND_LIST_FLAG_NONE, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FEATURE_ARCHITECTURE1,
        D3D12_FEATURE_D3D12_OPTIONS12, D3D12_FEATURE_DATA_ARCHITECTURE1, D3D12_FEATURE_DATA_D3D12_OPTIONS12,
        D3D12_FEATURE_DATA_SHADER_MODEL, D3D12_FEATURE_SHADER_MODEL, D3D_SHADER_MODEL_6_6, D3D12CreateDevice,
        ID3D12Device, ID3D12Device4, ID3D12Device10, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7,
    };
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};
    use windows::core::Interface;
    // SAFETY: DXGI and D3D12 own every object; each feature structure is
    // typed, passed with its own size and read only on success.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory4>() else { return HostFit::Unusable };
        let Ok(adapter) = factory.EnumAdapterByLuid::<IDXGIAdapter1>(LUID { LowPart: luid.0, HighPart: luid.1 }) else {
            return HostFit::Unusable;
        };
        let mut device: Option<ID3D12Device> = None;
        if D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).is_err() {
            return HostFit::Unusable;
        }
        let Some(device) = device else { return HostFit::Unusable };
        let mut sm = D3D12_FEATURE_DATA_SHADER_MODEL { HighestShaderModel: D3D_SHADER_MODEL_6_6 };
        if device.CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, (&raw mut sm).cast(), size_of_val(&sm) as u32).is_err()
            || sm.HighestShaderModel.0 < D3D_SHADER_MODEL_6_6.0
        {
            return HostFit::Unusable;
        }
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        if device
            .CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS12, (&raw mut options).cast(), size_of_val(&options) as u32)
            .is_err()
            || !options.EnhancedBarriersSupported.as_bool()
        {
            return HostFit::Unusable;
        }
        // As `enhanced_barriers`: the device as ID3D12Device10, and a closed
        // direct list made as `allocators::closed_list` makes it
        // (ID3D12Device4::CreateCommandList1) as ID3D12GraphicsCommandList7.
        if device.cast::<ID3D12Device10>().is_err() {
            return HostFit::Unusable;
        }
        let list = device.cast::<ID3D12Device4>().and_then(|device4| {
            device4.CreateCommandList1::<ID3D12GraphicsCommandList>(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                D3D12_COMMAND_LIST_FLAG_NONE,
            )
        });
        if list.and_then(|list| list.cast::<ID3D12GraphicsCommandList7>()).is_err() {
            return HostFit::Unusable;
        }
        let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE1::default();
        let integrated = device
            .CheckFeatureSupport(D3D12_FEATURE_ARCHITECTURE1, (&raw mut arch).cast(), size_of_val(&arch) as u32)
            .is_ok()
            && arch.UMA.as_bool();
        if integrated { HostFit::Integrated } else { HostFit::Discrete }
    }
}

/// The live driver settings, for the elevated helper only.
pub(crate) struct LiveDrs;

impl DrsStore for LiveDrs {
    fn read(&mut self, exe: &str) -> Drs {
        read(Path::new(exe))
    }
    fn set_local(&mut self, exe: &str, value: u32, guard: Guard) -> Result<(), DrsWrite> {
        set_local(Path::new(exe), value, guard)
    }
    fn delete_local(&mut self, exe: &str, guard: Guard) -> Result<(), DrsWrite> {
        delete_local(Path::new(exe), guard)
    }
    fn load_backup(&mut self) -> Result<Option<DxrBackup>, u32> {
        load_backup()
    }
    fn save_backup(&mut self, backup: &DxrBackup) -> Result<(), u32> {
        super::pagefile::save_record(DXR_BACKUP, backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvapi_loads_only_from_system32_and_once_per_process() {
        use windows::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32;
        assert_eq!(SYSTEM32_ONLY, LOAD_LIBRARY_SEARCH_SYSTEM32.0);
        let body = include_str!("dxr.rs").split("#[cfg(test)]").next().unwrap();
        assert!(!body.contains("LoadLibraryW("), "a search-order load of nvapi64.dll");
        assert_eq!(body.matches("LoadLibraryExW(").count(), 1);
        // Read-only: a second scan reuses the same initialized NVAPI.
        if let (Ok(first), Ok(second)) = (api(), api()) {
            assert!(std::ptr::eq(first, second));
        }
    }

    #[test]
    fn a_failed_profile_info_read_is_unavailable_never_an_empty_predefined_profile() {
        use crate::pcsetup::dxr::{DxrBackup, DxrBackupState, LOCATION_CURRENT, Prior};
        let on = Some(SettingRead { value: 1, location: LOCATION_CURRENT, kind: 0, current_predefined: false });
        let unread = |failure: &Failure| {
            app_profile(Err(failure), false, on, || panic!("no metadata for an unread profile"), true)
        };
        assert_eq!(
            unread(&("NvAPI_DRS_GetProfileInfo", -5)),
            Drs::Unavailable { call: "NvAPI_DRS_GetProfileInfo", status: -5 }
        );
        // A driver without the function is unread too.
        let missing = unread(&("NvAPI_DRS_GetProfileInfo", NO_IMPLEMENTATION));
        assert_eq!(missing, Drs::Unavailable { call: "NvAPI_DRS_GetProfileInfo", status: NO_IMPLEMENTATION });
        // So the restore point of a runner whose profile owner is unknown stays.
        let backup = DxrBackup {
            version: 1,
            operation: "op".into(),
            exe: r"D:\VODKA\vodka.exe".into(),
            profile: "larp".into(),
            prior: Prior::Inherited,
            state: DxrBackupState::Applied,
        };
        assert!(backup.outstanding(|_| missing.clone()));
        assert!(!backup.restored(r"D:\VODKA\vodka.exe", &missing));

        let mut info = zeroed::<Profile>();
        info.name[..4].copy_from_slice(&"larp".encode_utf16().collect::<Vec<_>>());
        info.applications = 1;
        let read = app_profile(Ok(&info), false, on, || Metadata::Agrees, true);
        let Drs::Profile(profile) = &read else { panic!("{read:?}") };
        assert_eq!(
            (profile.name.as_str(), profile.predefined, profile.apps, profile.metadata, profile.can_delete),
            ("larp", false, 1, Metadata::Agrees, true)
        );
        assert!(backup.outstanding(|_| read.clone()));
        info.is_predefined = 1;
        let predefined = app_profile(Ok(&info), false, on, || Metadata::Unknown, false);
        assert!(matches!(&predefined, Drs::Profile(p) if p.predefined && !p.can_delete));
        assert!(!backup.restorable(r"D:\VODKA\vodka.exe", &predefined));
    }
}
