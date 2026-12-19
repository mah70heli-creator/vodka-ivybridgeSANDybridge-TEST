//! Provider overlap reported by pLexiiCoGrapher in VODKA #1391.
use super::*;
use std::ptr::null;
use std::sync::mpsc;

// Keep every borrowed block and context on the worker even if a regression
// wedges a foreign callback. No timeout can unwind across the system ABI.
fn bounded(check: impl FnOnce() + Send + std::panic::UnwindSafe + 'static) {
    let (send, done) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(std::panic::catch_unwind(check));
    });
    if let Err(panic) = done.recv_timeout(Duration::from_secs(10)).unwrap() {
        std::panic::resume_unwind(panic);
    }
}

fn immediate_block<T>(context: &T, callback: CompletionRoutine) -> AsyncBlock {
    let mut queue = null();
    assert_eq!(XTaskQueueCreate(3, 3, &mut queue), S_OK);
    AsyncBlock {
        queue,
        context: std::ptr::from_ref(context).cast_mut().cast(),
        callback: Some(callback),
        internal: [0; 4],
    }
}

#[test]
fn provider_keeps_one_private_block_and_queue_through_result_or_cancel() {
    #[derive(Default)]
    struct Probe {
        operations: Mutex<Vec<(u32, usize, usize, HRESULT)>>,
        completions: Mutex<Vec<(usize, HRESULT)>>,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the test owns the probe and the call owns its provider block.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        // SAFETY: the queue field is immutable through cleanup.
        let handle = unsafe { (*data.block).queue };
        lock(&probe.operations).push((
            op,
            data.block as usize,
            handle as usize,
            XAsyncGetStatus(data.block, false),
        ));
        if op == OP_DO_WORK {
            XAsyncComplete(data.block, S_OK, 1);
            return E_PENDING;
        }
        if op == OP_GET_RESULT {
            // SAFETY: GetResult checked the one-byte buffer.
            unsafe { data.buffer.cast::<u8>().write(17) };
        }
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the caller owns the probe through immediate completion.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        lock(&probe.completions).push((block as usize, XAsyncGetStatus(block, false)));
    }

    for cancel in [false, true] {
        let probe = Probe::default();
        let mut block = immediate_block(&probe, completed);
        let caller = &raw mut block;
        let handle = block.queue as usize;
        let retained = Arc::downgrade(&queue(block.queue).unwrap());
        assert_eq!(
            XAsyncBegin(caller, block.context, null(), null(), Some(provider)),
            S_OK
        );
        let private = lock(&probe.operations)[0].1;
        assert_ne!(private, caller as usize);
        let provider_block = private as *mut AsyncBlock;
        assert!(Arc::ptr_eq(
            &call(caller).unwrap(),
            &call(provider_block).unwrap()
        ));
        XTaskQueueCloseHandle(block.queue);
        assert!(retained.upgrade().is_some());

        if cancel {
            XAsyncCancel(caller);
            assert_eq!(
                *lock(&probe.operations),
                [
                    (OP_BEGIN, private, handle, E_PENDING),
                    (OP_CANCEL, private, handle, E_PENDING),
                    (OP_CLEANUP, private, handle, E_PENDING),
                ]
            );
        } else {
            assert_eq!(XAsyncSchedule(caller, 0), S_OK);
            assert!(retained.upgrade().is_some());
            let mut size = 0;
            assert_eq!(XAsyncGetResultSize(provider_block, &mut size), S_OK);
            assert_eq!(size, 1);
            let mut byte = 0u8;
            assert_eq!(result(caller, null(), &mut byte), S_OK);
            assert_eq!(byte, 17);
            assert_eq!(
                *lock(&probe.operations),
                [
                    (OP_BEGIN, private, handle, E_PENDING),
                    (OP_DO_WORK, private, handle, E_PENDING),
                    (OP_GET_RESULT, private, handle, S_OK),
                    (OP_CLEANUP, private, handle, S_OK),
                ]
            );
        }
        let hr = if cancel { E_ABORT } else { S_OK };
        assert_eq!(*lock(&probe.completions), [(caller as usize, hr)]);
        assert!(call(caller).is_none());
        assert!(retained.upgrade().is_none());
    }
}

#[test]
fn run_receives_private_block_with_caller_context_and_completes_on_original() {
    #[derive(Default)]
    struct Probe {
        work: Mutex<Option<(usize, usize, HRESULT)>>,
        completion: Mutex<Option<(usize, HRESULT)>>,
    }
    extern "system" fn work(block: *mut AsyncBlock) -> HRESULT {
        // SAFETY: the caller's context and queue are valid through dispatch.
        let (probe, handle) = unsafe { (&*(*block).context.cast::<Probe>(), (*block).queue) };
        *lock(&probe.work) = Some((
            block as usize,
            handle as usize,
            XAsyncGetStatus(block, false),
        ));
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the probe lives through the immediate completion.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        *lock(&probe.completion) = Some((block as usize, XAsyncGetStatus(block, false)));
    }

    let probe = Probe::default();
    let mut block = immediate_block(&probe, completed);
    let caller = &raw mut block;
    assert_eq!(XAsyncRun(caller, Some(work)), S_OK);
    let (private, handle, status) = lock(&probe.work).unwrap();
    assert_ne!(private, caller as usize);
    assert_eq!(handle, block.queue as usize);
    assert_eq!(status, E_PENDING);
    assert_eq!(*lock(&probe.completion), Some((caller as usize, S_OK)));
    assert!(call(caller).is_none());
    XTaskQueueCloseHandle(block.queue);
}

#[test]
fn immediate_run_publishes_before_work_monitor_waits_inside_begin() {
    #[derive(Default)]
    struct Probe {
        seen: Vec<(HRESULT, HRESULT)>,
        reuse: Option<HRESULT>,
        replacement_ops: Vec<u32>,
    }
    extern "system" fn work(_: *mut AsyncBlock) -> HRESULT {
        S_OK
    }
    extern "system" fn failed(_: *mut AsyncBlock) -> HRESULT {
        E_FAIL
    }
    extern "system" fn replacement(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the worker keeps the probe alive through cancellation.
        let probe = unsafe { &*(*data).context.cast::<Mutex<Probe>>() };
        lock(probe).replacement_ops.push(op);
        S_OK
    }
    extern "system" fn monitor(context: *mut c_void, _: *const Queue, port: u32) {
        if port == WORK {
            let block = context.cast::<AsyncBlock>();
            // SAFETY: both objects live through synchronous monitor delivery.
            let (context, probe) = unsafe {
                let context = (*block).context;
                (context, &*context.cast::<Mutex<Probe>>())
            };
            let poll = XAsyncGetStatus(block, false);
            let wait = XAsyncGetStatus(block, true);
            if wait == E_FAIL {
                // Reuse the caller before the failed Run's Begin exits. The
                // replacement records Begin synchronously and queues no work.
                let hr = XAsyncBegin(block, context, null(), null(), Some(replacement));
                lock(probe).reuse = Some(hr);
            }
            lock(probe).seen.push((poll, wait));
        }
    }
    extern "system" fn completed(_: *mut AsyncBlock) {}

    bounded(|| {
        let probe = Mutex::new(Probe::default());
        let mut block = immediate_block(&probe, completed);
        let caller = &raw mut block;
        let mut token = 0;
        assert_eq!(
            XTaskQueueRegisterMonitor(block.queue, caller.cast(), Some(monitor), &mut token),
            S_OK
        );
        let success_run = XAsyncRun(caller, Some(work));
        let failed_run = XAsyncRun(caller, Some(failed));
        XTaskQueueUnregisterMonitor(block.queue, token);
        let status = XAsyncGetStatus(caller, false);
        XAsyncCancel(caller);
        XTaskQueueCloseHandle(block.queue);
        let probe = probe.into_inner().unwrap();
        assert_eq!(success_run, S_OK);
        assert_eq!(failed_run, S_OK);
        assert_eq!(probe.seen, [(S_OK, S_OK), (E_FAIL, E_FAIL)]);
        assert_eq!(probe.reuse, Some(S_OK));
        assert_eq!(status, E_PENDING);
        assert_eq!(probe.replacement_ops, [OP_BEGIN, OP_CANCEL, OP_CLEANUP]);
        assert_eq!(XAsyncGetStatus(caller, false), E_ABORT);
        assert!(call(caller).is_none());
    });
}

#[test]
fn zero_size_provider_can_wait_after_completion_and_caller_reuse() {
    #[derive(Default)]
    struct Probe(Mutex<Vec<(&'static str, HRESULT)>>);
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the probe and private block outlive these provider calls.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        match op {
            OP_BEGIN => {
                XAsyncComplete(data.block, S_OK, 0);
                let poll = XAsyncGetStatus(data.block, false);
                let wait = XAsyncGetStatus(data.block, true);
                lock(&probe.0).extend([("poll", poll), ("wait", wait)]);
            }
            OP_CLEANUP => {
                XAsyncComplete(data.block, E_FAIL, 0);
                lock(&probe.0).push(("cleanup", XAsyncGetStatus(data.block, false)));
            }
            _ => {}
        }
        S_OK
    }
    extern "system" fn replacement(_: u32, _: *const ProviderData) -> HRESULT {
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the original caller is live through immediate delivery.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        let hr = XAsyncGetStatus(block, true);
        if hr == S_OK {
            let next = XAsyncBegin(
                block,
                std::ptr::null_mut(),
                null(),
                null(),
                Some(replacement),
            );
            lock(&probe.0).extend([("complete", hr), ("reuse", next)]);
        }
    }

    bounded(|| {
        let probe = Probe::default();
        let mut block = immediate_block(&probe, completed);
        let caller = &raw mut block;
        assert_eq!(
            XAsyncBegin(caller, block.context, null(), null(), Some(provider)),
            S_OK
        );
        let status = XAsyncGetStatus(caller, false);
        XAsyncCancel(caller);
        XTaskQueueCloseHandle(block.queue);
        assert_eq!(status, E_PENDING);
        assert_eq!(
            *lock(&probe.0),
            [
                ("complete", S_OK),
                ("reuse", S_OK),
                ("poll", S_OK),
                ("wait", S_OK),
                ("cleanup", S_OK),
            ]
        );
    });
}

#[test]
fn termination_counts_drained_work_through_begin_cleanup_and_inline_completion() {
    termination_during_begin(false);
}

#[test]
fn termination_counts_drained_work_through_cleanup_after_early_success() {
    termination_during_begin(true);
}

fn termination_during_begin(early_success: bool) {
    struct Probe {
        early_success: bool,
        scheduled: mpsc::Sender<HRESULT>,
        resume: Mutex<mpsc::Receiver<()>>,
        drained: mpsc::Sender<(bool, usize)>,
        events: Mutex<Vec<(&'static str, HRESULT)>>,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the scoped test keeps the provider context through termination.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        match op {
            OP_BEGIN => {
                let hr = XAsyncSchedule(data.block, 0);
                if probe.early_success {
                    XAsyncComplete(data.block, S_OK, 0);
                }
                let _ = probe.scheduled.send(hr);
                if lock(&probe.resume)
                    .recv_timeout(Duration::from_secs(5))
                    .is_err()
                {
                    lock(&probe.events).push(("timeout", E_FAIL));
                }
                let hr = XAsyncGetStatus(data.block, true);
                lock(&probe.events).push(("begin exit", hr));
            }
            OP_DO_WORK => lock(&probe.events).push(("unexpected work", E_FAIL)),
            OP_CLEANUP => {
                let hr = XAsyncGetStatus(data.block, false);
                lock(&probe.events).push(("cleanup", hr));
            }
            _ => {}
        }
        S_OK
    }
    extern "system" fn marker(context: *mut c_void, canceled: bool) {
        // SAFETY: the fixture owns the block, queue and probe until both joins.
        let block = context.cast::<AsyncBlock>();
        let (probe, handle) = unsafe { (&*(*block).context.cast::<Probe>(), (*block).queue) };
        let q = queue(handle).unwrap();
        let outstanding = lock(&q.accounting.term).outstanding;
        let _ = probe.drained.send((canceled, outstanding));
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the caller and queue live until the scoped workers return.
        let (probe, handle) = unsafe { (&*(*block).context.cast::<Probe>(), (*block).queue) };
        let hr = XAsyncGetStatus(block, true);
        let wait = XTaskQueueTerminate(handle, true, std::ptr::null_mut(), None);
        lock(&probe.events).extend([("complete", hr), ("self wait", wait)]);
    }
    extern "system" fn terminated(context: *mut c_void) {
        // SAFETY: the probe outlives synchronous termination.
        let probe = unsafe { &*context.cast::<Probe>() };
        lock(&probe.events).push(("terminated", S_OK));
    }

    bounded(move || {
        let (scheduled, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (drained, checkpoint) = mpsc::channel();
        let probe = Probe {
            early_success,
            scheduled,
            resume: Mutex::new(resume),
            drained,
            events: Mutex::default(),
        };
        let mut block = manual_block();
        block.context = std::ptr::from_ref(&probe).cast_mut().cast();
        if !early_success {
            block.callback = Some(completed);
        }
        let address = &raw mut block as usize;
        let handle = block.queue as usize;
        let context = block.context as usize;
        let timeout = Duration::from_secs(5);
        std::thread::scope(|scope| {
            let begin = scope.spawn(move || {
                XAsyncBegin(
                    address as *mut AsyncBlock,
                    context as *mut c_void,
                    null(),
                    null(),
                    Some(provider),
                )
            });
            assert_eq!(ready.recv_timeout(timeout).unwrap(), S_OK);
            // FIFO puts this checkpoint after the canceled task has returned.
            assert_eq!(
                XTaskQueueSubmitDelayedCallback(
                    handle as *const Queue,
                    WORK,
                    0,
                    address as *mut c_void,
                    Some(marker),
                ),
                S_OK
            );
            let terminate = scope.spawn(move || {
                XTaskQueueTerminate(
                    handle as *const Queue,
                    true,
                    context as *mut c_void,
                    Some(terminated),
                )
            });
            let snapshot = checkpoint.recv_timeout(timeout).unwrap();
            let status = XAsyncGetStatus(address as *mut AsyncBlock, false);
            release.send(()).unwrap();
            assert_eq!(begin.join().unwrap(), S_OK);
            assert_eq!(terminate.join().unwrap(), S_OK);
            assert_eq!(snapshot, (true, 2)); // Marker plus pending provider cleanup.
            assert_eq!(status, if early_success { S_OK } else { E_PENDING });
        });
        XTaskQueueCloseHandle(block.queue);
        if early_success {
            assert_eq!(
                *lock(&probe.events),
                [("begin exit", S_OK), ("cleanup", S_OK), ("terminated", S_OK)]
            );
            return;
        }
        assert_eq!(
            *lock(&probe.events),
            [
                ("begin exit", E_ABORT),
                ("cleanup", E_PENDING),
                ("complete", E_ABORT),
                ("self wait", E_ILLEGAL_METHOD_CALL),
                ("terminated", S_OK),
            ]
        );
    });
}

#[test]
fn begin_returning_during_get_result_cannot_clean_up_the_context() {
    struct Probe {
        events: Mutex<Vec<&'static str>>,
        published: mpsc::Sender<()>,
        reading: mpsc::Sender<()>,
        resume_begin: Mutex<mpsc::Receiver<()>>,
        resume_result: Mutex<mpsc::Receiver<()>>,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the test keeps the probe through both calls.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        let timeout = Duration::from_secs(5);
        match op {
            OP_BEGIN => {
                XAsyncComplete(data.block, S_OK, 1);
                let _ = probe.published.send(());
                if lock(&probe.resume_begin).recv_timeout(timeout).is_err() {
                    lock(&probe.events).push("result blocked");
                }
                lock(&probe.events).push("begin exit");
            }
            OP_GET_RESULT => {
                lock(&probe.events).push("result");
                let _ = probe.reading.send(());
                if lock(&probe.resume_result).recv_timeout(timeout).is_err() {
                    lock(&probe.events).push("begin blocked");
                }
                // SAFETY: GetResult checked the one-byte buffer.
                unsafe { data.buffer.cast::<u8>().write(42) };
                lock(&probe.events).push("result exit");
            }
            OP_CLEANUP => lock(&probe.events).push("cleanup"),
            _ => {}
        }
        S_OK
    }

    let (published, ready) = mpsc::channel();
    let (reading, resume_begin) = mpsc::channel();
    let (returned, resume_result) = mpsc::channel();
    let probe = Probe {
        events: Mutex::default(),
        published,
        reading,
        resume_begin: Mutex::new(resume_begin),
        resume_result: Mutex::new(resume_result),
    };
    let mut block = manual_block();
    let caller = &raw mut block;
    let address = caller as usize;
    let context = std::ptr::from_ref(&probe) as usize;
    std::thread::scope(|scope| {
        let begin = scope.spawn(move || {
            let hr = XAsyncBegin(
                address as *mut AsyncBlock,
                context as *mut c_void,
                null(),
                null(),
                Some(provider),
            );
            returned.send(()).unwrap();
            hr
        });
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut byte = 0u8;
        assert_eq!(result(caller, null(), &mut byte), S_OK);
        assert_eq!(byte, 42);
        assert_eq!(begin.join().unwrap(), S_OK);
    });
    XTaskQueueCloseHandle(block.queue);
    assert_eq!(
        *lock(&probe.events),
        ["result", "begin exit", "result exit", "cleanup"]
    );
}

#[test]
fn nested_pending_work_keeps_context_until_outer_exit_on_external_cancel() {
    struct Probe {
        events: Mutex<Vec<&'static str>>,
        nested_returned: mpsc::Sender<HRESULT>,
        resume: Mutex<mpsc::Receiver<()>>,
        entered: AtomicBool,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the test owns the probe through both dispatches and completion.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        match op {
            OP_DO_WORK if !probe.entered.swap(true, Ordering::Relaxed) => {
                lock(&probe.events).push("outer");
                let hr = XAsyncSchedule(data.block, 0);
                let _ = probe.nested_returned.send(hr);
                if lock(&probe.resume)
                    .recv_timeout(Duration::from_secs(5))
                    .is_err()
                {
                    lock(&probe.events).push("cancel blocked");
                }
                lock(&probe.events).push("exit");
                return E_PENDING;
            }
            OP_DO_WORK => {
                lock(&probe.events).push("inner");
                return E_PENDING;
            }
            OP_CANCEL => lock(&probe.events).push("cancel"),
            OP_CLEANUP => lock(&probe.events).push("cleanup"),
            _ => {}
        }
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the probe outlives the immediate completion.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        lock(&probe.events).push("complete");
    }

    let (nested_returned, ready) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let probe = Probe {
        events: Mutex::default(),
        nested_returned,
        resume: Mutex::new(resume),
        entered: AtomicBool::new(false),
    };
    let mut block = immediate_block(&probe, completed);
    let ptr = &raw mut block;
    assert_eq!(
        XAsyncBegin(ptr, block.context, null(), null(), Some(provider)),
        S_OK
    );
    let address = ptr as usize;
    std::thread::scope(|scope| {
        let worker = scope.spawn(move || XAsyncSchedule(address as *mut AsyncBlock, 0));
        assert_eq!(ready.recv_timeout(Duration::from_secs(5)).unwrap(), S_OK);
        XAsyncCancel(ptr);
        XAsyncCancel(ptr);
        release.send(()).unwrap();
        assert_eq!(worker.join().unwrap(), S_OK);
    });
    assert_eq!(XAsyncGetStatus(ptr, false), E_ABORT);
    assert!(call(ptr).is_none());
    XTaskQueueCloseHandle(block.queue);
    assert_eq!(
        *lock(&probe.events),
        ["outer", "inner", "cancel", "exit", "cleanup", "complete"]
    );
}

#[test]
fn immediate_result_can_be_consumed_and_block_reused_before_work_returns() {
    #[derive(Default)]
    struct Probe {
        events: Mutex<Vec<&'static str>>,
        observed: Mutex<Option<(HRESULT, u8, HRESULT)>>,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: this test keeps the probe alive past both calls.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        match op {
            OP_DO_WORK => {
                lock(&probe.events).push("work");
                XAsyncComplete(data.block, S_OK, 1);
                lock(&probe.events).push("exit");
                return E_PENDING;
            }
            OP_GET_RESULT => {
                lock(&probe.events).push("result");
                // SAFETY: the runtime checked the one-byte output buffer.
                unsafe { data.buffer.cast::<u8>().write(42) };
            }
            OP_CLEANUP => {
                lock(&probe.events).push("cleanup");
                // A reentrant completion from old cleanup must never hit the
                // replacement, even if the title already consumed the result.
                XAsyncComplete(data.block, E_FAIL, 0);
            }
            _ => {}
        }
        S_OK
    }
    extern "system" fn replacement(_: u32, _: *const ProviderData) -> HRESULT {
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: both calls are synchronous and the probe outlives both.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        if XAsyncGetStatus(block, false) != S_OK {
            return;
        }
        let mut byte = 0u8;
        let hr = result(block, null(), &mut byte);
        let next = XAsyncBegin(
            block,
            std::ptr::null_mut(),
            null(),
            null(),
            Some(replacement),
        );
        *lock(&probe.observed) = Some((hr, byte, next));
        lock(&probe.events).push("reused");
    }

    let probe = Probe::default();
    let mut block = immediate_block(&probe, completed);
    let ptr = &raw mut block;
    assert_eq!(
        XAsyncBegin(ptr, block.context, null(), null(), Some(provider)),
        S_OK
    );
    assert_eq!(XAsyncSchedule(ptr, 0), S_OK);
    let status = XAsyncGetStatus(ptr, false);
    XAsyncCancel(ptr);
    XTaskQueueCloseHandle(block.queue);
    assert_eq!(*lock(&probe.observed), Some((S_OK, 42, S_OK)));
    assert_eq!(status, E_PENDING);
    assert_eq!(
        *lock(&probe.events),
        ["work", "result", "reused", "exit", "cleanup"]
    );
}

#[test]
fn cancel_closes_admission_and_can_complete_reentrantly() {
    #[derive(Default)]
    struct Probe {
        events: Mutex<Vec<&'static str>>,
        canceling: AtomicBool,
    }
    extern "system" fn provider(op: u32, data: *const ProviderData) -> HRESULT {
        // SAFETY: the test owns the probe through all immediate dispatches.
        let (data, probe) = unsafe { (&*data, &*(*data).context.cast::<Probe>()) };
        match op {
            OP_CANCEL if !probe.canceling.swap(true, Ordering::Relaxed) => {
                lock(&probe.events).push("cancel");
                XAsyncSchedule(data.block, 0);
                XAsyncCancel(data.block);
                XAsyncComplete(data.block, S_OK, 0);
                lock(&probe.events).push("exit");
            }
            OP_CANCEL => lock(&probe.events).push("duplicate cancel"),
            OP_DO_WORK => {
                lock(&probe.events).push("late work");
                return E_PENDING;
            }
            OP_CLEANUP => lock(&probe.events).push("cleanup"),
            _ => {}
        }
        S_OK
    }
    extern "system" fn completed(block: *mut AsyncBlock) {
        // SAFETY: the test keeps the probe through immediate completion.
        let probe = unsafe { &*(*block).context.cast::<Probe>() };
        lock(&probe.events).push("complete");
    }

    let probe = Probe::default();
    let mut block = immediate_block(&probe, completed);
    let ptr = &raw mut block;
    assert_eq!(
        XAsyncBegin(ptr, block.context, null(), null(), Some(provider)),
        S_OK
    );
    XAsyncCancel(ptr);
    XTaskQueueCloseHandle(block.queue);
    assert_eq!(*lock(&probe.events), ["cancel", "exit", "cleanup", "complete"]);
    assert_eq!(XAsyncGetStatus(ptr, false), S_OK);
    assert!(call(ptr).is_none());
}
