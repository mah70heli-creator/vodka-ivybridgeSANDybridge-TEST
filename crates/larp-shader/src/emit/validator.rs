//! The DXIL validator in `dxil.dll` (`IDxcValidator`), for the offline
//! batch. Translated shaders do not need it: they carry the
//! container hash we compute (`container::hash`).
//!
//! The DLL is found at `LARP_DXIL` if set, else the newest Windows SDK's
//! `bin\<version>\x64\dxil.dll`, else wherever `LoadLibrary` finds it.

use std::ffi::c_void;
use std::path::PathBuf;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

type Hresult = i32;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const CLSID_DXC_VALIDATOR: Guid = Guid(
    0x8ca3_e215,
    0xf728,
    0x4cf3,
    [0x8c, 0xdd, 0x88, 0xaf, 0x91, 0x75, 0x87, 0xa1],
);
const IID_IDXC_VALIDATOR: Guid = Guid(
    0xa6e8_2bd2,
    0x1fd7,
    0x4826,
    [0x98, 0x11, 0x28, 0x57, 0xe7, 0x97, 0xf4, 0x9a],
);
/// `DxcValidatorFlags_InPlaceEdit`: sign the container we pass.
const IN_PLACE_EDIT: u32 = 1;

type CreateInstance =
    unsafe extern "system" fn(*const Guid, *const Guid, *mut *mut c_void) -> Hresult;

/// COM object: a pointer to a table of method pointers.
type Object = *mut *const usize;

unsafe fn method<F: Copy>(obj: Object, slot: usize) -> F {
    // SAFETY: the caller names a slot of the object's interface.
    unsafe { std::mem::transmute_copy(&*(*obj).add(slot)) }
}

/// Own the out parameter even when the callee returns a failing HRESULT.
#[derive(Default)]
struct ComRef(Object);

impl Drop for ComRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: every non-null output owns one reference. Slot 2 is Release.
            unsafe { method::<unsafe extern "system" fn(Object) -> u32>(self.0, 2)(self.0) };
        }
    }
}

enum Module {
    Library(HMODULE),
    #[cfg(test)]
    Mock(fn()),
}

impl Drop for Module {
    fn drop(&mut self) {
        match self {
            Self::Library(handle) => {
                // SAFETY: we own the reference returned by LoadLibraryW.
                unsafe { FreeLibrary(*handle) };
            }
            #[cfg(test)]
            Self::Mock(unload) => unload(),
        }
    }
}

/// An `IDxcBlob` over our bytes: QueryInterface, AddRef, Release,
/// GetBufferPointer, GetBufferSize. Lives on the caller's stack.
#[repr(C)]
struct Blob {
    vtable: *const BlobVtable,
    data: *mut u8,
    len: usize,
}

/// IUnknown and IDxcBlob, as raw GUID bytes.
const IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const IDXC_BLOB: [u8; 16] = [
    0x08, 0xfb, 0xa5, 0x8b, 0x95, 0x51, 0xe2, 0x40, 0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 0x01, 0x02,
];

unsafe extern "system" fn blob_qi(
    this: *mut Blob,
    iid: *const [u8; 16],
    out: *mut *mut c_void,
) -> Hresult {
    // SAFETY: the validator passes valid pointers.
    unsafe {
        if *iid == IUNKNOWN || *iid == IDXC_BLOB {
            *out = this.cast();
            0
        } else {
            *out = std::ptr::null_mut();
            0x8000_4002_u32 as i32 // E_NOINTERFACE
        }
    }
}
unsafe extern "system" fn blob_ref(_: *mut Blob) -> u32 {
    1
}
unsafe extern "system" fn blob_ptr(this: *mut Blob) -> *mut u8 {
    // SAFETY: `this` is our blob.
    unsafe { (*this).data }
}
unsafe extern "system" fn blob_len(this: *mut Blob) -> usize {
    // SAFETY: `this` is our blob.
    unsafe { (*this).len }
}

#[repr(C)]
struct BlobVtable {
    qi: unsafe extern "system" fn(*mut Blob, *const [u8; 16], *mut *mut c_void) -> Hresult,
    add_ref: unsafe extern "system" fn(*mut Blob) -> u32,
    release: unsafe extern "system" fn(*mut Blob) -> u32,
    ptr: unsafe extern "system" fn(*mut Blob) -> *mut u8,
    len: unsafe extern "system" fn(*mut Blob) -> usize,
}

static BLOB_VTABLE: BlobVtable = BlobVtable {
    qi: blob_qi,
    add_ref: blob_ref,
    release: blob_ref,
    ptr: blob_ptr,
    len: blob_len,
};

pub struct Validator {
    // Fields drop in declaration order. Release calls code in this module.
    object: ComRef,
    _module: Module,
}

// SAFETY: the validator object is free-threaded (DXC's validator has no
// thread affinity); calls are serialised by `&mut self`.
unsafe impl Send for Validator {}

impl Validator {
    /// Where `dxil.dll` is looked for.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("LARP_DXIL") {
            return Some(p.into());
        }
        let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
        let mut versions: Vec<PathBuf> = std::fs::read_dir(&kits)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path().join(r"x64\dxil.dll"))
            .filter(|p| p.exists())
            .collect();
        versions.sort();
        versions.pop()
    }

    /// Loads `path`'s validator (or `dxil.dll` from the DLL search path).
    pub fn load(path: Option<&std::path::Path>) -> Result<Self, String> {
        let name: Vec<u16> = path
            .map_or_else(|| "dxil.dll".into(), |p| p.as_os_str().to_owned())
            .to_string_lossy()
            .encode_utf16()
            .chain([0])
            .collect();
        // SAFETY: plain Win32 calls with a NUL-terminated name.
        unsafe {
            let module = LoadLibraryW(name.as_ptr());
            if module.is_null() {
                return Err(format!("cannot load {}", String::from_utf16_lossy(&name)));
            }
            let library = Module::Library(module);
            let create = GetProcAddress(module, c"DxcCreateInstance".as_ptr().cast())
                .map(|proc| std::mem::transmute::<_, CreateInstance>(proc));
            Self::create(library, create)
        }
    }

    /// # Safety
    /// `create`, if present, must implement DxcCreateInstance and remain valid
    /// together with its COM interfaces for the lifetime of `module`.
    unsafe fn create(module: Module, create: Option<CreateInstance>) -> Result<Self, String> {
        let create = create.ok_or("dxil.dll lacks DxcCreateInstance")?;
        let mut object = ComRef::default();
        // SAFETY: the requested interface is IDxcValidator, owned by object.
        let hr = unsafe {
            create(
                &CLSID_DXC_VALIDATOR,
                &IID_IDXC_VALIDATOR,
                std::ptr::from_mut(&mut object.0).cast(),
            )
        };
        if hr < 0 || object.0.is_null() {
            return Err(format!("DxcCreateInstance(validator) failed: {hr:#x}"));
        }
        Ok(Self {
            object,
            _module: module,
        })
    }

    /// Validates `container` and signs it in place; the error text if it
    /// is rejected.
    pub fn validate(&mut self, container: &mut [u8]) -> Result<(), String> {
        let mut blob = Blob {
            vtable: &BLOB_VTABLE,
            data: container.as_mut_ptr(),
            len: container.len(),
        };
        // SAFETY: IDxcValidator::Validate (slot 3) with our blob; then
        // IDxcOperationResult GetStatus (3) and GetErrorBuffer (5), and
        // IDxcBlob GetBufferPointer (3) / GetBufferSize (4).
        unsafe {
            let mut result = ComRef::default();
            let validate: unsafe extern "system" fn(
                Object,
                *mut Blob,
                u32,
                *mut Object,
            ) -> Hresult = method(self.object.0, 3);
            let hr = validate(self.object.0, &mut blob, IN_PLACE_EDIT, &mut result.0);
            if hr < 0 || result.0.is_null() {
                return Err(format!("Validate failed: {hr:#x}"));
            }
            let mut status = 0;
            let get_status: unsafe extern "system" fn(Object, *mut Hresult) -> Hresult =
                method(result.0, 3);
            let hr = get_status(result.0, &mut status);
            if hr < 0 {
                return Err(format!("GetStatus failed: {hr:#x}"));
            }
            if status >= 0 {
                return Ok(());
            }
            let mut errors = ComRef::default();
            let get_errors: unsafe extern "system" fn(Object, *mut Object) -> Hresult =
                method(result.0, 5);
            if get_errors(result.0, &mut errors.0) >= 0 && !errors.0.is_null() {
                let text = error_text(&errors);
                if !text.is_empty() {
                    return Err(text);
                }
            }
            Err(format!("rejected ({status:#x})"))
        }
    }
}

/// # Safety
/// `blob` must own a non-null IDxcBlob whose non-null, nonempty buffer
/// (when its length fits in isize) is readable and immutable until Release.
unsafe fn error_text(blob: &ComRef) -> String {
    // SAFETY: IDxcBlob slots 3 and 4 describe the same live buffer.
    let (ptr, len) = unsafe {
        let ptr: unsafe extern "system" fn(Object) -> *const u8 = method(blob.0, 3);
        let len: unsafe extern "system" fn(Object) -> usize = method(blob.0, 4);
        (ptr(blob.0), len(blob.0))
    };
    if ptr.is_null() || len == 0 || len > isize::MAX as usize {
        return String::new();
    }
    // SAFETY: the borrowed blob keeps the checked buffer alive until copied.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    String::from_utf8_lossy(bytes)
        .trim_end_matches('\0')
        .trim()
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Case {
        create: Hresult,
        validate: Hresult,
        get_status: Hresult,
        status: Hresult,
        get_errors: Hresult,
        missing: bool,
        data: *const u8,
        len: usize,
        released: Vec<&'static str>,
    }

    thread_local! {
        static CASE: RefCell<Case> = RefCell::default();
    }

    #[repr(C)]
    struct Fake {
        table: *const usize,
        slots: [usize; 6],
        name: &'static str,
    }

    fn object(name: &'static str, methods: [usize; 3]) -> Object {
        let mut fake = Box::new(Fake {
            table: std::ptr::null(),
            slots: [0; 6],
            name,
        });
        fake.slots[2] = release as *const () as usize;
        fake.slots[3..].copy_from_slice(&methods);
        fake.table = fake.slots.as_ptr();
        Box::into_raw(fake).cast()
    }

    unsafe extern "system" fn release(this: Object) -> u32 {
        // SAFETY: each synthetic output transfers one Box to its ComRef.
        let fake = unsafe { Box::from_raw(this.cast::<Fake>()) };
        CASE.with_borrow_mut(|case| case.released.push(fake.name));
        0
    }

    unsafe extern "system" fn create(
        _: *const Guid,
        _: *const Guid,
        out: *mut *mut c_void,
    ) -> Hresult {
        // SAFETY: the caller supplies the validator output slot.
        unsafe { *out = object("validator", [validate as *const () as usize, 0, 0]).cast() };
        CASE.with_borrow(|case| case.create)
    }

    unsafe extern "system" fn validate(
        _: Object,
        _: *mut Blob,
        _: u32,
        out: *mut Object,
    ) -> Hresult {
        let methods = [
            get_status as *const () as usize,
            0,
            get_errors as *const () as usize,
        ];
        // SAFETY: the caller supplies the operation result output slot.
        unsafe { *out = object("result", methods) };
        CASE.with_borrow(|case| case.validate)
    }

    unsafe extern "system" fn get_status(_: Object, out: *mut Hresult) -> Hresult {
        CASE.with_borrow(|case| {
            // SAFETY: the caller supplies a writable status.
            unsafe { *out = case.status };
            case.get_status
        })
    }

    unsafe extern "system" fn get_errors(_: Object, out: *mut Object) -> Hresult {
        CASE.with_borrow(|case| {
            if !case.missing {
                let methods = [data as *const () as usize, len as *const () as usize, 0];
                // SAFETY: the caller supplies the blob output slot.
                unsafe { *out = object("blob", methods) };
            }
            case.get_errors
        })
    }

    unsafe extern "system" fn data(_: Object) -> *const u8 {
        CASE.with_borrow(|case| case.data)
    }

    unsafe extern "system" fn len(_: Object) -> usize {
        CASE.with_borrow(|case| case.len)
    }

    fn module() -> Module {
        Module::Mock(|| CASE.with_borrow_mut(|case| case.released.push("module")))
    }

    fn run(case: Case, expected: &[&str]) -> Result<(), String> {
        CASE.set(case);
        // SAFETY: our test vtables implement the slots used by Validator.
        let result = unsafe { Validator::create(module(), Some(create)) }
            .and_then(|mut validator| validator.validate(&mut []));
        CASE.with_borrow(|case| assert_eq!(case.released, expected));
        result
    }

    #[test]
    fn initialization_releases_partial_outputs_before_unloading() {
        CASE.set(Case::default());
        // SAFETY: a missing export cannot call into the module.
        assert!(unsafe { Validator::create(module(), None) }.is_err());
        CASE.with_borrow(|case| assert_eq!(case.released, ["module"]));
        let error = run(
            Case {
                create: -1,
                ..Case::default()
            },
            &["validator", "module"],
        );
        assert!(error.unwrap_err().contains("DxcCreateInstance"));
    }

    #[test]
    fn result_is_released_on_success_and_failed_calls() {
        let drops = &["result", "validator", "module"];
        run(Case::default(), drops).unwrap();
        let error = run(
            Case {
                validate: -1,
                ..Case::default()
            },
            drops,
        );
        assert!(error.unwrap_err().contains("Validate failed"));
        let error = run(
            Case {
                get_status: -1,
                ..Case::default()
            },
            drops,
        );
        assert!(error.unwrap_err().contains("GetStatus failed"));
    }

    #[test]
    fn rejection_copies_only_valid_diagnostics_and_releases_even_failed_outputs() {
        let missing = Case {
            status: -1,
            missing: true,
            ..Case::default()
        };
        let fallback = run(missing, &["result", "validator", "module"]).unwrap_err();
        assert!(fallback.starts_with("rejected"));
        let message = b" bad shader \0";
        let ptr = message.as_ptr();
        let drops = &["blob", "result", "validator", "module"];
        for (get_errors, data, len) in [
            (-1, ptr, message.len()),
            (0, std::ptr::null(), 1),
            (0, ptr, 0),
            (0, ptr, isize::MAX as usize + 1),
        ] {
            let case = Case {
                status: -1,
                get_errors,
                data,
                len,
                ..Case::default()
            };
            assert_eq!(run(case, drops).unwrap_err(), fallback);
        }
        let case = Case {
            status: -1,
            data: ptr,
            len: message.len(),
            ..Case::default()
        };
        assert_eq!(run(case, drops).unwrap_err(), "bad shader");
    }
}
