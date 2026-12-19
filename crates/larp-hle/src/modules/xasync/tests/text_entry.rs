use super::*;
use std::ptr::{null, null_mut};
use std::sync::mpsc;

fn start_worker(
    block: *mut AsyncBlock,
    identity: *const c_void,
    bytes: Arc<Mutex<Vec<u8>>>,
    work: impl FnOnce() -> Result<Vec<u8>, HRESULT> + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let mut worker = None;
    let hr = spawn_pending_with(block, identity, bytes, work, |task| {
        worker = Some(std::thread::Builder::new().spawn(task)?);
        Ok(())
    });
    assert_eq!(hr, S_OK);
    worker.unwrap()
}

fn cancel_then_reuse(late: Result<Vec<u8>, HRESULT>) {
    let mut block = manual_block();
    let probe = StatusProbe::attach(&mut block);
    let bytes = Arc::default();
    let storage = Arc::downgrade(&bytes);
    let (started, entered) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let worker = start_worker(&mut block, null(), bytes, move || {
        started.send(()).unwrap();
        resume.recv().unwrap();
        late
    });
    entered.recv_timeout(Duration::from_secs(5)).unwrap();
    let original = Arc::downgrade(&call(&mut block).unwrap());
    assert_eq!(storage.strong_count(), 2);

    XAsyncCancel(&mut block);
    assert_eq!(XAsyncGetStatus(&mut block, false), E_ABORT);
    assert!(call(&mut block).is_none());
    assert_eq!(storage.strong_count(), 1); // Only the blocked worker remains.
    assert!(XTaskQueueDispatch(block.queue, COMPLETION, 0));
    assert_eq!(*lock(&probe.completions), [(E_ABORT, true)]);

    let replacement = WorkCounts::default();
    replacement.begin(&mut block);
    release.send(()).unwrap();
    // Join after the old worker has attempted completion, even on error.
    worker.join().unwrap();
    assert!(original.upgrade().is_none());
    assert!(storage.upgrade().is_none());
    assert_eq!(XAsyncGetStatus(&mut block, false), E_PENDING);
    assert_eq!(words(&mut block).1.load(Ordering::Acquire), 0);
    assert!(!XTaskQueueDispatch(block.queue, COMPLETION, 0));
    replacement.check(0, 0);

    XAsyncComplete(&mut block, S_OK, 0);
    replacement.check(0, 1);
    assert!(XTaskQueueDispatch(block.queue, COMPLETION, 0));
    assert_eq!(*lock(&probe.completions), [(E_ABORT, true), (S_OK, true)]);
    assert!(!XTaskQueueDispatch(block.queue, COMPLETION, 0));
    XTaskQueueCloseHandle(block.queue);
}

#[test]
fn late_success_after_cancel_leaves_reused_block_pending() {
    cancel_then_reuse(Ok(b"old\0".to_vec()));
}

#[test]
fn late_error_after_cancel_leaves_reused_block_pending() {
    cancel_then_reuse(Err(E_ABORT));
}

#[test]
fn result_survives_short_buffer_and_is_cleaned_up_once() {
    static TEXT: u8 = 0;
    let mut block = manual_block();
    let bytes = Arc::default();
    let storage = Arc::downgrade(&bytes);
    let identity = (&raw const TEXT).cast();
    let text = b"abc\0";
    let worker = start_worker(&mut block, identity, bytes, move || Ok(text.to_vec()));
    worker.join().unwrap();
    let mut size = 0;
    assert_eq!(XAsyncGetResultSize(&mut block, &mut size), S_OK);
    assert_eq!(size, text.len());
    let mut out = [0xffu8; 4];
    let buffer = out.as_mut_ptr().cast();
    assert_eq!(
        XAsyncGetResult(&mut block, identity, size - 1, buffer, null_mut()),
        E_NOT_SUFFICIENT_BUFFER
    );
    assert_eq!(storage.strong_count(), 1);
    let mut used = 0;
    assert_eq!(
        XAsyncGetResult(&mut block, identity, size, buffer, &mut used),
        S_OK
    );
    assert_eq!(used, size);
    assert_eq!(&out, text);
    assert!(storage.upgrade().is_none());
    assert!(call(&mut block).is_none());
    assert_eq!(
        XAsyncGetResult(&mut block, identity, size, buffer, null_mut()),
        E_ILLEGAL_METHOD_CALL
    );
    XTaskQueueCloseHandle(block.queue);
}

#[test]
fn dismissed_dialog_delivers_abort_once_and_releases_block() {
    let mut block = manual_block();
    let probe = StatusProbe::attach(&mut block);
    assert_eq!(pending_with(&mut block, null(), || Err(E_ABORT)), S_OK);
    assert!(XTaskQueueDispatch(block.queue, COMPLETION, 5_000));
    assert_eq!(*lock(&probe.completions), [(E_ABORT, true)]);
    assert!(call(&mut block).is_none());
    assert!(!XTaskQueueDispatch(block.queue, COMPLETION, 0));
    XTaskQueueCloseHandle(block.queue);
}

#[test]
fn refused_spawn_completes_accepted_call_once_and_releases_storage() {
    let mut block = manual_block();
    let probe = StatusProbe::attach(&mut block);
    let bytes = Arc::default();
    let storage = Arc::downgrade(&bytes);
    let hr = spawn_pending_with(
        &mut block,
        null(),
        bytes,
        || panic!("refused dialog ran"),
        |_| Err(std::io::ErrorKind::WouldBlock.into()),
    );
    assert_eq!(hr, S_OK);
    assert_eq!(XAsyncGetStatus(&mut block, false), E_FAIL);
    assert_eq!(words(&mut block).1.load(Ordering::Acquire), 0);
    assert!(call(&mut block).is_none());
    assert!(storage.upgrade().is_none());
    assert!(lock(&probe.completions).is_empty());
    assert!(XTaskQueueDispatch(block.queue, COMPLETION, 0));
    assert_eq!(*lock(&probe.completions), [(E_FAIL, true)]);
    assert!(!XTaskQueueDispatch(block.queue, COMPLETION, 0));
    XTaskQueueCloseHandle(block.queue);
}

#[test]
fn refused_spawn_after_cancel_does_not_complete_reused_block() {
    let mut block = manual_block();
    let probe = StatusProbe::attach(&mut block);
    let replacement = WorkCounts::default();
    let address = &raw mut block;
    let queue = block.queue;
    let hr = spawn_pending_with(
        address,
        null(),
        Arc::default(),
        || panic!("refused dialog ran"),
        |_| {
            XAsyncCancel(address);
            assert!(XTaskQueueDispatch(queue, COMPLETION, 0));
            replacement.begin(address);
            Err(std::io::ErrorKind::WouldBlock.into())
        },
    );
    assert_eq!(hr, S_OK);
    assert_eq!(*lock(&probe.completions), [(E_ABORT, true)]);
    assert_eq!(XAsyncGetStatus(&mut block, false), E_PENDING);
    assert!(!XTaskQueueDispatch(queue, COMPLETION, 0));
    replacement.check(0, 0);
    XAsyncComplete(&mut block, S_OK, 0);
    replacement.check(0, 1);
    assert!(XTaskQueueDispatch(queue, COMPLETION, 0));
    assert_eq!(*lock(&probe.completions), [(E_ABORT, true), (S_OK, true)]);
    assert!(!XTaskQueueDispatch(queue, COMPLETION, 0));
    XTaskQueueCloseHandle(queue);
}

#[test]
fn refused_registration_releases_storage_without_starting_work() {
    let mut block = manual_block();
    let existing = WorkCounts::default();
    existing.begin(&mut block);
    let bytes = Arc::default();
    let storage = Arc::downgrade(&bytes);
    let refused = spawn_pending_with(
        &mut block,
        null(),
        bytes,
        || panic!("refused dialog ran"),
        |_| panic!("registration failed before spawn"),
    );
    assert_eq!(refused, E_INVALIDARG);
    assert!(storage.upgrade().is_none());
    assert_eq!(XAsyncGetStatus(&mut block, false), E_PENDING);
    XAsyncCancel(&mut block);
    existing.check(0, 1);
    XTaskQueueCloseHandle(block.queue);
}
