// SPDX-License-Identifier: GPL-3.0-or-later
// Adapted from jfm1894, larpcity/larp #6330, 5cd31811882b24fa6d38fa0741f84838d44297f3.
// Upstream base 4998f25be09d3a62ad91848c7ee2d7393e5dab29. Concurrency scenario only.
// https://github.com/jfm1894/larp/blob/5cd31811882b24fa6d38fa0741f84838d44297f3/crates/larp-hle/src/modules/xmem.rs#L2658-L2740

use std::process::{Command, Stdio};
use std::sync::atomic::{
    AtomicBool, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use std::time::{Duration, Instant};

use super::*;

// Win64 leaf functions. RCX holds an aligned address in our private reservation.
// Use actual guest-like instructions, never a Rust reference into a changing view.
// The installed gap handler may resume either instruction after a transient fault.
// Only the writer touches the counter. The marker words are immutable after setup.
#[unsafe(naked)]
unsafe extern "system" fn load_word(_at: usize) -> u64 {
    core::arch::naked_asm!("mov rax, [rcx]", "ret")
}

#[unsafe(naked)]
unsafe extern "system" fn store_word(_at: usize, _word: u64) {
    core::arch::naked_asm!("mov [rcx], rdx", "ret")
}

struct Fixture {
    base: usize,
    pages: [usize; PAGES],
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // The scope has joined all workers, including on unwind. Unmap through
        // XMem first, then discard its placeholder knowledge before releasing VA.
        if self.pages[0] == 0 {
            // Allocation failed before issuing any page numbers.
            let _ = placeholders_there(self.base);
            return;
        }
        let address = self.base as *mut c_void;
        let unmapped = XMemMapPhysicalPages(address, PAGES, std::ptr::null());
        physical().placeholders.forget(self.base, PAGES * PAGE);
        let freed = XMemFreePhysicalPages(PAGES, self.pages.as_ptr());
        let _ = placeholders_there(self.base);
        assert_eq!(unmapped, address);
        assert_eq!(freed, 1);
    }
}

struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Release);
    }
}

// XMem's first map registers on_gap first in the process's handler chain,
// but install_gap discards the registration result. Bracket that map with
// synthetic, continuable read faults. Our handler must see the first and
// on_gap must consume the second (the address is now accessible). Remove
// the probe before doing any real accesses, including initialization.
fn map_and_check_handler(base: usize, pages: &[usize; PAGES]) {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH,
        EXCEPTION_POINTERS, RaiseException, RemoveVectoredExceptionHandler,
    };

    static REACHED: AtomicBool = AtomicBool::new(false);
    unsafe extern "system" fn probe(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: Windows supplies a live record for this callback. Only
        // consume our tagged software exception, never a real access fault.
        let r = unsafe { &*(*info).ExceptionRecord };
        if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION as NTSTATUS
            && r.NumberParameters == 3
            && r.ExceptionInformation[2] == (&raw const REACHED) as usize
        {
            REACHED.store(true, Relaxed);
            return EXCEPTION_CONTINUE_EXECUTION;
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    // SAFETY: static callback and state, installed only in the isolated child.
    let handler = unsafe { AddVectoredExceptionHandler(1, Some(probe)) };
    assert!(!handler.is_null());
    let raise = || {
        let args = [0, base, (&raw const REACHED) as usize];
        // SAFETY: args outlives synchronous dispatch. No memory is read at base.
        unsafe { RaiseException(EXCEPTION_ACCESS_VIOLATION as u32, 0, 3, args.as_ptr()) };
        REACHED.swap(false, Relaxed)
    };
    let before = raise();
    let mapped = XMemMapPhysicalPages(base as *mut c_void, PAGES - 1, pages.as_ptr());
    let after = raise();
    // SAFETY: our live registration, removed exactly once.
    assert_ne!(unsafe { RemoveVectoredExceptionHandler(handler) }, 0);
    assert_eq!(mapped as usize, base);
    assert!(before && !after, "gap handler did not take over the probe");
}

#[test]
#[ignore = "native Windows x64 remapping control"]
fn retained_pages_survive_remapping() {
    const CHILD: &str = "VODKA_TEST_XMEM_REMAP_CHILD";
    const PASS: &str = "XMem remapping control completed";
    let test = concat!(module_path!(), "::retained_pages_survive_remapping")
        .split_once("::")
        .unwrap()
        .1;
    if std::env::var(CHILD).as_deref() == Ok("1") && std::env::args().any(|arg| arg == test) {
        exercise_remapping();
        println!("{PASS}");
        return;
    }

    // Isolate the global physical table and exception handlers. A native
    // fault or a stuck retry must fail this test without taking down the
    // suite. Only the small libtest summary and completion marker use stdout.
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--ignored", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(30) {
            child.kill().expect("could not terminate stalled remapping control");
            let _ = child.wait();
            panic!("remapping control timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(result.status.success() && output.contains(PASS), "{}: {output}", result.status);
}

// Index from the start of the read-only region, without resetting at page
// boundaries. XOR preserves every index bit, including the page number.
fn marker(i: usize) -> u64 {
    0x1111_2222_3333_4444 ^ i as u64
}

fn first_mismatch(words: impl Iterator<Item = u64>) -> Option<(usize, u64)> {
    words.enumerate().find(|&(i, word)| word != marker(i))
}

#[test]
#[ignore = "negative control for the native remapping sentinel"]
fn detects_swapped_retained_pages() {
    let per_page = PAGE / size_of::<u64>();
    let mut words: Vec<_> = (0..2 * per_page).map(marker).collect();
    assert_eq!(first_mismatch(words.iter().copied()), None);
    words.rotate_left(per_page);
    assert_eq!(first_mismatch(words.iter().copied()), Some((0, marker(per_page))));
}

fn exercise_remapping() {
    const ROUNDS: usize = 4000;
    const WORDS: usize = (PAGES - 2) * PAGE / size_of::<u64>();

    let (base, _) = placeholders_cut(&[], &[], None);
    let mut fixture = Fixture { base, pages: [0; PAGES] };
    let mut count = PAGES;
    assert_eq!(XMemAllocatePhysicalPages(0, &mut count, fixture.pages.as_mut_ptr()), 1);
    assert_eq!(count, PAGES);
    let pages = &fixture.pages;
    {
        // Only a whole SEC_COMMIT allocation starts with every bit set.
        let table = physical();
        let section = &table.pages[&pages[0]].section;
        assert!(!section.4 && section.1[0].load(Acquire) == u64::MAX, "wrong section path");
    }
    let last = base + (PAGES - 1) * PAGE;
    let check_view = |n| assert_eq!(physical().views.get(&base).map(|v| v.0), Some(n * PAGE));
    map_and_check_handler(base, pages);
    check_view(PAGES - 1);
    let marker_at = |i: usize| base + PAGE + i * size_of::<u64>();
    // SAFETY: one writable view, no workers yet. The last page stays out of the probe.
    unsafe {
        store_word(base, 0);
        for i in 0..WORDS {
            store_word(marker_at(i), marker(i));
        }
    }

    let done = AtomicBool::new(false);
    let progress = [const { AtomicU64::new(0) }; 3];
    let mut rounds = 0u64;
    std::thread::scope(|scope| {
        // Signal before the implicit joins, even if a spawn or a check fails.
        let _stop = Stop(&done);
        for (id, samples) in progress[..2].iter().enumerate() {
            let done = &done;
            scope.spawn(move || {
                let _stop = Stop(done);
                let mut i = id * 977;
                while !done.load(Acquire) {
                    i = (i + 513) % WORDS;
                    // SAFETY: only immutable marker pages, kept by the fixture.
                    let word = unsafe { load_word(marker_at(i)) };
                    assert_eq!(word, marker(i), "reader {id}, marker word {i}");
                    samples.fetch_add(1, Release);
                }
            });
        }
        scope.spawn(|| {
            let _stop = Stop(&done);
            let mut n = 0u64;
            loop {
                let stopping = done.load(Acquire);
                // SAFETY: sole accessor to page zero until this thread joins.
                // Check on the next iteration and once more after the final remap.
                let seen = unsafe { load_word(base) };
                assert_eq!(seen, n, "counter changed across remapping");
                if stopping {
                    break;
                }
                n = n.wrapping_add(1);
                // SAFETY: same private counter, disjoint from both readers.
                unsafe { store_word(base, n) };
                progress[2].fetch_add(1, Release);
            }
        });
        // Avoid a fixed barrier that would strand workers if a spawn failed.
        let deadline = Instant::now() + Duration::from_secs(5);
        while progress.iter().any(|n| n.load(Acquire) == 0) {
            assert!(!done.load(Acquire) && Instant::now() < deadline, "worker failed to start: {progress:?}");
            std::thread::yield_now();
        }
        let tail = last as *mut c_void;
        let mut remap = || {
            assert!(!done.load(Acquire), "worker stopped during remapping");
            assert_eq!(XMemMapPhysicalPages(tail, 1, &pages[PAGES - 1]), tail);
            check_view(PAGES);
            assert_eq!(XMemMapPhysicalPages(tail, 1, std::ptr::null()), tail);
            check_view(PAGES - 1);
            rounds += 1;
        };
        for _ in 0..ROUNDS / 2 {
            remap();
        }
        // Require progress during the second half. This cannot guarantee
        // an access lands in a particular gap between views.
        let halfway = progress.each_ref().map(|n| n.load(Acquire));
        for _ in 0..ROUNDS / 2 {
            remap();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while progress.iter().zip(halfway).any(|(now, then)| now.load(Acquire) == then) {
            assert!(!done.load(Acquire) && Instant::now() < deadline, "missing worker progress: {progress:?}");
            remap();
        }
    });
    // SAFETY: all workers have joined. The fixture still maps every retained
    // word, including any that neither reader sampled after the final cut.
    let words = (0..WORDS).map(|i| unsafe { load_word(marker_at(i)) });
    if let Some((i, word)) = first_mismatch(words) {
        panic!("marker word {i} after remapping: expected {:#x}, got {word:#x}", marker(i));
    }
    eprintln!("{rounds} join/cut pairs, samples (two readers, writer) {progress:?}");
}
