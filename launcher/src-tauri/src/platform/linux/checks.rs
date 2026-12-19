use crate::{
    config::Config,
    pcsetup::{
        Check, Facts, Status, check_game_files, check_preset, check_shader_replace, shaders,
    },
};
use anyhow::{Result, ensure};
use std::path::Path;

fn memory(cache: &Path) -> Check {
    let text = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let gb = |name: &str| {
        text.lines()
            .find_map(|l| {
                l.strip_prefix(name)?
                    .split_whitespace()
                    .next()?
                    .parse::<f64>()
                    .ok()
            })
            .map(|n| n / 1048576.0)
    };
    let ram = gb("MemTotal:");
    let swap = gb("SwapTotal:");
    let free = cache
        .ancestors()
        .find(|p| p.is_absolute() && p.is_dir())
        .and_then(|p| rustix::fs::statvfs(p).ok())
        .map(|s| s.f_bavail as f64 * s.f_frsize as f64 / 1073741824.0);
    let fmt = |n: Option<f64>| {
        n.map(|v| format!("{v:.1} GiB"))
            .unwrap_or_else(|| "unknown".into())
    };
    let status = if ram.is_some_and(|n| n < 15.) || free.is_some_and(|n| n < 20.) {
        Status::Warn
    } else {
        Status::Info
    };
    Check::new(
        "memory",
        "Memory and disk",
        status,
        format!(
            "RAM {}, swap {}, free cache space {}",
            fmt(ram),
            fmt(swap),
            fmt(free)
        ),
    )
}

pub(crate) fn run_checks(config: &Config, root: &Path, console: &str, texture: &str) -> Vec<Check> {
    let (hw, inventory) = super::hardware::cached();
    let detail = format!(
        "{} adapter(s): {}. Guest selection unverified.",
        inventory.count,
        hw.gpu.as_deref().unwrap_or("unknown")
    );
    let mut checks = vec![Check::new("gpu", "Graphics card", Status::Info, detail)];
    checks.extend(inventory.bus_check());
    if let Some(bytes) = hw.vram_bytes {
        checks.extend(check_preset(
            &Facts {
                vram_gb: bytes as f64 / 1073741824.0,
            },
            console,
            texture,
        ));
    }
    checks.push(memory(&config.paths.cache_dir));
    checks.push(match super::Environment::capture().selected_game(config) {
        Ok(exe) => crate::pcsetup::check_game_executable(&exe),
        Err(_) => check_game_files(&config.paths.game_dir),
    });
    match super::Install::resolve(&super::Environment::capture(), &config.paths.shader_replace) {
        Ok(i) if i.core.parent() == Some(root) && i.validate(&config.paths.larp_exe).is_ok() => {
            let mut resolved = config.clone();
            if !config.paths.shader_replace.as_os_str().is_empty()
                || i.shaders != root.join("shader-replace")
            {
                resolved.paths.shader_replace = i.shaders;
            }
            checks.push(check_shader_replace(&resolved, root));
        }
        _ => checks.push(Check::new(
            "shaders",
            "Shader replacements",
            Status::Bad,
            "Check the selected installation.",
        )),
    }
    checks.push(match super::dry_check(config.clone()) {
        Ok(_) => Check::new(
            "setup",
            "Linux setup",
            Status::Ok,
            "Files and runner found. Vulkan and gameplay are unverified.",
        ),
        Err(e) => Check::new("setup", "Linux setup", Status::Bad, format!("{e:#}")),
    });
    checks
}
pub(crate) fn apply(id: &str, config: &Config, root: &Path) -> Result<String> {
    ensure!(id == "shaders", "Unsupported system fix: {id}");
    let i = super::Install::resolve(&super::Environment::capture(), &config.paths.shader_replace)?;
    i.validate(&config.paths.larp_exe)?;
    ensure!(i.core.parent() == Some(root), "Invalid runtime folder");
    let mut resolved = config.clone();
    resolved.paths.shader_replace = i.shaders;
    let _installation = crate::instance::lock_setup(id, root, &resolved)?;
    shaders::clean_shaders(&resolved, root)
}
