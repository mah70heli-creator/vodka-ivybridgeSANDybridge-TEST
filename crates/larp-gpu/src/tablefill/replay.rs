//! Developer-only replay of the layout decoder, without a game, GPU or title
//! addresses. Set LARP_TABLE_REPLAY_CAPTURE to a fresh absolute .vkt path.
//! LARP_TABLE_REPLAY_AFTER skips that many successful calls (default 0).
//! Wait for "table replay capture saved" before closing the isolated run.
//! Capture serializes recording briefly. Never use the capture run for timing.

use super::{Layout, decode};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::thread::{self, ThreadId};
use std::time::Instant;

const MAGIC: &[u8; 8] = b"VKTABLE1";
const CALLS: u32 = 65_536;
const MAX_BYTES: usize = 32 << 20;
const INDEX_BITS: u32 = 0x03ff_0000;

struct Recorder {
    path: PathBuf,
    after: u32,
    seen: AtomicU64,
    batch: Mutex<Option<Batch>>,
}

impl Recorder {
    fn request() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("LARP_TABLE_REPLAY_CAPTURE")?);
        if !path.is_absolute() || path.extension()?.to_str()? != "vkt" {
            tracing::warn!("table replay needs an absolute .vkt path");
            return None;
        }
        let after = match std::env::var("LARP_TABLE_REPLAY_AFTER") {
            Err(std::env::VarError::NotPresent) => 0,
            value => {
                let Some(n) = value.ok().and_then(|s| s.trim().parse::<u32>().ok()) else {
                    tracing::warn!("invalid LARP_TABLE_REPLAY_AFTER");
                    return None;
                };
                n
            }
        };
        Some(Self {
            path,
            after,
            seen: AtomicU64::new(0),
            batch: Mutex::new(Some(Batch::new(after))),
        })
    }
}

// VKTABLE1 is little endian. A fixed count and skip precede the ordered
// calls. No ThreadId, raw layout padding, unconsumed word bits or addresses
// leave the process. A BLAKE3 digest covers the entire body.
struct Batch {
    bytes: Vec<u8>,
    lanes: HashMap<ThreadId, (u32, u32)>,
    calls: u32,
}

impl Batch {
    fn new(after: u32) -> Self {
        let mut bytes = MAGIC.to_vec();
        bytes.extend(CALLS.to_le_bytes());
        bytes.extend(after.to_le_bytes());
        Self {
            bytes,
            lanes: HashMap::new(),
            calls: 0,
        }
    }

    fn append(
        &mut self,
        header: Layout,
        persistent: bool,
        words: &[[u8; 4]],
        slots: u32,
        decoded: &[u32],
    ) -> bool {
        if self.bytes.len() + 28 + 4 * (words.len() + decoded.len()) + 32 > MAX_BYTES {
            return false;
        }
        let next = self.lanes.len() as u32;
        let (lane, ordinal) = self
            .lanes
            .entry(thread::current().id())
            .or_insert((next, 0));
        for v in [self.calls, *lane, *ordinal] {
            self.bytes.extend(v.to_le_bytes());
        }
        self.bytes.extend(header.count.to_le_bytes());
        self.bytes.extend(header.sizes);
        self.bytes.push(u8::from(persistent));
        self.bytes.extend(slots.to_le_bytes());
        self.bytes.extend((decoded.len() as u32).to_le_bytes());
        for &word in words {
            self.bytes
                .extend((u32::from_le_bytes(word) & INDEX_BITS).to_le_bytes());
        }
        for &entry in decoded {
            self.bytes.extend(entry.to_le_bytes());
        }
        *ordinal += 1;
        self.calls += 1;
        true
    }
}

pub(super) fn record(
    header: Layout,
    persistent: bool,
    words: &[[u8; 4]],
    slots: u32,
    decoded: &[u32],
) {
    static REQUEST: OnceLock<Option<Recorder>> = OnceLock::new();
    let Some(r) = REQUEST.get_or_init(Recorder::request) else {
        return;
    };
    let limit = u64::from(r.after) + u64::from(CALLS);
    if r.seen.load(Relaxed) >= limit {
        return;
    }
    let ticket = r.seen.fetch_add(1, Relaxed);
    if ticket < u64::from(r.after) || ticket >= limit {
        return;
    }
    // Serialize only the snapshot. Publication follows the last completed
    // append, even if the thread with the highest ticket arrived first.
    let mut pending = r.batch.lock().unwrap_or_else(|e| e.into_inner());
    let Some(batch) = pending.as_mut() else {
        return;
    };
    if !batch.append(header, persistent, words, slots, decoded) {
        *pending = None;
        tracing::warn!("table replay exceeded 32 MiB, no trace written");
        return;
    }
    if batch.calls != CALLS {
        return;
    }
    let batch = pending.take().unwrap();
    drop(pending);
    // entries() may still hold a table rewrite guard. Never wait for disk.
    if let Err(e) = thread::Builder::new()
        .name("table-replay-save".into())
        .spawn(move || match publish(&r.path, batch.bytes) {
            Ok(()) => tracing::info!(calls = CALLS, "table replay capture saved"),
            Err(error) => tracing::warn!(%error, "table replay capture failed"),
        })
    {
        tracing::warn!(%e, "table replay writer unavailable");
    }
}

// A same-directory hard link atomically publishes a complete, closed file
// without replacing a capture created by another process.
fn publish(path: &Path, mut bytes: Vec<u8>) -> std::io::Result<()> {
    bytes.extend(blake3::hash(&bytes).as_bytes());
    let temp = path.with_extension(format!("vkt.{}.partial", std::process::id()));
    let mut file = std::fs::File::create_new(&temp)?;
    let result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| std::fs::hard_link(&temp, path));
    let _ = std::fs::remove_file(temp);
    result
}

struct Call<'a> {
    header: Layout,
    words: &'a [[u8; 4]],
    expected: &'a [u8],
}

struct Trace<'a> {
    groups: Vec<Vec<Call<'a>>>,
    lanes: usize,
    persistent: usize,
    entries: usize,
    after: u32,
    hash: blake3::Hash,
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
    let (part, rest) = bytes.split_at_checked(n).ok_or("short table trace")?;
    *bytes = rest;
    Ok(part)
}

fn word(bytes: &mut &[u8]) -> Result<u32, String> {
    Ok(u32::from_le_bytes(take(bytes, 4)?.try_into().unwrap()))
}

fn parse(data: &[u8], workers: usize) -> Result<Trace<'_>, String> {
    if !(1..=32).contains(&workers)
        || !(48..=MAX_BYTES).contains(&data.len())
        || !data.starts_with(MAGIC)
    {
        return Err("invalid table trace header, size or worker count".into());
    }
    let (body, digest) = data.split_at(data.len() - 32);
    let hash = blake3::hash(body);
    let mut bytes = &body[MAGIC.len()..];
    if hash.as_bytes() != digest || word(&mut bytes)? != CALLS {
        return Err("incomplete table trace or bad checksum".into());
    }
    let mut trace = Trace {
        groups: (0..workers).map(|_| Vec::new()).collect(),
        lanes: 0,
        persistent: 0,
        entries: 0,
        after: word(&mut bytes)?,
        hash,
    };
    let mut ordinals = Vec::new();
    for seq in 0..CALLS {
        let id = word(&mut bytes)?;
        let lane = word(&mut bytes)? as usize;
        let ordinal = word(&mut bytes)?;
        if lane == ordinals.len() {
            ordinals.push(0);
        }
        if id != seq || ordinals.get(lane) != Some(&ordinal) {
            return Err(format!("out-of-order table replay at call {seq}"));
        }
        ordinals[lane] += 1;
        let header = Layout {
            count: u16::from_le_bytes(take(&mut bytes, 2)?.try_into().unwrap()),
            sizes: take(&mut bytes, 5)?.try_into().unwrap(),
        };
        let persistent = take(&mut bytes, 1)?[0];
        let slots = word(&mut bytes)?;
        let n = word(&mut bytes)? as usize;
        if persistent > 1
            || (persistent == 0 && header.sizes[0] | header.sizes[2] != 0)
            || slots != u32::from(header.count)
            || n > header.len()
        {
            return Err(format!("invalid table layout at call {seq}"));
        }
        let (words, _) = take(&mut bytes, header.len() * 4)?.as_chunks::<4>();
        if words
            .iter()
            .any(|&w| u32::from_le_bytes(w) & !INDEX_BITS != 0)
        {
            return Err("unexpected bits in table trace".into());
        }
        let expected = take(&mut bytes, n * 4)?;
        trace.persistent += persistent as usize;
        trace.entries += n;
        trace.groups[lane % workers].push(Call {
            header,
            words,
            expected,
        });
    }
    trace.lanes = ordinals.len();
    if !bytes.is_empty() || trace.lanes < workers || trace.entries == 0 {
        return Err("trailing data, empty trace or more workers than captured threads".into());
    }
    Ok(trace)
}

fn verify(calls: &[Call<'_>], scratch: &mut Vec<u32>) -> Result<usize, String> {
    let mut growths = 0;
    for (i, call) in calls.iter().enumerate() {
        scratch.clear();
        let capacity = scratch.capacity();
        let slots = decode(call.header, call.words, scratch);
        growths += usize::from(scratch.capacity() != capacity);
        if slots != u32::from(call.header.count)
            || !scratch.iter().map(|v| v.to_le_bytes()).eq(call
                .expected
                .as_chunks::<4>()
                .0
                .iter()
                .copied())
        {
            return Err(format!(
                "table replay output mismatch at worker-local call {i}"
            ));
        }
    }
    Ok(growths)
}

struct Timings {
    wall_ns: Vec<u64>,
    worker_ns: Vec<Vec<u64>>,
    growths: usize,
}

// Each worker owns all calls of its assigned lanes in capture order. Waking
// workers is part of wall time. Worker time covers only the loop over calls.
// Check every output outside timing, with the same retained scratch vector.
fn measure(trace: &Trace<'_>, batches: usize) -> Result<Timings, String> {
    use std::sync::mpsc::sync_channel;
    let mut times = Timings {
        wall_ns: Vec::with_capacity(batches),
        worker_ns: vec![Vec::with_capacity(batches); trace.groups.len()],
        growths: 0,
    };
    thread::scope(|scope| -> Result<(), String> {
        let mut threads = Vec::new();
        for calls in &trace.groups {
            let mut scratch = Vec::new();
            times.growths += verify(calls, &mut scratch)?;
            let (start, go) = sync_channel::<()>(0);
            let (finish, done) = sync_channel(1);
            let handle = thread::Builder::new()
                .spawn_scoped(scope, move || -> Result<(), String> {
                    let capacity = scratch.capacity();
                    while go.recv().is_ok() {
                        let t = Instant::now();
                        for call in calls {
                            scratch.clear();
                            std::hint::black_box(decode(call.header, call.words, &mut scratch));
                            std::hint::black_box(scratch.as_slice());
                        }
                        let ns = t.elapsed().as_nanos() as u64;
                        if scratch.capacity() != capacity || ns == 0 {
                            return Err("scratch grew after warmup or invalid timing".into());
                        }
                        finish.send(ns).map_err(|e| e.to_string())?;
                    }
                    verify(calls, &mut scratch)?;
                    Ok(())
                })
                .map_err(|e| e.to_string())?;
            threads.push((start, done, handle));
        }
        for _ in 0..batches {
            let begin = Instant::now();
            for (start, _, _) in &threads {
                start.send(()).map_err(|e| e.to_string())?;
            }
            for (i, (_, done, _)) in threads.iter().enumerate() {
                times.worker_ns[i].push(done.recv().map_err(|e| e.to_string())?);
            }
            times.wall_ns.push(begin.elapsed().as_nanos() as u64);
        }
        for (start, _, handle) in threads {
            drop(start);
            handle
                .join()
                .map_err(|_| "table replay worker panicked")??;
        }
        Ok(())
    })?;
    Ok(times)
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    sorted[(pct * sorted.len()).div_ceil(100) - 1]
}

fn paired(wall: &[u64]) -> Vec<f64> {
    wall.chunks_exact(4)
        .enumerate()
        .map(|(i, b)| {
            let outer = b[0] + b[3];
            let inner = b[1] + b[2];
            let (a, b) = if i % 2 == 0 {
                (outer, inner)
            } else {
                (inner, outer)
            };
            (b as f64 / a as f64 - 1.0) * 100.0
        })
        .collect()
}

/// Compare identical decoder batches in alternating ABBA/BAAB order. The
/// output measures decoder throughput and A/A noise, never frame rate.
pub fn run(path: &Path, out: &Path, iterations: u32, workers: usize) -> Result<(), String> {
    let started = Instant::now();
    if !(2..=64).contains(&iterations)
        || !iterations.is_multiple_of(2)
        || !(1..=32).contains(&workers)
    {
        return Err("use 2..=64 even blocks and 1..=32 workers".into());
    }
    if path.extension().and_then(|s| s.to_str()) != Some("vkt") || out.exists() {
        return Err("use a private .vkt trace and a new output directory".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    let trace = parse(&bytes, workers)?;
    let times = measure(&trace, iterations as usize * 4)?;
    let mut sorted = times.wall_ns.clone();
    sorted.sort_unstable();
    let changes = paired(&times.wall_ns);
    let mut noise: Vec<_> = changes.iter().map(|x| x.abs()).collect();
    noise.sort_by(f64::total_cmp);
    let counts: Vec<_> = trace.groups.iter().map(Vec::len).collect();
    let report = format!(
        r#"{{
  "scope":"Table layout decode only. No title reads, locking, device work or FPS inference.",
  "capture_hash":"{}", "skipped_calls":{}, "calls_per_batch":{CALLS}, "persistent_calls":{},
  "entries_per_batch":{}, "captured_threads":{}, "workers":{workers}, "calls_per_worker":{counts:?},
  "partition":"capture lane modulo workers, original order within worker",
  "exact_preflight_and_postflight":true, "scratch_capacity_growths_preflight":{}, "scratch_growths_timed":0,
  "phase":"aa", "order":"alternating ABBA BAAB", "blocks":{iterations},
  "wall_ns":{:?}, "worker_ns":{:?}, "paired_change_pct":{changes:?}, "p95_abs_change_pct":{},
  "batch_p50_ns":{}, "batch_p95_ns":{}, "batch_p99_ns":{}, "batch_max_ns":{}, "elapsed_ms":{}
}}
"#,
        trace.hash,
        trace.after,
        trace.persistent,
        trace.entries,
        trace.lanes,
        times.growths,
        times.wall_ns,
        times.worker_ns,
        noise[(95 * noise.len()).div_ceil(100) - 1],
        percentile(&sorted, 50),
        percentile(&sorted, 95),
        percentile(&sorted, 99),
        sorted.last().unwrap(),
        started.elapsed().as_millis()
    );
    std::fs::create_dir(out)
        .and_then(|_| std::fs::File::create_new(out.join("run.json")))
        .and_then(|mut f| f.write_all(report.as_bytes()))
        .map_err(|e| e.to_string())?;
    println!(
        "Verified {CALLS} descriptor layouts on {workers} workers. Median batch {} ns.",
        percentile(&sorted, 50)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_layout_preserves_duplicates_and_skips_invalid_slots() {
        let mut raw = [0u8; 41];
        let layout = &mut raw[1..];
        layout[8] = 3;
        layout[11] = 2;
        layout[13] = 1;
        layout[15] = 1;
        for (v, i) in layout[24..].chunks_exact_mut(4).zip([2, 2, 7, 0]) {
            v.copy_from_slice(&((i as u32) << 16).to_le_bytes());
        }
        let mut out = vec![17];
        let desc = super::super::Described::Transient(layout.as_ptr() as u64);
        assert_eq!(super::super::entries(desc, &mut out), Some(3));
        assert_eq!(out, [17, 2, 2, 2 << 16]);
    }

    #[test]
    fn trace_round_trip_checks_sequence_and_reference() {
        let mut batch = Batch::new(42);
        let header = Layout {
            count: 7,
            sizes: [1, 0, 1, 0, 0],
        };
        let words = [0xfc01_5678u32.to_le_bytes(), 0x0003_4321u32.to_le_bytes()];
        for _ in 0..CALLS {
            assert!(batch.append(header, true, &words, 7, &[1, 0x10003]));
        }
        let mut data = batch.bytes;
        data.extend(blake3::hash(&data).as_bytes());
        let trace = parse(&data, 1).unwrap();
        assert_eq!(trace.persistent, CALLS as usize);
        assert_eq!(trace.after, 42);
        assert_eq!(trace.groups[0][0].words[0], 0x10000u32.to_le_bytes());
        assert!(verify(&trace.groups[0], &mut Vec::new()).is_ok());
        assert!(parse(&data, 2).is_err());
        assert!(parse(&data[..data.len() - 1], 1).is_err());
        let reseal = |bytes: &mut [u8]| {
            let (body, digest) = bytes.split_at_mut(bytes.len() - 32);
            digest.copy_from_slice(blake3::hash(body).as_bytes());
        };
        data[16] = 1;
        reseal(&mut data);
        assert!(parse(&data, 1).is_err());
        data[16] = 0;
        data[16 + 28 + 8] ^= 1;
        reseal(&mut data);
        let wrong = parse(&data, 1).unwrap();
        assert!(verify(&wrong.groups[0], &mut Vec::new()).is_err());
    }

    #[test]
    fn alternating_order_preserves_sign_and_tail() {
        let raw = [100, 90, 90, 100, 90, 100, 100, 90];
        for change in paired(&raw) {
            assert!((change + 10.0).abs() < 0.0001);
        }
        assert_eq!(percentile(&[1, 3, 7, 12], 95), 12);
    }
}
