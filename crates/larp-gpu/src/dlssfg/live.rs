//! What frame generation can do in this session, for the F10 menu. Each
//! generator is settled while the game starts, so a choice made later can be
//! saved and still have nothing to run on. The menu words what this returns.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use super::{DLSS_MOST_SETTLED, GAVE_UP, Generator, MOST_GENERATED, OFFERED, most_now};
use crate::streamline::{self, Cause};

/// The generators F10 offers. XeSS is not a [`Generator`]: its swap chain
/// presents instead of the layer's ([`crate::xefg`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Dlss,
    Fsr,
    Xess,
}

impl Backend {
    pub const ALL: [Backend; 3] = [Backend::Dlss, Backend::Fsr, Backend::Xess];

    /// From the setting's number (`frame_generator`).
    pub fn from_setting(value: f64) -> Option<Backend> {
        Backend::ALL.into_iter().find(|b| b.setting() == value)
    }

    pub fn setting(self) -> f64 {
        self as u8 as f64 + 1.0
    }

    pub fn name(self) -> &'static str {
        match self {
            Backend::Dlss => "DLSS",
            Backend::Fsr => "FSR",
            Backend::Xess => "XeSS",
        }
    }
}

/// What the last presents really showed: the generator and its rate in one
/// value, so a reader never pairs one generator with another's rate. The
/// count asked for is elsewhere ([`super::generated_each`]) and stays up
/// through a pause.
pub(crate) struct Observed(AtomicU32);

pub(crate) static OBSERVED: Observed = Observed::new();

impl Observed {
    const fn new() -> Self {
        Observed(AtomicU32::new(0))
    }

    /// Generated frames were shown, `rate` pictures to each of the title's.
    /// A rate of one is none.
    pub(crate) fn shown(&self, backend: Backend, rate: u32) {
        let rate = rate.min(MOST_GENERATED + 1);
        self.0.store(if rate < 2 { 0 } else { (backend as u32) << 8 | rate }, Relaxed);
    }

    /// Nothing is generated: off, paused, failed, or about to be resized.
    pub(crate) fn clear(&self) {
        self.0.store(0, Relaxed);
    }

    pub(super) fn get(&self) -> Option<(Backend, u32)> {
        let seen = self.0.load(Relaxed);
        (seen != 0).then(|| (Backend::ALL[(seen >> 8) as usize], seen & 0xff))
    }
}

/// Why a generator cannot run in this session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    /// It is installed, but only a start can load it.
    Startup,
    /// XeSS was chosen at startup, which keeps the others out.
    XessChosen,
    /// RTX 20/30 without the unlocker or the INT8 package's hook.
    NeedsUnlock,
    NotInstalled,
    RequiresNvidia,
    /// Given up after errors.
    Stopped,
    /// The layer did not take over the game's upscaler at startup.
    NoUpscaler,
    GameBuild,
    /// With what the player can do about it.
    Unsupported(&'static str),
}

impl Blocked {
    /// A restart loads it, with the launcher set up for it.
    pub fn restart(self) -> bool {
        matches!(self, Blocked::Startup | Blocked::XessChosen | Blocked::NeedsUnlock | Blocked::Stopped)
    }
}

/// [`Blocked`] for the menu and the sentence for the log.
#[derive(Clone, Debug)]
pub(super) struct Refusal {
    pub blocked: Blocked,
    pub why: String,
}

/// The highest rate a generator runs at (2 to 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap {
    pub most: u32,
    /// False until the generator has run and said so: Streamline can report
    /// 2x on a 4x card before its first generated frame.
    pub known: bool,
}

/// What DLSS frame generation runs on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DlssStack {
    #[default]
    Native,
    Int8,
    Unlocker,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Live {
    /// By [`Backend`].
    pub generators: [Result<Cap, Blocked>; 3],
    /// What Auto generates with now.
    pub auto: Option<Backend>,
    pub dlss_stack: DlssStack,
    /// Seen generating at the last present, and the rate ([`Observed`]).
    pub running: Option<(Backend, u32)>,
    /// The layer's upscaler is on. Its dispatch feeds every generator, so
    /// none is [`Live::ready`] without it.
    pub upscaling: bool,
}

impl Default for Live {
    fn default() -> Self {
        Live {
            generators: [Err(Blocked::NoUpscaler); 3],
            auto: None,
            dlss_stack: DlssStack::Native,
            running: None,
            upscaling: false,
        }
    }
}

impl Live {
    pub fn of(&self, backend: Backend) -> Result<Cap, Blocked> {
        self.generators[backend as usize]
    }

    /// Intel's swap chain presents, so XeSS is the only generator until a restart.
    pub fn xess_presents(&self) -> bool {
        self.of(Backend::Xess).is_ok()
    }

    pub fn ready(&self) -> impl Iterator<Item = Backend> + '_ {
        Backend::ALL.into_iter().filter(move |&b| self.upscaling && self.of(b).is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Xess {
    /// With the highest rate Intel's library offers on this GPU.
    Presents(u32),
    Failed,
    Idle { installed: bool },
}

/// `dlss` and `fsr` are the most frames each generates to one of the game's.
fn assess(dlss: Result<(u32, bool), Blocked>, fsr: Result<u32, Blocked>, xess: Xess) -> Live {
    let (dlss, fsr) = if matches!(xess, Xess::Presents(_)) {
        // Keep a lasting reason, which a restart would not change.
        let out = |blocked: Option<Blocked>| Err(blocked.filter(|b| !b.restart()).unwrap_or(Blocked::XessChosen));
        (out(dlss.err()), out(fsr.err()))
    } else {
        (
            dlss.map(|(most, known)| Cap { most: most + 1, known: known || most == MOST_GENERATED }),
            fsr.map(|most| Cap { most: most + 1, known: true }),
        )
    };
    let xess = match xess {
        Xess::Presents(most) => Ok(Cap { most: most.min(MOST_GENERATED + 1), known: true }),
        Xess::Failed => Err(Blocked::Unsupported("XeSS could not start in this session. The log has the details.")),
        Xess::Idle { installed: true } => Err(Blocked::Startup),
        Xess::Idle { installed: false } => Err(Blocked::NotInstalled),
    };
    let generators = [dlss, fsr, xess];
    // The order of `default_generator`, after XeSS when it presents.
    let auto = [Backend::Xess, Backend::Dlss, Backend::Fsr].into_iter().find(|&b| generators[b as usize].is_ok());
    Live { generators, auto, ..Live::default() }
}

/// Why Streamline has no DLSS frame generation. `hooked`: the card does it
/// natively, or through the unlocker or the INT8 package.
fn dlss_cause(nvidia: bool, xess_chosen: bool, cause: Option<Cause>, hooked: bool) -> Blocked {
    if !nvidia {
        return Blocked::RequiresNvidia;
    }
    if xess_chosen {
        return Blocked::XessChosen;
    }
    // Results of sl_result.h, as in `streamline::support_error`.
    match cause {
        Some(Cause::Files) => Blocked::NotInstalled,
        Some(Cause::Unsupported(2)) => Blocked::Unsupported("DLSS needs a newer NVIDIA driver. Update it, then restart the game."),
        Some(Cause::Unsupported(3)) => Blocked::Unsupported("DLSS needs a newer Windows. Update it, then restart the PC."),
        Some(Cause::Unsupported(4)) => {
            Blocked::Unsupported("Turn on hardware-accelerated GPU scheduling in Windows, then restart the PC.")
        }
        Some(Cause::Unsupported(6 | 7)) if !hooked => Blocked::NeedsUnlock,
        Some(Cause::Unsupported(_)) => Blocked::Unsupported("This GPU or driver does not support DLSS frame generation."),
        Some(Cause::Other) | None => Blocked::Unsupported("DLSS could not start in this session. The log has the details."),
    }
}

pub(super) fn dlss_blocked() -> Blocked {
    dlss_cause(
        crate::vendor::nvidia(),
        crate::xefg::on(),
        streamline::refused(),
        crate::vendor::blackwell_gpu() || streamline::dlss_fg_unlocker_active(),
    )
}

fn offered(generator: Generator) -> Result<u32, Blocked> {
    if GAVE_UP[generator.index()].get().is_some() {
        return Err(Blocked::Stopped);
    }
    match OFFERED[generator.index()].get() {
        Some(Ok(most)) => Ok(most_now(generator, *most)),
        Some(Err(refusal)) => Err(refusal.blocked),
        None => Err(Blocked::NoUpscaler),
    }
}

/// How every generator stands now.
pub fn live() -> Live {
    let xess = if crate::xefg::presents() {
        Xess::Presents(crate::xefg::most())
    } else if crate::xefg::failed() {
        Xess::Failed
    } else {
        Xess::Idle { installed: crate::xefg::installed() }
    };
    let known = DLSS_MOST_SETTLED.load(Relaxed) || streamline::stepped_down_max().is_some();
    Live {
        dlss_stack: if streamline::mfg_unlocker_resident() {
            DlssStack::Unlocker
        } else if streamline::dlss_fg_unlocker_active() {
            DlssStack::Int8
        } else {
            DlssStack::Native
        },
        running: OBSERVED.get(),
        upscaling: crate::dlss::on(),
        ..assess(offered(Generator::Dlss).map(|most| (most, known)), offered(Generator::Fsr), xess)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: Xess = Xess::Idle { installed: true };

    #[test]
    fn auto_resolves_only_to_a_generator_that_can_run() {
        let no = Err(Blocked::NeedsUnlock);
        for (dlss, fsr, xess, auto) in [
            (Ok((1, true)), Ok(1), IDLE, Some(Backend::Dlss)),
            (no, Ok(1), IDLE, Some(Backend::Fsr)),
            (Err(Blocked::Stopped), Ok(1), IDLE, Some(Backend::Fsr)),
            (Err(Blocked::RequiresNvidia), Err(Blocked::NotInstalled), IDLE, None),
            (no, Ok(1), Xess::Presents(2), Some(Backend::Xess)),
            (no, Ok(1), Xess::Failed, Some(Backend::Fsr)),
        ] {
            let live = Live { upscaling: true, ..assess(dlss, fsr, xess) };
            assert_eq!(live.auto, auto, "{live:?}");
            assert!(live.auto.is_none_or(|b| live.of(b).is_ok()));
            assert_eq!(live.ready().count() == 0, auto.is_none());
            // Without the upscaler nothing can generate now.
            assert_eq!(Live { upscaling: false, ..live }.ready().count(), 0);
        }
    }

    #[test]
    fn caps_are_claimed_only_once_the_generator_has_said_them() {
        for (most, settled, cap) in [
            (1, false, Cap { most: 2, known: false }), // RTX 50 before its first generated frame
            (1, true, Cap { most: 2, known: true }),   // RTX 40 without the unlocker
            (3, false, Cap { most: 4, known: true }),
        ] {
            assert_eq!(assess(Ok((most, settled)), Ok(1), IDLE).of(Backend::Dlss), Ok(cap));
        }
        let fsr = assess(Err(Blocked::NeedsUnlock), Ok(1), IDLE).of(Backend::Fsr);
        assert_eq!(fsr, Ok(Cap { most: 2, known: true }));
        for most in [2, 4] {
            let live = assess(Ok((1, true)), Ok(1), Xess::Presents(most));
            assert_eq!(live.of(Backend::Xess), Ok(Cap { most, known: true }));
        }
    }

    #[test]
    fn xess_is_exclusive_and_loads_only_at_startup() {
        let live = assess(Ok((3, true)), Ok(1), Xess::Presents(2));
        assert!(live.xess_presents());
        assert_eq!(live.of(Backend::Dlss), Err(Blocked::XessChosen));
        assert_eq!(live.of(Backend::Fsr), Err(Blocked::XessChosen));
        // A restart would not bring these, so it must not be suggested.
        let amd = assess(Err(Blocked::RequiresNvidia), Err(Blocked::NotInstalled), Xess::Presents(2));
        assert_eq!(amd.of(Backend::Dlss), Err(Blocked::RequiresNvidia));
        assert_eq!(amd.of(Backend::Fsr), Err(Blocked::NotInstalled));

        assert_eq!(assess(Ok((1, true)), Ok(1), IDLE).of(Backend::Xess), Err(Blocked::Startup));
        let missing = assess(Ok((1, true)), Ok(1), Xess::Idle { installed: false });
        assert_eq!(missing.of(Backend::Xess), Err(Blocked::NotInstalled));
        assert!(!missing.xess_presents());
    }

    #[test]
    fn dlss_reasons_follow_streamline_and_the_loaded_hooks() {
        let six = Some(Cause::Unsupported(6));
        // RTX 20/30 started without a hook, the reported F10 failure.
        assert_eq!(dlss_cause(true, false, six, false), Blocked::NeedsUnlock);
        assert_eq!(dlss_cause(true, false, Some(Cause::Unsupported(7)), false), Blocked::NeedsUnlock);
        // With a hook, or on RTX 50, the unlocker is not the remedy.
        assert!(matches!(dlss_cause(true, false, six, true), Blocked::Unsupported(_)));
        assert_eq!(dlss_cause(true, false, Some(Cause::Files), false), Blocked::NotInstalled);
        assert_eq!(dlss_cause(true, true, None, false), Blocked::XessChosen);
        for cause in [None, six, Some(Cause::Files)] {
            assert_eq!(dlss_cause(false, false, cause, false), Blocked::RequiresNvidia);
        }
        for (result, word) in [(2, "driver"), (3, "Windows"), (4, "scheduling")] {
            let Blocked::Unsupported(advice) = dlss_cause(true, false, Some(Cause::Unsupported(result)), false) else {
                panic!("{result}")
            };
            assert!(advice.contains(word), "{advice}");
        }
    }

    #[test]
    fn an_observation_keeps_the_generator_and_its_rate_together() {
        let seen = Observed::new();
        assert_eq!(seen.get(), None);
        for backend in Backend::ALL {
            for rate in 2..=4 {
                seen.shown(backend, rate);
                assert_eq!(seen.get(), Some((backend, rate)));
            }
            // One picture to each of the title's is no generation.
            seen.shown(backend, 1);
            assert_eq!(seen.get(), None);
            seen.shown(backend, 2);
            seen.clear();
            assert_eq!(seen.get(), None);
        }

        // Switching generators never shows one with the other's rate.
        let (dlss, fsr) = ((Backend::Dlss, 4), (Backend::Fsr, 2));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..20_000 {
                    seen.shown(dlss.0, dlss.1);
                    seen.shown(fsr.0, fsr.1);
                    seen.clear();
                }
            });
            for _ in 0..20_000 {
                let got = seen.get();
                assert!(got.is_none_or(|got| got == dlss || got == fsr), "{got:?}");
            }
        });
    }

    #[test]
    fn the_settings_numbers_name_the_same_generators() {
        for (value, backend) in [(1.0, Backend::Dlss), (2.0, Backend::Fsr), (3.0, Backend::Xess)] {
            assert_eq!(Backend::from_setting(value), Some(backend));
            assert_eq!(backend.setting(), value);
        }
        assert_eq!(Backend::from_setting(0.0), None);
    }
}
