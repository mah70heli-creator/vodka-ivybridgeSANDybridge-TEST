//! Fences: a 64-bit value and the events waiting for it. Nothing runs on a
//! GPU yet, so only signals (the title's, later our queues') move one.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::object::{self, FENCE, HRESULT, Iid, Object, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

#[cfg(feature = "diagnostics")]
pub mod waits;

pub(crate) const FENCE_IIDS: [Iid; 4] = [
    guid(
        0x0a753dcf,
        0xc4d8,
        0x4b91,
        [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// Per-thread 64-byte-aligned slot recording the `Fence` address currently in
/// an unlocked Win32 `SetEvent` section (`0` when idle). Each thread writes
/// only its own slot, avoiding cross-core cache-line contention on the fast
/// path while letting rare rewinds (`set(new < prev)`) drain in-flight signals
/// targeting the same fence.
#[repr(align(64))]
struct ThreadSlot {
    active_fence: AtomicUsize,
}

/// Global registry of live thread slots. Strict leaf lock (`waiters -> SIGNAL_SLOTS`).
static SIGNAL_SLOTS: Mutex<Vec<Arc<ThreadSlot>>> = Mutex::new(Vec::new());

struct ThreadSlotHandle(Arc<ThreadSlot>);

impl ThreadSlotHandle {
    fn new() -> Self {
        let slot = Arc::new(ThreadSlot {
            active_fence: AtomicUsize::new(0),
        });
        SIGNAL_SLOTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Arc::clone(&slot));
        Self(slot)
    }
}

impl Drop for ThreadSlotHandle {
    fn drop(&mut self) {
        self.0.active_fence.store(0, Ordering::Release);
        let mut slots = SIGNAL_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        slots.retain(|s| !Arc::ptr_eq(s, &self.0));
    }
}

thread_local! {
    static SIGNAL_SLOT: ThreadSlotHandle = ThreadSlotHandle::new();
}

/// Runs `f` while this thread's private `ThreadSlot` pins `fence`.
/// Returns `None` if thread-local storage is already tearing down, in which
/// case callers fall back to signaling under `Fence::waiters`.
#[inline]
fn with_signal_guard<R>(fence: &Fence, f: impl FnOnce() -> R) -> Option<R> {
    struct Reset<'a> {
        slot: &'a ThreadSlot,
        prev: usize,
    }
    impl Drop for Reset<'_> {
        #[inline]
        fn drop(&mut self) {
            self.slot.active_fence.store(self.prev, Ordering::Release);
        }
    }

    let fence_addr = std::ptr::from_ref(fence) as usize;
    SIGNAL_SLOT
        .try_with(|handle| {
            let slot: &ThreadSlot = &handle.0;
            let prev = slot.active_fence.swap(fence_addr, Ordering::SeqCst);
            let _reset = Reset { slot, prev };
            f()
        })
        .ok()
}

/// Panic-safe guard advancing `Fence::rewind_seq` from odd back to even before
/// `Fence::waiters` is unlocked.
struct RewindClearGuard<'a>(&'a AtomicU64);

impl Drop for RewindClearGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Release);
    }
}

/// Waits for every thread currently executing an unlocked `SetEvent` section
/// for `fence` to finish before a rewind lowers `Fence::value`.
#[cold]
#[inline(never)]
fn drain_active_signals(fence: &Fence) {
    let fence_addr = std::ptr::from_ref(fence) as usize;
    let slots: Vec<Arc<ThreadSlot>> = {
        let guard = SIGNAL_SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    };
    for slot in &slots {
        let mut spins = 0u32;
        while slot.active_fence.load(Ordering::SeqCst) == fence_addr {
            #[cfg(test)]
            test_hooks::on_rewind_drain_wait();
            if spins < 64 {
                std::hint::spin_loop();
                spins += 1;
            } else {
                std::thread::yield_now();
            }
        }
    }
}

#[repr(C)]
struct Fence {
    object: Object,
    /// Titles also read it straight from memory, at the fence's GPU
    /// address.
    value: AtomicU64,
    flags: u32,
    /// Even during normal monotonic operation; odd while a rare D3D12 fence
    /// rewind (`set(new < prev)`) is draining in-flight signals under
    /// `waiters`. Monotonic `set()` calls never write to this field.
    rewind_seq: AtomicU64,
    /// Events to set once the value reaches theirs (handles as integers).
    /// Also serializes value publication with waiter selection so D3D12
    /// fence rewinds cannot wake a waiter registered after a rewind.
    /// Strict leaf lock with respect to Win32 `SetEvent` (which runs unlocked
    /// unless TLS is already tearing down).
    waiters: Mutex<Vec<(u64, usize)>>,
    /// Signalled whenever [`set`] publishes a new fence value so null-event
    /// blocking callers of `SetEventOnCompletion` wake without lost signals.
    changed: Condvar,
}

fn fence<'a>(this: This) -> &'a Fence {
    // SAFETY: called from fence methods only.
    unsafe { &*this.cast::<Fence>() }
}

pub(crate) extern "system" fn create(
    _: This,
    initial: u64,
    flags: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::debug!(initial, flags, "fence: made");
    let fence = Box::new(Fence {
        object: Object::new(&FUNCTIONS),
        value: AtomicU64::new(initial),
        flags,
        rewind_seq: AtomicU64::new(0),
        waiters: Mutex::new(Vec::new()),
        changed: Condvar::new(),
    });
    object::hand_out(FENCE, fence, iid, &FENCE_IIDS, out)
}

fn set_event(event: usize) {
    // SAFETY: the title passed an event handle.
    unsafe { windows_sys::Win32::System::Threading::SetEvent(event as *mut c_void) };
}

type WakeAddress = unsafe extern "system" fn(*const c_void);
type WaitAddress = unsafe extern "system" fn(*const c_void, *const c_void, usize, u32) -> i32;

struct AddressWait {
    wake: Option<WakeAddress>,
    wait: Option<WaitAddress>,
}

fn address_wait() -> &'static AddressWait {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};

    static API: std::sync::OnceLock<AddressWait> = std::sync::OnceLock::new();
    API.get_or_init(|| {
        let name = windows::core::w!("api-ms-win-core-synch-l1-2-0.dll");
        // SAFETY: NUL-terminated library and procedure names. A loaded
        // API set remains available for the life of the process.
        unsafe {
            let mut module = GetModuleHandleW(name.as_ptr());
            if module.is_null() {
                module = LoadLibraryW(name.as_ptr());
            }
            if module.is_null() {
                return AddressWait { wake: None, wait: None };
            }
            type Procedure = unsafe extern "system" fn() -> isize;
            AddressWait {
                wake: GetProcAddress(module, c"WakeByAddressAll".as_ptr().cast())
                    .map(|proc| std::mem::transmute::<Procedure, WakeAddress>(proc)),
                wait: GetProcAddress(module, c"WaitOnAddress".as_ptr().cast())
                    .map(|proc| std::mem::transmute::<Procedure, WaitAddress>(proc)),
            }
        }
    })
}

pub(crate) fn wake_address(addr: *const c_void) {
    if let Some(wake) = address_wait().wake {
        // SAFETY: the live address is a key for waking blocked threads.
        unsafe { wake(addr) };
    }
}

/// Wait for a value change, or the timeout if address waits are unavailable.
///
/// # Safety
///
/// `addr` and `cmp` must be valid, readable, and properly aligned for `size`
/// bytes for the full duration of the call, and `size` must be one of the
/// widths accepted by `WaitOnAddress` (1, 2, 4, or 8 bytes).
pub unsafe fn wait_on_address(addr: *const c_void, cmp: *const c_void, size: usize, timeout_ms: u32) -> bool {
    if let Some(wait) = address_wait().wait {
        // SAFETY: the caller passes live equally sized values.
        unsafe { wait(addr, cmp, size, timeout_ms) != 0 }
    } else {
        std::thread::sleep(std::time::Duration::from_millis(u64::from(timeout_ms)));
        false
    }
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        FENCE,
        iid,
        object::is(iid, &FENCE_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    object::release_boxed::<Fence>(this)
}

/// Owned COM reference to a [`Fence`], preventing use-after-free when a queue
/// holds a `Wait` or `Signal` after the title releases its own reference (#3033).
pub(crate) struct FenceRef(usize);

impl FenceRef {
    pub(crate) fn retain(this: This) -> Self {
        object::add_ref(this);
        Self(this as usize)
    }

    pub(crate) fn as_this(&self) -> This {
        self.0 as This
    }

    pub(crate) fn addr(&self) -> usize {
        self.0
    }
}

impl Drop for FenceRef {
    fn drop(&mut self) {
        release(self.as_this());
    }
}
/// The title's call: the value.
extern "system" fn completed(this: This) -> u64 {
    let _zone = larp_tracy::zone_fine!("fence: completed value");
    fence(this).value.load(Ordering::Acquire)
}
/// The value, for the layer's own looks.
pub(crate) fn value(this: This) -> u64 {
    fence(this).value.load(Ordering::Acquire)
}
impl Fence {
    /// Blocks until `self.value` reaches at least `value` (`SetEventOnCompletion`
    /// with a null event handle). Uses the lock-free `rewind_seq` + `value` fast
    /// path when already reached and quiescent; otherwise invokes `settle` once
    /// without holding `self.waiters`, then waits on `self.changed` under
    /// `self.waiters` so signals from [`set`] cannot be lost.
    fn wait_null_event_with(&self, value: u64, settle: impl FnOnce()) -> HRESULT {
        let seq0 = self.rewind_seq.load(Ordering::Acquire);
        if (seq0 & 1) == 0 && self.value.load(Ordering::Acquire) >= value {
            #[cfg(test)]
            test_hooks::after_fast_load();
            if self.rewind_seq.load(Ordering::Acquire) == seq0
                && self.value.load(Ordering::Acquire) >= value
            {
                return S_OK;
            }
        }
        // If a rewind was observed (odd `seq0` or `rewind_seq` changed across
        // the fast-path check), re-check under `waiters` before calling
        // `settle` so a rewind that still leaves `value` reached (e.g. `9 -> 3`
        // while waiting for `2`) returns `S_OK` without needlessly settling.
        if (seq0 & 1) != 0 || self.rewind_seq.load(Ordering::Acquire) != seq0 {
            let waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            if self.value.load(Ordering::Acquire) >= value {
                return S_OK;
            }
            drop(waiters);
        }
        settle();
        #[cfg(feature = "diagnostics")]
        let mut timer = waits::NullEvent::new();
        let waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        let waiters = self
            .changed
            .wait_while(waiters, |_| {
                let pending = self.value.load(Ordering::Acquire) < value;
                #[cfg(feature = "diagnostics")]
                timer.observe(pending);
                pending
            })
            .unwrap_or_else(|e| e.into_inner());
        drop(waiters);
        #[cfg(feature = "diagnostics")]
        timer.finish();
        S_OK
    }
}

extern "system" fn set_event_on_completion(this: This, value: u64, event: *mut c_void) -> HRESULT {
    let _zone = larp_tracy::zone!("fence: SetEventOnCompletion");
    let fence = fence(this);
    if event.is_null() {
        return fence.wait_null_event_with(value, || {
            // With submissions sent to the card and not waited for
            // (`crate::host::late`) the signal may be behind them: settle
            // them without holding `fence.waiters` before blocking.
            if crate::host::late() {
                crate::submitahead::drain(crate::submitahead::Drain::Fence);
                crate::host::settle_for_fence();
            }
        });
    }
    // Lock-free fast path when no rewind is in progress and `fence.value` has
    // already reached `value`. Read-only pre-screen avoids touching TLS when
    // unreached; non-null events pin this thread's private `ThreadSlot` and
    // re-validate `rewind_seq` (`SeqCst`) + `value` (`Acquire`) before calling
    // `SetEvent`, so a concurrent rewind either drains our in-flight `SetEvent`
    // before lowering `value` or forces us onto the mutex slow path.
    let seq0 = fence.rewind_seq.load(Ordering::Acquire);
    if (seq0 & 1) == 0 && fence.value.load(Ordering::Acquire) >= value {
        #[cfg(test)]
        test_hooks::after_fast_load();
        let signaled = with_signal_guard(fence, || {
            let seq1 = fence.rewind_seq.load(Ordering::SeqCst);
            if (seq1 & 1) == 0 && fence.value.load(Ordering::Acquire) >= value {
                #[cfg(test)]
                test_hooks::before_fast_set_event();
                set_event(event as usize);
                true
            } else {
                false
            }
        });
        if signaled == Some(true) {
            return S_OK;
        }
    }
    let mut waiters = Some(fence.waiters.lock().unwrap_or_else(|e| e.into_inner()));
    if fence.value.load(Ordering::Acquire) >= value {
        let signaled_unlocked = with_signal_guard(fence, || {
            drop(waiters.take());
            set_event(event as usize);
        })
        .is_some();
        if !signaled_unlocked {
            // Thread-local storage is tearing down; `waiters` is still held.
            set_event(event as usize);
        }
        return S_OK;
    }
    waiters.as_mut().unwrap().push((value, event as usize));
    #[cfg(feature = "diagnostics")]
    crate::copystat::fence_asked(event as usize);
    S_OK
}
/// Moves the fence to `value` and sets the events that waited for it.
pub(crate) fn set(this: This, value: u64) {
    let fence = fence(this);
    let mut inline = [0usize; 8];
    let mut inline_len = 0usize;
    let mut overflow: Vec<usize> = Vec::new();
    {
        let mut waiters = Some(fence.waiters.lock().unwrap_or_else(|e| e.into_inner()));
        let prev = fence.value.load(Ordering::Relaxed);
        let clear_rewind = if value < prev {
            // Rewind (`new < prev`): bump `rewind_seq` to odd and drain every
            // in-flight unlocked `SetEvent` targeting this fence before
            // lowering `value`.
            fence.rewind_seq.fetch_add(1, Ordering::SeqCst);
            let guard = RewindClearGuard(&fence.rewind_seq);
            drain_active_signals(fence);
            Some(guard)
        } else {
            None
        };
        // Publish `value` and select reached waiters under the same lock so a
        // concurrent D3D12 fence rewind can never let an older signal wake a
        // waiter registered after the rewind.
        fence.value.store(value, Ordering::Release);
        wake_address((&raw const fence.value).cast());
        {
            let list = waiters.as_mut().unwrap();
            if !list.is_empty() {
                list.retain(|&(wanted, event)| {
                    let reached = wanted <= value;
                    if reached {
                        if inline_len < inline.len() {
                            inline[inline_len] = event;
                            inline_len += 1;
                        } else {
                            overflow.push(event);
                        }
                    }
                    !reached
                });
            }
        }
        // Advance `rewind_seq` back to even while `waiters` is still held.
        drop(clear_rewind);
        if inline_len > 0 {
            let signaled_unlocked = with_signal_guard(fence, || {
                drop(waiters.take());
                #[cfg(test)]
                test_hooks::before_unlocked_set_signal();
                for &event in inline[..inline_len].iter().chain(overflow.iter()) {
                    set_event(event);
                }
            })
            .is_some();
            if !signaled_unlocked {
                // Thread-local storage is tearing down; `waiters` is still held.
                for &event in inline[..inline_len].iter().chain(overflow.iter()) {
                    set_event(event);
                }
            }
        }
        drop(waiters);
    }
    // Wake blocking null-event waiters and run post-signal hooks strictly after
    // `with_signal_guard` and `waiters` have both been released so no lock is
    // acquired while pinned.
    fence.changed.notify_all();
    crate::framewaits::reached(this as usize, value);
    #[cfg(feature = "diagnostics")]
    for &event in inline[..inline_len].iter().chain(overflow.iter()) {
        crate::copystat::fence_set(event);
    }
}
pub(crate) extern "system" fn signal(this: This, value: u64) -> HRESULT {
    set(this, value);
    // A queue may have waited for it: what it held runs now.
    crate::queue::release_held(false, crate::queue::Releaser::Fence);
    S_OK
}

extern "system" fn creation_flags(this: This) -> u32 {
    fence(this).flags
}
/// Where the value lives (GPU addresses are CPU addresses).
extern "system" fn gpu_address(this: This) -> u64 {
    (&raw const fence(this).value) as u64
}

/// IUnknown 3, object 4, device child 1, fence 3, fence 1 (2, a console
/// one among them).
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<FENCE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = completed as *const (); // 0x40
    f[9] = set_event_on_completion as *const (); // 0x48
    f[10] = signal as *const (); // 0x50
    f[11] = creation_flags as *const (); // 0x58
    f[12] = gpu_address as *const (); // 0x60
    Table(f)
};

#[cfg(test)]
mod test_hooks {
    use std::cell::RefCell;
    use std::thread::LocalKey;

    type Hook = Box<dyn FnMut()>;

    thread_local! {
        static AFTER_FAST_LOAD: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static BEFORE_FAST_SET_EVENT: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static ON_REWIND_DRAIN_WAIT: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static BEFORE_UNLOCKED_SET_SIGNAL: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(super) struct ScopedHook(&'static LocalKey<RefCell<Option<Hook>>>);

    impl Drop for ScopedHook {
        fn drop(&mut self) {
            let _ = self.0.try_with(|cell| {
                *cell.borrow_mut() = None;
            });
        }
    }

    fn install(key: &'static LocalKey<RefCell<Option<Hook>>>, f: impl FnMut() + 'static) -> ScopedHook {
        key.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(f));
        });
        ScopedHook(key)
    }

    fn fire(key: &'static LocalKey<RefCell<Option<Hook>>>) {
        let _ = key.try_with(|cell| {
            let hook = cell.borrow_mut().take();
            if let Some(mut f) = hook {
                f();
                let mut slot = cell.borrow_mut();
                if slot.is_none() {
                    *slot = Some(f);
                }
            }
        });
    }

    pub(super) fn on_after_fast_load(f: impl FnMut() + 'static) -> ScopedHook {
        install(&AFTER_FAST_LOAD, f)
    }
    pub(super) fn on_before_fast_set_event(f: impl FnMut() + 'static) -> ScopedHook {
        install(&BEFORE_FAST_SET_EVENT, f)
    }
    pub(super) fn on_drain_wait(f: impl FnMut() + 'static) -> ScopedHook {
        install(&ON_REWIND_DRAIN_WAIT, f)
    }
    pub(super) fn on_before_unlocked_set_signal(f: impl FnMut() + 'static) -> ScopedHook {
        install(&BEFORE_UNLOCKED_SET_SIGNAL, f)
    }

    pub(super) fn after_fast_load() {
        fire(&AFTER_FAST_LOAD);
    }
    pub(super) fn before_fast_set_event() {
        fire(&BEFORE_FAST_SET_EVENT);
    }
    pub(super) fn on_rewind_drain_wait() {
        fire(&ON_REWIND_DRAIN_WAIT);
    }
    pub(super) fn before_unlocked_set_signal() {
        fire(&BEFORE_UNLOCKED_SET_SIGNAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    struct TestFence(This);
    // SAFETY: `Fence` synchronizes all mutable fields via atomics, `Mutex`, and `Condvar`.
    unsafe impl Send for TestFence {}
    unsafe impl Sync for TestFence {}

    impl TestFence {
        fn new(initial: u64) -> Self {
            let mut out: This = std::ptr::null();
            let hr = create(std::ptr::null(), initial, 0, &FENCE_IIDS[0], &mut out);
            assert_eq!(hr, S_OK);
            assert!(!out.is_null());
            Self(out)
        }

        fn ptr(&self) -> This {
            self.0
        }
    }

    impl Drop for TestFence {
        fn drop(&mut self) {
            release(self.0);
        }
    }

    #[derive(Clone, Copy)]
    struct SendEvent(usize);
    impl SendEvent {
        fn as_ptr(self) -> *mut c_void {
            self.0 as *mut c_void
        }
    }

    fn wait_until_true(flag: &AtomicBool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while !flag.load(Ordering::Acquire) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        true
    }

    #[test]
    fn null_event_returns_immediately_when_value_already_reached() {
        let f = TestFence::new(5);
        // The normal fast path exits before settlement and Condvar timing.
        assert_eq!(fence(f.ptr()).wait_null_event_with(5, || panic!("settled a fast hit")), S_OK);
        assert_eq!(set_event_on_completion(f.ptr(), 5, std::ptr::null_mut()), S_OK);
        assert_eq!(set_event_on_completion(f.ptr(), 3, std::ptr::null_mut()), S_OK);
    }

    #[test]
    fn null_event_blocks_until_set_reaches_target_value() {
        let f = Arc::new(TestFence::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let f_w = Arc::clone(&f);
        let done_w = Arc::clone(&done);

        let waiter = std::thread::spawn(move || {
            let hr = set_event_on_completion(f_w.ptr(), 5, std::ptr::null_mut());
            done_w.store(true, Ordering::Release);
            hr
        });

        // Intermediate value below target must not unblock the waiter.
        set(f.ptr(), 3);
        std::thread::sleep(Duration::from_millis(20));
        assert!(!done.load(Ordering::Acquire));

        set(f.ptr(), 5);
        assert!(wait_until_true(&done, Duration::from_secs(2)));
        assert_eq!(waiter.join().unwrap(), S_OK);
    }

    #[test]
    fn null_event_wakes_multiple_waiters_at_their_respective_thresholds() {
        let f = Arc::new(TestFence::new(0));
        let done_3 = Arc::new(AtomicBool::new(false));
        let done_5_a = Arc::new(AtomicBool::new(false));
        let done_5_b = Arc::new(AtomicBool::new(false));

        let spawn_waiter = |target: u64, flag: &Arc<AtomicBool>| {
            let f = Arc::clone(&f);
            let flag = Arc::clone(flag);
            std::thread::spawn(move || {
                let hr = set_event_on_completion(f.ptr(), target, std::ptr::null_mut());
                flag.store(true, Ordering::Release);
                hr
            })
        };

        let w3 = spawn_waiter(3, &done_3);
        let w5a = spawn_waiter(5, &done_5_a);
        let w5b = spawn_waiter(5, &done_5_b);

        set(f.ptr(), 3);
        assert!(wait_until_true(&done_3, Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(20));
        assert!(!done_5_a.load(Ordering::Acquire));
        assert!(!done_5_b.load(Ordering::Acquire));

        set(f.ptr(), 5);
        assert!(wait_until_true(&done_5_a, Duration::from_secs(2)));
        assert!(wait_until_true(&done_5_b, Duration::from_secs(2)));
        assert_eq!(w3.join().unwrap(), S_OK);
        assert_eq!(w5a.join().unwrap(), S_OK);
        assert_eq!(w5b.join().unwrap(), S_OK);
    }

    #[test]
    fn null_event_does_not_lose_signal_between_initial_check_and_wait() {
        // Exercises the window between the initial unlocked check and entering
        // `Condvar::wait` (including confirming `settle` runs without holding
        // `waiters`, so calling `set` inside or concurrently with `settle`
        // cannot deadlock or lose the wakeup).
        let f = Arc::new(TestFence::new(0));
        let settle_calls = AtomicUsize::new(0);
        let ptr = f.ptr();
        let hr = fence(ptr).wait_null_event_with(7, || {
            settle_calls.fetch_add(1, Ordering::Relaxed);
            set(ptr, 7);
        });
        assert_eq!(hr, S_OK);
        assert_eq!(settle_calls.load(Ordering::Relaxed), 1);

        // Repeated concurrent check-to-wait stress rounds: signaller races
        // directly against the waiter entering `wait_null_event_with`.
        for round in 1..=64u64 {
            let target = 10 + round;
            let f_s = Arc::clone(&f);
            let signaller = std::thread::spawn(move || {
                set(f_s.ptr(), target);
            });
            let hr = fence(f.ptr()).wait_null_event_with(target, || {
                std::thread::yield_now();
            });
            assert_eq!(hr, S_OK);
            signaller.join().unwrap();
        }
    }

    #[test]
    fn non_null_event_registration_and_signal_behavior_unchanged() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = TestFence::new(1);
        // SAFETY: creating an unnamed manual-reset Win32 event.
        let ev_already = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        let ev_later = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!ev_already.is_null() && !ev_later.is_null());

        assert_eq!(set_event_on_completion(f.ptr(), 1, ev_already), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(ev_already, 0) }, WAIT_OBJECT_0);

        assert_eq!(set_event_on_completion(f.ptr(), 4, ev_later), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(ev_later, 0) }, WAIT_TIMEOUT);

        set(f.ptr(), 4);
        assert_eq!(unsafe { WaitForSingleObject(ev_later, 1000) }, WAIT_OBJECT_0);

        unsafe {
            CloseHandle(ev_already);
            CloseHandle(ev_later);
        }
    }

    #[test]
    fn fast_path_signals_immediately_without_queuing_waiters() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = TestFence::new(10);
        // SAFETY: manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());

        assert_eq!(set_event_on_completion(f.ptr(), 10, event), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        assert_eq!(set_event_on_completion(f.ptr(), 5, std::ptr::null_mut()), S_OK);
        assert!(fence(f.ptr()).waiters.lock().unwrap().is_empty());
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire), 0);

        unsafe { CloseHandle(event) };
    }

    #[test]
    fn set_and_set_event_on_completion_race_never_loses_wakeup() {
        use std::sync::Barrier;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

        const ITERS: u64 = 5_000;
        let f = Arc::new(TestFence::new(0));
        // SAFETY: creating a manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());

        let ready = Arc::new(Barrier::new(2));
        let done_step = Arc::new(Barrier::new(2));

        let f_sig = Arc::clone(&f);
        let r_sig = Arc::clone(&ready);
        let d_sig = Arc::clone(&done_step);
        let signaler = std::thread::spawn(move || {
            for target in 1..=ITERS {
                r_sig.wait();
                set(f_sig.ptr(), target);
                d_sig.wait();
            }
        });

        for target in 1..=ITERS {
            // SAFETY: valid event handle.
            unsafe { ResetEvent(event) };
            ready.wait();
            assert_eq!(set_event_on_completion(f.ptr(), target, event), S_OK);
            // SAFETY: valid event handle; must become signaled promptly with zero lost wakeups.
            let waited = unsafe { WaitForSingleObject(event, 5_000) };
            assert_eq!(waited, WAIT_OBJECT_0, "lost fence wakeup at target {target}");
            done_step.wait();
        }

        signaler.join().unwrap();
        // SAFETY: valid event handle.
        unsafe { CloseHandle(event) };
        assert!(fence(f.ptr()).waiters.lock().unwrap().is_empty());
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire), 0);
    }

    #[test]
    fn rewind_never_wakes_waiter_registered_after_rewind() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = TestFence::new(0);
        // SAFETY: manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());

        set(f.ptr(), 9);
        set(f.ptr(), 3);
        assert_eq!(set_event_on_completion(f.ptr(), 8, event), S_OK);
        // Must remain unsignaled after rewind to 3.
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_TIMEOUT);

        set(f.ptr(), 8);
        assert_eq!(unsafe { WaitForSingleObject(event, 1_000) }, WAIT_OBJECT_0);
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        unsafe { CloseHandle(event) };
    }

    #[test]
    fn concurrent_rewind_after_fast_path_load_never_signals_stale_event() {
        use std::sync::Barrier;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

        let f = Arc::new(TestFence::new(9));
        // SAFETY: manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());
        let ev = SendEvent(event as usize);

        let fast_loaded = Arc::new(Barrier::new(2));
        let rewind_finished = Arc::new(Barrier::new(2));

        let f_w = Arc::clone(&f);
        let b_loaded = Arc::clone(&fast_loaded);
        let b_rewound = Arc::clone(&rewind_finished);
        let waiter = std::thread::spawn(move || {
            let _hook = test_hooks::on_after_fast_load(move || {
                // Fast path observed stale pre-rewind value `9 >= 8`; pause
                // while main thread rewinds to `3` and returns.
                b_loaded.wait();
                b_rewound.wait();
            });
            assert_eq!(set_event_on_completion(f_w.ptr(), 8, ev.as_ptr()), S_OK);
        });

        fast_loaded.wait();
        set(f.ptr(), 3);
        assert_eq!(value(f.ptr()), 3);
        rewind_finished.wait();
        waiter.join().unwrap();

        // Waiter must have re-checked after the rewind, left `event` unsignaled,
        // and registered `(8, event)` under `waiters`.
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_TIMEOUT);
        assert_eq!(fence(f.ptr()).waiters.lock().unwrap().len(), 1);

        set(f.ptr(), 8);
        assert_eq!(unsafe { WaitForSingleObject(event, 1_000) }, WAIT_OBJECT_0);
        assert!(fence(f.ptr()).waiters.lock().unwrap().is_empty());
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        unsafe { CloseHandle(event) };
    }

    #[test]
    fn concurrent_rewind_drains_in_flight_fast_path_signal_before_returning() {
        use std::sync::Barrier;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

        let f = Arc::new(TestFence::new(9));
        // SAFETY: manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());
        let ev = SendEvent(event as usize);

        let before_signal = Arc::new(Barrier::new(2));
        let release_signal = Arc::new(Barrier::new(2));
        let drain_entered = Arc::new(Barrier::new(2));
        let rewind_done = Arc::new(AtomicBool::new(false));

        let f_fast = Arc::clone(&f);
        let b_sig = Arc::clone(&before_signal);
        let b_rel = Arc::clone(&release_signal);
        let fast_thread = std::thread::spawn(move || {
            let _hook = test_hooks::on_before_fast_set_event(move || {
                // Fast path pinned its `ThreadSlot` and re-validated `9 >= 8`;
                // pause right before calling `SetEvent`.
                b_sig.wait();
                b_rel.wait();
            });
            assert_eq!(set_event_on_completion(f_fast.ptr(), 8, ev.as_ptr()), S_OK);
        });

        before_signal.wait();

        let f_rew = Arc::clone(&f);
        let b_drain = Arc::clone(&drain_entered);
        let done_rew = Arc::clone(&rewind_done);
        let rewinder = std::thread::spawn(move || {
            let notified = AtomicBool::new(false);
            let _hook = test_hooks::on_drain_wait(move || {
                if !notified.swap(true, Ordering::AcqRel) {
                    b_drain.wait();
                }
            });
            set(f_rew.ptr(), 3);
            done_rew.store(true, Ordering::Release);
        });

        // Deterministically observe that `set(3)` is blocked draining the
        // in-flight fast-path signal and has neither lowered `value` nor returned.
        drain_entered.wait();
        assert!(!rewind_done.load(Ordering::Acquire));
        assert_eq!(value(f.ptr()), 9);

        // Release `fast_thread` to complete `SetEvent` and exit its slot.
        release_signal.wait();
        rewinder.join().unwrap();

        // Once `set(3)` returns, the pre-rewind `SetEvent` has already completed;
        // resetting `event` immediately after `set(3)` observes no late signal.
        assert_eq!(value(f.ptr()), 3);
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        unsafe { ResetEvent(event) };

        fast_thread.join().unwrap();
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_TIMEOUT);
        assert!(fence(f.ptr()).waiters.lock().unwrap().is_empty());
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        unsafe { CloseHandle(event) };
    }

    #[test]
    fn concurrent_rewind_after_fast_path_load_null_event_rechecks_under_lock() {
        use std::sync::Barrier;

        // Case 1: rewind 9 -> 3 while null-event caller waits for 8 => must not
        // return stale `S_OK`; must block until `set(8)` reaches target.
        {
            let f = Arc::new(TestFence::new(9));
            let loaded = Arc::new(Barrier::new(2));
            let rewound = Arc::new(Barrier::new(2));
            let done = Arc::new(AtomicBool::new(false));
            let (settling, blocked) = mpsc::channel();

            let (f_w, b_l, b_r, done_w) = (
                Arc::clone(&f),
                Arc::clone(&loaded),
                Arc::clone(&rewound),
                Arc::clone(&done),
            );
            let caller = std::thread::spawn(move || {
                let _hook = test_hooks::on_after_fast_load(move || {
                    b_l.wait();
                    b_r.wait();
                });
                let hr = fence(f_w.ptr()).wait_null_event_with(8, || settling.send(()).unwrap());
                done_w.store(true, Ordering::Release);
                hr
            });

            loaded.wait();
            set(f.ptr(), 3);
            rewound.wait();
            blocked.recv_timeout(Duration::from_secs(2)).unwrap();

            // Intermediate value below 8 must keep the caller blocked.
            set(f.ptr(), 7);
            std::thread::sleep(Duration::from_millis(20));
            assert!(!done.load(Ordering::Acquire));

            set(f.ptr(), 8);
            assert!(wait_until_true(&done, Duration::from_secs(2)));
            assert_eq!(caller.join().unwrap(), S_OK);
            assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        }

        // Case 2: rewind 9 -> 3 while null-event caller waits for 2 => still
        // returns `S_OK` after locked re-check without calling `settle`.
        {
            let f = Arc::new(TestFence::new(9));
            let loaded = Arc::new(Barrier::new(2));
            let rewound = Arc::new(Barrier::new(2));
            let settle_calls = Arc::new(AtomicUsize::new(0));

            let (f_w, b_l, b_r, sc) = (
                Arc::clone(&f),
                Arc::clone(&loaded),
                Arc::clone(&rewound),
                Arc::clone(&settle_calls),
            );
            let caller = std::thread::spawn(move || {
                let _hook = test_hooks::on_after_fast_load(move || {
                    b_l.wait();
                    b_r.wait();
                });
                fence(f_w.ptr()).wait_null_event_with(2, || {
                    sc.fetch_add(1, Ordering::Relaxed);
                })
            });

            loaded.wait();
            set(f.ptr(), 3);
            rewound.wait();
            assert_eq!(caller.join().unwrap(), S_OK);
            assert_eq!(settle_calls.load(Ordering::Relaxed), 0);
            assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        }
    }

    #[test]
    fn concurrent_rewind_drains_in_flight_unlocked_set_wakeup() {
        use std::sync::Barrier;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

        let f = Arc::new(TestFence::new(0));
        // SAFETY: manual-reset Win32 event.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(!event.is_null());

        assert_eq!(set_event_on_completion(f.ptr(), 8, event), S_OK);
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_TIMEOUT);

        let before_signal = Arc::new(Barrier::new(2));
        let release_signal = Arc::new(Barrier::new(2));
        let drain_entered = Arc::new(Barrier::new(2));
        let rewind_done = Arc::new(AtomicBool::new(false));

        let f_sig = Arc::clone(&f);
        let b_sig = Arc::clone(&before_signal);
        let b_rel = Arc::clone(&release_signal);
        let signaler = std::thread::spawn(move || {
            let _hook = test_hooks::on_before_unlocked_set_signal(move || {
                b_sig.wait();
                b_rel.wait();
            });
            set(f_sig.ptr(), 9);
        });

        before_signal.wait();

        let f_rew = Arc::clone(&f);
        let b_drain = Arc::clone(&drain_entered);
        let done_rew = Arc::clone(&rewind_done);
        let rewinder = std::thread::spawn(move || {
            let notified = AtomicBool::new(false);
            let _hook = test_hooks::on_drain_wait(move || {
                if !notified.swap(true, Ordering::AcqRel) {
                    b_drain.wait();
                }
            });
            set(f_rew.ptr(), 3);
            done_rew.store(true, Ordering::Release);
        });

        drain_entered.wait();
        assert!(!rewind_done.load(Ordering::Acquire));
        assert_eq!(value(f.ptr()), 9);

        release_signal.wait();
        rewinder.join().unwrap();

        assert_eq!(value(f.ptr()), 3);
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_OBJECT_0);
        unsafe { ResetEvent(event) };

        signaler.join().unwrap();
        assert_eq!(unsafe { WaitForSingleObject(event, 0) }, WAIT_TIMEOUT);
        assert_eq!(fence(f.ptr()).rewind_seq.load(Ordering::Acquire) & 1, 0);
        unsafe { CloseHandle(event) };
    }
}
