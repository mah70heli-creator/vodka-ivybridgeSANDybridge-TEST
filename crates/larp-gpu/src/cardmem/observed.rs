//! Best-effort session record. The frame thread only publishes a completed
//! window. Settings lookup, medians, serialization and replacement run here.
use super::{ASKED, Figures};
use crate::overlay::advisor::vram::{Settings, VramObserved};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, mpsc};

type Choices = fn() -> Option<BTreeMap<&'static str, String>>;
static SOURCE: OnceLock<(PathBuf, Choices)> = OnceLock::new();
static DEVICE: OnceLock<(String, String, u32)> = OnceLock::new();

pub fn observe_settings(path: &Path, choices: Choices) {
    let _ = SOURCE.set((path.with_file_name("vram-observed.json"), choices));
}

pub(crate) fn observe_adapter(name: &str, version: String, vendor: u32) {
    let _ = DEVICE.set((name.into(), version, vendor));
}

pub(crate) fn observed_vendor() -> Option<u32> {
    DEVICE.get().map(|d| d.2)
}

pub(crate) fn vram_settings((w, h): (u32, u32)) -> Option<Settings> {
    let (_, choices) = SOURCE.get()?;
    let values = choices()?;
    let console = match crate::console::current() {
        crate::console::Console::SeriesX => "series-x",
        crate::console::Console::SeriesS => "series-s",
    };
    let mut s = Settings::from_choices(console, &format!("{w}x{h}"), |key| {
        values.get(key).cloned().unwrap_or_else(|| "default".into())
    });
    s.dlss_preset = std::env::var("LARP_DLSS_PRESET").unwrap_or_else(|_| "default".into());
    s.dlss_int8 = std::env::var("LARP_DLSS_INT8").unwrap_or_else(|_| "off".into());
    s.card_budget = ASKED.load(Relaxed) >> 20;
    s.stream_budget = crate::pager::requested_budget_mb();
    s.kept_mips_mb = std::env::var("LARP_KEPT_MIPS_MB")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    Some(s)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Window {
    samples: u64,
    over_target: u64,
    peak: u32,
    pressure: u32,
    used: u32,
    budget: u32,
}

impl Window {
    pub(super) const EMPTY: Self = Self {
        samples: 0,
        over_target: 0,
        peak: 0,
        pressure: 0,
        used: 0,
        budget: 0,
    };

    pub(super) fn sample(&mut self, f: Figures, level: u32) {
        if f.used >> 20 < 3500 || f.system == 0 || f.budget == 0 {
            return;
        }
        self.samples += 1;
        self.over_target += u64::from(f.used > f.target());
        self.pressure = self.pressure.max(level);
        self.used = (f.used >> 20) as u32;
        self.peak = self.peak.max(self.used);
        // Preserve DXGI's uncapped allowance. A later launch can remove a cap.
        self.budget = (f.system >> 20) as u32;
    }

    pub(super) fn publish(self) {
        if self.samples == 0 {
            return;
        }
        let (Some((path, _)), Some((gpu, driver, _))) = (SOURCE.get(), DEVICE.get()) else {
            return;
        };
        static WRITER: OnceLock<Option<mpsc::SyncSender<Window>>> = OnceLock::new();
        let writer = WRITER.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("vram-observed".into())
                .spawn(move || {
                    let mut session = Session::default();
                    for window in rx {
                        let Some(settings) = crate::dlss::output_size().and_then(vram_settings)
                        else {
                            continue;
                        };
                        if let Some(record) = session.record(window, settings, gpu, driver) {
                            let _ = save(path, &record);
                        }
                    }
                })
                .ok()?;
            Some(tx)
        });
        if let Some(writer) = writer {
            let _ = writer.try_send(self);
        }
    }
}

#[derive(Default)]
struct Session {
    settings: Settings,
    used: Vec<u32>,
    budgets: Vec<u32>,
    peak: u32,
    pressure: u32,
    samples: u64,
    over_target: u64,
}

fn median(values: &mut [u32]) -> u32 {
    values.sort_unstable();
    let mid = values.len() / 2;
    (values[mid] + values[(values.len() - 1) / 2]).div_ceil(2)
}

impl Session {
    fn record(
        &mut self,
        window: Window,
        settings: Settings,
        gpu: &str,
        driver: &str,
    ) -> Option<VramObserved> {
        if self.settings != settings {
            *self = Self {
                settings,
                ..Self::default()
            };
        }
        self.used.push(window.used);
        self.budgets.push(window.budget);
        self.peak = self.peak.max(window.peak);
        self.pressure = self.pressure.max(window.pressure);
        self.samples += window.samples;
        self.over_target += window.over_target;
        if self.used.len() < 3 {
            return None;
        }
        Some(VramObserved {
            schema: 1,
            gpu: gpu.into(),
            driver_version: driver.into(),
            settings: self.settings.clone(),
            windows: self.used.len() as u64,
            median_used_mb: median(&mut self.used),
            median_budget_mb: median(&mut self.budgets),
            peak_used_mb: self.peak,
            max_pressure_level: self.pressure,
            over_target_samples: self.over_target,
            total_samples: self.samples,
        })
    }
}

fn save(path: &Path, record: &VramObserved) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Ok(()),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let (tmp, file) = loop {
        let seq = SEQUENCE.fetch_add(1, Relaxed);
        let tmp = path.with_extension(format!("{}-{seq}.tmp", std::process::id()));
        match fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        let mut file = file;
        file.write_all(&serde_json::to_vec(record)?)?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_windows_keep_peaks_and_reset_on_a_live_change() {
        let mut s = Session::default();
        let mut w = Window::default();
        let f = Figures {
            system: 7200 << 20,
            budget: 6800 << 20,
            used: 3400 << 20,
        };
        w.sample(f, 3);
        assert_eq!(w, Window::EMPTY);
        w.sample(
            Figures {
                used: 6900 << 20,
                ..f
            },
            2,
        );
        w.sample(
            Figures {
                used: 5100 << 20,
                ..f
            },
            0,
        );
        let settings = Settings::default();
        for _ in 0..2 {
            assert!(s.record(w, settings.clone(), "card", "driver").is_none());
        }
        let r = s.record(w, settings.clone(), "card", "driver").unwrap();
        let r = serde_json::to_value(r).unwrap();
        assert_eq!(r["medianUsedMb"], 5100);
        assert_eq!(r["medianBudgetMb"], 7200);
        assert_eq!(r["peakUsedMb"], 6900);
        assert_eq!(r["maxPressureLevel"], 2);
        assert_eq!(r["overTargetSamples"], 3);
        assert_eq!(r["totalSamples"], 6);
        assert!(
            s.record(
                w,
                Settings {
                    texture_detail: "full".into(),
                    ..settings
                },
                "card",
                "driver"
            )
            .is_none()
        );
    }
}
