//! Persist original translations by verified per-profile output when possible.
//! Otherwise use the complete translator source and settings fingerprint.
//! Both paths include variant, per-program rules, strips and container.
//! Manifest framework adapted from ka1qux / Clancy. VSH5 stays key-bound.

use larp_shader::emit::{
    self,
    key::{self, Covered, Expected, Manifest},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::sync::{Once, OnceLock};

use larp_pipeline::{Cache, CacheKey};
use larp_shader::emit::{HostShader, StaticSampler, Strips, UserData};
use larp_shader::resource::RootIndexedView;
use larp_shader::{HwStage, RootType};

static CACHE: ShaderCache = ShaderCache::new();

struct ShaderCache {
    disk: OnceLock<Opened>,
    canaries: Canaries,
    hits: AtomicU64,
    misses: AtomicU64,
    store_failures: AtomicU64,
    warn_open: Once,
    warn_write: Once,
}

impl ShaderCache {
    const fn new() -> Self {
        Self {
            disk: OnceLock::new(),
            canaries: Canaries::new(),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            store_failures: AtomicU64::new(0),
            warn_open: Once::new(),
            warn_write: Once::new(),
        }
    }

    fn open(&self, dir: PathBuf) {
        match Cache::open(dir.clone()) {
            Ok(cache) => {
                let _ = self.disk.set(Opened {
                    cache,
                    root: dir,
                    trusts: Mutex::new(Vec::new()),
                });
            }
            Err(e) => self.warn_open.call_once(|| {
                self.store_failures.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    error = %e,
                    "shader cache: cannot be opened, every shader is translated afresh"
                );
            }),
        }
    }
}

/// Keeps translated shaders in `dir` from now on.
pub fn use_shader_cache(dir: PathBuf) {
    CACHE.open(dir);
}

/// Shaders found in the cache and translated since the start.
pub(crate) fn counts() -> (u64, u64) {
    (
        CACHE.hits.load(Ordering::Relaxed),
        CACHE.misses.load(Ordering::Relaxed),
    )
}

/// Failed shader publications since startup, plus one if a requested cache
/// could not be opened. Running without requesting a cache is not a failure.
pub fn store_failures() -> u64 {
    CACHE.store_failures.load(Ordering::Relaxed)
}

/// Resolve the same adapter, wave width and heap limits as Play before
/// computing any persistent shader keys, including for Fast preparation.
fn cache_hardware() -> Result<&'static crate::host::Host, &'static str> {
    let host = crate::host::offline_host()?;
    crate::descriptor::host::probe_view_limit();
    Ok(host)
}

/// Fast skips pipeline checks but still needs the hardware translation settings.
pub fn prepare_host_for_cache() -> Result<(), &'static str> {
    cache_hardware().map(|_| ())
}

// Offline preparation owns the process. Only a successful software device
// selection isolates later cache lookups. The environment alone is not
// sufficient since Fast and Play always use hardware.
static OFFLINE_WARP: OnceLock<()> = OnceLock::new();

pub(crate) fn offline_warp() -> bool {
    OFFLINE_WARP.get().is_some()
}

/// Offline pipeline compilation must use the same adapter and translation
/// settings as gameplay, including on hybrid laptops. WARP remains an
/// explicit option for offline validation only.
pub fn pipeline_host() -> Result<larp_shader::emit::host::Host, String> {
    if std::env::var_os("LARP_WARP").is_some_and(|v| v == "1") {
        let device = larp_shader::emit::host::Host::new()?;
        let _ = OFFLINE_WARP.set(());
        return Ok(device);
    }
    let host = cache_hardware()?;
    // SAFETY: the offline creator synchronously submits the supplied
    // descriptor to its own device, just like the runtime creator.
    Ok(unsafe {
        larp_shader::emit::host::Host::with_creator(
            host.device.clone(),
            crate::pipeline::host::compiler_guard::offline,
        )
    })
}

/// Translates `container` through the disk shader cache using the exact same
/// cache key as `larp run`.
pub fn warm_container(container: &[u8]) -> Result<HostShader, String> {
    let hex = blake3::hash(container).to_hex();
    if replacement_abi(container, &hex[..16], None) {
        host_shader_unpromoted(container)
    } else {
        host_shader(container)
    }
}

/// Replacement code expects the original unpromoted bindings. A stripped
/// program keeps the translated code and its ordinary ABI in both paths.
pub(crate) fn replacement_abi(container: &[u8], hash: &str, stage: Option<&str>) -> bool {
    use_replacement_abi(
        stage,
        |stage| crate::shader_replace::has(hash, stage),
        || {
            let c = larp_shader::Container::parse(container).ok()?;
            let programs = larp_shader::native_programs(c.part(larp_shader::FourCC::DXIL)?.data).ok()?;
            programs.iter().find_map(|p| crate::shader_replace::stage_name(p.stage))
        },
        || postfx_strips(container).any(),
    )
}

fn use_replacement_abi(
    stage: Option<&str>,
    has: impl Fn(&str) -> bool,
    discover: impl FnOnce() -> Option<&'static str>,
    stripped: impl FnOnce() -> bool,
) -> bool {
    // Offline discovery has no stage. Decode native programs only for
    // candidate hashes, then verify the actual stage just as gameplay does.
    let stage = stage.or_else(|| {
        if ["vertex", "pixel", "compute", "mesh"].into_iter().any(&has) {
            discover()
        } else {
            None
        }
    });
    stage.is_some_and(has) && !stripped()
}

/// Shaders found in the disk cache and newly translated during this process.
pub fn stats() -> (u64, u64) {
    counts()
}

/// Feeds a Rust source file into `hash` with comments (`//...`, `/*...*/`) and
/// inconsequential whitespace stripped. The separate complete source stamp
/// also covers the rule tables and conservatively detects local edits.
fn hash_source_normalized(hash: &mut blake3::Hasher, source: &str) {
    let bytes = source.as_bytes();
    let mut norm = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut in_char = false;
    let mut block_depth = 0usize;
    let mut last_ws = true;
    while i < bytes.len() {
        let b = bytes[i];
        if block_depth > 0 {
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                block_depth += 1;
                i += 2;
            } else if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                if block_depth == 0 && !last_ws {
                    norm.push(b' ');
                    last_ws = true;
                }
            } else {
                i += 1;
            }
            continue;
        }
        if in_str {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if in_char {
            norm.push(b);
            if b == b'\\' && i + 1 < bytes.len() {
                norm.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if b == b'\'' {
                in_char = false;
            }
            last_ws = false;
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if b.is_ascii_whitespace() {
            if !last_ws {
                norm.push(b' ');
                last_ws = true;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
        } else if b == b'\'' && i + 2 < bytes.len() && (bytes[i + 1] == b'\\' || bytes[i + 2] == b'\'') {
            in_char = true;
        }
        norm.push(b);
        last_ws = false;
        i += 1;
    }
    while norm.last() == Some(&b' ') {
        norm.pop();
    }
    hash.update(&(norm.len() as u64).to_le_bytes());
    hash.update(&norm);
}

struct BuildState {
    generation: u64,
    warp: bool,
    settings: emit::EffectiveSettings,
    signature: [u8; 16],
    settings_hash: [u8; 32],
    source: [u8; 32],
    profile: Option<u16>,
    ready: bool,
}

fn source_stamp(settings: &[u8; 32], warp: bool) -> [u8; 32] {
    static NORMALIZED: OnceLock<[u8; 32]> = OnceLock::new();
    let normalized = NORMALIZED.get_or_init(|| {
        let mut hash = blake3::Hasher::new();
        for file in larp_shader::sources().iter().copied().chain([
            include_str!("../../larp-shader/translation_format.rs"),
            include_str!("shader_cache.rs"),
        ]) {
            hash_source_normalized(&mut hash, file);
        }
        *hash.finalize().as_bytes()
    });
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka source\0");
    hash.update(normalized);
    hash.update(&key::unhex::<32>(key::SOURCES_DIGEST).unwrap());
    hash.update(settings);
    hash.update(&[u8::from(warp)]);
    *hash.finalize().as_bytes()
}

fn matching_profile(
    table: Option<&Manifest>,
    sources: &str,
    s: &emit::EffectiveSettings,
    signature: &[u8; 16],
    eligible: bool,
) -> Option<u16> {
    if !eligible
        || s.diagnostics
        || s.custom()
        || !matches!(s.max_wave, 32 | 64)
        || s.view_heap == 0
        || s.view_title == 0
    {
        return None;
    }
    table?.profile_for(sources, signature, &s.text())
}

// Host selection and the view probe have their own publication barriers.
// The generation only invalidates snapshots after those barriers complete.
fn build() -> Arc<BuildState> {
    static STATE: RwLock<Option<Arc<BuildState>>> = RwLock::new(None);
    loop {
        let warp = offline_warp();
        let selected = crate::vendor::selected();
        if selected && !warp {
            crate::descriptor::host::probe_view_limit();
        }
        let generation = emit::settings_generation();
        if let Some(state) = STATE.read().unwrap().as_ref().filter(|s| s.generation == generation && s.warp == warp) {
            return state.clone();
        }
        let settings = emit::effective_settings();
        let ready = warp || (selected && settings.view_heap != 0 && settings.view_title != 0);
        let settings_hash = emit::settings_hash(&settings);
        let signature = settings_hash[..16].try_into().unwrap();
        let eligible = ready
            && !warp
            && key::release_build()
            && !cfg!(feature = "diagnostics")
            && crate::vendor::policy().translation_supported;
        let profile = matching_profile(key::manifest(), key::SOURCES_DIGEST, &settings, &signature, eligible);
        let source = source_stamp(&settings_hash, warp);
        let state = Arc::new(BuildState {
            generation,
            warp,
            settings,
            signature,
            settings_hash,
            source,
            profile,
            ready,
        });
        if generation != emit::settings_generation() || warp != offline_warp() || selected != crate::vendor::selected()
        {
            continue;
        }
        if ready {
            let mut cache = STATE.write().unwrap();
            if generation != emit::settings_generation() || warp != offline_warp() {
                continue;
            }
            if let Some(current) = cache.as_ref().filter(|s| s.generation == generation && s.warp == warp) {
                return current.clone();
            }
            let reason = if !eligible {
                "host or build"
            } else if state.settings.custom() {
                "custom settings"
            } else if key::manifest().is_none() {
                "missing or invalid manifest"
            } else if profile.is_none() {
                "source or settings mismatch"
            } else {
                "verified table"
            };
            tracing::info!(?profile,signature=%key::hex(&signature),reason,"shader cache: translation identity");
            *cache = Some(state.clone());
        }
        return state;
    }
}

pub(crate) fn translation_settings() -> [u8; 32] {
    build().settings_hash
}

pub(crate) fn warm_index_allowed() -> bool {
    let state = build();
    if !state.ready || offline_warp() {
        return false;
    }
    if state.profile.is_some() {
        let Some(opened) = CACHE.disk.get() else { return false };
        if !opened.trust(state.signature).trusted() {
            return false;
        }
    }
    state.generation == emit::settings_generation()
}

pub(crate) fn check_warm_index() -> bool {
    let state = build();
    if state.profile.is_some()
        && let Some(disk) = CACHE.disk.get()
    {
        disk.trust(state.signature).check_marker();
    }
    warm_index_allowed() && state.generation == emit::settings_generation()
}

pub(crate) fn host_shader(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::Base)
}
pub(crate) fn host_shader_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::BaseUnpromoted)
}
pub(crate) fn host_shader_quad_masked(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::Quad)
}
pub(crate) fn host_shader_quad_unpromoted(container: &[u8]) -> Result<HostShader, String> {
    translation(container, Variant::QuadUnpromoted)
}

fn translate_uncached(c: &[u8], variant: Variant, strips: Strips) -> Result<HostShader, String> {
    let translate = || match variant {
        Variant::Base | Variant::BaseUnpromoted => emit::translate(c),
        Variant::Quad | Variant::QuadUnpromoted => emit::translate_quad_masked(c),
    };
    emit::with_postfx_strips(strips, || match variant {
        Variant::BaseUnpromoted | Variant::QuadUnpromoted => emit::with_promote_cbvs_disabled(translate),
        _ => translate(),
    })
    .map_err(|e| e.to_string())
}

#[derive(Clone, Copy)]
enum Variant {
    Base,
    Quad,
    BaseUnpromoted,
    QuadUnpromoted,
}

fn variant_id(variant: Variant) -> &'static str {
    match variant {
        Variant::Base => "shader.dxil",
        Variant::Quad => "shader-quad-mask.dxil",
        Variant::BaseUnpromoted => "shader-replace-base.dxil",
        Variant::QuadUnpromoted => "shader-quad-mask-lean.dxil",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyBasis {
    Source,
    Output {
        profile: u16,
        signature: [u8; 16],
        digest: u64,
    },
}

#[derive(Clone)]
struct Lookup {
    key: CacheKey,
    source: CacheKey,
    basis: KeyBasis,
    generation: u64,
    trust: Option<Arc<Trust>>,
}

impl Lookup {
    fn current(&self) -> bool {
        self.generation == emit::settings_generation()
    }
    fn allowed(&self) -> bool {
        self.current() && self.trust.as_ref().is_none_or(|t| t.trusted())
    }
}

fn basis(state: &BuildState, table: Option<&Manifest>, container: &[u8], variant: Variant, strips: Strips) -> KeyBasis {
    let Some(profile) = state.profile else {
        return KeyBasis::Source;
    };
    if !state.ready || strips.any() {
        return KeyBasis::Source;
    }
    let covered = match variant {
        Variant::Base => Covered::Base,
        Variant::Quad => Covered::Quad,
        Variant::BaseUnpromoted | Variant::QuadUnpromoted => return KeyBasis::Source,
    };
    match table.and_then(|m| m.expected(profile, blake3::hash(container).as_bytes(), covered)) {
        Some(Expected::Digest(digest)) => KeyBasis::Output {
            profile,
            signature: state.signature,
            digest,
        },
        _ => KeyBasis::Source,
    }
}

fn output_key(
    id: &str,
    signature: &[u8; 16],
    digest: u64,
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
) -> CacheKey {
    let input = [
        b"vodka out\0".as_slice(),
        &FORMAT.to_le_bytes(),
        signature,
        &digest.to_be_bytes(),
        &[u8::from(wave32), u8::from(diagnostics)],
        rules,
        container,
    ]
    .concat();
    CacheKey::for_version(id, 3, &input)
}

fn translation_key(state: &BuildState, container: &[u8], variant: Variant, strips: Strips) -> Lookup {
    let id = variant_id(variant);
    let wave32 = state.settings.wave32;
    let diagnostics = emit::differs_by_diagnostics(container);
    let rules = postfx_key(emit::rules_for(container), strips);
    let source = cache_key(id, &state.source, wave32, diagnostics, &rules, container);
    let mut lookup = Lookup {
        key: source,
        source,
        basis: KeyBasis::Source,
        generation: state.generation,
        trust: None,
    };
    let basis = basis(state, key::manifest(), container, variant, strips);
    if let KeyBasis::Output { signature, digest, .. } = basis
        && let Some(disk) = CACHE.disk.get()
    {
        let trust = disk.trust(signature);
        if trust.trusted() {
            lookup.key = output_key(id, &signature, digest, wave32, diagnostics, &rules, container);
            lookup.basis = basis;
            lookup.trust = Some(trust);
        }
    }
    lookup
}

/// Probe persistence before shedding DXIL. A miss must never translate,
/// repair an entry or contribute to gameplay hit/miss counts.
pub(crate) fn cached_dxil(container: &[u8], quad: bool) -> Option<Vec<u8>> {
    cached_dxil_variant(container, quad, false)
}

/// Variant-aware persistence probe (promoted vs unpromoted fallback).
pub(crate) fn cached_dxil_variant(container: &[u8], quad: bool, unpromoted: bool) -> Option<Vec<u8>> {
    let variant = match (quad, unpromoted) {
        (false, false) => Variant::Base,
        (true, false) => Variant::Quad,
        (false, true) => Variant::BaseUnpromoted,
        (true, true) => Variant::QuadUnpromoted,
    };
    CACHE.disk.get()?;
    let state = build();
    if !state.ready {
        return None;
    }
    CACHE.cached_dxil(|| translation_key(&state, container, variant, postfx_strips(container)))
}

fn translation(container: &[u8], variant: Variant) -> Result<HostShader, String> {
    let strips = postfx_strips(container);
    let translate = |c: &[u8]| translate_uncached(c, variant, strips);
    let out = loop {
        if CACHE.disk.get().is_none() {
            break translate(container);
        }
        let state = build();
        if !state.ready {
            break translate(container);
        }
        let result = CACHE.cached(
            container,
            variant,
            || translation_key(&state, container, variant, strips),
            translate,
        );
        if state.generation == emit::settings_generation() {
            break result;
        }
    };
    if strips.any() {
        stripped(container, variant_id(variant), strips, &out);
    }
    out
}

/// Whether each screen effect is kept, as the settings asked ([`ask_depth_of_field`],
/// [`ask_vignette`], [`ask_dark_edges`], [`ask_heat_haze`]); kept unless asked otherwise.
static KEEP_DEPTH_OF_FIELD: AtomicBool = AtomicBool::new(true);
static KEEP_VIGNETTE: AtomicBool = AtomicBool::new(true);
static KEEP_DARK_EDGES: AtomicBool = AtomicBool::new(true);
static KEEP_HEAT_HAZE: AtomicBool = AtomicBool::new(true);

/// The screen effects left out, as they were asked at the first translation ([`postfx_asked`]).
static ASKED: OnceLock<Strips> = OnceLock::new();

/// Keeps the title's depth of field (`kept`) or leaves it out of the programs that work out a
/// circle of confusion (the `F10` `depth_of_field` row, `LARP_DEPTH_OF_FIELD`). Given by
/// `larp_hle::settings` when it loads, before the title runs: read once, at the first
/// translation, so a later ask changes nothing until the next start.
pub fn ask_depth_of_field(kept: bool) {
    ask(&KEEP_DEPTH_OF_FIELD, kept, "depth_of_field", |s| s.dof);
}

/// Keeps the vignette of the title's final composite (`kept`) or leaves it out (the `F10`
/// `vignette` row, `LARP_VIGNETTE`); as [`ask_depth_of_field`].
pub fn ask_vignette(kept: bool) {
    ask(&KEEP_VIGNETTE, kept, "vignette", |s| s.vignette);
}

/// Keeps the screen gradient behind the dark screen edges (`kept`) or leaves it out of the
/// composite and of the local-exposure grid together (the `F10` `dark_edges` row,
/// `LARP_DARK_EDGES`); as [`ask_depth_of_field`].
pub fn ask_dark_edges(kept: bool) {
    ask(&KEEP_DARK_EDGES, kept, "dark_edges", |s| s.gradient);
}

/// Keeps the heat-haze shimmer distortion (`kept`) or takes the built-in zero-heat-haze skip
/// path in `PS_EarlyComposite_HeatHaze_*` and `CS_*ApplyDiffusionInScattering_HeatHaze` (the
/// `F10` `heat_haze` row, `LARP_HEAT_HAZE`); as [`ask_depth_of_field`].
pub fn ask_heat_haze(kept: bool) {
    ask(&KEEP_HEAT_HAZE, kept, "heat_haze", |s| s.heat_haze);
}

fn ask(keep: &AtomicBool, kept: bool, row: &str, left_out: fn(Strips) -> bool) {
    keep.store(kept, Ordering::Relaxed);
    if let Some(&asked) = ASKED.get()
        && left_out(asked) == kept
    {
        tracing::warn!(
            row,
            kept,
            "screen effects: asked after the first translation, it takes effect at the next start"
        );
    }
}

/// The strips for the screen effects kept or not.
fn strips_of(depth_of_field: bool, vignette: bool, dark_edges: bool, heat_haze: bool) -> Strips {
    Strips {
        vignette: !vignette,
        gradient: !dark_edges,
        dof: !depth_of_field,
        heat_haze: !heat_haze,
    }
}

/// The screen effects left out, read once at the first translation (the settings ask before
/// the title runs, [`ask_depth_of_field`]) and said then when any is. Ported from Darner's
/// `darner-gpu` `shader_cache` (GPL-3.0-or-later, release v2026.12.04.01). The translator reads
/// none of them, so they are not in `larp_shader::SWITCHES`: only the programs they change get
/// keys of their own ([`postfx_key`]).
pub(crate) fn postfx_asked() -> Strips {
    *ASKED.get_or_init(|| {
        let asked = strips_of(
            KEEP_DEPTH_OF_FIELD.load(Ordering::Relaxed),
            KEEP_VIGNETTE.load(Ordering::Relaxed),
            KEEP_DARK_EDGES.load(Ordering::Relaxed),
            KEEP_HEAT_HAZE.load(Ordering::Relaxed),
        );
        if asked.any() {
            tracing::info!(
                depth_of_field = !asked.dof,
                vignette = !asked.vignette,
                dark_edges = !asked.gradient,
                heat_haze = !asked.heat_haze,
                "screen effects left out (F10 depth_of_field / vignette / dark_edges / heat_haze, \
                 LARP_DEPTH_OF_FIELD / LARP_VIGNETTE / LARP_DARK_EDGES / LARP_HEAT_HAZE = 0): \
                 the programs they change are translated without them"
            );
        }
        asked
    })
}

/// Which of the screen effects asked to be left out ([`postfx_asked`]) change the program of
/// `container` (`larp_shader::emit::postfx_strips_for`: only a program of exactly the shape
/// looked for); none when none is asked, without a look at the container.
pub(crate) fn postfx_strips(container: &[u8]) -> Strips {
    let asked = postfx_asked();
    if !asked.any() {
        return Strips::default();
    }
    larp_shader::emit::postfx_strips_for(container, asked)
}

/// The key part of a program's rules by hash (`larp_shader::emit::rules_for`), with the screen
/// effects left out of it: `rules` unchanged when none is, so every other program keeps its
/// entry, whatever the options; else a digest of its own for each set of them, so a
/// translation is never served to a run that leaves out other effects.
fn postfx_key(rules: [u8; 32], strips: Strips) -> [u8; 32] {
    if !strips.any() {
        return rules;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(&rules);
    hasher.update(b"postfx strips");
    hasher.update(&[
        u8::from(strips.vignette),
        u8::from(strips.gradient),
        u8::from(strips.dof),
        u8::from(strips.heat_haze),
    ]);
    *hasher.finalize().as_bytes()
}

/// Says that a program was given out with screen effects left out: a warning when it does not
/// translate without them.
fn stripped(container: &[u8], id: &'static str, strips: Strips, out: &Result<HostShader, String>) {
    let hash = blake3::hash(container).to_hex();
    let hash = &hash[..16];
    match out {
        Err(e) => tracing::warn!(
            hash,
            entry = id,
            ?strips,
            error = %e,
            "screen effects left out: the program does not translate without them"
        ),
        Ok(_) => tracing::debug!(hash, entry = id, ?strips, "screen effects left out of this program"),
    }
}

/// `diagnostics`: whether this build's translation of the container is one a
/// build without the diagnostics feature does not make
/// (`larp_shader::emit::differs_by_diagnostics`). Only those entries are
/// kept apart: every other translation is the same in both builds, which
/// share them. `rules`: the digest of the rules by hash that apply to the
/// container's program (`larp_shader::emit::rules_for`).
fn cache_key(
    id: &'static str,
    build: &[u8; 32],
    wave32: bool,
    diagnostics: bool,
    rules: &[u8; 32],
    container: &[u8],
) -> CacheKey {
    let _zone = larp_tracy::zone!("cache: look up");
    let input = [
        &build[..],
        &[u8::from(wave32)],
        &[u8::from(diagnostics)],
        &rules[..],
        container,
    ]
    .concat();
    // Version 2 distinguishes translations made for 32-lane hosts.
    CacheKey::for_version(id, 2, &input)
}

struct Opened {
    cache: Cache,
    root: PathBuf,
    trusts: Mutex<Vec<([u8; 16], Arc<Trust>)>>,
}
impl Opened {
    fn trust(&self, signature: [u8; 16]) -> Arc<Trust> {
        let find =
            |list: &Vec<([u8; 16], Arc<Trust>)>| list.iter().find(|(s, _)| *s == signature).map(|(_, t)| t.clone());
        if let Some(t) = find(&self.trusts.lock().unwrap()) {
            return t;
        }
        let trust = Arc::new(Trust::new(&self.root, key::SOURCES_DIGEST, signature));
        let mut list = self.trusts.lock().unwrap();
        if let Some(t) = find(&list) {
            return t;
        }
        list.push((signature, trust.clone()));
        trust
    }
}
struct Trust {
    marker: PathBuf,
    rejected: AtomicBool,
    publication: Mutex<()>,
}
impl Trust {
    fn new(root: &Path, sources: &str, signature: [u8; 16]) -> Self {
        let marker = root.join(format!(
            "translation-distrust-{}-{}",
            &sources[..16],
            key::hex(&signature)
        ));
        let trust = Self {
            marker,
            rejected: AtomicBool::new(false),
            publication: Mutex::new(()),
        };
        trust.check_marker();
        trust
    }
    fn trusted(&self) -> bool {
        !self.rejected.load(Ordering::Acquire)
    }
    fn check_marker(&self) {
        if !matches!(std::fs::symlink_metadata(&self.marker),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
            let _guard = self.publication.lock().unwrap();
            self.rejected.store(true, Ordering::Release);
        }
    }
    fn reject(&self, container: &[u8], variant: Variant, basis: KeyBasis, actual: Option<u64>) {
        let KeyBasis::Output {
            profile,
            signature,
            digest,
        } = basis
        else {
            return;
        };
        {
            let _guard = self.publication.lock().unwrap();
            if self.rejected.swap(true, Ordering::AcqRel) {
                return;
            }
        }
        tracing::warn!(id=key::program_id(container),variant=variant_id(variant),profile,
            signature=%key::hex(&signature),expected=digest,?actual,"shader cache: output verification failed");
        if let Err(error) = std::fs::File::create_new(&self.marker)
            && error.kind() != std::io::ErrorKind::AlreadyExists
        {
            tracing::warn!(%error,"shader cache: cannot persist distrust marker");
        }
    }
}

fn read_shader(path: &Path, lookup: &Lookup) -> Option<HostShader> {
    let _zone = larp_tracy::zone!("shader cache: read");
    let bytes = std::fs::read(path).ok()?;
    let shader = decode(&lookup.key, &bytes)?;
    if let KeyBasis::Output { digest, .. } = lookup.basis
        && digest_body_bytes(&bytes[..bytes.len() - blake3::OUT_LEN]) != digest
    {
        return None;
    }
    lookup.allowed().then_some(shader)
}

impl ShaderCache {
    fn cached_dxil(&self, key: impl FnOnce() -> Lookup) -> Option<Vec<u8>> {
        let disk = self.disk.get()?;
        let lookup = key();
        let shader = read_shader(&disk.cache.path_for(&lookup.key), &lookup)?;
        lookup.allowed().then_some(shader.dxil)
    }

    fn cached(
        &self,
        container: &[u8],
        variant: Variant,
        key: impl FnOnce() -> Lookup,
        translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
    ) -> Result<HostShader, String> {
        let Some(disk) = self.disk.get() else {
            return translate(container);
        };
        let lookup = key();
        if let Some(shader) = read_shader(&disk.cache.path_for(&lookup.key), &lookup) {
            let _guard = lookup.trust.as_ref().map(|t| t.publication.lock().unwrap());
            if lookup.allowed() {
                if lookup.trust.is_some() {
                    self.canaries.enqueue(container, variant, &lookup, &disk.cache);
                }
                self.hits.fetch_add(1, Ordering::Relaxed);
                return Ok(shader);
            }
        }
        if !lookup.current() {
            return Err("translation settings changed".into());
        }
        let shader = translate(container).inspect_err(|_| {
            if lookup.current()
                && let Some(t) = &lookup.trust
            {
                t.reject(container, variant, lookup.basis, None)
            }
        })?;
        if !lookup.current() {
            return Ok(shader);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        let body = encode_body(&shader);
        if let KeyBasis::Output { digest, .. } = lookup.basis
            && let Some(t) = &lookup.trust
        {
            let actual = digest_body_bytes(&body);
            if actual != digest && lookup.current() {
                t.reject(container, variant, lookup.basis, Some(actual))
            }
        }
        // Only the final decision is serialized. A store already in flight
        // when trust is withdrawn can no longer be read through this profile.
        let key = {
            let _guard = lookup.trust.as_ref().map(|t| t.publication.lock().unwrap());
            if !lookup.current() {
                return Ok(shader);
            }
            if lookup.allowed() { lookup.key } else { lookup.source }
        };
        if let Err(error) = disk.cache.store(&key, &bind_body(&key, body)) {
            self.store_failures.fetch_add(1, Ordering::Relaxed);
            self.warn_write
                .call_once(|| tracing::warn!(%error,"shader cache: write failed, using the translation in memory"));
        }
        Ok(shader)
    }
}

const CANARY_LIMIT: usize = 8;
struct Canary {
    container: Vec<u8>,
    variant: Variant,
    lookup: Lookup,
    cache: Cache,
}
impl Canary {
    /// Returns `Ok(true)` if verified, `Ok(false)` if stale/invalidated and
    /// discarded, or `Err` on a real digest mismatch or cache-write failure.
    fn replay(&self, translate: impl FnOnce() -> Result<HostShader, String>) -> Result<bool, String> {
        let lookup = &self.lookup;
        if !lookup.allowed() {
            return Ok(false);
        }
        let KeyBasis::Output { digest, .. } = lookup.basis else {
            return Ok(false);
        };
        let body = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| translate().map(|s| encode_body(&s))))
            .ok()
            .and_then(Result::ok);
        if !lookup.current() {
            return Ok(false);
        }
        let actual = body.as_deref().map(digest_body_bytes);
        if actual != Some(digest) {
            lookup
                .trust
                .as_ref()
                .unwrap()
                .reject(&self.container, self.variant, lookup.basis, actual);
            if let Some(bytes) = body {
                self.cache
                    .store(&lookup.source, &bind_body(&lookup.source, bytes))
                    .map_err(|e| e.to_string())?;
            }
            return Err("translation canary mismatch".into());
        }
        Ok(true)
    }
}
struct Worker {
    tx: std::sync::mpsc::SyncSender<Canary>,
    join: std::thread::JoinHandle<Result<usize, String>>,
}
impl Worker {
    fn start() -> Result<Self, String> {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};
        let (tx, rx) = std::sync::mpsc::sync_channel::<Canary>(CANARY_LIMIT);
        let join = crate::pipeline::worker_builder()
            .name("translation-canary".into())
            .spawn(move || {
                // SAFETY: only change the current background worker's priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                let mut completed = 0;
                for job in rx.into_iter().take(CANARY_LIMIT) {
                    if job.replay(|| translate_uncached(&job.container, job.variant, Strips::default()))? {
                        completed += 1;
                    }
                }
                Ok(completed)
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, join })
    }
}

struct Canaries {
    eligible: std::sync::atomic::AtomicUsize,
    worker: Mutex<Option<Result<Worker, String>>>,
    result: OnceLock<Result<usize, String>>,
}
impl Canaries {
    const fn new() -> Self {
        Self {
            eligible: std::sync::atomic::AtomicUsize::new(0),
            worker: Mutex::new(None),
            result: OnceLock::new(),
        }
    }
    fn enqueue(&self, container: &[u8], variant: Variant, lookup: &Lookup, cache: &Cache) {
        if self.eligible.fetch_add(1, Ordering::Relaxed) >= CANARY_LIMIT {
            return;
        }
        let mut worker = self.worker.lock().unwrap();
        if let Ok(worker) = worker.get_or_insert_with(Worker::start) {
            let job = Canary {
                container: container.to_vec(),
                variant,
                lookup: lookup.clone(),
                cache: cache.clone(),
            };
            if worker.tx.try_send(job).is_err() {
                tracing::warn!("translation canary worker stopped early");
            }
        }
    }
    // Offline only, after all producers have returned. Never join on a hit.
    fn finish(&self) -> Result<usize, String> {
        self.result
            .get_or_init(|| {
                let expected = self.eligible.load(Ordering::Acquire).min(CANARY_LIMIT);
                let worker = self.worker.lock().unwrap().take().transpose()?;
                let completed = if let Some(Worker { tx, join }) = worker {
                    drop(tx);
                    join.join().map_err(|_| "translation canary panicked")??
                } else {
                    0
                };
                if completed != expected {
                    return Err(format!("incomplete translation canaries: {completed}/{expected}"));
                }
                Ok(completed)
            })
            .clone()
    }
}
pub fn finish_canaries() -> Result<usize, String> {
    let count = CACHE.canaries.finish()?;
    if let Some(disk) = CACHE.disk.get()
        && disk.trusts.lock().unwrap().iter().any(|(_, t)| !t.trusted())
    {
        return Err("translation manifest distrusted".into());
    }
    Ok(count)
}

/// The cache file format's name. `VSH5`: adds promoted root/table bindings,
/// `raw_uav_shift_base`, and `packed_shifts` (with VODKA's BLAKE3 entry digest);
/// older formats are ignored and translated again.
const MAGIC: &[u8; 4] = b"VSH5";
const STAGES: [HwStage; 8] = [
    HwStage::Ls,
    HwStage::Hs,
    HwStage::Es,
    HwStage::Gs,
    HwStage::Vs,
    HwStage::Ps,
    HwStage::Ms,
    HwStage::Cs,
];

fn root_code(r: RootType) -> u32 {
    match r {
        RootType::Constants => 0,
        RootType::Descriptor => 1,
        RootType::Table => 2,
        RootType::ImmediateSampler => 3,
        RootType::ResourceHeap => 4,
        RootType::SamplerHeap => 5,
        RootType::Other(x) => 6 + x,
    }
}

fn root_type(code: u32) -> RootType {
    match code {
        0 => RootType::Constants,
        1 => RootType::Descriptor,
        2 => RootType::Table,
        3 => RootType::ImmediateSampler,
        4 => RootType::ResourceHeap,
        5 => RootType::SamplerHeap,
        x => RootType::Other(x - 6),
    }
}

/// Bind the complete entry, including its magic, to the requested conversion.
/// A valid shader copied from another variant must also fail verification.
fn entry_digest(key: &CacheKey, body: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(key.as_bytes());
    hash.update(body);
    hash.finalize()
}

pub const FORMAT: u32 = key::BODY_FORMAT;

fn digest_body_bytes(body: &[u8]) -> u64 {
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka translation body\0");
    hash.update(&FORMAT.to_le_bytes());
    hash.update(body);
    u64::from_be_bytes(hash.finalize().as_bytes()[..8].try_into().unwrap())
}

pub fn body_digest(shader: &HostShader) -> u64 {
    digest_body_bytes(&encode_body(shader))
}

pub fn abi_digest(shader: &HostShader) -> [u8; 32] {
    let mut abi = shader.clone();
    abi.dxil.clear();
    let mut hash = blake3::Hasher::new();
    hash.update(b"vodka translation abi\0");
    hash.update(&encode_body(&abi));
    *hash.finalize().as_bytes()
}

fn encode_body(s: &HostShader) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    let word = |out: &mut Vec<u8>, v: u32| out.extend(v.to_le_bytes());
    let stage = STAGES.iter().position(|&x| x == s.stage).unwrap_or(0) as u32;
    word(&mut out, stage);
    word(&mut out, s.dxil.len() as u32);
    out.extend(&s.dxil);
    word(&mut out, s.user_data.len() as u32);
    for u in &s.user_data {
        for v in [u.index, u32::from(u.slot), root_code(u.root), u.dword] {
            word(&mut out, v);
        }
    }
    word(&mut out, s.samplers.len() as u32);
    for sampler in &s.samplers {
        for &v in sampler {
            word(&mut out, v);
        }
    }
    word(&mut out, s.static_samplers.len() as u32);
    for t in &s.static_samplers {
        let [u, v, w] = t.address;
        let words = [
            t.filter,
            u,
            v,
            w,
            t.mip_lod_bias.to_bits(),
            t.max_anisotropy,
            t.comparison,
            t.border,
            t.min_lod.to_bits(),
            t.max_lod.to_bits(),
        ];
        for v in words {
            word(&mut out, v);
        }
    }
    for slots in [&s.root_cbvs, &s.root_srvs, &s.root_uavs] {
        word(&mut out, slots.len() as u32);
        out.extend(slots);
    }
    word(&mut out, s.root_indexed_views.len() as u32);
    for view in &s.root_indexed_views {
        for value in [
            u32::from(view.table_slot),
            u32::from(view.constant_slot),
            view.constant_dword,
            view.byte_offset,
            u32::from(view.shift),
        ] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.half_views.len() as u32);
    for &(slot, dword) in &s.half_views {
        word(&mut out, u32::from(slot));
        word(&mut out, dword);
    }
    word(&mut out, s.half_accesses);
    for n in s.lds_meetings {
        word(&mut out, n);
    }
    word(&mut out, s.constant_reads.len() as u32);
    for &(slot, dword, end, computed) in &s.constant_reads {
        for value in [u32::from(slot), dword, end, computed] {
            word(&mut out, value);
        }
    }
    word(&mut out, s.slot_views.len() as u32);
    for &(slot, entry) in &s.slot_views {
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_cbvs.len() as u32);
    for &(b_reg, slot, entry) in &s.promoted_cbvs {
        word(&mut out, u32::from(b_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
    }
    word(&mut out, s.promoted_srvs.len() as u32);
    for &(t_reg, slot, entry, max_bytes) in &s.promoted_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, max_bytes);
    }
    word(&mut out, s.promoted_table_srvs.len() as u32);
    for &(t_reg, slot, entry, shape) in &s.promoted_table_srvs {
        word(&mut out, u32::from(t_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.promoted_bundle));
    word(&mut out, s.promoted_samplers.len() as u32);
    for &(s_reg, slot, first, count) in &s.promoted_samplers {
        word(&mut out, u32::from(s_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, first);
        word(&mut out, u32::from(count));
    }
    word(&mut out, s.promoted_table_uavs.len() as u32);
    for &(u_reg, slot, entry, shape) in &s.promoted_table_uavs {
        word(&mut out, u32::from(u_reg));
        word(&mut out, u32::from(slot));
        word(&mut out, entry);
        word(&mut out, u32::from(shape));
    }
    word(&mut out, u32::from(s.packed_shifts));
    word(&mut out, u32::from(s.raw_uav_shift_base));
    out
}

#[cfg(test)]
fn encode(key: &CacheKey, s: &HostShader) -> Vec<u8> {
    bind_body(key, encode_body(s))
}

fn bind_body(key: &CacheKey, mut out: Vec<u8>) -> Vec<u8> {
    let digest = entry_digest(key, &out);
    out.extend_from_slice(digest.as_bytes());
    out
}

fn decode(key: &CacheKey, bytes: &[u8]) -> Option<HostShader> {
    struct Reader<'a>(&'a [u8]);
    impl<'a> Reader<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, rest) = self.0.split_at_checked(n)?;
            self.0 = rest;
            Some(head)
        }
        fn word(&mut self) -> Option<u32> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
        }
        fn list(&mut self) -> Option<Vec<u8>> {
            let n = self.word()? as usize;
            Some(self.take(n)?.to_vec())
        }
    }
    let (body, digest) = bytes.split_last_chunk::<{ blake3::OUT_LEN }>()?;
    let payload = body.strip_prefix(MAGIC)?;
    if entry_digest(key, body).as_bytes() != digest {
        return None;
    }
    let mut r = Reader(payload);
    let stage = *STAGES.get(r.word()? as usize)?;
    let dxil = r.list()?;
    let n = r.word()? as usize;
    let mut user_data = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        user_data.push(UserData {
            index: r.word()?,
            slot: u8::try_from(r.word()?).ok()?,
            root: root_type(r.word()?),
            dword: r.word()?,
        });
    }
    let n = r.word()? as usize;
    let mut samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        samplers.push([r.word()?, r.word()?, r.word()?, r.word()?]);
    }
    let n = r.word()? as usize;
    let mut static_samplers = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        static_samplers.push(StaticSampler {
            filter: r.word()?,
            address: [r.word()?, r.word()?, r.word()?],
            mip_lod_bias: f32::from_bits(r.word()?),
            max_anisotropy: r.word()?,
            comparison: r.word()?,
            border: r.word()?,
            min_lod: f32::from_bits(r.word()?),
            max_lod: f32::from_bits(r.word()?),
        });
    }
    let root_cbvs = r.list()?;
    let root_srvs = r.list()?;
    let root_uavs = r.list()?;
    let n = r.word()? as usize;
    let mut root_indexed_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        root_indexed_views.push(RootIndexedView {
            table_slot: u8::try_from(r.word()?).ok()?,
            constant_slot: u8::try_from(r.word()?).ok()?,
            constant_dword: r.word()?,
            byte_offset: r.word()?,
            shift: u8::try_from(r.word()?).ok().filter(|&s| s < 32)?,
        });
    }
    let n = r.word()? as usize;
    let mut half_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        half_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let half_accesses = r.word()?;
    let lds_meetings = [r.word()?, r.word()?];
    let n = r.word()? as usize;
    let mut constant_reads = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        constant_reads.push((u8::try_from(r.word()?).ok()?, r.word()?, r.word()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut slot_views = Vec::with_capacity(n.min(256));
    for _ in 0..n {
        slot_views.push((u8::try_from(r.word()?).ok()?, r.word()?));
    }
    let n = r.word()? as usize;
    let mut promoted_cbvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_cbvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            r.word()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_srvs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_srvs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let promoted_bundle = u8::try_from(r.word()?).ok()?;
    let n = r.word()? as usize;
    let mut promoted_samplers = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_samplers.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let n = r.word()? as usize;
    let mut promoted_table_uavs = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        promoted_table_uavs.push((
            u8::try_from(r.word()?).ok()?,
            u8::try_from(r.word()?).ok()?,
            r.word()?,
            u8::try_from(r.word()?).ok()?,
        ));
    }
    let packed_shifts = r.word()? != 0;
    let raw_uav_shift_base = u8::try_from(r.word()?).ok()?;
    r.0.is_empty().then_some(HostShader {
        stage,
        dxil,
        user_data,
        samplers,
        static_samplers,
        root_cbvs,
        root_srvs,
        root_uavs,
        root_indexed_views,
        half_views,
        half_accesses,
        lds_meetings,
        constant_reads,
        slot_views,
        promoted_cbvs,
        promoted_srvs,
        promoted_table_srvs,
        promoted_bundle,
        promoted_samplers,
        promoted_table_uavs,
        raw_uav_shift_base,
        packed_shifts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source_lookup(key: CacheKey) -> Lookup {
        Lookup {
            key,
            source: key,
            generation: emit::settings_generation(),
            basis: KeyBasis::Source,
            trust: None,
        }
    }

    impl ShaderCache {
        fn test_cached(
            &self,
            c: &[u8],
            key: impl FnOnce() -> CacheKey,
            translate: impl FnOnce(&[u8]) -> Result<HostShader, String>,
        ) -> Result<HostShader, String> {
            self.cached(c, Variant::Base, || source_lookup(key()), translate)
        }
        fn test_probe(&self, key: impl FnOnce() -> CacheKey) -> Option<Vec<u8>> {
            self.cached_dxil(|| source_lookup(key()))
        }
    }

    #[test]
    fn preparation_and_live_translation_choose_the_same_binding_abi() {
        for actual in ["vertex", "pixel", "compute", "mesh"] {
            for replacement in [None, Some(actual), Some("compute")] {
                for stripped in [false, true] {
                    let has = |stage: &str| replacement == Some(stage);
                    let live = use_replacement_abi(Some(actual), has, || unreachable!(), || stripped);
                    let offline = use_replacement_abi(None, has, || Some(actual), || stripped);
                    assert_eq!(live, replacement == Some(actual) && !stripped);
                    assert_eq!(offline, live);
                }
            }
        }
        assert!(!use_replacement_abi(
            None,
            |_| false,
            || unreachable!(),
            || unreachable!()
        ));
    }

    struct Fixture {
        root: PathBuf,
        cache: ShaderCache,
        path: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let root = std::env::temp_dir().join(format!("larp-shader-cache-{name}-{}", std::process::id()));
            std::fs::create_dir(&root).unwrap();
            let cache = ShaderCache::new();
            cache.open(root.clone());
            // Compute the original converter's key independently of cache_key().
            let mut input = vec![3; 32];
            input.extend([1, 0]);
            input.extend([7; 32]);
            input.extend(b"container");
            let key = CacheKey::for_version("shader.dxil", 2, &input);
            let path = cache.disk.get().unwrap().cache.path_for(&key);
            Self { root, cache, path }
        }

        fn key() -> CacheKey {
            cache_key(variant_id(Variant::Base), &[3; 32], true, false, &[7; 32], b"container")
        }

        fn failures(&self) -> u64 {
            self.cache.store_failures.load(Ordering::Relaxed)
        }

        fn load(&self, translate: impl FnOnce() -> Result<HostShader, String>) -> Result<HostShader, String> {
            self.cache.test_cached(b"container", Self::key, |bytes| {
                assert_eq!(bytes, b"container");
                translate()
            })
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn shader() -> HostShader {
        HostShader {
            stage: HwStage::Cs,
            dxil: vec![1, 2, 3, 4],
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: vec![2],
            root_srvs: vec![3],
            root_uavs: vec![4],
            root_indexed_views: Vec::new(),
            half_views: vec![(1, 2)],
            half_accesses: 1,
            lds_meetings: [3, 1],
            constant_reads: vec![(1, 2, 3, 4)],
            slot_views: vec![(2, 1)],
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: Vec::new(),
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: Vec::new(),
            raw_uav_shift_base: 0,
            packed_shifts: false,
        }
    }

    #[test]
    fn unopened_cache_skips_probes_and_counts_only_requested_open_failure_once() {
        let fixture = Fixture::new("unavailable");
        let blocked = fixture.root.join("blocked");
        std::fs::write(&blocked, b"file").unwrap();
        let cache = ShaderCache::new();
        let no_key = || -> CacheKey { panic!("unexpected cache key computation") };
        assert_eq!(cache.test_probe(no_key), None);
        assert_eq!(cache.store_failures.load(Ordering::Relaxed), 0);
        cache.open(blocked.clone());
        cache.open(blocked);
        let result = cache.test_cached(b"container", no_key, |_| Ok(shader()));
        assert_eq!(result.unwrap(), shader());
        assert_eq!(cache.test_probe(no_key), None);
        assert_eq!(cache.store_failures.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn disk_probe_reads_only_the_persisted_variant_without_changing_stats() {
        let fixture = Fixture::new("probe");
        let cache = &fixture.cache;
        assert_eq!(cache.test_probe(Fixture::key), None);
        assert!(!fixture.path.exists());
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
        let normal = variant_id(Variant::Base);
        let quad = variant_id(Variant::Quad);
        let stripped = postfx_key(
            [7; 32],
            Strips {
                dof: true,
                ..Strips::default()
            },
        );
        for (id, wave, diagnostics, rules) in [
            (quad, true, false, [7; 32]),
            (normal, false, false, [7; 32]),
            (normal, true, true, [7; 32]),
            (normal, true, false, [8; 32]),
            (normal, true, false, stripped),
        ] {
            let key = || cache_key(id, &[3; 32], wave, diagnostics, &rules, b"container");
            assert_eq!(cache.test_probe(key), None);
        }
        let quad_key = || cache_key(quad, &[3; 32], true, false, &[7; 32], b"container");
        let mut masked = shader();
        masked.dxil = vec![8, 9];
        let disk = &cache.disk.get().unwrap().cache;
        let key = quad_key();
        disk.store(&key, &encode(&key, &masked)).unwrap();
        assert_eq!(cache.test_probe(quad_key), Some(masked.dxil));
        assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
        // A valid DXIL prefix with truncated metadata is not a usable entry.
        let mut corrupt = encode(&Fixture::key(), &shader());
        corrupt.truncate(corrupt.len() - blake3::OUT_LEN - 1);
        let digest = entry_digest(&Fixture::key(), &corrupt);
        corrupt.extend_from_slice(digest.as_bytes());
        std::fs::write(&fixture.path, &corrupt).unwrap();
        assert_eq!(cache.test_probe(Fixture::key), None);
        assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
        assert_eq!(cache.misses.load(Ordering::Relaxed), 1);
        assert_eq!(fixture.failures(), 0);
        // The gameplay path can still translate again and repair the entry.
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
        assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn refused_lane_pairs_cannot_reuse_an_older_or_wave64_translation() {
        let fixture = Fixture::new("lane-pairs");
        let cache = &fixture.cache;
        // A loop barrier can require pairing even when no rule by hash applies.
        let key = |build, wave32| {
            cache_key(
                variant_id(Variant::Base),
                &[build; 32],
                wave32,
                false,
                &[0; 32],
                b"container",
            )
        };
        let previous = || key(1, true);
        let wave64 = || key(2, false);
        let wave32 = || key(2, true);
        for existing in [previous(), wave64()] {
            cache.test_cached(b"container", || existing, |_| Ok(shader())).unwrap();
        }
        assert_eq!(cache.test_probe(wave32), None);
        let refused = cache.test_cached(b"container", wave32, |_| Err("lane pairs refused".into()));
        assert_eq!(refused.unwrap_err(), "lane pairs refused");
        assert_eq!(cache.test_probe(wave32), None);
        assert_eq!(cache.test_probe(wave64), Some(shader().dxil));
        assert_eq!(cache.test_probe(previous), Some(shader().dxil));
    }

    #[test]
    fn damaged_entries_miss_both_reads_and_rebuild_once() {
        let fixture = Fixture::new("integrity");
        let cache = &fixture.cache;
        let key = Fixture::key();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        let clean = std::fs::read(&fixture.path).unwrap();
        let (body, digest) = clean.split_last_chunk::<{ blake3::OUT_LEN }>().unwrap();
        assert!(body.starts_with(b"VSH5"));
        let expected = blake3::hash(&[&key.as_bytes()[..], body].concat());
        assert_eq!(digest, expected.as_bytes());

        // All three changes preserve the stage, lengths and list structure.
        let dxil_start = MAGIC.len() + 8; // stage and DXIL length
        assert_eq!(&body[dxil_start..dxil_start + 4], &shader().dxil[..]);
        let last_slot_entry = body.len() - 4;
        for offset in [dxil_start, last_slot_entry, body.len()] {
            let mut damaged = clean.clone();
            damaged[offset] ^= 1;
            std::fs::write(&fixture.path, &damaged).unwrap();
            assert_eq!(cache.test_probe(Fixture::key), None);
            assert_eq!(std::fs::read(&fixture.path).unwrap(), damaged);
            assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
            assert_eq!(std::fs::read(&fixture.path).unwrap(), clean);
            assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
            assert_eq!(fixture.load(|| panic!("expected warm hit")).unwrap(), shader());
        }
        assert_eq!(cache.misses.load(Ordering::Relaxed), 4);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 3);
        assert_eq!(fixture.failures(), 0);
    }

    #[test]
    fn valid_base_and_quad_entries_cannot_be_swapped() {
        let fixture = Fixture::new("swapped");
        let cache = &fixture.cache;
        let disk = &cache.disk.get().unwrap().cache;
        let quad = || cache_key(variant_id(Variant::Quad), &[3; 32], true, false, &[7; 32], b"container");
        let mut masked = shader();
        masked.dxil[0] ^= 1;
        let base_bytes = encode(&Fixture::key(), &shader());
        let quad_bytes = encode(&quad(), &masked);
        assert_eq!(decode(&Fixture::key(), &base_bytes), Some(shader()));
        assert_eq!(decode(&quad(), &quad_bytes), Some(masked.clone()));
        disk.store(&Fixture::key(), &quad_bytes).unwrap();
        disk.store(&quad(), &base_bytes).unwrap();
        assert_eq!(cache.test_probe(Fixture::key), None);
        assert_eq!(cache.test_probe(quad), None);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        let rebuilt = cache.test_cached(b"container", quad, |_| Ok(masked.clone())).unwrap();
        assert_eq!(rebuilt, masked);
        assert_eq!(cache.test_probe(Fixture::key), Some(shader().dxil));
        assert_eq!(cache.test_probe(quad), Some(masked.dxil));
        assert_eq!(cache.misses.load(Ordering::Relaxed), 2);
        assert_eq!(cache.hits.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn truncated_and_legacy_entries_are_rejected() {
        let key = Fixture::key();
        let mut bytes = encode(&key, &shader());
        for end in 0..bytes.len() {
            assert!(decode(&key, &bytes[..end]).is_none(), "length {end}");
        }
        bytes.truncate(bytes.len() - blake3::OUT_LEN);
        bytes[..4].copy_from_slice(b"VSH1");
        assert!(decode(&key, &bytes).is_none());
        // Even a matching digest cannot make an unsupported format valid.
        let digest = entry_digest(&key, &bytes);
        bytes.extend_from_slice(digest.as_bytes());
        assert!(decode(&key, &bytes).is_none());
    }

    #[test]
    fn failed_publication_keeps_the_shader_and_retries_after_recovery() {
        let fixture = Fixture::new("blocked");
        // A regular file blocks creation of the shard even as administrator.
        let shard = fixture.path.parent().unwrap();
        std::fs::write(shard, b"blocked").unwrap();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.failures(), 1);
        assert_eq!(fixture.cache.test_probe(Fixture::key), None);
        assert_eq!(
            fixture.load(|| Err("validation failed".into())).unwrap_err(),
            "validation failed"
        );
        assert_eq!(std::fs::read(shard).unwrap(), b"blocked");
        assert_eq!(fixture.failures(), 1);
        std::fs::remove_file(shard).unwrap();
        // The temporary file can now be written, but rename cannot replace a directory.
        std::fs::create_dir_all(&fixture.path).unwrap();
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.failures(), 2);
        assert_eq!(fixture.cache.test_probe(Fixture::key), None);
        std::fs::remove_dir(&fixture.path).unwrap();
        assert_eq!(std::fs::read_dir(shard).unwrap().count(), 0);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(
            std::fs::read(&fixture.path).unwrap(),
            encode(&Fixture::key(), &shader())
        );
        assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());
        assert_eq!(fixture.cache.test_probe(Fixture::key), Some(shader().dxil));
        assert_eq!(fixture.failures(), 2);
    }

    #[test]
    fn invalid_entries_are_replaced_only_after_translation_succeeds() {
        let fixture = Fixture::new("corrupt");
        let mut corrupt = encode(&Fixture::key(), &shader());
        corrupt.pop();
        std::fs::create_dir_all(fixture.path.parent().unwrap()).unwrap();
        std::fs::write(&fixture.path, &corrupt).unwrap();
        assert_eq!(fixture.load(|| Err("bad shader".into())).unwrap_err(), "bad shader");
        assert_eq!(std::fs::read(&fixture.path).unwrap(), corrupt);
        assert_eq!(fixture.load(|| Ok(shader())).unwrap(), shader());
        assert_eq!(fixture.load(|| panic!("expected repair")).unwrap(), shader());
    }

    #[test]
    fn concurrent_misses_return_whole_shaders_and_leave_one_readable_entry() {
        let fixture = Fixture::new("writers");
        // Both callers must have missed before either can publish.
        let translated = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| {
                    let result = fixture.load(|| {
                        translated.wait();
                        Ok(shader())
                    });
                    assert_eq!(result.unwrap(), shader());
                });
            }
        });
        assert_eq!(fixture.load(|| panic!("expected a hit")).unwrap(), shader());
        let shard = fixture.path.parent().unwrap();
        assert_eq!(std::fs::read_dir(shard).unwrap().count(), 1);
    }

    #[test]
    fn only_a_stripped_program_gets_a_key_of_its_own() {
        let none = Strips::default();
        // Nothing left out: the key part is the rules' own, as before the strips existed.
        assert_eq!(postfx_key([7; 32], none), [7; 32]);
        assert_eq!(postfx_key([0; 32], none), [0; 32]);
        let keys = [
            postfx_key([7; 32], Strips { vignette: true, ..none }),
            postfx_key([7; 32], Strips { gradient: true, ..none }),
            postfx_key([7; 32], Strips { dof: true, ..none }),
            postfx_key(
                [7; 32],
                Strips {
                    heat_haze: true,
                    ..none
                },
            ),
            postfx_key(
                [7; 32],
                Strips {
                    vignette: true,
                    gradient: true,
                    ..none
                },
            ),
            postfx_key(
                [7; 32],
                Strips {
                    vignette: true,
                    gradient: true,
                    dof: true,
                    heat_haze: true,
                },
            ),
        ];
        for (n, key) in keys.iter().enumerate() {
            assert_ne!(*key, [7; 32]);
            assert!(keys[n + 1..].iter().all(|other| other != key));
        }
        // And of the rules too.
        assert_ne!(postfx_key([8; 32], Strips { vignette: true, ..none }), keys[0]);
    }

    #[test]
    fn each_effect_left_out_is_its_own_strip() {
        let none = Strips::default();
        // Every effect kept, as by default: nothing is left out.
        assert_eq!(strips_of(true, true, true, true), none);
        assert!(!strips_of(true, true, true, true).any());
        assert_eq!(strips_of(false, true, true, true), Strips { dof: true, ..none });
        assert_eq!(strips_of(true, false, true, true), Strips { vignette: true, ..none });
        assert_eq!(strips_of(true, true, false, true), Strips { gradient: true, ..none });
        assert_eq!(
            strips_of(true, true, true, false),
            Strips {
                heat_haze: true,
                ..none
            }
        );
        assert_eq!(
            strips_of(false, false, false, false),
            Strips {
                vignette: true,
                gradient: true,
                dof: true,
                heat_haze: true
            }
        );
    }

    #[test]
    fn a_shader_with_promoted_bindings_round_trips() {
        let mut s = shader();
        s.promoted_cbvs = vec![(128, 0, 2), (129, 1, 5)];
        s.promoted_srvs = vec![(160, 0, 3, 256)];
        s.promoted_table_srvs = vec![(0, 0, 1, 2), (1, 0, 2, 11), (2, 1, 0, 2), (3, 1, 1, 7), (5, 1, 4, 2)];
        s.promoted_bundle = 3;
        s.promoted_samplers = vec![(0, 2, 1, 4), (4, 2, 8, 2)];
        s.promoted_table_uavs = vec![(0, 1, 10, 11), (1, 1, 11, 2)];
        s.raw_uav_shift_base = 1;
        s.packed_shifts = true;

        let key = Fixture::key();
        let bytes = encode(&key, &s);
        assert_eq!(&bytes[..4], b"VSH5");
        assert_eq!(decode(&key, &bytes).as_ref(), Some(&s));
        assert_eq!(s.table_srv_split().0.len(), 2);
        assert_eq!(s.bundle_range(), Some((2, 4)));
        assert_eq!(larp_shader::emit::promoted_tables_of(5, 3, 2, 2), 6);

        let plain = HostShader {
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: Vec::new(),
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: Vec::new(),
            raw_uav_shift_base: 0,
            packed_shifts: false,
            ..s
        };
        assert_eq!(decode(&key, &encode(&key, &plain)).as_ref(), Some(&plain));
        assert!(!plain.has_promotions());
    }

    fn matched_fixture() -> (BuildState, Manifest) {
        let mut s = emit::effective_settings();
        s.max_wave = 64;
        s.wave32 = false;
        s.amd = true;
        s.view_heap = 999999;
        s.view_title = 606782;
        let mut header = format!("format 1\nsources {}\n", key::SOURCES_DIGEST);
        let mut files = Vec::new();
        let full = blake3::hash(b"container").to_hex().to_string();
        for (i, name) in key::PROFILES.iter().enumerate() {
            let mut profile = s.clone();
            profile.float_bits = i as u32;
            header.push_str(&format!(
                "profile {name} {} {}\n",
                key::hex(&emit::signature_of(&profile)),
                profile.text()
            ));
            files.push(format!("{} {:016x} E # {full}\n", &full[..16], 10 + i));
        }
        header.push_str("programs 1\n");
        let (text, packed, ids) = key::assemble(&header, &files).unwrap();
        let table = Manifest::parse(&text, &packed, &ids).unwrap();
        let signature = emit::signature_of(&s);
        let settings_hash = emit::settings_hash(&s);
        let state = BuildState {
            generation: emit::settings_generation(),
            warp: false,
            signature,
            settings_hash,
            settings: s,
            source: [3; 32],
            profile: Some(0),
            ready: true,
        };
        (state, table)
    }

    #[test]
    fn source_basis_when_sources_differ() {
        let (s, t) = matched_fixture();
        let select = |source| matching_profile(Some(&t), source, &s.settings, &s.signature, true);
        assert_eq!(select("stale"), None);
        if !s.settings.custom() && !s.settings.diagnostics {
            assert_eq!(select(key::SOURCES_DIGEST), Some(0))
        }
        assert_ne!(
            source_stamp(&s.settings_hash, false),
            source_stamp(&s.settings_hash, true)
        );
    }

    #[test]
    fn source_basis_when_no_profile_matches() {
        let (s, t) = matched_fixture();
        let check = |settings: &emit::EffectiveSettings, eligible| {
            matching_profile(Some(&t), key::SOURCES_DIGEST, settings, &s.signature, eligible)
        };
        assert_eq!(check(&s.settings, false), None);
        for n in [0, 32, 128] {
            let mut changed = s.settings.clone();
            changed.max_wave = n;
            assert_eq!(check(&changed, true), None);
        }
        let mut changed = s.settings.clone();
        changed.diagnostics = true;
        assert_eq!(check(&changed, true), None);
        changed = s.settings.clone();
        changed.switches[0].1 = Some("".into());
        assert_eq!(check(&changed, true), None);
        changed = s.settings.clone();
        changed.facts.wine = true;
        assert_eq!(check(&changed, true), None);
        assert_eq!(
            matching_profile(None, key::SOURCES_DIGEST, &s.settings, &s.signature, true),
            None
        );
    }

    #[test]
    fn source_basis_for_unlisted_and_error_programs() {
        let (mut s, t) = matched_fixture();
        let plain = Strips::default();
        assert!(matches!(
            basis(&s, Some(&t), b"container", Variant::Base, plain),
            KeyBasis::Output { digest: 10, .. }
        ));
        assert_eq!(
            basis(&s, Some(&t), b"container", Variant::Quad, plain),
            KeyBasis::Source
        );
        assert_eq!(basis(&s, Some(&t), b"unknown", Variant::Base, plain), KeyBasis::Source);
        assert_eq!(basis(&s, None, b"container", Variant::Base, plain), KeyBasis::Source);
        s.ready = false;
        assert_eq!(
            basis(&s, Some(&t), b"container", Variant::Base, plain),
            KeyBasis::Source
        );
    }

    #[test]
    fn source_basis_with_any_postfx_strip() {
        let (s, t) = matched_fixture();
        for mask in 1..16 {
            let strips = Strips {
                dof: mask & 1 != 0,
                gradient: mask & 2 != 0,
                vignette: mask & 4 != 0,
                heat_haze: mask & 8 != 0,
            };
            assert_eq!(
                basis(&s, Some(&t), b"container", Variant::Base, strips),
                KeyBasis::Source
            );
        }
    }

    #[test]
    fn source_basis_for_unpromoted_variants() {
        let (s, t) = matched_fixture();
        for variant in [Variant::BaseUnpromoted, Variant::QuadUnpromoted] {
            assert_eq!(
                basis(&s, Some(&t), b"container", variant, Strips::default()),
                KeyBasis::Source
            );
        }
    }

    fn out(signature: [u8; 16], digest: u64, variant: Variant) -> CacheKey {
        output_key(
            variant_id(variant),
            &signature,
            digest,
            true,
            false,
            &[7; 32],
            b"container",
        )
    }

    #[test]
    fn output_and_source_key_spaces_are_disjoint() {
        assert_ne!(Fixture::key(), out([3; 16], 10, Variant::Base));
        assert_ne!(out([3; 16], 10, Variant::Quad), out([3; 16], 10, Variant::Base));
    }

    #[test]
    fn output_key_moves_iff_digest_moves() {
        let keys = |changed| {
            (0..5)
                .flat_map(move |p| {
                    [Variant::Base, Variant::Quad].map(|variant| {
                        let digest = if changed && p == 1 && matches!(variant, Variant::Quad) {
                            12
                        } else {
                            10
                        };
                        out([p; 16], digest, variant)
                    })
                })
                .collect::<Vec<_>>()
        };
        let before = keys(false);
        let after = keys(true);
        assert_eq!(
            before
                .iter()
                .zip(&after)
                .enumerate()
                .filter_map(|(i, (a, b))| (a != b).then_some(i))
                .collect::<Vec<_>>(),
            [3]
        );
        assert_ne!(before[0], before[2]);
    }

    #[test]
    fn body_digest_golden_per_format() {
        let mut original = shader();
        let word = body_digest(&original);
        assert_eq!((FORMAT, word), (5, 1_422_054_117_863_366_099));
        let encoded = encode(&Fixture::key(), &original);
        assert_eq!(word, digest_body_bytes(&encoded[..encoded.len() - 32]));
        let abi = abi_digest(&original);
        original.dxil.push(7);
        assert_ne!(word, body_digest(&original));
        assert_eq!(abi, abi_digest(&original));
        original.dxil.pop();
        original.raw_uav_shift_base += 1;
        assert_ne!(word, body_digest(&original));
        assert_ne!(abi, abi_digest(&original));
        let other = encode(&out([1; 16], word, Variant::Base), &shader());
        assert_ne!(other, encoded);
        assert_eq!(digest_body_bytes(&other[..other.len() - 32]), word);
    }

    fn verified(f: &Fixture, digest: u64) -> Lookup {
        let signature = [5; 16];
        Lookup {
            key: out(signature, digest, Variant::Base),
            source: Fixture::key(),
            basis: KeyBasis::Output {
                profile: 0,
                signature,
                digest,
            },
            generation: emit::settings_generation(),
            trust: Some(f.cache.disk.get().unwrap().trust(signature)),
        }
    }

    #[test]
    fn read_tripwire_rejects_forged_entry() {
        let f = Fixture::new("forged");
        let lookup = verified(&f, body_digest(&shader()));
        let disk = &f.cache.disk.get().unwrap().cache;
        let mut forged = shader();
        forged.dxil.push(1);
        disk.store(&lookup.key, &encode(&lookup.key, &forged)).unwrap();
        disk.store(&lookup.source, &encode(&lookup.source, &forged)).unwrap();
        assert!(f.cache.cached_dxil(|| lookup.clone()).is_none());
        assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
        let mut calls = 0;
        let actual = f
            .cache
            .cached(
                b"container",
                Variant::Base,
                || lookup.clone(),
                |_| {
                    calls += 1;
                    Ok(shader())
                },
            )
            .unwrap();
        assert_eq!(actual, shader());
        assert_eq!(calls, 1);
        assert_eq!(f.cache.cached_dxil(|| lookup.clone()), Some(shader().dxil));
        assert!(lookup.allowed());
        assert_eq!(f.cache.canaries.finish(), Ok(0));
    }

    #[test]
    fn write_tripwire_stores_under_source_and_distrusts() {
        let f = Fixture::new("mismatch");
        let lookup = verified(&f, 99);
        f.cache
            .cached(b"container", Variant::Base, || lookup.clone(), |_| Ok(shader()))
            .unwrap();
        assert!(!lookup.allowed());
        assert_eq!(f.cache.test_probe(Fixture::key), Some(shader().dxil));
        assert!(!f.cache.disk.get().unwrap().cache.path_for(&lookup.key).exists());
        let other = Fixture::new("error");
        let expected = verified(&other, 99);
        assert!(
            other
                .cache
                .cached(
                    b"container",
                    Variant::Base,
                    || expected.clone(),
                    |_| Err("failed".into())
                )
                .is_err()
        );
        assert!(!expected.allowed());
        assert!(!other.path.exists());
        assert_eq!(other.cache.misses.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn distrust_marker_persists() {
        let f = Fixture::new("marker");
        let lookup = verified(&f, 99);
        let trust = lookup.trust.as_ref().unwrap();
        trust.reject(b"container", Variant::Base, lookup.basis, None);
        assert!(!Trust::new(&f.root, key::SOURCES_DIGEST, [5; 16]).trusted());
        assert!(Trust::new(&f.root, key::SOURCES_DIGEST, [6; 16]).trusted());
        assert!(Trust::new(&f.root, &"0".repeat(64), [5; 16]).trusted());
        let blocked = Trust::new(&f.root.join("absent"), key::SOURCES_DIGEST, [5; 16]);
        blocked.reject(b"container", Variant::Base, lookup.basis, None);
        assert!(!blocked.trusted());
        assert!(!blocked.marker.exists());
    }

    #[test]
    fn canary_mismatch_distrusts() {
        for (case, panic) in [("canary", false), ("canary-panic", true)] {
            let f = Fixture::new(case);
            let lookup = verified(&f, 99);
            let job = Canary {
                container: b"container".to_vec(),
                variant: Variant::Base,
                lookup: lookup.clone(),
                cache: f.cache.disk.get().unwrap().cache.clone(),
            };
            assert!(
                job.replay(|| {
                    assert!(!panic);
                    Ok(shader())
                })
                .is_err()
            );
            assert!(!lookup.allowed());
            assert_eq!(f.path.exists(), !panic);
            assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn canaries_stop_at_eight_and_drain_short_runs() {
        // One wave32 compute group containing only s_endpgm.
        let container=key::unhex::<172>("445842430000000000000000000000000000000001000000ac00000001000000240000004458494c800000000000000000000000000000000000000000000000000000005844415401000000240000000d0000003000000050000000584243480300000038000000000000001401000000000000789c730b0ef66564646060616400033608c5f07edfda7ba460a83638c0259e016340ed6341925340574c2300b21a863141e37e00d8763027").unwrap();
        let shader = translate_uncached(&container, Variant::Base, Strips::default()).unwrap();
        for (n, case) in [(2, "short-drain"), (12, "bounded-drain")] {
            let f = Fixture::new(case);
            let lookup = verified(&f, body_digest(&shader));
            let disk = &f.cache.disk.get().unwrap().cache;
            disk.store(&lookup.key, &encode(&lookup.key, &shader)).unwrap();
            for _ in 0..n {
                f.cache
                    .cached(&container, Variant::Base, || lookup.clone(), |_| panic!())
                    .unwrap();
            }
            assert_eq!(f.cache.canaries.finish(), Ok(n.min(8)));
            assert_eq!(f.cache.canaries.finish(), Ok(n.min(8)));
            assert_eq!(f.cache.hits.load(Ordering::Relaxed), n as u64);
            assert_eq!(f.cache.misses.load(Ordering::Relaxed), 0);
        }
    }

    #[test]
    fn pre_init_key_recomputed_after_init() {
        const CHILD: &str = "TEST_EARLY_SHADER_KEY";
        if std::env::var_os(CHILD).is_none() {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            for name in larp_shader::SWITCHES
                .iter()
                .chain(key::LATER_SWITCHES)
                .chain(key::EMULATION)
            {
                cmd.env_remove(name);
            }
            let child = cmd
                .args(["--exact", "shader_cache::tests::pre_init_key_recomputed_after_init"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && stdout.contains("1 passed"), "{stdout}");
            return;
        }
        let early = build();
        assert!(!early.ready && early.profile.is_none());
        assert!(!crate::vendor::selected());
        assert!(!warm_index_allowed());
        let before = translation_key(&early, b"container", Variant::Base, Strips::default());
        crate::stand_in_for(crate::TranslationProfile::Amd).unwrap();
        let fixture = build();
        assert!(!fixture.ready && fixture.profile.is_none());
        assert!(!before.current());
        assert_ne!(early.source, fixture.source);
        assert_ne!(early.signature, fixture.signature);
        assert_ne!(
            before.source,
            translation_key(&fixture, b"container", Variant::Base, Strips::default()).source
        );
        assert!(!warm_index_allowed());
    }

    #[test]
    fn concurrent_rejection_prevents_a_late_hit_or_output_write() {
        let f = Fixture::new("late-trust");
        let lookup = verified(&f, body_digest(&shader()));
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (done, wait) = std::sync::mpsc::channel();
            let cache = &f.cache;
            let late = lookup.clone();
            let job = scope.spawn(move || {
                cache.cached(
                    b"container",
                    Variant::Base,
                    || late,
                    |_| {
                        tx.send(()).unwrap();
                        wait.recv().unwrap();
                        Ok(shader())
                    },
                )
            });
            rx.recv().unwrap();
            lookup
                .trust
                .as_ref()
                .unwrap()
                .reject(b"container", Variant::Base, lookup.basis, None);
            done.send(()).unwrap();
            assert_eq!(job.join().unwrap().unwrap(), shader());
        });
        let disk = &f.cache.disk.get().unwrap().cache;
        assert!(!disk.path_for(&lookup.key).exists());
        assert_eq!(f.cache.test_probe(Fixture::key), Some(shader().dxil));
        disk.store(&lookup.key, &encode(&lookup.key, &shader())).unwrap();
        assert!(f.cache.cached_dxil(|| lookup.clone()).is_none());
    }

    #[test]
    fn stale_local_edit_never_reads_old_entries() {
        let f = Fixture::new("stale");
        let mut lookup = verified(&f, body_digest(&shader()));
        let disk = &f.cache.disk.get().unwrap().cache;
        disk.store(&lookup.key, &encode(&lookup.key, &shader())).unwrap();
        assert_eq!(f.cache.test_probe(Fixture::key), None);
        lookup.generation = lookup.generation.wrapping_add(1);
        assert_eq!(f.cache.cached_dxil(|| lookup.clone()), None);
        assert_eq!(f.cache.hits.load(Ordering::Relaxed), 0);
    }
}
