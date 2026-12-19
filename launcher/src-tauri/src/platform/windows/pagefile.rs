//! Windows facts for the pagefile planner (`pcsetup::pagefile`) and the
//! registry access of its elevated helper. Reads are native and exact (type
//! and bytes, 64-bit view); the only writes are the approved `PagingFiles`
//! value and VODKA's own restore point under `HKLM\SOFTWARE\VODKA\PcSetup`,
//! which only administrators can change.

use crate::pcsetup::Check;
use crate::pcsetup::pagefile::{self as planner, Backup, RawValue, Snapshot, Store, Volume, WriteError};
use serde::{Serialize, de::DeserializeOwned};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY, REG_OPTION_NON_VOLATILE,
    REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegFlushKey,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::core::{HSTRING, PCWSTR, w};

pub(crate) const MEMORY_KEY: PCWSTR = w!(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management");
const PAGING_FILES: PCWSTR = w!("PagingFiles");
const EXISTING_PAGE_FILES: PCWSTR = w!("ExistingPageFiles");
pub(crate) const BACKUP_KEY: PCWSTR = w!(r"SOFTWARE\VODKA\PcSetup");
const PAGEFILE_BACKUP: PCWSTR = w!("Pagefile");

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key this opened.
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn check(status: WIN32_ERROR) -> Result<(), u32> {
    if status == ERROR_SUCCESS { Ok(()) } else { Err(status.0) }
}

fn open(subkey: PCWSTR, access: REG_SAM_FLAGS) -> Result<Key, u32> {
    let mut key = HKEY::default();
    // SAFETY: a constant, terminated subkey and an out handle.
    check(unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey, None, access | KEY_WOW64_64KEY, &mut key) })?;
    Ok(Key(key))
}

/// The exact type and bytes of a value, or `Absent` when it (or its key)
/// does not exist. Other failures keep their Win32 error.
pub(crate) fn read_raw(subkey: PCWSTR, name: PCWSTR) -> Result<RawValue, u32> {
    let key = match open(subkey, KEY_QUERY_VALUE) {
        Err(code) if code == ERROR_FILE_NOT_FOUND.0 => return Ok(RawValue::Absent),
        other => other?,
    };
    for _ in 0..4 {
        let mut kind = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        // SAFETY: a size query without a data buffer.
        let status = unsafe { RegQueryValueExW(key.0, name, None, Some(&mut kind), None, Some(&mut size)) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(RawValue::Absent);
        }
        check(status)?;
        let mut data = vec![0u8; size as usize];
        let mut len = size;
        // SAFETY: `len` is the writable capacity of `data`.
        let status =
            unsafe { RegQueryValueExW(key.0, name, None, Some(&mut kind), Some(data.as_mut_ptr()), Some(&mut len)) };
        if status == ERROR_MORE_DATA {
            continue; // Grew between the two calls.
        }
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(RawValue::Absent);
        }
        check(status)?;
        data.truncate(len as usize);
        return Ok(RawValue::Present { kind: kind.0, bytes: data });
    }
    Err(ERROR_MORE_DATA.0)
}

/// Every handle that changes a value: `RegFlushKey` needs `KEY_QUERY_VALUE`
/// as well as `KEY_SET_VALUE`, or the flush fails after the change landed.
const WRITE_ACCESS: REG_SAM_FLAGS = REG_SAM_FLAGS(KEY_QUERY_VALUE.0 | KEY_SET_VALUE.0);

/// Applies `change` to an open key and flushes it. A refused change and a
/// failed flush after an accepted change are told apart.
fn commit(key: &Key, change: impl FnOnce(HKEY) -> WIN32_ERROR) -> Result<(), WriteError> {
    check(change(key.0)).map_err(WriteError::Rejected)?;
    // SAFETY: an open key with KEY_QUERY_VALUE | KEY_SET_VALUE.
    check(unsafe { RegFlushKey(key.0) }).map_err(WriteError::Unflushed)
}

fn write_raw(subkey: PCWSTR, name: PCWSTR, kind: u32, bytes: &[u8]) -> Result<(), WriteError> {
    let key = open(subkey, WRITE_ACCESS).map_err(WriteError::Rejected)?;
    // SAFETY: an open key and the exact bytes to store.
    commit(&key, |key| unsafe { RegSetValueExW(key, name, None, REG_VALUE_TYPE(kind), Some(bytes)) })
}

fn delete_raw(subkey: PCWSTR, name: PCWSTR) -> Result<(), WriteError> {
    let key = open(subkey, WRITE_ACCESS).map_err(WriteError::Rejected)?;
    // SAFETY: an open key and a terminated name. A value that is already
    // gone is the requested state.
    commit(&key, |key| match unsafe { RegDeleteValueW(key, name) } {
        ERROR_FILE_NOT_FOUND => ERROR_SUCCESS,
        status => status,
    })
}

/// A restore point stored as JSON text. A record that cannot be read back
/// is an error, never "no restore point".
pub(crate) fn load_record<T: DeserializeOwned>(name: PCWSTR) -> Result<Option<T>, u32> {
    match read_raw(BACKUP_KEY, name)? {
        RawValue::Absent => Ok(None),
        RawValue::Present { kind, bytes } if kind == REG_SZ.0 && bytes.len() % 2 == 0 => {
            let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let text = String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA.0)?;
            serde_json::from_str(text.trim_end_matches('\0')).map(Some).map_err(|_| ERROR_INVALID_DATA.0)
        }
        RawValue::Present { .. } => Err(ERROR_INVALID_DATA.0),
    }
}

/// Stores a restore point. A failed flush after the value landed counts as
/// saved only when a readback returns exactly these bytes.
pub(crate) fn save_record<T: Serialize>(name: PCWSTR, record: &T) -> Result<(), u32> {
    let text = serde_json::to_string(record).map_err(|_| ERROR_INVALID_DATA.0)?;
    let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    match store_record(name, &bytes) {
        Ok(()) => Ok(()),
        Err(WriteError::Rejected(code)) => Err(code),
        Err(WriteError::Unflushed(code)) => match read_raw(BACKUP_KEY, name) {
            Ok(RawValue::Present { kind, bytes: stored }) if kind == REG_SZ.0 && stored == bytes => Ok(()),
            _ => Err(code),
        },
    }
}

fn store_record(name: PCWSTR, bytes: &[u8]) -> Result<(), WriteError> {
    let mut key = HKEY::default();
    // SAFETY: constant names, default security (HKLM\SOFTWARE: administrators
    // write, users read) and an out handle.
    check(unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            BACKUP_KEY,
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            WRITE_ACCESS | KEY_WOW64_64KEY,
            None,
            &mut key,
            None,
        )
    })
    .map_err(WriteError::Rejected)?;
    let key = Key(key);
    // SAFETY: an open key and a terminated REG_SZ.
    commit(&key, |key| unsafe { RegSetValueExW(key, name, None, REG_SZ, Some(bytes)) })
}

const DRIVE_FIXED: u32 = 3;
const FILE_READ_ONLY_VOLUME: u32 = 0x0008_0000;

/// No seek penalty means an SSD. Unknown when Windows does not say.
fn solid_state(letter: char) -> Option<bool> {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
        StorageDeviceSeekPenaltyProperty,
    };
    let path = HSTRING::from(format!(r"\\.\{letter}:"));
    // SAFETY: no access rights are requested; property queries need none.
    let handle = unsafe {
        CreateFileW(&path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None)
    }
    .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        ..Default::default()
    };
    let mut answer = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0u32;
    // SAFETY: sized input and output structures for this control code.
    let ok = unsafe {
        DeviceIoControl(
            handle,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some((&raw mut answer).cast()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .is_ok();
    // SAFETY: the handle this opened.
    let _ = unsafe { CloseHandle(handle) };
    (ok && returned as usize >= size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>()).then(|| !answer.IncursSeekPenalty)
}

/// The local drive letters with what the planner needs about each.
pub(crate) fn volumes() -> Vec<Volume> {
    use windows::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW,
    };
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| {
            let letter = (b'A' + bit) as char;
            let root = HSTRING::from(format!("{letter}:\\"));
            // SAFETY: a terminated root path.
            let fixed = unsafe { GetDriveTypeW(&root) } == DRIVE_FIXED;
            let mut volume = Volume { letter, fixed, ready: false, read_only: false, free: None, ssd: None, id: None };
            if !fixed {
                return volume;
            }
            let mut flags = 0u32;
            // SAFETY: a terminated root path and an out pointer.
            volume.ready = unsafe { GetVolumeInformationW(&root, None, None, None, Some(&mut flags), None) }.is_ok();
            volume.read_only = flags & FILE_READ_ONLY_VOLUME != 0;
            let mut free = 0u64;
            // SAFETY: as above.
            if unsafe { GetDiskFreeSpaceExW(&root, None, None, Some(&mut free)) }.is_ok() {
                volume.free = Some(free);
            }
            let mut name = [0u16; 64];
            // SAFETY: a terminated mount point and a buffer of its documented size.
            if unsafe { GetVolumeNameForVolumeMountPointW(&root, &mut name) }.is_ok() {
                let end = name.iter().position(|&u| u == 0).unwrap_or(name.len());
                volume.id = String::from_utf16(&name[..end]).ok();
            }
            volume.ssd = solid_state(letter);
            volume
        })
        .collect()
}

/// Installed RAM in MiB, from the same call as the System row's RAM.
pub(crate) fn ram_mib() -> u64 {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut memory) }.is_ok() { memory.ullTotalPhys / planner::MIB } else { 0 }
}

pub(crate) fn live_facts() -> planner::Facts {
    planner::Facts { ram_mib: ram_mib(), volumes: volumes() }
}

/// When Windows started, in seconds since the Unix epoch.
pub(crate) fn boot_id() -> u64 {
    use windows::Win32::System::SystemInformation::GetTickCount64;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    // SAFETY: no arguments.
    now.saturating_sub(unsafe { GetTickCount64() } / 1000)
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub(crate) fn read_paging_files() -> Result<RawValue, u32> {
    read_raw(MEMORY_KEY, PAGING_FILES)
}

pub(crate) fn load_backup() -> Result<Option<Backup>, u32> {
    load_record(PAGEFILE_BACKUP)
}

pub(crate) fn snapshot() -> Snapshot {
    Snapshot {
        raw: read_paging_files(),
        facts: live_facts(),
        // An unreadable restore point offers no Restore (and blocks a new change).
        backup: load_backup().ok().flatten(),
        boot: boot_id(),
        existing: read_raw(MEMORY_KEY, EXISTING_PAGE_FILES).ok().and_then(|raw| raw.lines()),
        system_drive: system_drive(),
    }
}

/// The Windows drive letter, `C` when Windows does not say.
pub(crate) fn system_drive() -> char {
    std::env::var("SystemDrive")
        .ok()
        .and_then(|d| d.chars().next())
        .filter(char::is_ascii_alphabetic)
        .map_or('C', |c| c.to_ascii_uppercase())
}

pub(crate) fn check_pagefile() -> Check {
    planner::pagefile_check(&snapshot())
}

/// The live registry, for the elevated helper only.
pub(crate) struct Registry;

impl Store for Registry {
    fn read(&mut self) -> Result<RawValue, u32> {
        read_paging_files()
    }
    fn write(&mut self, kind: u32, bytes: &[u8]) -> Result<(), WriteError> {
        write_raw(MEMORY_KEY, PAGING_FILES, kind, bytes)
    }
    fn delete(&mut self) -> Result<(), WriteError> {
        delete_raw(MEMORY_KEY, PAGING_FILES)
    }
    fn load_backup(&mut self) -> Result<Option<Backup>, u32> {
        load_backup()
    }
    fn save_backup(&mut self, backup: &Backup) -> Result<(), u32> {
        save_record(PAGEFILE_BACKUP, backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Read-only: these exercise the native readers on the test machine
    // without writing anything.
    #[test]
    fn native_reads_report_absent_values_and_list_volumes() {
        assert_eq!(read_raw(MEMORY_KEY, w!("VodkaValueThatDoesNotExist")), Ok(RawValue::Absent));
        assert_eq!(read_raw(w!(r"SOFTWARE\VODKA\NoSuchKeyForTests"), PAGING_FILES), Ok(RawValue::Absent));
        let volumes = volumes();
        assert!(volumes.iter().all(|v| v.letter.is_ascii_uppercase()));
        assert!(boot_id() <= now_secs());
    }

    #[test]
    fn every_writing_handle_can_also_flush() {
        // RegFlushKey needs KEY_QUERY_VALUE: without it the flush fails after
        // the value already changed.
        assert_eq!(WRITE_ACCESS.0 & KEY_QUERY_VALUE.0, KEY_QUERY_VALUE.0);
        assert_eq!(WRITE_ACCESS.0 & KEY_SET_VALUE.0, KEY_SET_VALUE.0);
        // The only key handles in this file that write come from WRITE_ACCESS.
        let source = include_str!("pagefile.rs");
        let body = source.split("#[cfg(test)]").next().unwrap();
        assert!(!body.contains("open(subkey, KEY_SET_VALUE)"), "a write handle without KEY_QUERY_VALUE");
        assert_eq!(body.matches("WRITE_ACCESS").count(), 4);
    }
}
