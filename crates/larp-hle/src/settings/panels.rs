//! Host-only F10 settings. Share the existing PanelScale target's live,
//! out-of-block routing. The key selects the individual panel property.

use super::{Setting, Target, When, layer_default};
use larp_game::settings::{Choice, Page};
use larp_gpu::overlay::{self, PanelPosition};

macro_rules! percentages {
    ($($n:literal),+) => {
        &[$(Choice { text: concat!(stringify!($n), "%"), value: $n as f64 / 100.0 }),+]
    };
}

pub(super) const EXTRA: &[Setting] = &[
    Setting {
        key: "panel_position",
        page: Page::Picture,
        label: "Performance overlay position",
        about: "Choose which corner of the screen shows F9.",
        target: Target::PanelScale,
        choices: &[
            Choice { text: "top-left", value: PanelPosition::TopLeft as u32 as f64 },
            Choice { text: "top-right", value: PanelPosition::TopRight as u32 as f64 },
            Choice { text: "bottom-left", value: PanelPosition::BottomLeft as u32 as f64 },
            Choice { text: "bottom-right", value: PanelPosition::BottomRight as u32 as f64 },
        ],
        when: When::Now,
        env: Some("LARP_PANEL_POSITION"),
    },
    Setting {
        key: "menu_scale",
        page: Page::Picture,
        label: "Settings menu size",
        about: "Resize the F10 menu and its text. The menu stays centered.",
        target: Target::PanelScale,
        choices: percentages!(75, 80, 85, 90, 95, 100, 105, 110, 115),
        when: When::Now,
        env: Some("LARP_MENU_SCALE"),
    },
    Setting {
        key: "overlay_opacity",
        page: Page::Picture,
        label: "Overlay opacity",
        about: "Lower values show more of the game behind F9, F10 and notices. Text stays solid.",
        target: Target::PanelScale,
        choices: percentages!(40, 45, 50, 55, 60, 65, 70, 75, 80, 85, 90, 95, 100),
        when: When::Now,
        env: Some("LARP_OVERLAY_OPACITY"),
    },
];

pub(super) fn apply(def: &Setting, value: Option<f64>) {
    let value = value.unwrap_or_else(|| {
        def.choices.iter().find(|c| Some(c.text) == layer_default(def)).unwrap().value
    });
    let percent = (value * 100.0).round() as u32;
    match def.key {
        "panel_position" => overlay::ask_panel_position(PanelPosition::from_index(value as u32)),
        "overlay_opacity" => overlay::ask_overlay_opacity(percent),
        "menu_scale" => overlay::ask_menu_scale(percent),
        "panel_scale" => overlay::ask_panel_scale(percent),
        _ => unreachable!("unknown panel property"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{parse, parse_panel_scale_env};

    #[test]
    fn percentage_ranges_and_all_file_choices_are_unambiguous() {
        for def in EXTRA {
            assert_eq!(parse(def, "default"), Some(None));
            assert_eq!(parse(def, "unknown"), None);
            assert!(def.choices.iter().any(|c| Some(c.text) == layer_default(def)));
            for (i, choice) in def.choices.iter().enumerate() {
                assert_eq!(parse(def, choice.text), Some(Some(i)));
            }
            if def.key == "panel_position" {
                assert_eq!(parse(def, "middle"), None);
                continue;
            }
            let (lo, hi) = if def.key == "menu_scale" { (75, 115) } else { (40, 100) };
            for n in lo..=hi {
                let factor = f64::from(n) / 100.0;
                for text in [format!("{n}"), format!("{n}%"), factor.to_string()] {
                    assert_eq!(parse_panel_scale_env(&text, lo, hi), Some(factor));
                }
                assert_eq!(parse(def, &format!("{n}%")).is_some(), n % 5 == 0);
            }
            for text in [format!("{}%", lo - 1), format!("{}", hi + 1), "NaN".into(), "inf".into()] {
                assert_eq!(parse_panel_scale_env(&text, lo, hi), None);
            }
        }
    }
}
