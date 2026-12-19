//! Offline pipeline checks enter the driver during discovery, without the
//! gameplay driver-cache worker. Discovery itself uses buffered file reads
//! and owns no mapped views that we could safely unmap here.

use super::MemoryLimit;
use std::ffi::c_void;

// psapi.h: PROCESS_MEMORY_COUNTERS_EX. PrivateUsage is private commit,
// an upper bound on resident private bytes, not the size of a cache.
#[repr(C)]
#[derive(Default)]
struct Counters {
    size: u32,
    faults: u32,
    peak_working_set: usize,
    working_set: usize,
    pool_quotas: [usize; 4],
    pagefile: usize,
    peak_pagefile: usize,
    private: usize,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32) -> i32;
    fn K32EmptyWorkingSet(process: *mut c_void) -> i32;
}

fn sample() -> Option<Counters> {
    let size = size_of::<Counters>() as u32;
    let mut counters = Counters {
        size,
        ..Default::default()
    };
    // SAFETY: the current-process pseudo-handle needs no close. The buffer
    // matches the extended structure and lives through the synchronous call.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters)
}

#[derive(Default)]
pub(super) struct Recovery {
    attempted: bool,
}

impl Recovery {
    pub(super) fn try_trim(&mut self, limit: impl FnOnce() -> Option<MemoryLimit>) -> bool {
        self.recover(limit, sample, || {
            // SAFETY: targets only this offline process. Windows retains
            // ownership of the mappings and the contents of private pages.
            unsafe { K32EmptyWorkingSet(GetCurrentProcess()) != 0 }
        })
    }

    fn recover(
        &mut self,
        limit: impl FnOnce() -> Option<MemoryLimit>,
        mut sample: impl FnMut() -> Option<Counters>,
        trim: impl FnOnce() -> bool,
    ) -> bool {
        if self.attempted || limit() != Some(MemoryLimit::Ram) {
            return false;
        }
        let Some(before) = sample() else { return false };
        // The OS can evict hot private pages too. Require at least 2 GiB
        // of non-private residency and at least a 3:1 advantage over private
        // commit. Never repeat the trim if pages fault back in or it fails.
        if before.private == 0
            || before.private > before.working_set / 4
            || before.working_set.saturating_sub(before.private) < 2 << 30
        {
            return false;
        }
        self.attempted = true;
        let success = trim();
        let after = sample();
        let describe = |c: &Counters| {
            format!("working set {} MiB, private {} MiB", c.working_set >> 20, c.private >> 20)
        };
        eprintln!(
            "Pipeline preparation: working set trim {} (before: {}, after: {})",
            if success { "succeeded" } else { "failed" },
            describe(&before),
            after.as_ref().map_or_else(|| "unavailable".to_owned(), describe),
        );
        success
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counters(resident_mib: usize, private_mib: usize) -> Option<Counters> {
        Some(Counters {
            working_set: resident_mib << 20,
            private: private_mib << 20,
            ..Default::default()
        })
    }

    #[test]
    fn reads_extended_process_counters() {
        let c = sample().unwrap();
        assert!(c.working_set > 0 && c.private > 0);
    }

    #[test]
    fn skips_stale_limits_missing_samples_and_private_pressure() {
        let mut recovery = Recovery::default();
        for limit in [None, Some(MemoryLimit::Commit)] {
            assert!(!recovery.recover(|| limit, || unreachable!(), || unreachable!()));
        }
        let ram = || Some(MemoryLimit::Ram);
        for mut sample in [
            None,
            counters(4096, 0),
            counters(512, 1024),
            counters(2559, 512),
            counters(4096, 1025),
        ] {
            assert!(!recovery.recover(ram, || sample.take(), || unreachable!()));
        }
        assert!(recovery.recover(ram, || counters(2560, 512), || true));
    }

    #[test]
    fn large_shared_working_set_is_trimmed_only_once_even_on_failure() {
        for success in [false, true] {
            let mut recovery = Recovery::default();
            let ram = || Some(MemoryLimit::Ram);
            let mut samples = [counters(15514, 723), counters(1024, 723)].into_iter();
            assert_eq!(recovery.recover(ram, || samples.next().unwrap(), || success), success);
            assert_eq!(samples.len(), 0);
            assert!(!recovery.recover(ram, || unreachable!(), || unreachable!()));
        }
    }
}
