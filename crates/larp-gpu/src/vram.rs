//! Shared by the runtime advisor and launcher diagnostics. All costs are MiB.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Deserialize)]
pub(crate) struct Model {
    reserve_percent: i64,
    reserve_min: i64,
    reserve_max: i64,
    split: i64,
    series_s: [i64; 2],
    series_x: [i64; 2],
    pro: [i64; 2],
    amd: [i64; 2],
    texture_one: [i64; 2],
    texture_two: [i64; 2],
    output_pixels: f64,
    internal_pixels: f64,
    output_rate: f64,
    output_min: i64,
    output_max: i64,
    internal_rate: f64,
    internal_min: i64,
    internal_max: i64,
    scales: BTreeMap<String, [f64; 2]>,
    rr: [i64; 2],
    int8_discount: i64,
    feature_rate: f64,
    fg: [i64; 3],
    alternate_generator: i64,
    neural_base: i64,
    neural_rate: f64,
    warp: i64,
    warp_with_fg: i64,
    warp_rate: f64,
    stream_divisor: i64,
    stream_cap_mib: i64,
    stream_wine_divisor: i64,
    stream_wine_cap_mib: i64,
    stream_x: i64,
    stream_s: i64,
    stream_percent: f64,
    stream_min: i64,
    stream_max: i64,
    kept_divisor: i64,
    kept_min: i64,
    kept_max: i64,
    kept_percent: f64,
    margin_divisor: i64,
    margin_min: i64,
    over: i64,
}

pub(crate) fn model() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| serde_json::from_str(super::VRAM_MODEL).expect("embedded VRAM model"))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Settings {
    pub console: String,
    pub resolution: String,
    pub dlss_preset: String,
    pub dlss_int8: String,
    pub stream_budget: u64,
    pub card_budget: u64,
    pub kept_mips_mb: u64,
    pub upscaler: String,
    pub upscaler_mode: String,
    pub scaling_mode: String,
    pub ray_reconstruction: String,
    pub frame_generation: String,
    pub frame_generator: String,
    pub texture_detail: String,
    pub frame_warp: String,
    pub neural_rendering: String,
    pub neural_rendering_scale: String,
    pub bvh_quality: String,
    pub vehicle_max_texture_quality: String,
    pub pro_detail: bool,
}

impl Settings {
    pub fn from_choices(console: &str, output: &str, mut get: impl FnMut(&str) -> String) -> Self {
        let bvh = get("bvh_quality");
        let vehicles = get("vehicle_max_texture_quality");
        Self {
            console: console.into(),
            resolution: output.into(),
            upscaler: get("upscaler"),
            upscaler_mode: get("upscaler_mode"),
            scaling_mode: get("scaling_mode"),
            ray_reconstruction: get("ray_reconstruction"),
            frame_generation: get("frame_generation"),
            frame_generator: get("frame_generator"),
            texture_detail: get("texture_detail"),
            frame_warp: get("frame_warp"),
            neural_rendering: get("neural_rendering"),
            neural_rendering_scale: get("neural_rendering_scale"),
            pro_detail: console == "series-x" && bvh == "ultra" && vehicles == "ultra",
            bvh_quality: bvh,
            vehicle_max_texture_quality: vehicles,
            ..Self::default()
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VramObserved {
    pub schema: u32,
    pub gpu: String,
    pub driver_version: String,
    #[serde(flatten)]
    pub settings: Settings,
    pub windows: u64,
    pub peak_used_mb: u32,
    pub median_used_mb: u32,
    pub median_budget_mb: u32,
    pub max_pressure_level: u32,
    pub over_target_samples: u64,
    pub total_samples: u64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Adapter {
    pub dedicated_bytes: u64,
    pub nvidia: bool,
    pub amd: bool,
    pub nvidia_wine: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Costs {
    pub base: i64,
    pub pro: i64,
    pub output: i64,
    pub internal: i64,
    pub rr: i64,
    pub neural: i64,
    pub fg: i64,
    pub warp: i64,
}

impl Costs {
    pub fn total(&self) -> i64 {
        self.base
            + self.pro
            + self.output
            + self.internal
            + self.rr
            + self.neural
            + self.fg
            + self.warp
    }
}

impl Model {
    pub fn budget(&self, dedicated: i64, observed: i64, cap: u64) -> i64 {
        let reserve =
            (dedicated * self.reserve_percent / 100).clamp(self.reserve_min, self.reserve_max);
        let available = if observed > 0 {
            observed
        } else {
            (dedicated - reserve).max(0)
        };
        if cap > 0 {
            available.min(cap as i64)
        } else {
            available
        }
    }

    pub fn margin(&self, budget: i64) -> i64 {
        (budget / self.margin_divisor).max(self.margin_min)
    }

    pub fn verdict(&self, estimate: i64, budget: i64, heavy: bool) -> &'static str {
        if budget > 0 && estimate >= budget + self.over {
            "over"
        } else if budget > 0 && (estimate + self.margin(budget) >= budget || heavy) {
            "tight"
        } else {
            "fits"
        }
    }

    // Match pager::auto_category_target at 64 KiB precision. The advisor can
    // still use an observed budget when the physical size is unavailable.
    fn auto_stream_mib(&self, budget: i64, adapter: Adapter, x: bool) -> f64 {
        let physical = if adapter.dedicated_bytes == 0 {
            budget as f64
        } else {
            adapter.dedicated_bytes as f64 / 1048576.0
        };
        let available = physical.min(budget as f64);
        if available <= 0.0 || (!adapter.nvidia_wine && physical >= self.split as f64) {
            return (if x { self.stream_x } else { self.stream_s }) as f64;
        }
        let (divisor, cap) = if adapter.nvidia_wine {
            (self.stream_wine_divisor, self.stream_wine_cap_mib)
        } else {
            (self.stream_divisor, self.stream_cap_mib)
        };
        ((available * 16.0 / divisor as f64).floor() / 16.0).min(cap as f64)
    }

    pub fn costs(&self, s: &Settings, budget: i64, adapter: Adapter) -> Costs {
        let Adapter { nvidia, amd, .. } = adapter;
        let tier = usize::from(budget >= self.split);
        let x = s.console == "series-x";
        let enabled = s.upscaler != "off";
        let dlss = nvidia && matches!(s.upscaler.as_str(), "default" | "dlss");
        // Match dlss::native_allowed and the launcher's allowsNative without
        // changing the saved settings used to identify observations.
        let native_allowed = s.console != "series-s"
            || (dlss
                && matches!(
                    s.resolution.as_str(),
                    "1280x720"
                        | "1280x800"
                        | "1664x936"
                        | "1680x1050"
                        | "1920x1080"
                        | "1920x1200"
                        | "2560x1440"
                ));
        let scale = if enabled {
            let mode = if s.upscaler_mode == "native" && !native_allowed {
                "quality"
            } else {
                &s.upscaler_mode
            };
            self.scales.get(mode).copied()
        } else {
            s.scaling_mode.split_once('/').and_then(|(a, b)| {
                let a = a.parse::<f64>().ok()?;
                let b = b.parse::<f64>().ok()?;
                (a > 0.0 && b >= a).then_some([a, b])
            })
        };
        let [a, b] = scale.unwrap_or(self.scales[if x { "performance" } else { "quality" }]);
        let scale = a / b;
        let pixels = s
            .resolution
            .split_once('x')
            .and_then(|(w, h)| {
                Some(f64::from(w.parse::<u16>().ok()?) * f64::from(h.parse::<u16>().ok()?))
            })
            .filter(|&n| n > 0.0)
            .unwrap_or(self.output_pixels);
        let out = pixels / 1e6;
        let delta = out - self.output_pixels / 1e6;
        let output =
            ((delta * self.output_rate).round() as i64).clamp(self.output_min, self.output_max);
        let internal = (((out * scale * scale - self.internal_pixels / 1e6) * self.internal_rate)
            .round() as i64)
            .clamp(self.internal_min, self.internal_max);
        let mut base = if x {
            self.series_x[tier]
        } else {
            self.series_s[tier]
        };
        base += output.min(0) + internal.min(0);
        if amd {
            base += self.amd[tier];
        }
        base -= match s.texture_detail.as_str() {
            "1 level down" => self.texture_one[tier],
            "2 levels down" => self.texture_two[tier],
            _ => 0,
        };
        if s.stream_budget > 0 {
            let auto = self.auto_stream_mib(budget, adapter, x);
            base += (((s.stream_budget as f64 - auto) * self.stream_percent / 100.0).round()
                as i64)
                .clamp(self.stream_min, self.stream_max);
        }
        if s.kept_mips_mb > 0 {
            let auto = (budget / self.kept_divisor).clamp(self.kept_min, self.kept_max);
            base +=
                ((s.kept_mips_mb as f64 - auto as f64) * self.kept_percent / 100.0).round() as i64;
        }
        let mut c = Costs {
            base,
            pro: if s.pro_detail { self.pro[tier] } else { 0 },
            output: output.max(0),
            internal: internal.max(0),
            ..Costs::default()
        };
        let extra = (delta * self.feature_rate).round().max(0.0) as i64;
        if dlss && s.ray_reconstruction == "on" {
            c.rr = self.rr[tier] + extra
                - if s.dlss_int8 != "off" {
                    self.int8_discount
                } else {
                    0
                };
        }
        if nvidia && enabled && s.neural_rendering == "on" && !cfg!(target_os = "linux") {
            let nr = match s.neural_rendering_scale.as_str() {
                "25%" => 0.25,
                "50%" => 0.5,
                "75%" => 0.75,
                _ => 1.0,
            };
            c.neural = self.neural_base
                + (self.neural_rate * (out / (self.output_pixels / 1e6)) * nr * nr).round() as i64;
        }
        // An imported DLSS preference resolves to Auto (FSR) at most 2x.
        let imported_dlss = !nvidia && s.frame_generator == "dlss";
        let alternate = imported_dlss || matches!(s.frame_generator.as_str(), "fsr" | "xess");
        if enabled
            && let Some(i) = ["2x", "3x", "4x"]
                .iter()
                .position(|&mode| mode == s.frame_generation)
        {
            c.fg = self.fg[if imported_dlss { 0 } else { i }]
                + extra
                + if alternate {
                    self.alternate_generator
                } else {
                    0
                };
        }
        if nvidia && enabled && s.frame_warp == "on" && (c.fg == 0 || !alternate) {
            c.warp = if c.fg > 0 {
                self.warp_with_fg
            } else {
                self.warp
            };
            c.warp += (delta * self.warp_rate).round().max(0.0) as i64;
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(nvidia: bool) -> Adapter {
        Adapter {
            nvidia,
            amd: !nvidia,
            ..Adapter::default()
        }
    }

    #[test]
    fn manual_streaming_cost_is_relative_to_the_pager_target() {
        for (gb, budget, nvidia_wine, stream_budget, delta) in [
            (8, 7200, false, 3600, 0),
            (8, 7600, false, 3600, 0),
            (8, 6800, false, 3400, 0),
            (8, 6801, false, 3405, 1),
            (10, 7200, false, 3977, 0),
            (12, 7200, false, 3600, -113),
            (0, 7200, false, 3600, 0),
            (0, 11000, false, 3977, 0),
            (8, 7200, true, 2400, 0),
            (8, 7200, true, 3600, 360),
            (12, 11000, true, 3000, 0),
            (8, 10000, true, 2730, 0),
            (8, 7201, true, 2405, 1),
        ] {
            let card = Adapter {
                dedicated_bytes: gb << 30,
                nvidia_wine,
                ..adapter(true)
            };
            let mut settings = Settings::default();
            let auto = model().costs(&settings, budget, card).total();
            settings.stream_budget = stream_budget;
            let manual = model().costs(&settings, budget, card).total();
            assert_eq!(
                manual - auto,
                delta,
                "{gb} GiB, {budget} MiB, Wine={nvidia_wine}"
            );
        }
    }

    #[test]
    fn series_s_native_uses_quality_unless_dlaa_is_available() {
        for (console, upscaler, resolution, nvidia, native) in [
            ("series-s", "fsr", "1920x1080", false, false),
            ("series-s", "fsr", "1920x1080", true, false),
            ("series-s", "default", "1920x1080", false, false),
            ("series-s", "default", "1920x1080", true, true),
            ("series-s", "dlss", "2560x1440", true, true),
            ("series-s", "dlss", "3840x2160", true, false),
            ("series-x", "fsr", "1920x1080", false, true),
        ] {
            let settings = Settings {
                console: console.into(),
                upscaler: upscaler.into(),
                upscaler_mode: "native".into(),
                resolution: resolution.into(),
                ..Settings::default()
            };
            let quality = Settings {
                upscaler_mode: "quality".into(),
                ..settings.clone()
            };
            let cost = |s| model().costs(s, 8192, adapter(nvidia)).internal;
            if native {
                assert!(cost(&settings) > cost(&quality), "{settings:?}");
            } else {
                assert_eq!(cost(&settings), cost(&quality), "{settings:?}");
            }
        }
    }

    #[test]
    fn imported_dlss_frame_generation_costs_fsr_2x_on_amd() {
        let settings = Settings {
            upscaler: "fsr".into(),
            resolution: "1920x1080".into(),
            frame_generator: "dlss".into(),
            frame_generation: "4x".into(),
            ..Settings::default()
        };
        let fsr = Settings {
            frame_generator: "fsr".into(),
            frame_generation: "2x".into(),
            ..settings.clone()
        };
        let m = model();
        let cost = m.costs(&settings, 8192, adapter(false)).fg;
        assert_eq!(cost, m.costs(&fsr, 8192, adapter(false)).fg);
        assert_eq!(cost, m.fg[0] + m.alternate_generator);
        assert_eq!(m.costs(&settings, 8192, adapter(true)).fg, m.fg[2]);
    }
}
