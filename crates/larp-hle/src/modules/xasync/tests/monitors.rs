//! Queue monitor lifetime regression reported by pLexiiCoGrapher in VODKA #1391.
use super::*;
use std::ptr::null_mut;
use std::sync::mpsc;

// The worker owns every queue and context even if a reentrant call deadlocks.
fn bounded(check: fn()) {
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(std::panic::catch_unwind(check));
    });
    if let Err(err) = finished.recv_timeout(Duration::from_secs(5)).unwrap() {
        std::panic::resume_unwind(err);
    }
}

extern "system" fn noop(_: *mut c_void, _: bool) {}

#[test]
fn immediate_task_can_start_termination_before_monitor_snapshot() {
    extern "system" fn terminate(context: *mut c_void, _: bool) {
        XTaskQueueTerminate(context.cast(), false, null_mut(), None);
    }
    extern "system" fn observe(context: *mut c_void, handle: *const Queue, _: u32) {
        // SAFETY: the submitting thread owns the observation until submit returns.
        let observed = unsafe { &*context.cast::<AtomicUsize>() };
        let q = queue(handle).unwrap();
        observed.store(lock(&q.accounting.term).outstanding, Ordering::Relaxed);
    }

    bounded(|| {
        let q = Queue::new([Port::new(Mode::Immediate), Port::new(Mode::Manual)]);
        let handle = Arc::as_ptr(&q);
        let observed = AtomicUsize::new(0);
        let context = std::ptr::from_ref(&observed).cast_mut().cast();
        let mut token = 0;
        assert_eq!(XTaskQueueRegisterMonitor(handle, context, Some(observe), &mut token), S_OK);
        let task = Task::new(handle.cast_mut().cast(), terminate);
        assert_eq!(q.submit(WORK, 0, task), S_OK);
        // The immediate task has returned. Only the monitor keeps termination waiting.
        assert!(q.is_terminated());
        assert_eq!(observed.load(Ordering::Relaxed), 1);
        assert_eq!(lock(&q.accounting.term).outstanding, 0);
        assert_eq!(XTaskQueueTerminate(handle, true, null_mut(), None), S_OK);
        XTaskQueueUnregisterMonitor(handle, token);
    });
}

#[test]
fn monitor_can_unregister_dispatch_and_retry_termination_without_waiting() {
    #[derive(Default)]
    struct Probe {
        token: AtomicU64,
        results: Mutex<Vec<(bool, HRESULT, bool, HRESULT)>>,
    }
    extern "system" fn monitor(context: *mut c_void, q: *const Queue, port: u32) {
        // SAFETY: the probe lives through the synchronous monitor dispatch.
        let probe = unsafe { &*context.cast::<Probe>() };
        XTaskQueueUnregisterMonitor(q, probe.token.load(Ordering::Relaxed));
        let dispatched = XTaskQueueDispatch(q, port, 0);
        let wait = XTaskQueueTerminate(q, true, null_mut(), None);
        let terminated = queue(q).unwrap().is_terminated();
        let retry = XTaskQueueTerminate(q, false, null_mut(), None);
        lock(&probe.results).push((dispatched, wait, terminated, retry));
    }

    bounded(|| {
        let q = manual_queue();
        let probe = Probe::default();
        let context = std::ptr::from_ref(&probe).cast_mut().cast();
        let mut token = 0;
        assert_eq!(XTaskQueueRegisterMonitor(q, context, Some(monitor), &mut token), S_OK);
        probe.token.store(token, Ordering::Relaxed);
        assert_eq!(XTaskQueueSubmitDelayedCallback(q, WORK, 0, null_mut(), Some(noop)), S_OK);
        assert_eq!(*lock(&probe.results), [(true, E_ILLEGAL_METHOD_CALL, false, S_OK)]);
        assert!(lock(&queue(q).unwrap().monitors).is_empty());
        assert_eq!(XTaskQueueTerminate(q, true, null_mut(), None), S_OK);
        XTaskQueueCloseHandle(q);
    });
}

#[test]
fn nested_monitor_cannot_wait_on_outer_queue_but_can_wait_on_unrelated_queue() {
    struct Probe {
        outer: Arc<Queue>,
        inner: Arc<Queue>,
        unrelated: Arc<Queue>,
        results: Mutex<Vec<HRESULT>>,
    }
    extern "system" fn monitor(context: *mut c_void, q: *const Queue, _: u32) {
        // SAFETY: both submissions are synchronous and the probe owns all three queues.
        let probe = unsafe { &*context.cast::<Probe>() };
        if q == Arc::as_ptr(&probe.outer) {
            probe.inner.submit(WORK, 0, Task::new(null_mut(), noop));
        } else {
            for target in [&probe.outer, &probe.unrelated] {
                let hr = XTaskQueueTerminate(Arc::as_ptr(target), true, null_mut(), None);
                lock(&probe.results).push(hr);
            }
        }
    }

    bounded(|| {
        let new_queue = || Queue::new([Port::new(Mode::Immediate), Port::new(Mode::Manual)]);
        let probe = Probe {
            outer: new_queue(),
            inner: new_queue(),
            unrelated: new_queue(),
            results: Mutex::default(),
        };
        let context = std::ptr::from_ref(&probe).cast_mut().cast();
        let outer = Arc::as_ptr(&probe.outer);
        let inner = Arc::as_ptr(&probe.inner);
        let mut a = 0;
        let mut b = 0;
        assert_eq!(XTaskQueueRegisterMonitor(outer, context, Some(monitor), &mut a), S_OK);
        assert_eq!(XTaskQueueRegisterMonitor(inner, context, Some(monitor), &mut b), S_OK);
        assert_eq!(probe.outer.submit(WORK, 0, Task::new(null_mut(), noop)), S_OK);
        assert_eq!(*lock(&probe.results), [E_ILLEGAL_METHOD_CALL, S_OK]);
        XTaskQueueUnregisterMonitor(inner, b);
        XTaskQueueUnregisterMonitor(outer, a);
        assert_eq!(XTaskQueueTerminate(outer, true, null_mut(), None), S_OK);
    });
}
