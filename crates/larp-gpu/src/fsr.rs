//! AMD FSR in place of the title's FidelityFX upscaler: the second answer
//! of [`crate::dlss`], whose four entry points pass a context made for FSR
//! here. The title's descriptions are FidelityFX's public API, the same
//! structures AMD's PC runtime takes ([`crate::ffx`]), so FSR is the title's
//! own calls passed on with what names the console replaced by the host's:
//! the backend description, the command list and the resources.
//!
//! The runtime picks the newest upscaler the card has (FSR 4 on the AMD
//! cards that have it, else FSR 3.1); [`version`] says which.
//!
//! AMD's documents ask that every input be readable by a compute shader
//! when the dispatch is recorded, and the output writable
//! (`super-resolution-upscaler.md`, "Input resources"). A title texture's
//! host texture is driven by enhanced barriers alone (`crate::barriers`),
//! and is in the layout the title's barriers leave it in: the state the
//! title states in the description. So each resource is stated as the
//! title states it where that holds the read or unordered access the
//! runtime needs; one stated without (the title's reactive and
//! transparency masks, left as its mask pass wrote them,
//! `gctx_ffx_dispatch_pass_q`) is moved for the
//! dispatch and back by a transition of the title's kind
//! ([`crate::barriers::title_transition`]). Not known, the SDK having no
//! backend source: whether the runtime records barriers of its own on what
//! it is handed.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::Interface;

use crate::ffx::{self, Header};
use crate::object::This;

/// `ffxCreateContextDescUpscale`.
#[repr(C)]
#[derive(Clone, Copy)]
struct CreateUpscale {
    header: Header,
    flags: u32,
    max_render: [u32; 2],
    max_upscale: [u32; 2],
    message: Option<Message>,
}

/// `ffxCreateContextDescUpscaleVersion`: the version of the headers the
/// descriptions' layout is from.
#[repr(C)]
struct UpscaleVersion {
    header: Header,
    version: u32,
}

/// `ffxApiMessage`.
type Message = unsafe extern "C" fn(kind: u32, text: *const u16);

/// `ffxDispatchDescUpscale` (its booleans as bytes, as the title writes
/// them).
#[repr(C)]
#[derive(Clone, Copy)]
struct DispatchUpscale {
    header: Header,
    command_list: *mut c_void,
    /// Colour, depth, motion vectors, exposure, reactive, transparency and
    /// composition, output.
    resources: [ffx::Resource; 7],
    jitter: [f32; 2],
    vectors_scale: [f32; 2],
    render: [u32; 2],
    upscale: [u32; 2],
    sharpen: u8,
    sharpness: f32,
    frame_ms: f32,
    pre_exposure: f32,
    reset: u8,
    planes: [f32; 2],
    fov: f32,
    meters: f32,
    flags: u32,
}

const _: () = {
    assert!(std::mem::size_of::<ffx::Resource>() == 0x30);
    assert!(std::mem::size_of::<CreateUpscale>() == 0x30);
    assert!(std::mem::offset_of!(DispatchUpscale, jitter) == 0x168);
    assert!(std::mem::offset_of!(DispatchUpscale, sharpness) == 0x18C);
    assert!(std::mem::offset_of!(DispatchUpscale, reset) == 0x198);
    assert!(std::mem::size_of::<DispatchUpscale>() == 0x1B0);
};

const OUTPUT: usize = 6;
/// The inputs the dispatch cannot do without: colour, depth, motion
/// vectors.
const REQUIRED: [usize; 3] = [0, 1, 2];

/// `FFX_UPSCALE_ENABLE_*` create flags for sharpening and frame generation.
const HIGH_DYNAMIC_RANGE: u32 = 1 << 0;
const DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const MV_JITTERED: u32 = 1 << 2;
const DEPTH_INVERTED: u32 = 1 << 3;

/// The runtime's answer, at the first ask.
static PREPARED: OnceLock<Result<String, String>> = OnceLock::new();

/// Makes the runtime ready ([`crate::ffx::prepare`]) and checks that it
/// offers an upscaler on the host device. Ok: the line to print; Err: why
/// FSR is not used.
pub fn prepare() -> Result<String, String> {
    PREPARED
        .get_or_init(|| {
            let line = ffx::prepare()?;
            if ffx::versions(ffx::CREATE_UPSCALE).is_empty() {
                return Err(format!("the FidelityFX runtime offers no upscaler on this device ({line})"));
            }
            Ok(line)
        })
        .clone()
}

/// FSR can answer: [`prepare`] found the runtime and an upscaler.
pub fn ready() -> bool {
    PREPARED.get().is_some_and(Result::is_ok)
}

/// The version the last context made runs, as the runtime names it.
static RUNNING: Mutex<Option<String>> = Mutex::new(None);

/// The FSR version that answers: the one the last context made runs, else
/// the newest the runtime offers (the one it picks).
pub fn version() -> Option<String> {
    let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).clone();
    running.or_else(|| if ready() { ffx::versions(ffx::CREATE_UPSCALE).into_iter().next().map(|v| v.1) } else { None })
}

/// The runtime's context. Destroyed when the last share goes: the title's
/// context's, and each host list's that recorded a dispatch of it
/// ([`crate::host::HostList::hold`]), let go once it has run: the runtime
/// releases its resources at once.
struct Runtime {
    /// One caller at a time (`crate::ffx::Api`).
    context: Mutex<Upscaler>,
}

// Only a successful dispatch can consume a pending reset. Keep it per
// context and order it with dispatch under the existing runtime lock.
struct Upscaler {
    handle: ffx::Context,
    gap: bool,
}

impl Upscaler {
    fn record(&mut self, requested: bool, dispatch: impl FnOnce(&mut ffx::Context, bool) -> u32) -> (u32, bool) {
        let reset = requested || self.gap;
        let result = dispatch(&mut self.handle, reset);
        self.gap = result != ffx::OK;
        (result, reset)
    }
}

impl Runtime {
    fn missed(&self) {
        self.context.lock().unwrap_or_else(|e| e.into_inner()).gap = true;
    }
}

// SAFETY: the runtime's handle, used under its lock.
unsafe impl Send for Runtime {}
// SAFETY: as above.
unsafe impl Sync for Runtime {}

impl Drop for Runtime {
    fn drop(&mut self) {
        let Some(api) = ffx::api() else { return };
        let context = self.context.get_mut().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a context the runtime made, used by nothing still to run.
        let result = unsafe { (api.destroy)(&mut context.handle, std::ptr::null()) };
        if result != ffx::OK {
            tracing::warn!(result, "FSR: a context could not be destroyed");
        }
        DESTROYED.fetch_add(1, Relaxed);
    }
}

/// The FSR side of a context the title made: the runtime's, if it made one.
pub(crate) struct Context {
    runtime: Option<Arc<Runtime>>,
}

/// Since the start: contexts made and destroyed, and refused.
static CREATED: AtomicU64 = AtomicU64::new(0);
static DESTROYED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
/// Since the last report: dispatches recorded, failed, and with nothing
/// recorded (no host list, resource or context).
static EVALUATED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// The runtime's messages, the first 50.
unsafe extern "C" fn message(kind: u32, text: *const u16) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if text.is_null() || SAID.fetch_add(1, Relaxed) >= 50 {
        return;
    }
    let mut len = 0;
    // SAFETY: the runtime passes a terminated string, valid for the call.
    while unsafe { text.add(len).read() } != 0 {
        len += 1;
    }
    // SAFETY: `len` characters, read above.
    let text = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    let kind = if kind == 0 { "error" } else { "warning" };
    tracing::warn!(kind, "FSR: the runtime says: {}", text.trim_end());
}

/// The version description in the chain of the title's creation, if it has
/// one.
fn title_version(desc: *const u8) -> Option<u32> {
    // SAFETY: the title's description, its header first.
    let mut next = unsafe { desc.cast::<Header>().read_unaligned() }.next;
    // (The title chains two: its console backend's and the version.)
    for _ in 0..8 {
        if next.is_null() {
            return None;
        }
        // SAFETY: a description of the title's chain.
        let header = unsafe { next.read_unaligned() };
        if header.kind == ffx::CREATE_UPSCALE_VERSION {
            // SAFETY: `ffxCreateContextDescUpscaleVersion`.
            return Some(unsafe { next.cast::<UpscaleVersion>().read_unaligned() }.version);
        }
        next = header.next;
    }
    None
}

/// The title's `ffxCreateContextDescUpscale` made on the PC runtime: its
/// flags and sizes, its version description, the host device's backend in
/// place of its console's, and a message callback of ours (the title gives
/// none). Returns the context and the runtime's result; a refused context
/// has no runtime, and its dispatches record nothing.
pub(crate) fn create(desc: *const u8) -> (Context, u32) {
    let _zone = larp_tracy::zone!("upscaler: FSR context");
    // SAFETY: the title's description of this type.
    let title = unsafe { desc.cast::<CreateUpscale>().read_unaligned() };
    let refused = |why: &str, result: u32| {
        REFUSED.fetch_add(1, Relaxed);
        tracing::error!(
            result,
            "FSR: the title's upscaler context was not made: {why}; its dispatches record nothing and the output keeps \
             what it had"
        );
        (Context { runtime: None }, if result == ffx::OK { ffx::ERROR } else { result })
    };
    let Some(api) = ffx::api() else { return refused("no FidelityFX runtime", ffx::ERROR) };
    if ffx::device_removed() {
        return refused("the host device is removed", ffx::ERROR);
    }
    let Some(mut backend) = ffx::backend() else { return refused("no host device", ffx::ERROR) };
    let version = title_version(desc);
    let mut version_desc = UpscaleVersion { header: Header::new(ffx::CREATE_UPSCALE_VERSION), version: version.unwrap_or(0) };
    if version.is_some() {
        backend.header.next = &mut version_desc.header;
    }
    let mut create = CreateUpscale {
        header: Header { kind: ffx::CREATE_UPSCALE, next: &mut backend.header },
        flags: title.flags,
        max_render: title.max_render,
        max_upscale: title.max_upscale,
        message: Some(message as Message),
    };
    let mut context: ffx::Context = std::ptr::null_mut();
    // (What the context takes of the card is in no pool of the account:
    // the system's figures around its making say it.)
    let memory = |when| {
        if let Some(host) = crate::host::host() {
            host.log_video_memory(when);
        }
    };
    memory("right before the FSR context is made");
    // SAFETY: the runtime's call with a chain of our descriptions, alive
    // for the call.
    let result = unsafe { (api.create)(&mut context, &mut create.header, std::ptr::null()) };
    memory("right after the FSR context is made");
    if result != ffx::OK || context.is_null() {
        return refused("the runtime refused it", result);
    }
    CREATED.fetch_add(1, Relaxed);
    let running = ffx::provider(&mut context);
    tracing::info!(
        flags = format_args!("{:#x}", title.flags),
        max_render = format_args!("{}x{}", title.max_render[0], title.max_render[1]),
        max_upscale = format_args!("{}x{}", title.max_upscale[0], title.max_upscale[1]),
        headers = version.map_or("none".to_owned(), |v| format!("{}.{}.{}", v >> 22, (v >> 12) & 0x3FF, v & 0xFFF)),
        runs = running.as_deref().unwrap_or("?"),
        "FSR: the title's upscaler context made"
    );
    *RUNNING.lock().unwrap_or_else(|e| e.into_inner()) = running;
    let upscaler = Upscaler { handle: context, gap: false };
    (Context { runtime: Some(Arc::new(Runtime { context: Mutex::new(upscaler) })) }, ffx::OK)
}

/// `ffxQuery` on an FSR context: the jitter phase count, jitter offset and
/// memory queries passed to the runtime on its context, with no chain (each
/// is a header, plain values and out pointers into the title's memory).
/// None: not passed (no runtime context, or another query), for
/// [`crate::dlss::query`] to answer.
pub(crate) fn query(ctx: &Context, desc: *mut u8) -> Option<u32> {
    let runtime = ctx.runtime.as_ref()?;
    let api = ffx::api()?;
    // SAFETY: the title's description, its header first.
    let kind = unsafe { desc.cast::<Header>().read_unaligned() }.kind;
    let size = match kind {
        ffx::QUERY_UPSCALE_JITTER_PHASE_COUNT => 0x20,
        ffx::QUERY_UPSCALE_JITTER_OFFSET => 0x28,
        ffx::QUERY_UPSCALE_GPU_MEMORY => 0x18,
        _ => return None,
    };
    let mut copy = [0u64; 5];
    // SAFETY: the title's description of `size` bytes, into ours of 40.
    unsafe { std::ptr::copy_nonoverlapping(desc.cast_const(), copy.as_mut_ptr().cast::<u8>(), size) };
    copy[1] = 0;
    let mut context = runtime.context.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the runtime's context and a description of the type it names.
    Some(unsafe { (api.query)(&mut context.handle, copy.as_mut_ptr().cast()) })
}

fn once_failed(what: &str, result: u32) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(
            what,
            result,
            "FSR: a call failed; the title's upscaled picture is not written (said once; counted)"
        );
    }
}

// Resolving a mask can record an alias copy from another input. Complete
// every copy in the original layouts before moving any resource for FSR.
fn with_dispatch_resources<T, R>(
    original: [u32; 7],
    resolve: impl FnMut(usize) -> Option<T>,
    tracked: impl Fn(usize) -> bool,
    mut transition: impl FnMut(usize, u32, u32),
    record: impl FnOnce([Option<T>; 7], [u32; 7]) -> R,
) -> R {
    let host: [_; 7] = std::array::from_fn(resolve);
    let mut stated = original;
    for i in 0..7 {
        let need = if i == OUTPUT { ffx::STATE_UNORDERED_ACCESS } else { ffx::STATE_COMPUTE_READ };
        if host[i].is_some() && original[i] & need == 0 && tracked(i) {
            transition(i, ffx::legacy_state(original[i]), ffx::legacy_state(need));
            stated[i] = need;
        }
    }
    let result = record(host, stated);
    // Restore exactly the layouts we changed, even for a skipped or failed dispatch.
    for i in (0..7).rev() {
        if stated[i] != original[i] {
            transition(i, ffx::legacy_state(stated[i]), ffx::legacy_state(original[i]));
        }
    }
    result
}

// Keep FSR's native RCAS for existing profiles and as a fallback if NIS
// cannot prepare its output. Never sharpen twice or redirect a disabled pass.
fn fsr_sharpening<T>(mode: crate::sharpen::Mode, strength: f32, prepare: impl FnOnce() -> Option<T>) -> (f32, Option<T>) {
    if mode == crate::sharpen::Mode::Nis && strength > 0.0 && let Some(target) = prepare() {
        return (0.0, Some(target));
    }
    (strength, None)
}

/// `ffxDispatch` on an FSR context: the title's description recorded by the
/// runtime into the title's host list where the dispatch stands, with the
/// host list and host resources in place of the title's (each described as
/// the host texture is, the runtime's views being made of it), and the
/// layer's sharpening ([`crate::sharpen`]; the title asks none).
pub(crate) fn dispatch(ctx: &Context, ctx_flags: u32, desc: *const u8, title_list: This) -> u32 {
    let _zone = larp_tracy::zone!("upscaler: FSR dispatch");
    // SAFETY: the title's description of this type.
    let title = unsafe { desc.cast::<DispatchUpscale>().read_unaligned() };
    let mut code = ffx::ERROR;
    let mut ran = false;
    crate::list::with_state(title_list, |list, state| {
        ran = true;
        // A refused context can still receive dispatches. Resolve the list
        // first so its miss is attached to the correct deferred recording.
        // Match frame generation's device-loss guard. Keep the miss on this
        // list and skip resource transitions as well as the SDK dispatch.
        let api = ffx::api().filter(|_| !ffx::device_removed());
        let (Some(api), Some(runtime)) = (api, ctx.runtime.as_ref()) else {
            if let Some(runtime) = &ctx.runtime {
                runtime.missed();
            }
            SKIPPED.fetch_add(1, Relaxed);
            crate::dlssfg::missed_upscale(Some(title_list));
            return;
        };
        let named = title.resources.map(|r| r.resource as This);
        let result = with_dispatch_resources(
            title.resources.map(|r| r.state),
            |i| match i {
                OUTPUT => crate::dlss::output_resource(list, named[i]),
                _ => crate::dlss::input_resource(list, named[i]),
            },
            |i| !named[i].is_null() && crate::resource::host_side(named[i]).is_some(),
            |i, from, to| crate::barriers::title_transition(list, named[i] as usize, u32::MAX, from, to),
            |host, stated| {
                let missing: Vec<usize> = REQUIRED.into_iter().chain([OUTPUT]).filter(|&i| host[i].is_none()).collect();
                if missing.is_empty() {
                    let mut d = title;
                    d.header.next = std::ptr::null_mut();
                    d.command_list = list.list.as_raw();
                    for (i, resource) in d.resources.iter_mut().enumerate() {
                        *resource = match host[i] {
                            Some(h) => ffx::resource(h, stated[i]),
                            None => ffx::Resource::NONE,
                        };
                    }
                    let output = d.resources[OUTPUT].resource;
                    let hdr = ctx_flags & HIGH_DYNAMIC_RANGE != 0;
                    let mode = crate::sharpen::mode();
                    let strength = crate::sharpen::strength();
                    let (sharpness, external) = fsr_sharpening(mode, strength, || {
                        crate::sharpen::prepare_target(output, hdr, strength, mode)
                    });
                    if let Some((src, _, _)) = &external {
                        // Keep even a failed SDK dispatch's scratch alive until retirement.
                        list.keep(src);
                        d.resources[OUTPUT] = ffx::resource(src, ffx::STATE_UNORDERED_ACCESS);
                    }
                    d.sharpen = u8::from(sharpness > 0.0);
                    d.sharpness = sharpness;
                    let mut context = runtime.context.lock().unwrap_or_else(|e| e.into_inner());
                    let result = context.record(title.reset != 0, |handle, reset| {
                        d.reset = u8::from(reset);
                        // SAFETY: the runtime's context, an open host list and live host resources.
                        unsafe { (api.dispatch)(handle, &d.header) }
                    });
                    drop(context);
                    // Write the real UAV before with_dispatch_resources restores its layout.
                    if result.0 == ffx::OK && let Some((src, strength, mode)) = external {
                        crate::sharpen::record_from(list, state, &src, output, hdr, strength, mode);
                    }
                    Some(result)
                } else {
                    runtime.missed();
                    SKIPPED.fetch_add(1, Relaxed);
                    static SAID: AtomicBool = AtomicBool::new(false);
                    if !SAID.swap(true, Relaxed) {
                        tracing::warn!(
                            missing = ?missing,
                            "FSR: a dispatch recorded nothing; a resource the title named (by its place: colour 0, depth 1, \
                             motion vectors 2, output 6) has no host copy, and the output keeps what it had (said once; counted)"
                        );
                    }
                    None
                }
            },
        );
        let Some((result, reset)) = result else {
            crate::dlssfg::missed_upscale(Some(title_list));
            return;
        };
        // The runtime left the list in a state of its own.
        state.after_foreign(list);
        // The list's run needs the context: destroyed only after it.
        list.hold(Box::new(runtime.clone()));
        if result != ffx::OK {
            crate::dlssfg::missed_upscale(Some(title_list));
            once_failed("dispatching", result);
            return;
        }
        EVALUATED.fetch_add(1, Relaxed);
        code = ffx::OK;
        // The frame's depth, motion vectors and camera, for the frame
        // generated at its present.
        crate::dlssfg::dispatched(
            list,
            title_list,
            &crate::dlssfg::Dispatched {
                depth: named[1],
                vectors: named[2],
                render: title.render,
                upscale: title.upscale,
                vectors_scale: title.vectors_scale,
                jitter: title.jitter,
                reset,
                planes: title.planes,
                fov: title.fov,
                depth_inverted: ctx_flags & DEPTH_INVERTED != 0,
                vectors_jittered: ctx_flags & MV_JITTERED != 0,
                vectors_at_output: ctx_flags & DISPLAY_RESOLUTION_MV != 0,
            },
        );
    });
    if !ran {
        if let Some(runtime) = &ctx.runtime {
            runtime.missed();
        }
        crate::dlssfg::missed_upscale(None);
        SKIPPED.fetch_add(1, Relaxed);
    }
    code
}

/// The FSR part of the upscaler's report line (diagnostics builds).
#[cfg(feature = "diagnostics")]
pub(crate) fn report(frames: f64) -> String {
    let per = |v: &AtomicU64| v.swap(0, Relaxed) as f64 / frames;
    format!(
        "FSR {:.2} dispatched, {:.2} failed, {:.2} with nothing recorded (no host list, resource or context); since \
         the start {} contexts made, {} destroyed, {} refused",
        per(&EVALUATED),
        per(&FAILED),
        per(&SKIPPED),
        CREATED.load(Relaxed),
        DESTROYED.load(Relaxed),
        REFUSED.load(Relaxed),
    )
}

#[cfg(test)]
mod history_tests;

#[cfg(test)]
mod dispatch_tests {
    use super::*;
    use ffx::{STATE_COMPUTE_READ as READ, STATE_UNORDERED_ACCESS as UAV};
    use std::cell::RefCell;

    #[test]
    fn fsr_sharpening_redirects_only_ready_nis_and_never_double_sharpens() {
        use crate::sharpen::Mode;
        for mode in [Mode::Rcas, Mode::Cas] {
            assert_eq!(fsr_sharpening(mode, 0.5, || panic!()), (0.5, None::<()>));
        }
        assert_eq!(fsr_sharpening(Mode::Nis, 0.0, || panic!()), (0.0, None::<()>));
        assert_eq!(fsr_sharpening(Mode::Nis, 0.5, || None::<()>), (0.5, None));
        assert_eq!(fsr_sharpening(Mode::Nis, 0.5, || Some(())), (0.0, Some(())));
    }

    #[test]
    fn both_mask_alias_copies_precede_transitions_and_failure_restores_in_reverse() {
        let events = RefCell::new(Vec::new());
        let result = with_dispatch_resources(
            [UAV, READ, READ, READ, UAV, UAV, READ],
            |i| {
                // Both mask views depend on the original colour layout.
                if matches!(i, 4 | 5) {
                    assert!(events.borrow().is_empty());
                }
                Some(i)
            },
            |_| true,
            |i, from, to| events.borrow_mut().push((i, from, to)),
            |host, stated| {
                assert_eq!(host, std::array::from_fn(Some));
                assert_eq!(stated, [READ, READ, READ, READ, READ, READ, UAV]);
                assert_eq!(events.borrow().len(), 4);
                ffx::ERROR
            },
        );
        assert_eq!(result, ffx::ERROR);
        let (read, uav) = (ffx::legacy_state(READ), ffx::legacy_state(UAV));
        assert_eq!(*events.borrow(), [
            (0, uav, read), (4, uav, read), (5, uav, read), (6, read, uav),
            (6, uav, read), (5, read, uav), (4, read, uav), (0, read, uav),
        ]);
    }

    #[test]
    fn unresolved_optional_inputs_and_untracked_resources_are_never_moved() {
        let mut moved = Vec::new();
        let result = with_dispatch_resources(
            [READ, READ, READ, UAV, UAV, UAV, UAV],
            |i| (!matches!(i, 3 | 5)).then_some(i),
            |i| i != 4,
            |i, _, _| moved.push(i),
            |host, stated| {
                assert_eq!(&host[3..6], &[None, Some(4), None]);
                assert_eq!(&stated[3..6], &[UAV; 3]);
                ffx::OK
            },
        );
        assert_eq!(result, ffx::OK);
        assert!(moved.is_empty());
    }
}
