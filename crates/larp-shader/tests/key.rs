//! Structural, completeness and determinism gates for the translation key.
use larp_shader::emit::{self, key::*};
use std::{fs, path::Path, process::Command};

fn fixture() -> (String, Vec<String>) {
    let mut header = format!("format 1\nsources {SOURCES_DIGEST}\n");
    let mut files = Vec::new();
    for (p, name) in PROFILES.iter().enumerate() {
        let mut settings = emit::effective_settings();
        settings.max_wave = p as u32;
        header.push_str(&format!(
            "profile {name} {} {}\n",
            hex(&emit::signature_of(&settings)),
            settings.text()
        ));
        files.push(format!(
            "0101010101010101 {:016x} E # {}\n0202020202020202 E # {}\n",
            p + 2,
            hex(&[1; 32]),
            hex(&[2; 32])
        ));
    }
    header.push_str("programs 2\n");
    (header, files)
}

#[test]
fn manifest_in_tree_parses() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("translation");
    if dir.join("manifest.txt").exists() {
        let (text, packed, ids) = read_directory(&dir).unwrap();
        let expected = Manifest::parse(&text, &packed, &ids).unwrap();
        assert_eq!(manifest(), Some(&expected));
    } else {
        assert!(manifest().is_none())
    }
}

#[test]
fn manifest_damage_holds_for_nothing() {
    let (header, files) = fixture();
    let (text, packed, ids) = assemble(&header, &files).unwrap();
    let table = Manifest::parse(&text, &packed, &ids).unwrap();
    assert_eq!(table.expected(4, &[1; 32], Covered::Base), Some(Expected::Digest(6)));
    assert_eq!(
        table.expected(0, &[1; 32], Covered::Quad),
        Some(Expected::TranslationError)
    );
    assert_eq!(table.expected(0, &[2; 32], Covered::Quad), None);
    let mut collision = [1; 32];
    collision[31] = 2;
    assert_eq!(table.expected(0, &collision, Covered::Base), None);
    let p = &table.profiles[0];
    assert_eq!(table.profile_for("stale", &p.signature, &p.settings), None);
    assert_eq!(table.profile_for(SOURCES_DIGEST, &p.signature, "stale"), None);
    assert_eq!(table.profile_for(SOURCES_DIGEST, &p.signature, &p.settings), Some(0));
    for broken in [
        header.replace("format 1", "format 2"),
        header.replace("programs 2", "programs 4294967296"),
        header.replace("programs 2", "programs 02"),
        header.replace("profile amd ", "profile nvidia "),
        header.replace("profile nvidia ", "profile amd "),
        header.replace("settings=1", "settings=2"),
        header.replace(&hex(&p.signature), "ABC"),
        header.replace(&hex(&p.signature), &hex(&[0; 16])),
    ] {
        assert!(assemble(&broken, &files).is_err());
    }
    assert!(pack(&text, &files[..4]).is_err());
    let mut swapped = files.clone();
    swapped.swap(0, 1);
    assert!(pack(&text, &swapped).is_err());
    for bad in [
        files[0].repeat(2),
        files[0].replace("0000000000000002", "0000000000000000"),
        files[0].replace("0000000000000002", "0000000000000001"),
        files[0].replace(" E #", " #"),
        files[0].replace(" # 01", " # 02"),
        files[0].replace("01", "0A"),
        files[0].trim_end().into(),
    ] {
        let mut changed = files.clone();
        changed[0] = bad;
        assert!(assemble(&header, &changed).is_err());
    }
    assert!(Manifest::parse(&(text.clone() + "\n"), &packed, &ids).is_err());
    assert!(Manifest::parse(&text, &packed, &ids[..32]).is_err());
    for n in 0..packed.len() {
        assert!(Manifest::parse(&text, &packed[..n], &ids).is_err())
    }
    // Recompute the checksum so every malformed length/index reaches the binary parser.
    for at in [0, 4, 8, 12, 28, 108, 112, 116] {
        let mut bytes = packed.clone();
        bytes[at..at + 4].fill(0xff);
        if at == 28 || at == 116 {
            bytes[at..at + 8].fill(0)
        }
        let mut h = blake3::Hasher::new();
        for v in [b"vodka translation table\0".as_slice(), header.as_bytes(), &bytes, &ids] {
            h.update(v);
        }
        let malformed = format!("{header}table {}\n", h.finalize().to_hex());
        assert!(Manifest::parse(&malformed, &bytes, &ids).is_err(), "{at}");
    }
}

fn all_sources() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs = vec![root.join("src")];
    let mut result = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            result.push((
                path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/"),
                fs::read_to_string(path).unwrap(),
            ));
        }
    }
    result.sort();
    result
}

#[test]
fn sources_digest_covers_every_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut entries = all_sources();
    assert!(entries.iter().any(|(p, _)| p.starts_with("src/emit/by_hash/")));
    assert!(entries.iter().any(|(p, _)| p == "src/emit/sites/table.rs"));
    for p in [
        "Cargo.toml",
        "build.rs",
        "translation_format.rs",
        "../../Cargo.toml",
        "../../Cargo.lock",
        "../../rust-toolchain.toml",
    ] {
        let mut text = fs::read_to_string(root.join(p)).unwrap();
        if p == "../../Cargo.lock" {
            text = translator_lock(&text).unwrap();
        }
        entries.push((p.into(), text));
    }
    entries.sort();
    let mut h = blake3::Hasher::new();
    h.update(b"vodka translator sources\0");
    for (p, s) in entries {
        for item in [p, s.replace("\r\n", "\n")] {
            h.update(&(item.len() as u64).to_le_bytes());
            h.update(item.as_bytes());
        }
    }
    assert_eq!(h.finalize().to_hex().as_str(), SOURCES_DIGEST);
    assert_eq!(hex(&sources_digest(root).unwrap()), SOURCES_DIGEST);
}

#[test]
fn sources_digest_tracks_only_translator_packages() {
    let workspace = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("shader-lock-{}", std::process::id()));
    let root = workspace.join("crates/larp-shader");
    fs::create_dir_all(root.join("src")).unwrap();
    for input in INPUTS {
        fs::write(root.join(input), "").unwrap();
    }
    let digest = |lock: &str| {
        fs::write(workspace.join("Cargo.lock"), lock).unwrap();
        sources_digest(&root)
    };
    let lock = include_str!("../../../Cargo.lock").replace("\r\n", "\n");
    let (prefix, app) = lock.split_once("name = \"larp\"\nversion = \"").unwrap();
    let (_, tail) = app.split_once('"').unwrap();
    let with_version = |v: &str| format!("{prefix}name = \"larp\"\nversion = \"{v}\"{tail}");
    let beta = digest(&with_version("0.7.8-beta.1")).unwrap();
    assert_eq!(beta, digest(&with_version("0.7.8")).unwrap());
    let mut changed = lock.clone();
    let gpu = changed.find("name = \"larp-gpu\"\n").unwrap();
    let deps = "dependencies = [\n";
    let first = gpu + changed[gpu..].find(deps).unwrap() + deps.len();
    let end = first + changed[first..].find('\n').unwrap();
    changed.replace_range(first..end, "");
    assert_eq!(beta, digest(&changed).unwrap());

    // blake3 is a direct dependency and arrayvec is reached through blake3.
    for name in ["blake3", "arrayvec"] {
        let start = lock.find(&format!("name = \"{name}\"\n")).unwrap();
        let checksum = "checksum = \"";
        let at = start + lock[start..].find(checksum).unwrap() + checksum.len();
        let mut changed = lock.clone();
        let digit = if lock.as_bytes()[at] == b'0' { "1" } else { "0" };
        changed.replace_range(at..at + 1, digit);
        assert_ne!(beta, digest(&changed).unwrap(), "{name}");
    }
    assert!(digest("invalid").is_err());
    assert!(digest("version = 4\n[[package]]\nname = \"other\"\nversion = \"1.0.0\"").is_err());
}

#[test]
fn lock_qualifiers_and_order_do_not_change_resolved_records() {
    let shader = "[[package]]\nname = \"larp-shader\"\nversion = \"0.1.0\"\n";
    let dep = "[[package]]\nname = \"dep\"\nversion = \"1.0.0\"\nsource = \"git+https://a#abc\"\n";
    let edge = |id: &str| format!("{shader}dependencies = [\n \"{id}\",\n]\n");
    let original = translator_lock(&format!("version = 4\n{}{dep}", edge("dep"))).unwrap();
    let second = dep.replace("1.0.0", "2.0.0");
    let lock = format!("version = 4\n{second}{dep}{}", edge("dep 1.0.0"));
    assert_eq!(original, translator_lock(&lock).unwrap());
    let other = dep.replace("https://a", "https://b");
    let qualified = format!(
        "version = 4\n{other}{dep}{}",
        edge("dep 1.0.0 (git+https://a)")
    );
    assert_eq!(original, translator_lock(&qualified).unwrap());
    assert_ne!(
        original,
        translator_lock(&lock.replace("dep 1.0.0", "dep 2.0.0")).unwrap()
    );
    // Both versions stay reachable. Only the helper's choice changes.
    let both = format!(
        "version = 4\n{dep}{second}{shader}dependencies = [\n \"dep 1.0.0\",\n \"dep 2.0.0\",\n \"helper\",\n]\n"
    );
    let via_helper = |id| {
        let helper = edge(id).replace("larp-shader", "helper");
        translator_lock(&format!("{both}{helper}")).unwrap()
    };
    assert_ne!(via_helper("dep 1.0.0"), via_helper("dep 2.0.0"));
    for invalid in [
        lock.replace("dep 1.0.0", "dep"),
        lock.replace("dep 1.0.0", "missing"),
        lock.replace("dep 1.0.0", "dep 9.0.0"),
        lock.replace("1.0.0", "bad"),
        lock.replace("]\n", ""),
        format!("{lock}{dep}"),
        format!("{lock}unknown = 1\n"),
        format!("{lock}{other}"),
    ] {
        assert!(translator_lock(&invalid).is_err(), "{invalid}");
    }
}

fn child(test: &str, mode: &str, env: Option<(&str, &std::ffi::OsStr)>) -> String {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    for name in larp_shader::SWITCHES.iter().chain(LATER_SWITCHES).chain(EMULATION) {
        cmd.env_remove(name);
    }
    if let Some((name, value)) = env {
        cmd.env(name, value);
    }
    let output = cmd
        .args(["--exact", test, "--nocapture"])
        .env("TEST_TRANSLATOR", mode)
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("signature "))
        .unwrap()
        .into()
}
#[test]
fn every_setter_moves_settings_and_generation() {
    if std::env::var_os("TEST_TRANSLATOR").is_none() {
        child("every_setter_moves_settings_and_generation", "set", None);
        return;
    }
    macro_rules! change {
        ($setter:expr) => {{
            let before = emit::effective_settings();
            let generation = emit::settings_generation();
            $setter;
            assert!(emit::settings_generation() > generation);
            assert_ne!(
                emit::signature_of(&before),
                emit::signature_of(&emit::effective_settings())
            );
        }};
    }
    change!(emit::set_host_max_wave(64));
    change!(emit::set_host_amd(true));
    change!(emit::set_host_rdna2(true));
    change!(emit::set_host_rx_9000(0x1002, 0x7550));
    change!(emit::set_host_nvidia(true));
    change!(emit::set_view_heap_limit(999999));
    change!(emit::set_view_title_limit(606782));
    change!(emit::set_translator_facts(emit::TranslatorFacts {
        wine: true,
        ..Default::default()
    }));
    let s = emit::effective_settings();
    assert_eq!(emit::with_promote_cbvs_disabled(emit::effective_settings), s);
    assert!(!s.wave32);
    println!("signature {}", hex(&emit::signature_of(&s)));
}

#[test]
fn each_later_switch_when_set_changes_signature() {
    if let Ok(mode) = std::env::var("TEST_TRANSLATOR") {
        let s = emit::effective_settings();
        assert_eq!(s.custom(), mode != "clean");
        println!("signature {}", hex(&emit::signature_of(&s)));
        return;
    }
    let test = "each_later_switch_when_set_changes_signature";
    let clean = child(test, "clean", None);
    for &name in LATER_SWITCHES {
        let empty = child(test, "custom", Some((name, "".as_ref())));
        let set = child(test, "custom", Some((name, "0".as_ref())));
        assert_ne!(clean, empty);
        assert_ne!(clean, set);
        assert_ne!(empty, set);
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let value = std::ffi::OsString::from_wide(&[0xd800]);
        assert_ne!(clean, child(test, "custom", Some(("LARP_HOST_FLOAT", &value))));
    }
    let path = std::env::temp_dir().join(format!("profiles-{}.txt", std::process::id()));
    let spec = format!("@{}", path.display());
    let read = || child(test, "custom", Some(("LARP_SHADER_PROFILES", spec.as_ref())));
    fs::write(&path, "*=standard").unwrap();
    let first = read();
    fs::write(&path, "*=balanced").unwrap();
    let second = read();
    fs::remove_file(path).unwrap();
    assert_ne!(first, second);
    assert_ne!(second, read());
}

#[test]
fn signature_separates_real_differences() {
    let s = emit::effective_settings();
    let base = emit::settings_hash(&s);
    let different = |changed: emit::EffectiveSettings| {
        let hash = emit::settings_hash(&changed);
        assert_ne!(base, hash);
        assert_ne!(emit::signature_of(&s), emit::signature_of(&changed));
        assert_eq!(&hash[..16], emit::signature_of(&changed));
    };
    macro_rules! flip {($($field:ident),*)=>{$({let mut t=s.clone();t.$field=!t.$field;different(t);})*}}
    flip!(
        diagnostics,
        wave32,
        amd,
        rdna2,
        rx9000,
        nvidia,
        loop_report,
        plain_ints,
        classifier_uint,
        coherent_views,
        bvh_fences,
        heap_first_lane,
        promote_bindings,
        root_budget_guard,
        no_live_quads
    );
    macro_rules! bump {($($field:ident),*)=>{$({let mut t=s.clone();t.$field^=1;different(t);})*}}
    bump!(max_wave, float_bits, view_heap, view_title, loop_limit, shader_opt);
    for field in 0..6 {
        let mut t = s.clone();
        match field {
            0 => t.facts.wine = true,
            1 => t.facts.join_edges = true,
            2 => t.facts.loop_exit = true,
            3 => t.facts.uniform_first_lane = true,
            4 => t.facts.promoted_cbv_shift = true,
            _ => t.facts.kill_exclusions = &[2, 1, 2],
        }
        different(t);
    }
    let mut t = s.clone();
    t.facts.kill_exclusions = &[1, 2];
    let canonical = t.encode();
    t.facts.kill_exclusions = &[2, 1, 2];
    assert_eq!(t.encode(), canonical);
    let mut t = s.clone();
    t.kills = Some("test".into());
    different(t);
    for i in 0..s.switches.len() {
        let mut t = s.clone();
        t.switches[i].1 = Some("override".into());
        different(t);
    }
}

#[test]
fn diagnostics_build_never_matches_a_release_profile() {
    if cfg!(any(feature = "diagnostics", debug_assertions)) {
        assert!(!release_build())
    }
}

#[test]
fn output_digest_is_deterministic_and_sensitive() {
    // Synthetic wave32 compute shaders with only s_endpgm, varying numthreads.x.
    let a=unhex::<172>("445842430000000000000000000000000000000001000000ac00000001000000240000004458494c800000000000000000000000000000000000000000000000000000005844415401000000240000000d0000003000000050000000584243480300000038000000000000001401000000000000789c730b0ef66564646060616400033608c5f07edfda7ba460a83638c0259e016340ed6341925340574c2300b21a863141e37e00d8763027").unwrap();
    let b=unhex::<174>("445842430000000000000000000000000000000001000000ae00000001000000240000004458494c820000000000000000000000000000000000000000000000000000005844415401000000240000000d000000300000005200000058424348030000003a000000000000001401000000000000789c730b0ef66564646060616400033608c5f07edfda7ba460a83638c0259e016340ed6341925340574c23c004b51eea0434d0b81f00d8963028").unwrap();
    let hash = |c: &[u8]| *blake3::hash(&emit::translate(c).unwrap().dxil).as_bytes();
    let expected = hash(&a);
    assert_ne!(expected, hash(&b));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert_eq!(expected, hash(&a)));
        }
    });
}

#[derive(Clone, Copy)]
enum Class {
    Setting(&'static str),
    EnvCache(&'static str),
    Memo,
    Diagnostics,
    ThreadScope,
}
use Class::*;

// Count each declaration, including function-local caches and thread locals.
// Classify by use, independently of whether a setting happens to be on today.
const GLOBALS: &[(&str, &str, &str, Class)] = &[
    ("emit/abi.rs", "unified", "ON", EnvCache("LARP_UNIFIED_ABI_PLANNER")),
    (
        "emit/abi.rs",
        "promote_samplers",
        "ON",
        EnvCache("LARP_PROMOTE_SAMPLERS"),
    ),
    (
        "emit/abi.rs",
        "promote_table_uavs",
        "ON",
        EnvCache("LARP_PROMOTE_TABLE_UAVS"),
    ),
    ("emit/abi.rs", "bundle_mode", "MODE", EnvCache("LARP_BUNDLE_TABLE_SRVS")),
    ("emit/bitcode/loops.rs", "on", "ON", EnvCache("LARP_LOOP_SHAPE")),
    ("emit/bitcode/loops.rs", "off", "OFF", EnvCache("LARP_LOOP_SHAPE_OFF")),
    (
        "emit/bitcode/opt/guarded.rs",
        "lighting_gates_enabled",
        "ON",
        EnvCache("LARP_LIGHTING_GATES"),
    ),
    (
        "emit/bitcode/opt/guarded.rs",
        "wave_fast_skip_enabled",
        "ON",
        EnvCache("LARP_WAVE_FAST_SKIP"),
    ),
    (
        "emit/bitcode/opt/guarded.rs",
        "loop_lighting_gates_enabled",
        "ON",
        EnvCache("LARP_LOOP_LIGHTING_GATES"),
    ),
    (
        "emit/bitcode/opt/guarded.rs",
        "pixel_wave_skip_enabled",
        "ON",
        EnvCache("LARP_PIXEL_WAVE_SKIP"),
    ),
    (
        "emit/bitcode/opt.rs",
        "abi_wide_loads",
        "ON",
        EnvCache("LARP_ABI_WIDE_LOADS"),
    ),
    (
        "emit/bitcode/opt.rs",
        "nextgen_codegen",
        "ON",
        EnvCache("LARP_NEXTGEN_CODEGEN"),
    ),
    (
        "emit/bitcode/opt.rs",
        "exact_view_id",
        "ON",
        EnvCache("LARP_EXACT_VIEW_ID"),
    ),
    (
        "emit/bitcode/opt.rs",
        "wave32_intrinsics",
        "ON",
        EnvCache("LARP_WAVE32_INTRINSICS"),
    ),
    ("emit/bitcode/opt.rs", "gfx_reg_opt", "ON", EnvCache("LARP_GFX_REG_OPT")),
    (
        "emit/bitcode/opt.rs",
        "wave_uniform_opt",
        "ON",
        EnvCache("LARP_WAVE_UNIFORM_OPT"),
    ),
    ("emit/bitcode/opt.rs", "current", "TABLE", EnvCache("LARP_ADA_FEEDBACK")),
    (
        "emit/bitcode/opt.rs",
        "optimise_with_profile_and_branches",
        "EXEC",
        EnvCache("LARP_EXEC_CLEANUP"),
    ),
    (
        "emit/bitcode/opt.rs",
        "optimise_with_profile_and_branches",
        "TEXTURES",
        EnvCache("LARP_MATERIAL_READS"),
    ),
    (
        "emit/bitcode/opt.rs",
        "optimise_with_profile_and_branches",
        "FORWARD",
        EnvCache("LARP_FORWARD_RAW_LANES"),
    ),
    (
        "emit/bitcode/opt.rs",
        "optimise_with_profile_and_branches",
        "OPTIONS",
        EnvCache("LARP_REMATERIALIZE"),
    ),
    (
        "emit/bitcode/opt.rs",
        "optimise_with_profile_and_branches",
        "INPUTS",
        EnvCache("LARP_LOCAL_INPUTS"),
    ),
    (
        "emit/bitcode/opt.rs",
        "fold_exec_masks",
        "IMPLICATIONS",
        EnvCache("LARP_EXEC_EDGES"),
    ),
    (
        "emit/bitcode/opt.rs",
        "same_half",
        "DYNAMIC",
        EnvCache("LARP_HALF_INDEX"),
    ),
    (
        "emit/bitcode/opt.rs",
        "shadow_cs_relief",
        "ON",
        EnvCache("LARP_SHADOW_CS_RELIEF"),
    ),
    (
        "emit/bitcode/opt.rs",
        "local_inputs",
        "CASTS",
        EnvCache("LARP_INPUT_CASTS"),
    ),
    (
        "emit/bitcode/opt.rs",
        "bindless_wide",
        "ON",
        EnvCache("LARP_BINDLESS_WIDE"),
    ),
    ("emit/by_hash.rs", "cube_arrays_on", "ON", EnvCache("LARP_CUBE_ARRAYS")),
    ("emit/by_hash.rs", "local_wave_body_on", "ON", EnvCache("LARP_LOCAL_WAVE_BODY")),
    ("emit/by_hash.rs", "rounded_point_samples_on", "ON", EnvCache("LARP_ROUNDED_POINT_SAMPLES")),
    ("emit/by_hash.rs", "submerged_volume_columns_on", "ON", EnvCache("LARP_SUBMERGED_VOLUME_COLUMNS")),
    ("emit/by_hash.rs", "sun_tile_pack", "ON", EnvCache("LARP_SUN_TILE_PACK")),
    (
        "emit/by_hash.rs",
        "water_taps_enabled",
        "ON",
        EnvCache("LARP_WATER_TAPS"),
    ),
    ("emit/by_hash.rs", "tls", "CURRENT", ThreadScope),
    ("emit/by_hash.rs", "tls", "HASH", ThreadScope),
    (
        "emit/by_hash.rs",
        "env_profiles",
        "ENV",
        EnvCache("LARP_SHADER_PROFILES"),
    ),
    (
        "emit/by_hash.rs",
        "classifier_uint",
        "ASKED",
        EnvCache("LARP_CLASSIFIER_UINT"),
    ),
    ("emit/by_hash.rs", "tls", "LOWERING", ThreadScope),
    (
        "emit/f16native.rs",
        "f16_native_setting",
        "SET",
        EnvCache("LARP_F16_NATIVE"),
    ),
    ("emit/f16native.rs", "tls", "ATTEMPTS", ThreadScope),
    ("emit/f16native.rs", "module", "TALLY", Diagnostics),
    (
        "emit/interphigh.rs",
        "interp_high_half_setting",
        "SET",
        EnvCache("LARP_INTERP_HIGH_HALF"),
    ),
    ("emit/interphigh.rs", "module", "TALLY", Diagnostics),
    ("emit/key.rs", "manifest", "TABLE", Memo),
    ("emit/key.rs", "module", "FACTS", Setting("facts")),
    ("emit/key.rs", "module", "SETTINGS_GEN", Memo),
    ("emit/lower.rs", "tls", "PROMOTE_CBVS_DISABLED", ThreadScope),
    ("emit/lower.rs", "tls", "ABI_SHRINK", ThreadScope),
    (
        "emit/lower.rs",
        "global_promote_bindings_enabled",
        "ON",
        EnvCache("LARP_PROMOTE_BINDINGS"),
    ),
    (
        "emit/lower.rs",
        "root_budget_guard",
        "ON",
        EnvCache("LARP_ROOT_BUDGET_GUARD"),
    ),
    ("emit/lower.rs", "tls", "MESH_INPUTS", ThreadScope),
    ("emit/lower.rs", "tls", "LINK_PIXEL", ThreadScope),
    ("emit/lower.rs", "tls", "SPLIT_JOINS", ThreadScope),
    ("emit/lower.rs", "tls", "LIVE_QUADS", ThreadScope),
    ("emit/lower.rs", "module", "HOST_MAX_WAVE", Setting("max_wave")),
    ("emit/lower.rs", "module", "HOST_NVIDIA", Setting("nvidia")),
    ("emit/lower.rs", "module", "HOST_IS_AMD", Setting("amd")),
    ("emit/lower.rs", "module", "HOST_RDNA2", Setting("rdna2")),
    ("emit/lower.rs", "host_float_bits", "ASKED", EnvCache("LARP_HOST_FLOAT")),
    ("emit/lower.rs", "tls", "NEEDS", ThreadScope),
    ("emit/lower.rs", "tls", "CONSOLE_BRANCHES", ThreadScope),
    ("emit/lower.rs", "tls", "LOCAL_WAVES", ThreadScope),
    ("emit/lower.rs", "tls", "IDLE_LDS_READS", ThreadScope),
    ("emit/lower.rs", "tls", "LOCAL_ANY", ThreadScope),
    ("emit/lower.rs", "tls", "MADE", ThreadScope),
    ("emit/lower.rs", "tls", "MEASURED", ThreadScope),
    ("emit/lower.rs", "tls", "LANE_PAIRS", ThreadScope),
    ("emit/lower.rs", "tls", "QUAD_MASK", ThreadScope),
    ("emit/lower.rs", "tls", "KILLS_GO_ON", ThreadScope),
    ("emit/lower.rs", "tls", "FORCED_WAVE32", ThreadScope),
    (
        "emit/lower.rs",
        "ping_pong_exchange_enabled",
        "ENABLED",
        EnvCache("LARP_PINGPONG_EXCHANGE"),
    ),
    (
        "emit/lower.rs",
        "mesh_prologue",
        "BOUNDS",
        EnvCache("LARP_MESH_THREAD_BOUNDS"),
    ),
    (
        "emit/lower.rs",
        "joined_entry",
        "ENABLED",
        EnvCache("LARP_JOINED_TABLES"),
    ),
    (
        "emit/lower.rs",
        "plan_unified",
        "LIMIT",
        EnvCache("LARP_BOUNDED_ROOT_BYTES"),
    ),
    (
        "emit/lower.rs",
        "plan_unified",
        "WEIGHTS",
        EnvCache("LARP_STAGE_WEIGHTS"),
    ),
    (
        "emit/lower.rs",
        "table_srv_promotion",
        "MODE",
        EnvCache("LARP_PROMOTE_TABLE_SRVS"),
    ),
    (
        "emit/lower.rs",
        "srv_promotion_on",
        "MODE",
        EnvCache("LARP_PROMOTE_SRVS"),
    ),
    (
        "emit/lower.rs",
        "packed_shifts_enabled",
        "ENABLED",
        EnvCache("LARP_PACKED_SHIFTS"),
    ),
    (
        "emit/lower.rs",
        "cbv_promotion_on",
        "MODE",
        EnvCache("LARP_PROMOTE_CBVS"),
    ),
    ("emit/lower.rs", "valu_op", "LOCAL", EnvCache("LARP_LOCAL_LANE_READS")),
    (
        "emit/meshexact.rs",
        "mesh_exact_setting",
        "SET",
        EnvCache("LARP_MESH_EXACT"),
    ),
    ("emit/meshexact.rs", "tls", "FORCE", ThreadScope),
    ("emit/meshexact.rs", "module", "CLASSES", Diagnostics),
    ("emit/meshexact.rs", "module", "SHAPES", Diagnostics),
    ("emit/meshexact.rs", "module", "MISMATCHED", Diagnostics),
    ("emit/mod.rs", "loop_limit", "LIMIT", EnvCache("LARP_SHADER_LOOP_LIMIT")),
    ("emit/mod.rs", "loop_report", "ON", EnvCache("LARP_LOOP_REPORT")),
    ("emit/mod.rs", "module", "RX_9000", Setting("rx9000")),
    ("emit/mod.rs", "shader_opt", "PASSES", EnvCache("LARP_SHADER_OPT")),
    ("emit/mod.rs", "kills_go_on_read", "ASKED", EnvCache("LARP_KILLS_GO_ON")),
    ("emit/mod.rs", "tls", "FELL_BACK", ThreadScope),
    ("emit/mod.rs", "kept_text", "KEPT", Memo),
    (
        "emit/mod.rs",
        "corner_index_mask",
        "ON",
        EnvCache("LARP_MESH_EDGE_FLAGS"),
    ),
    ("emit/postfx.rs", "tls", "STRIPS", ThreadScope),
    (
        "emit/shader/nonuniform.rs",
        "for_index",
        "POLICY",
        EnvCache("LARP_HEAP_NONUNIFORM"),
    ),
    ("emit/shader.rs", "module", "VIEW_LIMIT", Setting("view_heap")),
    ("emit/shader.rs", "module", "TITLE_LIMIT", Setting("view_title")),
    (
        "emit/shader.rs",
        "early_depth_recover",
        "ON",
        EnvCache("LARP_EARLY_DEPTH_RECOVER"),
    ),
    ("emit/validator.rs", "module", "BLOB_VTABLE", Memo),
    ("ir.rs", "tls", "STALL_GUARD_OFF", ThreadScope),
    ("ir.rs", "tls", "STILL_WIDE", ThreadScope),
    ("ir.rs", "tls", "LOOPS_OPEN", ThreadScope),
    ("ir.rs", "tls", "GONE", ThreadScope),
    ("lib.rs", "paired_shadows", "ENABLED", EnvCache("LARP_PAIRED_SHADOWS")),
    ("structure.rs", "tls", "LIVE_QUADS", ThreadScope),
];

fn production(text: &str) -> Vec<&str> {
    let mut attr = false;
    let mut skip = None;
    text.lines()
        .filter_map(|line| {
            let code = line.split("//").next()?.trim_end();
            let trim = code.trim_start();
            let indent = code.len() - trim.len();
            if trim.is_empty() || skip.is_some_and(|n| indent > n) {
                return None;
            }
            skip = None;
            if trim.starts_with("#[") {
                attr |= matches!(trim, "#[cfg(test)]" | "#[test]");
                return None;
            }
            if std::mem::take(&mut attr) {
                if trim.ends_with('{') {
                    skip = Some(indent)
                }
                return None;
            }
            Some(code)
        })
        .collect()
}
fn classified(path: &str, name: &str) -> bool {
    larp_shader::SWITCHES.contains(&name)
        || LATER_SWITCHES.contains(&name)
        || matches!(
            (path, name),
            ("emit/host.rs", "LARP_D3D12_DEBUG" | "LARP_WARP")
                | ("emit/validator.rs" | "emit/buffer_tests.rs", "LARP_DXIL")
        )
        || (path == "emit/key.rs" && EMULATION.contains(&name))
}

#[test]
fn literal_switches_are_classified() {
    assert!(larp_shader::SWITCHES.windows(2).all(|w| w[0] < w[1]));
    let mut reads = vec![
        ("emit/validator.rs", "std::fs::read_dir(&kits)"),
        ("emit/by_hash.rs", "std::fs::read_to_string(path)"),
        ("emit/lower.rs", "std::env::var(name)"),
        ("emit/lower.rs", "std::env::var(name)"),
        ("emit/key.rs", "std::env::var_os(name)"),
        ("emit/key.rs", "std::env::var_os(name)"),
        ("emit/key.rs", "std::env::var_os(name)"),
    ];
    for (path, text) in all_sources() {
        let path = path.strip_prefix("src/").unwrap();
        for line in production(&text) {
            for literal in line.split('"').skip(1).step_by(2) {
                if literal.starts_with("LARP_")
                    && literal
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                {
                    assert!(
                        classified(path, literal)
                            || matches!(
                                (path, literal),
                                ("emit/key.rs", "LARP_SHADER_RELEASE" | "LARP_SHADER_SOURCES_DIGEST")
                            ),
                        "{path}: {literal}"
                    );
                }
            }
            for pattern in ["fs::read", "File::open(", "env::var(", "env::var_os("] {
                for (_, tail) in line
                    .match_indices(pattern)
                    .map(|(i, _)| (i, &line[i + pattern.len()..]))
                {
                    if pattern.starts_with("env") && tail.starts_with('"') {
                        continue;
                    }
                    let pos = reads
                        .iter()
                        .position(|(p, r)| *p == path && line.contains(r))
                        .unwrap_or_else(|| panic!("unclassified reader {path} {line}"));
                    reads.swap_remove(pos);
                }
            }
        }
    }
    assert!(reads.is_empty(), "{reads:?}");
    assert!(!classified("emit/lower.rs", "LARP_DXIL"));
    assert!(!classified("emit/mod.rs", "LARP_NEW_SWITCH"));
    assert_eq!(
        production("#[cfg(test)]\nmod tests {\n    ignored\n}\nfn kept() {}").last(),
        Some(&"fn kept() {}")
    );
}

#[test]
fn globals_are_registered() {
    let mut registered = GLOBALS.to_vec();
    let mut setters = vec![
        "set_host_nvidia",
        "set_host_amd",
        "set_host_rdna2",
        "set_host_max_wave",
        "set_host_rx_9000",
        "set_view_heap_limit",
        "set_view_title_limit",
        "set_translator_facts",
    ];
    for (path, text) in all_sources() {
        let path = path.strip_prefix("src/").unwrap();
        let lines = production(&text);
        let mut scope = "module";
        for (i, line) in lines.iter().enumerate() {
            let code = line.trim_start();
            if line.starts_with('}') {
                scope = "module"
            }
            if line.starts_with("thread_local!") {
                scope = "tls"
            }
            if let Some((_, tail)) = code.split_once("fn ") {
                scope = tail.split(['(', '<', ' ']).next().unwrap();
                if scope.starts_with("set_") && !tail.contains("self") {
                    let index = setters
                        .iter()
                        .position(|s| *s == scope)
                        .unwrap_or_else(|| panic!("unregistered setter {path}:{scope}"));
                    setters.swap_remove(index);
                }
            }
            let Some((_, tail)) = code.split_once("static ") else {
                continue;
            };
            let Some((name, _)) = tail.split_once(':') else {
                continue;
            };
            if !name
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            {
                continue;
            }
            let item = if line.starts_with(' ') { scope } else { "module" };
            let idx = registered
                .iter()
                .position(|(p, f, n, _)| (*p, *f, *n) == (path, item, name))
                .unwrap_or_else(|| panic!("unregistered global {path}:{item}:{name}"));
            match registered.swap_remove(idx).3 {
                Setting(field) => assert!(include_str!("../src/emit/key.rs").contains(&format!("pub {field}:"))),
                EnvCache(switch) => assert!(
                    classified(path, switch) && lines[i..].iter().take(14).any(|l| l.contains(switch)),
                    "{path} {name} {switch}"
                ),
                ThreadScope => assert_eq!(item, "tls"),
                Memo | Diagnostics => {}
            }
        }
    }
    assert!(setters.is_empty(), "{setters:?}");
    assert!(
        registered.is_empty(),
        "stale declarations: {:?}",
        registered.iter().map(|r| r.2).collect::<Vec<_>>()
    );
}
