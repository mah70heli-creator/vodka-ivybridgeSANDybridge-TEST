//! The in-game overlays, drawn on the processor: the F9 performance panel
//! ([`perf`]), the F10 settings ([`settings`]) and the notices at the top of
//! the picture ([`notice`]).
//!
//! Each panel is a plain value (a *view*) that its owner fills in. A view
//! says how large it is, draws itself into a [`Picture`] at any scale, and
//! the settings also say what lies under the pointer. Nothing here knows
//! about D3D12, windows, files or the game: `larp-gpu` blends the pictures
//! into the frame and `larp-hle` fills the settings.
//!
//! Lengths are in design units: pixels of a 1280 x 720 picture.

pub mod canvas;
pub mod geometry;
pub mod notice;
pub mod perf;
pub mod settings;
pub mod text;
pub mod theme;
pub mod widgets;

pub use canvas::{Canvas, Picture};
pub use geometry::{Point, Rect, Size};
pub use notice::Notice;
pub use perf::PerfView;
pub use settings::SettingsView;
pub use theme::{Rgb, Theme};

/// A number with its thousands separated: "3,798".
pub fn count(value: u64) -> String {
    let mut digits = value.to_string();
    let mut end = digits.len();
    while end > 3 {
        end -= 3;
        digits.insert(end, ',');
    }
    digits
}

/// What holds the frame rate back, in words, and what helps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limiter {
    /// "GPU is the limit".
    pub headline: String,
    /// The figure behind it: "97% busy".
    pub figure: Option<String>,
    /// What to do: "Turn on frame generation or lower the upscaling mode".
    pub tip: Option<String>,
    /// A problem (memory), not only the current limit.
    pub urgent: bool,
}

/// A key and what it does: "F11", "Dismiss".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyHint {
    pub keys: Vec<String>,
    pub action: String,
}

/// The card's memory in use, against the target the layer aims to stay
/// under (or the budget where there is none).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Vram {
    pub used: u64,
    pub target: Option<u64>,
    pub budget: u64,
    /// What holds it, largest first. Drawn as segments of the bar.
    pub pools: Vec<Pool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pool {
    pub name: String,
    pub bytes: u64,
}
