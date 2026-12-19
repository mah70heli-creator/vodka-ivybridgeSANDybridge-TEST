//! Process-wide translation inputs. Per-call strips and promotion scopes
//! remain in the program key. Manifest framework adapted from ka1qux / Clancy.
use super::*;
use std::ffi::OsString;
use std::sync::{
    OnceLock, RwLock,
    atomic::{AtomicU64, Ordering},
};
#[path = "../../translation_format.rs"]
pub mod translation_format;
pub use translation_format::*;

pub const SOURCES_DIGEST: &str = env!("LARP_SHADER_SOURCES_DIGEST");
pub fn release_build() -> bool {
    env!("LARP_SHADER_RELEASE") == "1" && !cfg!(debug_assertions)
}
pub fn program_id(container: &[u8]) -> u64 {
    short(blake3::hash(container).as_bytes())
}
pub fn manifest() -> Option<&'static Manifest> {
    static TABLE: OnceLock<Option<Manifest>> = OnceLock::new();
    TABLE
        .get_or_init(|| {
            Manifest::parse(
                include_str!(concat!(env!("OUT_DIR"), "/translation-manifest.txt")),
                include_bytes!(concat!(env!("OUT_DIR"), "/translation-digests.bin")),
                include_bytes!(concat!(env!("OUT_DIR"), "/translation-ids.bin")),
            )
            .ok()
        })
        .as_ref()
}

pub const LATER_SWITCHES: &[&str] = &[
    "LARP_HOST_FLOAT",
    "LARP_AMD_FAST_FP",
    "LARP_KILLS_GO_ON",
    "LARP_SHADER_PROFILES",
    "LARP_CUBE_ARRAYS",
    "LARP_LOCAL_WAVE_BODY",
    "LARP_ROUNDED_POINT_SAMPLES",
    "LARP_SUBMERGED_VOLUME_COLUMNS",
    "LARP_SUN_TILE_PACK",
    "LARP_WATER_TAPS",
];
pub const EMULATION: &[&str] = &[
    "LARP_VIEW_LIMIT",
    "LARP_HOST_MAX_WAVE",
    "LARP_HOST_NVIDIA",
    "LARP_UNCAPPED_VIEWS",
    "LARP_WARP",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TranslatorFacts {
    pub wine: bool,
    pub join_edges: bool,
    pub loop_exit: bool,
    pub uniform_first_lane: bool,
    pub kill_exclusions: &'static [u64],
    pub promoted_cbv_shift: bool,
}
static FACTS: RwLock<TranslatorFacts> = RwLock::new(TranslatorFacts {
    wine: false,
    join_edges: false,
    loop_exit: false,
    uniform_first_lane: false,
    kill_exclusions: &[],
    promoted_cbv_shift: false,
});
static SETTINGS_GEN: AtomicU64 = AtomicU64::new(0);
pub(super) fn settings_changed() {
    SETTINGS_GEN.fetch_add(1, Ordering::Release);
}
pub fn settings_generation() -> u64 {
    SETTINGS_GEN.load(Ordering::Acquire)
}
pub fn set_translator_facts(facts: TranslatorFacts) {
    *FACTS.write().unwrap() = facts;
    settings_changed();
}
pub(super) fn translator_facts() -> TranslatorFacts {
    *FACTS.read().unwrap()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveSettings {
    pub diagnostics: bool,
    pub max_wave: u32,
    pub wave32: bool,
    pub amd: bool,
    pub rdna2: bool,
    pub rx9000: bool,
    pub nvidia: bool,
    pub float_bits: u32,
    pub view_heap: u32,
    pub view_title: u32,
    pub facts: TranslatorFacts,
    pub loop_limit: u32,
    pub loop_report: bool,
    pub shader_opt: u32,
    pub plain_ints: bool,
    pub classifier_uint: bool,
    pub coherent_views: bool,
    pub bvh_fences: bool,
    pub heap_first_lane: bool,
    pub promote_bindings: bool,
    pub root_budget_guard: bool,
    pub no_live_quads: bool,
    pub kills: Option<String>,
    pub switches: Vec<(&'static str, Option<OsString>)>,
    pub later: Vec<(&'static str, OsString)>,
    pub profile_file: Option<[u8; 32]>,
}

pub fn effective_settings() -> EffectiveSettings {
    loop {
        let generation = settings_generation();
        let max_wave = host_max_wave();
        let s = EffectiveSettings {
            diagnostics: cfg!(feature = "diagnostics"),
            max_wave,
            wave32: max_wave == 32,
            amd: host_is_amd(),
            rdna2: host_is_rdna2(),
            rx9000: host_rx_9000(),
            nvidia: host_nvidia(),
            float_bits: host_float_bits(),
            view_heap: view_heap_limit(),
            view_title: view_title_limit(),
            facts: *FACTS.read().unwrap(),
            loop_limit: loop_limit(),
            loop_report: loop_report(),
            shader_opt: shader_opt(),
            plain_ints: lower::plain_ints_enabled(),
            classifier_uint: classifier_uint(),
            coherent_views: coherent_views_enabled(),
            bvh_fences: bvh_fences_enabled(),
            heap_first_lane: heap_first_lane_enabled(),
            promote_bindings: lower::global_promote_bindings_enabled(),
            root_budget_guard: root_budget_guard(),
            no_live_quads: no_live_quads(),
            kills: kills_go_on_key(),
            switches: crate::SWITCHES
                .iter()
                .map(|&name| (name, std::env::var_os(name)))
                .collect(),
            later: LATER_SWITCHES
                .iter()
                .filter_map(|&name| std::env::var_os(name).map(|v| (name, v)))
                .collect(),
            profile_file: by_hash::profile_file_digest(),
        };
        if generation == settings_generation() {
            return s;
        }
    }
}

fn bytes(out: &mut Vec<u8>, v: &[u8]) {
    out.extend((v.len() as u64).to_le_bytes());
    out.extend(v);
}
impl EffectiveSettings {
    pub fn custom(&self) -> bool {
        self.switches.iter().any(|(_, v)| v.is_some())
            || !self.later.is_empty()
            || self.profile_file.is_some()
            || EMULATION.iter().any(|name| std::env::var_os(name).is_some())
    }
    pub fn encode(&self) -> Vec<u8> {
        let Self {
            diagnostics,
            max_wave,
            wave32,
            amd,
            rdna2,
            rx9000,
            nvidia,
            float_bits,
            view_heap,
            view_title,
            facts,
            loop_limit,
            loop_report,
            shader_opt,
            plain_ints,
            classifier_uint,
            coherent_views,
            bvh_fences,
            heap_first_lane,
            promote_bindings,
            root_budget_guard,
            no_live_quads,
            kills,
            switches,
            later,
            profile_file,
        } = self;
        let TranslatorFacts {
            wine,
            join_edges,
            loop_exit,
            uniform_first_lane,
            kill_exclusions,
            promoted_cbv_shift,
        } = facts;
        let mut out = 1u32.to_le_bytes().to_vec();
        out.push(u8::from(*diagnostics));
        out.extend(max_wave.to_le_bytes());
        out.extend([wave32, amd, rdna2, rx9000, nvidia].map(|v| u8::from(*v)));
        for n in [float_bits, view_heap, view_title] {
            out.extend(n.to_le_bytes())
        }
        out.extend([wine, join_edges, loop_exit, uniform_first_lane].map(|v| u8::from(*v)));
        let mut exclusions = kill_exclusions.to_vec();
        exclusions.sort_unstable();
        exclusions.dedup();
        out.extend((exclusions.len() as u64).to_le_bytes());
        for id in exclusions {
            out.extend(id.to_le_bytes())
        }
        out.push(u8::from(*promoted_cbv_shift));
        out.extend(loop_limit.to_le_bytes());
        out.push(u8::from(*loop_report));
        out.extend(shader_opt.to_le_bytes());
        out.extend(
            [
                plain_ints,
                classifier_uint,
                coherent_views,
                bvh_fences,
                heap_first_lane,
                promote_bindings,
                root_budget_guard,
                no_live_quads,
            ]
            .map(|v| u8::from(*v)),
        );
        out.push(u8::from(kills.is_some()));
        if let Some(v) = kills {
            bytes(&mut out, v.as_bytes())
        }
        out.extend((switches.len() as u64).to_le_bytes());
        for (name, value) in switches {
            bytes(&mut out, name.as_bytes());
            out.push(u8::from(value.is_some()));
            if let Some(v) = value {
                bytes(&mut out, v.as_encoded_bytes())
            }
        }
        out.extend((later.len() as u64).to_le_bytes());
        for (name, v) in later {
            bytes(&mut out, name.as_bytes());
            bytes(&mut out, v.as_encoded_bytes())
        }
        out.push(u8::from(profile_file.is_some()));
        if let Some(hash) = profile_file {
            out.extend(hash)
        }
        out
    }
    pub fn text(&self) -> String {
        format!("settings=1 data={}", hex(&self.encode()))
    }
}
pub fn settings_hash(s: &EffectiveSettings) -> [u8; 32] {
    hash_text(&s.text())
}
pub fn signature_of(s: &EffectiveSettings) -> [u8; 16] {
    settings_hash(s)[..16].try_into().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forced_wave_and_lean_scopes_never_enter_the_snapshot() {
        let before = effective_settings();
        lower::with_forced_wave32(|| {
            assert!(host_uses_wave32());
            assert_eq!(effective_settings(), before);
            assert_eq!(with_promote_cbvs_disabled(effective_settings), before);
        });
        assert_eq!(host_uses_wave32(), before.wave32);
        assert_eq!(effective_settings(), before);
    }
}
