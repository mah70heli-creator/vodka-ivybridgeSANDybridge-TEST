//! HDD-aware DirectStorage scheduling and a bounded, singleflight read cache.
//!
//! Cache hits never take the disk lock. Cache misses and large HDD reads are
//! serialized so workers do not turn a rotational disk into a seek storm.

use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::os::windows::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock};

pub const MAX_SCAN_WINDOW: usize = 32;
pub const MAX_FRONT_SKIPS: u32 = 8;

#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub seq: u64,
    pub file_id: usize,
    pub offset: u64,
    pub is_hdd: bool,
}

/// C-LOOK selection within one queue. Candidates stay sequence-sorted.
/// Status barriers and the front-skip limit preserve completion ordering/fairness.
pub fn pick_next_index(
    candidates: &[Candidate],
    status_barrier: u64,
    head: Option<(usize, u64)>,
    front_skips: u32,
) -> usize {
    if candidates.len() <= 1 || front_skips >= MAX_FRONT_SKIPS {
        return 0;
    }
    if !candidates[0].is_hdd || candidates[0].seq >= status_barrier {
        return 0;
    }

    let limit = candidates.len().min(MAX_SCAN_WINDOW);
    let (target_file, head_off) = head.unwrap_or((candidates[0].file_id, 0));
    let mut forward: Option<(u64, usize)> = None;
    let mut wrap: Option<(u64, usize)> = None;
    let mut same_front_file: Option<(u64, usize)> = None;

    for (idx, c) in candidates.iter().take(limit).enumerate() {
        if c.seq >= status_barrier {
            break;
        }
        if !c.is_hdd {
            continue;
        }
        if c.file_id == target_file {
            if c.offset >= head_off {
                let distance = c.offset - head_off;
                if forward.is_none_or(|(best, _)| distance < best) {
                    forward = Some((distance, idx));
                }
            } else if wrap.is_none_or(|(best, _)| c.offset < best) {
                wrap = Some((c.offset, idx));
            }
        }
        if c.file_id == candidates[0].file_id
            && same_front_file.is_none_or(|(best, _)| c.offset < best)
        {
            same_front_file = Some((c.offset, idx));
        }
    }

    forward.or(wrap).or(same_front_file).map_or(0, |(_, i)| i)
}

const SLAB_SIZE: usize = 512 * 1024;
const SLAB_MASK: u64 = (SLAB_SIZE as u64) - 1;
const MAX_CACHED_READ: usize = 128 * 1024;
const HDD_CACHE_DEFAULT_MB: usize = 32;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Key {
    file_generation: u64,
    slab: u64,
}

struct Entry {
    bytes: Vec<u8>,
    valid: usize,
    last_used: u64,
}

struct Cache {
    entries: HashMap<Key, Entry>,
    tick: u64,
    max_entries: usize,
}

impl Cache {
    fn new() -> Self {
        let mb = std::env::var("LARP_DSTORAGE_HDD_CACHE_MB")
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(HDD_CACHE_DEFAULT_MB)
            .clamp(8, 128);
        let max_entries = (mb * (1 << 20) / SLAB_SIZE).max(1);
        tracing::info!(
            cache_mb = max_entries * SLAB_SIZE / (1 << 20),
            slab_kb = SLAB_SIZE / 1024,
            "dstorage: HDD read cache enabled (LARP_DSTORAGE_HDD_CACHE_MB)"
        );
        Self {
            entries: HashMap::with_capacity(max_entries.min(256)),
            tick: 0,
            max_entries,
        }
    }

    fn copy(&mut self, key: Key, in_slab: usize, out: &mut [u8]) -> Option<usize> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(&key)?;
        entry.last_used = tick;
        if in_slab >= entry.valid {
            return Some(0);
        }
        let n = out.len().min(entry.valid - in_slab);
        out[..n].copy_from_slice(&entry.bytes[in_slab..in_slab + n]);
        Some(n)
    }

    fn insert(&mut self, key: Key, bytes: Vec<u8>, valid: usize) {
        self.tick = self.tick.wrapping_add(1);
        while self.entries.len() >= self.max_entries && !self.entries.is_empty() {
            let oldest = self.entries.iter().min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| *k);
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        let tick = self.tick;
        self.entries.insert(key, Entry { bytes, valid, last_used: tick });
    }
}

static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
static HDD_READ_LOCK: Mutex<()> = Mutex::new(());

// Low-cost counters make real HDD behavior measurable in launcher.log.
static READ_REQUESTS: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static PHYSICAL_READS: AtomicU64 = AtomicU64::new(0);
static PHYSICAL_BYTES: AtomicU64 = AtomicU64::new(0);

fn report_read(hit: bool, physical_bytes: usize) {
    if hit {
        CACHE_HITS.fetch_add(1, Relaxed);
    }
    if physical_bytes > 0 {
        PHYSICAL_READS.fetch_add(1, Relaxed);
        PHYSICAL_BYTES.fetch_add(physical_bytes as u64, Relaxed);
    }
    let requests = READ_REQUESTS.fetch_add(1, Relaxed) + 1;
    if requests % 1024 == 0 {
        tracing::info!(
            requests,
            cache_hits = CACHE_HITS.load(Relaxed),
            physical_reads = PHYSICAL_READS.load(Relaxed),
            physical_mb = PHYSICAL_BYTES.load(Relaxed) >> 20,
            "dstorage: HDD read-cache stats"
        );
    }
}

fn cache() -> &'static Mutex<Cache> {
    CACHE.get_or_init(|| Mutex::new(Cache::new()))
}

fn disk_guard() -> MutexGuard<'static, ()> {
    HDD_READ_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_some_at(file: &File, mut out: &mut [u8], mut offset: u64) -> io::Result<usize> {
    let mut total = 0;
    while !out.is_empty() {
        let n = file.seek_read(out, offset)?;
        if n == 0 {
            break;
        }
        total += n;
        offset += n as u64;
        out = &mut out[n..];
    }
    Ok(total)
}

/// HDD direct read. Cache hits do not take this lock.
pub fn read_serialized(file: &File, out: &mut [u8], offset: u64) -> io::Result<()> {
    let _disk = disk_guard();
    let n = read_some_at(file, out, offset)?;
    report_read(false, n);
    if n == out.len() {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short HDD read"))
    }
}

/// Read small random chunks through aligned 512-KiB slabs. A per-open-file
/// generation prevents stale data when a path is replaced or reopened.
pub fn read_through(
    file: &File,
    file_generation: u64,
    offset: u64,
    out: &mut [u8],
) -> io::Result<()> {
    let mut total = 0usize;
    while total < out.len() {
        let at = offset.checked_add(total as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "read offset overflow"))?;
        let slab = at / SLAB_SIZE as u64;
        let in_slab = (at & SLAB_MASK) as usize;
        let count = (out.len() - total).min(SLAB_SIZE - in_slab);
        let key = Key { file_generation, slab };

        let copied = {
            let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
            c.copy(key, in_slab, &mut out[total..total + count])
        };
        let copied = match copied {
            Some(n) => {
                report_read(true, 0);
                n
            }
            None => {
                let _disk = disk_guard();
                let hit = {
                    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
                    c.copy(key, in_slab, &mut out[total..total + count])
                };
                if let Some(n) = hit {
                    n
                } else {
                    let mut bytes = vec![0u8; SLAB_SIZE];
                    let valid = read_some_at(file, &mut bytes, slab * SLAB_SIZE as u64)?;
                    report_read(false, valid);
                    let n = if in_slab >= valid { 0 } else {
                        let n = count.min(valid - in_slab);
                        out[total..total + n].copy_from_slice(&bytes[in_slab..in_slab + n]);
                        n
                    };
                    cache().lock().unwrap_or_else(|e| e.into_inner())
                        .insert(key, bytes, valid);
                    n
                }
            }
        };
        if copied == 0 || copied < count {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short HDD slab read"));
        }
        total += copied;
    }
    Ok(())
}

#[inline]
pub fn cache_eligible(len: usize) -> bool {
    len > 0 && len <= MAX_CACHED_READ
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevator_never_reorders_across_status_barrier() {
        let candidates = [
            Candidate { seq: 1, file_id: 7, offset: 900, is_hdd: true },
            Candidate { seq: 2, file_id: 7, offset: 100, is_hdd: true },
            Candidate { seq: 4, file_id: 7, offset: 200, is_hdd: true },
        ];
        assert_eq!(pick_next_index(&candidates, 2, Some((7, 800)), 0), 0);
    }

    #[test]
    fn elevator_sweeps_forward_and_wraps() {
        let candidates = [
            Candidate { seq: 1, file_id: 7, offset: 900, is_hdd: true },
            Candidate { seq: 2, file_id: 7, offset: 1200, is_hdd: true },
            Candidate { seq: 3, file_id: 7, offset: 100, is_hdd: true },
        ];
        assert_eq!(pick_next_index(&candidates, u64::MAX, Some((7, 950)), 0), 1);
        assert_eq!(pick_next_index(&candidates, u64::MAX, Some((7, 1300)), 0), 2);
    }

    #[test]
    fn elevator_forces_fifo_after_skip_limit() {
        let candidates = [
            Candidate { seq: 1, file_id: 7, offset: 900, is_hdd: true },
            Candidate { seq: 2, file_id: 7, offset: 100, is_hdd: true },
        ];
        assert_eq!(pick_next_index(&candidates, u64::MAX, Some((7, 0)), MAX_FRONT_SKIPS), 0);
    }
}
