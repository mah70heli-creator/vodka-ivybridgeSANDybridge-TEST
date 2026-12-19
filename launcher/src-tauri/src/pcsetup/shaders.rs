use super::*;
/// Summary of files inside `shader-replace/` compared against VODKA's own shipped list.
#[derive(Debug, Default)]
pub struct ShaderPackAudit {
    pub vodka_files: usize,
    missing: std::collections::BTreeSet<&'static str>,
    /// Shader files and pack markers that are not VODKA's (see [`release_shader_name`]).
    pub foreign_files: Vec<PathBuf>,
    pub foreign_dxil: usize,
    pub has_victory_marker: bool,
    pub is_source_tree: bool,
}

/// Resolves the active `shader-replace` directory the same way `process.rs` does.
pub fn resolve_shader_replace_dir(config: &Config, root: &Path) -> Option<PathBuf> {
    if !config.paths.shader_replace.as_os_str().is_empty() {
        return config
            .paths
            .shader_replace
            .is_dir()
            .then(|| config.paths.shader_replace.clone());
    }
    crate::platform::shader_dir(root)
}

/// Common filename grammar. Only the updater accepts future sidecar types.
pub(crate) fn shader_extension(name: &str) -> Option<&str> {
    let mut parts = name.split('.');
    let hash = parts.next()?;
    if hash.len() != 16
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || !matches!(parts.next()?, "compute" | "pixel" | "vertex" | "mesh")
    {
        return None;
    }
    let ext = parts.next()?;
    parts.next().is_none().then_some(ext)
}

/// Match the shader filenames packaged by scripts/build-release.ps1.
pub(crate) fn release_shader_name(name: &str) -> bool {
    matches!(
        shader_extension(name),
        Some("dxil" | "views" | "interface" | "cbvs" | "srvs" | "tsrvs" | "tuavs")
    )
}

/// Audits `dir` for foreign shader-pack files (e.g. Victory/ReVictory or LarpCity packs
/// mixed into VODKA's `shader-replace/`).
pub fn audit_shader_replace(dir: &Path) -> ShaderPackAudit {
    let mut audit = ShaderPackAudit::default();
    let Ok(entries) = fs::read_dir(dir) else {
        return audit;
    };
    let files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    // Dev checkouts pointing directly at `shaders/replace` contain `.hlsl` sources.
    if files.iter().any(|p| {
        p.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("hlsl"))
    }) {
        audit.is_source_tree = true;
        audit.vodka_files = files.len();
        return audit;
    }
    audit.missing.extend(RELEASE_SHADERS.iter().copied());
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if SHIPPED_SHADERS.binary_search(&lower.as_str()).is_ok() {
            audit.vodka_files += 1;
            audit.missing.remove(name);
        } else if lower == ".shader-pack-version" || release_shader_name(&lower) {
            if lower == ".shader-pack-version" {
                audit.has_victory_marker = true;
            }
            if lower.ends_with(".dxil") {
                audit.foreign_dxil += 1;
            }
            audit.foreign_files.push(path);
        }
    }
    audit.foreign_files.sort();
    audit
}

pub(crate) fn check_shader_replace(config: &Config, root: &Path) -> Check {
    let title = "Shader replacements";
    let Some(dir) = resolve_shader_replace_dir(config, root) else {
        return Check::new(
            "shaders",
            title,
            Status::Bad,
            if crate::platform::WRAPPED {
                "Missing shader-replace folder. Extract the complete Linux archive or select a shader folder."
            } else {
                "Missing shader-replace folder next to vodka.exe. Extract the full vodka-win64.zip archive (including shader-replace) into one folder."
            },
        );
    };
    let audit = audit_shader_replace(&dir);
    if !audit.foreign_files.is_empty() {
        let n = audit.foreign_files.len();
        let detail = if audit.has_victory_marker {
            format!(
                "Found {n} foreign file(s) in shader-replace (Victory / ReVictory shader pack detected via .shader-pack-version). Foreign shader packs use a different layout and cause missing pipelines / a black 3D world."
            )
        } else if audit.foreign_dxil > 0 {
            format!(
                "Found {n} unrecognized file(s) in shader-replace ({} foreign .dxil). Mixing shader packs from other forks (Victory, LarpCity, etc.) causes missing pipelines and a black 3D world.",
                audit.foreign_dxil
            )
        } else {
            format!(
                "Found {n} unrecognized extra file(s) in shader-replace. Clean them so only VODKA's shipped shaders remain."
            )
        };
        let status = if audit.has_victory_marker || audit.foreign_dxil > 0 {
            Status::Bad
        } else {
            Status::Warn
        };
        return Check::new("shaders", title, status, detail).fix(
            "Remove foreign shaders",
            false,
            false,
        );
    }
    if audit.vodka_files == 0 && !audit.is_source_tree {
        return Check::new(
            "shaders",
            title,
            Status::Bad,
            if crate::platform::WRAPPED {
                "The shader-replace folder has no VODKA shader files. Restore shader-replace from the matching Linux archive."
            } else {
                "The shader-replace folder has no VODKA shader files. Extract shader-replace again from the complete release archive."
            },
        );
    }
    if config.paths.shader_replace.as_os_str().is_empty()
        && !audit.is_source_tree
        && !audit.missing.is_empty()
    {
        let missing = audit.missing.len();
        let names = audit.missing.into_iter().collect::<Vec<_>>().join(", ");
        // @HombaGay420 (#3806): identify the pack scanned for the selected runtime.
        return Check::new(
            "shaders",
            title,
            Status::Warn,
            format!(
                "Incomplete bundled shader pack ({missing} missing) in {}. This is the shader-replace folder next to the selected vodka.exe: \
                 restore it from the matching VODKA release, or select the vodka.exe of the new release in Settings → Launcher → Folders → VODKA core. Missing files: {names}",
                dir.display()
            ),
        );
    }
    Check::new(
        "shaders",
        title,
        Status::Ok,
        format!(
            "Clean ({} VODKA shader files, no foreign shader packs).",
            audit.vodka_files
        ),
    )
}

pub(crate) fn clean_shaders(config: &Config, root: &Path) -> Result<String> {
    let dir = resolve_shader_replace_dir(config, root)
        .context("Could not find the shader-replace folder to clean.")?;
    let audit = audit_shader_replace(&dir);
    let mut removed = 0usize;
    for file in &audit.foreign_files {
        fs::remove_file(file)
            .with_context(|| format!("Removing foreign shader file {}", file.display()))?;
        removed += 1;
    }
    if removed == 0 {
        Ok("shader-replace is already clean.".into())
    } else {
        Ok(format!(
            "Removed {removed} foreign file(s) from shader-replace. Run Prepare Shaders once if needed."
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promoted_sidecars_are_required_and_survive_cleanup() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.paths.shader_replace.clear();
        for name in RELEASE_SHADERS {
            fs::write(dir.join(name), b"fixture").unwrap();
        }
        for ext in ["cbvs", "srvs", "tsrvs", "tuavs"] {
            let name = format!("2dc364df5d3278b8.compute.{ext}");
            assert!(release_shader_name(&name));
            assert!(!release_shader_name(&format!("{name}.bak")));
            let foreign = dir.join(format!("0123456789abcdef.compute.{ext}"));
            fs::write(&foreign, b"foreign").unwrap();
            assert_eq!(audit_shader_replace(&dir).foreign_files, [foreign]);
            clean_shaders(&config, temp.path()).unwrap();
            assert_eq!(check_shader_replace(&config, temp.path()).status, Status::Ok);
            fs::remove_file(dir.join(&name)).unwrap();
            let check = check_shader_replace(&config, temp.path());
            assert_eq!(check.status, Status::Warn);
            assert!(check.detail.contains("1 missing") && check.fix.is_none());
            assert!(check.detail.contains(name.as_str()));
            // #3799: name the scanned folder, which follows the selected vodka.exe.
            assert!(check.detail.contains(&dir.display().to_string()), "{}", check.detail);
            fs::write(dir.join(name), b"fixture").unwrap();
        }
    }

    #[test]
    fn bundled_warning_lists_missing_files_and_why_none_were_restored() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.paths.shader_replace.clear();
        let stem = "2dc364df5d3278b8.compute.";
        fs::write(dir.join(format!("{stem}dxil")), b"fixture").unwrap();

        // No identifiable runtime and a partial pack: nothing is written.
        let check = crate::pcsetup::check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Warn);
        assert!(check.fix.is_none());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let missing: Vec<_> = RELEASE_SHADERS
            .iter()
            .copied()
            .filter(|name| !dir.join(name).is_file())
            .collect();
        assert!(missing.iter().any(|name| name.starts_with(stem)));
        let listed = format!("Missing files: {}.", missing.join(", "));
        assert!(check.detail.contains(&listed), "{}", check.detail);
        assert!(check.detail.contains("were not restored"), "{}", check.detail);
    }

    #[test]
    fn partial_bundled_shaders_are_reported_without_a_cleanup_action() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir(&dir).unwrap();
        let mut config = Config::default();
        config.paths.shader_replace.clear();
        assert!(!RELEASE_SHADERS.is_empty());
        assert!(!RELEASE_SHADERS.contains(&"64ea0f3428db6a24.pixel.dxil"));
        assert!(SHIPPED_SHADERS.contains(&"6697dff15287e544.compute.dxil"));
        assert!(!RELEASE_SHADERS.contains(&"6697dff15287e544.compute.dxil"));
        for name in RELEASE_SHADERS {
            fs::write(dir.join(name), b"fixture").unwrap();
        }
        assert_eq!(
            check_shader_replace(&config, temp.path()).status,
            Status::Ok
        );
        for name in SHIPPED_SHADERS {
            fs::write(dir.join(name), b"fixture").unwrap();
        }
        assert_eq!(
            check_shader_replace(&config, temp.path()).status,
            Status::Ok
        );

        fs::remove_file(dir.join(RELEASE_SHADERS[0])).unwrap();
        let check = check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Warn);
        assert!(check.detail.contains("1 missing"));
        assert!(check.detail.contains(RELEASE_SHADERS[0]));
        assert!(check.fix.is_none());

        fs::write(
            dir.join(RELEASE_SHADERS[0].to_ascii_uppercase()),
            b"fixture",
        )
        .unwrap();
        let check = check_shader_replace(&config, temp.path());
        assert_eq!(check.status, Status::Warn);
        assert!(check.detail.contains("1 missing"));
        assert!(check.detail.contains(RELEASE_SHADERS[0]));
        assert!(check.fix.is_none());
    }

    #[test]
    fn shader_replace_audit_flags_and_removes_foreign_packs() {
        assert!(
            !SHIPPED_SHADERS.is_empty(),
            "build.rs should populate SHIPPED_SHADERS"
        );
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("shader-replace");
        fs::create_dir_all(&dir).unwrap();
        let shipped = SHIPPED_SHADERS[0];
        fs::write(dir.join(shipped), b"vodka").unwrap();
        let unrelated = [
            "vodka.exe",
            "launcher-config.json",
            "readme.txt",
            "custom.dxil",
            "user.views",
            "my.interface",
            "a53a7977fe762268.compute.dxil.bak",
        ];
        for other in unrelated {
            fs::write(dir.join(other), b"keep").unwrap();
        }

        let mut cfg = Config::default();
        cfg.paths.shader_replace = dir.clone();
        let clean = check_shader_replace(&cfg, temp.path());
        assert_eq!(clean.status, Status::Ok);
        assert!(clean.fix.is_none());

        fs::write(dir.join(".shader-pack-version"), b"1").unwrap();
        fs::write(dir.join("a53a7977fe762268.compute.dxil"), b"foreign").unwrap();
        let dirty = check_shader_replace(&cfg, temp.path());
        assert_eq!(dirty.status, Status::Bad);
        assert_eq!(dirty.fix, Some("Remove foreign shaders"));
        assert!(dirty.detail.contains("Victory"), "{}", dirty.detail);

        #[cfg(windows)]
        let msg = apply("shaders", &cfg, temp.path()).unwrap();
        #[cfg(target_os = "linux")]
        let msg = clean_shaders(&cfg, temp.path()).unwrap();
        assert!(msg.contains("Removed 2"), "{msg}");
        assert!(
            dir.join(shipped).is_file(),
            "VODKA's shipped file must remain"
        );
        assert!(!dir.join(".shader-pack-version").exists());
        assert!(!dir.join("a53a7977fe762268.compute.dxil").exists());
        for other in unrelated {
            assert!(dir.join(other).is_file(), "{other} must remain");
        }

        let after = check_shader_replace(&cfg, temp.path());
        assert_eq!(after.status, Status::Ok);
    }
}
