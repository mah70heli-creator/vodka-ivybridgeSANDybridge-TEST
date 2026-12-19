use super::*;

// Older runtimes accept these Full and Fast spellings too. Balanced needs
// a newer runtime and must never silently run a different preparation mode.
pub(super) fn prepare_args(mode: &str) -> &'static [&'static str] {
    match mode {
        "fast" => &[],
        "balanced" => &["--prepare-mode", "balanced"],
        _ => &["--pipelines"],
    }
}

pub(super) fn append_action_args(
    child: &mut Command,
    config: &Config,
    kind: Kind,
    translate: bool,
) {
    match kind {
        Kind::Play => {} // Already built by prepare_command.
        Kind::Shaders => {
            crate::platform::prepare(child, config, translate);
            // Offline pipelines are keyed by console. Legacy translate has no such flag.
            if !translate {
                child.args(["--console", &config.launch.console]);
            }
            child.args(prepare_args(&config.launch.prepare_mode));
        }
        Kind::Profile => {
            child.arg("nvprofile");
        }
    }
}

pub(super) fn rejected_console(lower: &str) -> bool {
    lower.contains("unexpected argument '--console'")
}

pub(super) fn unsupported_preparation(lower: &str) -> bool {
    (lower.contains("--prepare-mode") && lower.contains("unexpected argument"))
        || (lower.contains("prepare-shaders")
            && (lower.contains("unrecognized subcommand")
                || lower.contains("unknown command")
                || lower.contains("unexpected argument")
                || lower.contains("unknown subcommand")))
}

// A portable config may have been created on an RTX machine. Only
// change this launch, preserving the saved choices for that PC.
pub(super) fn configure_for_vendor(
    config: &mut Config,
    kind: Kind,
    vendor_id: Option<u32>,
) -> Result<bool> {
    let nvidia = vendor_id == Some(0x10de);
    ensure!(
        kind != Kind::Profile || nvidia,
        "NVIDIA profile requires an NVIDIA GPU."
    );
    if !nvidia {
        config.launch.use_mfg_unlocker = false;
        config.launch.dlss_int8 = "off".into();
        config.launch.dlss_preset = DEFAULT.into();
    }
    Ok(nvidia)
}

pub(super) fn planned(
    ctx: &LaunchContext,
    config: &Config,
    root: &Path,
    kind: Kind,
    translate: bool,
) -> Result<Command> {
    planned_with_writes(ctx, config, root, kind, translate, true)
}

fn planned_with_writes(
    ctx: &LaunchContext,
    config: &Config,
    root: &Path,
    kind: Kind,
    translate: bool,
    write: bool,
) -> Result<Command> {
    let warp = ctx.warp();
    let display = crate::platform::primary_display();
    let create = |write| -> Result<Command> {
        let mut child = build(ctx, config, root, kind, warp.as_deref(), write, display)?;
        append_action_args(&mut child, config, kind, translate);
        Ok(child)
    };
    if crate::platform::WRAPPED {
        let dry = create(false)?;
        ctx.preflight(&dry, false)?;
        if kind == Kind::Shaders {
            return Ok(dry);
        }
    }
    create(write)
}

#[cfg(windows)]
pub(super) fn playtest_command(mut config: Config, kind: Kind, vendor: u32) -> Result<Command> {
    // Match Config::load's Windows launch migrations without saving the preview.
    // Validation below rejects unsupported languages instead of guessing a fallback.
    let exe = std::env::current_exe()?;
    crate::platform::migrate_core(&mut config.paths, exe.parent());
    let workers = &mut config.launch.subrender_workers;
    if *workers != 0 {
        *workers = (*workers).clamp(5, 8);
    }
    config.launch.rt = "hardware".into();
    config.validate()?;
    if kind == Kind::Shaders {
        config.launch.prepare_mode = "full".into();
    }
    let ctx = LaunchContext::new(&mut config, kind)?;
    let root = runtime_dir(&config.paths.larp_exe)?;
    configure_for_vendor(&mut config, kind, Some(vendor))?;
    planned_with_writes(&ctx, &config, &root, kind, false, false)
}

// Read the saved configuration without settings writes or UI startup.
// Command::get_envs includes explicit removals and never enumerates inherited values.
#[cfg(windows)]
pub(crate) fn export_playtest_plan() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(2).collect();
    ensure!(args.len() == 1, "Expected a launcher settings directory");
    let config = Config::read_saved(Path::new(&args[0]))?.context("No saved settings")?;
    let hardware = crate::hardware::detect();
    let vendor = hardware.vendor_id.context("Unknown graphics adapter")?;
    ensure!(matches!(vendor, 0x10de | 0x1002), "Unsupported vendor");
    let command = |kind| -> Result<_> {
        let cmd = playtest_command(config.clone(), kind, vendor)?;
        let utf8 = |s: &std::ffi::OsStr| s.to_str().map(str::to_owned).context("Non-UTF8 plan");
        let mut env = std::collections::BTreeMap::new();
        for (key, value) in cmd.get_envs() {
            env.insert(utf8(key)?, value.map(utf8).transpose()?);
        }
        Ok(serde_json::json!({
            "program": utf8(cmd.get_program())?,
            "cwd": cmd.get_current_dir().context("No working directory")?,
            "args": cmd.get_args().map(utf8).collect::<Result<Vec<_>>>()?,
            "env": env
        }))
    };
    let plan = serde_json::json!({
        "adapter": hardware.gpu.context("Missing adapter name")?,
        "prepare": command(Kind::Shaders)?,
        "localWarm": command(Kind::Play)?
    });
    serde_json::to_writer(std::io::stdout().lock(), &plan)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_uses_the_gameplay_console_in_every_mode() {
        let mut config = Config::default();
        for console in ["series-s", "series-x"] {
            config.launch.console = console.into();
            for mode in ["fast", "balanced", "full"] {
                config.launch.prepare_mode = mode.into();
                let mut child = Command::new("vodka");
                append_action_args(&mut child, &config, Kind::Shaders, false);
                let args: Vec<_> = child.get_args().collect();
                let options = if crate::platform::WRAPPED {
                    assert_eq!(args[2], "--");
                    &args[3..]
                } else {
                    &args[2..]
                };
                assert_eq!(&options[..2], ["--console", console]);
                assert_eq!(&options[2..], prepare_args(mode));
            }
        }
    }

    #[test]
    fn legacy_translate_omits_console() {
        let mut config = Config::default();
        for mode in ["fast", "full"] {
            config.launch.prepare_mode = mode.into();
            let mut child = Command::new("vodka");
            append_action_args(&mut child, &config, Kind::Shaders, true);
            assert!(!child.get_args().any(|arg| arg == "--console"));
        }
    }
}
