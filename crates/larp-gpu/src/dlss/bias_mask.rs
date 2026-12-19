//! Isolate the two sources of DLSS history rejection when diagnosing shimmer.
//! Inspired by ZerefDragnee1l's LarpCity #1558. VODKA normally supplies the
//! title mask to SR and RR, with a luminance fallback only for RR.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Auto,
    Disabled,
    Title,
    Fallback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    None,
    Title,
    Luminance,
}

impl Policy {
    fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "0" | "off" | "false" => Self::Disabled,
            "title" => Self::Title,
            "fallback" => Self::Fallback,
            _ => Self::Auto,
        }
    }

    fn title_allowed(self) -> bool {
        matches!(self, Self::Auto | Self::Title)
    }

    fn select(self, rr: bool, title: bool, fallback: bool) -> Source {
        if title && self.title_allowed() {
            Source::Title
        } else if rr && fallback && matches!(self, Self::Auto | Self::Fallback) {
            Source::Luminance
        } else {
            Source::None
        }
    }
}

fn policy() -> Policy {
    static MODE: OnceLock<Policy> = OnceLock::new();
    *MODE.get_or_init(|| Policy::parse(&std::env::var("LARP_DLSS_BIAS_MASK").unwrap_or_default()))
}

pub(super) fn use_title() -> bool {
    policy().title_allowed()
}

pub(super) fn for_dispatch(
    rr: bool,
    title: Option<*mut c_void>,
    fallback: Option<*mut c_void>,
) -> Option<*mut c_void> {
    static SEEN: AtomicU32 = AtomicU32::new(0);
    let mode = policy();
    let source = mode.select(rr, title.is_some(), fallback.is_some());
    // At most one record per distinct path and source, even when RR toggles.
    let bit = 1 << (source as u32 + 3 * u32::from(rr));
    if SEEN.load(Relaxed) & bit == 0 && SEEN.fetch_or(bit, Relaxed) & bit == 0 {
        tracing::info!(rr, ?mode, ?source, "DLSS: current color bias mask");
    }
    match source {
        Source::Title => title,
        Source::Luminance => fallback,
        Source::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_uses_the_title_then_rr_luminance() {
        for setting in ["", "1", "auto", "unexpected"] {
            let mode = Policy::parse(setting);
            for rr in [false, true] {
                assert_eq!(mode.select(rr, true, true), Source::Title);
                assert_eq!(mode.select(rr, false, false), Source::None);
            }
            assert_eq!(mode.select(true, false, true), Source::Luminance);
            assert_eq!(mode.select(false, false, true), Source::None);
        }
    }

    #[test]
    fn isolation_does_not_silently_reenable_the_other_mask() {
        for setting in ["0", " OFF ", "false"] {
            let mode = Policy::parse(setting);
            assert!(!mode.title_allowed());
            assert_eq!(mode.select(true, true, true), Source::None);
            assert_eq!(mode.select(false, true, false), Source::None);
        }
        let title = Policy::parse("title");
        assert_eq!(title.select(true, false, true), Source::None);
        assert_eq!(title.select(false, true, false), Source::Title);
        let fallback = Policy::parse("fallback");
        assert!(!fallback.title_allowed());
        assert_eq!(fallback.select(true, true, true), Source::Luminance);
        assert_eq!(fallback.select(false, true, true), Source::None);
    }
}
