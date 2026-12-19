//! The title's view slots go back to its pool only when no list in flight
//! can name them, and their host slots keep what they showed until then.
//!
//! The title gives a view slot back with `desc_view_pool_free`, a lock-free
//! push onto a list that is last in, first out, with no frame count and no
//! fence: the slot freed last is the next one handed out.
//! Two of its paths free a slot
//! while frames in flight still pick it by the index in their data (a
//! material's parameter change, the mip record's release): lists recorded
//! before the free, and for the mip record's release lists of the frame
//! being recorded at the free, recorded after it, carry the index (the same
//! section). On the console that shows nothing: at most one frame is in
//! flight, and a slot handed out again names nothing until its texture's
//! reads are complete, then complete memory. Here the slot's next view is of
//! a host texture whose bytes are copied in at the next submission, and a
//! list sent before reads the texture's piece of the heap as it was left.
//!
//! So the push waits: [`defer`] (from the detour of `desc_view_pool_free`,
//! on the title's thread) queues the slot, and it is pushed ([`send`], and
//! at each later free) only after a frame wait and a submission fence.
//! The title can still record the freed index into the next frame. Allow
//! one frame beyond the swap-chain depth, at least four submit frames.
//! A free can run on any title thread while detached lists still await
//! submission, so only [`send`] can stamp a slot. It runs just before the
//! host increments its submission counter. Wait for that next submission
//! even if the GPU has finished everything started so far.
//!
//! [`defer`] clears the record word the push will overwrite with the list's
//! link. No title code reads a freed slot's record or writes a new view
//! into it until the pool hands it out again.
//!
//! The same wait keeps the host slot: a slot freed while it showed a texture
//! of `crate::texevents`' registry keeps showing it while the slot waits here
//! (`crate::texevents::freed_held`), for the lists above, which may run up to
//! the push. Just before the push [`send`] ends that hold, and the host slot
//! is made from its record, null (`crate::texevents::slot_returning`): after
//! the push the pool may give the slot to a view on any thread at once, and
//! that view's making must find the hold over. So no record is ever written
//! in a slot whose hold stands, and one clock, this module's, ends both.
//!
//! The pool has no count of its own and its callers assume a nonempty
//! list. Warn if the backlog exceeds [`LIMIT`]. Pressure must never let a
//! live slot bypass either gate.
//!
//! What the push calls is the title's function as it was, which is a
//! compare-and-exchange loop on the pool's globals and may run on any
//! thread.

use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};

// Two-phase retirement adapted from recompdev/tequila 49973e7 (W5A, GPL-3.0).
/// Follow Streamline when it owns the swap chain. On the plain path
/// LARP_SWAP_BUFFERS selects the retirement depth only.
pub(crate) fn swap_buffers() -> u64 {
    if !crate::xefg::on() && crate::streamline::active() {
        u64::from(crate::streamline::buffers())
    } else {
        static COUNT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *COUNT.get_or_init(|| plain_swap_buffers(std::env::var("LARP_SWAP_BUFFERS").ok().as_deref()))
    }
}

fn plain_swap_buffers(raw: Option<&str>) -> u64 {
    raw.and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(3).clamp(2, 4) as u64
}

fn frames_for(buffers: u64) -> u64 {
    buffers.max(3) + 1
}

/// The worker itself counts as busy until it returns. Its FIFO predecessors
/// have already run, so it can stamp even when more work is queued.
pub(crate) fn may_stamp() -> bool {
    stamp_allowed(crate::submitahead::busy(), crate::submitahead::on_worker)
}

fn stamp_allowed(busy: bool, on_worker: impl FnOnce() -> bool) -> bool {
    !busy || on_worker()
}

/// Warning threshold. The pool holds 327,680 slots, with about 2,800
/// freed per frame in a driven run.
const LIMIT: usize = 65_536;

struct Waiting {
    slot: u64,
    /// The frame of the free.
    frame: u64,
    /// Submission to wait for after the frame grace period, or 0 until stamped.
    stamp: u64,
}

struct Queue {
    entries: VecDeque<Waiting>,
    /// Length of the stamped prefix `entries[0..stamped]` whose entries all
    /// have `stamp != 0`; every entry at `stamped..` still has `stamp == 0`.
    /// Advancing this cursor avoids rescanning thousands of already-stamped
    /// entries on every `defer` / `send`.
    stamped: usize,
}

impl Queue {
    const fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            stamped: 0,
        }
    }

    fn push(&mut self, slot: u64, frame: u64) {
        self.entries.push_back(Waiting { slot, frame, stamp: 0 });
    }

    /// Only the ordered submit path can establish a new fence. The free
    /// path can drain the completed prefix without consulting submit state.
    fn stamp(&mut self, frame: u64, started: u64, can_stamp: bool, wait: u64) {
        if !can_stamp {
            return;
        }
        while let Some(w) = self.entries.get_mut(self.stamped) {
            if frame < w.frame.saturating_add(wait) {
                break;
            }
            w.stamp = started.saturating_add(1);
            self.stamped += 1;
        }
    }

    fn take_ready(&mut self, frame: u64, finished: u64) -> (Vec<u64>, u64) {
        let mut ready = Vec::new();
        let mut waited_frames = 0;
        while self.stamped > 0 && self.entries[0].stamp <= finished {
            let w = self.entries.pop_front().unwrap();
            waited_frames += frame.saturating_sub(w.frame);
            ready.push(w.slot);
            self.stamped -= 1;
        }
        (ready, waited_frames)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
/// Lock-free mirror of `!QUEUE.entries.is_empty()` so [`send`] skips locking
/// `QUEUE` when idle.
static HAS_WAITING: AtomicBool = AtomicBool::new(false);

/// `desc_view_pool_free` as it was (`apps/larp` `hooks`), as an address;
/// 0 until the detour is placed.
static PUSH: AtomicUsize = AtomicUsize::new(0);

const DEFERRED: usize = 0;
const PUSHED: usize = 1;
const OVER_LIMIT: usize = 2;
const WAITED_FRAMES: usize = 3;
/// Host slots made null while their slot waits here: of texture and other
/// views (must be 0: `crate::texevents::freed_held` keeps a registry
/// texture's), of buffer views (the draws' pass over the buffer views picked
/// by index, `crate::draw`, looks at a freed one again and makes it null).
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
const NULLED_WAITING: usize = 4;
const COUNTS: usize = 6;
static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static MOST: AtomicU64 = AtomicU64::new(0);
static LIMIT_SAID: AtomicBool = AtomicBool::new(false);
/// Adapted from lemonteaau's iceboerg00/larp-amd#209 via vodka-rdna
/// 1d86ea3. A Radeon draw can still read the descriptor and its stride
/// after the title has cleared the record. Keep a separate index because
/// registration must precede that clear, before the slot enters QUEUE.
#[derive(Default)]
struct Holds {
    slots: Mutex<HashSet<u64>>,
    any: AtomicBool,
}

impl Holds {
    fn register(&self, slot: u64) {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        if slots.insert(slot) && slots.len() == 1 {
            self.any.store(true, Release);
        }
    }

    fn contains(&self, slot: u64) -> bool {
        self.any.load(Acquire)
            && self.slots.lock().unwrap_or_else(|e| e.into_inner()).contains(&slot)
    }

    fn release(&self, ready: &[u64]) {
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        for slot in ready {
            slots.remove(slot);
        }
        if slots.is_empty() {
            self.any.store(false, Release);
        }
    }
}

static WAITING: std::sync::LazyLock<Holds> = std::sync::LazyLock::new(Holds::default);

fn track_holds() -> bool {
    cfg!(feature = "diagnostics") || crate::vendor::policy().radeon_descriptor_holds
}

/// The title pool detour owns the eventual return of every freed slot.
pub(crate) fn active() -> bool {
    PUSH.load(Relaxed) != 0
}

/// Whether the slot at `slot` (its record's address) waits here for its push.
pub(crate) fn waits(slot: u64) -> bool {
    WAITING.contains(slot)
}

/// The detour is placed: `push` is `desc_view_pool_free` as it was.
pub fn placed(push: usize) {
    PUSH.store(push, Relaxed);
}

fn clear_record(slot: u64, holds: Option<&Holds>) {
    // No holds lock spans a record write, a queue lock or a host call.
    if let Some(holds) = holds {
        holds.register(slot);
    }
    // A write of the record, counted as the layer's writes are
    // (`crate::descriptor::writing`).
    {
        let _writing = crate::descriptor::writing(slot);
        // SAFETY: the slot's record, which the title gave up with this call
        // and which no thread writes until the pool hands the slot out
        // again; the push writes this word.
        unsafe { (slot as *mut u32).write_unaligned(0) };
    }
}

/// The title freed the view slot at `slot` (its record's address), and the
/// layer has been told: the record reads as no view from here on, and the
/// slot goes back to the title's pool when no list in flight can name it
/// (module comment). The slots that can go back now do.
pub fn defer(slot: u64) {
    clear_record(slot, track_holds().then(|| &*WAITING));
    FRAME[DEFERRED].fetch_add(1, Relaxed);
    let push = PUSH.load(Relaxed);
    let ((ready, waited_frames), over_limit) = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        let frame = crate::frame::current();
        q.push(slot, frame);
        MOST.fetch_max(q.entries.len() as u64, Relaxed);
        let out = if push != 0 {
            q.take_ready(frame, crate::host::finished())
        } else {
            (Vec::new(), 0)
        };
        HAS_WAITING.store(!q.entries.is_empty(), Release);
        (out, q.entries.len() > LIMIT)
    };
    if over_limit {
        FRAME[OVER_LIMIT].fetch_add(1, Relaxed);
        if !LIMIT_SAID.swap(true, Relaxed) {
            tracing::warn!("freed view slots: more than {LIMIT} waiting for safe reuse");
        }
    }
    if push != 0 {
        finish_send(push, ready, waited_frames);
    }
}

/// Pushes the slots whose wait is over (module comment), each after the
/// layer's hold on its host slot is ended; from [`defer`] and once a
/// submission (`Host::submit`). The holds are ended outside the queue's
/// lock: ending one takes the registry's lock and makes the host slot.
pub(crate) fn send() {
    let push = PUSH.load(Relaxed);
    if push == 0 || !HAS_WAITING.load(Acquire) {
        return;
    }
    let (ready, waited_frames) = {
        let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if q.entries.is_empty() {
            HAS_WAITING.store(false, Release);
            return;
        }
        let frame = crate::frame::current();
        let out = q.take_ready(frame, crate::host::finished());
        // Sample started after the FIFO check in case it just went idle.
        let can_stamp = may_stamp();
        q.stamp(frame, crate::host::started(), can_stamp, frames_for(swap_buffers()));
        if q.entries.is_empty() {
            HAS_WAITING.store(false, Release);
        }
        out
    };
    finish_send(push, ready, waited_frames);
}

fn finish_send(push: usize, ready: Vec<u64>, waited_frames: u64) {
    if waited_frames > 0 {
        FRAME[WAITED_FRAMES].fetch_add(waited_frames, Relaxed);
    }
    if ready.is_empty() {
        return;
    }
    FRAME[PUSHED].fetch_add(ready.len() as u64, Relaxed);
    if track_holds() {
        WAITING.release(&ready);
    }
    // SAFETY: `desc_view_pool_free(slot)` as it was, for a slot the title
    // freed and nothing has taken since; a compare-and-exchange loop on the
    // pool's list, on any thread.
    let push: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(push) };
    for slot in ready {
        // Before the push: once the pool has the slot, a view written there
        // on another thread is made at once and must find no hold.
        crate::texevents::slot_returning(slot);
        crate::descriptor::view_slot_returning(slot);
        push(slot);
    }
}

/// Diagnostics: the host slot of the title slot at `handle` was made null;
/// `buffer`: it held a buffer view. Counted if the slot waits here; of
/// texture and other views, counted by `what` it showed (the texture's
/// description) for the periodic line, and the first [`SAID`] since the
/// start or the title's last frame reset ([`frame_reset`]) said with `how`
/// (who made it null). What it showed, if it was so counted.
#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
pub(crate) fn nulled(handle: u64, buffer: bool, what: impl FnOnce() -> String, how: impl FnOnce() -> String) -> Option<String> {
    #[cfg(feature = "diagnostics")]
    if PUSH.load(Relaxed) != 0 && waits(handle) {
        FRAME[NULLED_WAITING + usize::from(buffer)].fetch_add(1, Relaxed);
        if !buffer {
            let what = what();
            if NULLED_SAID.fetch_add(1, Relaxed) < SAID {
                tracing::trace!(
                    "freed view slots: the host slot of {handle:#x} made null while the slot is held back: it showed \
                     {what}; {} (frame {})",
                    how(),
                    crate::frame::current()
                );
            }
            *NULLED_BY.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Default::default).entry(what.clone()).or_insert(0) += 1;
            return Some(what);
        }
    }
    None
}

/// The title's frame reset begins (`crate::dlss::resetting`): diagnostics
/// builds say the next [`SAID`] nulls of [`nulled`] again, those of what the
/// reset releases.
pub(crate) fn frame_reset() {
    #[cfg(feature = "diagnostics")]
    {
        NULLED_SAID.store(0, Relaxed);
        tracing::debug!("freed view slots: the title's frame reset begins (frame {})", crate::frame::current());
    }
}

/// The nulls [`nulled`] says at most, from the start and from each frame
/// reset.
#[cfg(feature = "diagnostics")]
const SAID: u64 = 200;
#[cfg(feature = "diagnostics")]
static NULLED_SAID: AtomicU64 = AtomicU64::new(0);
/// Since the last line: the nulls [`nulled`] counted of texture and other
/// views, by what the slot showed.
#[cfg(feature = "diagnostics")]
static NULLED_BY: Mutex<Option<std::collections::HashMap<String, u64>>> = Mutex::new(None);

/// The periodic line (diagnostics builds): per frame, the frees held back
/// and the slots pushed, how long they waited, frees exceeding the
/// limit (must be 0), and the host slots made null while they waited
/// ([`nulled`]), then those of texture and other views by what they showed.
pub(crate) fn line(frames: f64) {
    #[cfg(feature = "diagnostics")]
    {
        let c: [f64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed) as f64);
        let waiting = QUEUE.lock().unwrap_or_else(|e| e.into_inner()).entries.len();
        if c[DEFERRED] > 0.0 || waiting > 0 {
            tracing::debug!(
                "freed view slots per frame: {:.1} held back from the title's pool, {:.1} given back (after {:.1} frames \
                 on average), {:.2} frees above {LIMIT} waiting (expected 0); host slots made \
                 null while their slot was held back: of texture and other views {:.2} (expected 0), of buffer views \
                 {:.2}; now {waiting} wait, the most since the start {}",
                c[DEFERRED] / frames,
                c[PUSHED] / frames,
                if c[PUSHED] > 0.0 { c[WAITED_FRAMES] / c[PUSHED] } else { 0.0 },
                c[OVER_LIMIT] / frames,
                c[NULLED_WAITING] / frames,
                c[NULLED_WAITING + 1] / frames,
                MOST.load(Relaxed),
            );
        }
        let by = NULLED_BY.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        if !by.is_empty() {
            let mut by: Vec<(String, u64)> = by.into_iter().collect();
            by.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let kinds = by.len();
            let most: Vec<String> = by.iter().take(16).map(|(what, n)| format!("{n} of {what}")).collect();
            tracing::debug!(
                "freed view slots: host slots of texture and other views made null while held back since the last \
                 line, by what they showed ({kinds} kinds, the 16 most): {}",
                most.join("; ")
            );
        }
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = frames;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleared_record_stays_held_on_another_thread_until_the_return() {
        let holds = Holds::default();
        let mut words = [1_u32; 8];
        let slot = words.as_mut_ptr() as u64;
        let ready = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                ready.wait();
                assert_eq!(crate::descriptor::read_record::<3>(slot), [0, 1, 1]);
                assert!(holds.contains(slot));
            });
            clear_record(slot, Some(&holds));
            ready.wait();
        });
        holds.release(&[slot]);
        assert!(!holds.contains(slot));
        assert_eq!(words[0], 0);
    }

    #[test]
    fn wait_frames_follow_swap_chain_depth() {
        assert_eq!(frames_for(2), 4);
        assert_eq!(frames_for(3), 4);
        assert_eq!(frames_for(4), 5);
        assert_eq!(frames_for(8), 9);
        for (raw, expected) in [(None, 3), (Some("bad"), 3), (Some(" 4 "), 4), (Some("9"), 4), (Some("1"), 2)] {
            assert_eq!(plain_swap_buffers(raw), expected);
        }
    }

    #[test]
    fn only_the_actual_worker_can_stamp_while_busy() {
        assert!(stamp_allowed(false, || panic!("idle path never needs TLS")));
        assert!(stamp_allowed(true, || true));
        assert!(!stamp_allowed(true, || false));
        let impostor = std::thread::Builder::new().name("larp-submit-ahead".into())
            .spawn(|| stamp_allowed(true, crate::submitahead::on_worker)).unwrap();
        assert!(!impostor.join().unwrap());
    }

    #[test]
    fn defer_and_busy_non_worker_cannot_stamp_even_on_a_fast_gpu() {
        let mut queue = Queue::new();
        queue.push(32, 1);
        let wait = frames_for(3);
        assert!(queue.take_ready(20, 7).0.is_empty());
        queue.stamp(20, 8, false, wait);
        assert_eq!(queue.stamped, 0);
        assert!(queue.take_ready(20, 8).0.is_empty());
        queue.stamp(20, 8, true, wait);
        assert_eq!(queue.entries[0].stamp, 9);
        assert!(queue.take_ready(20, 8).0.is_empty());
        queue.stamp(21, 10, false, wait);
        assert_eq!(queue.take_ready(21, 9), (vec![32], 20));
        assert_eq!(queue.stamped, 0);
    }

    #[test]
    fn held_views_survive_the_frame_and_submission_gates_until_reuse() {
        let holds = Holds::default();
        let mut queue = Queue::new();
        for (slot, frame) in [(32, 1), (64, 2)] {
            holds.register(slot);
            queue.push(slot, frame);
        }
        let wait = frames_for(3);
        for frame in 1..5 {
            queue.stamp(frame, 9, true, wait);
            assert_eq!(queue.stamped, 0);
        }
        queue.stamp(5, 10, true, wait);
        assert_eq!(queue.stamped, 1);
        assert_eq!(queue.entries[0].stamp, 11);
        assert!(queue.take_ready(5, 10).0.is_empty());
        assert!(holds.contains(32));
        queue.stamp(6, 11, true, wait);
        let ready = queue.take_ready(6, 11).0;
        assert_eq!(ready, [32]);
        holds.release(&ready);
        assert!(!holds.contains(32));
        assert!(holds.contains(64));
        holds.register(32);
        holds.release(&queue.take_ready(6, 12).0);
        assert!(!holds.contains(64));
        assert!(holds.contains(32));
        holds.release(&[32]);
        assert!(!holds.contains(32));
    }

    #[test]
    fn pressure_never_returns_an_unstamped_or_unfinished_slot() {
        let mut queue = Queue::new();
        for slot in 1..=LIMIT as u64 + 1 {
            queue.push(slot, 1);
        }
        assert!(queue.take_ready(5, 9).0.is_empty());
        queue.stamp(5, 9, true, frames_for(3));
        queue.push(0, 5);
        assert!(queue.take_ready(5, 9).0.is_empty());
        assert_eq!(queue.take_ready(5, 10).0.len(), LIMIT + 1);
        assert_eq!(queue.stamped, 0);
        assert_eq!(queue.entries.len(), 1);
        assert_eq!(queue.entries[0].slot, 0);
    }

    fn ref_take_ready(
        q: &mut VecDeque<Waiting>,
        frame: u64,
        started: u64,
        finished: u64,
        can_stamp: bool,
    ) -> (Vec<u64>, u64) {
        if can_stamp {
            for w in q.iter_mut() {
                if w.stamp == 0 && frame >= w.frame + 4 {
                    w.stamp = started + 1;
                }
            }
        }
        let mut ready = Vec::new();
        let mut waited_frames = 0;
        while let Some(w) = q.front() {
            if w.stamp == 0 || finished < w.stamp {
                break;
            }
            waited_frames += frame - w.frame;
            ready.push(w.slot);
            q.pop_front();
        }
        (ready, waited_frames)
    }

    #[test]
    fn queue_stamp_cursor_matches_full_scan() {
        let mut fast = Queue::new();
        let mut reference: VecDeque<Waiting> = VecDeque::new();
        let mut slot = 0x1000u64;
        let mut frame = 1u64;
        let mut started = 1u64;
        let mut finished = 0u64;

        let check_invariant = |q: &Queue, r: &VecDeque<Waiting>| {
            assert_eq!(q.entries.len(), r.len());
            assert!(q.stamped <= q.entries.len());
            for (i, (a, b)) in q.entries.iter().zip(r.iter()).enumerate() {
                assert_eq!((a.slot, a.frame, a.stamp), (b.slot, b.frame, b.stamp));
                if i < q.stamped {
                    assert_ne!(a.stamp, 0, "prefix index {i} must be stamped");
                } else {
                    assert_eq!(a.stamp, 0, "suffix index {i} must be unstamped");
                }
            }
        };

        // Steady-state frames with staggered submissions & finishes.
        for step in 0..400u64 {
            if step % 20 == 0 {
                frame += 1;
            }
            if step % 7 == 0 {
                started += 1;
            }
            if step % 11 == 0 && finished < started {
                finished += 1;
            }
            for _ in 0..5 {
                slot += 0x20;
                fast.push(slot, frame);
                reference.push_back(Waiting { slot, frame, stamp: 0 });
                let can_stamp = step % 3 == 0;
                fast.stamp(frame, started, can_stamp, frames_for(3));
                let got = fast.take_ready(frame, finished);
                let exp = ref_take_ready(&mut reference, frame, started, finished, can_stamp);
                assert_eq!(got, exp);
                check_invariant(&fast, &reference);
            }
        }

        frame += 4;
        fast.stamp(frame, started, true, frames_for(3));
        for done in [started, started + 1] {
            assert_eq!(fast.take_ready(frame, done), ref_take_ready(&mut reference, frame, started, done, true));
            check_invariant(&fast, &reference);
        }
        assert!(fast.entries.is_empty());
    }

    #[test]
    #[ignore = "benchmark"]
    fn benchmark_slotfree_cursor_vs_full_scan() {
        use std::time::Instant;

        // Driven run: ~2,800 frees/frame x 4 frames queued (~11,200 entries, first 2,800 stamped waiting on GPU finish).
        let mut fast = Queue::new();
        let mut old: VecDeque<Waiting> = VecDeque::new();
        for f in 1..=4u64 {
            for i in 0..2_800u64 {
                let s = (f << 20) + i * 32;
                fast.push(s, f);
                old.push_back(Waiting { slot: s, frame: f, stamp: 0 });
            }
        }
        // Frame 5 stamps frame 1 with submission 11, still in flight.
        fast.stamp(5, 10, true, frames_for(3));
        let _ = ref_take_ready(&mut old, 5, 10, 9, true);

        let defers = 2_800u64;
        let t0 = Instant::now();
        for i in 0..defers {
            let s = (5u64 << 20) + i * 32;
            old.push_back(Waiting { slot: s, frame: 5, stamp: 0 });
            let (ready, _) = ref_take_ready(&mut old, 5, 10, 9, true);
            std::hint::black_box(ready);
        }
        let old_dt = t0.elapsed();

        let t1 = Instant::now();
        for i in 0..defers {
            let s = (5u64 << 20) + i * 32;
            fast.push(s, 5);
            let (ready, _) = fast.take_ready(5, 9);
            std::hint::black_box(ready);
        }
        let new_dt = t1.elapsed();

        eprintln!(
            "{defers} defers in one frame (2,800 stamped + 8,400 queued): old(O(N^2) rescan)={:.3} ms -> new(O(1) cursor)={:.3} ms, speedup={:.1}x",
            old_dt.as_secs_f64() * 1e3,
            new_dt.as_secs_f64() * 1e3,
            old_dt.as_secs_f64() / new_dt.as_secs_f64(),
        );
    }
}
