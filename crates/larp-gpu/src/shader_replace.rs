//! Our own compiled shaders in place of the translator's output, chosen by
//! the title program's hash (the binding contract: `shaders/replace/README.md`).
//!
//! The folder ([`folder`]) is `LARP_SHADER_REPLACE=<folder>` when that is
//! set, else the first that exists of `shader-replace` in the executable's
//! folder (a distribution's layout) and `..\..\shader-replace` from it (the
//! build tree: the executable is `target\<target>\<profile>\vodka.exe`,
//! and the build compiles the replacements into `target\shader-replace`).
//! `larp run` and `translate` stop at their start, with the folders
//! they looked for, when none is found or it cannot be read ([`open`]):
//! the programs the layer runs are those with their replacements.
//!
//! The folder holds `<hash>.<stage>.dxil`: the 16 hex digits the layer
//! prints for a program, and `vertex`, `pixel`, `compute` or `mesh`. Only
//! the code is replaced: the translation still runs (or comes from the
//! shader cache, which therefore never holds a replacement) and its
//! [`HostShader`] is kept, its `dxil` swapped for the file's bytes. So a
//! replacement binds a subset of what the translation binds; that is
//! checked against the container's `PSV0` at the program's first use.
//!
//! The folder is read once per process, at [`open`]; every file is checked
//! then and a file that is not a usable container is refused with one
//! line. A refused file, or a replacement whose bindings the host does not
//! declare, leaves the translation in place.
//!
//! Beside a container, `<hash>.<stage>.views` declares the structure views
//! the replacement traces with ray queries ([`View`]): what the translation
//! of a program in `sites::TABLE` declares when its walk is substituted, for
//! a program whose walk is not. [`apply`] adds them to the translation's
//! interface. A view declared with `positions` also has its top level's
//! instance array and the pool of the triangles' positions (`crate::rt`) and
//! the counters (`u252`) bound, for the replacement's position reads. A
//! `heap` line says the replacement also traces structures it picks from the
//! view heap by index, which the layer shows in their slots (`crate::rt`
//! "heap slots").
//!
//! A program that does not translate has no interface to take. Its
//! replacement comes with `<hash>.<stage>.interface` ([`Interface`]): the
//! interface is made from the console's layout and that file
//! ([`without_translation`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use larp_shader::emit::sites::{RTAS_VIEWS, SLOT_RT_COUNTS, SLOT_RTAS, USER_RTAS, is_rtas_slot};
use larp_shader::emit::{
    HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, SLOT_SHIFTS, SLOT_STRIDES, SLOT_TABLES, StaticSampler, USER_DATA_SPACE,
    USER_GROUP_BASE, UserData,
};
use larp_shader::{Container, DxilProgram, FourCC, HwStage, NativeProgram, ResourceType, RootType, ShaderKind};

/// The stages a replacement can be for, as the layer names them.
const STAGES: [(&str, ShaderKind); 4] = [
    ("vertex", ShaderKind::Vertex),
    ("pixel", ShaderKind::Pixel),
    ("compute", ShaderKind::Compute),
    ("mesh", ShaderKind::Mesh),
];

/// The layer's name of a translated program's stage.
pub fn stage_name(stage: HwStage) -> Option<&'static str> {
    match stage {
        HwStage::Vs => Some("vertex"),
        HwStage::Ps => Some("pixel"),
        HwStage::Cs => Some("compute"),
        HwStage::Ms => Some("mesh"),
        _ => None,
    }
}

/// A resource bound by register, as `PSV0` lists it.
#[derive(Debug, Clone, Copy)]
struct Binding {
    /// PSV resource type: 1 sampler, 2 CBV, 3 to 5 SRV (typed, raw,
    /// structured), 6 to 9 UAV (the same, and structured with a counter).
    kind: u32,
    space: u32,
    lower: u32,
    upper: u32,
    /// DXIL resource kind (dimension), present in PSV0 version 1 and later.
    resource_kind: Option<u32>,
}

/// DXIL's resource kind of a `RaytracingAccelerationStructure`.
const KIND_STRUCTURE: u32 = 16;

impl Binding {
    fn structure(&self) -> bool {
        self.resource_kind == Some(KIND_STRUCTURE)
    }

    /// The low seven bits of a sidecar shape use DXIL ResourceKind values.
    /// PSV0 does not encode the unsigned-view flag. Older records without a
    /// dimension can only establish the raw/typed distinction.
    fn matches_shape(&self, shape: u8) -> bool {
        let dimension = shape & 0x7f;
        (self.kind == 4) == (dimension == 11)
            && self.resource_kind.is_none_or(|k| k == u32::from(dimension))
    }
}

/// A structure view a replacement declares: the host top level bound at
/// `t<SLOT_RTAS + k> space1` is the one the title's view names that begins
/// at dword `dword` of the descriptor table at root parameter `slot`, as the
/// translation of a substituted walk declares it (`emit::sites`: root SRV
/// `SLOT_RTAS + k` and a user-data dword of kind `USER_RTAS + k` naming the
/// table and dword, which the shader does not read).
///
/// With `positions` (the word after the dword): also the root UAVs
/// `u<SLOT_INSTANCES + k> space1`, the instance array of that top level,
/// `u<SLOT_POOL> space1`, the pool of the bottom levels' copies of their
/// triangles' positions, and `u<SLOT_RT_COUNTS> space1`, the counters the
/// replacement adds to (`crate::rt::POSITION_COUNTS_AT`), all read only but
/// the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct View {
    k: u8,
    slot: u8,
    dword: u32,
    positions: bool,
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class, what) = match self.kind {
            4 if self.structure() => ('t', "ray-tracing structure"),
            1 => ('s', "sampler"),
            2 => ('b', "constant buffer"),
            3 => ('t', "typed SRV"),
            4 => ('t', "raw SRV"),
            5 => ('t', "structured SRV"),
            6 => ('u', "typed UAV"),
            7 => ('u', "raw UAV"),
            8 => ('u', "structured UAV"),
            9 => ('u', "structured UAV with a counter"),
            _ => ('?', "resource of unknown type"),
        };
        write!(f, "{what} {class}{}", self.lower)?;
        if self.upper != self.lower {
            write!(f, "..{}", self.upper)?;
        }
        write!(f, " space{}", self.space)
    }
}

/// A replacement filename's 16 lowercase hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ReplacementHash(u64);

impl ReplacementHash {
    fn parse(hash: &str) -> Option<Self> {
        if hash.len() != 16 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        u64::from_str_radix(hash, 16).ok().map(Self)
    }
}

impl std::fmt::Display for ReplacementHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

type ReplacementKey = (ReplacementHash, &'static str);

// PSV0 identifies the host registers but cannot tell us which guest entry
// belongs in each one. These are source inputs, available even when building
// larp-gpu alone, before the application's DXC pass. Compare parsed values
// so line endings and comments do not affect runtime selection.
macro_rules! promotion_contract {
    ($stem:literal) => {
        ($stem, [
            include_str!(concat!("../../../shaders/replace/", $stem, ".cbvs")),
            include_str!(concat!("../../../shaders/replace/", $stem, ".srvs")),
            include_str!(concat!("../../../shaders/replace/", $stem, ".tsrvs")),
            include_str!(concat!("../../../shaders/replace/", $stem, ".tuavs")),
        ])
    };
}

const PROMOTIONS: &[(&str, [&str; 4])] = &[
    promotion_contract!("2dc364df5d3278b8.compute"),
    promotion_contract!("34fb51b8a0312e82.compute"),
    promotion_contract!("940c2635dc1312f4.compute"),
    promotion_contract!("f0c91b4d2578f5bf.compute"),
];

/// A usable file of the folder.
struct File {
    path: PathBuf,
    /// The container, its digest set if the file's did not match.
    bytes: Vec<u8>,
    /// Whether the file's digest was wrong (zero: compiled without
    /// validation) and was set.
    digest_set: bool,
    bindings: Vec<Binding>,
    /// The structure views its `.views` file declares (none without one).
    views: Vec<View>,
    /// Its `.views` file has a `heap` line: it picks structures from the view heap.
    heap: bool,
    /// Native root CBVs declared by `<hash>.<stage>.cbvs`: `(b_reg, table_slot, entry)`.
    cbvs: Vec<(u8, u8, u32)>,
    /// Native root SRVs declared by `<hash>.<stage>.srvs`: `(t_reg, table_slot, entry, max_bytes)`.
    srvs: Vec<(u8, u8, u32, u32)>,
    /// User-data dword index for `USER_PROMOTED_SRV_SHIFTS` declared by `.srvs` or `.tsrvs`.
    srv_shift_dword: Option<u32>,
    /// Tier-3 1-DWORD descriptor-table SRVs declared by `<hash>.<stage>.tsrvs`:
    /// `(t_reg, table_slot, entry, encoded_shape)` in `PROMOTED_TABLE_SRV_SPACE`.
    tsrvs: Vec<(u8, u8, u32, u8)>,
    /// Optional `shift <dword>` declared by `.tsrvs` when `.srvs` is absent.
    tsrv_shift_dword: Option<u32>,
    /// 1-DWORD descriptor-table texture UAVs declared by
    /// `<hash>.<stage>.tuavs`: `(u_reg, table_slot, entry, encoded_shape)` in
    /// `PROMOTED_TABLE_SRV_SPACE` (`HostShader::promoted_table_uavs`).
    tuavs: Vec<(u8, u8, u32, u8)>,
    /// Its `.interface` file, for a program that does not translate.
    interface: Option<Interface>,
}

impl File {
    /// Older updaters copied the DXIL but skipped promotion declarations. Check
    /// each register before selecting a replacement or hashing it into the manifest.
    fn missing_promotion(&self) -> Option<&Binding> {
        use larp_shader::emit::{PROMOTED_CBV_BASE, PROMOTED_SRV_BASE, PROMOTED_TABLE_SRV_SPACE};

        fn covered(first: u32, last: u32, has: impl Fn(u8) -> bool) -> bool {
            (first..=last).all(|r| u8::try_from(r).is_ok_and(&has))
        }

        self.bindings.iter().find(|b| {
            match (b.space, b.kind) {
                (ROOT_CBV_SPACE, 2) => {
                    !covered(b.lower.max(PROMOTED_CBV_BASE.into()), b.upper, |r| self.cbvs.iter().any(|v| v.0 == r))
                }
                // Higher slots are reserved for structures and the host's own tables.
                (ROOT_CBV_SPACE, 4) if !b.structure() => {
                    let first = b.lower.max(PROMOTED_SRV_BASE.into());
                    let last = b.upper.min(u32::from(SLOT_RTAS) - 1);
                    !covered(first, last, |r| self.srvs.iter().any(|v| v.0 == r))
                }
                (PROMOTED_TABLE_SRV_SPACE, 3 | 4) => {
                    !covered(b.lower, b.upper, |r| {
                        self.tsrvs.iter().any(|&(t, _, _, shape)| t == r && b.matches_shape(shape))
                    })
                }
                (PROMOTED_TABLE_SRV_SPACE, 6) => !covered(b.lower, b.upper, |r| {
                    self.tuavs.iter().any(|&(u, _, _, shape)| u == r && b.matches_shape(shape))
                }),
                (PROMOTED_TABLE_SRV_SPACE, 5 | 7..=9) => true,
                _ => false,
            }
        })
    }

    /// Both sets of raw biases share one user-data dword. The root fields
    /// grow from bit 0 and the table fields from bit 30, indexed by register
    /// even if some registers are unused (pipeline::host and draw).
    fn validate_shifts(&self) -> Result<(), String> {
        use larp_shader::emit::PROMOTED_SRV_BASE;
        if let (Some(root), Some(table)) = (self.srv_shift_dword, self.tsrv_shift_dword)
            && root != table
        {
            return Err(format!(".srvs and .tsrvs disagree on shift dword ({root} vs {table})"));
        }
        for &(t, _, _, shape) in &self.tsrvs {
            if shape != 11 {
                continue;
            }
            if self.srv_shift_dword.or(self.tsrv_shift_dword).is_none() {
                return Err("raw table SRV without a shift dword".to_owned());
            }
            let root = PROMOTED_SRV_BASE + (15 - t);
            if self.srvs.iter().any(|s| s.0 == root) {
                return Err(format!("t{root} space1 and raw t{t} space2 use the same shift bits"));
            }
        }
        Ok(())
    }

    fn validate_contract(&self) -> Result<(), String> {
        let stem = self.path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
        let Some((_, [cbvs, srvs, tsrvs, tuavs])) = PROMOTIONS.iter().find(|(name, _)| *name == stem) else {
            return Ok(());
        };
        let (shift, roots) = srvs_of(srvs)?;
        let (table_shift, tables) = tsrvs_of(tsrvs)?;
        if self.cbvs != cbvs_of(cbvs)? || self.srvs != roots || self.srv_shift_dword != Some(shift)
            || self.tsrvs != tables || self.tsrv_shift_dword != table_shift || self.tuavs != tuavs_of(tuavs)?
        {
            return Err("promotion declarations differ from the bundled shader".to_owned());
        }
        Ok(())
    }

    fn validate_sidecars(&self, bundled: bool) -> Result<(), String> {
        use larp_shader::emit::PROMOTED_TABLE_SRV_SPACE;
        if let Some(binding) = self.missing_promotion() {
            return Err(format!("missing or incompatible binding sidecar for {binding}"));
        }
        self.validate_shifts()?;
        if !bundled {
            return Ok(());
        }
        self.validate_contract()?;
        // Also check the reverse direction. An older DXIL with new sidecars
        // must not acquire bindings it never used. Custom packs may declare
        // extra views or leave their declaration to the translation.
        let bound = |space, kind, reg: u8| {
            self.bindings.iter().any(|b| {
                b.space == space && b.kind == kind && (b.lower..=b.upper).contains(&u32::from(reg))
            })
        };
        if self.cbvs.iter().any(|b| !bound(ROOT_CBV_SPACE, 2, b.0))
            || self.srvs.iter().any(|t| !bound(ROOT_CBV_SPACE, 4, t.0))
            || self.tsrvs.iter().any(|t| !bound(PROMOTED_TABLE_SRV_SPACE, if t.3 == 11 { 4 } else { 3 }, t.0))
            || self.tuavs.iter().any(|u| !bound(PROMOTED_TABLE_SRV_SPACE, 6, u.0))
        {
            return Err("binding sidecar declares a register absent from the DXIL".to_owned());
        }
        for k in 0..RTAS_VIEWS {
            let slot = u32::from(SLOT_RTAS + k);
            let required = self.bindings.iter().any(|b| {
                b.space == ROOT_CBV_SPACE && b.structure() && (b.lower..=b.upper).contains(&slot)
            });
            if required != self.views.iter().any(|v| v.k == k) {
                return Err(format!("missing or incompatible .views declaration for t{slot}"));
            }
        }
        Ok(())
    }

    fn uses_promoted_bindings(&self) -> bool {
        !self.cbvs.is_empty()
            || !self.srvs.is_empty()
            || !self.tsrvs.is_empty()
            || !self.tuavs.is_empty()
    }
}

// #585 (KleynArt): compiling the old flat tiled-shadow shader can exhaust
// system memory on Blackwell with the 616-620 Windows drivers (#552, #576).
const SHADOW: ReplacementKey = (ReplacementHash(0x191e_caed_66ee_a3b1), "compute");

// iws322112 via lucasreis1 (vodka-rdna #51) and m0rsec (VODKA #1192,
// RX 7900 GRE on RADV). The portable CS_FormulaOperation uses the
// null slot and shared constant-buffer view from view_heap_layout.hlsli.
const FACE_RIG: ReplacementKey = (ReplacementHash(0x0aa7_9340_9479_4dbf), "compute");

fn face_rig_supported(amd: bool, wine: bool, wave: u32, null: u32, heap_view: u32) -> bool {
    amd && wine && wave == 64 && null == 999_999 && heap_view == 606_783
}

// #939 (ly05010419, LarpCity #5603): only bypass the Blackwell workaround
// for the known structured -O3 build (DXC 1.8.2502.11, cs_6_6, -Qstrip_reflect).
// load() validates the container and recalculates this digest. Older packs,
// custom replacements and other compiler outputs keep the guarded path.
const STRUCTURED_SHADOW: [u8; 16] = [
    0x81, 0xe6, 0xd9, 0xbc, 0xb4, 0xe0, 0x88, 0x58, 0x03, 0xea, 0x12, 0x92, 0xe8, 0x74, 0x84, 0xa3,
];

fn structured_shadow(bytes: &[u8]) -> bool {
    bytes.len() == 40_636 && bytes[4..20] == STRUCTURED_SHADOW
}

struct Replacements {
    files: HashMap<ReplacementKey, File>,
    // The folder opens before adapter selection. Only the affected host reads this file.
    shadow_od: OnceLock<Option<File>>,
}

/// The usable files of the folder, or why the folder was not read.
static FOLDER: OnceLock<Result<Replacements, String>> = OnceLock::new();

/// Programs replaced; files refused (when the folder was read, or at a
/// program's first use); files whose program does not translate.
static REPLACED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static UNTRANSLATED: AtomicU64 = AtomicU64::new(0);
/// Programs replaced without a translation (an interface from the layout and the file).
static WITHOUT: AtomicU64 = AtomicU64::new(0);

/// The programs whose replacement in use picks structures from the view heap, by hash.
static HEAP: std::sync::Mutex<Vec<ReplacementHash>> = std::sync::Mutex::new(Vec::new());

/// What `<hash>.<stage>.interface` declares, one per line (`#` begins a comment):
/// - `user <index> group-base`: user-data dword `index` is the number of the first thread
///   group in x (`USER_GROUP_BASE`), which a dispatch in parts sets;
/// - `strides`: the root SRV `t<SLOT_STRIDES> space1`, the stride table of the view heap's
///   buffer views, which also has those views made ready for the dispatch;
/// - `sampler <n> <w0> <w1> <w2> <w3> [compare]`: the immediate sampler `s<n> space0`, the
///   console's four sampler words in hex (a comparison sampler with `compare`), `n` from 0
///   without gaps.
///
/// The rest of the interface is the console layout's (see [`without_translation`]).
#[derive(Debug, Clone, Default)]
struct Interface {
    group_base: Option<u32>,
    strides: bool,
    samplers: Vec<([u32; 4], bool)>,
}

/// The usable file for program `hash` of `stage`.
fn file(hash: &str, stage: &str) -> Option<&'static File> {
    let stage = STAGES.iter().find(|s| s.0 == stage)?.0;
    let key = (ReplacementHash::parse(hash)?, stage);
    files().active(key, crate::host::shadow_od())
}

/// Reads the folder, once. Called at the start of `larp run` and
/// `translate`, before any program is translated; each stops on the error,
/// which names the folders looked for.
pub fn open() -> Result<(), String> {
    FOLDER.get_or_init(|| {
        let dir = folder()?;
        read(&dir, bundled_dir(&dir))
    }).as_ref().map(|_| ()).map_err(Clone::clone)
}

// The launcher sets LARP_SHADER_REPLACE even for the default folder.
// Compare resolved paths so relative paths and junctions behave identically.
fn bundled_dir(dir: &Path) -> bool {
    if std::env::var_os("LARP_SHADER_REPLACE").is_none() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let Ok(default) = exe.with_file_name("shader-replace").canonicalize() else { return false };
    dir.canonicalize().is_ok_and(|path| path == default)
}

/// The usable files, read by [`open`] at the start.
fn files() -> &'static Replacements {
    FOLDER.get().and_then(|f| f.as_ref().ok()).expect("shader_replace::open succeeded at the start")
}

/// A deterministic digest of every active shader replacement (bytes, `.views`,
/// and `.interface`), for the pipeline warm manifest (`pipeline::manifest`).
pub(crate) fn identity() -> [u8; 32] {
    match FOLDER.get() {
        Some(Ok(files)) => files.identity(crate::host::shadow_od()),
        _ => *blake3::hash(b"no shader replacements").as_bytes(),
    }
}

impl Replacements {
    fn needs_sidecar(&self, key: ReplacementKey, guarded: bool) -> bool {
        key == SHADOW && guarded && self.files.get(&key).is_some_and(|base| !structured_shadow(&base.bytes))
    }

    /// All lookups (including untranslated programs) and the warm manifest
    /// must agree. A missing or refused sidecar never falls back to -O3.
    fn active(&self, key: ReplacementKey, use_od: bool) -> Option<&File> {
        let base = self.files.get(&key)?;
        if base.uses_promoted_bindings() && !larp_shader::emit::promote_bindings_enabled() {
            return None;
        }
        if key == FACE_RIG && !face_rig_supported(
            larp_shader::emit::host_is_amd(),
            crate::host::on_wine(),
            larp_shader::emit::host_max_wave(),
            larp_shader::emit::view_heap_limit(),
            larp_shader::emit::heap_view_slot(),
        ) {
            return None;
        }
        if !self.needs_sidecar(key, use_od) {
            return Some(base);
        }
        self.shadow_od
            .get_or_init(|| {
                let path = base.path.parent()?.join("nvidia-od").join(base.path.file_name()?);
                match load(&path) {
                    Ok((_, mut od)) if od.bytes != base.bytes => {
                        od.views.clone_from(&base.views);
                        od.interface.clone_from(&base.interface);
                        od.heap = base.heap;
                        tracing::info!(file = %path.display(), "Blackwell 616-620: using -Od shadow replacement");
                        Some(od)
                    }
                    result => {
                        let why = result.err().unwrap_or_else(|| "identical to the optimized shader".to_owned());
                        tracing::warn!(file = %path.display(), %why, "Blackwell 616-620: skipping shadow replacement");
                        None
                    }
                }
            })
            .as_ref()
    }

    fn identity(&self, use_od: bool) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        // A replacement for another adapter must not change even the file
        // count. A missing required sidecar still needs its refusal marker.
        let mut selected = Vec::with_capacity(self.files.len());
        for &key in self.files.keys() {
            let file = self.active(key, use_od);
            let guarded = self.needs_sidecar(key, use_od);
            if file.is_some() || guarded {
                selected.push((key, file, guarded));
            }
        }
        selected.sort_unstable_by_key(|(key, _, _)| (key.0.0, key.1));
        hash.update(&(selected.len() as u64).to_le_bytes());
        for (key, file, guarded) in selected {
            if guarded {
                hash.update(b"nvidia-od");
                hash.update(&[u8::from(file.is_some())]);
            }
            let Some(file) = file else { continue };
            hash.update(&key.0.0.to_le_bytes());
            hash.update(&(key.1.len() as u64).to_le_bytes());
            hash.update(key.1.as_bytes());
            hash.update(&(file.bytes.len() as u64).to_le_bytes());
            hash.update(&file.bytes);
            hash.update(&[u8::from(file.heap)]);
            hash.update(&(file.views.len() as u64).to_le_bytes());
            for v in &file.views {
                hash.update(&v.slot.to_le_bytes());
                hash.update(&v.dword.to_le_bytes());
                hash.update(&[u8::from(v.positions)]);
            }
            hash.update(&(file.cbvs.len() as u64).to_le_bytes());
            for &(b_reg, slot, entry) in &file.cbvs {
                hash.update(&[b_reg, slot]);
                hash.update(&entry.to_le_bytes());
            }
            hash.update(&(file.srvs.len() as u64).to_le_bytes());
            for &(t_reg, slot, entry, max_bytes) in &file.srvs {
                hash.update(&[t_reg, slot]);
                hash.update(&entry.to_le_bytes());
                hash.update(&max_bytes.to_le_bytes());
            }
            hash.update(&[u8::from(file.srv_shift_dword.is_some())]);
            hash.update(&file.srv_shift_dword.unwrap_or(0).to_le_bytes());
            hash.update(&(file.tsrvs.len() as u64).to_le_bytes());
            for &(t_reg, slot, entry, shape) in &file.tsrvs {
                hash.update(&[t_reg, slot, shape]);
                hash.update(&entry.to_le_bytes());
            }
            hash.update(&[u8::from(file.tsrv_shift_dword.is_some())]);
            hash.update(&file.tsrv_shift_dword.unwrap_or(0).to_le_bytes());
            hash.update(&(file.tuavs.len() as u64).to_le_bytes());
            for &(u_reg, slot, entry, shape) in &file.tuavs {
                hash.update(&[u_reg, slot, shape]);
                hash.update(&entry.to_le_bytes());
            }
            match &file.interface {
                Some(iface) => {
                    hash.update(&[1]);
                    hash.update(&[u8::from(iface.group_base.is_some())]);
                    hash.update(&iface.group_base.unwrap_or(0).to_le_bytes());
                    hash.update(&[u8::from(iface.strides)]);
                    hash.update(&(iface.samplers.len() as u64).to_le_bytes());
                    for (words, cmp) in &iface.samplers {
                        for w in words {
                            hash.update(&w.to_le_bytes());
                        }
                        hash.update(&[u8::from(*cmp)]);
                    }
                }
                None => {
                    hash.update(&[0]);
                }
            }
        }
        *hash.finalize().as_bytes()
    }
}

/// The replacements' folder: `LARP_SHADER_REPLACE` when set, else the
/// first that exists of `<executable's folder>\shader-replace` and
/// `<executable's folder>\..\..\shader-replace`.
fn folder() -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("LARP_SHADER_REPLACE") {
        return Ok(PathBuf::from(dir));
    }
    let exe = std::env::current_exe()
        .map_err(|e| format!("no replacement shaders: the executable's folder is not known ({e})"))?;
    let at = exe.parent().unwrap_or(Path::new("."));
    let looked: Vec<PathBuf> =
        [Some(at), at.parent().and_then(Path::parent)].into_iter().flatten().map(|d| d.join("shader-replace")).collect();
    looked.iter().find(|d| d.is_dir()).cloned().ok_or_else(|| {
        let looked: Vec<String> = looked.iter().map(|d| d.display().to_string()).collect();
        format!(
            "no replacement shaders: none of these folders exists: {} (LARP_SHADER_REPLACE=<folder> names another)",
            looked.join(", ")
        )
    })
}

include!("retired_shaders.rs");

/// Whether `name` (`<hash>.<stage>.<extension>`) belongs to a retired replacement.
fn retired(name: &str) -> bool {
    RETIRED.iter().any(|r| name.strip_prefix(r).is_some_and(|rest| rest.starts_with('.')))
}

fn read(dir: &Path, bundled: bool) -> Result<Replacements, String> {
    let mut files = HashMap::new();
    let mut refused = 0u64;
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("the replacement shaders' folder {} cannot be read: {e}", dir.display()))?;
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("reading {}: {e}", dir.display()))?;
        let path = entry.path();
        if path.is_file() && !path.file_name().and_then(|n| n.to_str()).is_some_and(retired) {
            paths.push(path);
        }
    }
    paths.sort();
    let (declarations, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "views"));
    let (cbv_decls, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "cbvs"));
    let (srv_decls, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "srvs"));
    let (tsrv_decls, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "tsrvs"));
    let (tuav_decls, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "tuavs"));
    let (interfaces, paths): (Vec<PathBuf>, Vec<PathBuf>) =
        paths.into_iter().partition(|p| p.extension().is_some_and(|e| e == "interface"));
    for path in paths {
        match load_file(&path, bundled) {
            Ok((key, file)) => {
                files.insert(key, file);
            }
            Err(why) => {
                refused += 1;
                tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
            }
        }
    }
    for path in declarations {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".views").ok_or_else(|| {
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.views".to_owned()
        });
        let declared = declared.and_then(|(hash, stage, _)| {
            let key = (hash, stage);
            if !files.contains_key(&key) {
                return Err(format!(
                    "a declaration of structure views with no usable {}.{}.dxil beside it",
                    key.0, key.1
                ));
            }
            let views = views(&path);
            match views {
                Ok((views, heap)) => {
                    let file = files.get_mut(&key).expect("checked above");
                    file.views = views;
                    file.heap = heap;
                    Ok(())
                }
                Err(why) => {
                    // The container was written to trace these views: without them it is not used.
                    let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                    Err(format!("{why}; the replacement {name} beside it is not used"))
                }
            }
        });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in cbv_decls {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".cbvs")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.cbvs".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("a .cbvs declaration with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                match read_cbvs(&path) {
                    Ok(cbvs) => {
                        files.get_mut(&key).expect("checked above").cbvs = cbvs;
                        Ok(())
                    }
                    Err(why) => {
                        let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                        Err(format!("{why}; the replacement {name} beside it is not used"))
                    }
                }
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in srv_decls {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".srvs")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.srvs".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("a .srvs declaration with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                match read_srvs(&path) {
                    Ok((shift_dword, srvs)) => {
                        let f = files.get_mut(&key).expect("checked above");
                        f.srv_shift_dword = Some(shift_dword);
                        f.srvs = srvs;
                        Ok(())
                    }
                    Err(why) => {
                        let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                        Err(format!("{why}; the replacement {name} beside it is not used"))
                    }
                }
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in tsrv_decls {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".tsrvs")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.tsrvs".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("a .tsrvs declaration with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                match read_tsrvs(&path) {
                    Ok((shift_dword, tsrvs)) => {
                        let f = files.get_mut(&key).expect("checked above");
                        f.tsrv_shift_dword = shift_dword;
                        f.tsrvs = tsrvs;
                        Ok(())
                    }
                    Err(why) => {
                        let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                        Err(format!("{why}; the replacement {name} beside it is not used"))
                    }
                }
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in tuav_decls {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".tuavs")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.tuavs".to_owned())
            .and_then(|(hash, stage, kind)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("a .tuavs declaration with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                let read = if matches!(kind, ShaderKind::Compute | ShaderKind::Pixel) {
                    read_tuavs(&path)
                } else {
                    Err("table UAVs are for compute and pixel programs".to_owned())
                };
                match read {
                    Ok(tuavs) => {
                        files.get_mut(&key).expect("checked above").tuavs = tuavs;
                        Ok(())
                    }
                    Err(why) => {
                        let name = files.remove(&key).map(|f| f.path.display().to_string()).unwrap_or_default();
                        Err(format!("{why}; the replacement {name} beside it is not used"))
                    }
                }
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement refused: {why}; the translation is used");
        }
    }
    for path in interfaces {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let declared = key(name, ".interface")
            .ok_or_else(|| "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.interface".to_owned())
            .and_then(|(hash, stage, _)| {
                let key = (hash, stage);
                if !files.contains_key(&key) {
                    return Err(format!("an interface with no usable {}.{}.dxil beside it", key.0, key.1));
                }
                let interface = read_interface(&path).inspect_err(|_| {
                    if bundled {
                        files.remove(&key);
                    }
                })?;
                files.get_mut(&key).expect("checked above").interface = Some(interface);
                Ok(())
            });
        if let Err(why) = declared {
            refused += 1;
            tracing::warn!(file = %path.display(), "shader replacement interface refused: {why}");
        }
    }
    files.retain(|_, file| {
        let Err(why) = file.validate_sidecars(bundled) else { return true };
        refused += 1;
        tracing::warn!(
            file = %file.path.display(),
            "shader replacement refused: {why}. \
             Using the translation. Reinstall with VODKA-Setup.exe or extract the full vodka-win64.zip."
        );
        false
    });
    REFUSED.fetch_add(refused, Relaxed);
    tracing::info!(
        folder = %dir.display(),
        usable = files.len(),
        with_structure_views = files.values().filter(|f| !f.views.is_empty()).count(),
        with_interface = files.values().filter(|f| f.interface.is_some()).count(),
        refused,
        "shader replacements: folder read"
    );
    Ok(Replacements { files, shadow_od: OnceLock::new() })
}

/// The (hash, stage name, stage) a file of the folder is for, by its name:
/// `<16 lower-case hex digits>.<stage><suffix>`.
fn key(name: &str, suffix: &str) -> Option<(ReplacementHash, &'static str, ShaderKind)> {
    let (hash, stage) = name.strip_suffix(suffix)?.split_once('.')?;
    let hash = ReplacementHash::parse(hash)?;
    STAGES.iter().find(|s| s.0 == stage).map(|s| (hash, s.0, s.1))
}

/// The structure views a `.views` file declares: one per line, `<k> <root
/// parameter> <dword>` (decimal; `#` begins a comment), `k` below
/// `RTAS_VIEWS` and each at most once, the dword a multiple of 8 (a view
/// descriptor is 32 bytes), optionally followed by the word `positions`
/// ([`View`]); and a line `heap` for a replacement that also picks
/// structures from the view heap. Whether it has that line.
fn views(path: &Path) -> Result<(Vec<View>, bool), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let mut views: Vec<View> = Vec::new();
    let mut heap = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if line == "heap" {
            heap = true;
            continue;
        }
        let bad =
            |what: &str| format!("line {}: {what} (a line is `<k> <root parameter> <dword>` [positions])", n + 1);
        let mut words: Vec<&str> = line.split_whitespace().collect();
        let positions = words.len() == 4 && words[3] == "positions";
        if positions {
            words.pop();
        }
        let words: Vec<u32> = words
            .into_iter()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not three decimal numbers"))?;
        let &[k, slot, dword] = words.as_slice() else {
            return Err(bad("not three numbers"));
        };
        if k >= u32::from(RTAS_VIEWS) {
            return Err(bad(&format!("structure view {k}: there are {RTAS_VIEWS} (t{SLOT_RTAS}..)")));
        }
        let slot = u8::try_from(slot).map_err(|_| bad(&format!("root parameter {slot}")))?;
        if dword % 8 != 0 {
            return Err(bad(&format!("dword {dword} is not the start of a descriptor (a multiple of 8)")));
        }
        if views.iter().any(|v| u32::from(v.k) == k) {
            return Err(bad(&format!("structure view {k} declared twice")));
        }
        views.push(View { k: k as u8, slot, dword, positions });
    }
    if views.is_empty() {
        return Err("it declares no structure view".to_owned());
    }
    Ok((views, heap))
}

/// Native root CBVs a `.cbvs` sidecar declares: one per line,
/// `<b_reg> <table_root_slot> <entry_index>` (decimal; `#` begins a comment),
/// `b_reg >= PROMOTED_CBV_BASE` and each at most once.
fn read_cbvs(path: &Path) -> Result<Vec<(u8, u8, u32)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    cbvs_of(&text)
}

fn cbvs_of(text: &str) -> Result<Vec<(u8, u8, u32)>, String> {
    let mut out: Vec<(u8, u8, u32)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what} (expected `<b_reg> <table_slot> <entry>`)", n + 1);
        let words: Vec<u32> = line
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not three decimal numbers"))?;
        let &[b_reg, slot, entry] = words.as_slice() else {
            return Err(bad("not three numbers"));
        };
        let b_reg = u8::try_from(b_reg)
            .ok()
            .filter(|&r| r >= larp_shader::emit::PROMOTED_CBV_BASE)
            .ok_or_else(|| bad("b_reg out of promoted CBV range"))?;
        let slot = u8::try_from(slot).map_err(|_| bad("root parameter slot out of range"))?;
        if out.iter().any(|&(r, _, _)| r == b_reg) {
            return Err(bad(&format!("root CBV b{b_reg} declared twice")));
        }
        out.push((b_reg, slot, entry));
    }
    if out.is_empty() {
        return Err("it declares no root CBV".to_owned());
    }
    Ok(out)
}

/// Native root SRVs a `.srvs` sidecar declares:
/// - `shift <user_data_dword>` (required once; holds packed 2-bit 4-byte biases);
/// - `<t_reg> <table_root_slot> <entry_index> <max_bytes>` (decimal; `#` begins a comment),
///   `t_reg` in `PROMOTED_SRV_BASE..PROMOTED_SRV_BASE + 16`, `max_bytes` in `16..=65536`.
fn read_srvs(path: &Path) -> Result<(u32, Vec<(u8, u8, u32, u32)>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    srvs_of(&text)
}

fn srvs_of(text: &str) -> Result<(u32, Vec<(u8, u8, u32, u32)>), String> {
    let mut shift_dword: Option<u32> = None;
    let mut out: Vec<(u8, u8, u32, u32)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| {
            format!("line {}: {what} (expected `shift <dword>` or `<t_reg> <table_slot> <entry> <max_bytes>`)", n + 1)
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let ["shift", dw] = parts.as_slice() {
            let dw: u32 = dw.parse().map_err(|_| bad("shift dword not a decimal number"))?;
            if dw >= 32 {
                return Err(bad("shift dword out of range (< 32)"));
            }
            if shift_dword.replace(dw).is_some() {
                return Err(bad("shift dword declared twice"));
            }
            continue;
        }
        let words: Vec<u32> = parts
            .into_iter()
            .map(str::parse)
            .collect::<Result<_, _>>()
            .map_err(|_| bad("not four decimal numbers"))?;
        let &[t_reg, slot, entry, max_bytes] = words.as_slice() else {
            return Err(bad("not four numbers"));
        };
        let t_reg = u8::try_from(t_reg)
            .ok()
            .filter(|&r| {
                r >= larp_shader::emit::PROMOTED_SRV_BASE
                    && r < larp_shader::emit::PROMOTED_SRV_BASE + 16
                    && r < larp_shader::emit::sites::SLOT_RTAS
            })
            .ok_or_else(|| bad("t_reg out of promoted SRV range"))?;
        let slot = u8::try_from(slot).map_err(|_| bad("root parameter slot out of range"))?;
        if !(16..=0x1_0000).contains(&max_bytes) {
            return Err(bad("max_bytes out of range (16..=65536)"));
        }
        if out.iter().any(|&(r, _, _, _)| r == t_reg) {
            return Err(bad(&format!("root SRV t{t_reg} declared twice")));
        }
        out.push((t_reg, slot, entry, max_bytes));
    }
    if out.is_empty() {
        return Err("it declares no root SRV".to_owned());
    }
    let Some(shift) = shift_dword else {
        return Err("missing `shift <dword>` line".to_owned());
    };
    Ok((shift, out))
}

/// Tier-3 1-DWORD descriptor-table SRVs a `.tsrvs` sidecar declares (`space2`).
fn read_tsrvs(path: &Path) -> Result<(Option<u32>, Vec<(u8, u8, u32, u8)>), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    tsrvs_of(&text)
}

fn tsrvs_of(text: &str) -> Result<(Option<u32>, Vec<(u8, u8, u32, u8)>), String> {
    let mut shift_dword: Option<u32> = None;
    let mut out: Vec<(u8, u8, u32, u8)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| {
            format!(
                "line {}: {what} (expected `shift <dword>` or `<t_reg> <table_slot> <entry> <shape>`)",
                n + 1
            )
        };
        let parts: Vec<&str> = line.split_whitespace().collect();
        if let ["shift", dw] = parts.as_slice() {
            let dw: u32 = dw.parse().map_err(|_| bad("shift dword not a decimal number"))?;
            if dw >= 32 {
                return Err(bad("shift dword out of range (< 32)"));
            }
            if shift_dword.replace(dw).is_some() {
                return Err(bad("shift dword declared twice"));
            }
            continue;
        }
        let &[t_s, slot_s, entry_s, shape_s] = parts.as_slice() else {
            return Err(bad("expected four tokens"));
        };
        let t_reg: u8 = t_s.parse().map_err(|_| bad("t_reg out of range"))?;
        let slot: u8 = slot_s.parse().map_err(|_| bad("root parameter slot out of range"))?;
        let entry: u32 = entry_s.parse().map_err(|_| bad("entry index out of range"))?;
        let shape: u8 = match shape_s {
            "raw" => 11,
            "buf" => 10,
            "bufu" => 10 | 0x80,
            "tex1d" => 1,
            "tex1du" => 1 | 0x80,
            "tex2d" => 2,
            "tex2du" => 2 | 0x80,
            "tex3d" => 4,
            "tex3du" => 4 | 0x80,
            "texcube" => 5,
            "tex1darray" => 6,
            "tex2darray" => 7,
            "tex2darrayu" => 7 | 0x80,
            _ => return Err(bad("unknown SRV shape")),
        };
        if shape == 11 && t_reg >= 16 {
            return Err(bad("raw table SRV t_reg must be < 16"));
        }
        if out.iter().any(|&(r, _, _, _)| r == t_reg) {
            return Err(bad(&format!("table SRV t{t_reg} space2 declared twice")));
        }
        out.push((t_reg, slot, entry, shape));
    }
    if out.is_empty() {
        return Err("it declares no table SRV".to_owned());
    }
    Ok((shift_dword, out))
}

const MOST_TABLE_UAVS: usize = 16;

/// 1-DWORD descriptor-table texture UAVs a `.tuavs` sidecar declares (`space2`).
fn read_tuavs(path: &Path) -> Result<Vec<(u8, u8, u32, u8)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    tuavs_of(&text)
}

fn tuavs_of(text: &str) -> Result<Vec<(u8, u8, u32, u8)>, String> {
    let mut out: Vec<(u8, u8, u32, u8)> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what} (expected `<u_reg> <table_slot> <entry> <shape>`)", n + 1);
        let parts: Vec<&str> = line.split_whitespace().collect();
        let &[u_s, slot_s, entry_s, shape_s] = parts.as_slice() else {
            return Err(bad("expected four tokens"));
        };
        let u_reg: u8 = u_s.parse().map_err(|_| bad("u_reg out of range"))?;
        let slot: u8 = slot_s.parse().map_err(|_| bad("root parameter slot out of range"))?;
        let entry: u32 = entry_s.parse().map_err(|_| bad("entry index out of range"))?;
        let shape: u8 = match shape_s {
            "tex1d" => 1,
            "tex1du" => 1 | 0x80,
            "tex2d" => 2,
            "tex2du" => 2 | 0x80,
            "tex3d" => 4,
            "tex3du" => 4 | 0x80,
            "tex1darray" => 6,
            "tex2darray" => 7,
            "tex2darrayu" => 7 | 0x80,
            _ => return Err(bad("unknown UAV shape")),
        };
        if out.iter().any(|&(r, _, _, _)| r == u_reg) {
            return Err(bad(&format!("table UAV u{u_reg} space2 declared twice")));
        }
        out.push((u_reg, slot, entry, shape));
    }
    if out.is_empty() {
        return Err("it declares no table UAV".to_owned());
    }
    if out.len() > MOST_TABLE_UAVS {
        return Err(format!("it declares {} table UAVs, more than {MOST_TABLE_UAVS}", out.len()));
    }
    Ok(out)
}

/// What an `.interface` file declares ([`Interface`]).
fn read_interface(path: &Path) -> Result<Interface, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("unreadable: {e}"))?;
    let mut f = Interface::default();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let bad = |what: &str| format!("line {}: {what}", n + 1);
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["user", index, "group-base"] => {
                let index = index.parse().map_err(|_| bad("not a decimal user-data dword"))?;
                if f.group_base.replace(index).is_some() {
                    return Err(bad("the group base declared twice"));
                }
            }
            ["strides"] => f.strides = true,
            ["sampler", at, w @ ..] if (4..=5).contains(&w.len()) => {
                let at: usize = at.parse().map_err(|_| bad("not a decimal sampler number"))?;
                if at != f.samplers.len() {
                    return Err(bad(&format!("sampler {at} where s{} comes next", f.samplers.len())));
                }
                let compare = match w.get(4) {
                    None => false,
                    Some(&"compare") => true,
                    Some(_) => return Err(bad("the word after the sampler's four is not `compare`")),
                };
                let mut words = [0u32; 4];
                for (k, word) in w[..4].iter().enumerate() {
                    words[k] = u32::from_str_radix(word.trim_start_matches("0x"), 16)
                        .map_err(|_| bad("a sampler word that is not hex"))?;
                }
                f.samplers.push((words, compare));
            }
            _ => {
                return Err(bad(
                    "not `user <index> group-base`, `strides` or `sampler <n> <four hex words> [compare]`",
                ));
            }
        }
    }
    Ok(f)
}

/// A file of the folder: its key (hash, stage) and contents, or why it is
/// refused.
fn load(path: &Path) -> Result<(ReplacementKey, File), String> {
    // The guarded variant is loaded lazily after adapter selection.
    load_file(path, path.parent().and_then(Path::parent).is_some_and(bundled_dir))
}

fn load_file(path: &Path, bundled: bool) -> Result<(ReplacementKey, File), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some((hash, stage, kind)) = key(name, ".dxil") else {
        return Err(
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.dxil (or .views, a declaration)".to_owned()
        );
    };
    let mut bytes = std::fs::read(path).map_err(|e| format!("unreadable: {e}"))?;
    let c = Container::parse(&bytes).map_err(|e| format!("its container does not parse ({e})"))?;
    if c.size != bytes.len() {
        return Err(format!("{} bytes, its container {}", bytes.len(), c.size));
    }
    let part = c.part(FourCC::DXIL).ok_or("a container without a DXIL part")?;
    let program = DxilProgram::parse(part.data).map_err(|e| format!("its DXIL part does not parse: {e}"))?;
    if program.kind != kind {
        return Err(format!("a {:?} program, named {stage}", program.kind));
    }
    if c.part(FourCC::RTS0).is_some() {
        return Err("it has a root signature of its own (RTS0); the host's is made from the translation".to_owned());
    }
    let bindings = bindings(&c)?;
    let digest = larp_shader::emit::container_digest(&bytes);
    let digest_set = bytes[4..20] != digest;
    if digest_set {
        if bundled {
            return Err("invalid DXIL digest; restore shader-replace from the matching release".to_owned());
        }
        bytes[4..20].copy_from_slice(&digest);
    }
    let file = File {
        path: path.to_owned(),
        bytes,
        digest_set,
        bindings,
        views: Vec::new(),
        heap: false,
        cbvs: Vec::new(),
        srvs: Vec::new(),
        srv_shift_dword: None,
        tsrvs: Vec::new(),
        tsrv_shift_dword: None,
        tuavs: Vec::new(),
        interface: None,
    };
    Ok(((hash, stage), file))
}

/// The resources a container binds by register (`PSV0`: the runtime
/// info's size and the info, the resource count, the record size, the
/// records, each starting type, space, lower and upper register, from
/// version 1 (24-byte records) then the resource kind and flags).
fn bindings(c: &Container) -> Result<Vec<Binding>, String> {
    let psv = c.part(FourCC::PSV0).ok_or("no PSV0 part: its bindings cannot be checked")?.data;
    let word = |at: usize| {
        psv.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
            .ok_or_else(|| "a PSV0 part cut short".to_owned())
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = word(8 + info)? as usize;
    if stride < 16 {
        return Err(format!("PSV0 resource records of {stride} bytes"));
    }
    (0..count)
        .map(|i| {
            let at = 12 + info + i * stride;
            Ok(Binding {
                kind: word(at)?,
                space: word(at + 4)?,
                lower: word(at + 8)?,
                upper: word(at + 12)?,
                resource_kind: if stride >= 24 { Some(word(at + 16)?) } else { None },
            })
        })
        .collect()
}

/// Whether the host's root signature declares register `register` of
/// binding `b`'s kind for a stage translated as `host`
/// (`pipeline::host::HostPipeline::new`): user data as root constants at
/// `b0 space0`, root views at `b/t/u<root parameter> space1` (SRVs and UAVs
/// are raw views or, the layer's own, root descriptors), immediate samplers
/// at `s<n> space0`. A structure binds only at a host structure's slot
/// (`t<SLOT_RTAS + k>`), and nothing else does.
fn declared(host: &HostShader, b: &Binding, register: u32) -> bool {
    let root = |slots: &[u8]| b.space == ROOT_CBV_SPACE && u8::try_from(register).is_ok_and(|r| slots.contains(&r));
    let table = |entries: &[(u8, u8, u32, u8)]| {
        b.space == larp_shader::emit::PROMOTED_TABLE_SRV_SPACE
            && u8::try_from(register).is_ok_and(|r| {
                entries.iter().any(|&(tr, _, _, sh)| tr == r && b.matches_shape(sh))
            })
    };
    match b.kind {
        2 => {
            (b.space == USER_DATA_SPACE && register == 0 && host.user_data_dwords() > 0) || root(&host.root_cbvs)
        }
        3 => table(&host.promoted_table_srvs),
        4 => {
            (root(&host.root_srvs) && u8::try_from(register).is_ok_and(is_rtas_slot) == b.structure())
                || table(&host.promoted_table_srvs)
        }
        // A typed UAV: a promoted table UAV (`.tuavs`), at its register.
        6 => table(&host.promoted_table_uavs),
        7 => root(&host.root_uavs),
        1 => b.space == SAMPLER_SPACE && (register as usize) < host.static_samplers.len(),
        _ => false,
    }
}

/// What the host declares for a stage translated as `host`, for the log.
fn interface(host: &HostShader) -> String {
    let slots = |s: &[u8]| s.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let user = host
        .user_data
        .iter()
        .map(|u| format!("{}:{}/{:?}/{}", u.index, u.slot, u.root, u.dword))
        .collect::<Vec<_>>()
        .join(" ");
    let (structures, raw): (Vec<u8>, Vec<u8>) = host.root_srvs.iter().partition(|&&s| is_rtas_slot(s));
    format!(
        "user data b0 space0 {} dwords [dword:root parameter/type/dword {user}]; root CBVs b space1 [{}]; raw SRVs t \
         space1 [{}]; structures t space1 [{}]; raw UAVs u space1 [{}]; immediate samplers s0..s{} space0",
        host.user_data_dwords(),
        slots(&host.root_cbvs),
        slots(&raw),
        slots(&structures),
        slots(&host.root_uavs),
        host.static_samplers.len() as i64 - 1,
    )
}

/// The declared structure views, for the log: `t<slot>=<root parameter>/<dword>`, and
/// `+positions` for one declared with them.
fn views_text(views: &[View]) -> String {
    if views.is_empty() {
        return "none declared".to_owned();
    }
    let positions = |v: &View| {
        if v.positions {
            format!("+positions(u{},u{})", crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL)
        } else {
            String::new()
        }
    };
    views
        .iter()
        .map(|v| format!("t{}={}/{}{}", SLOT_RTAS + v.k, v.slot, v.dword, positions(v)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a container binds the positions' pool (`u<SLOT_POOL> space1`).
fn reads_positions(file: &File) -> bool {
    file.bindings.iter().any(|b| {
        b.kind == 7 && b.space == ROOT_CBV_SPACE && (b.lower..=b.upper).contains(&u32::from(crate::rt::SLOT_POOL))
    })
}

/// vkd3d-proton's hash of a shader (`vkd3d_shader_hash`, FNV-1 over the
/// bytes): the name of its dumps (`VKD3D_SHADER_DUMP_PATH`).
fn fnv1(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| h.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b))
}

/// `host` with the structure views `views` declared as the translation of a
/// substituted walk declares them (`emit::sites`): root SRV `SLOT_RTAS + k`,
/// and a user-data dword of kind `USER_RTAS + k` naming the view's table and
/// dword, at the first dword after the translation's last (so the root
/// constants, `user_data_dwords`, cover it). A view the translation already
/// declares must be declared at the same place; why not otherwise.
fn with_views(host: &HostShader, views: &[View]) -> Result<HostShader, String> {
    let mut with = host.clone();
    for v in views {
        let root = RootType::Other(USER_RTAS + u32::from(v.k));
        if let Some(u) = host.user_data.iter().find(|u| u.root == root) {
            if (u.slot, u.dword) != (v.slot, v.dword) {
                return Err(format!(
                    "it declares structure view {} at root parameter {} dword {}, the translation at root parameter {} \
                     dword {}",
                    v.k, v.slot, v.dword, u.slot, u.dword
                ));
            }
        } else {
            let index = with.user_data.iter().map(|u| u.index + 1).max().unwrap_or(0);
            with.user_data.push(UserData { index, slot: v.slot, root, dword: v.dword });
        }
        let slot = SLOT_RTAS + v.k;
        if !with.root_srvs.contains(&slot) {
            with.root_srvs.push(slot);
        }
        if v.positions {
            for slot in [crate::rt::SLOT_INSTANCES + v.k, crate::rt::SLOT_POOL, SLOT_RT_COUNTS] {
                if !with.root_uavs.contains(&slot) {
                    with.root_uavs.push(slot);
                }
            }
        }
    }
    Ok(with)
}

/// Puts the replacement for program `hash` of `stage`, if the folder has a
/// usable one, in place of `host`'s code, with the structure views it
/// declares added to the interface. The file's path when it did.
pub fn apply(hash: &str, stage: &str, host: &mut HostShader) -> Option<&'static Path> {
    let file = file(hash, stage)?;
    let mut with = match with_views(host, &file.views) {
        Ok(with) => with,
        Err(why) => {
            REFUSED.fetch_add(1, Relaxed);
            tracing::warn!(
                hash,
                stage,
                file = %file.path.display(),
                "shader replacement refused: {why}; the translation is used"
            );
            return None;
        }
    };
    // Hand-written replacements read table CBVs/SRVs through `t252` (`SLOT_TABLES`)
    // and view shifts through `t253` (`SLOT_SHIFTS`), not promoted root CBVs/SRVs or
    // packed shifts. Normalize `with` BEFORE validating replacement bindings so
    // stock `.dxil` replacements are never refused on promoted caches.
    let had_abi_opt = !with.promoted_cbvs.is_empty()
        || !with.promoted_srvs.is_empty()
        || !with.promoted_table_srvs.is_empty()
        || with.packed_shifts;
    if !with.promoted_cbvs.is_empty() {
        with.root_cbvs.retain(|&s| s < larp_shader::emit::PROMOTED_CBV_BASE);
        if !with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES) {
            with.root_srvs.push(larp_shader::emit::SLOT_TABLES);
        }
        with.promoted_cbvs.clear();
    }
    if !with.promoted_srvs.is_empty() || !with.promoted_table_srvs.is_empty() {
        with.root_srvs.retain(|&s| {
            !(s >= larp_shader::emit::PROMOTED_SRV_BASE && s < larp_shader::emit::sites::SLOT_RTAS)
        });
        with.user_data.retain(|u| u.root != RootType::Other(larp_shader::emit::USER_PROMOTED_SRV_SHIFTS));
        if !with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES) {
            with.root_srvs.push(larp_shader::emit::SLOT_TABLES);
        }
        with.promoted_srvs.clear();
        with.promoted_table_srvs.clear();
    }
    with.promoted_bundle = 0;
    with.promoted_samplers.clear();
    with.promoted_table_uavs.clear();
    if had_abi_opt {
        with.packed_shifts = false;
        if with.root_srvs.contains(&larp_shader::emit::SLOT_TABLES)
            && !with.root_srvs.contains(&larp_shader::emit::SLOT_SHIFTS)
        {
            with.root_srvs.push(larp_shader::emit::SLOT_SHIFTS);
        }
    }
    let binds_shifts = file.bindings.iter().any(|b| {
        b.kind == 4
            && b.space == ROOT_CBV_SPACE
            && (b.lower..=b.upper).contains(&u32::from(larp_shader::emit::SLOT_SHIFTS))
    });
    if !binds_shifts {
        with.root_srvs.retain(|&s| s != larp_shader::emit::SLOT_SHIFTS);
    }
    let binds_tables = file.bindings.iter().any(|b| {
        b.kind == 4
            && b.space == ROOT_CBV_SPACE
            && (b.lower..=b.upper).contains(&u32::from(larp_shader::emit::SLOT_TABLES))
    });
    if !binds_tables {
        with.root_srvs.retain(|&s| s != larp_shader::emit::SLOT_TABLES);
    }
    for &(b_reg, table_slot, entry) in &file.cbvs {
        if !with.root_cbvs.contains(&b_reg) {
            with.root_cbvs.push(b_reg);
        }
        with.promoted_cbvs.push((b_reg, table_slot, entry));
    }
    let needs_raw_shift = !file.srvs.is_empty() || file.tsrvs.iter().any(|&(_, _, _, sh)| sh == 11);
    if needs_raw_shift {
        let Some(shift_dw) = file.srv_shift_dword.or(file.tsrv_shift_dword) else {
            REFUSED.fetch_add(1, Relaxed);
            return None;
        };
        if with.user_data.iter().any(|u| u.index == shift_dw) {
            REFUSED.fetch_add(1, Relaxed);
            tracing::warn!(
                hash,
                stage,
                file = %file.path.display(),
                shift_dw,
                "shader replacement refused: .srvs/.tsrvs shift dword {shift_dw} collides with existing user_data; the translation is used"
            );
            return None;
        }
        with.user_data.push(UserData {
            index: shift_dw,
            slot: 0,
            root: RootType::Other(larp_shader::emit::USER_PROMOTED_SRV_SHIFTS),
            dword: 0,
        });
    }
    for &(t_reg, table_slot, entry, max_bytes) in &file.srvs {
        if !with.root_srvs.contains(&t_reg) {
            with.root_srvs.push(t_reg);
        }
        with.promoted_srvs.push((t_reg, table_slot, entry, max_bytes));
    }
    for &(t_reg, table_slot, entry, shape) in &file.tsrvs {
        with.promoted_table_srvs.push((t_reg, table_slot, entry, shape));
    }
    with.promoted_table_uavs.extend_from_slice(&file.tuavs);
    let undeclared = file.bindings.iter().find_map(|b| {
        let unbounded = b.upper < b.lower || b.upper - b.lower >= 256;
        (unbounded || (b.lower..=b.upper).any(|r| !declared(&with, b, r))).then_some(b)
    });
    if let Some(b) = undeclared {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            file = %file.path.display(),
            "shader replacement refused: it binds {b}, which the host does not declare for this program (it \
             declares: {}); the translation is used",
            interface(&with)
        );
        return None;
    }
    *host = with;
    host.dxil = file.bytes.clone();
    // The replacement's own code says how it reads its views: no place is
    // shown an unsigned twin for it (`crate::halves`).
    host.half_views.clear();
    host.half_accesses = 0;
    // And it takes every entry of its tables as a view's slot alone: none
    // is named by its bytes' place for it
    // (`larp_shader::emit::BYTES_IN_HEAP`).
    host.slot_views = host
        .user_data
        .iter()
        .filter(|u| u.root == RootType::Table)
        .map(|u| (u.slot, larp_shader::emit::EVERY_ENTRY))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // (nor are the translation's meetings its)
    host.lds_meetings = [0; 2];
    REPLACED.fetch_add(1, Relaxed);
    if file.heap {
        let hash = ReplacementHash::parse(hash).expect("file validated the replacement hash");
        let mut heap = HEAP.lock().unwrap_or_else(|e| e.into_inner());
        if !heap.contains(&hash) {
            heap.push(hash);
        }
    }
    tracing::info!(
        hash,
        stage,
        file = %file.path.display(),
        size = file.bytes.len(),
        blake3 = %&blake3::hash(&file.bytes).to_hex()[..16],
        vkd3d_hash = format_args!("{:016x}", fnv1(&file.bytes)),
        digest = if file.digest_set { "set (the file's did not match)" } else { "kept" },
        structure_views = %views_text(&file.views),
        heap_structures = file.heap,
        positions = if reads_positions(file) { "read" } else { "not read" },
        interface = %interface(host),
        "shader replaced"
    );
    Some(&file.path)
}

/// Whether the folder has a usable replacement for program `hash` of `stage`.
pub fn has(hash: &str, stage: &str) -> bool {
    file(hash, stage).is_some()
}

/// Program `hash` of `stage` does not translate: said if the folder has a
/// replacement for it, which then is not used.
pub fn untranslated(hash: &str, stage: &str) {
    let Some(file) = file(hash, stage) else {
        return;
    };
    if file.interface.is_some() {
        // Its interface from the layout was refused: said there.
        return;
    }
    UNTRANSLATED.fetch_add(1, Relaxed);
    tracing::warn!(
        hash,
        stage,
        file = %file.path.display(),
        "shader replacement not used: the program does not translate, and its binding interface comes from the \
         translation"
    );
}

/// For program `hash` of `stage`, which does not translate, the interface
/// its replacement's `.interface` file asks for, if the folder has both: what
/// [`apply`] then puts the replacement in. Made from the console layout
/// `native`, as the translation binds the same parameters:
/// - user data for each `Constants` and `Table` parameter: dword `d` of the
///   parameter at index `user_data + d` (a parameter's ranges share it);
/// - the table lists `t<SLOT_TABLES>` when a table holds views;
/// - root descriptors (`Descriptor` parameters) as root views `b`, `t` or
///   `u<root parameter> space1` by the kind the used-resource list gives (a
///   root UAV gets no bias dword: the replacement reads it from its start);
/// - what the file adds ([`Interface`]).
///
/// A program with a spilled user-data table is refused (its parameters'
/// dwords are not where the layout says), as is a layout parameter of another
/// kind.
pub fn without_translation(hash: &str, stage: &str, native: &NativeProgram) -> Option<HostShader> {
    let file = file(hash, stage)?;
    let f = file.interface.as_ref()?;
    let refuse = |why: String| {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(hash, stage, file = %file.path.display(), "shader replacement refused: {why}");
        None
    };
    if larp_shader::spill::is_spilled(native) {
        return refuse("the program does not translate and has a spilled user-data table".to_owned());
    }
    let mut host = HostShader {
        stage: native.stage,
        dxil: Vec::new(),
        user_data: Vec::new(),
        samplers: Vec::new(),
        static_samplers: Vec::new(),
        root_cbvs: Vec::new(),
        root_srvs: Vec::new(),
        root_uavs: Vec::new(),
        root_indexed_views: Vec::new(),
        half_views: Vec::new(),
        half_accesses: 0,
        lds_meetings: [0; 2],
        constant_reads: Vec::new(),
        slot_views: Vec::new(),
        promoted_cbvs: Vec::new(),
        promoted_srvs: Vec::new(),
        promoted_table_srvs: Vec::new(),
        promoted_bundle: 0,
        promoted_samplers: Vec::new(),
        promoted_table_uavs: Vec::new(),
        raw_uav_shift_base: 0,
        packed_shifts: false,
    };
    for p in &native.layout {
        match p.root {
            RootType::Constants | RootType::Table => {
                for dword in 0..p.sgprs.max(1) {
                    let index = u32::from(p.user_data) + dword;
                    if !host.user_data.iter().any(|u| u.index == index) {
                        host.user_data.push(UserData { index, slot: p.slot, root: p.root, dword });
                    }
                }
            }
            RootType::Descriptor => {
                let kinds: Vec<ResourceType> =
                    native.used.iter().filter(|u| u.slot == p.slot && u.root == p.root).map(|u| u.kind).collect();
                let list = match kinds.first() {
                    Some(ResourceType::Cbv) => &mut host.root_cbvs,
                    Some(ResourceType::Srv) => &mut host.root_srvs,
                    Some(ResourceType::Uav) => &mut host.root_uavs,
                    _ => return refuse(format!("root descriptor parameter {} is read as {kinds:?}", p.slot)),
                };
                if !list.contains(&p.slot) {
                    list.push(p.slot);
                }
            }
            RootType::ImmediateSampler | RootType::ResourceHeap | RootType::SamplerHeap => {}
            RootType::Other(n) => return refuse(format!("a layout parameter of kind {n}")),
        }
    }
    let views_in_tables =
        native.used.iter().any(|u| u.root == RootType::Table && !matches!(u.kind, ResourceType::Sampler));
    if views_in_tables {
        host.root_srvs.push(SLOT_TABLES);
    }
    if f.strides {
        host.root_srvs.push(SLOT_STRIDES);
    }
    // The bytes each raw buffer view of the heap begins early by, as the
    // translation binds them for a program that reads views from tables or
    // the heap.
    if views_in_tables || f.strides {
        host.root_srvs.push(SLOT_SHIFTS);
    }
    if let Some(index) = f.group_base {
        if host.user_data.iter().any(|u| u.index == index) {
            return refuse(format!("user-data dword {index} is the layout's and the group base's"));
        }
        host.user_data.push(UserData { index, slot: 0, root: RootType::Other(USER_GROUP_BASE), dword: 0 });
    }
    for &(words, compare) in &f.samplers {
        let mut s = StaticSampler::from_words(words);
        if compare {
            s.filter |= 0x80;
        }
        host.samplers.push(words);
        host.static_samplers.push(s);
    }
    host.user_data.sort_by_key(|u| u.index);
    WITHOUT.fetch_add(1, Relaxed);
    tracing::debug!(
        hash,
        stage,
        file = %file.path.display(),
        interface = %interface(&host),
        "shader replacement: the program does not translate, the replacement's interface is made from the console \
         layout and its .interface file"
    );
    Some(host)
}

/// Whether the replacement in use for program `hash` picks structures from
/// the view heap (its `.views` file's `heap` line).
pub fn heap_structures(hash: &str) -> bool {
    ReplacementHash::parse(hash).is_some_and(|hash| HEAP.lock().unwrap_or_else(|e| e.into_inner()).contains(&hash))
}

/// Programs replaced, files refused and files for programs that do not
/// translate (and have no interface of their own), since the start.
pub fn counts() -> [u64; 3] {
    [REPLACED.load(Relaxed), REFUSED.load(Relaxed), UNTRANSLATED.load(Relaxed)]
}

/// The diagnostics report's line.
#[cfg(feature = "diagnostics")]
pub(crate) fn report() {
    let [replaced, refused, untranslated] = counts();
    let without_translation = WITHOUT.load(Relaxed);
    tracing::debug!(
        replaced,
        without_translation,
        refused,
        untranslated,
        "shader replacements since the start: programs replaced, of which without a translation (an interface \
         from the layout), files refused (when the folder was read or at the program's first use), files for \
         programs that do not translate"
    );
}

#[cfg(test)]
mod tests {
    use super::{File, ReplacementHash, Replacements, SHADOW, key, retired};
    use std::sync::OnceLock;

    #[test]
    fn facial_rig_requires_wave64_on_wine_and_the_portable_heap_layout() {
        use super::face_rig_supported;
        assert!(face_rig_supported(true, true, 64, 999_999, 606_783));
        for (amd, wine, wave, null, heap_view) in [
            (false, true, 64, 999_999, 606_783),
            (true, false, 64, 999_999, 606_783),
            (true, true, 32, 999_999, 606_783),
            (true, true, 0, 999_999, 606_783),
            (true, true, 64, 0, 1),
            (true, true, 64, 2_097_151, 1_703_935),
            (true, true, 64, 999_999, 606_782),
        ] {
            assert!(!face_rig_supported(amd, wine, wave, null, heap_view));
        }
    }

    fn packaged_dir() -> std::path::PathBuf {
        std::env::var_os("LARP_SHADER_REPLACE").map(std::path::PathBuf::from).unwrap_or_else(|| {
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/vodka-win64/shader-replace")
        })
    }

    // #1107: verify the actual DXIL and its fixed bindings even on a
    // build machine where the Radeon/Wine replacement stays inactive.
    #[test]
    #[ignore = "requires the unpacked release or LARP_SHADER_REPLACE"]
    fn packaged_facial_rig_uses_only_user_data_and_the_table_srv() {
        let replacements = super::read(&packaged_dir(), true).expect("read packaged shader replacements");
        let file = replacements.files.get(&super::FACE_RIG).expect("packaged CS_FormulaOperation");
        let mut bindings: Vec<_> = file.bindings
            .iter()
            .map(|b| (b.kind, b.space, b.lower, b.upper, b.structure()))
            .collect();
        bindings.sort_unstable();
        let tables = u32::from(super::SLOT_TABLES);
        assert_eq!(
            bindings,
            [
                (2, super::USER_DATA_SPACE, 0, 0, false),
                (4, super::ROOT_CBV_SPACE, tables, tables, false),
            ]
        );
        assert!(file.views.is_empty() && !file.heap && file.interface.is_none());
    }

    // Packaging checks file names and digests. Also run both actual files
    // through the runtime parser and selector for the system in #894.
    #[test]
    #[ignore = "requires the unpacked Windows release from scripts/build-release.ps1"]
    fn packaged_shadow_variant_for_blackwell_616_92() {
        let dir = packaged_dir();
        let replacements = super::read(&dir, true).expect("read packaged shader replacements");
        let selected = |revision| {
            let umd = (32u64 << 48) | (16u64 << 16) | revision;
            crate::vendor::HostPolicy::defaults(
                crate::vendor::Vendor::Nvidia, 0, "NVIDIA GeForce RTX 5060 Ti", false, || Some(umd),
            ).shadow_od
        };
        let name = "191ecaed66eea3b1.compute.dxil";
        let guarded = replacements.active(SHADOW, selected(1692));
        let normal = replacements.active(SHADOW, selected(2147)).expect("load standard shader");
        assert_eq!(normal.path, dir.join(name));
        // Pin both DXC 1.8.2502.11 release fixtures independently of the
        // selection logic. A stale allowlist must fail the structured case.
        match normal.bytes.len() {
            40_636 => {
                assert_eq!(normal.bytes[4..20], 0x81e6d9bcb4e0885803ea1292e87484a3u128.to_be_bytes());
                assert_eq!(guarded.expect("structured shader").path, normal.path);
                assert_eq!(replacements.identity(selected(1692)), replacements.identity(selected(2147)));
                assert!(replacements.shadow_od.get().is_none());
            }
            173_416 => {
                assert_eq!(normal.bytes[4..20], 0xdb878502998aab18dab0af2f90bd33b4u128.to_be_bytes());
                // v0.6.3 shipped the flat shader without a sidecar. Exercise
                // both that layout and the later guarded package.
                let sidecar = dir.join("nvidia-od").join(name);
                if sidecar.try_exists().unwrap() {
                    let guarded = guarded.expect("load distinct legacy sidecar");
                    assert_eq!(guarded.path, sidecar);
                    assert_eq!(guarded.bytes.len(), 513_544);
                    assert_eq!(guarded.bytes[4..20], 0xbf21455fd9183d724ac2c858e484a221u128.to_be_bytes());
                } else {
                    assert!(guarded.is_none());
                }
                assert_ne!(replacements.identity(selected(1692)), replacements.identity(selected(2147)));
                check_rejected_shadow_variants(&normal.bytes, name);
            }
            size => panic!("unexpected shadow fixture ({size} bytes), verify compiler version"),
        }
    }

    fn check_rejected_shadow_variants(legacy: &[u8], name: &str) {
        let dir = std::env::temp_dir().join(format!("larp-shadow-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("nvidia-od")).unwrap();
        std::fs::write(dir.join(name), legacy).unwrap();
        let mut skipped = None;
        for bytes in [None, Some(legacy), Some(&b"not DXIL"[..])] {
            if let Some(data) = bytes {
                std::fs::write(dir.join("nvidia-od").join(name), data).unwrap();
            }
            let files = super::read(&dir, true).unwrap();
            assert!(files.active(SHADOW, true).is_none());
            assert_eq!(files.active(SHADOW, false).unwrap().bytes, legacy);
            let identity = files.identity(true);
            assert_ne!(identity, files.identity(false));
            assert_eq!(*skipped.get_or_insert(identity), identity);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn test_file(byte: u8) -> File {
        File {
            path: std::env::temp_dir()
                .join(format!("missing-shadow-{}", std::process::id()))
                .join("191ecaed66eea3b1.compute.dxil"),
            bytes: vec![byte],
            digest_set: false,
            bindings: vec![],
            views: vec![],
            heap: false,
            cbvs: Vec::new(),
            srvs: Vec::new(),
            srv_shift_dword: None,
            tsrvs: Vec::new(),
            tsrv_shift_dword: None,
            tuavs: Vec::new(),
            interface: None,
        }
    }

    #[test]
    fn promoted_table_dimensions_must_match_psv_even_for_typed_views() {
        let mut file = test_file(1);
        let binding = |kind, dimension| super::Binding {
            kind, space: larp_shader::emit::PROMOTED_TABLE_SRV_SPACE,
            lower: 0, upper: 0, resource_kind: Some(dimension),
        };
        file.bindings = vec![binding(3, 10), binding(6, 2)];
        file.tsrvs.push((0, 0, 0, 2));
        file.tuavs.push((0, 0, 0, 0x82));
        assert_eq!(file.missing_promotion().unwrap().kind, 3);
        file.tsrvs[0].3 = 0x8a;
        assert!(file.missing_promotion().is_none());
        file.bindings[0] = binding(3, 2);
        assert_eq!(file.missing_promotion().unwrap().kind, 3);
        file.tsrvs[0].3 = 2;
        file.tuavs[0].3 = 7;
        assert_eq!(file.missing_promotion().unwrap().kind, 6);
        file.tuavs[0].3 = 2;
        file.bindings[0] = binding(4, 11);
        assert!(file.missing_promotion().is_some());
        file.tsrvs[0].3 = 11;
        assert!(file.missing_promotion().is_none());
    }

    #[test]
    fn raw_srv_bias_fields_cannot_overlap_or_name_different_dwords() {
        let mut file = test_file(1);
        file.srvs.push((128, 0, 0, 16));
        file.srv_shift_dword = Some(7);
        file.tsrvs.push((15, 0, 1, 11));
        assert!(file.validate_shifts().unwrap_err().contains("same shift bits"));
        file.tsrvs[0].0 = 14;
        assert!(file.validate_shifts().is_ok());
        file.srvs[0].0 = 129;
        assert!(file.validate_shifts().is_err());
        file.tsrvs[0].3 = 2;
        assert!(file.validate_shifts().is_ok());
        file.tsrv_shift_dword = Some(6);
        assert!(file.validate_shifts().unwrap_err().contains("disagree"));
        file.tsrv_shift_dword = Some(7);
        assert!(file.validate_shifts().is_ok());
        file.srvs.clear();
        file.srv_shift_dword = None;
        file.tsrvs[0].3 = 11;
        assert!(file.validate_shifts().is_ok());
        file.tsrv_shift_dword = None;
        assert!(file.validate_shifts().is_err());
    }

    #[test]
    fn bundled_contract_detects_wrong_guest_entries_even_with_the_right_shape() {
        for &(stem, [cbvs, srvs, tsrvs, tuavs]) in super::PROMOTIONS {
            let mut file = test_file(1);
            file.path = format!("{stem}.dxil").into();
            assert!(file.validate_contract().is_err());
            file.cbvs = super::cbvs_of(cbvs).unwrap();
            let (shift, roots) = super::srvs_of(srvs).unwrap();
            file.srv_shift_dword = Some(shift);
            file.srvs = roots;
            (file.tsrv_shift_dword, file.tsrvs) = super::tsrvs_of(tsrvs).unwrap();
            file.tuavs = super::tuavs_of(tuavs).unwrap();
            assert!(file.validate_contract().is_ok());
            file.tsrvs[0].2 += 1;
            assert!(file.validate_contract().is_err());
            assert!(file.validate_sidecars(false).is_ok());
        }
    }

    #[test]
    fn bundled_sidecars_must_match_in_both_directions() {
        let mut file = test_file(1);
        file.cbvs.push((128, 0, 0));
        assert!(file.validate_sidecars(true).is_err());
        assert!(file.validate_sidecars(false).is_ok());
        file.cbvs.clear();
        file.bindings.push(super::Binding {
            kind: 4, space: super::ROOT_CBV_SPACE, lower: 248, upper: 248,
            resource_kind: Some(super::KIND_STRUCTURE),
        });
        assert!(file.validate_sidecars(true).is_err());
        file.views.push(super::View { k: 0, slot: 1, dword: 8, positions: false });
        assert!(file.validate_sidecars(true).is_ok());
        file.views[0].k = 1;
        assert!(file.validate_sidecars(true).is_err());
    }

    #[test]
    fn shadow_lookup_and_manifest_use_only_the_selected_variant() {
        let file = test_file;
        let pixel = (SHADOW.0, "pixel");
        let other = (ReplacementHash(42), "compute");
        let folder = |base, od: Option<u8>| Replacements {
            files: [(SHADOW, file(base)), (pixel, file(3)), (other, file(4))].into(),
            shadow_od: od.map_or_else(OnceLock::new, |byte| OnceLock::from(Some(file(byte)))),
        };
        let mut portable = folder(1, None);
        let without_face = portable.identity(false);
        portable.files.insert(super::FACE_RIG, file(9));
        assert_eq!(
            portable.identity(false) != without_face,
            portable.active(super::FACE_RIG, false).is_some()
        );
        let mut structured = folder(1, None);
        let base = structured.files.get_mut(&SHADOW).unwrap();
        base.bytes.resize(40_636, 0);
        base.bytes[4..20].copy_from_slice(&0x81e6d9bcb4e0885803ea1292e87484a3u128.to_be_bytes());
        assert!(std::ptr::eq(
            structured.active(SHADOW, true).unwrap(),
            structured.active(SHADOW, false).unwrap()
        ));
        assert_eq!(structured.identity(true), structured.identity(false));
        assert!(structured.shadow_od.get().is_none());
        structured.files.get_mut(&SHADOW).unwrap().bytes[4] ^= 1;
        assert!(structured.active(SHADOW, true).is_none());
        assert_ne!(structured.identity(true), structured.identity(false));

        let ready = folder(1, Some(2));
        let missing = folder(1, None);
        assert_eq!(ready.active(SHADOW, false).unwrap().bytes, [1]);
        assert_eq!(ready.active(SHADOW, true).unwrap().bytes, [2]);
        assert_eq!(ready.active(pixel, true).unwrap().bytes, [3]);
        assert_eq!(ready.active(other, true).unwrap().bytes, [4]);
        assert_eq!(missing.active(SHADOW, false).unwrap().bytes, [1]);
        assert_eq!(ready.identity(false), missing.identity(false));
        assert!(missing.shadow_od.get().is_none());
        assert!(missing.active(SHADOW, true).is_none());
        assert!(matches!(missing.shadow_od.get(), Some(None)));
        assert_ne!(ready.identity(true), ready.identity(false));
        assert_ne!(ready.identity(true), missing.identity(true));
        assert_ne!(missing.identity(true), missing.identity(false));
        assert_eq!(ready.identity(true), folder(5, Some(2)).identity(true));
        assert_ne!(ready.identity(true), folder(1, Some(5)).identity(true));
    }

    #[test]
    fn retired_replacements_match_whole_names_only() {
        assert!(retired("adc5c689b0552cc2.mesh.dxil"));
        assert!(retired("b7a81f5b96f4ca93.mesh.views"));
        assert!(retired("6697dff15287e544.compute.dxil"));
        assert!(!retired("6697dff15287e544.pixel.dxil"));
        assert!(!retired("adc5c689b0552cc2.meshx.dxil"));
        assert!(!retired("adc5c689b0552cc2.pixel.dxil"));
        assert!(!retired("0000caed66eea3b1.compute.dxil"));
    }

    #[test]
    fn replacement_hash_preserves_the_filename_format() {
        let (hash, stage, _) = key("0000caed66eea3b1.compute.dxil", ".dxil").unwrap();
        assert_eq!(hash, ReplacementHash(0x0000_caed_66ee_a3b1));
        assert_eq!(hash.to_string(), "0000caed66eea3b1");
        assert_eq!(stage, "compute");
        for invalid in ["0000CAED66EEA3B1", "0000caed66eea3", "0000caed66eea3bZ"] {
            assert!(ReplacementHash::parse(invalid).is_none());
        }
    }

    #[test]
    fn a_tuavs_sidecar_declares_table_uavs() {
        let text = "# outputs\n0 1 16 tex2d\n1 1 17 tex2du # packed\n\n2 0 3 tex3d\n3 1 20 tex2darray\n";
        assert_eq!(super::tuavs_of(text), Ok(vec![(0, 1, 16, 2), (1, 1, 17, 0x82), (2, 0, 3, 4), (3, 1, 20, 7)]));
        for bad in [
            "",
            "# nothing\n",
            "0 1 16",
            "0 1 16 raw",
            "0 1 16 texcube",
            "0 1 16 buf",
            "256 1 16 tex2d",
            "0 1 16 tex2d\n0 1 17 tex2d",
            "u0 1 16 tex2d",
        ] {
            assert!(super::tuavs_of(bad).is_err(), "{bad:?}");
        }
        let lines = |n: u32| (0..n).map(|k| format!("{k} 1 {k} tex2d\n")).collect::<String>();
        assert_eq!(super::tuavs_of(&lines(16)).map(|v| v.len()), Ok(16));
        assert!(super::tuavs_of(&lines(17)).is_err());
    }

    #[test]
    fn a_typed_uav_binds_only_at_a_declared_table_uav() {
        use larp_shader::emit::{HostShader, PROMOTED_TABLE_SRV_SPACE};
        let host = HostShader {
            stage: larp_shader::HwStage::Cs,
            dxil: Vec::new(),
            user_data: Vec::new(),
            samplers: Vec::new(),
            static_samplers: Vec::new(),
            root_cbvs: Vec::new(),
            root_srvs: Vec::new(),
            root_uavs: vec![5],
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
            half_accesses: 0,
            lds_meetings: [0; 2],
            constant_reads: Vec::new(),
            slot_views: Vec::new(),
            promoted_cbvs: Vec::new(),
            promoted_srvs: Vec::new(),
            promoted_table_srvs: vec![(0, 0, 3, 2)],
            promoted_bundle: 0,
            promoted_samplers: Vec::new(),
            promoted_table_uavs: vec![(0, 1, 16, 2), (2, 1, 18, 2)],
            raw_uav_shift_base: 0,
            packed_shifts: false,
        };
        let binding = |kind, space| super::Binding { kind, space, lower: 0, upper: 0, resource_kind: Some(2) };
        let typed_uav = binding(6, PROMOTED_TABLE_SRV_SPACE);
        assert!(super::declared(&host, &typed_uav, 0));
        assert!(super::declared(&host, &typed_uav, 2));
        assert!(!super::declared(&host, &typed_uav, 1));
        assert!(!super::declared(&host, &binding(6, super::ROOT_CBV_SPACE), 0));
        assert!(!super::declared(&host, &binding(7, PROMOTED_TABLE_SRV_SPACE), 0));
        assert!(super::declared(&host, &binding(3, PROMOTED_TABLE_SRV_SPACE), 0));
        assert!(!super::declared(&host, &binding(3, PROMOTED_TABLE_SRV_SPACE), 2));
        for kind in [3, 6] {
            let wrong = super::Binding { resource_kind: Some(10), ..binding(kind, PROMOTED_TABLE_SRV_SPACE) };
            assert!(!super::declared(&host, &wrong, 0));
        }
    }

    #[test]
    fn promoted_replacements_bypass_cleanly_when_disabled_and_repo_sidecars_parse() {
        let promoted_key = (ReplacementHash(0x2dc3_64df_5d32_78b8), "compute");
        let plain_key = (ReplacementHash(0x1111_2222_3333_4444), "compute");
        let make_file = |name: &str, cbvs: Vec<(u8, u8, u32)>, tuavs: Vec<(u8, u8, u32, u8)>| super::File {
            path: std::path::PathBuf::from(name),
            bytes: vec![1],
            digest_set: false,
            bindings: Vec::new(),
            views: Vec::new(),
            interface: None,
            heap: false,
            cbvs,
            srvs: Vec::new(),
            srv_shift_dword: None,
            tsrvs: Vec::new(),
            tsrv_shift_dword: None,
            tuavs,
        };
        let mut promoted_file = make_file("2dc364df5d3278b8.compute.dxil", vec![(128, 0, 0)], Vec::new());
        let plain_file = make_file("1111222233334444.compute.dxil", Vec::new(), Vec::new());
        let tuav_file = make_file("2dc364df5d3278b8.compute.dxil", Vec::new(), vec![(0, 1, 16, 2)]);
        // A nonempty sidecar covering only the first register is still incomplete.
        promoted_file.bindings.push(super::Binding { kind: 2, space: 1, lower: 128, upper: 129, resource_kind: None });
        assert!(promoted_file.missing_promotion().is_some());
        promoted_file.cbvs.push((129, 0, 1));
        assert!(promoted_file.missing_promotion().is_none());
        assert!(promoted_file.uses_promoted_bindings());
        assert!(!plain_file.uses_promoted_bindings());
        assert!(tuav_file.uses_promoted_bindings());

        let folder = Replacements {
            files: std::collections::HashMap::from([(promoted_key, promoted_file), (plain_key, plain_file)]),
            shadow_od: OnceLock::new(),
        };
        // With promotions disabled on this thread, the promoted replacement is cleanly
        // bypassed (`None`, zero refusals) while non-promoted replacements stay active.
        larp_shader::emit::with_promote_cbvs_disabled(|| {
            assert!(folder.active(promoted_key, false).is_none());
            assert!(folder.active(plain_key, false).is_some());
        });
        // With promotions enabled (unless `LARP_PROMOTE_BINDINGS=0` in process env), active matches flag.
        assert_eq!(
            folder.active(promoted_key, false).is_some(),
            larp_shader::emit::promote_bindings_enabled()
        );

        // Validate all 16 sidecar files for the 4 promoted replacements in `shaders/replace/`.
        let replace_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shaders/replace");
        for hash in ["2dc364df5d3278b8", "34fb51b8a0312e82", "940c2635dc1312f4", "f0c91b4d2578f5bf"] {
            let cbvs = super::read_cbvs(&replace_dir.join(format!("{hash}.compute.cbvs")))
                .unwrap_or_else(|e| panic!("{hash}.cbvs: {e}"));
            let (_, srvs) = super::read_srvs(&replace_dir.join(format!("{hash}.compute.srvs")))
                .unwrap_or_else(|e| panic!("{hash}.srvs: {e}"));
            let (_, tsrvs) = super::read_tsrvs(&replace_dir.join(format!("{hash}.compute.tsrvs")))
                .unwrap_or_else(|e| panic!("{hash}.tsrvs: {e}"));
            let tuavs = super::read_tuavs(&replace_dir.join(format!("{hash}.compute.tuavs")))
                .unwrap_or_else(|e| panic!("{hash}.tuavs: {e}"));
            assert!(!cbvs.is_empty() && !srvs.is_empty() && !tsrvs.is_empty() && !tuavs.is_empty());
        }
    }
}
