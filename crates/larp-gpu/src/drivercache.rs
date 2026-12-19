//! Trims cold NVIDIA DXCache mappings from the Windows working set.

use std::sync::{Mutex, Once, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Memory::WIN32_MEMORY_REGION_INFORMATION;

/// Scheduled looks, independent of uncached pipeline notifications.
const LOOKS: u32 = 5;
const PIECE: usize = 64 << 20;
const PAGE: usize = 4096;

// Advisory only. The pipeline queue always has its own deadline and never
// waits for this idle thread to finish or assumes a trim freed any RAM.
static PRESSURE_CHECK: AtomicBool = AtomicBool::new(false);

pub(crate) fn pressure_check_pending() -> bool {
    PRESSURE_CHECK.load(Ordering::Relaxed)
}

// Only native NVIDIA automatic/pressure schedules publish a worker. A warm
// startup can leave DXCache unmapped until the first in-world compilation.
static WORKER: OnceLock<std::thread::Thread> = OnceLock::new();
static PENDING: AtomicBool = AtomicBool::new(false);
static RETRIM: AtomicBool = AtomicBool::new(false);
static WARM_MAPPED: AtomicBool = AtomicBool::new(false);
static LAST_MAPPED_MB: AtomicU64 = AtomicU64::new(0);

pub(crate) fn adaptive() -> bool {
    WORKER.get().is_some()
}

pub(crate) fn warm_mapped() -> bool {
    WARM_MAPPED.load(Ordering::Relaxed)
}

pub(crate) fn last_mapped_mb() -> u64 {
    LAST_MAPPED_MB.load(Ordering::Relaxed)
}

/// The driver can fault a previously trimmed mapping back in before a
/// compile returns. Request a pass even without a completion notification.
pub(crate) fn long_wait() {
    if let Some(worker) = WORKER.get()
        && request_retrim(crate::pipeline::recovering_preloads())
    {
        worker.unpark();
    }
}

fn request_retrim(preloading: bool) -> bool {
    if preloading {
        return false;
    }
    RETRIM.store(true, Ordering::Relaxed);
    PENDING.store(true, Ordering::Release);
    true
}

fn take_retrim(look: Option<u32>) -> bool {
    look.is_none() && RETRIM.swap(false, Ordering::Relaxed)
}

fn request_check(pending: &AtomicBool, preloading: bool) -> bool {
    !preloading && !pending.swap(true, Ordering::Relaxed)
}

pub(crate) fn uncached_pipeline_created() {
    if let Some(worker) = WORKER.get()
        && request_check(&PENDING, crate::pipeline::recovering_preloads())
    {
        worker.unpark();
    }
}

// Coalesce a burst from its first completion, without letting continuous
// compilation push the deadline back. A completion during a scan requests
// one more pass after the cooldown. Only the idle worker owns this timer.
#[derive(Default)]
struct BurstTimer {
    due: Option<Instant>,
    allowed: Option<Instant>,
}

impl BurstTimer {
    const DEBOUNCE: Duration = Duration::from_millis(150);
    const COOLDOWN: Duration = Duration::from_secs(5);

    fn delay(&mut self, now: Instant, pending: bool) -> Option<Duration> {
        if !pending {
            return None;
        }
        let due = *self.due.get_or_insert_with(|| {
            let first = now + Self::DEBOUNCE;
            self.allowed.map_or(first, |allowed| allowed.max(first))
        });
        Some(due.saturating_duration_since(now))
    }

    fn completed(&mut self, now: Instant) {
        self.due = None;
        self.allowed = Some(now + Self::COOLDOWN);
    }

    // A proactive pass neither consumes a scheduled look nor restarts the
    // pressure sample interval. After the last look, park until notified.
    fn wait(&mut self, until: Option<Instant>, mut inspect: impl FnMut()) {
        loop {
            let now = Instant::now();
            if until.is_some_and(|end| now >= end) {
                return;
            }
            let delay = self.delay(now, PENDING.load(Ordering::Acquire));
            if delay == Some(Duration::ZERO) {
                PENDING.store(false, Ordering::Relaxed);
                inspect();
                self.completed(Instant::now());
                continue;
            }
            match (delay, until.map(|end| end - now)) {
                (Some(a), Some(b)) => std::thread::park_timeout(a.min(b)),
                (Some(dt), None) | (None, Some(dt)) => std::thread::park_timeout(dt),
                (None, None) => std::thread::park(),
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Schedule {
    Automatic,
    // Trial: a view first observed at a later look can fault back in before
    // the render-phase fence. Allow one pressure-triggered pass in five looks.
    Pressure,
    Report,
    Seconds(u64),
}

impl Schedule {
    fn parse(value: Option<&str>) -> Option<Self> {
        match value.unwrap_or("1").trim() {
            "report" => Some(Self::Report),
            "pressure" => Some(Self::Pressure),
            "1" => Some(Self::Automatic),
            s => s.parse::<u64>().ok().filter(|&n| n >= 2).map(Self::Seconds),
        }
    }

    fn interval(self) -> Duration {
        Duration::from_secs(match self {
            Self::Automatic | Self::Pressure | Self::Report => 60,
            Self::Seconds(n) => n,
        })
    }

    fn adaptive(self, allowed: bool) -> bool {
        allowed && matches!(self, Self::Automatic | Self::Pressure)
    }

    fn keep_waiting(self, look: u32, accelerated: bool) -> bool {
        self == Self::Pressure && !accelerated && look < LOOKS
    }
}

fn physical_pressure(sample: Option<(u64, u64)>, floor: Option<u64>) -> bool {
    matches!((sample, floor), (Some((commit, ram)), Some(limit)) if ram < limit && commit >= limit)
}

// A large mapped DXCache can consume physical RAM before a normal check.
// Pull one check forward after two consecutive low samples.
// This idle worker never takes the pipeline queue lock. Commit pressure alone
// cannot be addressed by trimming file-backed pages.
fn wait_for_pressure(
    mut remaining: Duration,
    step: Duration,
    mut sleep: impl FnMut(Duration),
    mut sample: impl FnMut() -> bool,
) -> bool {
    let mut low = false;
    while remaining > step {
        sleep(step);
        remaining -= step;
        let now = sample();
        if low && now {
            return true;
        }
        low = now;
    }
    sleep(remaining);
    false
}

/// Whether a mapped file is the driver's shader cache, by its path as the
/// system gives it (`\Device\HarddiskVolumeN\...\NVIDIA\DXCache\x.nvph`).
///
/// @HombaGay420 (#3816): a relocated cache (`%LOCALAPPDATA%\NVIDIA\DXCache` as a junction or
/// symlink to another folder, #3815) maps under its target's path instead, so
/// views under the resolved cache folder count as well.
fn is_driver_cache(path: &str) -> bool {
    in_driver_cache(path, resolved_cache_dir())
}

fn in_driver_cache(path: &str, resolved: Option<&str>) -> bool {
    let path = path.to_ascii_lowercase();
    path.contains("\\nvidia\\dxcache\\") || resolved.is_some_and(|dir| path.starts_with(dir))
}

/// `\Device\HarddiskVolumeN\...\` (lowercase, trailing backslash) of the
/// folder `%LOCALAPPDATA%\NVIDIA\DXCache` finally resolves to, once. The
/// system follows junctions and symlinks while opening (a reparse loop just
/// fails to open), and this only widens which mapped views count. It never
/// deletes or writes anything there; a trim only drops pages from our working set.
fn resolved_cache_dir() -> Option<&'static str> {
    static DIR: OnceLock<Option<String>> = OnceLock::new();
    DIR.get_or_init(|| {
        let local = std::env::var_os("LOCALAPPDATA")?;
        let dir = std::path::Path::new(&local).join("NVIDIA").join("DXCache");
        let resolved = final_nt_path(&dir)?;
        tracing::debug!(dir = %dir.display(), %resolved, "driver shader cache folder");
        Some(resolved)
    })
    .as_deref()
}

fn final_nt_path(dir: &std::path::Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING, VOLUME_NAME_NT,
    };
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated path; no access rights, only to name the folder.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut name = [0u16; 1024];
    // SAFETY: a valid handle; writes at most name.len() words.
    let n = unsafe {
        GetFinalPathNameByHandleW(handle, name.as_mut_ptr(), name.len() as u32, VOLUME_NAME_NT)
    };
    // SAFETY: the handle opened above.
    unsafe { CloseHandle(handle) };
    let n = n as usize;
    (n > 0 && n < name.len()).then(|| cache_prefix(&String::from_utf16_lossy(&name[..n])))?
}

/// Lowercase with one trailing backslash, so `...\DXCache2` never matches.
/// Refuses a bare volume root, which would accept every mapped file on it.
fn cache_prefix(nt: &str) -> Option<String> {
    let trimmed = nt.trim_end_matches('\\');
    let rest = trimmed.strip_prefix("\\Device\\")?;
    // At least volume plus one folder.
    (rest.matches('\\').count() >= 1).then(|| format!("{}\\", trimmed.to_ascii_lowercase()))
}

/// Called before pipeline workers start and from periodic host maintenance.
/// Publish the pending check before an idle worker can be delayed by compilation.
pub(crate) fn start() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        let value = std::env::var("LARP_DRIVER_CACHE_TRIM").ok();
        let Some(schedule) = Schedule::parse(value.as_deref()) else {
            return;
        };
        let adaptive = schedule.adaptive(crate::vendor::policy().adaptive_driver_cache);
        PRESSURE_CHECK.store(adaptive, Ordering::Relaxed);
        match std::thread::Builder::new()
            .name("larp-driver-cache".into())
            .spawn(move || run(schedule, adaptive))
        {
            Ok(handle) if adaptive => {
                let _ = WORKER.set(handle.thread().clone());
            }
            Ok(_) => {}
            Err(error) => {
                PRESSURE_CHECK.store(false, Ordering::Relaxed);
                tracing::warn!(%error, "could not start the driver cache trimmer");
            }
        }
    });
}

#[derive(Clone, PartialEq, Eq)]
struct CacheView {
    base: usize,
    len: usize,
    path: String,
}

// Serialize scans and trims so a stale snapshot cannot forget a mapping the
// other thread just trimmed. Never hold this lock across a driver compile.
static DONE: Mutex<Vec<CacheView>> = Mutex::new(Vec::new());

fn needs_probe(views: &[CacheView]) -> bool {
    !views.iter().any(|v| v.len >= 1 << 30)
}

fn trim_views(
    done: &mut Vec<CacheView>,
    fresh: &[&CacheView],
    retrim: bool,
    mut trim: impl FnMut(&CacheView) -> u64,
) -> u64 {
    let earlier = done.len();
    let mut skipped = 0;
    for &view in fresh {
        let missed = trim(view);
        skipped += missed;
        if missed == 0 {
            done.push(view.clone());
        }
    }
    if retrim {
        for view in &done[..earlier] {
            skipped += trim(view);
        }
    }
    skipped
}

/// An internal, never dispatched PSO. Its literal changes on every launch
/// and survives optimization because the shader writes it to the UAV.
fn compile_probe() -> windows::core::Result<()> {
    use crate::host;
    use std::mem::ManuallyDrop;
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_COMPUTE_PIPELINE_STATE_DESC, D3D12_ROOT_PARAMETER_TYPE_UAV,
        D3D12_SHADER_BYTECODE, ID3D12PipelineState,
    };
    use windows::core::s;

    let device = &host::host().ok_or_else(windows::core::Error::empty)?.device;
    let literal = std::time::UNIX_EPOCH.elapsed().unwrap_or_default().as_millis() as u32;
    let source = format!(
        "RWByteAddressBuffer u : register(u0); [numthreads(1,1,1)] void main() {{ u.Store(0, {literal}u); }}"
    );
    let code = host::compile(&source, s!("main"), s!("cs_5_1"))?;
    let params = [host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)];
    let root = host::root_signature_from_params(device, &params)?;
    let desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: ManuallyDrop::new(Some(root)),
        CS: D3D12_SHADER_BYTECODE {
            pShaderBytecode: code.as_ptr().cast(),
            BytecodeLength: code.len(),
        },
        ..Default::default()
    };
    // SAFETY: the signature and shader bytes live through creation.
    let result = unsafe { device.CreateComputePipelineState::<ID3D12PipelineState>(&desc) };
    drop(ManuallyDrop::into_inner(desc.pRootSignature));
    result.map(drop)
}

fn probe() -> &'static str {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    let (send, recv) = channel();
    let worker = std::thread::Builder::new().name("larp-cache-probe".into()).spawn(move || {
        let _ = send.send(compile_probe().is_ok());
    });
    if worker.is_err() {
        return "spawn failed";
    }
    // A driver call cannot be cancelled. The thread owns all its resources
    // and can safely finish after the startup hold has ended.
    match recv.recv_timeout(Duration::from_secs(15)) {
        Ok(true) => "compiled",
        Ok(false) => "compile failed",
        Err(RecvTimeoutError::Timeout) => "timed out",
        Err(RecvTimeoutError::Disconnected) => "thread exited",
    }
}

pub(crate) fn warm_at_startup() {
    let started = Instant::now();
    let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut views = find();
    let forced = needs_probe(&views);
    let mut status = "already mapped";
    if forced {
        drop(done);
        status = probe();
        done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        views = find();
    }
    done.retain(|view| views.contains(view));
    let fresh: Vec<_> = views.iter().filter(|v| !done.contains(v)).collect();
    let skipped = trim_views(&mut done, &fresh, false, take_out);
    let mapped = !needs_probe(&done);
    WARM_MAPPED.store(mapped, Ordering::Relaxed);
    tracing::info!(
        forced, status, views = views.len(), mapped_mb = last_mapped_mb(), warm_mapped = mapped,
        skipped, elapsed_ms = started.elapsed().as_millis(),
        "driver shader cache: startup warm-map"
    );
}

fn run(schedule: Schedule, mut adaptive: bool) {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_IDLE,
    };
    // SAFETY: sets the priority of this background maintenance worker to IDLE
    // so VirtualQuery / VirtualUnlock address-space walks never preempt title
    // or D3D12 threads on 6C/12T CPUs.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_IDLE);
    }
    let trim = schedule != Schedule::Report;
    let every = schedule.interval();
    let trial = adaptive && schedule == Schedule::Pressure;
    let step = Duration::from_millis(if trial { 500 } else { 1000 });
    let inspect = |look: Option<u32>, early: bool| {
        let t0 = Instant::now();
        let retrim = take_retrim(look);
        let mut done = DONE.lock().unwrap_or_else(|e| e.into_inner());
        let views = find();
        done.retain(|view| views.contains(view));
        let headroom = || crate::pipeline::avail_memory_headroom().map(|(c, p)| (c >> 20, p >> 20));
        let before_trim = (trial && early).then(headroom).flatten();
        let mapped_mb = last_mapped_mb();
        let fresh: Vec<_> = views.iter().filter(|v| !done.contains(v)).collect();
        // `resident()` issues hundreds of `K32QueryWorkingSetEx` syscalls across
        // gigabytes of DXCache mappings, holding the process working-set lock
        // for ~15-19 seconds per look. Only query working-set residency in
        // diagnostic `report` mode where no trimming occurs.
        let back: u64 = if !trim {
            done.iter().map(|v| resident(v.base, v.len)).sum()
        } else {
            0
        };
        let before: u64 = if !trim {
            fresh.iter().map(|v| resident(v.base, v.len)).sum()
        } else {
            0
        };
        let earlier = done.len();
        let mut skipped = if trim { trim_views(&mut done, &fresh, retrim, take_out) } else { 0 };
        // A fresh cache may first reach full size after the startup probe.
        // Only a successfully trimmed view in DONE can open the claim gate.
        if !needs_probe(&done) {
            WARM_MAPPED.store(true, Ordering::Relaxed);
        }
        if trial && early {
            // Only revisit the same mapping under continued physical pressure.
            // take_out revalidates each piece, including the mapped file name.
            let mut retried = 0;
            for view in &done[..earlier] {
                if !crate::pipeline::recovering_preloads()
                    || !physical_pressure(
                        crate::pipeline::avail_memory_headroom(),
                        crate::pipeline::drawn_preload_floor(),
                    )
                {
                    break;
                }
                retried += 1;
                skipped += take_out(view);
            }
            tracing::info!(
                look, retried, before_commit_physical_mb = ?before_trim,
                after_commit_physical_mb = ?headroom(), elapsed_ms = t0.elapsed().as_millis(),
                "driver shader cache: startup RAM pressure check finished"
            );
        }
        drop(done);
        if trial && (early || !fresh.is_empty()) {
            crate::pipeline::resample_drawn_preloads();
        }
        let mb = |b: u64| b >> 20;
        let Some(look) = look else {
            if retrim || !fresh.is_empty() {
                tracing::info!(
                    mapped_mb, new_views = fresh.len(), retrim, skipped, elapsed_ms = t0.elapsed().as_millis(),
                    "driver shader cache: checked views during pipeline creation"
                );
            }
            return;
        };
        tracing::info!(
            "driver shader cache (LARP_DRIVER_CACHE_TRIM), look {look} of {LOOKS}: {} views of {} MB mapped; new views {} \
             {}; pieces skipped as the range was no longer that view {} (must be 0); {} ms",
            views.len(),
            mapped_mb,
            fresh.len(),
            if trim {
                if fresh.is_empty() {
                    "already trimmed".to_owned()
                } else {
                    "trimmed from working set".to_owned()
                }
            } else {
                format!(
                    "with {} MB in the working set (report: left in); earlier views {} MB resident",
                    mb(before),
                    mb(back),
                )
            },
            skipped,
            t0.elapsed().as_millis(),
        );
    };
    let proactive = adaptive;
    let mut bursts = BurstTimer::default();
    for look in 1..=LOOKS {
        let mut sleep = |dt| {
            if proactive {
                bursts.wait(Some(Instant::now() + dt), || inspect(None, false));
            } else {
                std::thread::sleep(dt);
            }
        };
        let early = if adaptive {
            wait_for_pressure(every, step, &mut sleep, || {
                if !crate::pipeline::recovering_preloads() {
                    return false;
                }
                if trial {
                    physical_pressure(
                        crate::pipeline::avail_memory_headroom(),
                        crate::pipeline::drawn_preload_floor(),
                    )
                } else {
                    crate::pipeline::compile_budget(usize::MAX).1 == Some(crate::pipeline::MemoryLimit::Ram)
                }
            })
        } else {
            sleep(every);
            false
        };
        if early {
            tracing::info!(look, "driver shader cache: advancing check under sustained startup RAM pressure");
        }
        inspect(Some(look), early);
        adaptive &= schedule.keep_waiting(look, early);
        PRESSURE_CHECK.store(adaptive, Ordering::Relaxed);
    }
    if proactive {
        bursts.wait(None, || inspect(None, false));
    }
}

fn query(at: usize) -> Option<windows_sys::Win32::System::Memory::MEMORY_BASIC_INFORMATION> {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    (unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

fn mapped_path(at: usize) -> Option<String> {
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut name = [0u16; 1024];
    // SAFETY: queries a mapping in this process and writes at most name.len() words.
    let n = unsafe {
        K32GetMappedFileNameW(
            GetCurrentProcess(),
            at as *const _,
            name.as_mut_ptr(),
            name.len() as u32,
        )
    };
    (n > 0 && (n as usize) < name.len()).then(|| String::from_utf16_lossy(&name[..n as usize]))
}

/// Query the whole allocation containing `at`, even across protection changes.
/// Cache only the API address. The mapping can change between pieces.
fn allocation_info(at: usize) -> Option<WIN32_MEMORY_REGION_INFORMATION> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    use windows_sys::Win32::System::Memory::MemoryRegionInfo;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    type Query = unsafe extern "system" fn(*mut c_void, *const c_void, i32, *mut c_void, usize, *mut usize) -> i32;
    static API: std::sync::OnceLock<Option<Query>> = std::sync::OnceLock::new();
    let query = API.get_or_init(|| {
        if crate::host::on_wine() {
            return None;
        }
        // SAFETY: the memory API set resolves to an already loaded system
        // module. The signature matches QueryVirtualMemoryInformation.
        unsafe {
            let module = GetModuleHandleA(c"api-ms-win-core-memory-l1-1-4.dll".as_ptr().cast());
            if module.is_null() {
                return None;
            }
            let proc = GetProcAddress(module, c"QueryVirtualMemoryInformation".as_ptr().cast())?;
            Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, Query>(proc))
        }
    });
    let query = query.as_ref()?;

    let mut info = WIN32_MEMORY_REGION_INFORMATION::default();
    // SAFETY: the query inspects our own address space and fills the
    // supplied structure. The allocation can disappear between queries.
    let ok = unsafe {
        query(
            GetCurrentProcess(),
            at as *const _,
            MemoryRegionInfo,
            std::ptr::from_mut(&mut info).cast(),
            size_of_val(&info),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(info)
}

fn allocation_end(base: usize, from: usize) -> Option<usize> {
    let info = allocation_info(base)?;
    let end = base.checked_add(info.RegionSize)?;
    (info.AllocationBase as usize == base && end >= from && end.is_multiple_of(PAGE)).then_some(end)
}

/// Skip the allocation in one query where possible, falling back to
/// galloping and binary search with `VirtualQuery` from `from`.
/// Avoids walking tens of thousands of 4KB/64KB sub-regions inside fragmented
/// `MEM_PRIVATE` game arenas or 16 GB DXCache `MEM_MAPPED` views (cut `find()`
/// from ~80,000 ms / 35% kernel CPU down to <50 ms).
fn skip_allocation(alloc_base: usize, from: usize) -> usize {
    allocation_end(alloc_base, from).unwrap_or_else(|| walk_allocation(alloc_base, from))
}

fn walk_allocation(alloc_base: usize, from: usize) -> usize {
    let mut lo = from;
    let mut step = 64usize << 10; // start at 64 KiB
    let mut hi: Option<usize> = None;
    while let Some(probe) = lo.checked_add(step) {
        if let Some(m) = query(probe)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            step = step.saturating_mul(2).min(1usize << 30);
        } else {
            hi = Some(probe);
            break;
        }
    }
    let Some(mut hi) = hi else {
        return lo;
    };
    while lo < hi {
        let mid = lo + ((hi - lo) / 2);
        let aligned = mid & !(PAGE - 1);
        if aligned <= lo {
            if let Some(m) = query(lo)
                && m.AllocationBase as usize == alloc_base
            {
                lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
            }
            break;
        }
        if let Some(m) = query(aligned)
            && m.AllocationBase as usize == alloc_base
        {
            lo = (m.BaseAddress as usize).saturating_add(m.RegionSize);
        } else {
            hi = aligned;
        }
    }
    lo
}

// memoryapi.h: MappedDataFile is the second bit, independent of other attributes.
const MAPPED_DATA_FILE: u32 = 1 << 1;

/// At an allocation boundary the region query gives us its complete extent
/// without first walking the page table of a potentially multi-GiB region.
/// A hole, an interior address after a concurrent remap, or unavailable
/// metadata goes through the original VirtualQuery walk.
fn allocation_span(at: usize, info: &WIN32_MEMORY_REGION_INFORMATION) -> Option<(usize, bool)> {
    let end = at.checked_add(info.RegionSize)?;
    if at == 0 || info.AllocationBase as usize != at || end <= at || !end.is_multiple_of(PAGE) {
        return None;
    }
    // SAFETY: the query initializes this union. All bit patterns are valid u32s.
    let flags = unsafe { info.Anonymous.Flags };
    Some((end, flags & MAPPED_DATA_FILE != 0))
}

fn scan_region(at: usize) -> Option<(usize, bool)> {
    use windows_sys::Win32::System::Memory::MEM_MAPPED;
    if let Some(span) = allocation_info(at).and_then(|info| allocation_span(at, &info)) {
        return Some(span);
    }
    let m = query(at)?;
    let base = m.BaseAddress as usize;
    let alloc = m.AllocationBase as usize;
    let next = base.checked_add(m.RegionSize)?;
    if alloc == 0 {
        return Some((next, false));
    }
    if m.Type == MEM_MAPPED && alloc == base && base == at {
        let len = view_len(base);
        return if len == 0 { Some((next, false)) } else { Some((base.checked_add(len)?, true)) };
    }
    Some((skip_allocation(alloc, next), false))
}

/// The views of the driver's shader cache in the process.
fn find() -> Vec<CacheView> {
    const MIN_CACHE_REGION: usize = 4 << 20;
    let mut views = Vec::new();
    let mut at = 0usize;
    let mut steps = 0u32;
    while let Some((end, file)) = scan_region(at) {
        if end <= at {
            break;
        }
        let len = end - at;
        if file && len >= MIN_CACHE_REGION
            && let Some(path) = mapped_path(at).filter(|p| is_driver_cache(p))
        {
            views.push(CacheView { base: at, len, path });
        }
        at = end;
        steps = steps.wrapping_add(1);
        if steps.is_multiple_of(128) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let mapped: u64 = views.iter().map(|v| v.len as u64).sum();
    LAST_MAPPED_MB.store(mapped >> 20, Ordering::Relaxed);
    views
}

/// The length of the view at `base`: its regions while they share it as
/// their allocation base (O(log N) via [`skip_allocation`]).
fn view_len(base: usize) -> usize {
    let Some(m) = query(base) else {
        return 0;
    };
    if m.AllocationBase as usize != base {
        return 0;
    }
    let end = skip_allocation(base, (m.BaseAddress as usize).saturating_add(m.RegionSize));
    end.saturating_sub(base)
}

/// A single allocation snapshot must cover both endpoints of `[at, last]`.
fn covers_piece(
    view: &CacheView,
    at: usize,
    last: usize,
    info: &WIN32_MEMORY_REGION_INFORMATION,
) -> bool {
    // SAFETY: the query initialized the union; all bit patterns are valid u32s.
    let flags = unsafe { info.Anonymous.Flags };
    flags & MAPPED_DATA_FILE != 0
        && info.AllocationBase as usize == view.base
        && info.RegionSize == view.len
        && view.base <= at
        && at <= last
        && view
            .base
            .checked_add(info.RegionSize)
            .is_some_and(|end| last < end)
}

fn still_view(view: &CacheView, at: usize, last: usize) -> bool {
    // VirtualQuery can scan the whole remaining run of identical pages
    // at each endpoint, repeatedly walking the tail of a multi-GiB view.
    if let Some(info) = allocation_info(at) {
        return covers_piece(view, at, last, &info);
    }
    // Wine, older Windows, or a failed query. Never retry a known mismatch.
    [at, last].into_iter().all(|addr| {
        query(addr).is_some_and(|m| {
            m.Type == windows_sys::Win32::System::Memory::MEM_MAPPED
                && m.AllocationBase as usize == view.base
        })
    })
}

/// Bytes of `[base, base + len)` in the working set, by `QueryWorkingSetEx`
/// a piece at a time with a 1 ms pause between.
fn resident(base: usize, len: usize) -> u64 {
    use windows_sys::Win32::System::ProcessStatus::K32QueryWorkingSetEx;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut q: Vec<[usize; 2]> = Vec::with_capacity(PIECE / PAGE);
    let mut pages = 0u64;
    let mut at = base;
    while at < base + len {
        let n = PIECE.min(base + len - at);
        q.clear();
        q.extend((0..n / PAGE).map(|i| [at + i * PAGE, 0]));
        // SAFETY: our own process; `q` holds that many entries of two words
        // (address, attributes), as the call's structure is laid out.
        if unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                q.as_mut_ptr().cast(),
                size_of_val(&q[..]) as u32,
            )
        } != 0
        {
            pages += q.iter().filter(|e| e[1] & 1 != 0).count() as u64;
        }
        at += n;
        std::thread::sleep(Duration::from_millis(1));
    }
    pages * PAGE as u64
}

/// Takes `[base, base + len)` out of the working set, [`PIECE`] bytes at a
/// time with 2 ms between, each piece only while the range is still that
/// view. Returns the pieces skipped (must be 0).
fn take_out(view: &CacheView) -> u64 {
    use windows_sys::Win32::System::Memory::VirtualUnlock;
    let mut at = view.base;
    let Some(end) = view.base.checked_add(view.len) else {
        return view.len.div_ceil(PIECE) as u64;
    };
    let mut skipped = 0;
    while at < end {
        let n = PIECE.min(end - at);
        if !still_view(view, at, at + n - 1)
            || mapped_path(at).as_deref() != Some(view.path.as_str())
        {
            skipped += (end - at).div_ceil(PIECE) as u64;
            break;
        }
        // SAFETY: a view of the process's own, checked just above; on memory
        // that is not locked the call fails with ERROR_NOT_LOCKED and has
        // taken the pages out of the working set.
        unsafe { VirtualUnlock(at as *const _, n) };
        at += n;
        std::thread::sleep(Duration::from_millis(2));
    }
    skipped
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache_view(len: usize) -> CacheView {
        CacheView { base: PAGE, len, path: String::new() }
    }

    #[test]
    fn needs_probe() {
        let small = cache_view(16 << 20);
        assert!(super::needs_probe(&[]));
        assert!(super::needs_probe(std::slice::from_ref(&small)));
        assert!(super::needs_probe(&[small.clone(), cache_view((1 << 30) - PAGE)]));
        assert!(!super::needs_probe(&[small, cache_view(1 << 30)]));
        assert!(!super::needs_probe(&[cache_view((1 << 30) + PAGE)]));
    }

    #[test]
    fn burst_timer_retrims_on_long_wait() {
        let mut timer = BurstTimer::default();
        let start = Instant::now();
        let mut done = vec![cache_view(1 << 30)];
        let fresh = cache_view(16 << 20);
        let mut seen = Vec::new();
        assert!(!request_retrim(true));
        assert!(!PENDING.load(Ordering::Acquire));
        assert!(!RETRIM.load(Ordering::Relaxed));
        assert!(request_retrim(false));
        assert_eq!(timer.delay(start, PENDING.load(Ordering::Acquire)), Some(BurstTimer::DEBOUNCE));
        assert!(!take_retrim(Some(1)), "a scheduled look must leave the request pending");
        let first = start + BurstTimer::DEBOUNCE;
        assert_eq!(timer.delay(first, PENDING.swap(false, Ordering::Acquire)), Some(Duration::ZERO));
        trim_views(&mut done, &[&fresh], take_retrim(None), |v| {
            seen.push(v.len);
            0
        });
        assert_eq!(seen, [16 << 20, 1 << 30]);
        assert_eq!(done.len(), 2);
        timer.completed(first);
        assert!(request_check(&PENDING, false));
        assert_eq!(timer.delay(first, PENDING.load(Ordering::Acquire)), Some(BurstTimer::COOLDOWN));
        let next = first + BurstTimer::COOLDOWN;
        assert_eq!(timer.delay(next, PENDING.swap(false, Ordering::Acquire)), Some(Duration::ZERO));
        trim_views(&mut done, &[], take_retrim(None), |_| panic!("ordinary pass"));
    }

    #[test]
    fn uncached_completions_wake_once_per_gameplay_burst() {
        let pending = AtomicBool::new(false);
        assert!(!request_check(&pending, true));
        assert!(!pending.load(Ordering::Relaxed));
        assert!(request_check(&pending, false));
        for _ in 0..100 {
            assert!(!request_check(&pending, false));
        }
        // The worker clears the request before it scans, so a completion
        // during a slow scan can still request another pass.
        pending.store(false, Ordering::Relaxed);
        assert!(request_check(&pending, false));
    }

    #[test]
    fn uncached_bursts_have_a_fixed_deadline_and_a_trailing_check() {
        let mut timer = BurstTimer::default();
        let start = Instant::now();
        let first = start + BurstTimer::DEBOUNCE;
        assert_eq!(timer.delay(start, false), None);
        assert_eq!(timer.delay(start, true), Some(BurstTimer::DEBOUNCE));
        // A pressure sample or scheduled look may interrupt the debounce.
        let midway = start + BurstTimer::DEBOUNCE / 2;
        assert_eq!(timer.delay(midway, true), Some(first - midway));
        assert_eq!(timer.delay(first, true), Some(Duration::ZERO));
        let finish = first + Duration::from_secs(1);
        timer.completed(finish);
        assert_eq!(timer.delay(finish, true), Some(BurstTimer::COOLDOWN));
        let next = finish + BurstTimer::COOLDOWN;
        assert_eq!(timer.delay(next, true), Some(Duration::ZERO));
        timer.completed(next);
        assert_eq!(timer.delay(next, false), None);
        assert_eq!(timer.delay(next + Duration::from_secs(600), true), Some(BurstTimer::DEBOUNCE));
    }

    #[test]
    fn early_check_preserves_explicit_schedules_and_non_native_paths() {
        assert_eq!(Schedule::parse(None), Some(Schedule::Automatic));
        assert_eq!(Schedule::parse(Some(" 1 ")), Some(Schedule::Automatic));
        for schedule in [Schedule::Automatic, Schedule::Pressure] {
            assert!(schedule.adaptive(true));
            assert!(!schedule.adaptive(false));
        }
        assert!(!Schedule::Automatic.keep_waiting(1, false));
        for (value, secs) in [("report", 60), ("60", 60), ("8", 8), ("2", 2)] {
            let schedule = Schedule::parse(Some(value)).unwrap();
            assert!(!schedule.adaptive(true));
            assert_eq!(schedule.interval(), Duration::from_secs(secs));
            assert_eq!(schedule == Schedule::Report, value == "report");
        }
        for value in ["0", "off", "", "invalid"] {
            assert_eq!(Schedule::parse(Some(value)), None);
        }
    }

    #[test]
    fn pressure_trial_can_accelerate_the_third_look_once_after_a_late_mapping() {
        let schedule = Schedule::parse(Some("pressure")).unwrap();
        assert_eq!(schedule, Schedule::Pressure);
        assert!(schedule.keep_waiting(1, false)); // No views yet.
        assert!(schedule.keep_waiting(2, false)); // First sight of the mapping.
        let floor = Some(2048);
        let mut elapsed = Duration::ZERO;
        let mut samples = [(30945, 10069), (33002, 1646), (32897, 1554)].into_iter();
        assert!(wait_for_pressure(
            schedule.interval(),
            Duration::from_millis(500),
            |dt| elapsed += dt,
            || physical_pressure(samples.next(), floor),
        ));
        assert_eq!(elapsed, Duration::from_millis(1500));
        assert!(!schedule.keep_waiting(3, true));
        assert!(!schedule.keep_waiting(LOOKS, false));
        assert!(!physical_pressure(None, floor));
        assert!(!physical_pressure(Some((4096, 1024)), None));
        assert!(!physical_pressure(Some((1024, 4096)), floor));
        assert!(!physical_pressure(Some((1800, 1500)), floor));
        assert!(!physical_pressure(Some((2048, 2048)), floor));
        assert!(physical_pressure(Some((2048, 2047)), floor));
    }

    #[test]
    fn first_check_advances_only_on_consecutive_physical_pressure() {
        use crate::pipeline::MemoryLimit::{Commit, Ram};
        let run = |samples: &[Option<crate::pipeline::MemoryLimit>]| {
            let mut samples = samples.iter().copied();
            let mut elapsed = Duration::ZERO;
            let early = wait_for_pressure(
                Schedule::Automatic.interval(),
                Duration::from_secs(1),
                |dt| elapsed += dt,
                || samples.next().flatten() == Some(Ram),
            );
            (early, elapsed.as_secs())
        };
        assert_eq!(run(&[]), (false, 60));
        assert_eq!(run(&[Some(Ram), None, Some(Ram)]), (false, 60));
        assert_eq!(run(&[Some(Commit), Some(Commit), Some(Ram)]), (false, 60));
        assert_eq!(run(&[None, Some(Ram), Some(Ram)]), (true, 3));
        assert_eq!(run(&[Some(Ram), Some(Commit), Some(Ram), Some(Ram)]), (true, 4));
    }

    #[test]
    fn skips_a_partly_committed_reservation_without_crossing_its_end() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
        };

        let size = 32 * PAGE;
        // SAFETY: reserve private pages and commit only the first one.
        let ptr = unsafe { VirtualAlloc(std::ptr::null_mut(), size, MEM_RESERVE, PAGE_READWRITE) };
        assert!(!ptr.is_null());
        let base = ptr as usize;
        // SAFETY: the first page lies in our reservation.
        let committed = unsafe { VirtualAlloc(ptr, PAGE, MEM_COMMIT, PAGE_READWRITE) };
        let from = base + PAGE;
        let direct = allocation_end(base, from);
        let walked = walk_allocation(base, from);
        let skipped = skip_allocation(base, from);
        let scanned = scan_region(base);
        let interior = allocation_end(from, from + PAGE);
        let too_short = allocation_end(base, base + size + PAGE);
        let private = CacheView {
            base,
            len: size,
            path: String::new(),
        };
        let mistaken_for_file = still_view(&private, from, base + size - 1);
        // SAFETY: release the whole reservation by its original base.
        unsafe { VirtualFree(ptr, 0, MEM_RELEASE) };
        assert_eq!(committed, ptr);
        assert_eq!(walked, base + size);
        assert_eq!(skipped, walked);
        assert_eq!(scanned, Some((walked, false)));
        assert!(direct.is_none_or(|end| end == walked));
        assert_eq!(interior, None);
        assert_eq!(too_short, None);
        assert!(!mistaken_for_file);
    }

    #[cfg(windows)]
    #[test]
    fn interior_query_recognizes_a_real_read_only_data_view() {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY, UnmapViewOfFile,
        };

        // A separate data view of the first four pages of this test binary.
        // Do not trim it or inspect any caller-owned cache.
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let len = PAGE * 4;
        // SAFETY: the file stays open through creation, and the mapped view
        // holds a reference to the mapping after the handle is closed.
        let mapped = unsafe {
            let handle = CreateFileMappingW(
                file.as_raw_handle(), std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null(),
            );
            assert!(!handle.is_null());
            let mapped = MapViewOfFile(handle, FILE_MAP_READ, 0, 0, len);
            CloseHandle(handle);
            mapped
        };
        let base = mapped.Value as usize;
        assert_ne!(base, 0);
        let view = CacheView { base, len, path: String::new() };
        let at = base + PAGE;
        let last = base + len - 1;
        let info = allocation_info(at);
        let span = scan_region(base);
        let valid = still_view(&view, at, last);
        // SAFETY: the test owns this view and no longer queries it.
        unsafe { UnmapViewOfFile(mapped) };
        assert!(valid);
        assert_eq!(span, Some((base + len, true)));
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
        // SAFETY: look up a symbol in an already loaded system module.
        let supported = unsafe {
            let module = GetModuleHandleA(c"api-ms-win-core-memory-l1-1-4.dll".as_ptr().cast());
            !module.is_null()
                && GetProcAddress(module, c"QueryVirtualMemoryInformation".as_ptr().cast()).is_some()
        };
        if supported && !crate::host::on_wine() {
            assert!(info.is_some(), "native query rejected the test file mapping");
        }
        if let Some(info) = info {
            assert!(covers_piece(&view, at, last, &info));
        }
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn checks_both_endpoints_and_identity_of_large_file_views() {
        // Synthetic metadata only. No large mapping or working-set changes.
        let base = 1usize << 36;
        let len = 16usize << 30;
        let end = base + len;
        let view = CacheView {
            base,
            len,
            path: String::new(),
        };
        let mut info = WIN32_MEMORY_REGION_INFORMATION {
            AllocationBase: base as *mut _,
            RegionSize: len,
            ..Default::default()
        };
        info.Anonymous.Flags = 0b10; // MappedDataFile
        assert!(covers_piece(&view, base, end - 1, &info));
        info.Anonymous.Flags = 0b10000010; // Also carries an unrelated attribute.
        assert_eq!(allocation_span(base, &info), Some((end, true)));
        assert_eq!(allocation_span(base + PAGE, &info), None);
        let mut fake = info;
        fake.RegionSize = 0;
        assert_eq!(allocation_span(base, &fake), None);
        fake.RegionSize = usize::MAX;
        assert_eq!(allocation_span(base, &fake), None);
        fake.RegionSize = len;
        fake.Anonymous.Flags = 1;
        assert_eq!(allocation_span(base, &fake), Some((end, false)));
        assert_eq!(len / PIECE, 256);
        for at in (base..end).step_by(PIECE) {
            assert!(covers_piece(&view, at, at + PIECE - 1, &info));
        }
        assert!(covers_piece(&view, end - PAGE, end - 1, &info));
        assert!(!covers_piece(&view, base - PAGE, base, &info));
        assert!(!covers_piece(&view, end - PAGE, end, &info));
        assert!(!covers_piece(&view, end, end - 1, &info));

        // Even if the current piece still fits, a replacement is not this view.
        let at = base + PIECE;
        let last = at + PIECE - 1;
        info.AllocationBase = (base + PAGE) as *mut _;
        assert!(!covers_piece(&view, at, last, &info));
        info.AllocationBase = base as *mut _;
        for size in [len - PAGE, len + PAGE] {
            info.RegionSize = size;
            assert!(!covers_piece(&view, at, last, &info));
        }
        info.RegionSize = len;
        // Unknown, private, image, pagefile and physical mappings.
        for flags in [0, 1, 4, 8, 16] {
            info.Anonymous.Flags = flags;
            assert!(!covers_piece(&view, at, last, &info));
        }
    }

    #[test]
    fn skips_all_pieces_if_the_view_end_overflows() {
        let view = CacheView {
            base: usize::MAX - PAGE + 1,
            len: PIECE + PAGE,
            path: String::new(),
        };
        assert_eq!(take_out(&view), 2);
    }

    #[test]
    fn names_the_driver_cache() {
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\408da91c99a368bd.nvph"
        ));
        assert!(is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DxCache\0002a91c.nvph"
        ));
        assert!(!is_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\D3DSCache\31ef\a.dxcache-shm"
        ));
    }

    #[test]
    fn names_a_relocated_driver_cache() {
        let dir = cache_prefix(r"\Device\HarddiskVolume7\Shaders\DXCache").unwrap();
        assert_eq!(dir, r"\device\harddiskvolume7\shaders\dxcache\");
        let dir = Some(dir.as_str());
        assert!(in_driver_cache(r"\Device\HarddiskVolume7\Shaders\DXCache\408da91c.nvph", dir));
        assert!(in_driver_cache(
            r"\Device\HarddiskVolume3\Users\x\AppData\Local\NVIDIA\DXCache\a.nvph",
            dir
        ));
        assert!(!in_driver_cache(r"\Device\HarddiskVolume7\Shaders\DXCache2\a.nvph", dir));
        assert!(!in_driver_cache(r"\Device\HarddiskVolume7\Shaders\other.bin", dir));
        assert!(!in_driver_cache(r"\Device\HarddiskVolume7\Shaders\DXCache\a.nvph", None));
    }

    #[test]
    fn refuses_a_volume_root_as_the_cache_folder() {
        assert_eq!(cache_prefix(r"\Device\HarddiskVolume7\"), None);
        assert_eq!(cache_prefix(r"\Device\HarddiskVolume7"), None);
        assert_eq!(cache_prefix(r"C:\Shaders\DXCache"), None);
        assert_eq!(
            cache_prefix(r"\Device\HarddiskVolume7\DXCache\").as_deref(),
            Some(r"\device\harddiskvolume7\dxcache\")
        );
    }

    #[test]
    fn resolves_a_real_folder_through_a_junction() {
        // Removes the junction itself first (never the target's contents through
        // it), then the temp tree, even when an assert below fails.
        struct Cleanup {
            base: std::path::PathBuf,
            link: std::path::PathBuf,
        }
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir(&self.link);
                let _ = std::fs::remove_dir_all(&self.base);
            }
        }
        let base = std::env::temp_dir().join(format!("larp-dxcache-{}", std::process::id()));
        let target = base.join("Target").join("DXCache");
        let link = base.join("Link");
        let _cleanup = Cleanup { base: base.clone(), link: link.clone() };
        std::fs::create_dir_all(&target).unwrap();
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .expect("cmd /C mklink /J could not be started");
        // A junction needs no admin rights; failing here means the test checked nothing.
        assert!(
            made.status.success(),
            "mklink /J failed ({}): {}{}",
            made.status,
            String::from_utf8_lossy(&made.stdout),
            String::from_utf8_lossy(&made.stderr)
        );
        let via_link = final_nt_path(&link).unwrap();
        assert_eq!(via_link, final_nt_path(&target).unwrap());
        assert!(via_link.ends_with("\\target\\dxcache\\"), "{via_link}");
        assert_eq!(final_nt_path(&base.join("missing")), None);
    }
}
