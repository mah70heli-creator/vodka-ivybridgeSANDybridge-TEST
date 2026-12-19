//! Window geometry belongs beside the launcher config, including in portable mode.
//! Keep it out of frontend config snapshots so delayed UI saves can't undo a move.
use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, Window, WindowEvent};

use crate::{Config, Launcher, config::Theme, settings, settings_write};

const FILE: &str = "launcher-window.json";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Placement {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    #[serde(default)]
    scale_factor: Option<f64>,
    maximized: bool,
}

#[derive(Clone, Copy)]
struct WorkArea {
    origin: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
}

impl From<&tauri::Monitor> for WorkArea {
    fn from(m: &tauri::Monitor) -> Self {
        Self {
            origin: m.work_area().position,
            size: m.work_area().size,
            scale: m.scale_factor(),
        }
    }
}

impl Placement {
    fn monitor(self, monitors: impl Iterator<Item = WorkArea>) -> Option<WorkArea> {
        // Use wide arithmetic even for invalid input and monitors left of the primary.
        let overlap = |p: i32, len: u32, start: i32, size: u32| {
            let end = i64::from(p) + i64::from(len);
            let limit = i64::from(start) + i64::from(size);
            (end.min(limit) - i64::from(p.max(start))).max(0)
        };
        let (area, monitor) = monitors
            .map(|m| {
                let x = overlap(self.x, self.width, m.origin.x, m.size.width);
                let y = overlap(self.y, self.height, m.origin.y, m.size.height);
                (x * y, m)
            })
            .max_by_key(|(area, _)| *area)?;
        (area > 0).then_some(monitor)
    }

    fn fit(self, monitors: impl Iterator<Item = WorkArea>, minimum: (f64, f64)) -> Option<Self> {
        if self.width < minimum.0 as u32
            || self.height < minimum.1 as u32
            || self.width > u16::MAX.into()
            || self.height > u16::MAX.into()
        {
            return None;
        }
        Some(self.clamp_to(self.monitor(monitors)?, minimum))
    }

    fn clamp_to(self, monitor: WorkArea, minimum: (f64, f64)) -> Self {
        // Older sidecars only recorded physical pixels. Adopt the current DPI
        // for those, and record the new scale so subsequent fits are idempotent.
        let scale = self
            .scale_factor
            .filter(|s| s.is_finite() && *s > 0.)
            .map_or(1., |s| monitor.scale / s);
        let fit_axis = |pos: i32, size: u32, start: i32, available: u32, min: f64| {
            let size = ((f64::from(size) * scale).round() as u32)
                .max((min * monitor.scale).round() as u32)
                .min(available);
            let end = start.saturating_add_unsigned(available - size);
            (pos.clamp(start, end), size)
        };
        let (x, width) = fit_axis(
            self.x,
            self.width,
            monitor.origin.x,
            monitor.size.width,
            minimum.0,
        );
        let (y, height) = fit_axis(
            self.y,
            self.height,
            monitor.origin.y,
            monitor.size.height,
            minimum.1,
        );
        Self {
            x,
            y,
            width,
            height,
            scale_factor: Some(monitor.scale),
            ..self
        }
    }

    fn maximized_on(mut self, source: Option<WorkArea>, dest: WorkArea) -> Self {
        self.maximized = true;
        if let Some(source) = source {
            // Move the *normal* rectangle by its logical offset from the work area.
            let scale = dest.scale / source.scale;
            let translate = |pos: i32, old: i32, new: i32| {
                (f64::from(new) + (f64::from(pos) - f64::from(old)) * scale).round() as i32
            };
            self.x = translate(self.x, source.origin.x, dest.origin.x);
            self.y = translate(self.y, source.origin.y, dest.origin.y);
            self.scale_factor.get_or_insert(source.scale);
        }
        self.clamp_to(dest, (0., 0.))
    }

    fn capture(
        window: &Window,
        previous: Option<Self>,
        moving: bool,
    ) -> tauri::Result<Option<Self>> {
        if window.is_minimized()? {
            return Ok(previous);
        }
        // The maximized rectangle must never become the restored rectangle.
        if window.is_maximized()? {
            return Ok(previous.map(|mut p| {
                p.maximized = true;
                if let Ok(Some(current)) = window.current_monitor() {
                    let source = window
                        .available_monitors()
                        .ok()
                        .and_then(|all| p.monitor(all.iter().map(WorkArea::from)));
                    p = p.maximized_on(source, WorkArea::from(&current));
                }
                p
            }));
        }
        let PhysicalPosition { x, y } = window.outer_position()?;
        let PhysicalSize { width, height } = window.inner_size()?;
        // Windows can deliver Moved before Resized updates the maximize flag.
        // Wait for Resized if both changed to avoid losing the normal rectangle.
        if width == 0
            || height == 0
            || (moving && previous.is_some_and(|p| (p.width, p.height) != (width, height)))
        {
            return Ok(previous);
        }
        Ok(Some(Self {
            x,
            y,
            width,
            height,
            scale_factor: Some(window.scale_factor()?),
            maximized: false,
        }))
    }
}

#[derive(Default)]
struct Cache {
    enabled: bool,
    last: Option<Placement>,
    saved: Option<Placement>,
}

impl Cache {
    fn flush(&mut self, base: &Path) -> anyhow::Result<()> {
        if self.enabled
            && self.last != self.saved
            && let Some(state) = self.last
        {
            settings::atomic_write(&base.join(FILE), &serde_json::to_vec(&state)?)?;
            self.saved = self.last;
        }
        Ok(())
    }
}

pub struct Memory {
    cache: Arc<Mutex<Cache>>,
    changed: mpsc::SyncSender<()>,
}

impl Memory {
    pub fn set_enabled(&self, enabled: bool) {
        let mut cache = self.cache.lock().unwrap();
        if cache.enabled == enabled {
            return;
        }
        cache.enabled = enabled;
        if enabled {
            let _ = self.changed.try_send(());
        }
    }
}

fn flush(launcher: &Launcher, cache: &Mutex<Cache>) {
    if let Ok(_guard) = settings_write(&launcher.settings_io)
        && let Err(error) = cache.lock().unwrap().flush(&launcher.base)
    {
        eprintln!("Saving launcher window state: {error:#}");
    }
}

fn read_saved(base: &Path) -> Option<Placement> {
    let bytes = fs::read(base.join(FILE)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn webview_directory(base: &Path) -> anyhow::Result<std::path::PathBuf> {
    use anyhow::Context;
    let path = base.join("webview");
    fs::create_dir_all(&path)
        .with_context(|| format!("Creating the launcher interface folder {}", path.display()))?;
    Ok(path)
}

// WebView2 can reject a hidden window with an invalid handle (#1301).
// Check the manager after failure, since creation can register the window
// before returning an error. Both paths use the same saved placement below.
#[cfg(any(windows, test))]
fn build_windows_webview<T, E: std::fmt::Display>(
    mut build: impl FnMut(bool) -> Result<T, E>,
    main_exists: impl FnOnce() -> bool,
) -> Result<T, E> {
    match build(false) {
        Err(error) if !main_exists() => {
            eprintln!("Creating the hidden launcher window failed, retrying visible: {error}");
            build(true)
        }
        result => result,
    }
}

#[cfg(any(windows, test))]
fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let digits = hex.trim().strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let r = u8::from_str_radix(&digits[0..2], 16).ok()?;
    let g = u8::from_str_radix(&digits[2..4], 16).ok()?;
    let b = u8::from_str_radix(&digits[4..6], 16).ok()?;
    Some((r, g, b))
}

#[cfg(any(windows, test))]
fn preset_caption(preset: &str) -> Option<u32> {
    // palette.ts bg-elevated in Win32 COLORREF order (0x00BBGGRR).
    Some(match preset {
        "ember" => 0x0010_1214,
        "obsidian" => 0x0012_1212,
        "paper" => 0x00fc_fdfd,
        "vice" => 0x0021_0d14,
        "ocean" => 0x0029_1b0b,
        "leonida" => 0x0015_101c,
        "zinc" => 0x0023_1f1f,
        "chalk" => 0x00ee_f0f0,
        "ink" => 0x0008_0808,
        _ => return None,
    })
}

#[cfg(any(windows, test))]
fn caption_colorref_and_dark(theme: Option<&Theme>) -> (u32, bool) {
    let custom_hex = theme.and_then(|t| {
        t.colors
            .get("bg-elevated")
            .or_else(|| t.colors.get("bg"))
            .map(String::as_str)
    });
    let colorref = custom_hex
        .and_then(parse_hex_rgb)
        .map(|(r, g, b)| u32::from_le_bytes([r, g, b, 0]))
        .or_else(|| theme.and_then(|t| preset_caption(&t.preset)))
        .unwrap_or(0x0010_1214);
    let [r, g, b, _] = colorref.to_le_bytes();
    let luminance = 0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b);
    (colorref, luminance < 140.0)
}

#[cfg(windows)]
fn apply_windows_chrome(window: &Window, theme: Option<&Theme>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_COLOR_NONE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DwmSetWindowAttribute,
    };

    let Ok(hwnd) = window.hwnd() else { return };
    let hwnd = HWND(hwnd.0);
    // Remove Windows 11's accent-colored 1px DWM outline on left/right/bottom
    // (DWMWA_BORDER_COLOR = NONE) and paint the 1-2px non-client top inset that
    // tao reserves on Windows 11 in the active theme's top background color
    // (DWMWA_CAPTION_COLOR) so the Windows accent color never appears at the top.
    // Safely ignored on Windows 10.
    let none: u32 = DWMWA_COLOR_NONE;
    let (caption_color, is_dark) = caption_colorref_and_dark(theme);
    let dark: u32 = u32::from(is_dark);
    // SAFETY: valid top-level HWND for `window` and matching 4-byte attribute values.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&raw const none).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            (&raw const caption_color).cast(),
            size_of::<u32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark).cast(),
            size_of::<u32>() as u32,
        );
    }
}

pub fn sync_windows_chrome(app: &AppHandle, theme: &Theme) {
    #[cfg(windows)]
    if let Some(webview) = app.get_webview_window("main") {
        let window = webview.as_ref().window();
        apply_windows_chrome(&window, Some(theme));
    }
    #[cfg(not(windows))]
    let _ = (app, theme);
}

pub fn open(app: &AppHandle) -> anyhow::Result<()> {
    // A failed show can leave a fully initialized hidden webview. Retry it
    // without attempting to create a second window with the same label.
    if let Some(window) = app.get_webview_window("main") {
        window.show()?;
        app.state::<Launcher>()
            .session
            .lock()
            .unwrap()
            .retry_shown();
        return Ok(());
    }
    let launcher = app.state::<Launcher>().inner().clone();
    let base = &launcher.base;
    let config = &app.config().app.windows[0];
    let saved_config = Config::read_saved(base).ok().flatten();
    let enabled = saved_config.as_ref().is_none_or(|c| c.remember_window_state);
    let saved = if enabled { read_saved(base) } else { None };
    let restore = saved.and_then(|p| {
        let monitors = app.available_monitors().ok()?;
        p.fit(
            monitors.iter().map(WorkArea::from),
            (
                config.min_width.unwrap_or_default(),
                config.min_height.unwrap_or_default(),
            ),
        )
    });

    let directory = webview_directory(base)?;
    let build = |visible| {
        tauri::WebviewWindowBuilder::from_config(app, config)?
            .data_directory(directory.clone())
            .visible(visible)
            .build()
    };
    #[cfg(windows)]
    let webview = build_windows_webview(build, || app.get_webview_window("main").is_some());
    #[cfg(not(windows))]
    let webview = build(false);
    #[cfg(target_os = "linux")]
    let webview = webview.map_err(|e| anyhow::anyhow!(
        "Cannot create the launcher window. Check WebKitGTK 4.1 and your desktop session. You can also use linux/run.sh. {e}"
    ));
    let webview = webview?;
    let window = webview.as_ref().window();
    #[cfg(windows)]
    apply_windows_chrome(&window, saved_config.as_ref().map(|c| &c.theme));
    if let Some(p) = restore {
        // Placement is best effort. Some compositors do not allow positioning.
        let _ = window.set_position(PhysicalPosition::new(p.x, p.y));
        let _ = window.set_size(PhysicalSize::new(p.width, p.height));
        if p.maximized {
            let _ = window.maximize();
        }
    }
    let cache = Arc::new(Mutex::new(Cache {
        enabled,
        last: Placement::capture(&window, restore, false).unwrap_or(restore),
        saved,
    }));
    let (changed, pending) = mpsc::sync_channel(1);
    app.manage(Memory {
        cache: cache.clone(),
        changed,
    });
    // A bounded wakeup queue coalesces continuous dragging into one write after idle.
    std::thread::spawn(move || {
        while pending.recv().is_ok() {
            while pending.recv_timeout(Duration::from_millis(500)).is_ok() {}
            flush(&launcher, &cache);
        }
    });
    window.show()?;
    Ok(())
}

pub fn flush_window(window: &Window) {
    if window.label() != "main" {
        return;
    }
    let Some(memory) = window.try_state::<Memory>() else {
        return;
    };
    let previous = memory.cache.lock().unwrap().last;
    if let Ok(current) = Placement::capture(window, previous, false)
        && current != previous
    {
        memory.cache.lock().unwrap().last = current;
    }
    flush(&window.state::<Launcher>(), &memory.cache);
}

pub fn event(window: &Window, event: &WindowEvent) {
    if window.label() != "main"
        || !matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::CloseRequested { .. }
        )
    {
        return;
    }
    let Some(memory) = window.try_state::<Memory>() else {
        return;
    };
    let previous = memory.cache.lock().unwrap().last;
    if let Ok(current) =
        Placement::capture(window, previous, matches!(event, WindowEvent::Moved(_)))
        && current != previous
    {
        memory.cache.lock().unwrap().last = current;
        let _ = memory.changed.try_send(());
    }
    if matches!(event, WindowEvent::CloseRequested { .. }) {
        flush(&window.state::<Launcher>(), &memory.cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: (f64, f64) = (820., 560.);
    const NORMAL: Placement = Placement {
        x: 40,
        y: 80,
        width: 1040,
        height: 700,
        scale_factor: Some(1.),
        maximized: false,
    };

    fn monitor(x: i32, width: u32) -> WorkArea {
        WorkArea {
            origin: PhysicalPosition::new(x, 40),
            size: PhysicalSize::new(width, 1000),
            scale: 1.,
        }
    }

    #[test]
    fn hidden_success_never_attempts_a_visible_window() {
        let window = build_windows_webview(
            |visible| {
                assert!(!visible);
                Ok::<_, &str>(42)
            },
            || panic!("only check for a partial window after failure"),
        );
        assert_eq!(window, Ok(42));
    }

    #[test]
    fn failed_hidden_creation_retries_once_only_without_a_main_window() {
        for (exists, persistent, expected) in [
            (true, false, Err("hidden")),
            (false, true, Err("visible")),
            (false, false, Ok(42)),
        ] {
            let mut attempts = Vec::new();
            let result = build_windows_webview(
                |visible| {
                    attempts.push(visible);
                    if !visible {
                        Err("hidden")
                    } else if persistent {
                        Err("visible")
                    } else {
                        Ok(42)
                    }
                },
                || exists,
            );
            assert_eq!(result, expected);
            assert_eq!(attempts, if exists { vec![false] } else { vec![false, true] });
        }
    }

    #[test]
    fn maximized_move_translates_normal_bounds_and_dpi_only_once() {
        let a = monitor(0, 1920);
        let b = WorkArea {
            origin: PhysicalPosition::new(-2560, -80),
            size: PhysicalSize::new(2560, 1400),
            scale: 1.5,
        };
        let monitors = [a, b];
        let moved = NORMAL.maximized_on(NORMAL.monitor(monitors.into_iter()), b);
        assert_eq!(
            moved,
            Placement {
                x: -2500,
                y: -20,
                width: 1560,
                height: 1050,
                scale_factor: Some(1.5),
                maximized: true
            }
        );
        assert_eq!(
            moved.maximized_on(moved.monitor(monitors.into_iter()), b),
            moved
        );
        assert_eq!(moved.fit(monitors.into_iter(), MIN), Some(moved));
        assert_eq!(
            moved.maximized_on(Some(b), a),
            Placement {
                maximized: true,
                ..NORMAL
            }
        );
    }

    #[test]
    fn blocked_webview_directory_reports_the_path_and_leaves_the_file_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("webview");
        fs::write(&path, b"fixture").unwrap();
        let error = webview_directory(dir.path()).unwrap_err();
        assert!(error.to_string().contains(&path.display().to_string()));
        assert_eq!(fs::read(path).unwrap(), b"fixture");
    }

    #[test]
    fn selects_largest_intersection_and_clamps_to_work_area() {
        let saved = Placement {
            x: -980,
            y: -10,
            maximized: true,
            ..NORMAL
        };
        let fitted = saved
            .fit([monitor(0, 1920), monitor(-1280, 1280)].into_iter(), MIN)
            .unwrap();
        assert_eq!(
            fitted,
            Placement {
                x: -1040,
                y: 40,
                ..saved
            }
        );
        let smaller = Placement {
            width: 2400,
            height: 1400,
            ..NORMAL
        };
        assert_eq!(
            smaller.fit([monitor(0, 1280)].into_iter(), MIN),
            Some(Placement {
                x: 0,
                y: 40,
                width: 1280,
                height: 1000,
                ..NORMAL
            })
        );
    }

    #[test]
    fn normal_bounds_restore_logical_size_and_legacy_pixels() {
        let scaled = WorkArea {
            scale: 1.25,
            ..monitor(0, 1600)
        };
        let fitted = NORMAL.fit([scaled].into_iter(), MIN).unwrap();
        assert_eq!(
            (fitted.width, fitted.height, fitted.scale_factor),
            (1300, 875, Some(1.25))
        );
        assert_eq!(fitted.fit([scaled].into_iter(), MIN), Some(fitted));
        assert_eq!(
            fitted.fit([monitor(0, 1920)].into_iter(), MIN),
            Some(NORMAL)
        );

        let legacy: Placement =
            serde_json::from_str(r#"{"x":40,"y":80,"width":1040,"height":700,"maximized":false}"#)
                .unwrap();
        assert_eq!(legacy.scale_factor, None);
        let scaled = WorkArea {
            scale: 1.5,
            ..monitor(0, 1600)
        };
        assert_eq!(
            legacy.fit([scaled].into_iter(), MIN),
            Some(Placement {
                width: 1230,
                height: 840,
                scale_factor: Some(1.5),
                ..NORMAL
            })
        );
    }

    #[test]
    fn rejects_missing_displays_corrupt_dimensions_and_offscreen_coordinates() {
        assert_eq!(NORMAL.fit(std::iter::empty(), MIN), None);
        for p in [
            Placement {
                x: i32::MAX,
                ..NORMAL
            },
            Placement {
                x: i32::MIN,
                ..NORMAL
            },
            Placement { y: 1060, ..NORMAL },
            Placement {
                x: -1200,
                maximized: true,
                ..NORMAL
            },
            Placement {
                width: u32::MAX,
                ..NORMAL
            },
            Placement {
                height: 1,
                ..NORMAL
            },
        ] {
            assert_eq!(p.fit([monitor(0, 1920)].into_iter(), MIN), None);
        }
    }

    #[test]
    fn preference_defaults_on_and_geometry_never_overwrites_config() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let mut config: Config = serde_json::from_str("{}").unwrap();
        assert!(config.remember_window_state);
        config.remember_window_state = false;
        config.save(base).unwrap();
        let path = base.join("launcher-config.json");
        let bytes = fs::read(&path).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["rememberWindowState"],
            false
        );
        assert!(!Config::load(base).unwrap().remember_window_state);
        fs::write(base.join(FILE), "{invalid").unwrap();
        assert_eq!(read_saved(base), None);
        let mut cache = Cache {
            enabled: false,
            last: Some(NORMAL),
            saved: None,
        };
        cache.flush(base).unwrap();
        assert_eq!(fs::read(base.join(FILE)).unwrap(), b"{invalid");
        cache.enabled = true;
        cache.flush(base).unwrap();
        assert_eq!(read_saved(base), Some(NORMAL));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        // No duplicate write, even after the user deletes the sidecar.
        fs::remove_file(base.join(FILE)).unwrap();
        cache.flush(base).unwrap();
        assert!(!base.join(FILE).exists());
    }

    #[test]
    fn frozen_updates_and_failed_writes_do_not_consume_pending_changes() {
        let dir = tempfile::tempdir().unwrap();
        let state = Launcher::new(dir.path().to_owned());
        let cache = Mutex::new(Cache {
            enabled: true,
            last: Some(NORMAL),
            saved: None,
        });
        *state.settings_io.lock().unwrap() = true;
        flush(&state, &cache);
        assert!(!dir.path().join(FILE).exists());
        *state.settings_io.lock().unwrap() = false;
        fs::create_dir(dir.path().join(FILE)).unwrap();
        assert!(cache.lock().unwrap().flush(dir.path()).is_err());
        fs::remove_dir(dir.path().join(FILE)).unwrap();
        flush(&state, &cache);
        assert_eq!(read_saved(dir.path()), Some(NORMAL));
    }

    #[test]
    fn every_palette_has_an_explicit_windows_caption() {
        for (preset, [r, g, b], dark) in [
            ("ember", [0x14, 0x12, 0x10], true),
            ("obsidian", [0x12, 0x12, 0x12], true),
            ("paper", [0xfd, 0xfd, 0xfc], false),
            ("vice", [0x14, 0x0d, 0x21], true),
            ("ocean", [0x0b, 0x1b, 0x29], true),
            ("leonida", [0x1c, 0x10, 0x15], true),
            ("zinc", [0x1f, 0x1f, 0x23], true),
            ("chalk", [0xf0, 0xf0, 0xee], false),
            ("ink", [0x08, 0x08, 0x08], true),
        ] {
            let expected = u32::from_le_bytes([r, g, b, 0]);
            assert_eq!(preset_caption(preset), Some(expected), "{preset}");
            let theme = Theme {
                preset: preset.into(),
                colors: Default::default(),
            };
            assert_eq!(
                caption_colorref_and_dark(Some(&theme)),
                (expected, dark),
                "{preset}"
            );
        }
    }

    #[test]
    fn windows_caption_color_matches_theme_top_surface_in_bgr_order() {
        assert_eq!(caption_colorref_and_dark(None), (0x0010_1214, true));
        let paper = Theme {
            preset: "paper".into(),
            colors: Default::default(),
        };
        assert_eq!(caption_colorref_and_dark(Some(&paper)), (0x00FC_FDFD, false));
        let mut custom = Theme::default();
        custom.colors.insert("bg-elevated".into(), "#112233".into());
        assert_eq!(caption_colorref_and_dark(Some(&custom)), (0x0033_2211, true));
    }
}
