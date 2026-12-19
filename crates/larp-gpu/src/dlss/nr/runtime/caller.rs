//! Adapted from @Git-Uzair and @morphberry, larpcity/larp#3157 (31cad6e).
//! Only the verified openNR image sees the alias, only on the thread inside
//! a direct call, and only for an explicit query about the host executable.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, HMODULE, SetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::{
    IMAGE_DIRECTORY_ENTRY_IAT, IMAGE_NT_HEADERS64, IMAGE_NT_OPTIONAL_HDR64_MAGIC,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleFileNameA, GetModuleFileNameW, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

thread_local! {
    static CALLER: Cell<HMODULE> = const { Cell::new(std::ptr::null_mut()) };
}

pub(super) fn scoped<T>(call: impl FnOnce() -> T) -> T {
    struct Reset(HMODULE);
    impl Drop for Reset {
        fn drop(&mut self) {
            CALLER.set(self.0);
        }
    }
    // SAFETY: null asks for the current executable without taking a reference.
    let _reset = Reset(CALLER.replace(unsafe { GetModuleHandleW(std::ptr::null()) }));
    call()
}

fn applies(module: HMODULE) -> bool {
    !module.is_null() && CALLER.get() == module
}

unsafe fn alias<T: From<u8>>(dst: *mut T, size: u32) -> u32 {
    const NAME: &[u8] = b"nvngx.dll";
    if dst.is_null() || size == 0 {
        // SAFETY: only changes the calling thread's last error.
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        return 0;
    }
    let n = NAME.len().min(size as usize - 1);
    for (index, &byte) in NAME[..n].iter().enumerate() {
        // SAFETY: the API caller supplies space for size elements.
        unsafe { dst.add(index).write(T::from(byte)) };
    }
    // SAFETY: reserved the last element for the terminator.
    unsafe { dst.add(n).write(T::from(0)) };
    if n < NAME.len() {
        // SAFETY: Win32 returns size on truncation.
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        size
    } else {
        n as u32
    }
}

unsafe extern "system" fn wide(module: HMODULE, dst: *mut u16, size: u32) -> u32 {
    // SAFETY: exact GetModuleFileNameW ABI and buffer contract.
    unsafe {
        if applies(module) {
            alias(dst, size)
        } else {
            GetModuleFileNameW(module, dst, size)
        }
    }
}

unsafe extern "system" fn narrow(module: HMODULE, dst: *mut u8, size: u32) -> u32 {
    // SAFETY: exact GetModuleFileNameA ABI and buffer contract.
    unsafe {
        if applies(module) {
            alias(dst, size)
        } else {
            GetModuleFileNameA(module, dst, size)
        }
    }
}

const INVALID: &str = "Cannot verify openNR caller imports";
const RESTORE_FAILED: &str = "Cannot restore openNR import page protection";

struct Slot {
    address: usize,
    original: usize,
    replacement: usize,
}

impl Slot {
    fn swap(&self, from: usize, to: usize) -> Result<(), &'static str> {
        self.swap_with(from, to, |flags| {
            let mut old = 0;
            // SAFETY: aligned pointer in the pinned module's IAT.
            let ok =
                unsafe { VirtualProtect(self.address as _, size_of::<usize>(), flags, &mut old) };
            (ok != 0).then_some(old)
        })
    }

    fn swap_with(
        &self,
        from: usize,
        to: usize,
        mut protect: impl FnMut(u32) -> Option<u32>,
    ) -> Result<(), &'static str> {
        let prior = protect(PAGE_READWRITE).ok_or(INVALID)?;
        let exchange = |expected, desired| {
            // SAFETY: the aligned slot is live and writable until protection
            // is restored. Never overwrite a concurrent change.
            unsafe { AtomicUsize::from_ptr(self.address as *mut usize) }
                .compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        };
        let changed = exchange(from, to);
        if protect(prior).is_some() {
            return changed.then_some(()).ok_or(INVALID);
        }

        // The page is still writable. Undo only our own install, never an
        // uninstall. Reopening the page here would lose the original flags.
        if changed && to == self.replacement {
            exchange(to, self.original);
        }
        if protect(prior).is_none() {
            // Continuing with a writable IAT is unsafe even if FreeLibrary
            // runs, since another reference can keep the DLL mapped.
            tracing::error!("DLSS neural rendering: {RESTORE_FAILED} after retry");
            std::process::abort();
        }
        Err(RESTORE_FAILED)
    }
}

/// Must be dropped before FreeLibrary, including on partial initialization.
pub(super) struct Imports(Vec<Slot>);

impl Drop for Imports {
    fn drop(&mut self) {
        for slot in self.0.drain(..).rev() {
            if let Err(reason) = slot.swap(slot.replacement, slot.original) {
                tracing::warn!(
                    reason,
                    "DLSS neural rendering: openNR import rollback error"
                );
            }
        }
    }
}

impl Imports {
    /// The caller owns a live, hash-verified PE32+ DLL until this guard drops.
    pub(super) unsafe fn install(module: HMODULE) -> Result<Self, &'static str> {
        let mut info = MODULEINFO::default();
        // SAFETY: the current process owns the loaded module and output buffer.
        if unsafe {
            GetModuleInformation(
                GetCurrentProcess(),
                module,
                &mut info,
                size_of::<MODULEINFO>() as u32,
            )
        } == 0
            || info.lpBaseOfDll != module
            || info.SizeOfImage < 64
        {
            return Err(INVALID);
        }
        let base = module.cast::<u8>();
        let size = info.SizeOfImage as usize;
        // SAFETY: the Windows loader mapped this verified DLL's DOS and NT
        // headers. Read only headers and the IAT, never form a slice over
        // the entire image (which can include inaccessible or mutable pages).
        let offset = unsafe { base.add(0x3c).cast::<u32>().read_unaligned() } as usize;
        if offset + size_of::<IMAGE_NT_HEADERS64>() > size {
            return Err(INVALID);
        }
        // SAFETY: the NT header fits in the live image.
        let nt = unsafe {
            base.add(offset)
                .cast::<IMAGE_NT_HEADERS64>()
                .read_unaligned()
        };
        if nt.Signature != 0x4550
            || nt.OptionalHeader.Magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC
            || nt.OptionalHeader.NumberOfRvaAndSizes <= u32::from(IMAGE_DIRECTORY_ENTRY_IAT)
        {
            return Err(INVALID);
        }
        let dir = nt.OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IAT as usize];
        let start = dir.VirtualAddress as usize;
        let end = start + dir.Size as usize;
        let step = size_of::<usize>();
        if start == 0 || end > size || !start.is_multiple_of(step) || !end.is_multiple_of(step) {
            return Err(INVALID);
        }
        // Match resolved kernel32 addresses instead of trusting arbitrary
        // import names or forwarding through an already intercepted slot.
        // SAFETY: kernel32 is loaded for the lifetime of this process.
        let kernel = unsafe { GetModuleHandleW(windows_sys::w!("kernel32.dll")) };
        if kernel.is_null() {
            return Err(INVALID);
        }
        let mut imports = Self(Vec::new());
        for (name, replacement) in [
            (c"GetModuleFileNameW", wide as *const () as usize),
            (c"GetModuleFileNameA", narrow as *const () as usize),
        ] {
            // SAFETY: live kernel32 and terminated export name.
            let original =
                unsafe { GetProcAddress(kernel, name.as_ptr().cast()) }.ok_or(INVALID)? as usize;
            let mut found = false;
            for offset in (start..end).step_by(step) {
                // SAFETY: one aligned, resolved pointer in this DLL's IAT.
                let ptr = unsafe { base.add(offset).cast::<usize>() };
                // SAFETY: loader initialized the IAT before returning the module.
                if unsafe { ptr.read() } == original {
                    let slot = Slot {
                        address: ptr as usize,
                        original,
                        replacement,
                    };
                    slot.swap(original, replacement)?;
                    imports.0.push(slot);
                    found = true;
                }
            }
            if !found {
                return Err(INVALID);
            }
        }
        Ok(imports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_restore_retries_the_original_flags_even_on_rollback_or_race() {
        use windows_sys::Win32::System::Memory::PAGE_READONLY;
        for (initial, from, to, expected) in [(1, 1, 2, 1), (2, 2, 1, 1), (3, 1, 2, 3)] {
            let value = AtomicUsize::new(initial);
            let slot = Slot {
                address: value.as_ptr() as usize,
                original: 1,
                replacement: 2,
            };
            let mut flags = Vec::new();
            let result = slot.swap_with(from, to, |requested| {
                flags.push(requested);
                match flags.len() {
                    1 => Some(PAGE_READONLY),
                    2 => None,
                    3 => {
                        assert_eq!(value.load(Ordering::SeqCst), expected);
                        Some(PAGE_READWRITE)
                    }
                    _ => unreachable!(),
                }
            });
            assert_eq!(result, Err(RESTORE_FAILED));
            assert_eq!(flags, [PAGE_READWRITE, PAGE_READONLY, PAGE_READONLY]);
            assert_eq!(value.load(Ordering::SeqCst), expected);
        }
    }

    #[test]
    fn alias_is_thread_and_module_local_and_nests() {
        // SAFETY: current executable and real buffers, including truncation.
        unsafe {
            let exe = GetModuleHandleW(std::ptr::null());
            assert!(!applies(exe));
            scoped(|| {
                assert!(applies(exe));
                assert!(!applies(std::ptr::null_mut()));
                assert!(!applies(GetModuleHandleW(windows_sys::w!("kernel32.dll"))));
                std::thread::spawn(|| assert!(!applies(GetModuleHandleW(std::ptr::null()))))
                    .join()
                    .unwrap();
                let mut buf = [0u8; 10];
                assert_eq!(scoped(|| narrow(exe, buf.as_mut_ptr(), 10)), 9);
                assert_eq!(&buf, b"nvngx.dll\0");
                let mut buf = [1u16; 5];
                assert_eq!(wide(exe, buf.as_mut_ptr(), 4), 4);
                assert_eq!(&buf, &[110, 118, 110, 0, 1]);
            });
            assert!(!applies(exe));
        }
    }
}
