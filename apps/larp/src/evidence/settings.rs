//! Freeze launch options before title code or live menu edits can change them.
use super::{Device, quote};
use anyhow::{Context, Result, bail, ensure};
use larp_game::settings::{self, SETTINGS, Setting, Target};
use larp_gpu::{console::Console, dlss};
use std::collections::BTreeMap;

fn choice(s: &Setting, t: &str) -> Option<f64> {
    s.choices
        .iter()
        .find(|c| c.text.eq_ignore_ascii_case(t))
        .map(|c| c.value)
}

fn ini_value(s: &Setting, t: &str) -> Option<f64> {
    choice(s, t).or_else(|| {
        let n = t.parse::<f64>().ok()?;
        s.choices
            .iter()
            .find(|c| (c.value - n).abs() < 1e-4)
            .map(|c| c.value)
    })
}

// Mirror the private larp_hle::settings::env numeric policies. The choice
// tables, aliases for defaults, resolution, reach and HDR parsers are shared.
fn override_value(s: &Setting, text: &str) -> Option<f64> {
    let t = text.trim();
    let num = || t.parse::<f64>().ok();
    match s.target {
        Target::UpscalerScale => num().filter(|v| (0.33..=1.0).contains(v)),
        Target::Field { .. } => t
            .parse::<u32>()
            .ok()
            .filter(|v| (1..=1000).contains(v))
            .map(f64::from),
        Target::OutputSize { .. } => settings::output_choice(t).map(|(w, h)| settings::size(w, h)),
        Target::Upscaler | Target::FrameGenerator => match t {
            "0" | "3" if s.target == Target::Upscaler => num(),
            "1" | "2" => num(),
            _ => choice(s, t),
        },
        Target::Sharpening if t.eq_ignore_ascii_case("off") => Some(0.0),
        Target::Sharpening => num().filter(|v| (0.0..=1.0).contains(v)),
        Target::Sharpener if matches!(t, "0" | "1" | "2") => num(),
        Target::FrameWarpReach => larp_gpu::framewarp::parse_reach_env(t).map(f64::from),
        Target::FrameGeneration => match t {
            "0" => Some(0.0),
            "1" | "2" => Some(1.0),
            "3" => Some(2.0),
            "4" => Some(3.0),
            _ => choice(s, t),
        },
        Target::TextureDetail | Target::FirstPerson
            if matches!(t, "0" | "1") || (s.target == Target::TextureDetail && t == "2") =>
        {
            num()
        }
        Target::RayReconstruction | Target::ScreenEffect(_) | Target::Hdr => {
            match t.to_ascii_lowercase().as_str() {
                "0" | "off" | "false" | "no" => Some(0.0),
                "1" | "on" | "true" | "yes" => Some(1.0),
                _ => None,
            }
        }
        Target::DisplayMode => match t.to_ascii_lowercase().as_str() {
            "windowed" | "window" | "0" => Some(0.0),
            "borderless"
            | "borderless-fullscreen"
            | "borderless_fullscreen"
            | "fullscreen"
            | "exclusive"
            | "1" => Some(1.0),
            _ => None,
        },
        Target::DrawScale | Target::CrowdDensity | Target::TrafficDensity => {
            let n = if let Some(p) = t.strip_suffix('%') {
                p.trim().parse::<f64>().ok()? / 100.0
            } else {
                num()?
            };
            let min = if s.target == Target::DrawScale {
                0.2
            } else {
                0.0
            };
            (min..=1.5).contains(&n).then_some(n)
        }
        Target::HdrPaperWhite => larp_gpu::hdr::parse_paper_white(t).map(f64::from),
        _ => choice(s, t),
    }
}

#[test]
fn numeric_nis_override_matches_named_sharpener() {
    let resolve = |value: &str| {
        Settings::resolve("", Console::SeriesX, |key| {
            (key == "LARP_SHARPENER").then(|| value.to_owned())
        })
        .unwrap()
    };
    let numeric = resolve("2");
    assert_eq!(numeric.fields["overrides"], resolve("nis").fields["overrides"]);
    assert_ne!(numeric.fields["overrides"], "[]");
}

fn weather(track: Option<&str>, fix: Option<&str>) -> Result<&'static str> {
    match (track.map(str::trim), fix.map(str::trim)) {
        (None, None) => Ok("track"),
        (None, Some("0" | "false" | "off")) => Ok("off"),
        (None, Some("1" | "true" | "on")) => Ok("on"),
        (Some(t), Some("1" | "true" | "on")) if !t.is_empty() => Ok("rain"),
        _ => bail!("ambiguous evidence weather"),
    }
}

pub(super) struct Settings {
    pub requested: Option<u32>,
    pub(super) size: Option<(u32, u32)>,
    fields: BTreeMap<&'static str, String>,
}

impl Settings {
    pub fn resolve(
        ini: &str,
        console: Console,
        env: impl Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        ensure!(!ini.contains('\0'), "invalid settings file");
        let mut file = BTreeMap::new();
        for line in ini.trim_start_matches('\u{feff}').lines() {
            let line = line.split([';', '#']).next().unwrap_or_default().trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if SETTINGS.iter().any(|s| s.key == k.trim() && !s.at_launch()) {
                ensure!(
                    file.insert(k.trim(), v.trim()).is_none(),
                    "duplicate setting {k}"
                );
            }
        }
        let mut values = BTreeMap::new();
        let mut overrides = BTreeMap::new();
        for s in SETTINGS {
            if matches!(
                s.target,
                Target::StickSensitivity(_)
                    | Target::StickCurve(_)
                    | Target::PanelScale
                    | Target::PerfAlerts
                    | Target::RainFix
            ) {
                continue;
            }
            let from_env = s.env.and_then(&env).and_then(|v| override_value(s, &v));
            let value = if let Some(v) = from_env {
                v
            } else if let Some(&t) = file.get(s.key).filter(|t| !s.is_default_value(t)) {
                ini_value(s, t).with_context(|| format!("invalid setting {}", s.key))?
            } else {
                continue;
            };
            match s.key {
                "resolution"
                | "upscaler_mode"
                | "graphics_quality_preset"
                | "upscaler"
                | "ray_reconstruction"
                | "frame_generation"
                | "frame_rate"
                | "hdr" => {
                    values.insert(s.key, value);
                }
                _ => {
                    let text = s
                        .choices
                        .iter()
                        .find(|c| (c.value - value).abs() < 1e-4)
                        .map_or_else(|| value.to_string(), |c| c.text.to_owned());
                    overrides.insert(s.key, quote(&format!("{}={text}", s.key)));
                }
            }
        }
        let modes = SETTINGS
            .iter()
            .find(|s| s.target == Target::UpscalerScale)
            .context("missing scale choices")?;
        // The default is f32. Recover the table's exact ratio only for that
        // default, never for an explicit f64 near a named mode.
        let scale = values.get("upscaler_mode").copied().unwrap_or_else(|| {
            let default = dlss::default_scale(console);
            modes
                .choices
                .iter()
                .find(|c| c.value as f32 == default)
                .map_or(f64::from(default), |c| c.value)
        });
        let quality = modes
            .choices
            .iter()
            .find(|c| c.value == scale)
            .map_or("custom", |c| c.text);
        let preset = values
            .get("graphics_quality_preset")
            .map_or_else(|| "default".to_owned(), ToString::to_string);
        let enabled = |key| values.get(key).is_some_and(|&v| v != 0.0);
        let sync = env("LARP_VSYNC")
            .is_some_and(|t| matches!(t.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
        let lazy =
            env("LARP_LAZY_PIPELINES").is_some_and(|t| matches!(t.trim(), "1" | "on" | "true"));
        let weather = weather(
            env("LARP_WEATHER").as_deref(),
            env("LARP_RAIN_FIX").as_deref(),
        )?;
        let profile = match console {
            Console::SeriesX => "series-x",
            Console::SeriesS => "series-s",
        };
        let fields = BTreeMap::from([
            (
                "internalScale",
                ((scale * 100.0).round() as u32).to_string(),
            ),
            ("quality", quote(&quality.to_ascii_lowercase())),
            ("preset", quote(&preset)),
            ("profile", quote(profile)),
            ("rr", enabled("ray_reconstruction").to_string()),
            ("fg", enabled("frame_generation").to_string()),
            (
                "frameCap",
                (values.get("frame_rate").copied().unwrap_or(0.0) as u32).to_string(),
            ),
            ("hdr", enabled("hdr").to_string()),
            ("sync", sync.to_string()),
            ("lazy", lazy.to_string()),
            ("weather", quote(weather)),
            ("time", quote("track")),
            (
                "overrides",
                format!(
                    "[{}]",
                    overrides.into_values().collect::<Vec<_>>().join(",")
                ),
            ),
        ]);
        Ok(Self {
            requested: values.get("upscaler").map(|v| *v as u32),
            size: values.get("resolution").copied().map(settings::size_of),
            fields,
        })
    }

    pub fn canonical(
        mut self,
        (name, driver, vram, backend): Device,
        output: Option<(u32, u32)>,
    ) -> Result<String> {
        let (w, h) = self.size.or(output).context("startup output unavailable")?;
        let adapter = name.split('\0').next().unwrap_or_default().trim();
        ensure!(
            w > 0 && h > 0 && !adapter.is_empty() && vram >= 7500,
            "missing startup hardware or resolution"
        );
        ensure!(
            driver.split('.').count() == 4
                && driver.split('.').all(|p| !p.is_empty()
                    && p.bytes().all(|b| b.is_ascii_digit())
                    && p.parse::<u16>().is_ok())
                && driver != "0.0.0.0",
            "invalid UMD version"
        );
        let upscaler = match backend {
            dlss::OWN => "off",
            dlss::DLSS => "dlss",
            dlss::FSR => "fsr",
            dlss::XESS => "xess",
            _ => bail!("unknown upscaler"),
        };
        self.fields.extend([
            ("width", w.to_string()),
            ("height", h.to_string()),
            ("adapter", quote(adapter)),
            ("driver", quote(&driver)),
            ("vramMB", vram.to_string()),
            ("upscaler", quote(upscaler)),
        ]);
        ensure!(self.fields.len() == 19, "incomplete settings");
        let fields = self
            .fields
            .into_iter()
            .map(|(k, v)| format!("\"{k}\":{v}"))
            .collect::<Vec<_>>();
        Ok(format!("{{{}}}", fields.join(",")))
    }
}
