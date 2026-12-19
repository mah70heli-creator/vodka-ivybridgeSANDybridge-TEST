//! The performance advisor: what limits the frame rate now in F9 and F10, and
//! alerts in the middle of the top of the picture for problems the player
//! can fix: the card's memory full, the PC's memory (RAM and pagefile) or
//! the shared GPU memory nearly gone, and a large pipeline backlog in the
//! world.
//!
//! Adapted conceptually from TrustNo1/Darner at revision `04007a3`,
//! `crates/darner-gpu/src/overlay/display.rs` (GPL-3.0-or-later): naming
//! the frame's limiter from the GPU's busy share, the frame cap and memory
//! pressure, with the setting that helps. Rewritten for VODKA's overlay
//! and figures; this file is distributed under GPL-3.0-or-later like the
//! rest of VODKA.
//!
//! Cost: a present adds one relaxed counter ([`frame`], by
//! `super::perf::frame`). A worker thread, started from the frame line's
//! once-a-second call (`super::perf::second`), samples every [`TICK`]
//! while frames are presented: the system's memory figures and the
//! layer's own atomics, never on the recording threads. Healthy with
//! `perf_alerts = auto` (the default) nothing is shown, so the present
//! still reads one flag. An alert shows only after its problem lasted
//! [`SUSTAIN`] ([`SHADERS_SUSTAIN`] for pending pipelines) and clears
//! after [`RECOVER`] without it, so a single slow sample never pops
//! anything up. While it clears it keeps saying what raised it. After
//! clearing, only that kind of alert waits out [`COOLDOWN`] before it
//! can start building up again. The limiter remains live.
//!
//! Full memory and a pipeline backlog count as problems only when they hurt: a
//! card nearly full or a few pipelines queued while the frames keep to
//! the cap (or to [`UNCAPPED_IMPAIRED`] without one) raise nothing, and
//! the limiter still shows the cap. Only the card past its budget (Windows
//! moving the rest into shared GPU memory), the layer's streaming
//! pressure past its target, low RAM and pagefile, or a flood of
//! pipelines are problems whatever the frame rate. Ordinary CPU-bound,
//! GPU-bound or capped frames never raise an alert.
//!
//! [`DISMISS_KEY`] (`larp_hle`'s gameinput) dismisses the alerts for the
//! rest of the session, or with `perf_alerts = always` hides and shows the
//! top bar ([`hotkey`]).

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use larp_overlay::{KeyHint, Limiter, Notice};

use crate::console::Console;

const VRAM_MODEL: &str = include_str!("../../../../launcher/src/vram-model.json");
#[path = "../vram.rs"]
pub(crate) mod vram;

/// The key that dismisses an alert, as its text says. F8 is taken by the
/// vehicle auto-center cycle (`larp_hle` mnk) and, in diagnostics builds,
/// by the pass recorder; F5, F6, F7, F9 and F10 are VODKA's too.
pub const DISMISS_KEY: &str = "F11";

/// How often the worker samples and decides.
pub const TICK: Duration = Duration::from_millis(500);
/// A memory problem lasts this long before its alert shows.
pub const SUSTAIN: Duration = Duration::from_secs(5);
/// A large pipeline backlog lasts this long before its alert shows.
pub const SHADERS_SUSTAIN: Duration = Duration::from_secs(3);
/// An alert clears after its problem is gone this long.
pub const RECOVER: Duration = Duration::from_secs(3);
/// Time after recovery before the same problem can start sustaining again.
pub const COOLDOWN: Duration = Duration::from_secs(180);

/// Streaming pressure (`crate::cardmem::pressure_level`) from which the
/// card's memory is full: past the layer's target, distant textures thinned.
const VRAM_FULL_LEVEL: u32 = 2;
/// The card's memory in use, as a share of its DXGI budget, that is nearly
/// full: a problem while the frame rate suffers ([`impaired`]).
const VRAM_NEAR_SHARE: f64 = 0.98;
/// With streaming pressure already rising, warn sooner if frames suffer.
const VRAM_PRESSURE_SHARE: f64 = 0.95;
/// RAM and pagefile left (commit headroom) under which memory is low.
const LOW_COMMIT: u64 = 2 << 30;
/// The shared GPU memory in use, as a share of its budget, that is full.
const SHARED_FULL_SHARE: f64 = 0.90;
/// Pipelines queued that are the limiter while the frame rate suffers.
const SOME_COMPILE: u64 = 4;
/// Pipelines queued that are the limiter, and an alert's problem while the
/// frame rate suffers.
const HEAVY_COMPILE: u64 = 10;
/// Pipelines queued that are an alert's problem whatever the frame rate.
const FLOOD_COMPILE: u64 = 20;
/// The GPU's busy share (percent) from which it is the limit.
const GPU_BOUND_BUSY: f32 = 85.0;
/// The share of the frame cap that confirms the cap is the limit.
const CAP_SHARE: f32 = 0.95;
/// The share of the frame cap under which capped frames suffer.
const CAP_IMPAIRED: f32 = 0.90;
/// Frames a second under which frames without a cap suffer.
pub const UNCAPPED_IMPAIRED: f32 = 45.0;
/// The highest cap F10's `Frame rate limit` offers (`larp_game` settings'
/// `frame_rate` choices): at it, raising the cap is no advice.
pub const HIGHEST_CAP: u32 = 120;

/// `perf_alerts`: when the advisor shows anything outside F9 and F10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Alerts for fixable problems only, after they last (the default).
    Auto = 0,
    /// The limiter bar at all times, alerts in its place when they hold.
    Always = 1,
    /// Nothing outside F9 and F10.
    Off = 2,
}

impl Mode {
    /// The mode for the `perf_alerts` setting's value (`larp_game`
    /// settings: `off` 0, `auto` 1, `always` 2; `None` its default).
    pub fn from_setting(value: Option<f64>) -> Mode {
        match value {
            Some(0.0) => Mode::Off,
            Some(2.0) => Mode::Always,
            _ => Mode::Auto,
        }
    }

    fn from_u8(v: u8) -> Mode {
        match v {
            1 => Mode::Always,
            2 => Mode::Off,
            _ => Mode::Auto,
        }
    }
}

static MODE: AtomicU8 = AtomicU8::new(Mode::Auto as u8);

/// Sets `perf_alerts`; it takes effect at the worker's next sample.
pub fn set_mode(mode: Mode) {
    MODE.store(mode as u8, Ordering::Relaxed);
}

/// `perf_alerts` as it stands.
pub fn mode() -> Mode {
    Mode::from_u8(MODE.load(Ordering::Relaxed))
}

/// The title's frame cap in frames a second; 0 none known.
static FRAME_CAP: AtomicU32 = AtomicU32::new(0);

/// The frame cap the title runs at (`frame_rate`, the layer's or the
/// title's own); `None` or 0 for none.
pub fn note_frame_cap(fps: Option<u32>) {
    FRAME_CAP.store(fps.unwrap_or(0), Ordering::Relaxed);
}

/// The title's frames that reached the host's present.
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// One of the title's frames reached the host's present.
#[inline]
pub(crate) fn frame() {
    FRAMES.fetch_add(1, Ordering::Relaxed);
}

/// A memory segment group's use and DXGI budget, bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    pub used: u64,
    pub budget: u64,
}

impl Usage {
    fn figure(self) -> String {
        format!("{:.1} of {:.1} GB", gb(self.used), gb(self.budget))
    }

    fn from_group([budget, used]: [u64; 2]) -> Option<Self> {
        (budget != 0).then_some(Self { budget, used })
    }

    fn observed_fit(self) -> &'static str {
        if self.used >= self.budget {
            "over"
        } else if self.budget - self.used <= (vram::model().margin((self.budget >> 20) as i64) as u64) << 20 {
            "tight"
        } else {
            "fits"
        }
    }

    fn share_at_least(self, share: f64) -> bool {
        self.used as f64 >= self.budget as f64 * share
    }
}

/// What one sample saw.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AdvisorSample {
    /// The title's frames a second since the last sample.
    pub fps: Option<f32>,
    /// The GPU's busy share of the last second, percent.
    pub gpu_busy: Option<f32>,
    /// The card's own memory; `None` when DXGI did not say (or said no
    /// budget).
    pub vram: Option<Usage>,
    /// The PC's memory shared with the card; `None` likewise.
    pub shared: Option<Usage>,
    /// `crate::cardmem::pressure_level`.
    pub pressure_level: u32,
    /// What the system could still commit (RAM + pagefile), bytes.
    pub commit_left: Option<u64>,
    /// Pipelines being made and queued.
    pub compiling: u64,
    /// The startup hold is on (its own progress bar shows).
    pub startup: bool,
    /// The frame cap, frames a second.
    pub cap: Option<u32>,
    pub neural_rendering: bool,
    pub ray_reconstruction: bool,
    pub frame_generation: bool,
    pub upscaling: bool,
}

/// Whether the frame rate suffers: under 90% of the cap, or without one
/// under [`UNCAPPED_IMPAIRED`]. Not known is not.
fn impaired(s: &AdvisorSample) -> bool {
    let Some(fps) = s.fps else {
        return false;
    };
    match s.cap {
        Some(cap) => fps < cap as f32 * CAP_IMPAIRED,
        None => fps < UNCAPPED_IMPAIRED,
    }
}

/// The card's memory full whatever the frame rate: the layer's streaming
/// past its target, or the card past its budget, which Windows makes up
/// for by moving the rest into shared GPU memory.
fn vram_spills(s: &AdvisorSample) -> bool {
    s.pressure_level >= VRAM_FULL_LEVEL || s.vram.is_some_and(|v| v.used > v.budget)
}

fn vram_full(s: &AdvisorSample) -> bool {
    vram_spills(s)
        || (impaired(s)
            && s.vram.is_some_and(|v| {
                v.share_at_least(VRAM_NEAR_SHARE)
                    || (s.pressure_level >= 1 && v.share_at_least(VRAM_PRESSURE_SHARE))
            }))
}

fn low_commit(s: &AdvisorSample) -> Option<u64> {
    s.commit_left.filter(|&left| left < LOW_COMMIT)
}

fn shared_full(s: &AdvisorSample) -> Option<Usage> {
    s.shared.filter(|u| u.share_at_least(SHARED_FULL_SHARE))
}

/// Pipelines enough to be the limiter.
fn compiling(s: &AdvisorSample) -> bool {
    s.compiling >= HEAVY_COMPILE || (s.compiling >= SOME_COMPILE && impaired(s))
}

/// What the GPU-bound fix names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuFix {
    /// Neural Rendering is on: it costs most.
    NeuralRendering,
    /// Frame generation is off: it multiplies what is shown.
    FrameGeneration,
    EnableUpscaling,
    UpscalingMode,
}

/// Which settings can free VRAM in the current configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VramFix {
    NeuralRendering,
    RayReconstruction,
    EnableUpscaling,
    TextureDetail,
}

impl VramFix {
    fn advice(self) -> &'static str {
        match self {
            Self::NeuralRendering => "Turn off Neural Rendering or lower the texture quality",
            Self::RayReconstruction => "Turn off Ray Reconstruction or lower the texture quality",
            Self::EnableUpscaling => "Turn on upscaling or lower the texture quality",
            Self::TextureDetail => "Lower the texture quality or upscaling mode",
        }
    }
}

fn vram_fix(s: &AdvisorSample) -> VramFix {
    if !s.upscaling {
        VramFix::EnableUpscaling
    } else if s.neural_rendering {
        VramFix::NeuralRendering
    } else if s.ray_reconstruction {
        VramFix::RayReconstruction
    } else {
        VramFix::TextureDetail
    }
}

/// What limits the frame rate now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Diagnosis {
    /// No GPU figures yet.
    Measuring,
    /// `usage`: `None` when DXGI did not say (streaming pressure did).
    VramFull { usage: Option<Usage>, fix: VramFix },
    /// `left`: commit headroom, or with `shared` the shared GPU memory left.
    LowMemory { left: u64, shared: bool },
    CompilingShaders { left: u64 },
    FrameCap { cap: u32 },
    GpuBound { busy: f32, fix: GpuFix },
    CpuBound { busy: f32, frame_generation: bool, upscaling: bool },
}

/// Classifies `s`: the card's memory, then the PC's, then pending pipelines,
/// the frame cap, and last which of the GPU and the CPU the frames wait on.
pub fn diagnose(s: &AdvisorSample) -> Diagnosis {
    if vram_full(s) {
        return Diagnosis::VramFull { usage: s.vram, fix: vram_fix(s) };
    }
    if let Some(left) = low_commit(s) {
        return Diagnosis::LowMemory { left, shared: false };
    }
    if let Some(u) = shared_full(s) {
        return Diagnosis::LowMemory { left: u.budget.saturating_sub(u.used), shared: true };
    }
    if compiling(s) {
        return Diagnosis::CompilingShaders { left: s.compiling };
    }
    if let (Some(cap), Some(fps)) = (s.cap.filter(|&c| c > 0), s.fps)
        && fps >= cap as f32 * CAP_SHARE
    {
        return Diagnosis::FrameCap { cap };
    }
    let Some(busy) = s.gpu_busy.filter(|b| b.is_finite()) else {
        return Diagnosis::Measuring;
    };
    if busy >= GPU_BOUND_BUSY {
        let fix = if !s.upscaling {
            GpuFix::EnableUpscaling
        } else if s.neural_rendering {
            GpuFix::NeuralRendering
        } else if !s.frame_generation {
            GpuFix::FrameGeneration
        } else {
            GpuFix::UpscalingMode
        };
        Diagnosis::GpuBound { busy, fix }
    } else {
        Diagnosis::CpuBound { busy, frame_generation: s.frame_generation, upscaling: s.upscaling }
    }
}

/// The advisor counts whole game frames every half second. Even 19 frames
/// in 501 ms fall just below 95% of a 40 FPS cap. Allow one healthy dip
/// after a confirmed cap, without carrying that grace into the next tick.
fn live_diagnosis(s: &AdvisorSample, previous_cap: &mut Option<u32>) -> Diagnosis {
    let previous = previous_cap.take();
    let diagnosis = diagnose(s);
    match diagnosis {
        Diagnosis::FrameCap { cap } => *previous_cap = Some(cap),
        Diagnosis::CpuBound { .. } | Diagnosis::GpuBound { .. } => {
            if let Some(cap) = previous
                && s.cap == Some(cap)
                && s.fps.is_some_and(|fps| fps >= cap as f32 * CAP_IMPAIRED)
            {
                return Diagnosis::FrameCap { cap };
            }
        }
        _ => {}
    }
    diagnosis
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1u32 << 30)
}

fn architecture(adapter: &str) -> &'static str {
    let lower = adapter.trim_end_matches('\0').to_ascii_lowercase();
    // Workstation model numbers overlap multiple GeForce generations.
    if lower.contains("rtx") {
        for word in lower.split_ascii_whitespace() {
            match word {
                "blackwell" => return "blackwell",
                "ada" => return "ada",
                "quadro" => return "turing",
                _ => {}
            }
        }
    }
    if let Some((_, suffix)) = lower.split_once("rx") {
        let model = suffix.trim_start().as_bytes();
        if model.iter().take_while(|b| b.is_ascii_digit()).count() == 4 {
            return match model[0] {
                b'6' => "rdna2",
                b'7' => "rdna3",
                b'9' => "rdna4",
                _ => "unknown",
            };
        }
    }
    let name = lower.replace(' ', "");
    for (model, arch) in [
        ("titanrtx", "turing"),
        ("rtxa", "ampere"),
        ("rtx2050", "ampere"),
        ("rtx20", "turing"),
        ("gtx16", "turing"),
        ("rtx30", "ampere"),
        ("rtx40", "ada"),
        ("rtx50", "blackwell"),
        ("intel(r)arc", "arc"),
        ("intelarc", "arc"),
    ] {
        if name.contains(model) {
            return arch;
        }
    }
    "unknown"
}

// Keep both classifications and the logged numbers on a single sample.
#[derive(Debug, PartialEq)]
struct FitFields {
    config_fit: &'static str,
    observed_fit: &'static str,
    budget_gb: f64,
    used_gb: f64,
}

fn fit_fields(config: Option<&Config>, usage: Usage, arch: &str) -> FitFields {
    FitFields {
        config_fit: config.map_or("unknown", |c| c.fit(usage.budget, arch)),
        observed_fit: usage.observed_fit(),
        budget_gb: gb(usage.budget),
        used_gb: gb(usage.used),
    }
}

/// Approximate working set for log triage only. The alert itself still
/// depends on sustained, measured pressure.
#[derive(Default)]
struct Config {
    console: Console,
    output: (u32, u32),
    rr: bool,
    neural: bool,
    fg: u32,
    warp: bool,
    preset: Option<String>,
    settings: vram::Settings,
}

impl Config {
    fn current() -> Option<Self> {
        let output = crate::dlss::output_size()?;
        let preset = crate::dlss::active_preset();
        let mut settings = crate::cardmem::vram_settings(output).unwrap_or_default();
        let fg = if let Some((_, each)) = crate::xefg::status() {
            settings.frame_generator = "xess".into();
            each
        } else {
            if let Some(generator) = crate::dlssfg::running() {
                settings.frame_generator = generator.name().to_ascii_lowercase();
            }
            crate::dlssfg::generated_each() + 1
        };
        Some(Self {
            console: crate::console::current(),
            output,
            // Switching to SR would be a change only if RR last succeeded.
            rr: preset.is_some() && crate::rr::ready() && crate::rr::switching(false),
            neural: crate::dlss::nr::epoch() != 0,
            fg,
            warp: crate::framewarp::active(),
            settings,
            preset,
        })
    }

    fn estimate_mib(&self, budget: u64, arch: &str) -> i64 {
        let mut s = self.settings.clone();
        s.console = if self.console == Console::SeriesX { "series-x" } else { "series-s" }.into();
        s.resolution = format!("{}x{}", self.output.0, self.output.1);
        if s.upscaler.is_empty() { s.upscaler = "default".into(); }
        if s.dlss_int8.is_empty() { s.dlss_int8 = "off".into(); }
        // Use live feature state for log triage. The last-run record keeps
        // the running settings so the launcher can compare like with like.
        s.ray_reconstruction = if self.rr { "on" } else { "off" }.into();
        s.neural_rendering = if self.neural { "on" } else { "off" }.into();
        s.frame_generation = format!("{}x", self.fg);
        s.frame_warp = if self.warp { "on" } else { "off" }.into();
        let uncompacted = crate::vendor::vram_model_uncompacted_pool(arch, crate::cardmem::observed_vendor());
        let model = vram::model();
        let budget = model.budget(0, (budget >> 20) as i64, s.card_budget);
        let adapter = vram::Adapter {
            dedicated_bytes: if s.stream_budget > 0 {
                crate::host::host().map_or(0, |host| host.adapter_memory())
            } else {
                0
            },
            nvidia: !uncompacted,
            amd: uncompacted,
            nvidia_wine: crate::vendor::policy().limit_pager_budget,
        };
        model.costs(&s, budget, adapter).total()
    }

    fn fit(&self, budget: u64, arch: &str) -> &'static str {
        vram::model().verdict(self.estimate_mib(budget, arch), (budget >> 20) as i64, self.heavy_preset(arch))
    }

    fn heavy_preset(&self, arch: &str) -> bool {
        !self.rr && matches!(arch, "turing" | "ampere") && matches!(self.preset.as_deref(), Some("M" | "L"))
    }

    fn log(&self, usage: Usage, arch: &str) {
        let console = if self.console == Console::SeriesX { "series_x" } else { "series_s" };
        let (w, h) = self.output;
        let mut features = vec![console.to_owned(), format!("{w}x{h}")];
        if self.rr {
            features.push("ray_reconstruction".into());
        }
        if self.neural {
            features.push("neural_rendering".into());
        }
        if self.fg > 1 {
            features.push(format!("frame_generation={}x", self.fg));
        }
        if self.warp {
            features.push("frame_warp".into());
        }
        if let Some(preset) = &self.preset {
            features.push(format!("dlss_preset={preset}"));
        }
        if self.heavy_preset(arch) {
            features.push("heavy_compute".into());
        }
        let FitFields { config_fit, observed_fit, budget_gb, used_gb } = fit_fields(Some(self), usage, arch);
        tracing::info!(
            %config_fit, est_gb = format_args!("{:.2}", self.estimate_mib(usage.budget, arch) as f64 / 1024.0),
            budget_gb = format_args!("{budget_gb:.2}"), %arch,
            observed_fit, used_gb = format_args!("{used_gb:.2}"),
            features = format_args!("[{}]", features.join(",")), "performance advisor: configuration estimate"
        );
    }
}

fn current_fit() -> Option<(Config, Usage, &'static str)> {
    let config = Config::current()?;
    let crate::cardmem::Figures { used, budget, .. } = crate::cardmem::fresh_figures()?;
    if budget == 0 {
        return None;
    }
    Some((config, Usage { used, budget }, current_arch()))
}

fn current_arch() -> &'static str {
    crate::host::host()
        .and_then(|h| h.nr_adapter())
        .map_or("unknown", |desc| architecture(&String::from_utf16_lossy(&desc.Description)))
}

// Let frame generation, neural rendering and the in-world budget settle.
fn ready_to_stamp(world: Option<Duration>) -> bool {
    world.is_some_and(|elapsed| elapsed >= Duration::from_secs(5))
}

impl Diagnosis {
    /// The same advice in F9, F10 and the limiter bar.
    pub fn limiter(&self) -> Option<Limiter> {
        let (headline, figure, tip) = match *self {
            Self::Measuring => return None,
            Self::VramFull { usage, fix } => ("VRAM is full".into(), usage.map(Usage::figure), fix.advice()),
            Self::LowMemory { left, shared } => {
                let what = if shared { "Shared GPU memory is low" } else { "System memory is low" };
                (what.into(), Some(format!("{:.1} GB left", gb(left))), "Close background apps")
            }
            Self::CompilingShaders { left } => (
                "Preparing shaders".into(),
                Some(format!("{} left", larp_overlay::count(left))),
                "Stutters should ease when this finishes",
            ),
            Self::FrameCap { cap } => {
                let tip = if cap < HIGHEST_CAP {
                    "Raise the frame rate limit in F10"
                } else {
                    "F10 has no higher frame rate limit"
                };
                (format!("Capped at {cap} FPS"), None, tip)
            }
            Self::GpuBound { busy, fix } => {
                let tip = match fix {
                    GpuFix::NeuralRendering => "Turn off Neural Rendering or lower the upscaling mode",
                    GpuFix::FrameGeneration => "Turn on frame generation or lower the upscaling mode",
                    GpuFix::EnableUpscaling => "Turn on upscaling",
                    GpuFix::UpscalingMode => "Lower the upscaling mode",
                };
                ("GPU is the limit".into(), Some(format!("{busy:.0}% busy")), tip)
            }
            Self::CpuBound { busy, frame_generation, upscaling } => {
                let tip = if frame_generation {
                    "Close background apps. Lower graphics won't help"
                } else if !upscaling {
                    "Turn on upscaling, then frame generation"
                } else {
                    "Turn on frame generation. Lower graphics won't help"
                };
                ("CPU is the limit".into(), Some(format!("GPU {busy:.0}% busy")), tip)
            }
        };
        Some(Limiter { headline, figure, tip: Some(tip.into()), urgent: self.is_memory() })
    }

    /// A memory problem: the performance panel shows it even when small.
    pub fn is_memory(&self) -> bool {
        matches!(self, Diagnosis::VramFull { .. } | Diagnosis::LowMemory { .. })
    }
}

/// The problems an alert is raised for, highest priority first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertKind {
    Vram = 0,
    Memory = 1,
    SharedMemory = 2,
    Shaders = 3,
}

const KINDS: [AlertKind; 4] = [AlertKind::Vram, AlertKind::Memory, AlertKind::SharedMemory, AlertKind::Shaders];

impl AlertKind {
    fn sustain(self) -> Duration {
        if self == AlertKind::Shaders { SHADERS_SUSTAIN } else { SUSTAIN }
    }
}

/// What raised an alert, with the figures of a sample that had it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cause {
    /// The card's memory; `usage` `None` when DXGI did not say.
    Vram { usage: Option<Usage>, fix: VramFix },
    /// RAM and pagefile: what could still be committed.
    LowCommit { left: u64 },
    /// The shared GPU memory.
    SharedFull { usage: Usage },
    /// Pipelines queued.
    Shaders { left: u64 },
}

/// Which alerts' problems `s` has, by [`AlertKind`], and their figures.
/// Pipeline preparation under the startup hold has its own progress bar.
pub fn conditions(s: &AdvisorSample) -> [Option<Cause>; KINDS.len()] {
    let vram = vram_full(s).then_some(Cause::Vram { usage: s.vram, fix: vram_fix(s) });
    // Each cause sustains and recovers independently. A single shared-memory
    // spike must not replace a recovering commit warning or inherit its timer.
    let memory = low_commit(s).map(|left| Cause::LowCommit { left });
    let shared = shared_full(s).map(|usage| Cause::SharedFull { usage });
    let heavy = s.compiling >= FLOOD_COMPILE || (s.compiling >= HEAVY_COMPILE && impaired(s));
    let shaders = (!s.startup && heavy).then_some(Cause::Shaders { left: s.compiling });
    [vram, memory, shared, shaders]
}

/// One alert's problem over time.
#[derive(Debug, Clone, Copy)]
struct Track {
    /// Since when the problem is there, and since when it is gone.
    on_since: Option<Instant>,
    off_since: Option<Instant>,
    cooled_until: Option<Instant>,
    active: bool,
    /// The last sample's cause that had the problem: what the alert says
    /// until it clears, also while it recovers.
    cause: Option<Cause>,
}

impl Track {
    const NEW: Track = Track { on_since: None, off_since: None, cooled_until: None, active: false, cause: None };

    fn step(&mut self, now: Instant, cause: Option<Cause>, sustain: Duration) {
        if self.cooled_until.is_some_and(|until| now < until) {
            return;
        }
        self.cooled_until = None;
        if let Some(cause) = cause {
            // Streaming pressure can persist through a failed DXGI query.
            // Keep the last measured figures but use the current settings.
            self.cause = Some(match (self.cause, cause) {
                (Some(Cause::Vram { usage: Some(u), .. }), Cause::Vram { usage: None, fix }) => {
                    Cause::Vram { usage: Some(u), fix }
                }
                _ => cause,
            });
            self.off_since = None;
            let since = *self.on_since.get_or_insert(now);
            if !self.active && now.duration_since(since) >= sustain {
                self.active = true;
            }
        } else {
            self.on_since = None;
            if self.active {
                let since = *self.off_since.get_or_insert(now);
                if now.duration_since(since) >= RECOVER {
                    self.active = false;
                    self.off_since = None;
                    self.cooled_until = Some(now + COOLDOWN);
                }
            }
            if !self.active {
                self.cause = None;
            }
        }
    }
}

/// The alerts' state: hysteresis per problem, and the player's choices.
#[derive(Debug)]
pub struct Alerts {
    tracks: [Track; KINDS.len()],
    /// Dismissed with [`DISMISS_KEY`] for this session (`auto`).
    dismissed: bool,
    /// The bar hidden with [`DISMISS_KEY`] (`always`).
    bar_hidden: bool,
    /// The alert shown after the last step.
    shown: Option<AlertKind>,
}

impl Default for Alerts {
    fn default() -> Self {
        Self::new()
    }
}

impl Alerts {
    pub const fn new() -> Alerts {
        Alerts { tracks: [Track::NEW; KINDS.len()], dismissed: false, bar_hidden: false, shown: None }
    }

    fn step_sample(&mut self, now: Instant, sample: &AdvisorSample, mode: Mode) {
        self.step(now, conditions(sample), mode);
        // Turning off a feature may itself relieve pressure. While the
        // warning recovers, keep its figures but drop advice to turn it off.
        let vram = &mut self.tracks[AlertKind::Vram as usize];
        if vram.off_since.is_some() && let Some(Cause::Vram { fix, .. }) = &mut vram.cause {
            *fix = vram_fix(sample);
        }
    }

    /// Steps by one sample's [`conditions`] at `now`; the alert to show.
    pub fn step(&mut self, now: Instant, on: [Option<Cause>; KINDS.len()], mode: Mode) -> Option<AlertKind> {
        for (track, (kind, cause)) in self.tracks.iter_mut().zip(KINDS.into_iter().zip(on)) {
            track.step(now, cause, kind.sustain());
        }
        self.shown = match mode {
            Mode::Off => None,
            Mode::Auto if self.dismissed => None,
            Mode::Always if self.bar_hidden => None,
            Mode::Auto | Mode::Always => KINDS.into_iter().zip(self.tracks).find(|(_, t)| t.active).map(|(k, _)| k),
        };
        self.shown
    }

    /// No frames were presented: a problem not shown yet starts lasting
    /// again from the next sample, so a pause never counts towards it.
    pub fn pause(&mut self) {
        for track in &mut self.tracks {
            if !track.active {
                track.on_since = None;
                track.off_since = None;
                track.cause = None;
            }
        }
    }

    /// [`DISMISS_KEY`] was pressed: an alert shown is dismissed for the
    /// session (`auto`), the bar is hidden or shown again (`always`).
    /// Whether the press did anything (else the title keeps the key).
    pub fn hotkey(&mut self, mode: Mode) -> bool {
        match mode {
            Mode::Always => {
                self.bar_hidden = !self.bar_hidden;
                if self.bar_hidden {
                    self.shown = None;
                }
                true
            }
            Mode::Auto if self.shown.is_some() => {
                self.dismissed = true;
                self.shown = None;
                true
            }
            Mode::Auto | Mode::Off => false,
        }
    }

    /// The banner for the top of the picture: the alert shown, with what
    /// raised it, else the limiter bar with `always`, else none.
    pub fn banner(&self, mode: Mode, diagnosis: &Diagnosis) -> Option<Notice> {
        match (self.shown, mode) {
            (Some(kind), _) => self.tracks[kind as usize].cause.map(Cause::warning),
            (None, Mode::Always) if !self.bar_hidden => diagnosis.limiter().map(Notice::Limiter),
            _ => None,
        }
    }
}

impl Cause {
    fn warning(self) -> Notice {
        let (headline, detail) = match self {
            Self::Vram { usage, fix } => {
                let headline = match usage {
                    Some(u) => format!("VRAM nearly full, {}", u.figure()),
                    None => "VRAM nearly full".into(),
                };
                let detail = format!("FPS drops, stutters and blurry textures are likely. {}.", fix.advice());
                (headline, detail)
            }
            Self::LowCommit { left } => (
                format!("System memory is low, {:.1} GB left", gb(left)),
                "The game may stutter or crash. Close background apps or free up disk space.".into(),
            ),
            Self::SharedFull { usage } => (
                format!("Shared GPU memory nearly full, {}", usage.figure()),
                "The game may stutter or crash. Close background apps.".into(),
            ),
            Self::Shaders { left } => (
                format!("Preparing shaders, {} left", larp_overlay::count(left)),
                "The game may stutter or show objects late until the shaders are ready.".into(),
            ),
        };
        let keys = vec![
            KeyHint { keys: vec!["F10".into()], action: "Settings".into() },
            KeyHint { keys: vec![DISMISS_KEY.into()], action: "Dismiss".into() },
        ];
        Notice::Warning { headline, detail, keys }
    }
}

/// The latest diagnosis, and a number that changes with the displayed advice.
static LATEST: Mutex<Option<Diagnosis>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

fn publish(diagnosis: Option<Diagnosis>) {
    let mut latest = LATEST.lock().unwrap_or_else(|e| e.into_inner());
    if latest.as_ref().and_then(Diagnosis::limiter) != diagnosis.as_ref().and_then(Diagnosis::limiter) {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    *latest = diagnosis;
}

/// The latest diagnosis; `None` before the first sample or while nothing
/// watches (`perf_alerts = off` with F9 and F10 closed).
pub fn latest() -> Option<Diagnosis> {
    *LATEST.lock().unwrap_or_else(|e| e.into_inner())
}

/// The settings menu redraws when the displayed limiter or alert status changes.
pub fn generation() -> u64 {
    GENERATION.load(Ordering::Relaxed)
}

/// What the alerts' state says for the settings menu; empty with nothing
/// to say.
pub fn status() -> String {
    let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    match mode() {
        Mode::Auto if state.alerts.dismissed => "Performance alerts dismissed until you restart the game.".into(),
        Mode::Always if state.alerts.bar_hidden => format!("Limiter bar hidden. Press {DISMISS_KEY} to show it again."),
        _ => String::new(),
    }
}

/// The worker's state, shared with [`hotkey`].
struct Shared {
    alerts: Alerts,
    previous_cap: Option<u32>,
    /// The banner given to the overlay last.
    drawn: Option<Notice>,
}

static STATE: Mutex<Shared> = Mutex::new(Shared { alerts: Alerts::new(), previous_cap: None, drawn: None });

/// [`DISMISS_KEY`] was pressed (`larp_hle`'s gameinput). Whether it did
/// anything; if not the title keeps the key.
pub fn hotkey() -> bool {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let mode = mode();
    if !state.alerts.hotkey(mode) {
        return false;
    }
    GENERATION.fetch_add(1, Ordering::Relaxed);
    tracing::info!(?mode, "performance advisor: {DISMISS_KEY} pressed, banner hidden or shown");
    if state.alerts.shown.is_none() && state.drawn.take().is_some() {
        super::hide_alert();
    }
    true
}

/// Clear session state between tests without changing the configured mode or cap.
#[cfg(test)]
fn reset() {
    let drawn = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.alerts = Alerts::new();
        state.previous_cap = None;
        state.drawn.take()
    };
    if drawn.is_some() {
        super::hide_alert();
    }
    publish(None);
    FRAMES.store(0, Ordering::Relaxed);
}

/// Whether the worker runs (or is being started).
static STARTED: AtomicBool = AtomicBool::new(false);

/// Starts the worker (from the frame line's once-a-second call). A thread
/// that could not be made is tried again at the next call.
pub(crate) fn start() {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Err(error) = std::thread::Builder::new().name("larp-perf-advisor".into()).spawn(run) {
        STARTED.store(false, Ordering::Release);
        if !WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(%error, "performance advisor: no thread yet, no alerts or limiter; trying again");
        }
    }
}

fn run() {
    let mut last = (Instant::now(), FRAMES.load(Ordering::Relaxed));
    let stamped = std::sync::OnceLock::new();
    loop {
        std::thread::sleep(TICK);
        let now = Instant::now();
        let frames = FRAMES.load(Ordering::Relaxed);
        let presented = frames.saturating_sub(last.1);
        let seconds = now.duration_since(last.0).as_secs_f32();
        last = (now, frames);
        let result = std::panic::catch_unwind(|| {
            if presented == 0 {
                // Nothing presented: nothing to draw on, nothing queried.
                let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
                state.previous_cap = None;
                state.alerts.pause();
            } else {
                if stamped.get().is_none()
                    && !crate::pipeline::startup_active()
                    && ready_to_stamp(crate::world_drawn_for())
                    && let Some((config, usage, arch)) = current_fit()
                {
                    stamped.get_or_init(|| config.log(usage, arch));
                }
                tick(now, (seconds > 0.0).then(|| presented as f32 / seconds));
            }
        });
        if result.is_err() {
            tracing::warn!("performance advisor: a sample panicked");
        }
    }
}

fn tick(now: Instant, fps: Option<f32>) {
    let mode = mode();
    let watched = super::menu_shown() || super::perf::panel_open();
    if mode == Mode::Off && !watched {
        publish(None);
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.previous_cap = None;
        state.alerts.step(now, [None; KINDS.len()], mode);
        if state.drawn.take().is_some() {
            super::hide_alert();
        }
        return;
    }
    let sample = gather(fps);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let diagnosis = live_diagnosis(&sample, &mut state.previous_cap);
    publish(Some(diagnosis));
    let previous = state.alerts.shown;
    state.alerts.step_sample(now, &sample, mode);
    // The bar would repeat the progress card right above it.
    let told = matches!(diagnosis, Diagnosis::CompilingShaders { .. }) && super::top_shown();
    let banner = state.alerts.banner(mode, &diagnosis).filter(|b| !(told && matches!(b, Notice::Limiter(_))));
    if banner == state.drawn {
        return;
    }
    match &banner {
        Some(notice) => super::show_notice(notice.clone()),
        None => super::hide_alert(),
    }
    let new_alert = match (state.alerts.shown, &banner) {
        (Some(kind), Some(Notice::Warning { headline, .. })) if previous != Some(kind) => {
            Some((kind, headline.clone()))
        }
        _ => None,
    };
    state.drawn = banner;
    drop(state);
    if let Some((kind, summary)) = new_alert {
        if kind == AlertKind::Vram {
            // Apply the same launch cap as startup without resampling the card
            // or changing the alert threshold and shared-memory accounting.
            if let Some(mut usage) = sample.vram {
                usage.budget = crate::cardmem::effective_budget(usage.budget);
                let FitFields { config_fit, observed_fit, budget_gb, used_gb } =
                    fit_fields(Config::current().as_ref(), usage, current_arch());
                tracing::info!(?kind, %config_fit, %observed_fit,
                    budget_gb = format_args!("{budget_gb:.2}"), used_gb = format_args!("{used_gb:.2}"),
                    %summary, "performance advisor: alert shown");
            } else {
                tracing::info!(?kind, config_fit = "unknown", observed_fit = "unknown",
                    %summary, "performance advisor: alert shown");
            }
        } else {
            tracing::info!(?kind, %summary, "performance advisor: alert shown");
        }
    }
}

/// The figures of one sample: the system's memory queries and the layer's
/// own atomics, on the worker.
fn gather(fps: Option<f32>) -> AdvisorSample {
    let groups = crate::host::host().and_then(|h| h.video_memory_groups());
    let usage = |group: usize| {
        groups.and_then(|g| Usage::from_group([g[group][0], g[group][1]]))
    };
    let [_, _, _, waiting] = crate::pipeline::host_counts();
    AdvisorSample {
        fps,
        gpu_busy: super::perf::gpu_busy(),
        vram: usage(0),
        shared: usage(1),
        pressure_level: crate::cardmem::pressure_level(),
        commit_left: crate::host::available_commit_headroom(),
        compiling: waiting,
        startup: crate::pipeline::startup_active(),
        cap: Some(FRAME_CAP.load(Ordering::Relaxed)).filter(|&c| c > 0),
        neural_rendering: crate::dlss::nr::asked(),
        ray_reconstruction: crate::rr::ready() && crate::rr::switching(false),
        frame_generation: crate::dlssfg::generated_each() > 0 || crate::xefg::status().is_some(),
        upscaling: crate::dlss::on(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn config_stamp_waits_for_five_seconds_of_world_rendering() {
        assert!(!ready_to_stamp(None));
        assert!(!ready_to_stamp(Some(Duration::from_millis(4999))));
        assert!(ready_to_stamp(Some(Duration::from_secs(5))));
    }

    #[test]
    fn observed_fit_distinguishes_rx6600_pressure_from_the_estimate() {
        let config = Config { console: Console::SeriesS, output: (1664, 936), ..Default::default() };
        let entry = Usage { used: 6867 << 20, budget: 6983 << 20 };
        assert_eq!(config.fit(entry.budget, "rdna2"), "fits");
        assert_eq!(entry.observed_fit(), "tight");
        assert_eq!(Usage { used: 8973 << 20, budget: 6981 << 20 }.observed_fit(), "over");
        assert_eq!(Usage { used: entry.budget, ..entry }.observed_fit(), "over");
        assert_eq!(Usage { used: 5 * GB, ..entry }.observed_fit(), "fits");
    }

    #[test]
    fn observed_fit_uses_the_streaming_margin_and_skips_unknown_budgets() {
        assert_eq!(Usage::from_group([0, GB]), None);
        let budget = 8 * GB;
        let margin = GB / 2;
        let usage = Usage::from_group([budget, budget - margin]).unwrap();
        assert_eq!(usage.observed_fit(), "tight");
        assert_eq!(Usage { used: usage.used - 1, ..usage }.observed_fit(), "fits");
    }

    #[test]
    fn fit_log_fields_use_one_sample_even_without_configuration() {
        let config = Config { console: Console::SeriesS, output: (1664, 936), ..Default::default() };
        let usage = Usage { used: 7 * GB, budget: 6 * GB };
        assert_eq!(fit_fields(Some(&config), usage, "rdna2"), FitFields {
            config_fit: config.fit(6 * GB, "rdna2"),
            observed_fit: "over",
            used_gb: 7.0,
            budget_gb: 6.0,
        });
        let uncapped = fit_fields(None, Usage { budget: 8 * GB, ..usage }, "unknown");
        assert_eq!(uncapped.config_fit, "unknown");
        assert_eq!(uncapped.observed_fit, "fits");
        assert_eq!(uncapped.budget_gb, 8.0);
    }

    #[test]
    fn config_fit_accounts_for_streaming_headroom_and_output() {
        let mut cfg = Config {
            console: Console::SeriesS,
            output: (1920, 1080),
            preset: Some("K".into()),
            ..Default::default()
        };
        let budget = 6900 << 20;
        assert_eq!(cfg.estimate_mib(budget, "ampere"), 5650);
        cfg.rr = true;
        cfg.fg = 2;
        cfg.settings.dlss_int8 = "m-perf".into();
        assert_eq!(cfg.estimate_mib(budget, "ampere"), 6220);
        assert_eq!(cfg.fit(budget, "ampere"), "fits");
        cfg.output = (2560, 1440);
        cfg.settings.upscaler_mode = "performance".into();
        assert_eq!(cfg.fit(budget, "ampere"), "tight");
        cfg.console = Console::SeriesX;
        cfg.settings.upscaler_mode = "quality".into();
        assert_eq!(cfg.fit(budget, "ampere"), "over");
        cfg.settings.pro_detail = true;
        assert_eq!(cfg.fit(10814 << 20, "ada"), "fits");
    }

    #[test]
    fn adapter_families_and_heavy_presets_are_separate_from_memory_cost() {
        for (name, arch) in [
            ("NVIDIA GeForce RTX 2080 Ti", "turing"),
            ("NVIDIA TITAN RTX", "turing"),
            ("GeForce GTX 1660 SUPER", "turing"),
            ("NVIDIA GeForce RTX 3070 Laptop GPU", "ampere"),
            ("GeForce RTX 4070", "ada"),
            ("geforce rtx5090", "blackwell"),
            ("NVIDIA RTX A4000", "ampere"),
            ("NVIDIA RTX 5000 Ada Generation", "ada"),
            ("NVIDIA RTX PRO 6000 Blackwell Workstation Edition", "blackwell"),
            ("AMD Radeon RX 6800 XT", "rdna2"),
            ("AMD Radeon RX 640", "unknown"),
            ("Radeon RX 640 4GB", "unknown"),
            ("Radeon RX 790", "unknown"),
            ("Radeon RX 90700", "unknown"),
            ("Radeon RX7900XTX", "rdna3"),
            ("AMD Radeon RX 7900 XTX", "rdna3"),
            ("AMD Radeon RX 9070 XT", "rdna4"),
            ("Intel(R) Arc(TM) A770 Graphics", "arc"),
            ("Intel Arc B580", "arc"),
            ("Microsoft Basic Display Adapter", "unknown"),
        ] {
            assert_eq!(architecture(name), arch, "{name}");
            let mut cfg = Config::default();
            let base = cfg.estimate_mib(101 * GB / 10, arch);
            for preset in ["K", "L", "M"] {
                cfg.preset = Some(preset.into());
                let heavy = preset != "K" && matches!(arch, "turing" | "ampere");
                assert_eq!(cfg.heavy_preset(arch), heavy);
                assert_eq!(cfg.fit(101 * GB / 10, arch), if heavy { "tight" } else { "fits" });
                assert_eq!(cfg.fit(5 * GB, arch), "over");
                assert_eq!(cfg.estimate_mib(101 * GB / 10, arch), base);
                cfg.rr = true;
                assert!(!cfg.heavy_preset(arch));
                assert_eq!(cfg.fit(101 * GB / 10, arch), "fits");
                cfg.rr = false;
            }
        }
    }

    fn usage(used: u64, budget: u64) -> Option<Usage> {
        Some(Usage { used, budget })
    }

    /// A healthy GPU-bound frame on a 16 GB card with plenty of RAM.
    fn healthy() -> AdvisorSample {
        AdvisorSample {
            fps: Some(55.0),
            gpu_busy: Some(97.0),
            vram: usage(9 * GB, 15 * GB),
            shared: usage(GB / 2, 16 * GB),
            pressure_level: 0,
            commit_left: Some(20 * GB),
            compiling: 0,
            startup: false,
            cap: None,
            neural_rendering: false,
            ray_reconstruction: false,
            frame_generation: true,
            upscaling: true,
        }
    }

    /// Steady at a 60 FPS cap, the GPU half busy.
    fn capped() -> AdvisorSample {
        AdvisorSample { cap: Some(60), fps: Some(60.0), gpu_busy: Some(50.0), ..healthy() }
    }

    #[test]
    fn a_single_short_tick_at_the_real_frame_cap_does_not_flash_cpu_advice() {
        for frame_generation in [false, true] {
            let steady = AdvisorSample {
                cap: Some(40), fps: Some(40.0), gpu_busy: Some(63.0), frame_generation, ..healthy()
            };
            let capped = Diagnosis::FrameCap { cap: 40 };
            let mut previous = None;
            for fps in [19.0 / 0.501, 37.0, 36.0] {
                let dip = AdvisorSample { fps: Some(fps), ..steady };
                assert_eq!(live_diagnosis(&steady, &mut previous), capped);
                assert_eq!(live_diagnosis(&dip, &mut previous), capped);
                assert_eq!(live_diagnosis(&steady, &mut previous), capped);
                assert_eq!(live_diagnosis(&dip, &mut previous), capped);
                assert!(matches!(live_diagnosis(&dip, &mut previous), Diagnosis::CpuBound { .. }));
            }
        }
    }

    #[test]
    fn cap_grace_never_masks_a_large_drop_another_cap_or_higher_priority_advice() {
        let dip = AdvisorSample { fps: Some(56.0), ..capped() };
        for sample in [
            AdvisorSample { fps: Some(45.0), ..dip },
            AdvisorSample { fps: Some(53.9), gpu_busy: Some(96.0), ..dip },
            AdvisorSample { cap: Some(40), fps: Some(37.0), ..dip },
            AdvisorSample { cap: None, ..dip },
            AdvisorSample { fps: None, ..dip },
            AdvisorSample { pressure_level: 2, ..dip },
            AdvisorSample { compiling: 10, ..dip },
            AdvisorSample { commit_left: Some(GB), ..dip },
        ] {
            let mut previous = Some(60);
            assert_eq!(live_diagnosis(&sample, &mut previous), diagnose(&sample), "{sample:?}");
            assert_eq!(previous, None);
        }
    }

    /// Which alerts' problems `s` has.
    fn on(s: &AdvisorSample) -> [bool; KINDS.len()] {
        conditions(s).map(|c| c.is_some())
    }

    /// Causes for the problems `on` names, as a sample would give.
    fn causes(on: [bool; KINDS.len()]) -> [Option<Cause>; KINDS.len()] {
        let [vram, memory, shared, shaders] = on;
        [
            vram.then_some(Cause::Vram { usage: usage(15 * GB, 15 * GB), fix: VramFix::TextureDetail }),
            memory.then_some(Cause::LowCommit { left: GB }),
            shared.then_some(Cause::SharedFull { usage: Usage { used: 15 * GB, budget: 16 * GB } }),
            shaders.then_some(Cause::Shaders { left: 50 }),
        ]
    }

    #[test]
    fn diagnose_names_every_limiter_in_priority_order() {
        let s = healthy();
        assert_eq!(diagnose(&s), Diagnosis::GpuBound { busy: 97.0, fix: GpuFix::UpscalingMode });
        let nr = AdvisorSample { neural_rendering: true, ..s };
        assert_eq!(diagnose(&nr), Diagnosis::GpuBound { busy: 97.0, fix: GpuFix::NeuralRendering });
        let no_fg = AdvisorSample { frame_generation: false, ..s };
        assert_eq!(diagnose(&no_fg), Diagnosis::GpuBound { busy: 97.0, fix: GpuFix::FrameGeneration });
        let cpu = AdvisorSample { gpu_busy: Some(54.0), frame_generation: false, ..s };
        assert_eq!(
            diagnose(&cpu),
            Diagnosis::CpuBound { busy: 54.0, frame_generation: false, upscaling: true }
        );
        assert!(diagnose(&cpu).limiter().unwrap().tip.unwrap().contains("Turn on frame generation"));
        let cpu_fg = AdvisorSample { gpu_busy: Some(54.0), ..s };
        assert!(diagnose(&cpu_fg).limiter().unwrap().tip.unwrap().contains("Close background apps"));
        let capped = AdvisorSample { cap: Some(60), fps: Some(59.4), gpu_busy: Some(40.0), ..s };
        assert_eq!(diagnose(&capped), Diagnosis::FrameCap { cap: 60 });
        let under_cap = AdvisorSample { cap: Some(60), fps: Some(50.0), ..s };
        assert!(matches!(diagnose(&under_cap), Diagnosis::GpuBound { .. }));
        // Ten pipelines are the limiter even at the cap; four only below it.
        let compiling = AdvisorSample { compiling: 10, ..capped };
        assert_eq!(diagnose(&compiling), Diagnosis::CompilingShaders { left: 10 });
        assert_eq!(diagnose(&AdvisorSample { compiling: 4, ..capped }), Diagnosis::FrameCap { cap: 60 });
        let dipping = AdvisorSample { compiling: 4, fps: Some(40.0), ..capped };
        assert_eq!(diagnose(&dipping), Diagnosis::CompilingShaders { left: 4 });
        let shared = AdvisorSample { shared: usage(15 * GB, 16 * GB), ..compiling };
        assert_eq!(diagnose(&shared), Diagnosis::LowMemory { left: GB, shared: true });
        let commit = AdvisorSample { commit_left: Some(GB + GB / 2), ..shared };
        assert_eq!(diagnose(&commit), Diagnosis::LowMemory { left: GB + GB / 2, shared: false });
        // Past its budget the card spills whatever the frame rate.
        let vram = AdvisorSample { vram: usage(15 * GB + 1, 15 * GB), ..commit };
        assert_eq!(diagnose(&vram), Diagnosis::VramFull { usage: vram.vram, fix: VramFix::TextureDetail });
        let pressure = AdvisorSample { pressure_level: 2, ..s };
        assert!(matches!(diagnose(&pressure), Diagnosis::VramFull { .. }));
        let level_one = AdvisorSample { pressure_level: 1, ..s };
        assert!(matches!(diagnose(&level_one), Diagnosis::GpuBound { .. }));
        let unknown = AdvisorSample { gpu_busy: None, ..s };
        assert_eq!(diagnose(&unknown), Diagnosis::Measuring);
        let nan = AdvisorSample { gpu_busy: Some(f32::NAN), ..s };
        assert_eq!(diagnose(&nan), Diagnosis::Measuring);
    }

    #[test]
    fn thresholds_sit_where_the_design_puts_them() {
        let s = healthy();
        // Streaming pressure lowers the threshold only while frames suffer.
        for (pressure_level, percent) in [(0, 98), (1, 95)] {
            let at = AdvisorSample { pressure_level, vram: usage(percent * GB, 100 * GB), fps: Some(44.9), ..s };
            let under = AdvisorSample { vram: usage(percent * GB - 1, 100 * GB), ..at };
            assert!(vram_full(&at) && !vram_full(&under));
            assert!(!vram_full(&AdvisorSample { fps: Some(45.0), ..at }));
            assert!(!vram_full(&AdvisorSample { fps: None, ..at }));
        }
        assert!(vram_full(&AdvisorSample { vram: usage(100 * GB + 1, 100 * GB), fps: Some(60.0), ..s }));
        assert!(!vram_full(&AdvisorSample { vram: usage(100 * GB, 100 * GB), fps: Some(60.0), ..s }));
        // Capped, the frames suffer under 90% of the cap.
        assert!(impaired(&AdvisorSample { cap: Some(60), fps: Some(53.9), ..s }));
        assert!(!impaired(&AdvisorSample { cap: Some(60), fps: Some(54.0), ..s }));
        assert!(!impaired(&AdvisorSample { cap: Some(30), fps: Some(30.0), ..s }));
        // Under 2 GB of commit headroom is low.
        assert!(low_commit(&AdvisorSample { commit_left: Some(2 * GB - 1), ..s }).is_some());
        assert!(low_commit(&AdvisorSample { commit_left: Some(2 * GB), ..s }).is_none());
        assert!(low_commit(&AdvisorSample { commit_left: None, ..s }).is_none());
        // 90% of the shared budget is full; unknown is never full.
        assert!(shared_full(&AdvisorSample { shared: usage(9 * GB, 10 * GB), ..s }).is_some());
        assert!(shared_full(&AdvisorSample { shared: usage(9 * GB - 1, 10 * GB), ..s }).is_none());
        assert!(shared_full(&AdvisorSample { shared: None, ..s }).is_none());
        // Heavy compilation: twenty pipelines, or ten while the frames
        // suffer, out of the startup hold.
        assert_eq!(on(&AdvisorSample { compiling: 20, ..s }), [false, false, false, true]);
        assert_eq!(on(&AdvisorSample { compiling: 19, ..s }), [false; KINDS.len()]);
        assert_eq!(on(&AdvisorSample { compiling: 10, fps: Some(30.0), ..s }), [false, false, false, true]);
        assert_eq!(on(&AdvisorSample { compiling: 9, fps: Some(30.0), ..s }), [false; KINDS.len()]);
        assert_eq!(on(&AdvisorSample { compiling: 500, startup: true, ..s }), [false; KINDS.len()]);
        // GPU-bound from 85% busy.
        assert!(matches!(diagnose(&AdvisorSample { gpu_busy: Some(85.0), ..s }), Diagnosis::GpuBound { .. }));
        assert!(matches!(diagnose(&AdvisorSample { gpu_busy: Some(84.9), ..s }), Diagnosis::CpuBound { .. }));
    }

    #[test]
    fn healthy_cpu_gpu_and_capped_frames_never_raise_an_alert() {
        let s = healthy();
        for sample in [
            s,
            AdvisorSample { gpu_busy: Some(30.0), ..s },
            AdvisorSample { cap: Some(30), fps: Some(30.0), ..s },
            AdvisorSample { compiling: 5, ..s },
            AdvisorSample { compiling: 15, ..s },
        ] {
            assert_eq!(on(&sample), [false; KINDS.len()], "{sample:?}");
            let mut alerts = Alerts::default();
            let t0 = Instant::now();
            for n in 0..60 {
                for mode in [Mode::Auto, Mode::Always] {
                    assert_eq!(alerts.step(t0 + TICK * n, conditions(&sample), mode), None);
                }
            }
        }
    }

    #[test]
    fn a_dip_below_a_30_fps_cap_needs_pressure_or_very_little_headroom() {
        let dip = AdvisorSample {
            cap: Some(30),
            fps: Some(26.5),
            vram: usage(69 * GB / 10, 71 * GB / 10),
            ..healthy()
        };
        assert!(impaired(&dip));
        assert!(!vram_full(&dip));
        assert!(!matches!(diagnose(&dip), Diagnosis::VramFull { .. }));
        assert_eq!(on(&dip), [false; KINDS.len()]);
        assert!(vram_full(&AdvisorSample { pressure_level: 1, ..dip }));
        assert!(vram_full(&AdvisorSample { vram: usage(7 * GB, 71 * GB / 10), ..dip }));
        for fps in [Some(30.0), Some(26.5), None] {
            assert!(vram_full(&AdvisorSample { fps, pressure_level: 2, ..dip }));
            assert!(vram_full(&AdvisorSample { fps, vram: usage(71 * GB / 10 + 1, 71 * GB / 10), ..dip }));
        }
    }

    #[test]
    fn steady_capped_frames_with_a_full_card_or_a_few_pipelines_stay_fps_cap() {
        let s = capped();
        let mut cases = Vec::new();
        for pressure_level in [0, 1] {
            // 96% of the budget, and right at it.
            for used in [(14.4 * GB as f64) as u64, 15 * GB] {
                cases.push(AdvisorSample { vram: usage(used, 15 * GB), pressure_level, ..s });
            }
        }
        for compiling in [1, 2, 3] {
            cases.push(AdvisorSample { compiling, ..s });
            cases.push(AdvisorSample { compiling, vram: usage((14.4 * GB as f64) as u64, 15 * GB), ..s });
        }
        for sample in cases {
            assert_eq!(diagnose(&sample), Diagnosis::FrameCap { cap: 60 }, "{sample:?}");
            assert_eq!(on(&sample), [false; KINDS.len()], "{sample:?}");
            let mut alerts = Alerts::default();
            let t0 = Instant::now();
            for n in 0..60 {
                assert_eq!(alerts.step(t0 + TICK * n, conditions(&sample), Mode::Auto), None, "{sample:?}");
            }
        }
        // At 96%, a dip with streaming pressure is a problem.
        let dipping = AdvisorSample { vram: usage(144 * GB / 10, 15 * GB), pressure_level: 1, fps: Some(41.0), ..s };
        assert!(matches!(diagnose(&dipping), Diagnosis::VramFull { .. }));
        assert_eq!(on(&dipping), [true, false, false, false]);
    }

    /// Steps `alerts` every tick from `from` for `ticks`, `on` throughout.
    fn run(alerts: &mut Alerts, from: Instant, ticks: u32, on: [bool; KINDS.len()], mode: Mode) -> Vec<Option<AlertKind>> {
        (0..ticks).map(|n| alerts.step(from + TICK * n, causes(on), mode)).collect()
    }

    #[test]
    fn an_alert_shows_after_five_sustained_seconds_and_clears_after_three() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        let vram = [true, false, false, false];
        let shown = run(&mut alerts, t0, 11, vram, Mode::Auto);
        // Ten ticks (4.5 s) shown nothing; the eleventh, at 5 s, the alert.
        assert!(shown[..10].iter().all(Option::is_none));
        assert_eq!(shown[10], Some(AlertKind::Vram));
        // Recovery: still shown for less than three seconds without it.
        let t1 = t0 + TICK * 11;
        let shown = run(&mut alerts, t1, 7, [false; KINDS.len()], Mode::Auto);
        assert!(shown[..6].iter().all(|s| *s == Some(AlertKind::Vram)), "{shown:?}");
        assert_eq!(shown[6], None);
        assert!(alerts.tracks.iter().all(|t| t.cause.is_none()));
    }

    #[test]
    fn recovered_alert_waits_out_cooldown_then_sustains_again_even_after_pause() {
        let full = AdvisorSample { pressure_level: 2, ..healthy() };
        let t0 = Instant::now();
        let recovering = t0 + SUSTAIN + TICK;
        let cleared = recovering + RECOVER;
        let until = cleared + Duration::from_secs(180);
        for mode in [Mode::Auto, Mode::Always] {
            let mut alerts = Alerts::default();
            assert_eq!(alerts.step(t0, conditions(&full), mode), None);
            assert_eq!(alerts.step(t0 + SUSTAIN, conditions(&full), mode), Some(AlertKind::Vram));
            assert_eq!(alerts.step(recovering, conditions(&healthy()), mode), Some(AlertKind::Vram));
            assert_eq!(alerts.step(cleared, conditions(&healthy()), mode), None);
            alerts.pause();
            for now in [cleared + TICK, cleared + TICK + SUSTAIN, until - TICK] {
                assert_eq!(alerts.step(now, conditions(&full), mode), None);
                assert_eq!(alerts.tracks[AlertKind::Vram as usize].on_since, None);
            }
            let diagnosis = diagnose(&full);
            assert!(matches!(diagnosis, Diagnosis::VramFull { .. }));
            if mode == Mode::Always {
                let bar = alerts.banner(mode, &diagnosis).unwrap();
                assert_eq!(bar, Notice::Limiter(diagnosis.limiter().unwrap()));
            } else {
                assert_eq!(alerts.banner(mode, &diagnosis), None);
            }
            assert_eq!(alerts.step(until, conditions(&full), mode), None);
            assert_eq!(alerts.step(until + SUSTAIN - TICK, conditions(&full), mode), None);
            assert_eq!(alerts.step(until + SUSTAIN, conditions(&full), mode), Some(AlertKind::Vram));
        }
    }

    #[test]
    fn another_kind_can_alert_during_vram_cooldown() {
        let mut alerts = Alerts::default();
        let t0 = Instant::now();
        run(&mut alerts, t0, 11, [true, false, false, false], Mode::Auto);
        run(&mut alerts, t0 + TICK * 11, 7, [false; KINDS.len()], Mode::Auto);
        let shown = run(&mut alerts, t0 + TICK * 18, 11, [true, true, false, false], Mode::Auto);
        assert_eq!(shown[10], Some(AlertKind::Memory));
    }

    #[test]
    fn a_recovering_alert_keeps_saying_what_raised_it() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        // RAM and pagefile run low; the shared GPU memory is fine.
        let low = AdvisorSample { commit_left: Some((1.4 * GB as f64) as u64), ..healthy() };
        for n in 0..11 {
            alerts.step(t0 + TICK * n, conditions(&low), Mode::Auto);
        }
        assert_eq!(alerts.shown, Some(AlertKind::Memory));
        let said = alerts.banner(Mode::Auto, &diagnose(&low)).unwrap();
        assert!(matches!(&said, Notice::Warning { headline, .. } if headline.contains("1.4 GB left")));
        // Solved: while the alert clears it says the same, never something
        // made of the healthy sample's figures.
        let fine = healthy();
        for n in 11..17 {
            assert_eq!(alerts.step(t0 + TICK * n, conditions(&fine), Mode::Auto), Some(AlertKind::Memory));
            let banner = alerts.banner(Mode::Auto, &diagnose(&fine)).unwrap();
            assert_eq!(banner, said);
        }
        assert_eq!(alerts.step(t0 + TICK * 17, conditions(&fine), Mode::Auto), None);
        // A cause that holds again replaces the figures it says.
        let lower = AdvisorSample { commit_left: Some(GB / 2), ..healthy() };
        let mut alerts = Alerts::default();
        for n in 0..11 {
            alerts.step(t0 + TICK * n, conditions(&low), Mode::Auto);
        }
        alerts.step(t0 + TICK * 11, conditions(&lower), Mode::Auto);
        let banner = alerts.banner(Mode::Auto, &diagnose(&lower)).unwrap();
        assert!(matches!(banner, Notice::Warning { headline, .. } if headline.contains("0.5 GB left")));
    }

    #[test]
    fn a_new_memory_cause_must_sustain_while_the_previous_one_recovers() {
        let mut alerts = Alerts::default();
        let t0 = Instant::now();
        let low = AdvisorSample { commit_left: Some(GB), ..healthy() };
        let shared = AdvisorSample { shared: usage(15 * GB, 16 * GB), commit_left: None, ..healthy() };
        for n in 0..11 {
            alerts.step(t0 + TICK * n, conditions(&low), Mode::Auto);
        }
        for n in 11..=21 {
            let expected = match n {
                11..=16 => Some(AlertKind::Memory),
                17..=20 => None,
                _ => Some(AlertKind::SharedMemory),
            };
            assert_eq!(alerts.step(t0 + TICK * n, conditions(&shared), Mode::Auto), expected);
        }
        let banner = alerts.banner(Mode::Auto, &diagnose(&shared));
        alerts.step(t0 + TICK * 22, conditions(&healthy()), Mode::Auto);
        assert_eq!(alerts.banner(Mode::Auto, &diagnose(&healthy())), banner);
    }

    #[test]
    fn pressure_and_recovery_keep_the_last_valid_vram_reading() {
        let mut alerts = Alerts::default();
        let t0 = Instant::now();
        let full = AdvisorSample { vram: usage(16 * GB, 15 * GB), ..healthy() };
        for n in 0..11 {
            alerts.step(t0 + TICK * n, conditions(&full), Mode::Auto);
        }
        let banner = alerts.banner(Mode::Auto, &diagnose(&full)).unwrap();
        let nr = AdvisorSample { vram: None, pressure_level: 2, neural_rendering: true, ..full };
        alerts.step(t0 + TICK * 11, conditions(&nr), Mode::Auto);
        assert_eq!(
            alerts.tracks[AlertKind::Vram as usize].cause,
            Some(Cause::Vram { usage: full.vram, fix: VramFix::NeuralRendering })
        );
        for (n, pressure_level) in [(12, 0), (13, 2), (14, 0), (19, 0)] {
            let sample = AdvisorSample { vram: None, pressure_level, ..healthy() };
            alerts.step_sample(t0 + TICK * n, &sample, Mode::Auto);
            assert_eq!(alerts.banner(Mode::Auto, &diagnose(&sample)).as_ref(), Some(&banner));
        }
    }

    #[test]
    fn figures_dxgi_did_not_give_are_not_made_up() {
        let s = AdvisorSample { vram: None, shared: None, pressure_level: 2, ..healthy() };
        assert_eq!(diagnose(&s), Diagnosis::VramFull { usage: None, fix: VramFix::TextureDetail });
        let [vram, memory, shared, _] = conditions(&s);
        assert_eq!(vram, Some(Cause::Vram { usage: None, fix: VramFix::TextureDetail }));
        assert_eq!((memory, shared), (None, None));
        let d = diagnose(&s);
        let limiter = d.limiter().unwrap();
        assert_eq!(limiter.figure, None);
        assert!(limiter.urgent);
        let Notice::Warning { headline, .. } = vram.unwrap().warning() else { panic!("missing VRAM warning") };
        assert_eq!(headline, "VRAM nearly full");
        // Without figures and without pressure nothing is full.
        let quiet = AdvisorSample { vram: None, shared: None, fps: Some(10.0), ..healthy() };
        assert_eq!(on(&quiet), [false; KINDS.len()]);
    }

    #[test]
    fn heavy_shader_compilation_shows_after_three_seconds() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        let shown = run(&mut alerts, t0, 7, [false, false, false, true], Mode::Auto);
        assert!(shown[..6].iter().all(Option::is_none));
        assert_eq!(shown[6], Some(AlertKind::Shaders));
    }

    #[test]
    fn a_pause_in_presenting_never_counts_towards_an_alert() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        run(&mut alerts, t0, 9, [true, false, false, false], Mode::Auto);
        alerts.pause();
        // Seconds later the problem has to last its five seconds again.
        let shown = run(&mut alerts, t0 + TICK * 30, 11, [true, false, false, false], Mode::Auto);
        assert!(shown[..10].iter().all(Option::is_none), "{shown:?}");
        assert_eq!(shown[10], Some(AlertKind::Vram));
        // A shown alert stays through a pause.
        alerts.pause();
        assert_eq!(alerts.step(t0 + TICK * 60, causes([true, false, false, false]), Mode::Auto), Some(AlertKind::Vram));
    }

    #[test]
    fn one_sample_spikes_never_flicker() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        // A spike every other tick never lasts: nothing shows.
        for n in 0..100 {
            let on = [n % 2 == 0, n % 3 == 0, false, n % 2 == 1];
            assert_eq!(alerts.step(t0 + TICK * n, causes(on), Mode::Auto), None, "tick {n}");
        }
        // Shown, a single calm sample in the problem does not clear it.
        let t1 = t0 + TICK * 100;
        let mut alerts = Alerts::default();
        run(&mut alerts, t1, 11, [true, false, false, false], Mode::Auto);
        for n in 11..60 {
            let on = [n % 4 != 0, false, false, false];
            assert_eq!(alerts.step(t1 + TICK * n, causes(on), Mode::Auto), Some(AlertKind::Vram), "tick {n}");
        }
    }

    #[test]
    fn the_highest_priority_active_alert_shows() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        // Shaders first, then the card's memory joins and outlasts it.
        run(&mut alerts, t0, 7, [false, false, false, true], Mode::Auto);
        let shown = run(&mut alerts, t0 + TICK * 7, 11, [true, false, false, true], Mode::Auto);
        assert_eq!(shown[0], Some(AlertKind::Shaders));
        assert_eq!(shown[10], Some(AlertKind::Vram));
    }

    #[test]
    fn dismissing_hides_alerts_for_the_session_in_auto() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        // Nothing shown: the key is the title's.
        assert!(!alerts.hotkey(Mode::Auto));
        run(&mut alerts, t0, 11, [true, false, false, false], Mode::Auto);
        assert_eq!(alerts.shown, Some(AlertKind::Vram));
        assert!(alerts.hotkey(Mode::Auto));
        assert_eq!(alerts.shown, None);
        // Not again this session, whatever comes.
        let shown = run(&mut alerts, t0 + TICK * 11, 40, [true, true, true, true], Mode::Auto);
        assert!(shown.iter().all(Option::is_none));
        assert!(!alerts.hotkey(Mode::Auto));
        assert!(!alerts.hotkey(Mode::Off));
    }

    #[test]
    fn always_shows_the_bar_and_the_key_toggles_it() {
        let s = healthy();
        let d = diagnose(&s);
        let mut alerts = Alerts::default();
        let t0 = Instant::now();
        alerts.step(t0, conditions(&s), Mode::Always);
        let bar = alerts.banner(Mode::Always, &d).expect("the bar");
        assert_eq!(bar, Notice::Limiter(d.limiter().unwrap()));
        assert_eq!(alerts.banner(Mode::Always, &Diagnosis::Measuring), None);
        assert_eq!(alerts.banner(Mode::Auto, &d), None);
        assert_eq!(alerts.banner(Mode::Off, &d), None);
        assert!(alerts.hotkey(Mode::Always));
        assert_eq!(alerts.banner(Mode::Always, &d), None);
        // Hidden, alerts stay hidden too.
        let full = AdvisorSample { pressure_level: 3, ..s };
        let shown: Vec<_> = (0..20).map(|n| alerts.step(t0 + TICK * n, conditions(&full), Mode::Always)).collect();
        assert!(shown.iter().all(Option::is_none));
        assert!(alerts.hotkey(Mode::Always));
        // Shown again, the alert takes the bar's place.
        assert_eq!(alerts.step(t0 + TICK * 20, conditions(&full), Mode::Always), Some(AlertKind::Vram));
        let banner = alerts.banner(Mode::Always, &diagnose(&full)).unwrap();
        let Notice::Warning { headline, detail, keys } = banner else { panic!("expected a warning") };
        assert_eq!(headline, "VRAM nearly full, 9.0 of 15.0 GB");
        assert_eq!(
            detail,
            "FPS drops, stutters and blurry textures are likely. Lower the texture quality or upscaling mode."
        );
        assert_eq!(keys, [
            KeyHint { keys: vec!["F10".into()], action: "Settings".into() },
            KeyHint { keys: vec![DISMISS_KEY.into()], action: "Dismiss".into() },
        ]);
    }

    #[test]
    fn off_never_shows_but_keeps_tracking() {
        let t0 = Instant::now();
        let mut alerts = Alerts::default();
        let shown = run(&mut alerts, t0, 20, [true, true, true, true], Mode::Off);
        assert!(shown.iter().all(Option::is_none));
        let s = AdvisorSample { pressure_level: 4, ..healthy() };
        assert_eq!(alerts.banner(Mode::Off, &diagnose(&s)), None);
        // Switched to auto mid-problem, it shows at the next sample.
        assert_eq!(alerts.step(t0 + TICK * 20, causes([true, false, false, false]), Mode::Auto), Some(AlertKind::Vram));
    }

    #[test]
    fn mode_follows_the_setting_values() {
        assert_eq!(Mode::from_setting(None), Mode::Auto);
        assert_eq!(Mode::from_setting(Some(1.0)), Mode::Auto);
        assert_eq!(Mode::from_setting(Some(2.0)), Mode::Always);
        assert_eq!(Mode::from_setting(Some(0.0)), Mode::Off);
        for mode in [Mode::Auto, Mode::Always, Mode::Off] {
            assert_eq!(Mode::from_u8(mode as u8), mode);
        }
    }

    #[test]
    fn vram_advice_names_only_enabled_features_and_always_offers_texture_quality() {
        for (neural_rendering, ray_reconstruction, feature) in [
            (false, false, "upscaling mode"),
            (false, true, "Ray Reconstruction"),
            (true, false, "Neural Rendering"),
            (true, true, "Neural Rendering"),
        ] {
            let s = AdvisorSample { pressure_level: 2, neural_rendering, ray_reconstruction, ..healthy() };
            let tip = diagnose(&s).limiter().unwrap().tip.unwrap();
            assert!(tip.contains("texture quality") && tip.contains(feature), "{tip}");
            let cause = conditions(&s)[AlertKind::Vram as usize].unwrap();
            let Notice::Warning { detail, .. } = cause.warning() else { panic!("missing warning") };
            assert!(detail.contains(&tip), "{detail}");
        }
    }

    #[test]
    fn advice_offers_settings_the_player_can_change() {
        let off = AdvisorSample { upscaling: false, ..healthy() };
        for s in [
            off,
            AdvisorSample { frame_generation: false, ..off },
            AdvisorSample { neural_rendering: true, ..off },
            AdvisorSample { gpu_busy: Some(54.0), frame_generation: false, ..off },
            AdvisorSample { pressure_level: 2, ..off },
        ] {
            let tip = diagnose(&s).limiter().unwrap().tip.unwrap();
            assert!(tip.starts_with("Turn on upscaling") && !tip.contains("mode"), "{tip}");
        }
        let cap_tip = |cap| Diagnosis::FrameCap { cap }.limiter().unwrap().tip.unwrap();
        assert_eq!(cap_tip(60), "Raise the frame rate limit in F10");
        for cap in [HIGHEST_CAP, 240] {
            assert!(!cap_tip(cap).starts_with("Raise"));
        }
    }

    #[test]
    fn every_diagnosis_and_warning_uses_plain_words() {
        fn plain(text: &str) {
            assert!(text.chars().any(|ch| ch.is_ascii_lowercase()), "{text:?}");
            for word in text.split(|c: char| !c.is_ascii_alphabetic()).filter(|word| word.len() > 1) {
                assert!(
                    matches!(word, "CPU" | "GPU" | "VRAM" | "FPS" | "GB") || word != word.to_ascii_uppercase(),
                    "{text}"
                );
            }
            let lower = text.to_ascii_lowercase();
            for old in ["resolution", "pipeline", "dlss", "texture detail", "pagefile"] {
                assert!(!lower.contains(old), "{text}");
            }
        }

        assert_eq!(Diagnosis::Measuring.limiter(), None);
        let s = healthy();
        for sample in [
            s,
            AdvisorSample { neural_rendering: true, ..s },
            AdvisorSample { frame_generation: false, ..s },
            AdvisorSample { upscaling: false, ..s },
            AdvisorSample { gpu_busy: Some(54.0), ..s },
            AdvisorSample { gpu_busy: Some(54.0), frame_generation: false, ..s },
            capped(),
            AdvisorSample { compiling: 42, ..s },
            AdvisorSample { pressure_level: 2, ..s },
            AdvisorSample { commit_left: Some(GB), ..s },
            AdvisorSample { shared: usage(15 * GB, 16 * GB), ..s },
        ] {
            let limiter = diagnose(&sample).limiter().unwrap();
            plain(&limiter.headline);
            plain(limiter.tip.as_deref().unwrap());
            if let Some(figure) = limiter.figure {
                plain(&figure);
            }
        }
        for cause in causes([true; KINDS.len()]).into_iter().flatten() {
            let Notice::Warning { headline, detail, keys } = cause.warning() else { panic!("missing warning") };
            plain(&headline);
            plain(&detail);
            for key in keys {
                plain(&key.action);
            }
        }
    }

    /// Held by the tests that change the advisor's globals.
    static GLOBALS: Mutex<()> = Mutex::new(());

    #[test]
    fn generation_tracks_visible_figures_and_advice_only() {
        let _globals = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        let gpu = |busy, fix| Some(Diagnosis::GpuBound { busy, fix });
        publish(gpu(97.0, GpuFix::UpscalingMode));
        let g = generation();
        publish(gpu(97.2, GpuFix::UpscalingMode));
        assert_eq!(generation(), g);
        publish(gpu(96.0, GpuFix::UpscalingMode));
        assert_ne!(generation(), g);
        let g = generation();
        publish(gpu(96.0, GpuFix::FrameGeneration));
        assert_ne!(generation(), g);
        let g = generation();
        publish(Some(Diagnosis::Measuring));
        assert_ne!(generation(), g);
        let g = generation();
        publish(None);
        assert_eq!(generation(), g);
    }

    #[test]
    fn reset_forgets_the_session_but_not_the_settings() {
        let _globals = GLOBALS.lock().unwrap_or_else(|e| e.into_inner());
        set_mode(Mode::Auto);
        {
            let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
            run(&mut state.alerts, Instant::now(), 11, [true, false, false, false], Mode::Auto);
        }
        let g = generation();
        assert!(hotkey());
        assert_ne!(generation(), g);
        assert!(status().contains("dismissed"));
        reset();
        assert_eq!(status(), "");
        assert_eq!(mode(), Mode::Auto);
        let state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!state.alerts.dismissed && state.alerts.shown.is_none() && state.drawn.is_none());
        assert!(state.alerts.tracks.iter().all(|t| !t.active && t.cause.is_none()));
    }
}
