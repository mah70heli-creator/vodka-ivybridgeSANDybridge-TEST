//! Narrow port of iceboerg00/larp-amd fdfe2bd (GPL-3.0) via
//! VGLALALA/vodka-rdna bbd26617 (v1.2.3). Only the D3D12 call is in SEH.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

use larp_shader::HwStage;
use larp_shader::emit::host::{PipelineDesc, create_pipeline};
use windows::Win32::Graphics::Direct3D12::ID3D12PipelineState;
use windows::core::Result;

thread_local! {
    // The shared Host calls its creator synchronously on the preparation worker.
    // Keep only the container identity, never a driver blob or live pipeline key.
    static OFFLINE: std::cell::Cell<Option<(u64, HwStage)>> = const { std::cell::Cell::new(None) };
}

/// Identify the shader under test for one offline check, including replacements.
pub fn with_offline_shader<T>(hash: &str, stage: HwStage, check: impl FnOnce() -> T) -> T {
    struct Restore(Option<(u64, HwStage)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OFFLINE.set(self.0);
        }
    }
    let id = u64::from_str_radix(hash, 16).ok().filter(|_| hash.len() == 16);
    let _restore = Restore(OFFLINE.replace(id.map(|id| (id, stage))));
    check()
}

// Format only on a fault or an explicitly traced native call. The partner
// follows translate::check_pipeline and has no source container of its own.
#[cfg(any(test, feature = "diagnostics", all(windows, target_env = "msvc", target_arch = "x86_64")))]
fn shader_label(blob: Option<&str>) -> String {
    if blob.is_some() {
        return crate::pipeline::blobs::label_now();
    }
    let Some((hash, stage)) = OFFLINE.get() else {
        return "offline (container unavailable)".into();
    };
    let partner = match stage {
        HwStage::Cs => "",
        HwStage::Vs | HwStage::Ms => " + stub pixel",
        _ => " + stub vertex",
    };
    match crate::shader_replace::stage_name(stage) {
        Some(name) => format!("{name} container={hash:016x}{partner}"),
        None => format!("{stage:?} container={hash:016x}{partner}"),
    }
}

/// The offline host uses the selected hardware device. WARP uses the
/// shader crate's direct creator and never enters this function.
pub(crate) unsafe fn offline(desc: PipelineDesc<'_>) -> Result<ID3D12PipelineState> {
    #[cfg(feature = "diagnostics")]
    tracing::trace!(shaders = %shader_label(None), "offline pipeline: entering driver");
    // SAFETY: the offline host keeps the descriptor and its data live.
    let result = unsafe { create_inner(desc, None, "offline") };
    #[cfg(feature = "diagnostics")]
    tracing::trace!(shaders = %shader_label(None), success = result.is_ok(), "offline pipeline: driver returned");
    result
}

#[derive(Clone, Copy)]
struct Request {
    key: u128,
    startup: bool,
    asked: *const AtomicU64,
}

thread_local! {
    static REQUEST: Cell<Option<Request>> = const { Cell::new(None) };
}

/// A rejected load may be promoted to a draw before its fresh creation.
/// Recheck the atomic for each attempt, without taking a queue or map lock.
pub(crate) fn with_request<T>(key: &str, startup: bool, asked: &AtomicU64, build: impl FnOnce() -> T) -> T {
    struct Restore(Option<Request>);
    impl Drop for Restore {
        fn drop(&mut self) {
            REQUEST.set(self.0);
        }
    }
    let request = u128::from_str_radix(key, 16).ok().map(|key| Request { key, startup, asked });
    let _restore = Restore(REQUEST.replace(request));
    build()
}

fn observe<T>(
    observer: Option<&crate::pipeline::PsoObserver>,
    kind: &str,
    name: &str,
    mode: &str,
    call: impl FnOnce() -> T,
) -> T {
    let (Some(observer), Some(request)) = (observer, REQUEST.get()) else {
        return call();
    };
    // SAFETY: only with_request installs this pointer, on this thread,
    // with a live shared borrow through the call and restoration on unwind.
    // No pointer escapes to the observer.
    let speculative = request.startup && unsafe { (*request.asked).load(Ordering::Relaxed) == u64::MAX };
    let mut call = Some(call);
    let mut result = None;
    (observer.attempt)(request.key, speculative, kind, name, mode, &mut || {
        if let Some(call) = call.take() {
            result = Some(call());
        }
    });
    // Even a disabled or failing observer must never swallow a creation.
    result.unwrap_or_else(|| call.unwrap()())
}

/// The caller must supply a valid, live D3D12 descriptor and device.
pub(crate) unsafe fn create(
    desc: PipelineDesc<'_>,
    name: &str,
    mode: &str,
) -> Result<ID3D12PipelineState> {
    let kind = match &desc {
        PipelineDesc::Compute(..) => "compute",
        PipelineDesc::Graphics(..) => "graphics",
        PipelineDesc::Stream(..) => "stream",
    };
    observe(crate::pipeline::pso_observer(), kind, name, mode, || {
        // SAFETY: the caller keeps the descriptor and its data live for
        // both the native guard and the direct call.
        unsafe { create_inner(desc, Some(name), mode) }
    })
}

unsafe fn create_inner(
    desc: PipelineDesc<'_>,
    _blob: Option<&str>,
    _mode: &str,
) -> Result<ID3D12PipelineState> {
    #[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
    if crate::vendor::policy().compiler_guard {
        // SAFETY: same preconditions as the direct D3D12 call below.
        return unsafe { native::guarded(desc, _blob, _mode) };
    }
    // SAFETY: the caller keeps the referenced data alive.
    unsafe { create_pipeline(desc) }
}

#[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
mod native {
    use std::ffi::c_void;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::{GUID, HRESULT, Interface, Type};

    use super::{PipelineDesc, Result};

    #[repr(C)]
    #[derive(Default)]
    struct Fault {
        instruction: usize,
        module_base: usize,
        read_address: usize,
    }

    unsafe extern "C" {
        fn larp_guard_compute(
            device: *mut c_void,
            desc: *const D3D12_COMPUTE_PIPELINE_STATE_DESC,
            iid: *const GUID,
            out: *mut *mut c_void,
            fault: *mut Fault,
        ) -> HRESULT;
        fn larp_guard_graphics(
            device: *mut c_void,
            desc: *const D3D12_GRAPHICS_PIPELINE_STATE_DESC,
            iid: *const GUID,
            out: *mut *mut c_void,
            fault: *mut Fault,
        ) -> HRESULT;
        fn larp_guard_stream(
            device: *mut c_void,
            desc: *const D3D12_PIPELINE_STATE_STREAM_DESC,
            iid: *const GUID,
            out: *mut *mut c_void,
            fault: *mut Fault,
        ) -> HRESULT;
    }

    pub(super) unsafe fn guarded(
        desc: PipelineDesc<'_>,
        blob: Option<&str>,
        mode: &str,
    ) -> Result<ID3D12PipelineState> {
        let mut fault = Fault::default();
        let mut out = std::ptr::null_mut();
        let iid = &ID3D12PipelineState::IID;
        // SAFETY: each arm pairs the descriptor with its required COM
        // interface. The C shim makes one synchronous call, never into Rust.
        let hr = unsafe {
            match desc {
                PipelineDesc::Compute(device, d) => {
                    larp_guard_compute(device.as_raw(), d, iid, &mut out, &mut fault)
                }
                PipelineDesc::Graphics(device, d) => {
                    larp_guard_graphics(device.as_raw(), d, iid, &mut out, &mut fault)
                }
                PipelineDesc::Stream(device, d) => {
                    larp_guard_stream(device.as_raw(), d, iid, &mut out, &mut fault)
                }
            }
        };
        if fault.module_base != 0 {
            tracing::error!(
                mode,
                blob,
                shaders = %super::shader_label(blob),
                at = %format_args!("amdxc64.dll+{:#x}", fault.instruction - fault.module_base),
                read = %format_args!("{:#x}", fault.read_address),
                "host pipeline: driver shader compiler fault caught by LARP_COMPILER_GUARD (0xc0000005)"
            );
        }
        // SAFETY: this call requested ID3D12PipelineState.
        unsafe { finish(hr, out) }
    }

    // Preserve the exact HRESULT on ordinary failure and only take
    // ownership of a successfully returned interface, as windows-rs does.
    unsafe fn finish(hr: HRESULT, out: *mut c_void) -> Result<ID3D12PipelineState> {
        hr.ok()?;
        // SAFETY: a successful call returned the requested pipeline interface.
        unsafe { ID3D12PipelineState::from_abi(out) }
    }

    #[cfg(test)]
    mod tests {
        use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, HMODULE};
        use windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_RECORD;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

        use super::{Fault, finish};

        #[test]
        fn compiler_guard_preserves_failed_hresult_without_a_pipeline() {
            use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, E_OUTOFMEMORY};
            for hr in [E_FAIL, E_INVALIDARG, E_OUTOFMEMORY] {
                // SAFETY: no output interface is required for a failure.
                let result = unsafe { finish(hr, std::ptr::null_mut()) };
                assert_eq!(result.unwrap_err().code(), hr);
            }
        }

        #[test]
        fn compiler_guard_only_accepts_near_null_reads_in_the_compiler_image() {
            unsafe extern "C" {
                fn larp_compiler_filter(
                    record: *const EXCEPTION_RECORD,
                    compiler: HMODULE,
                    fault: *mut Fault,
                ) -> i32;
            }
            // Supply the test image as the expected module. No real fault,
            // driver, D3D12 device or invalid pointer dereference is needed.
            let image = unsafe { GetModuleHandleW(std::ptr::null()) };
            assert!(!image.is_null());
            let accepts = |r: &EXCEPTION_RECORD, module| {
                let mut fault = Fault::default();
                // SAFETY: the filter inspects a live synthetic record only.
                unsafe { larp_compiler_filter(r, module, &mut fault) == 1 }
            };
            // SAFETY: the record contains only integral fields and pointers.
            let mut r: EXCEPTION_RECORD = unsafe { std::mem::zeroed() };
            r.ExceptionCode = EXCEPTION_ACCESS_VIOLATION;
            r.ExceptionAddress = image.cast();
            r.NumberParameters = 2;
            r.ExceptionInformation[1] = 8;
            assert!(accepts(&r, image));
            assert!(!accepts(&r, std::ptr::null_mut()));
            let other = unsafe { GetModuleHandleW(windows::core::w!("ntdll.dll").as_ptr()) };
            assert!(!other.is_null() && other != image);
            assert!(!accepts(&r, other));
            for op in [1, 8] {
                r.ExceptionInformation[0] = op;
                assert!(!accepts(&r, image));
            }
            r.ExceptionInformation[0] = 0;
            r.ExceptionInformation[1] = 0x10000;
            assert!(!accepts(&r, image));
            r.ExceptionInformation[1] = 8;
            r.ExceptionFlags = 1;
            assert!(!accepts(&r, image));
            r.ExceptionFlags = 0;
            r.NumberParameters = 1;
            assert!(!accepts(&r, image));
            r.NumberParameters = 2;
            r.ExceptionCode = 0xe06d7363u32 as i32; // MSVC C++ exception
            assert!(!accepts(&r, image));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HwStage, shader_label, with_offline_shader};

    #[test]
    fn live_attempts_scope_exact_requests_and_observe_promotion_between_load_and_make() {
        use super::{AtomicU64, Ordering, observe, with_request};
        use crate::pipeline::PsoObserver;
        let observer = PsoObserver {
            defer: |_| false,
            drained: || {},
            attempt: |key, speculative, kind, name, mode, call| {
                assert_eq!(key, 42);
                assert_eq!(name, "blob");
                assert!(matches!(kind, "compute" | "graphics" | "stream"));
                assert_eq!(speculative, mode == "load");
                call();
                call(); // An observer cannot repeat the driver call.
            },
        };
        for kind in ["compute", "graphics", "stream"] {
            let asked = AtomicU64::new(u64::MAX);
            let mut attempts = 0;
            with_request("2a", true, &asked, || {
                let refused = observe(Some(&observer), kind, "blob", "load", || {
                    attempts += 1;
                    Err::<(), _>("rejected")
                });
                assert!(refused.is_err());
                asked.store(1, Ordering::Relaxed);
                observe(Some(&observer), kind, "blob", "make", || attempts += 1);
            });
            assert_eq!(attempts, 2);
            assert!(super::REQUEST.get().is_none());
        }
    }

    #[test]
    fn compiler_guard_offline_labels_only_the_checked_container_and_its_stub() {
        let hash = blake3::hash(b"");
        for (stage, expected) in [
            (HwStage::Cs, "compute container=af1349b9f5f9a1a6"),
            (HwStage::Vs, "vertex container=af1349b9f5f9a1a6 + stub pixel"),
            (HwStage::Ms, "mesh container=af1349b9f5f9a1a6 + stub pixel"),
            (HwStage::Ps, "pixel container=af1349b9f5f9a1a6 + stub vertex"),
        ] {
            let label = with_offline_shader(&hash.to_hex()[..16], stage, || shader_label(None));
            assert_eq!(label, expected);
        }
    }

    #[test]
    fn compiler_guard_offline_context_is_scoped_and_separate_from_live_labels() {
        let live = crate::pipeline::blobs::label_now();
        with_offline_shader("0000000000000002", HwStage::Cs, || {
            let outer = shader_label(None);
            assert_eq!(outer, "compute container=0000000000000002");
            let result = with_offline_shader("0098123456789abc", HwStage::Ps, || {
                assert_ne!(shader_label(None), outer);
                assert_eq!(shader_label(Some("driver blob")), live);
                Err::<(), _>("refused")
            });
            assert_eq!(result, Err("refused"));
            assert_eq!(shader_label(None), outer);
        });
        assert_eq!(shader_label(None), "offline (container unavailable)");
    }
}
