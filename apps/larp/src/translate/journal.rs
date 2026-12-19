//! Interrupted pipeline work, scoped to one build, device and preparation mode.
//! A recovery snapshot commits the next run nonce before any slot is reused.
//! Old slots therefore cannot resurrect a consumed or uncorrelated deferral,
//! even when the process exits in the middle of recovery. Flushes protect
//! against process exit, not loss of power.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::lock;
use anyhow::{Context, Result, ensure};
use larp_loader::{PsoContext, PsoKind, PsoPhase, PsoStage, with_pso_context};
use larp_shader::HwStage;

const MAX_WORKERS: u32 = 256;
const MAX_PENDING: usize = 1024;
const TAIL: u64 = 256 * 1024;
const SLOT_SIZE: usize = 184;
const SLOT_MAGIC: &[u8; 8] = b"PSOSLOT\x01";
const SET_MAGIC: &[u8; 8] = b"PSO-SET\x01";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Namespace {
    Offline,
    Startup,
}

impl Namespace {
    fn name(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Startup => "startup",
        }
    }
}

fn nonce() -> u128 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let time = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_nanos();
    (time << 64) | (u128::from(std::process::id()) << 32) | u128::from(NEXT.fetch_add(1, Ordering::Relaxed))
}

fn digest(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    for part in parts {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    *h.finalize().as_bytes()
}

fn bytes<const N: usize>(data: &[u8], offset: usize) -> [u8; N] {
    data[offset..offset + N].try_into().unwrap()
}

// Explicit, versioned wire codes. Never persist a Rust enum discriminant.
const STAGES: [PsoStage; 9] = [
    PsoStage::Ls,
    PsoStage::Hs,
    PsoStage::Es,
    PsoStage::Gs,
    PsoStage::Vs,
    PsoStage::Ps,
    PsoStage::Ms,
    PsoStage::Cs,
    PsoStage::Pipeline,
];
const KINDS: [PsoKind; 3] = [PsoKind::Compute, PsoKind::Graphics, PsoKind::Stream];
const PHASES: [PsoPhase; 3] = [PsoPhase::Validation, PsoPhase::StartupLoad, PsoPhase::StartupMake];

fn code<T: PartialEq>(values: &[T], value: T) -> u8 {
    values.iter().position(|v| *v == value).unwrap() as u8
}

#[derive(Clone, Copy)]
struct Work {
    phase: PsoPhase,
    kind: PsoKind,
    stage: PsoStage,
    id: u128,
    input: [u8; 32],
    output: [u8; 32],
}

impl Work {
    fn offline(scope: &[u8; 32], input: [u8; 32], stage: PsoStage, output: [u8; 32]) -> Self {
        let kind = match stage {
            PsoStage::Cs => PsoKind::Compute,
            PsoStage::Ms => PsoKind::Stream,
            _ => PsoKind::Graphics,
        };
        let hash = digest(&[
            b"validation-v1",
            &input,
            &[code(&STAGES, stage)],
            &[code(&KINDS, kind)],
            &output,
            scope,
        ]);
        Self {
            phase: PsoPhase::Validation,
            kind,
            stage,
            id: u128::from_be_bytes(bytes(&hash, 0)),
            input,
            output,
        }
    }

    fn live(key: u128, kind: PsoKind, blob: u128, phase: PsoPhase) -> Self {
        let mut input = [0; 32];
        input[..16].copy_from_slice(&key.to_be_bytes());
        let mut output = [0; 32];
        output[..16].copy_from_slice(&blob.to_be_bytes());
        let stage = if kind == PsoKind::Compute {
            PsoStage::Cs
        } else {
            PsoStage::Pipeline
        };
        Self {
            phase,
            kind,
            stage,
            id: key,
            input,
            output,
        }
    }

    fn context(self, run: u128, worker: u32, sequence: u64) -> PsoContext {
        PsoContext {
            phase: self.phase,
            kind: self.kind,
            stage: self.stage,
            id: self.id,
            run,
            worker,
            sequence,
            input: (self.phase == PsoPhase::Validation).then(|| u64::from_be_bytes(bytes(&self.input, 0))),
        }
    }

    fn encode(self, scope: &[u8; 32], ctx: PsoContext, active: bool) -> [u8; SLOT_SIZE] {
        let mut data = [0; SLOT_SIZE];
        data[..8].copy_from_slice(SLOT_MAGIC);
        data[8] = u8::from(active);
        data[9] = code(&PHASES, self.phase);
        data[10] = code(&KINDS, self.kind);
        data[11] = code(&STAGES, self.stage);
        data[12..16].copy_from_slice(&ctx.worker.to_le_bytes());
        data[16..24].copy_from_slice(&ctx.sequence.to_le_bytes());
        data[24..40].copy_from_slice(&ctx.run.to_le_bytes());
        data[40..72].copy_from_slice(scope);
        data[72..88].copy_from_slice(&self.id.to_be_bytes());
        data[88..120].copy_from_slice(&self.input);
        data[120..152].copy_from_slice(&self.output);
        checksum(&mut data);
        data
    }

    // Reconstruct and compare the canonical encoding, including the derived
    // ID, stage/kind relationship, zero padding and checksum.
    fn decode(data: &[u8; SLOT_SIZE], worker: u32, ns: Namespace) -> Option<PsoContext> {
        let seq = u64::from_le_bytes(bytes(data, 16));
        let run = u128::from_le_bytes(bytes(data, 24));
        if seq == 0 || run == 0 || data[8] > 1 {
            return None;
        }
        let scope = bytes(data, 40);
        let phase = *PHASES.get(data[9] as usize)?;
        let stage = *STAGES.get(data[11] as usize)?;
        let work = match (ns, phase) {
            (Namespace::Offline, PsoPhase::Validation) if stage != PsoStage::Pipeline => {
                Self::offline(&scope, bytes(data, 88), stage, bytes(data, 120))
            }
            (Namespace::Startup, PsoPhase::StartupLoad | PsoPhase::StartupMake) => Self::live(
                u128::from_be_bytes(bytes(data, 88)),
                *KINDS.get(data[10] as usize)?,
                u128::from_be_bytes(bytes(data, 120)),
                phase,
            ),
            _ => return None,
        };
        let ctx = work.context(run, worker, seq);
        (work.encode(&scope, ctx, data[8] == 1) == *data).then_some(ctx)
    }
}

fn checksum(data: &mut [u8]) {
    let (body, sum) = data.split_at_mut(data.len() - 32);
    sum.copy_from_slice(blake3::hash(body).as_bytes());
}

// Follow configured directory junctions normally. Only the final file is
// opened without following a reparse point, and checked through its handle.
fn exclusive(path: &Path, create: bool) -> io::Result<File> {
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .share_mode(0)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return Err(io::Error::other("invalid PSO journal file"));
    }
    Ok(file)
}

#[derive(Default)]
struct Recovery {
    run: u128,
    pending: BTreeSet<u128>,
}

impl Recovery {
    fn read(dir: &Path, scope: &[u8; 32]) -> Result<Self> {
        let mut file = match exclusive(&dir.join("recovery"), false) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            other => other?,
        };
        let len = file.metadata()?.len();
        if !(88..=88 + 16 * MAX_PENDING as u64).contains(&len) || (len - 88) % 16 != 0 {
            return Ok(Self::default());
        }
        let mut data = vec![0; len as usize];
        file.read_exact(&mut data)?;
        let (body, sum) = data.split_at(data.len() - 32);
        let run = u128::from_le_bytes(bytes(body, 40));
        if &body[..8] != SET_MAGIC
            || body[8..40] != *scope
            || run == 0
            || blake3::hash(body).as_bytes() != sum
        {
            return Ok(Self::default());
        }
        let pending = body[56..]
            .chunks_exact(16)
            .map(|v| u128::from_be_bytes(bytes(v, 0)))
            .collect();
        Ok(Self { run, pending })
    }

    fn persist(&self, dir: &Path, scope: &[u8; 32]) -> Result<()> {
        ensure!(self.pending.len() <= MAX_PENDING, "PSO recovery set full");
        let mut data = Vec::with_capacity(88 + 16 * self.pending.len());
        data.extend_from_slice(SET_MAGIC);
        data.extend_from_slice(scope);
        data.extend_from_slice(&self.run.to_le_bytes());
        for id in &self.pending {
            data.extend_from_slice(&id.to_be_bytes());
        }
        data.extend_from_slice(&[0; 32]);
        checksum(&mut data);
        let temp = dir.join(format!("recovery-{:032x}.tmp", nonce()));
        let mut file = File::create_new(&temp)?;
        let write = file.write_all(&data).and_then(|_| file.flush());
        drop(file);
        if let Err(error) = write.and_then(|_| fs::rename(&temp, dir.join("recovery"))) {
            let _ = fs::remove_file(temp);
            return Err(error.into());
        }
        Ok(())
    }
}

fn correlate(log: &Path, survivors: &[PsoContext]) -> Result<Option<u128>> {
    let mut file = match File::open(log) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; (len - start) as usize];
    file.read_exact(&mut tail)?;
    let mut matches = survivors.iter().filter(|ctx| {
        let expected = format!("  {ctx}");
        tail.split(|b| *b == b'\n')
            .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == expected.as_bytes())
    });
    Ok(matches
        .next()
        .filter(|_| matches.next().is_none())
        .map(|ctx| ctx.id))
}

struct Slot {
    worker: u32,
    file: File,
}

impl Slot {
    fn write(&mut self, data: &[u8; SLOT_SIZE]) -> io::Result<()> {
        self.file.rewind()?;
        self.file.write_all(data)?;
        self.file.flush()
    }
}

#[derive(Default)]
struct Pool {
    idle: Vec<Slot>,
    occupied: BTreeSet<u32>,
}

impl Pool {
    fn take(&mut self, dir: &Path) -> Result<Slot> {
        if let Some(slot) = self.idle.pop() {
            return Ok(slot);
        }
        let worker = (0..MAX_WORKERS)
            .find(|n| !self.occupied.contains(n))
            .context("PSO journal worker limit reached")?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join(format!("worker-{worker:03}")))?;
        self.occupied.insert(worker);
        Ok(Slot { worker, file })
    }
}

pub(super) struct Journal {
    dir: PathBuf,
    scope: [u8; 32],
    run: u128,
    sequence: AtomicU64,
    suspects: BTreeSet<u128>,
    recovery: Mutex<Recovery>,
    pool: Mutex<Pool>,
    failure: Mutex<Option<anyhow::Error>>,
    _owner: File,
}

impl Journal {
    pub(super) fn offline(root: &Path, build: &str, luid: u64, log: &Path) -> Result<Self> {
        Self::open(root, Namespace::Offline, build, luid, log)
    }

    fn open(root: &Path, ns: Namespace, build: &str, luid: u64, log: &Path) -> Result<Self> {
        let base = root.join("prep-inflight/v1");
        fs::create_dir_all(&base)?;
        let dir = base.join(ns.name());
        let owner = exclusive(&dir.with_extension("owner"), true)
            .with_context(|| format!("{} PSO journal busy or inaccessible", ns.name()))?;
        fs::create_dir_all(&dir)?;
        let scope = digest(&[
            b"pso-v1",
            ns.name().as_bytes(),
            build.as_bytes(),
            &luid.to_le_bytes(),
        ]);
        let mut recovery = Recovery::read(&dir, &scope)?;
        let mut pool = Pool::default();
        let mut survivors = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(worker) = name.strip_prefix("worker-").and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if worker >= MAX_WORKERS || name != format!("worker-{worker:03}") {
                continue;
            }
            pool.occupied.insert(worker);
            let meta = fs::symlink_metadata(entry.path())?;
            if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || meta.len() != SLOT_SIZE as u64 {
                continue;
            }
            let mut file = exclusive(&entry.path(), false)?;
            if file.metadata()?.len() != SLOT_SIZE as u64 {
                continue;
            }
            let mut data = [0; SLOT_SIZE];
            file.read_exact(&mut data)?;
            let Some(ctx) = Work::decode(&data, worker, ns) else {
                continue;
            };
            if data[8] == 1 && data[40..72] == scope && ctx.run == recovery.run {
                survivors.push(ctx);
            }
            pool.idle.push(Slot { worker, file });
        }

        if !survivors.is_empty() {
            let matched = correlate(log, &survivors)?;
            let evidence = if matched.is_some() {
                "correlated"
            } else if survivors.len() == 1 {
                "suspect"
            } else {
                "ambiguous"
            };
            for ctx in &survivors {
                if matched.is_none_or(|id| id == ctx.id) {
                    recovery.pending.insert(ctx.id);
                    tracing::warn!(%ctx, evidence, "interrupted PSO work");
                }
            }
        }
        recovery.run = nonce();
        recovery.persist(&dir, &scope)?;
        Ok(Self {
            dir,
            scope,
            run: recovery.run,
            sequence: AtomicU64::new(1),
            suspects: recovery.pending.clone(),
            recovery: Mutex::new(recovery),
            pool: Mutex::new(pool),
            failure: Mutex::new(None),
            _owner: owner,
        })
    }

    fn fail(&self, error: anyhow::Error) {
        let mut failure = lock(&self.failure);
        if failure.is_none() {
            tracing::error!(%error, path = %self.dir.display(), "PSO journal disabled");
            *failure = Some(error);
        }
    }

    pub(super) fn finish(&self) -> Result<()> {
        if let Some(error) = lock(&self.failure).take() {
            return Err(error.context("PSO journal failed during validation"));
        }
        Ok(())
    }

    // Keep the original set immutable for duplicate suppression. Only
    // encountered work leaves the next launch's durable snapshot.
    pub(super) fn consume(&self, id: u128) {
        let mut recovery = lock(&self.recovery);
        if recovery.pending.remove(&id) {
            if let Err(error) = recovery.persist(&self.dir, &self.scope) {
                self.fail(error.context("could not persist PSO deferral"));
            }
            tracing::warn!(id = %format_args!("{id:032x}"), remaining = recovery.pending.len(),
                deferred = self.suspects.len() - recovery.pending.len(), "deferred interrupted PSO work");
        }
    }

    // A failed flush may have written an entire, valid active record. If
    // truncation also fails, retire this run in the recovery snapshot so
    // that a returned call cannot become a suspect on the next launch.
    fn invalidate(&self, slot: &Slot) {
        if let Err(truncate) = slot.file.set_len(0) {
            let mut recovery = lock(&self.recovery);
            recovery.run = nonce();
            if let Err(error) = recovery.persist(&self.dir, &self.scope) {
                tracing::error!(%truncate, %error, worker = slot.worker,
                    "could not invalidate failed PSO journal write");
            }
        }
    }

    fn arm(&self, work: Work) -> Result<Active<'_>> {
        let mut slot = lock(&self.pool).take(&self.dir)?;
        let ctx = work.context(
            self.run,
            slot.worker,
            self.sequence.fetch_add(1, Ordering::Relaxed),
        );
        let data = work.encode(&self.scope, ctx, true);
        if let Err(error) = slot.write(&data) {
            self.invalidate(&slot);
            return Err(error.into());
        }
        Ok(Active {
            journal: self,
            slot: Some(slot),
            data,
            ctx,
        })
    }

    // A normal rejection or a compiler fault caught by the guard has a
    // result. Preserve it even if clearing the journal itself failed.
    fn attempt<T>(&self, work: Work, call: impl FnOnce() -> T) -> Option<T> {
        if lock(&self.failure).is_some() {
            return None;
        }
        let active = match self.arm(work) {
            Ok(active) => active,
            Err(error) => {
                self.fail(error.context("could not arm PSO slot"));
                return None;
            }
        };
        let result = with_pso_context(active.ctx, call);
        active.complete();
        Some(result)
    }

    pub(super) fn validate(
        &self,
        hash: blake3::Hash,
        stage: HwStage,
        dxil: &[u8],
        call: impl FnOnce() -> super::prepare::PipelineCheck,
    ) -> super::prepare::PipelineCheck {
        use super::prepare::PipelineCheck;
        let stage = match stage {
            HwStage::Ls => PsoStage::Ls,
            HwStage::Hs => PsoStage::Hs,
            HwStage::Es => PsoStage::Es,
            HwStage::Gs => PsoStage::Gs,
            HwStage::Vs => PsoStage::Vs,
            HwStage::Ps => PsoStage::Ps,
            HwStage::Ms => PsoStage::Ms,
            HwStage::Cs => PsoStage::Cs,
        };
        let work = Work::offline(
            &self.scope,
            *hash.as_bytes(),
            stage,
            *blake3::hash(dxil).as_bytes(),
        );
        if self.suspects.contains(&work.id) {
            return PipelineCheck::DeferredAfterCrash(work.id);
        }
        self.attempt(work, call).unwrap_or(PipelineCheck::NotRequested)
    }
}

struct Active<'a> {
    journal: &'a Journal,
    slot: Option<Slot>,
    data: [u8; SLOT_SIZE],
    ctx: PsoContext,
}

impl Active<'_> {
    fn clear(&mut self) -> io::Result<()> {
        let Some(mut slot) = self.slot.take() else {
            return Ok(());
        };
        self.data[8] = 0;
        checksum(&mut self.data);
        if let Err(error) = slot.write(&self.data) {
            self.journal.invalidate(&slot);
            return Err(error);
        }
        lock(&self.journal.pool).idle.push(slot);
        Ok(())
    }

    fn complete(mut self) {
        if let Err(error) = self.clear() {
            self.journal
                .fail(anyhow::Error::new(error).context("could not clear PSO slot"));
        }
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.clear() {
            self.journal
                .fail(anyhow::Error::new(error).context("could not clear unwound PSO slot"));
        }
    }
}

static CONFIG: OnceLock<(PathBuf, &'static str)> = OnceLock::new();
static STARTUP: Mutex<Option<Arc<Journal>>> = Mutex::new(None);
static LIVE_RUN: OnceLock<u128> = OnceLock::new();
static LIVE_SEQUENCE: AtomicU64 = AtomicU64::new(1);

pub(crate) fn install_startup_journal(shaders: PathBuf, build: &'static str) {
    let _ = CONFIG.set((shaders, build));
    larp_gpu::pipeline::install_pso_observer(larp_gpu::pipeline::PsoObserver {
        defer: defer_startup,
        attempt: observe_live,
        drained: drain_startup,
    });
}

pub(crate) fn activate_startup_journal(log: PathBuf) -> Result<()> {
    let Some(luid) = larp_gpu::pipeline::startup_journal_adapter() else {
        return Ok(());
    };
    let (root, build) = CONFIG.get().context("missing PSO observer configuration")?;
    match Journal::open(root, Namespace::Startup, build, luid, &log) {
        Ok(journal) => {
            let _ = LIVE_RUN.set(journal.run);
            *lock(&STARTUP) = Some(Arc::new(journal));
        }
        Err(error) => {
            tracing::warn!(error = %format_args!("{error:#}"), "startup PSO journal unavailable, using memory only");
            let _ = LIVE_RUN.set(nonce());
        }
    }
    Ok(())
}

fn drain_startup() {
    // In-flight attempts keep an Arc until their slot has been cleared.
    let journal = lock(&STARTUP).take();
    if let Some(journal) = journal {
        let remaining = lock(&journal.recovery).pending.len();
        tracing::info!(
            deferred = journal.suspects.len() - remaining,
            remaining,
            "startup PSO journal drained"
        );
    }
}

fn defer_startup(key: u128) -> bool {
    if LIVE_RUN.get().is_none() {
        return false;
    }
    let journal = lock(&STARTUP).clone();
    let Some(journal) = journal else {
        return false;
    };
    if !journal.suspects.contains(&key) {
        return false;
    }
    journal.consume(key);
    true
}

fn observe_live(key: u128, speculative: bool, kind: &str, blob: &str, mode: &str, call: &mut dyn FnMut()) {
    let Some(&run) = LIVE_RUN.get() else {
        return call();
    };
    let kind = match kind {
        "compute" => PsoKind::Compute,
        "graphics" => PsoKind::Graphics,
        "stream" => PsoKind::Stream,
        _ => return call(),
    };
    let phase = match (speculative, mode) {
        (true, "load") => PsoPhase::StartupLoad,
        (true, "make") => PsoPhase::StartupMake,
        (false, "load") => PsoPhase::DemandLoad,
        (false, "make") => PsoPhase::DemandMake,
        _ => return call(),
    };
    let Ok(blob) = u128::from_str_radix(blob, 16) else {
        return call();
    };
    let work = Work::live(key, kind, blob, phase);
    if speculative {
        let journal = lock(&STARTUP).clone();
        if let Some(journal) = journal
            && journal.attempt(work, &mut *call).is_some()
        {
            return;
        }
    }
    let ctx = work.context(run, u32::MAX, LIVE_SEQUENCE.fetch_add(1, Ordering::Relaxed));
    with_pso_context(ctx, call);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translate::prepare::PipelineCheck;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Instant;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("prep-{:032x}", nonce()));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn open(&self) -> Journal {
            Journal::offline(&self.0, "build", 42, &self.0.join("log")).unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn work(journal: &Journal, n: u8) -> Work {
        Work::offline(&journal.scope, [n; 32], PsoStage::Ps, [2; 32])
    }

    // Drop only the handle. A killed process never executes Active::drop.
    fn leave_active(mut active: Active<'_>) -> PsoContext {
        drop(active.slot.take());
        active.ctx
    }

    #[test]
    fn interrupted_driver_child_defers_only_once() {
        const CHILD: &str = "LARP_TEST_PREP_INTERRUPTED";
        let hash = blake3::hash(b"container");
        if let Some(path) = std::env::var_os(CHILD) {
            let journal =
                Journal::offline(Path::new(&path), "build", 42, &Path::new(&path).join("log")).unwrap();
            journal.validate(hash, HwStage::Ps, b"dxil", || std::process::exit(37));
            panic!("fake driver was not entered");
        }
        let dir = Fixture::new();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "translate::journal::tests::interrupted_driver_child_defers_only_once",
            ])
            .env(CHILD, &dir.0)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(37), "{result:?}");
        // An intervening Balanced pass never encounters this Full-only shader.
        let balanced = dir.open();
        assert_eq!(balanced.suspects.len(), 1);
        drop(balanced);
        let full = dir.open();
        let check = full.validate(hash, HwStage::Ps, b"dxil", || unreachable!());
        let PipelineCheck::DeferredAfterCrash(id) = check else {
            panic!("{check:?}")
        };
        full.consume(id);
        assert_eq!(
            full.validate(hash, HwStage::Ps, b"dxil", || unreachable!()),
            check
        );
        assert_eq!(
            full.validate(hash, HwStage::Ps, b"replacement", || PipelineCheck::Attempted(
                true
            )),
            PipelineCheck::Attempted(true)
        );
        assert_eq!(
            full.validate(hash, HwStage::Cs, b"dxil", || PipelineCheck::Attempted(false)),
            PipelineCheck::Attempted(false)
        );
        drop(full);
        let retry = dir.open();
        assert_eq!(
            retry.validate(hash, HwStage::Ps, b"dxil", || PipelineCheck::Attempted(true)),
            PipelineCheck::Attempted(true)
        );
    }

    #[test]
    fn exact_correlation_survives_interrupted_recovery_and_ignores_unrelated_lines() {
        for matched in [true, false] {
            let dir = Fixture::new();
            let journal = dir.open();
            let a = journal.arm(work(&journal, 1)).unwrap();
            let b = journal.arm(work(&journal, 2)).unwrap();
            let first = leave_active(a);
            let second = leave_active(b);
            let mut log = File::create(dir.0.join("log")).unwrap();
            writeln!(log, "  {first}").unwrap();
            log.write_all(&vec![b'x'; TAIL as usize]).unwrap();
            for unrelated in [
                PsoContext {
                    worker: first.worker + 1,
                    ..first
                },
                PsoContext {
                    sequence: first.sequence + 1,
                    ..first
                },
                PsoContext {
                    run: first.run + 1,
                    ..first
                },
                PsoContext {
                    id: first.id + 1,
                    ..first
                },
            ] {
                writeln!(log, "\n  {unrelated}").unwrap();
            }
            if matched {
                writeln!(log, "  {second}").unwrap();
            }
            drop(log);
            drop(journal);
            let recovered = dir.open();
            let mut expected = BTreeSet::from([second.id]);
            if !matched {
                expected.insert(first.id);
            }
            assert_eq!(recovered.suspects, expected);
            drop(recovered); // interruption before slots were recycled
            let next = dir.open();
            assert_eq!(next.suspects, expected);
            next.consume(second.id);
            drop(next);
            expected.remove(&second.id);
            assert_eq!(dir.open().suspects, expected);
        }
    }

    #[test]
    fn reverse_completion_and_unwinding_clear_reused_slots() {
        let dir = Fixture::new();
        let journal = dir.open();
        let (entered, ready) = mpsc::channel();
        let (finish, wait) = mpsc::channel();
        std::thread::scope(|scope| {
            let j = &journal;
            let first = scope.spawn(move || {
                j.attempt(work(j, 1), || {
                    entered.send(()).unwrap();
                    wait.recv().unwrap();
                    true
                })
            });
            ready.recv().unwrap();
            let second = scope.spawn(|| journal.attempt(work(&journal, 2), || false));
            assert_eq!(second.join().unwrap(), Some(false));
            assert_eq!(lock(&journal.pool).idle.len(), 1);
            finish.send(()).unwrap();
            assert_eq!(first.join().unwrap(), Some(true));
        });
        let result = std::panic::catch_unwind(|| journal.attempt(work(&journal, 3), || panic!("unwind")));
        assert!(result.is_err());
        assert_eq!(lock(&journal.pool).idle.len(), 2);
        drop(journal);
        assert!(dir.open().suspects.is_empty());
    }

    #[test]
    fn slot_validation_rejects_torn_unrelated_oversize_and_wrong_identity() {
        let dir = Fixture::new();
        let journal = dir.open();
        let w = work(&journal, 1);
        let mut other = w.input;
        other[31] ^= 1;
        assert_ne!(w.id, Work::offline(&journal.scope, other, w.stage, w.output).id);
        let record = w.encode(&journal.scope, w.context(journal.run, 0, 1), true);
        assert!(Work::decode(&record, 0, Namespace::Offline).is_some());
        for offset in [0, 7, 8, 9, 10, 11, 12, 40, 72, 88, 120, 152] {
            let mut bad = record;
            bad[offset] ^= 0xff;
            if offset != 152 {
                checksum(&mut bad);
            }
            assert!(Work::decode(&bad, 0, Namespace::Offline).is_none(), "{offset}");
        }
        for (name, data) in [
            ("worker-000", &record[..10]),
            ("worker-001", &[0; SLOT_SIZE + 1][..]),
            ("worker-00", &record[..]),
            ("other", &record[..]),
        ] {
            fs::write(journal.dir.join(name), data).unwrap();
        }
        drop(journal);
        assert!(dir.open().suspects.is_empty());
    }

    #[test]
    fn build_device_and_namespace_are_isolated_and_contention_never_sweeps() {
        for (build, luid) in [("other", 42), ("build", 43)] {
            let dir = Fixture::new();
            let journal = dir.open();
            let path = journal.dir.join("recovery");
            let previous = fs::read(&path).unwrap();
            leave_active(journal.arm(work(&journal, 1)).unwrap());
            let busy = Journal::offline(&dir.0, build, luid, &dir.0.join("log"));
            assert!(busy.err().unwrap().to_string().contains("busy"));
            assert_eq!(fs::read(path).unwrap(), previous);
            let startup = Journal::open(&dir.0, Namespace::Startup, "build", 42, &dir.0.join("log")).unwrap();
            assert!(startup.suspects.is_empty());
            drop(journal);
            let changed = Journal::offline(&dir.0, build, luid, &dir.0.join("log")).unwrap();
            assert!(changed.suspects.is_empty());
        }
    }

    #[test]
    fn startup_keeps_request_and_blob_distinct_across_load_refusal_and_make() {
        let dir = Fixture::new();
        let open = || Journal::open(&dir.0, Namespace::Startup, "build", 42, &dir.0.join("log")).unwrap();
        let journal = open();
        let load = Work::live(15, PsoKind::Stream, 99, PsoPhase::StartupLoad);
        assert_eq!(journal.attempt(load, || false), Some(false));
        let make = Work {
            phase: PsoPhase::StartupMake,
            ..load
        };
        let ctx = leave_active(journal.arm(make).unwrap());
        assert_eq!(ctx.sequence, 2);
        drop(journal);
        let recovered = open();
        assert_eq!(recovered.suspects, BTreeSet::from([15]));
        recovered.consume(15);
        assert!(recovered.suspects.contains(&15));
        drop(recovered);
        assert!(open().suspects.is_empty());
    }

    #[test]
    fn startup_observer_preserves_demand_and_drains_despite_failed_persistence() {
        let dir = Fixture::new();
        let open = || Journal::open(&dir.0, Namespace::Startup, "build", 42, &dir.0.join("log")).unwrap();
        let prior = open();
        leave_active(
            prior
                .arm(Work::live(7, PsoKind::Graphics, 99, PsoPhase::StartupMake))
                .unwrap(),
        );
        drop(prior);
        let journal = Arc::new(open());
        let _ = LIVE_RUN.set(journal.run);
        *lock(&STARTUP) = Some(journal.clone());
        assert!(!defer_startup(99));
        assert!(defer_startup(7));
        assert!(defer_startup(7));
        let mut calls = 0;
        observe_live(7, false, "graphics", "63", "make", &mut || calls += 1);
        assert!(lock(&journal.pool).occupied.len() == 1);
        assert_eq!(journal.sequence.load(Ordering::Relaxed), 1);
        observe_live(8, true, "graphics", "64", "load", &mut || calls += 1);
        assert_eq!(journal.sequence.load(Ordering::Relaxed), 2);
        journal.fail(anyhow::anyhow!("simulated disk error"));
        observe_live(8, true, "graphics", "64", "make", &mut || calls += 1);
        assert_eq!(journal.sequence.load(Ordering::Relaxed), 2);
        drop(journal);
        drain_startup();
        assert!(!defer_startup(7));
        observe_live(7, false, "graphics", "63", "make", &mut || calls += 1);
        assert_eq!(calls, 4);
        assert!(open().suspects.is_empty());
    }

    #[test]
    fn unreadable_crash_log_does_not_classify_concurrent_workers() {
        let dir = Fixture::new();
        let journal = dir.open();
        let path = journal.dir.join("recovery");
        let before = fs::read(&path).unwrap();
        let a = journal.arm(work(&journal, 1)).unwrap();
        let b = journal.arm(work(&journal, 2)).unwrap();
        let first = leave_active(a);
        leave_active(b);
        drop(journal);
        let log = dir.0.join("log");
        fs::write(&log, format!("  {first}\n")).unwrap();
        let held = exclusive(&log, false).unwrap();
        assert!(Journal::offline(&dir.0, "build", 42, &log).is_err());
        assert_eq!(fs::read(path).unwrap(), before);
        drop(held);
        assert_eq!(dir.open().suspects, BTreeSet::from([first.id]));
    }

    #[test]
    fn failed_clear_and_truncation_retire_the_nonce_instead_of_deferring() {
        let dir = Fixture::new();
        let journal = dir.open();
        let mut active = journal.arm(work(&journal, 1)).unwrap();
        let Slot { worker, file } = active.slot.take().unwrap();
        drop(file);
        // Preserve the complete active record but force write and truncate
        // to fail, as if the volume stopped accepting writes on this handle.
        let file = File::open(journal.dir.join(format!("worker-{worker:03}"))).unwrap();
        active.slot = Some(Slot { worker, file });
        active.complete();
        assert!(journal.finish().is_err());
        drop(journal);
        assert!(dir.open().suspects.is_empty());
    }

    #[test]
    fn journal_io_failures_stop_validation_without_suspect_ids() {
        let dir = Fixture::new();
        let journal = dir.open();
        let slot = journal.dir.join("worker-000");
        fs::create_dir(&slot).unwrap();
        for _ in 0..2 {
            assert_eq!(
                journal.attempt(work(&journal, 2), || unreachable!()),
                None::<bool>
            );
        }
        assert!(journal.finish().is_err());
        drop(journal);
        fs::remove_dir(slot).unwrap();
        let next = dir.open();
        assert!(next.suspects.is_empty());
        leave_active(next.arm(work(&next, 1)).unwrap());
        drop(next);
        let recovered = dir.open();
        let held = exclusive(&recovered.dir.join("recovery"), false).unwrap();
        recovered.consume(*recovered.suspects.first().unwrap());
        assert!(recovered.finish().is_err());
        drop(held);
        drop(recovered);
        assert_eq!(dir.open().suspects.len(), 1);
    }

    #[test]
    #[ignore = "separate local journal overhead measurement"]
    fn journal_overhead() {
        let dir = Fixture::new();
        let journal = dir.open();
        let w = work(&journal, 1);
        let start = Instant::now();
        for _ in 0..2000 {
            assert_eq!(journal.attempt(w, || std::hint::black_box(true)), Some(true));
        }
        eprintln!("journal per fake driver call: {:?}", start.elapsed() / 2000);
        assert_eq!(lock(&journal.pool).idle.len(), 1);
    }
}
