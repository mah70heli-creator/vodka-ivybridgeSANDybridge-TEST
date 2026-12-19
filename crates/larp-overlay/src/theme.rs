//! The launcher's colours (`launcher/src/theme.css`), handed over at the
//! game's start in `LARP_OVERLAY_THEME`.

/// A display colour, as the launcher's CSS has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Rgb(pub [u8; 3]);

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Self([(v >> 16) as u8, (v >> 8) as u8, v as u8])
    }

    fn parse(value: &str) -> Option<Self> {
        let hex = value.strip_prefix('#').unwrap_or(value);
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u32::from_str_radix(hex, 16).ok().map(Self::hex)
    }

    fn luminance(self) -> f64 {
        let [r, g, b] = self.0.map(|channel| {
            let c = f64::from(channel) / 255.0;
            if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }

    fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.luminance(), other.luminance());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Keep the chosen ink when legible. Either black or white always reaches 4.5:1.
    fn readable_on(self, fill: Self) -> Self {
        let black = Self::hex(0);
        if self.contrast(fill) >= 4.5 {
            self
        } else if black.contrast(fill) >= 4.5 {
            black
        } else {
            Self::hex(0xffffff)
        }
    }

    /// This colour moved by `t` (0 to 1) towards `to`.
    pub fn mix(self, to: Rgb, t: f32) -> Self {
        Self(std::array::from_fn(|i| {
            let (a, b) = (f32::from(self.0[i]), f32::from(to.0[i]));
            (a + (b - a) * t).round().clamp(0.0, 255.0) as u8
        }))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// A panel's background.
    pub bg: Rgb,
    /// Cards and bars on it.
    pub panel: Rgb,
    /// Controls, and the selected row.
    pub surface: Rgb,
    pub hover: Rgb,
    pub line: Rgb,
    pub line_strong: Rgb,
    pub fg: Rgb,
    pub muted: Rgb,
    /// Tertiary captions and inactive glyphs.
    pub subtle: Rgb,
    pub accent: Rgb,
    /// Text on the accent.
    pub on_accent: Rgb,
    pub ok: Rgb,
    pub warn: Rgb,
    /// Text on the warning colour.
    pub on_warn: Rgb,
    pub danger: Rgb,
}

impl Theme {
    /// As more of the scene shows through, move secondary ink towards
    /// the theme's foreground (darker on Paper). Keep captions distinct.
    pub fn for_opacity(self, percent: u32) -> Self {
        let amount = (80 - percent.clamp(40, 80)) as f32 / 40.0;
        Self {
            muted: self.muted.mix(self.fg, amount * 0.8),
            subtle: self.subtle.mix(self.fg, amount * 0.6),
            ..self
        }
    }

    pub const EMBER: Self = Self {
        bg: Rgb::hex(0x0c0b0a),
        panel: Rgb::hex(0x141210),
        surface: Rgb::hex(0x1c1917),
        hover: Rgb::hex(0x26221f),
        line: Rgb::hex(0x2a2522),
        line_strong: Rgb::hex(0x433b35),
        fg: Rgb::hex(0xf5f2ee),
        muted: Rgb::hex(0xa89f96),
        subtle: Rgb::hex(0x736a62),
        accent: Rgb::hex(0xf97316),
        on_accent: Rgb::hex(0x140900),
        ok: Rgb::hex(0x4ade80),
        warn: Rgb::hex(0xfbbf24),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xf87171),
    };

    const OBSIDIAN: Self = Self {
        bg: Rgb::hex(0x0c0c0c),
        panel: Rgb::hex(0x121212),
        surface: Rgb::hex(0x181818),
        hover: Rgb::hex(0x222222),
        line: Rgb::hex(0x262626),
        line_strong: Rgb::hex(0x3e3e3e),
        fg: Rgb::hex(0xf2f2f2),
        muted: Rgb::hex(0xa3a3a3),
        subtle: Rgb::hex(0x6e6e6e),
        accent: Rgb::hex(0xf5f5f5),
        on_accent: Rgb::hex(0x0c0c0c),
        ok: Rgb::hex(0x7fa68a),
        warn: Rgb::hex(0xbfa06c),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xbf7575),
    };

    const PAPER: Self = Self {
        bg: Rgb::hex(0xf7f6f3),
        panel: Rgb::hex(0xfdfdfc),
        surface: Rgb::hex(0xefede8),
        hover: Rgb::hex(0xe5e2db),
        line: Rgb::hex(0xdedbd4),
        line_strong: Rgb::hex(0xb5b0a6),
        fg: Rgb::hex(0x141413),
        muted: Rgb::hex(0x52504c),
        subtle: Rgb::hex(0x827f78),
        accent: Rgb::hex(0x141413),
        on_accent: Rgb::hex(0xfdfdfc),
        ok: Rgb::hex(0x3f6b4b),
        warn: Rgb::hex(0x7e5b20),
        on_warn: Rgb::hex(0xffffff),
        danger: Rgb::hex(0x943d3d),
    };

    const VICE: Self = Self {
        bg: Rgb::hex(0x0b0714),
        panel: Rgb::hex(0x140d21),
        surface: Rgb::hex(0x1d132e),
        hover: Rgb::hex(0x291c40),
        line: Rgb::hex(0x32224c),
        line_strong: Rgb::hex(0x5a3880),
        fg: Rgb::hex(0xfff6fb),
        muted: Rgb::hex(0xc4b1d8),
        subtle: Rgb::hex(0x8771a1),
        accent: Rgb::hex(0xff4d8d),
        on_accent: Rgb::hex(0x160510),
        ok: Rgb::hex(0x2ee6c5),
        warn: Rgb::hex(0xffb454),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xff5c6c),
    };

    const OCEAN: Self = Self {
        bg: Rgb::hex(0x06111a),
        panel: Rgb::hex(0x0b1b29),
        surface: Rgb::hex(0x112638),
        hover: Rgb::hex(0x19354d),
        line: Rgb::hex(0x1f3f59),
        line_strong: Rgb::hex(0x32688f),
        fg: Rgb::hex(0xeef9ff),
        muted: Rgb::hex(0x9dc3d8),
        subtle: Rgb::hex(0x6289a1),
        accent: Rgb::hex(0x18e0d0),
        on_accent: Rgb::hex(0x04151a),
        ok: Rgb::hex(0x3ef0a8),
        warn: Rgb::hex(0xffc266),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xff667a),
    };

    const LEONIDA: Self = Self {
        bg: Rgb::hex(0x120a0d),
        panel: Rgb::hex(0x1c1015),
        surface: Rgb::hex(0x28171e),
        hover: Rgb::hex(0x362029),
        line: Rgb::hex(0x472a36),
        line_strong: Rgb::hex(0x754356),
        fg: Rgb::hex(0xfff5ee),
        muted: Rgb::hex(0xd1aeb9),
        subtle: Rgb::hex(0x966e7b),
        accent: Rgb::hex(0xff9442),
        on_accent: Rgb::hex(0x1a0a04),
        ok: Rgb::hex(0x34e0b8),
        warn: Rgb::hex(0xffd166),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xff4f79),
    };

    const ZINC: Self = Self {
        bg: Rgb::hex(0x18181b),
        panel: Rgb::hex(0x1f1f23),
        surface: Rgb::hex(0x27272c),
        hover: Rgb::hex(0x313138),
        line: Rgb::hex(0x32323a),
        line_strong: Rgb::hex(0x4d4d59),
        fg: Rgb::hex(0xf4f4f6),
        muted: Rgb::hex(0xa1a1aa),
        subtle: Rgb::hex(0x71717a),
        accent: Rgb::hex(0xf4f4f6),
        on_accent: Rgb::hex(0x18181b),
        ok: Rgb::hex(0x7ea68d),
        warn: Rgb::hex(0xc2a46e),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xc67d81),
    };

    const CHALK: Self = Self {
        bg: Rgb::hex(0xe6e6e4),
        panel: Rgb::hex(0xf0f0ee),
        surface: Rgb::hex(0xdcdcd9),
        hover: Rgb::hex(0xd0d0cc),
        line: Rgb::hex(0xc4c4c0),
        line_strong: Rgb::hex(0x92928d),
        fg: Rgb::hex(0x171717),
        muted: Rgb::hex(0x4a4a48),
        subtle: Rgb::hex(0x72726f),
        accent: Rgb::hex(0x1a1a1a),
        on_accent: Rgb::hex(0xf5f5f3),
        ok: Rgb::hex(0x386144),
        warn: Rgb::hex(0x755318),
        on_warn: Rgb::hex(0xffffff),
        danger: Rgb::hex(0x8c3838),
    };

    const INK: Self = Self {
        bg: Rgb::hex(0x000000),
        panel: Rgb::hex(0x080808),
        surface: Rgb::hex(0x111111),
        hover: Rgb::hex(0x1d1d1d),
        line: Rgb::hex(0x2c2c2c),
        line_strong: Rgb::hex(0x686868),
        fg: Rgb::hex(0xffffff),
        muted: Rgb::hex(0xc2c2c2),
        subtle: Rgb::hex(0x808080),
        accent: Rgb::hex(0xffffff),
        on_accent: Rgb::hex(0x000000),
        ok: Rgb::hex(0xffffff),
        warn: Rgb::hex(0xb8b8b8),
        on_warn: Rgb::hex(0x1a1200),
        danger: Rgb::hex(0xffffff),
    };

    /// The launcher sends `ember;accent=#f97316;...`. A named preset resets
    /// the palette. Apply overrides before choosing text for the coloured fills.
    pub fn parse(spec: &str) -> Self {
        let mut theme = Self::EMBER;
        for part in spec.split(';') {
            let (key, value) = part.split_once('=').unwrap_or(("preset", part));
            let value = value.trim();
            let key = key.trim().to_ascii_lowercase();
            if key == "preset" {
                theme = match value.to_ascii_lowercase().as_str() {
                    "ember" => Self::EMBER,
                    "obsidian" => Self::OBSIDIAN,
                    "paper" => Self::PAPER,
                    "vice" => Self::VICE,
                    "ocean" => Self::OCEAN,
                    "leonida" => Self::LEONIDA,
                    "zinc" => Self::ZINC,
                    "chalk" => Self::CHALK,
                    "ink" => Self::INK,
                    _ => continue,
                };
            } else if let Some(rgb) = Rgb::parse(value) {
                match key.as_str() {
                    "bg" => theme.bg = rgb,
                    "bg-elevated" => theme.panel = rgb,
                    "surface" => theme.surface = rgb,
                    "surface-hover" => theme.hover = rgb,
                    "border" => theme.line = rgb,
                    "border-strong" => theme.line_strong = rgb,
                    "fg" => theme.fg = rgb,
                    "fg-muted" => theme.muted = rgb,
                    "fg-subtle" => theme.subtle = rgb,
                    "accent" => theme.accent = rgb,
                    "accent-fg" => theme.on_accent = rgb,
                    "ok" => theme.ok = rgb,
                    "warn" => theme.warn = rgb,
                    "danger" => theme.danger = rgb,
                    _ => {}
                }
            }
        }
        theme.on_accent = theme.on_accent.readable_on(theme.accent);
        theme.on_warn = theme.on_warn.readable_on(theme.warn);
        theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: [&str; 9] = [
        "ember", "obsidian", "paper", "vice", "ocean", "leonida", "zinc", "chalk", "ink",
    ];

    #[test]
    fn secondary_ink_gains_contrast_only_below_default_opacity() {
        for name in PRESETS {
            let base = Theme::parse(name);
            for percent in [80, 90, 100] {
                assert_eq!(base.for_opacity(percent), base, "{name} {percent}");
            }
            let mut previous = base;
            for percent in [70, 60, 50, 40] {
                let t = base.for_opacity(percent);
                assert_eq!(Theme { muted: base.muted, subtle: base.subtle, ..t }, base);
                for bg in [base.bg, base.panel, base.surface] {
                    assert!(t.muted.contrast(bg) > previous.muted.contrast(bg), "{name} {percent}");
                    assert!(t.subtle.contrast(bg) > previous.subtle.contrast(bg), "{name} {percent}");
                    assert!(t.fg.contrast(bg) > t.muted.contrast(bg));
                    assert!(t.muted.contrast(bg) > t.subtle.contrast(bg));
                }
                previous = t;
            }
            assert_eq!(base.for_opacity(0), previous);
        }
    }

    #[test]
    fn translucent_surfaces_keep_premultiplied_edges_and_solid_ink_in_every_preset() {
        use crate::{Canvas, Point, Rect, Size, text::{Face, TextStyle}};
        for name in PRESETS {
            let t = Theme::parse(name);
            for (opacity, alpha) in [(40, 102), (80, 204), (100, 255)] {
                let mut c = Canvas::panel(Size::new(144.0, 64.0), 1.0, t.bg, opacity);
                c.surface(Rect::new(12.0, 12.0, 56.0, 40.0), 4.0, t.panel);
                c.surface(Rect::new(76.0, 12.0, 56.0, 40.0), 4.0, t.surface);
                c.text(Point::new(19.0, 39.0), "60", TextStyle::new(Face::Bold, 24.0), t.fg);
                c.circle(Point::new(100.0, 32.0), 6.0, t.accent);
                c.outline(Rect::new(0.0, 0.0, 144.0, 64.0), 10.0, 1.0, t.line);
                let p = c.finish(10.0);
                let at = |x: usize, y: usize| (p.pixels[y * 144 + x], p.alpha[y * 144 + x]);
                for (x, colour) in [(6, t.bg), (61, t.panel), (118, t.surface)] {
                    let rgb = colour.0.map(|v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8);
                    assert_eq!(at(x, 32), (rgb, alpha), "{name} {opacity}");
                }
                assert_eq!(at(100, 32), (t.accent.0, 255));
                assert_eq!(at(72, 0), (t.line.0, 255));
                assert_eq!(at(0, 0), ([0; 3], 0));
                assert!((0..10).any(|x| (1..255).contains(&at(x, 0).1)));
                assert!((15..50).any(|y| (18..55).any(|x| at(x, y) == (t.fg.0, 255))));
                assert!(p.pixels.iter().zip(&p.alpha).all(|(rgb, a)| rgb.iter().all(|v| v <= a)));
                for y in 0..10 {
                    for x in 0..10 {
                        assert_eq!(at(x, y), at(143 - x, 63 - y));
                    }
                }
            }
        }
    }

    #[test]
    fn presets_match_launcher_css() {
        let css = include_str!("../../../launcher/src/theme.css");
        for name in PRESETS {
            let selector = format!(r#":root[data-theme="{name}"]"#);
            let (_, rule) = css.split_once(&selector).unwrap_or_else(|| panic!("missing {name}"));
            let (_, rule) = rule.split_once('{').unwrap();
            let (body, _) = rule.split_once('}').unwrap();
            // Exercise every override key by starting from a different palette.
            // The launcher sends Ink as Obsidian plus every token.
            let mut spec = String::from(if name == "ink" { "obsidian" } else { "ink" });
            for declaration in body.split(';') {
                if let Some(token) = declaration.trim().strip_prefix("--") {
                    let (key, value) = token.split_once(':').unwrap();
                    assert!(Rgb::parse(value.trim()).is_some(), "{name}: {token}");
                    spec.push_str(&format!(";{key}={value}"));
                }
            }
            assert_eq!(Theme::parse(name), Theme::parse(&spec), "{name}");
        }
    }

    #[test]
    fn overrides_preserve_the_rest_of_the_preset() {
        assert_eq!(Theme::parse("paper;bg=#ffffff"), Theme { bg: Rgb::hex(0xffffff), ..Theme::PAPER });
        let theme = Theme::parse(" preset = PAPER ; BG = #F0EEDD ;fg=102030;fg-subtle=#555555");
        assert_eq!(
            theme,
            Theme {
                bg: Rgb::hex(0xf0eedd),
                fg: Rgb::hex(0x102030),
                subtle: Rgb::hex(0x555555),
                ..Theme::PAPER
            }
        );
        assert_eq!(Theme::parse("zinc;accent=#abcdef;chalk"), Theme::CHALK);
    }

    #[test]
    fn ignores_unknown_and_malformed_values() {
        assert_eq!(Theme::parse("unknown"), Theme::EMBER);
        let spec = "ink;;junk;fg=#abc;bg=1€23;warn=+00123;foo=#123456;preset=missing;ok=#000000ff";
        assert_eq!(Theme::parse(spec), Theme::INK);
    }

    #[test]
    fn preset_text_has_contrast_on_its_surfaces() {
        for name in PRESETS {
            let theme = Theme::parse(name);
            assert!(theme.on_accent.contrast(theme.accent) >= 4.5, "{name}");
            assert!(theme.on_warn.contrast(theme.warn) >= 4.5, "{name}");
            for surface in [theme.bg, theme.panel, theme.surface, theme.hover] {
                assert!(theme.muted.contrast(surface) >= 4.5, "{name} on {surface:?}");
                assert!(theme.warn.contrast(surface) >= 4.5, "{name} warning on {surface:?}");
            }
        }
    }

    #[test]
    fn custom_fills_keep_legible_ink_and_replace_low_contrast_ink() {
        let theme = Theme::parse("ember;accent-fg=#ffffee;accent=#111111;warn=#111111");
        assert_eq!(theme.on_accent, Rgb::hex(0xffffee));
        assert_eq!(theme.on_warn, Rgb::hex(0xffffff));

        let theme = Theme::parse("paper;accent=#777777;accent-fg=#ffffff;warn=#eeeeee");
        assert_eq!(theme.on_accent, Rgb::hex(0));
        assert_eq!(theme.on_warn, Rgb::hex(0));
    }
}
