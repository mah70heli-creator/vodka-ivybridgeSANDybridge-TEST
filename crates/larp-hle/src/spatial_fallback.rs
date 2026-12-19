//! Diagnostic and fallback detour for the title's spatial audio endpoint
//! initializer (`larp_game::hooks::SpatialAudioInit`, `0x1E7_F580` on 1.0.2.1).
//!
//! On setups where the default playback device is a virtual audio router (such
//! as SteelSeries GG Sonar, #2451) or rejects `ISpatialAudioClient` (#3044),
//! the title's initializer returns 0, leaving `manager+0x52C == 0` and running
//! completely silent.
//!
//! Try the original initializer first. On failure, check which endpoints can
//! enumerate spatial formats and let the title select the actual format.
//! Retry the selected endpoint in stereo, then try other active outputs in
//! form-factor order. A failed stereo retry restores the original flag.
//!
//! The title calls the initializer again every 100 ms for as long as no
//! output starts (a playback device being removed, such as a controller's
//! headset jack). A pass that recovers nothing is not repeated for
//! [`RECOVERY_BACKOFF`], and the initializer is called again only on a
//! manager its cleanup left empty (see [`may_reenter`]).
//!
//! Adapted from larpcity/larp v1.3.0 (#3179 and #3794).

use std::cmp::Reverse;
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Signature of the title's spatial audio initializer (`0x1E7_F580` on 1.0.2.1).
///
/// Register layout verified from disassembly:
/// - `rcx`: `this`
/// - `rdx`: `IMMDevice*`
/// - `r8d`: `headphones` flag (`0` or `1`)
/// - `r9d`: `device_changed` flag (`0` or `1`)
/// - `[rsp+0x28]`: `config` pointer
/// - `eax`: `1` on success, `0` on failure
type SpatialInitFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, u32, u32, *const c_void) -> u32;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static FORCE_STEREO_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Installs the detour for [`larp_game::hooks::SpatialAudioInit`] before any
/// title thread runs.
///
/// # Safety
/// `base` is the mapped title image matching `spec`, and no title thread is
/// running yet.
pub unsafe fn install(
    base: usize,
    spec: &larp_game::hooks::SpatialAudioInit,
) -> Result<(), larp_loader::DetourError> {
    FORCE_STEREO_ADDR.store(base + spec.force_stereo_rva, Ordering::Release);
    // SAFETY: caller guarantees `base` matches `spec` and no title code runs yet.
    unsafe {
        larp_loader::detour(
            base + spec.init.rva,
            spec.init.entry,
            spec.init.rip_relative,
            hook_spatial_init as *const () as usize,
            &ORIGINAL,
        )
    }
}

/// Summary of an active render endpoint used by the pure candidate selector.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CandidateInfo {
    /// Index in the list of successfully retrieved devices.
    index: usize,
    /// Endpoint ID (`IMMDevice::GetId`), if readable.
    id: Option<String>,
    /// Friendly name (`PKEY_Device_FriendlyName`), if readable.
    friendly_name: Option<String>,
    /// `EndpointFormFactor` (`PKEY_AudioEndpoint_FormFactor`), if readable.
    form_factor: Option<u32>,
    /// Whether `Activate(ISpatialAudioClient)` and format enumeration succeeded.
    spatial_ok: bool,
    /// Number of formats returned by `IAudioFormatEnumerator::GetCount`.
    format_count: u32,
}

/// Priority tier for Windows `EndpointFormFactor` values.
///
/// Lower values are preferred:
/// - `0`: `Headphones` (3), `Headset` (5)
/// - `1`: `Speakers` (1)
/// - `2`: Other known physical outputs (`LineLevel` 2, `Handset` 6,
///   `UnknownDigitalPassthrough` 7, `SPDIF` 8, `DigitalAudioDisplayDevice` 9)
/// - `3`: `RemoteNetworkDevice` (0), `UnknownFormFactor` (10), unreadable, or
///   virtual endpoints
fn form_factor_rank(form_factor: Option<u32>) -> u8 {
    match form_factor {
        Some(3 | 5) => 0,
        Some(1) => 1,
        Some(2 | 6 | 7 | 8 | 9) => 2,
        _ => 3,
    }
}

/// Maps `EndpointFormFactor` to the title's `headphones` argument (`r8d`),
/// preserving `original_headphones` when the form factor is unknown/unreadable.
fn headphones_flag_for_form_factor(form_factor: Option<u32>, original_headphones: u32) -> u32 {
    match form_factor {
        Some(3 | 5) => 1,
        Some(1 | 2 | 7 | 8 | 9) => 0,
        _ => original_headphones,
    }
}

/// Filters and orders active render endpoint candidates for spatial fallback.
///
/// Skips:
/// - the already-failed selected endpoint ID (if known)
/// - any endpoint that failed `ISpatialAudioClient` activation or reported 0
///   supported audio object formats
///
/// Orders viable endpoints by:
/// 1. Physical form factor tier (`Headphones`/`Headset` -> `Speakers` ->
///    other physical outputs -> `UnknownFormFactor`/virtual)
/// 2. Higher supported spatial format count first
/// 3. Original enumeration index as a deterministic tie-breaker
fn rank_fallback_candidates(candidates: &[CandidateInfo], failed_id: Option<&str>) -> Vec<usize> {
    let mut viable: Vec<&CandidateInfo> = candidates
        .iter()
        .filter(|c| c.spatial_ok && c.format_count > 0)
        .filter(|c| match (failed_id, c.id.as_deref()) {
            (Some(bad), Some(id)) => !id.eq_ignore_ascii_case(bad),
            _ => true,
        })
        .collect();
    viable.sort_by_key(|c| {
        (
            form_factor_rank(c.form_factor),
            Reverse(c.format_count),
            c.index,
        )
    });
    viable.into_iter().map(|c| c.index).collect()
}

/// Temporarily sets `*force_stereo_ptr = 1` when it is currently `0`, runs
/// `call`, and restores the previous byte if `call` fails (`ret & 0xFF == 0`).
///
/// Returns `0` without calling `call` if `force_stereo_ptr` is null or already
/// non-zero.
///
/// # Safety
/// If non-null, `force_stereo_ptr` must point to a valid, writable `u8`.
unsafe fn retry_with_force_stereo<F>(force_stereo_ptr: *mut u8, call: F) -> u32
where
    F: FnOnce() -> u32,
{
    if force_stereo_ptr.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees `force_stereo_ptr` is valid and writable.
    let prev = unsafe { force_stereo_ptr.read_volatile() };
    if prev != 0 {
        return 0;
    }
    // SAFETY: as above.
    unsafe { force_stereo_ptr.write_volatile(1) };
    let ret = call();
    if ret & 0xFF == 0 {
        // SAFETY: as above.
        unsafe { force_stereo_ptr.write_volatile(prev) };
    }
    ret
}

// Only the low byte of each flag is meaningful to diagnostics. Leave the
// full register values untouched when forwarding calls to the title.
fn logged_flag(raw: u32) -> u8 {
    raw as u8
}

/// The manager's count of spatial streams, and of audio rings.
const STREAM_COUNT: usize = 0x4FC;
const RING_COUNT: usize = 0x52C;

/// The manager's stream and ring counts, or `None` for a null manager.
///
/// # Safety
/// A non-null `this` is the title's audio manager (readable through
/// `RING_COUNT + 4`), as the initializer is given it.
unsafe fn manager_counts(this: *const c_void) -> Option<(u32, u32)> {
    if this.is_null() {
        return None;
    }
    let at = |offset: usize| {
        // SAFETY: inside the manager, per the caller; the counts are 4-byte
        // fields, read unaligned so no alignment is assumed of `this`.
        unsafe { this.cast::<u8>().add(offset).cast::<u32>().read_unaligned() }
    };
    Some((at(STREAM_COUNT), at(RING_COUNT)))
}

/// Whether the initializer may be called again on `this`. Every failure exit
/// of the title's initializer runs its cleanup, which zeroes both counts. A
/// manager entered with rings left over runs into the title's ring teardown,
/// which frees the same buffer again and again: so the fallback calls it only
/// on a manager its cleanup left empty, and says why when it does not.
///
/// # Safety
/// As [`manager_counts`].
unsafe fn may_reenter(this: *const c_void) -> bool {
    // SAFETY: forwarded from the caller.
    match unsafe { manager_counts(this) } {
        Some((0, 0)) => true,
        Some((streams, rings)) => {
            tracing::warn!(
                streams,
                rings,
                "audio: spatial fallback stopped: the failed init left audio state behind, so the title is not called again"
            );
            false
        }
        None => {
            tracing::warn!("audio: spatial fallback stopped: no audio manager");
            false
        }
    }
}

/// How long the fallback leaves a failing initializer to the title alone
/// after a pass that recovered nothing.
const RECOVERY_BACKOFF: Duration = Duration::from_secs(2);

/// When the last recovery pass that recovered nothing ended, and whether a
/// pass is running now.
#[derive(Default)]
struct Backoff {
    failed_at: Option<Instant>,
    /// Set while a pass runs, so a second caller (another thread, or the
    /// title re-entering) neither enumerates endpoints nor calls the title's
    /// initializer alongside it.
    in_progress: bool,
}

impl Backoff {
    fn waiting(&self, now: Instant) -> bool {
        self.failed_at
            .is_some_and(|at| now.saturating_duration_since(at) < RECOVERY_BACKOFF)
    }
}

static BACKOFF: Mutex<Backoff> = Mutex::new(Backoff { failed_at: None, in_progress: false });

/// Clears [`Backoff::in_progress`] when the pass that set it ends, by return
/// or by panic.
struct PassRunning<'a>(&'a Mutex<Backoff>);

impl Drop for PassRunning<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).in_progress = false;
    }
}

/// Runs a recovery `pass`, unless one is already running or one that
/// recovered nothing ended less than [`RECOVERY_BACKOFF`] before; then
/// returns `failure`, the title's own result. `clock` is read before and
/// after the pass.
fn with_backoff(
    backoff: &Mutex<Backoff>,
    clock: impl Fn() -> Instant,
    failure: u32,
    pass: impl FnOnce() -> u32,
) -> u32 {
    let state = || backoff.lock().unwrap_or_else(PoisonError::into_inner);
    let running = {
        let mut state = state();
        if state.in_progress || state.waiting(clock()) {
            return failure;
        }
        state.in_progress = true;
        PassRunning(backoff)
    };
    let ret = pass();
    let recovered = ret & 0xFF != 0;
    state().failed_at = (!recovered).then(&clock);
    drop(running);
    if !recovered {
        tracing::info!(
            "audio: spatial fallback found no working output; the next attempt is in {} s",
            RECOVERY_BACKOFF.as_secs()
        );
    }
    ret
}

#[cfg(not(windows))]
unsafe fn endpoint_id(_device: *mut c_void) -> Option<String> {
    None
}

unsafe extern "system" fn hook_spatial_init(
    this: *mut c_void,
    device: *mut c_void,
    headphones: u32,
    device_changed: u32,
    config: *const c_void,
) -> u32 {
    let orig_addr = ORIGINAL.load(Ordering::Acquire);
    if orig_addr == 0 {
        return 0;
    }
    // SAFETY: `ORIGINAL` holds the trampoline created by `larp_loader::detour`
    // for `SpatialInitFn`.
    let orig: SpatialInitFn = unsafe { std::mem::transmute(orig_addr) };

    if logged_flag(device_changed) != 0 {
        // Said before the title opens the new endpoint, so a fault inside
        // that call still names the device it was given.
        // SAFETY: the title's `IMMDevice*` (or null), live for this call.
        let id = unsafe { endpoint_id(device) };
        tracing::info!(
            endpoint_id = id.as_deref().unwrap_or("<unknown>"),
            headphones = logged_flag(headphones),
            "audio: the title is moving its spatial output to a changed playback device"
        );
    }
    let started = Instant::now();
    // SAFETY: forwarding the title's exact arguments to the original function.
    let ret = unsafe { orig(this, device, headphones, device_changed, config) };
    if ret & 0xFF != 0 {
        BACKOFF.lock().unwrap_or_else(PoisonError::into_inner).failed_at = None;
        // Said each time (the start, and each change of playback device): a
        // report of missing sounds otherwise cannot tell this path from the
        // fallback below (#3794).
        tracing::info!(
            headphones = logged_flag(headphones),
            device_changed = logged_flag(device_changed),
            init_us = started.elapsed().as_micros() as u64,
            "audio: the title set up its spatial output on the selected endpoint (no fallback)"
        );
        return ret;
    }

    // Failure path: guard against any panic unwinding across the FFI boundary.
    #[cfg(windows)]
    {
        with_backoff(&BACKOFF, Instant::now, ret, || {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // SAFETY: inside the title's audio init call with valid arguments.
                unsafe {
                    recover_spatial_init(orig, this, device, headphones, device_changed, config, started)
                }
            })) {
                Ok(recovered) => recovered,
                Err(_) => {
                    tracing::warn!("audio: panic during spatial audio fallback recovery");
                    0
                }
            }
        })
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Outcome of the read-only `ISpatialAudioClient` diagnostic probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpatialStep {
    ActivateFailed(u32),
    EnumeratorFailed(u32),
    GetCountFailed(u32),
    EmptyFormats,
    FormatsAvailable { format_count: u32 },
}

impl SpatialStep {
    /// Returns `(failing_step, optional_hresult, spatial_format_count)`.
    /// A successful probe cannot identify which later step failed in the title.
    fn summary(&self) -> (&'static str, Option<u32>, u32) {
        match *self {
            Self::ActivateFailed(hr) => ("Activate(ISpatialAudioClient)", Some(hr), 0),
            Self::EnumeratorFailed(hr) => ("GetSupportedAudioObjectFormatEnumerator", Some(hr), 0),
            Self::GetCountFailed(hr) => ("IAudioFormatEnumerator::GetCount", Some(hr), 0),
            Self::EmptyFormats => ("IAudioFormatEnumerator::GetCount(0)", None, 0),
            Self::FormatsAvailable { format_count } => (
                "spatial formats available (exact initialization failure unavailable)",
                None,
                format_count,
            ),
        }
    }

    fn ready(&self) -> bool {
        matches!(self, Self::FormatsAvailable { format_count } if *format_count > 0)
    }

    fn format_count(&self) -> u32 {
        match *self {
            Self::FormatsAvailable { format_count } => format_count,
            _ => 0,
        }
    }
}

#[cfg(windows)]
mod win_probe {
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, ISpatialAudioClient,
        MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
    use windows::Win32::System::Variant::{VT_LPWSTR, VT_UI4};
    use windows::core::{GUID, Interface};

    use super::{
        CandidateInfo, FORCE_STEREO_ADDR, SpatialInitFn, SpatialStep,
        headphones_flag_for_form_factor, may_reenter, rank_fallback_candidates,
        retry_with_force_stereo,
    };

    /// `PKEY_Device_FriendlyName`.
    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    /// `PKEY_AudioEndpoint_FormFactor`.
    const PKEY_AUDIO_ENDPOINT_FORM_FACTOR: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e),
        pid: 0,
    };

    struct DeviceProbe {
        id: Option<String>,
        friendly_name: Option<String>,
        form_factor: Option<u32>,
        spatial: SpatialStep,
    }

    /// The endpoint id (`IMMDevice::GetId`), if readable.
    ///
    /// # Safety
    /// `device` must be a valid COM `IMMDevice` interface pointer.
    unsafe fn device_id(device: &IMMDevice) -> Option<String> {
        // SAFETY: valid COM interface; `GetId` allocates with CoTaskMemAlloc.
        unsafe {
            device.GetId().ok().and_then(|pwstr| {
                if pwstr.is_null() {
                    return None;
                }
                let s = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const c_void));
                s
            })
        }
    }

    /// The endpoint id of the title's `IMMDevice*`, if it is not null and
    /// says one.
    ///
    /// # Safety
    /// `device` is null or a valid `IMMDevice` for the duration of the call.
    pub(super) unsafe fn endpoint_id(device: *mut c_void) -> Option<String> {
        // SAFETY: per the caller; borrowed, so no reference is released.
        let borrowed = unsafe { IMMDevice::from_raw_borrowed(&device) }?;
        // SAFETY: as above.
        unsafe { device_id(borrowed) }
    }

    /// Probes an `IMMDevice` for diagnostics and spatial capability.
    ///
    /// # Safety
    /// `device` must be a valid COM `IMMDevice` interface pointer.
    unsafe fn probe_device(device: &IMMDevice) -> DeviceProbe {
        // SAFETY: as above.
        let id = unsafe { device_id(device) };

        let mut friendly_name = None;
        let mut form_factor = None;
        // SAFETY: read-only property store; PROPVARIANTs cleared after reading.
        if let Ok(store) = unsafe { device.OpenPropertyStore(STGM_READ) } {
            if let Ok(mut val) = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) } {
                // SAFETY: `val` is an initialized PROPVARIANT returned by `GetValue`.
                unsafe {
                    let inner = &val.Anonymous.Anonymous;
                    if inner.vt == VT_LPWSTR && !inner.Anonymous.pwszVal.is_null() {
                        friendly_name = inner.Anonymous.pwszVal.to_string().ok();
                    }
                    let _ = PropVariantClear(&mut val);
                }
            }
            if let Ok(mut val) = unsafe { store.GetValue(&PKEY_AUDIO_ENDPOINT_FORM_FACTOR) } {
                // SAFETY: `val` is an initialized PROPVARIANT returned by `GetValue`.
                unsafe {
                    let inner = &val.Anonymous.Anonymous;
                    if inner.vt == VT_UI4 {
                        form_factor = Some(inner.Anonymous.ulVal);
                    }
                    let _ = PropVariantClear(&mut val);
                }
            }
        }

        // Only check that at least one format exists. The first format need
        // not be the one the title selects, especially on a stereo retry.
        // SAFETY: probing ISpatialAudioClient on the endpoint.
        let spatial = unsafe {
            match device.Activate::<ISpatialAudioClient>(CLSCTX_ALL, None) {
                Err(e) => SpatialStep::ActivateFailed(e.code().0 as u32),
                Ok(client) => match client.GetSupportedAudioObjectFormatEnumerator() {
                    Err(e) => SpatialStep::EnumeratorFailed(e.code().0 as u32),
                    Ok(enumerator) => match enumerator.GetCount() {
                        Err(e) => SpatialStep::GetCountFailed(e.code().0 as u32),
                        Ok(0) => SpatialStep::EmptyFormats,
                        Ok(format_count) => SpatialStep::FormatsAvailable { format_count },
                    },
                },
            }
        };

        DeviceProbe {
            id,
            friendly_name,
            form_factor,
            spatial,
        }
    }

    /// Diagnoses the failed selected endpoint and attempts recovery via
    /// force-stereo retry and active physical endpoint fallback.
    ///
    /// # Safety
    /// Called from `hook_spatial_init` with the title's live arguments.
    pub(super) unsafe fn recover_spatial_init(
        orig: SpatialInitFn,
        this: *mut c_void,
        device: *mut c_void,
        headphones: u32,
        device_changed: u32,
        config: *const c_void,
        started: std::time::Instant,
    ) -> u32 {
        // SAFETY (each `may_reenter`): `this` is the title's manager, as the
        // initializer was given it.
        if !unsafe { may_reenter(this) } {
            return 0;
        }
        let force_stereo_ptr = FORCE_STEREO_ADDR.load(Ordering::Acquire) as *mut u8;
        let mut failed_id: Option<String> = None;

        // SAFETY: the caller owns this IMMDevice for the duration of the call.
        if let Some(borrowed) = unsafe { IMMDevice::from_raw_borrowed(&device) } {
            let probe = unsafe { probe_device(borrowed) };
            let (failing_step, hr, fmt_count) = probe.spatial.summary();
            let hr_desc = match hr {
                Some(code) => format!("0x{code:08x}"),
                None => "unavailable".to_string(),
            };
            tracing::warn!(
                endpoint = probe.friendly_name.as_deref().unwrap_or("<unknown>"),
                endpoint_id = probe.id.as_deref().unwrap_or("<unknown>"),
                form_factor = ?probe.form_factor,
                failing_step,
                hresult = %hr_desc,
                spatial_formats = fmt_count,
                "audio: spatial init failed on selected endpoint"
            );

            // Same-device stereo retry if ISpatialAudioClient itself works.
            if probe.spatial.ready() {
                if !unsafe { may_reenter(this) } {
                    return 0;
                }
                let ret = unsafe {
                    retry_with_force_stereo(force_stereo_ptr, || {
                        orig(this, device, headphones, device_changed, config)
                    })
                };
                if ret & 0xFF != 0 {
                    tracing::info!(
                        endpoint = probe.friendly_name.as_deref().unwrap_or("<unknown>"),
                        headphones = super::logged_flag(headphones),
                        device_changed = super::logged_flag(device_changed),
                        init_us = started.elapsed().as_micros() as u64,
                        "audio: recovered spatial audio on selected endpoint with force_stereo=1"
                    );
                    return ret;
                }
            }

            failed_id = probe.id;
        } else {
            tracing::warn!("audio: spatial init failed with null IMMDevice");
        }

        // Enumerate active render endpoints and try viable spatial fallbacks.
        let Ok(enumerator) = (unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        }) else {
            tracing::warn!("audio: spatial fallback could not create IMMDeviceEnumerator");
            return 0;
        };
        let Ok(collection) =
            (unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) })
        else {
            tracing::warn!("audio: spatial fallback could not enumerate active render endpoints");
            return 0;
        };
        let count = unsafe { collection.GetCount() }.unwrap_or(0);
        if count == 0 {
            return 0;
        }

        let mut devices: Vec<IMMDevice> = Vec::with_capacity(count as usize);
        let mut candidates: Vec<CandidateInfo> = Vec::with_capacity(count as usize);
        for i in 0..count {
            let Ok(dev) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            if dev.as_raw() == device {
                continue;
            }
            let probe = unsafe { probe_device(&dev) };
            let index = devices.len();
            candidates.push(CandidateInfo {
                index,
                id: probe.id,
                friendly_name: probe.friendly_name,
                form_factor: probe.form_factor,
                spatial_ok: probe.spatial.ready(),
                format_count: probe.spatial.format_count(),
            });
            devices.push(dev);
        }

        let order = rank_fallback_candidates(&candidates, failed_id.as_deref());
        for idx in order {
            let dev = &devices[idx];
            let info = &candidates[idx];
            let fallback_headphones = headphones_flag_for_form_factor(info.form_factor, headphones);
            let raw = dev.as_raw();
            if !unsafe { may_reenter(this) } {
                return 0;
            }
            // SAFETY: `dev` stays alive for the duration of `orig`; if the
            // title retains it, COM AddRef owns its reference.
            let ret = unsafe { orig(this, raw, fallback_headphones, device_changed, config) };
            if ret & 0xFF != 0 {
                tracing::info!(
                    endpoint = info.friendly_name.as_deref().unwrap_or("<unknown>"),
                    endpoint_id = info.id.as_deref().unwrap_or("<unknown>"),
                    form_factor = ?info.form_factor,
                    headphones = super::logged_flag(fallback_headphones),
                    device_changed = super::logged_flag(device_changed),
                    init_us = started.elapsed().as_micros() as u64,
                    "audio: recovered spatial audio using fallback endpoint"
                );
                return ret;
            }
            if !unsafe { may_reenter(this) } {
                return 0;
            }
            let stereo_ret = unsafe {
                retry_with_force_stereo(force_stereo_ptr, || {
                    orig(this, raw, fallback_headphones, device_changed, config)
                })
            };
            if stereo_ret & 0xFF != 0 {
                tracing::info!(
                    endpoint = info.friendly_name.as_deref().unwrap_or("<unknown>"),
                    endpoint_id = info.id.as_deref().unwrap_or("<unknown>"),
                    form_factor = ?info.form_factor,
                    headphones = super::logged_flag(fallback_headphones),
                    device_changed = super::logged_flag(device_changed),
                    init_us = started.elapsed().as_micros() as u64,
                    "audio: recovered spatial audio using fallback endpoint with force_stereo=1"
                );
                return stereo_ret;
            }
        }

        0
    }
}

#[cfg(windows)]
use win_probe::{endpoint_id, recover_spatial_init};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_only_the_flag_bytes_and_forwards_the_original_arguments() {
        const HEADPHONES: u32 = 2622041089;
        const CHANGED: u32 = 905682688;
        assert_eq!(logged_flag(HEADPHONES), 1);
        assert_eq!(logged_flag(CHANGED), 0);
        assert_eq!(logged_flag(CHANGED + 1), 1);

        unsafe extern "system" fn init(
            this: *mut c_void,
            device: *mut c_void,
            headphones: u32,
            changed: u32,
            config: *const c_void,
        ) -> u32 {
            // SAFETY: the test passes its own counter for the duration of the call.
            unsafe { *this.cast::<usize>() += 1 };
            if device.is_null()
                && headphones == HEADPHONES
                && changed == CHANGED
                && config.is_null()
            {
                0x101
            } else {
                1
            }
        }
        let mut calls = 0usize;
        let _hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = ORIGINAL.swap(init as *const () as usize, Ordering::AcqRel);
        // SAFETY: the test initializer accepts a counter and null opaque arguments.
        let result = unsafe {
            hook_spatial_init(
                (&raw mut calls).cast(),
                std::ptr::null_mut(),
                HEADPHONES,
                CHANGED,
                std::ptr::null(),
            )
        };
        ORIGINAL.store(saved, Ordering::Release);
        assert_eq!(result, 0x101);
        assert_eq!(calls, 1);
    }

    /// Tests that put their own initializer behind the hook.
    static HOOK: Mutex<()> = Mutex::new(());

    /// A stand-in for the title's audio manager with the two counts set.
    #[repr(C, align(16))]
    struct Manager([u8; 0x540]);

    fn manager(streams: u32, rings: u32) -> Manager {
        let mut m = Manager([0; 0x540]);
        m.0[STREAM_COUNT..STREAM_COUNT + 4].copy_from_slice(&streams.to_le_bytes());
        m.0[RING_COUNT..RING_COUNT + 4].copy_from_slice(&rings.to_le_bytes());
        m
    }

    #[test]
    fn manager_counts_read_both_fields_and_refuse_a_null_manager() {
        let m = manager(0x0102_0304, 7);
        // SAFETY: a full stand-in manager, or null.
        unsafe {
            assert_eq!(manager_counts(m.0.as_ptr().cast()), Some((0x0102_0304, 7)));
            assert_eq!(manager_counts(std::ptr::null()), None);
            assert!(may_reenter(manager(0, 0).0.as_ptr().cast()));
            assert!(!may_reenter(std::ptr::null()));
            for (streams, rings) in [(1, 0), (0, 1), (2, 3)] {
                assert!(!may_reenter(manager(streams, rings).0.as_ptr().cast()));
            }
        }
    }

    /// A manager the failed init left with streams or rings makes the
    /// fallback stop before it probes, enumerates or calls the title again,
    /// both when entered directly and behind the hook.
    #[cfg(windows)]
    #[test]
    fn leftover_streams_or_rings_mean_no_extra_initializer_call() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn failing(
            _: *mut c_void,
            _: *mut c_void,
            _: u32,
            _: u32,
            _: *const c_void,
        ) -> u32 {
            CALLS.fetch_add(1, Ordering::SeqCst);
            0x100
        }
        for (streams, rings) in [(0, 1), (1, 0), (4, 2)] {
            let mut m = manager(streams, rings);
            // SAFETY: a full stand-in manager; the device is null.
            let ret = unsafe {
                recover_spatial_init(
                    failing,
                    m.0.as_mut_ptr().cast(),
                    std::ptr::null_mut(),
                    1,
                    0,
                    std::ptr::null(),
                    Instant::now(),
                )
            };
            assert_eq!(ret, 0);
        }
        assert_eq!(CALLS.load(Ordering::SeqCst), 0);

        let _hook = HOOK.lock().unwrap_or_else(PoisonError::into_inner);
        let saved = ORIGINAL.swap(failing as *const () as usize, Ordering::AcqRel);
        BACKOFF.lock().unwrap_or_else(PoisonError::into_inner).failed_at = None;
        let mut m = manager(0, 1);
        for _ in 0..2 {
            // SAFETY: a full stand-in manager, a null device and config; the
            // changed flag's low byte is 0, so no endpoint is queried.
            let ret = unsafe {
                hook_spatial_init(m.0.as_mut_ptr().cast(), std::ptr::null_mut(), 0, 0x100, std::ptr::null())
            };
            assert_eq!(ret & 0xFF, 0);
        }
        BACKOFF.lock().unwrap_or_else(PoisonError::into_inner).failed_at = None;
        ORIGINAL.store(saved, Ordering::Release);
        // Only the title's own two calls.
        assert_eq!(CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_pass_that_recovers_nothing_is_not_repeated_for_two_seconds() {
        use std::cell::Cell;

        let backoff = Mutex::new(Backoff::default());
        let t0 = Instant::now();
        let passes = Cell::new(0);
        let attempt = |at: Instant, result: u32| {
            with_backoff(&backoff, || at, 0x100, || {
                passes.set(passes.get() + 1);
                result
            })
        };
        let ms = Duration::from_millis;

        // Two failures 100 ms apart: one enumeration, then the title's own
        // failure is returned as it is.
        assert_eq!(attempt(t0, 0), 0);
        assert_eq!(attempt(t0 + ms(100), 0), 0x100);
        assert_eq!(attempt(t0 + ms(1_999), 1), 0x100);
        assert_eq!(passes.get(), 1);
        // Tried again from two seconds on.
        assert_eq!(attempt(t0 + RECOVERY_BACKOFF, 0), 0);
        assert_eq!(passes.get(), 2);
        assert_eq!(attempt(t0 + ms(4_000), 1), 1);
        assert_eq!(passes.get(), 3);
        // A recovery clears the wait: the next failure is tried at once.
        assert_eq!(attempt(t0 + ms(4_100), 0), 0);
        assert_eq!(passes.get(), 4);
    }

    /// While a pass runs, a second call (from another thread, or re-entered
    /// from inside the pass) returns the title's failure without its own
    /// pass; the flag is released when the pass returns or panics.
    #[test]
    fn a_second_call_during_a_pass_does_not_run_another() {
        use std::sync::mpsc;

        let backoff = Mutex::new(Backoff::default());
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        // Re-entered from inside the pass.
        let nested = with_backoff(&backoff, || t0, 0x100, || {
            with_backoff(&backoff, || t0, 0x200, || unreachable!("a nested pass ran"))
        });
        assert_eq!(nested, 0x200);
        assert!(!backoff.lock().unwrap().in_progress);

        // From another thread while the first pass is held open.
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let shared = &backoff;
        let other = std::thread::scope(|scope| {
            let first = scope.spawn(move || {
                with_backoff(shared, || t0 + ms(10_000), 0x100, || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    1
                })
            });
            entered_rx.recv().unwrap();
            let other = with_backoff(&backoff, || t0 + ms(10_000), 0x300, || unreachable!("passes overlapped"));
            release_tx.send(()).unwrap();
            assert_eq!(first.join().unwrap(), 1);
            other
        });
        assert_eq!(other, 0x300);
        assert!(!backoff.lock().unwrap().in_progress);

        // A panicking pass releases the flag too; the next call runs.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_backoff(&backoff, || t0 + ms(20_000), 0x100, || panic!("pass failed"))
        }));
        assert!(panicked.is_err());
        assert!(!backoff.lock().unwrap_or_else(PoisonError::into_inner).in_progress);
        assert_eq!(with_backoff(&backoff, || t0 + ms(20_000), 0x100, || 1), 1);
    }

    fn cand(
        index: usize,
        id: &str,
        name: &str,
        form_factor: Option<u32>,
        spatial_ok: bool,
        format_count: u32,
    ) -> CandidateInfo {
        CandidateInfo {
            index,
            id: Some(id.to_string()),
            friendly_name: Some(name.to_string()),
            form_factor,
            spatial_ok,
            format_count,
        }
    }

    #[test]
    fn skips_failed_virtual_sonar_and_ranks_physical_endpoints_first() {
        let candidates = vec![
            // Default virtual Sonar endpoint that failed.
            cand(
                0,
                "{sonar-game}",
                "SteelSeries Sonar - Gaming",
                Some(10),
                true,
                4,
            ),
            // Broken virtual cable (no spatial support).
            cand(
                1,
                "{vb-cable}",
                "CABLE Input (VB-Audio)",
                Some(10),
                false,
                0,
            ),
            // Unknown virtual endpoint that supports spatial.
            cand(
                2,
                "{sonar-chat}",
                "SteelSeries Sonar - Chat",
                Some(10),
                true,
                8,
            ),
            // HDMI monitor audio.
            cand(
                3,
                "{hdmi}",
                "NVIDIA High Definition Audio",
                Some(9),
                true,
                4,
            ),
            // Desktop speakers.
            cand(
                4,
                "{speakers}",
                "Speakers (Realtek Audio)",
                Some(1),
                true,
                2,
            ),
            // Physical headset (highest priority).
            cand(
                5,
                "{headset}",
                "Headphones (Arctis Nova Pro)",
                Some(3),
                true,
                2,
            ),
            // Endpoint with 0 formats must be excluded.
            cand(6, "{empty}", "Empty Spatial", Some(5), true, 0),
        ];

        let order = rank_fallback_candidates(&candidates, Some("{SONAR-GAME}"));
        assert_eq!(order, vec![5, 4, 3, 2]);
    }

    #[test]
    fn ties_within_same_form_factor_prefer_higher_format_count_then_index() {
        let candidates = vec![
            cand(0, "{hp-a}", "Headphones A", Some(3), true, 2),
            cand(1, "{hp-b}", "Headset B", Some(5), true, 6),
            cand(2, "{hp-c}", "Headphones C", Some(3), true, 6),
        ];
        let order = rank_fallback_candidates(&candidates, None);
        assert_eq!(order, vec![1, 2, 0]);
    }

    #[test]
    fn headphones_flag_matches_form_factor_or_preserves_original() {
        assert_eq!(headphones_flag_for_form_factor(Some(3), 0), 1);
        assert_eq!(headphones_flag_for_form_factor(Some(5), 0), 1);
        assert_eq!(headphones_flag_for_form_factor(Some(1), 1), 0);
        assert_eq!(headphones_flag_for_form_factor(Some(9), 1), 0);
        assert_eq!(headphones_flag_for_form_factor(Some(10), 1), 1);
        assert_eq!(headphones_flag_for_form_factor(None, 0), 0);
        for form_factor in [None, Some(10)] {
            let raw = headphones_flag_for_form_factor(form_factor, 0x1234_5601);
            assert_eq!(raw, 0x1234_5601);
            assert_eq!(logged_flag(raw), 1);
        }
    }

    #[test]
    fn force_stereo_retry_restores_on_failure_and_keeps_on_success() {
        let mut flag: u8 = 0;

        // Failed retry must restore flag back to 0.
        let r_fail = unsafe {
            retry_with_force_stereo(&raw mut flag, || {
                assert_eq!(flag, 1);
                0x100
            })
        };
        assert_eq!(r_fail, 0x100);
        assert_eq!(flag, 0);

        // Successful retry returns non-zero and keeps flag at 1.
        let r_ok = unsafe {
            retry_with_force_stereo(&raw mut flag, || {
                assert_eq!(flag, 1);
                1
            })
        };
        assert_eq!(r_ok, 1);
        assert_eq!(flag, 1);

        // When flag is already non-zero, retry is skipped.
        let mut called = false;
        let r_skip = unsafe {
            retry_with_force_stereo(&mut flag, || {
                called = true;
                1
            })
        };
        assert_eq!(r_skip, 0);
        assert!(!called);
        assert_eq!(flag, 1);

        // Null pointer is a safe no-op.
        let r_null = unsafe { retry_with_force_stereo(std::ptr::null_mut(), || 1) };
        assert_eq!(r_null, 0);
    }

    #[test]
    fn probe_does_not_invent_a_hresult_for_a_later_failure() {
        assert_eq!(
            SpatialStep::ActivateFailed(0x8889_0008).summary(),
            ("Activate(ISpatialAudioClient)", Some(0x8889_0008), 0)
        );
        assert_eq!(
            SpatialStep::EmptyFormats.summary(),
            ("IAudioFormatEnumerator::GetCount(0)", None, 0)
        );
        let (step, hr, count) = SpatialStep::FormatsAvailable { format_count: 4 }.summary();
        assert_eq!(hr, None);
        assert_eq!(count, 4);
        assert!(step.contains("unavailable"));
        assert!(SpatialStep::FormatsAvailable { format_count: 4 }.ready());
        assert!(!SpatialStep::EmptyFormats.ready());
    }
}
