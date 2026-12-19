use super::*;

pub fn runtime_dir(exe: &Path) -> Result<PathBuf> {
    config::validate_path("larpExe", exe)?;
    Ok(exe
        .parent()
        .context("The VODKA executable needs a parent directory")?
        .to_owned())
}

pub(super) fn resolve_runtime_dir(
    root: &Path,
    game_dir: &Path,
    subdir: &str,
    marker: &str,
) -> Option<PathBuf> {
    [root.join(subdir), game_dir.join("bin").join(subdir)]
        .into_iter()
        .find(|dir| dir.join(marker).is_file())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DlssFg {
    NoPlugin,
    Int8,
    Unlocker,
}

/// What this launch starts with, from its environment and the saved choices.
/// F10 can change the first two while the game runs.
#[derive(Clone, Copy)]
pub(super) struct FrameGenChoice<'a> {
    pub generator: &'a str,
    pub multiplier: &'a str,
    /// The rate Intel's swap chain starts with. It replaces every other
    /// generator, whatever `generator` says.
    pub xess: Option<u32>,
    pub neural_rendering: bool,
}

impl<'a> FrameGenChoice<'a> {
    /// Reads `inherited` the way the game does (`settings::env` in larp-hle,
    /// `xefg::asked` in larp-gpu): numbers work as well as names, and a value
    /// it cannot read leaves the saved choice in place.
    pub(super) fn resolve<'e>(
        inherited: impl Fn(&str) -> Option<&'e std::ffi::OsStr>,
        saved: &'a Values,
    ) -> Self {
        let env = |key| {
            let text = inherited(key)?.to_str()?.trim().to_ascii_lowercase();
            (!text.is_empty()).then_some(text)
        };
        let saved = |key: &str| saved.get(key).map(String::as_str);
        let generator = match env("LARP_FRAME_GENERATOR").as_deref() {
            Some("1" | "dlss") => Some("dlss"),
            Some("2" | "fsr") => Some("fsr"),
            Some("xess") => Some("xess"),
            _ => None,
        }
        .or_else(|| saved("frame_generator"))
        .unwrap_or(DEFAULT);
        let multiplier = match env("LARP_FRAME_GENERATION").as_deref() {
            Some("0" | "off") => Some("off"),
            Some("1" | "2" | "2x") => Some("2x"),
            Some("3" | "3x") => Some("3x"),
            Some("4" | "4x") => Some("4x"),
            _ => None,
        }
        .or_else(|| saved("frame_generation"))
        .unwrap_or("off");
        let rate = |text: &str| {
            let rate = text.trim_end_matches('x').parse().ok();
            rate.filter(|n| (2..=4).contains(n))
        };
        // Once set, the variable decides alone, also when it says off.
        let xess = match env("LARP_XESS_FG") {
            Some(text) => rate(&text),
            None if generator == "xess" => rate(multiplier),
            None => None,
        };
        Self {
            generator,
            multiplier,
            xess,
            neural_rendering: saved("neural_rendering") == Some("on"),
        }
    }

    /// DLSS generates from the first frame. Auto tries DLSS on RTX.
    pub(super) fn starts_dlss(&self) -> bool {
        self.xess.is_none()
            && matches!(self.multiplier, "2x" | "3x" | "4x")
            && matches!(self.generator, DEFAULT | "dlss")
    }
}

/// What DLSS frame generation needs loaded before the game creates its
/// device. Streamline settles its support there, so RTX 20/30 get their hook
/// on every launch that may switch DLSS on in F10, also while frame
/// generation is off or FSR generates. Keep in step with launchHook in
/// runtimePlan.ts.
pub(super) fn dlss_fg_runtime(
    launch: &config::LaunchOptions,
    streamline_present: bool,
    choice: FrameGenChoice<'_>,
    nvidia_arch: impl FnOnce() -> Option<String>,
) -> DlssFg {
    let int8 = launch.dlss_int8 != "off";
    // XeSS replaces the swap chain at startup and leaves Streamline out.
    if !streamline_present || choice.xess.is_some() || !(int8 || launch.use_mfg_unlocker) {
        return DlssFg::NoPlugin;
    }
    match nvidia_arch().as_deref() {
        Some("turing" | "ampere") if int8 => DlssFg::Int8,
        // openNR pauses while the unlocker generates frames (#3790). Load it
        // for an openNR player only when they saved DLSS frame generation, so
        // Auto keeps picking FSR in F10 and neural rendering keeps running.
        Some("turing" | "ampere")
            if launch.use_mfg_unlocker && (choice.starts_dlss() || !choice.neural_rendering) =>
        {
            DlssFg::Unlocker
        }
        // Native 2x is ready without a plugin (#3798).
        Some("ada")
            if launch.use_mfg_unlocker && choice.starts_dlss() && choice.multiplier != "2x" =>
        {
            DlssFg::Unlocker
        }
        _ => DlssFg::NoPlugin,
    }
}

pub(super) fn resolve_mfg_unlocker(
    root: &Path,
    game_dir: &Path,
    launch: &config::LaunchOptions,
    runtime: DlssFg,
) -> Result<Option<PathBuf>> {
    if runtime != DlssFg::Unlocker {
        return Ok(None);
    }
    if !launch.mfg_unlocker.as_os_str().is_empty() {
        config::validate_path("mfgUnlocker", &launch.mfg_unlocker)?;
        return Ok(Some(launch.mfg_unlocker.clone()));
    }
    Ok([
        root.join("mfg").join("MFGUnlocker.dll"),
        game_dir.join("bin").join("mfg").join("MFGUnlocker.dll"),
    ]
    .into_iter()
    .find(|file| file.is_file()))
}

/// The MFG Unlocker's overlay settings, beside the working directory.
pub(super) const MFG_UI_INI: &str = "RTX40MFG-UI.ini";

/// `text` (an `RTX40MFG-UI.ini`) with `[Overlay] FirstLaunchMenuShown=1`, so
/// the unlocker does not open its menu over the game on the first start, or
/// `None` when it already says so. Users still open it with its hotkey.
pub(super) fn mfg_menu_marked_seen(text: &str) -> Option<String> {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut section = String::new();
    let mut overlay_end = None;
    for (i, line) in lines.iter_mut().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_ascii_lowercase();
            continue;
        }
        if section == "[overlay]" {
            overlay_end = Some(i + 1);
            if let Some((key, value)) = trimmed.split_once('=')
                && key.trim().eq_ignore_ascii_case("FirstLaunchMenuShown")
            {
                if value.trim() == "1" {
                    return None;
                }
                *line = "FirstLaunchMenuShown=1".to_owned();
                return Some(lines.join("\r\n") + "\r\n");
            }
        }
    }
    match overlay_end.or_else(|| {
        lines
            .iter()
            .position(|l| l.trim().eq_ignore_ascii_case("[overlay]"))
            .map(|i| i + 1)
    }) {
        Some(at) => lines.insert(at, "FirstLaunchMenuShown=1".to_owned()),
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push("[Overlay]".to_owned());
            lines.push("FirstLaunchMenuShown=1".to_owned());
        }
    }
    Some(lines.join("\r\n") + "\r\n")
}

pub(super) fn mark_mfg_menu_seen(root: &Path) {
    // VODKA already configures the unlocker: keep its first-launch menu closed.
    let ini = root.join(MFG_UI_INI);
    // Only a missing file is an empty one: a file that cannot be read as
    // text keeps the user's settings instead of being replaced.
    let text = match fs::read_to_string(&ini) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(error) => {
            eprintln!("could not read {}: {error}", ini.display());
            None
        }
    };
    if let Some(seen) = text.as_deref().and_then(mfg_menu_marked_seen)
        && let Err(error) = fs::write(&ini, seen)
    {
        eprintln!("could not write {}: {error}", ini.display());
    }
}
