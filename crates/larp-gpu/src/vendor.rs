//! Host adapter policy. Only the selected adapter publishes translator settings.
//! Candidate selection, the guest DXGI shim and offline translation are distinct.
use std::env::VarError;
use std::sync::{LazyLock, OnceLock};

use larp_shader::emit;

pub(crate) const AMD: u32 = 0x1002;
pub(crate) const NVIDIA: u32 = 0x10de;
const INTEL: u32 = 0x8086;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Vendor {
    Nvidia,
    Amd,
    Intel,
    Other(u32),
}

impl From<u32> for Vendor {
    fn from(id: u32) -> Self {
        match id {
            NVIDIA => Self::Nvidia,
            AMD => Self::Amd,
            INTEL => Self::Intel,
            other => Self::Other(other),
        }
    }
}

impl Vendor {
    fn id(self) -> u32 {
        match self {
            Self::Nvidia => NVIDIA,
            Self::Amd => AMD,
            Self::Intel => INTEL,
            Self::Other(id) => id,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GpuFamily {
    Rdna2,
    Rdna3,
    Rdna4,
    NvidiaBlackwell,
    Other,
}

impl GpuFamily {
    fn detect(vendor: Vendor, device: u32, name: &str) -> Self {
        match vendor {
            Vendor::Amd => match device {
                // Only the reported Navi 31-33 IDs are known safe for glass.
                // The RX 7600M XT (73F0) sits inside an older Navi range.
                0x744C | 0x747E | 0x73F0 | 0x7480 | 0x7483 | 0x7499 | 0x749F => Self::Rdna3,
                0x7550 | 0x7590 => Self::Rdna4,
                id if emit::rdna2_device(id) => Self::Rdna2,
                _ => Self::Other,
            },
            Vendor::Nvidia if blackwell(name) => Self::NvidiaBlackwell,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TranslatorPolicy {
    pub wine: bool,
    pub join_edges: bool,
    pub loop_exit: bool,
    pub uniform_first_lane: bool,
    pub kill_exclusions: &'static [u64],
    pub promoted_cbv_shift: bool,
}

impl TranslatorPolicy {
    fn resolve(
        wine: bool,
        native_amd: bool,
        family: GpuFamily,
        read: impl Fn(&str) -> Result<String, VarError>,
    ) -> Self {
        let enabled = |name| read(name).is_ok_and(|v| v.trim() == "1");
        Self {
            wine,
            // VGLALALA, vodka-rdna #164. Keep Wine on the original CFG.
            join_edges: match read("LARP_JOIN_EDGES").as_deref().map(str::trim) {
                Ok("1") => true,
                Ok("0") => false,
                _ => native_amd,
            },
            loop_exit: enabled("LARP_LOOP_EXIT"),
            uniform_first_lane: enabled("LARP_UNIFORM_FIRST_LANE"),
            // #1928 and VGLALALA's vodka-rdna #87: native glass only.
            kill_exclusions: if native_amd && family != GpuFamily::Rdna2 {
                &[0xc5d4_ff74_b695_d1f2]
            } else {
                &[]
            },
            promoted_cbv_shift: read("LARP_PROMOTED_CBV_SHIFT")
                .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TranslationProfile {
    Nvidia,
    Amd,
    AmdRdna2,
    AmdRdna4,
    AmdWine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranslationFixture {
    pub vendor_id: u32,
    pub device_id: u32,
    pub wine: bool,
    pub max_wave: u32,
    pub null_slot: u32,
}

impl TranslationProfile {
    pub const ALL: [Self; 5] = [Self::Nvidia, Self::Amd, Self::AmdRdna2, Self::AmdRdna4, Self::AmdWine];

    pub fn name(self) -> &'static str {
        emit::key::PROFILES[self as usize]
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == name)
    }

    pub fn fixture(self) -> TranslationFixture {
        let (vendor_id, device_id, max_wave) = match self {
            Self::Nvidia => (NVIDIA, 0x2484, 32),
            Self::Amd | Self::AmdWine => (AMD, 0x744c, 64),
            Self::AmdRdna2 => (AMD, 0x73df, 64),
            Self::AmdRdna4 => (AMD, 0x7550, 64),
        };
        TranslationFixture {
            vendor_id,
            device_id,
            wine: self == Self::AmdWine,
            max_wave,
            null_slot: 999_999,
        }
    }
}

pub(crate) struct HostPolicy {
    pub translator: TranslatorPolicy,
    pub translation_supported: bool,
    pub vendor: Vendor,
    pub device_id: u32,
    pub family: GpuFamily,
    // Queried only for the native Blackwell shadow workaround.
    pub driver_version: Option<u64>,
    pub shadow_od: bool,
    pub journal_startup_psos: bool,
    pub static_sampler_order_nvidia: bool,
    pub adaptive_driver_cache: bool,
    pub skip_amd_glass_prepass: bool,
    glass_setting: &'static str,
    pub compiler_guard: bool,
    pub pipeline_worker_cap: Option<usize>,
    pub probe_large_heap: bool,
    pub radeon_descriptor_holds: bool,
    pub cbv_stride_word: bool,
    pub tiles_after_copies: bool,
    pub tiled_alias_allowed: bool,
    pub whole_buffers: bool,
    pub limit_pager_budget: bool,
    pub drop_unbuilt_rt: bool,
    pub keep_blas_compaction: bool,
    pub compact_prebuilt_rt: bool,
    pub keep_updatable_rt_whole: bool,
    pub order_rt_position_copies: bool,
    // Snapshot for reporting. The translator owns this switch and its override.
    pub bvh_fences: bool,
}

impl HostPolicy {
    fn detect(
        vendor: Vendor,
        device_id: u32,
        name: &str,
        wine: bool,
        umd: impl FnOnce() -> Option<u64>,
        read: impl Fn(&str) -> Result<String, VarError>,
    ) -> Self {
        let family = GpuFamily::detect(vendor, device_id, name);
        let amd = vendor == Vendor::Amd;
        let native_nvidia = vendor == Vendor::Nvidia && !wine;
        let nvidia_wine = vendor == Vendor::Nvidia && wine;
        let driver_version = if !wine && family == GpuFamily::NvidiaBlackwell {
            umd()
        } else {
            None
        };
        // VGLALALA #1161, vodka-rdna #27 and v1.3.0 (#41, #47). The breakable-glass
        // prepass can hang or crash amdxc64 on RDNA 2 and 4. Resolve the override
        // once for both offline preparation and live creation, even with cached blobs.
        let (glass, glass_setting) = if amd {
            glass_override(read("LARP_AMD_GLASS_PREPASS"))
        } else {
            (None, "n/a")
        };
        let setting = |key: &str| read(key).ok();
        // Native AMD remains opt-in. Pool layout also checks both hardware tiers.
        let tiled_alias_allowed = match setting("LARP_ALIAS_TILED").as_deref().map(str::trim) {
            Some("0") => false,
            Some("1") => !wine,
            _ => !amd && !wine,
        };
        Self {
            translator: TranslatorPolicy::resolve(wine, amd && !wine, family, &read),
            translation_supported: match vendor {
                Vendor::Nvidia => name.split_ascii_whitespace().any(|s| s.eq_ignore_ascii_case("RTX")),
                Vendor::Amd => matches!(family, GpuFamily::Rdna2 | GpuFamily::Rdna3 | GpuFamily::Rdna4),
                _ => false,
            },
            vendor,
            device_id,
            family,
            driver_version,
            shadow_od: affected_shadow_driver(driver_version),
            journal_startup_psos: amd && wine,
            static_sampler_order_nvidia: native_nvidia,
            adaptive_driver_cache: native_nvidia,
            skip_amd_glass_prepass: amd && !glass.unwrap_or(family == GpuFamily::Rdna3),
            glass_setting,
            compiler_guard: cfg!(all(windows, target_env = "msvc", target_arch = "x86_64"))
                && compiler_guard(amd, wine, setting("LARP_COMPILER_GUARD").as_deref()),
            pipeline_worker_cap: amd.then_some(8),
            probe_large_heap: probe_large_heap(wine, amd, setting("LARP_UNCAPPED_VIEWS").as_deref()),
            radeon_descriptor_holds: amd,
            cbv_stride_word: amd,
            tiles_after_copies: new_tiles_after_copies(amd, setting("LARP_TILES_AFTER_COPIES").as_deref()),
            tiled_alias_allowed,
            whole_buffers: setting("LARP_WINE_NO_SPARSE").map_or(nvidia_wine, |v| v.trim() != "0"),
            limit_pager_budget: nvidia_wine,
            drop_unbuilt_rt: drop_unbuilt_for(amd, setting("LARP_DROP_UNBUILT_RT").as_deref()),
            keep_blas_compaction: amd,
            // Restrict the default to native NVIDIA. Clancy reported device
            // loss on the RX 9000 series during prebuilt copies.
            compact_prebuilt_rt: match setting("LARP_RT_COMPACT_PREBUILT").as_deref().map(str::trim) {
                Some("0") => false,
                Some("1") => true,
                _ => native_nvidia,
            },
            keep_updatable_rt_whole: nvidia_wine,
            order_rt_position_copies: nvidia_wine,
            bvh_fences: amd,
        }
    }

    pub(crate) fn defaults(
        vendor: Vendor,
        device: u32,
        name: &str,
        wine: bool,
        umd: impl FnOnce() -> Option<u64>,
    ) -> Self {
        Self::detect(vendor, device, name, wine, umd, |_| Err(VarError::NotPresent))
    }

    pub(crate) fn skip_glass(&self, hash: &str) -> bool {
        self.skip_amd_glass_prepass && hash.eq_ignore_ascii_case("cad3ecfdcdcf2a7d")
    }

    /// Adapted from @lysergia25's larpcity/larp #6204 and @dekrom's #4021.
    /// On NVIDIA under vkd3d-proton, refitting a compacted structure can fault
    /// the GPU (Xid 13/109). The size answer and the copy must agree.
    pub(crate) fn keep_whole(&self, updatable: bool) -> bool {
        self.keep_updatable_rt_whole && updatable
    }

    pub(crate) fn order_position_copies(&self, copied: bool) -> bool {
        self.order_rt_position_copies && copied
    }

    fn log(&self) {
        let quirks = [
            (self.shadow_od, "shadow-od"),
            (self.journal_startup_psos, "journal-startup-psos"),
            (self.static_sampler_order_nvidia, "sampler-order"),
            (self.adaptive_driver_cache, "adaptive-cache"),
            (self.skip_amd_glass_prepass, "skip-glass"),
            (self.compiler_guard, "compiler-guard"),
            (!self.probe_large_heap, "portable-heap"),
            (self.radeon_descriptor_holds, "descriptor-holds"),
            (self.cbv_stride_word, "cbv-stride"),
            (self.tiles_after_copies, "tiles-after-copies"),
            (self.tiled_alias_allowed, "tiled-alias-allowed"),
            (self.whole_buffers, "whole-buffers"),
            (self.limit_pager_budget, "pager-cap"),
            (self.drop_unbuilt_rt, "drop-unbuilt-rt"),
            (self.keep_blas_compaction, "blas-compaction"),
            (self.compact_prebuilt_rt, "compact-prebuilt-rt"),
            (self.keep_updatable_rt_whole, "whole-updatable-rt"),
            (self.order_rt_position_copies, "order-position-copies"),
            (self.bvh_fences, "bvh-fences"),
            (emit::heap_first_lane_enabled(), "heap-first-lane"),
            (emit::coherent_views_enabled(), "coherent-views"),
            (emit::no_live_quads(), "no-live-quads"),
            (emit::classifier_uint(), "classifier-uint"),
        ];
        let driver = self.driver_version.map(|v| {
            format!(
                "{}.{}.{}.{}",
                v >> 48,
                (v >> 32) & 0xffff,
                (v >> 16) & 0xffff,
                v & 0xffff
            )
        });
        let active: Vec<_> = quirks.into_iter().filter_map(|(on, name)| on.then_some(name)).collect();
        tracing::info!(
            vendor = ?self.vendor, family = ?self.family,
            vendor_id = format_args!("{:#06x}", self.vendor.id()),
            device = format_args!("{:#06x}", self.device_id),
            driver = driver.as_deref(), quirks = %active.join(","),
            worker_cap = self.pipeline_worker_cap, LARP_AMD_GLASS_PREPASS = self.glass_setting,
            kills_go_on = emit::kills_go_on_key().as_deref().unwrap_or("off"),
            shader_opt = emit::shader_opt(), float_bits = emit::host_float_bits(),
            "host device: vendor policy"
        );
    }
}

/// Formats a DXGI UMD driver version and, for NVIDIA adapters, its five-digit
/// consumer release suffix matching the launcher's diagnostics formatter.
pub(crate) fn driver_labels(vendor: u32, version: Option<u64>) -> (String, Option<String>) {
    let Some(v) = version.filter(|&v| v != 0) else { return ("unknown".into(), None) };
    let [a, b, c, d] = [48, 32, 16, 0].map(|shift| (v >> shift) & 0xffffu64);
    let release = (Vendor::from(vendor) == Vendor::Nvidia && a != 0 && c % 10 != 0 && d <= 9999).then(|| {
        let digits = c % 10 * 10000 + d;
        format!("{}.{:02}", digits / 100, digits % 100)
    });
    (format!("{a}.{b}.{c}.{d}"), release)
}

static HOST: OnceLock<HostPolicy> = OnceLock::new();
static STAND_IN: OnceLock<TranslationProfile> = OnceLock::new();
static PUBLICATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn selected() -> bool {
    HOST.get().is_some()
}

/// Whether the VRAM estimator should apply the non-tiled/uncompacted pool delta.
pub(crate) fn vram_model_uncompacted_pool(arch: &str, observed_vendor: Option<u32>) -> bool {
    arch.starts_with("rdna") || observed_vendor == Some(AMD)
}

fn publish_translator_facts(policy: &HostPolicy, wave: Option<u32>, null_slot: Option<u32>) {
    emit::set_host_nvidia(policy.vendor == Vendor::Nvidia);
    emit::set_host_amd(policy.vendor == Vendor::Amd);
    emit::set_host_rdna2(policy.family == GpuFamily::Rdna2);
    let rx_9000 = emit::set_host_rx_9000(policy.vendor.id(), policy.device_id);
    debug_assert_eq!(rx_9000, policy.family == GpuFamily::Rdna4);
    if let Some(max) = wave {
        emit::set_host_max_wave(max);
    }
    let TranslatorPolicy {
        wine,
        join_edges,
        loop_exit,
        uniform_first_lane,
        kill_exclusions,
        promoted_cbv_shift,
    } = policy.translator;
    emit::set_translator_facts(emit::TranslatorFacts {
        wine,
        join_edges,
        loop_exit,
        uniform_first_lane,
        kill_exclusions,
        promoted_cbv_shift,
    });
    if let Some(slot) = null_slot {
        crate::descriptor::translate_as_host(slot);
    }
}

/// Device-free measurement only. Each fixture owns a fresh process.
pub fn stand_in_for(profile: TranslationProfile) -> Result<(), &'static str> {
    let _guard = PUBLICATION.lock().unwrap();
    if selected() || crate::shader_cache::offline_warp() || std::env::var_os("LARP_WARP").is_some() {
        return Err("a hardware or software adapter was already requested");
    }
    STAND_IN
        .set(profile)
        .map_err(|_| "a translation fixture is already active")?;
    let f = profile.fixture();
    let policy = HostPolicy::detect(
        Vendor::from(f.vendor_id),
        f.device_id,
        "",
        f.wine,
        || None,
        |k| std::env::var(k),
    );
    publish_translator_facts(&policy, Some(f.max_wave), Some(f.null_slot));
    Ok(())
}

/// Pre-device probes and offline WARP must not initialize or lock in a real host.
pub(crate) fn policy() -> &'static HostPolicy {
    /// Offline/pre-init fallback only. Assume native execution (wine = false)
    /// and ignore environment overrides until the host is initialized.
    static UNSELECTED: LazyLock<HostPolicy> =
        LazyLock::new(|| HostPolicy::defaults(Vendor::Other(0), 0, "", false, || None));
    HOST.get().unwrap_or_else(|| &UNSELECTED)
}

/// For wording only: the host device is on an NVIDIA GPU.
pub(crate) fn nvidia() -> bool {
    policy().vendor == Vendor::Nvidia
}

/// For wording only: the host device is on an RTX 50 GPU, which has every
/// DLSS frame generation rate natively.
pub(crate) fn blackwell_gpu() -> bool {
    policy().family == GpuFamily::NvidiaBlackwell
}

/// Before any worker, heap probe or cache key (vodka-rdna 830c64b, 48f5910).
pub(crate) fn init(
    vendor_id: u32,
    device_id: u32,
    name: &str,
    wave: Option<u32>,
    umd: impl FnOnce() -> Option<u64>,
) -> &'static HostPolicy {
    let _guard = PUBLICATION.lock().unwrap();
    assert!(STAND_IN.get().is_none(), "measurement fixtures cannot select a device");
    HOST.get_or_init(|| {
        let vendor = Vendor::from(vendor_id);
        let mut policy = HostPolicy::detect(vendor, device_id, name, crate::host::on_wine(), umd, |key| {
            std::env::var(key)
        });
        publish_translator_facts(&policy, wave, None);
        policy.bvh_fences = emit::bvh_fences_enabled();
        policy.log();
        if let Ok(value) = std::env::var("LARP_ALIAS_TILED") {
            tracing::info!(LARP_ALIAS_TILED = %value.trim(), allowed = policy.tiled_alias_allowed,
                "alias pool: tiled layout policy before heap and tiled resource tier checks");
        }
        policy
    })
}

// Adapted from VGLALALA/vodka-rdna b6572d08, via iceboerg00/larp-amd
// be97eb5 (GPL-3.0). Keep the extra ordering opt-in on other adapters.
fn new_tiles_after_copies(amd: bool, setting: Option<&str>) -> bool {
    match setting.map(str::trim) {
        Some("0") => false,
        Some("1") => true,
        _ => amd,
    }
}

// vkd3d can accept a larger heap even though replacement shaders still
// require the portable layout (PR #204).
fn probe_large_heap(wine: bool, amd: bool, uncapped: Option<&str>) -> bool {
    !wine && (!amd || uncapped.is_some_and(|v| v.trim() == "1"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewAge {
    Unwatched,
    /// Explicitly disabling LARP_VIEW_AGE counts young views without holding slots.
    Counted,
    /// Prepare views ahead of time and hold slots until older submissions finish.
    Held,
}

fn recording_switch(name: &str, value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "0" | "off" | "false" | "no" => Some(false),
        "1" | "on" | "true" | "yes" => Some(true),
        "" => None,
        word => {
            tracing::warn!(name, value = word, "unknown switch word, using the platform default");
            None
        }
    }
}

fn view_age_mode_of(value: Option<&str>, wine: bool) -> ViewAge {
    match recording_switch("LARP_VIEW_AGE", value) {
        Some(false) => ViewAge::Counted,
        Some(true) => ViewAge::Held,
        None if wine => ViewAge::Held,
        None => ViewAge::Unwatched,
    }
}

// Recording must neither initiate a Wine probe nor cache a pre-device fallback.
pub(crate) fn view_age_mode() -> ViewAge {
    static MODE: OnceLock<ViewAge> = OnceLock::new();
    if let Some(mode) = MODE.get() {
        return *mode;
    }
    let Some(wine) = crate::host::cached_wine() else { return ViewAge::Unwatched };
    *MODE.get_or_init(|| view_age_mode_of(std::env::var("LARP_VIEW_AGE").ok().as_deref(), wine))
}

fn rtas_copy_barrier_for(wine: bool, value: Option<&str>) -> bool {
    recording_switch("LARP_RTAS_COPY_BARRIER", value).unwrap_or(wine)
}

pub(crate) fn rtas_copy_barrier() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    let Some(wine) = crate::host::cached_wine() else { return false };
    *ENABLED.get_or_init(|| rtas_copy_barrier_for(wine, std::env::var("LARP_RTAS_COPY_BARRIER").ok().as_deref()))
}

fn compiler_guard(amd: bool, wine: bool, value: Option<&str>) -> bool {
    amd && !wine && !value.is_some_and(|v| ["0", "off", "false"].iter().any(|s| v.trim().eq_ignore_ascii_case(s)))
}

fn drop_unbuilt_for(amd: bool, asked: Option<&str>) -> bool {
    match asked.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        Some("1" | "on" | "true") => true,
        Some("0" | "off" | "false") => false,
        _ => amd,
    }
}

fn glass_override(value: Result<String, std::env::VarError>) -> (Option<bool>, &'static str) {
    match value.as_deref().map(str::trim) {
        Ok("1") => (Some(true), "1"),
        Ok("0") => (Some(false), "0"),
        Err(std::env::VarError::NotPresent) => (None, "absent"),
        _ => (None, "invalid"),
    }
}

fn blackwell(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    let mut words = name.split_ascii_whitespace();
    words.clone().any(|word| word == "BLACKWELL")
        || (!words.clone().any(|word| matches!(word, "ADA" | "QUADRO"))
            && words.any(|word| word == "RTX")
            && words.next().is_some_and(|model| {
                let digits = model
                    .strip_suffix("TI")
                    .or_else(|| model.strip_suffix('D'))
                    .unwrap_or(model);
                matches!(digits.as_bytes(), [b'5', b'0', b'1'..=b'9', b'0'..=b'9'])
            }))
}

fn affected_shadow_driver(umd: Option<u64>) -> bool {
    // DXGI 32.0.16.1692 corresponds to NVIDIA 616.92.
    umd.is_some_and(|version| {
        let build = ((version >> 16) & 0xffff) as u32;
        let revision = (version & 0xffff) as u32;
        revision < 10_000 && (61600..62100).contains(&((build % 10) * 10_000 + revision))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_mappings_default_to_copy_ordering_only_on_amd() {
        for setting in [None, Some(""), Some("unknown")] {
            assert!(new_tiles_after_copies(true, setting));
            assert!(!new_tiles_after_copies(false, setting));
        }
    }

    #[test]
    fn new_mappings_allow_explicit_copy_ordering_overrides() {
        for amd in [false, true] {
            assert!(!new_tiles_after_copies(amd, Some(" 0 ")));
            assert!(new_tiles_after_copies(amd, Some(" 1 ")));
        }
    }

    #[test]
    fn unbuilt_rt_guard_defaults_to_radeon_only() {
        assert!(drop_unbuilt_for(true, None));
        assert!(!drop_unbuilt_for(false, None));
        assert!(!drop_unbuilt_for(true, Some(" OFF ")));
        assert!(drop_unbuilt_for(false, Some("1")));
        assert!(!drop_unbuilt_for(false, Some("invalid")));
    }

    #[test]
    fn recording_switches_default_to_wine_and_accept_overrides_on_both_platforms() {
        for wine in [false, true] {
            for value in [None, Some(""), Some("unknown")] {
                assert_eq!(rtas_copy_barrier_for(wine, value), wine);
                assert_eq!(view_age_mode_of(value, wine), if wine { ViewAge::Held } else { ViewAge::Unwatched });
            }
            for off in ["0", "off", "false", "no", " OFF ", "0 "] {
                assert!(!rtas_copy_barrier_for(wine, Some(off)));
                assert_eq!(view_age_mode_of(Some(off), wine), ViewAge::Counted);
            }
            for on in ["1", "on", "true", "yes", " Yes ", " on"] {
                assert!(rtas_copy_barrier_for(wine, Some(on)));
                assert_eq!(view_age_mode_of(Some(on), wine), ViewAge::Held);
            }
        }
    }

    #[test]
    fn portable_layout_on_wine_and_radeon() {
        assert!(probe_large_heap(false, false, None));
        assert!(!probe_large_heap(false, true, None));
        assert!(probe_large_heap(false, true, Some("1")));
        assert!(!probe_large_heap(true, false, None));
        assert!(!probe_large_heap(true, true, Some("1")));
    }

    #[test]
    fn compiler_guard_only_on_native_amd_unless_disabled() {
        for value in [None, Some("1"), Some(" ON "), Some("true"), Some("unknown")] {
            assert!(compiler_guard(true, false, value));
            assert!(!compiler_guard(false, false, value));
            assert!(!compiler_guard(true, true, value));
        }
        for value in ["0", " Off ", "FALSE"] {
            assert!(!compiler_guard(true, false, Some(value)));
        }
    }

    #[test]
    fn shadow_guard_requires_native_blackwell_and_an_affected_driver() {
        fn needs_shadow_od(vendor: u32, wine: bool, name: &str, umd: impl FnOnce() -> Option<u64>) -> bool {
            HostPolicy::defaults(Vendor::from(vendor), 0, name, wine, umd).shadow_od
        }
        let name = "NVIDIA GeForce RTX 5070 Ti";
        let umd = |revision: u64| (32u64 << 48) | (16u64 << 16) | revision;
        for (revision, expected) in [(1599, false), (1600, true), (1692, true), (2099, true), (2100, false)] {
            assert_eq!(needs_shadow_od(0x10de, false, name, || Some(umd(revision))), expected);
        }
        assert!(!needs_shadow_od(0x10de, false, name, || None));
        assert!(!needs_shadow_od(0x10de, false, name, || Some((15 << 16) | 9144)));
        assert!(!needs_shadow_od(0x10de, true, name, || panic!("Wine")));
        assert!(!needs_shadow_od(0x1002, false, name, || panic!("AMD")));
        for other in [
            "RTX 4090",
            "Quadro RTX 5000",
            "RTX 5000 Ada Generation",
            "RTX 500",
            "RTX 50000",
        ] {
            assert!(!needs_shadow_od(0x10de, false, other, || panic!("{other}")));
        }
        for model in [
            "RTX 5060 Ti",
            "RTX 5070TI",
            "RTX 5090 Laptop GPU",
            "RTX PRO 6000 Blackwell",
        ] {
            assert!(needs_shadow_od(0x10de, false, model, || Some(umd(1692))));
        }
    }

    #[test]
    fn glass_prepass_defaults_to_known_rdna3_devices() {
        for id in [0x744C, 0x747E, 0x73F0, 0x7480, 0x7483, 0x7499, 0x749F] {
            assert!(!defaults(AMD, id, false).skip_amd_glass_prepass, "{id:#06x}");
        }
        // Navi 21-24 were previously enabled. The compiler can hang during preparation.
        for id in [0x73A5, 0x73AF, 0x73BF, 0x73DF, 0x73EF, 0x73FF, 0x7424, 0x743F] {
            assert!(defaults(AMD, id, false).skip_glass("cad3ecfdcdcf2a7d"), "{id:#06x}");
        }
        // Unset, APU, RDNA 1, USB, Instinct, unknown, RX 9070 and RX 9060.
        for id in [0, 0x164E, 0x731F, 0x73A4, 0x7408, 0x74A1, 0x74FF, 0x7550, 0x7590] {
            assert!(defaults(AMD, id, false).skip_amd_glass_prepass, "{id:#06x}");
        }
    }

    #[test]
    fn glass_prepass_overrides_only_affect_the_amd_glass_shader() {
        let glass = "CAD3ECFDCDCF2A7D";
        for (device, default_skip) in [(0x73df, true), (0x73f0, false), (0x7550, true)] {
            for (value, label, skip) in [
                (Err(std::env::VarError::NotPresent), "absent", default_skip),
                (
                    Err(std::env::VarError::NotUnicode("bad".into())),
                    "invalid",
                    default_skip,
                ),
                (Ok("".into()), "invalid", default_skip),
                (Ok("true".into()), "invalid", default_skip),
                (Ok(" 0 ".into()), "0", true),
                (Ok(" 1 ".into()), "1", false),
            ] {
                assert_eq!(glass_override(value.clone()).1, label);
                let p = HostPolicy::detect(
                    Vendor::Amd,
                    device,
                    "",
                    false,
                    || None,
                    |key| {
                        if key == "LARP_AMD_GLASS_PREPASS" {
                            value.clone()
                        } else {
                            Err(VarError::NotPresent)
                        }
                    },
                );
                assert!(!defaults(NVIDIA, device, false).skip_glass(glass));
                assert!(!p.skip_glass("cad3ecfdcdcf2a7e"));
                assert_eq!(p.skip_glass(glass), skip);
                assert_eq!(p.skip_glass("cad3ecfdcdcf2a7d"), skip);
            }
        }
    }

    fn defaults(vendor: u32, id: u32, wine: bool) -> HostPolicy {
        HostPolicy::defaults(Vendor::from(vendor), id, "", wine, || None)
    }

    #[test]
    fn adapter_classification_is_vendor_scoped() {
        use GpuFamily::*;
        for (pci, device, name, vendor, family) in [
            (AMD, 0x73df, "RX 6700 XT", Vendor::Amd, Rdna2),
            (AMD, 0x73f0, "RX 7600M XT", Vendor::Amd, Rdna3),
            (AMD, 0x744c, "RX 7900 XT", Vendor::Amd, Rdna3),
            (AMD, 0x7550, "RX 9070 XT", Vendor::Amd, Rdna4),
            (AMD, 0x7590, "RX 9060 XT", Vendor::Amd, Rdna4),
            (AMD, 0xffff, "Blackwell", Vendor::Amd, Other),
            (NVIDIA, 0x7550, "RTX 4090", Vendor::Nvidia, Other),
            (NVIDIA, 0x73df, "GeForce RTX 5080", Vendor::Nvidia, NvidiaBlackwell),
            (0x8086, 0x73f0, "Intel Arc", Vendor::Intel, Other),
            (0x1414, 0x8c, "WARP", Vendor::Other(0x1414), Other),
        ] {
            let p = HostPolicy::defaults(Vendor::from(pci), device, name, false, || None);
            assert_eq!((p.vendor, p.device_id, p.family), (vendor, device, family));
            assert_eq!(p.vendor.id(), pci);
        }
        for id in 0..=0xffff {
            let family = GpuFamily::detect(Vendor::Amd, id, "");
            assert_eq!(family == Rdna2, emit::rdna2_device(id), "{id:#06x}");
            assert_eq!(family == Rdna4, matches!(id, 0x7550 | 0x7590), "{id:#06x}");
        }
    }

    #[test]
    fn startup_journal_follows_the_selected_adapter() {
        for pci in [AMD, NVIDIA, 0x8086, 0x1234] {
            for wine in [false, true] {
                let p = defaults(pci, 0, wine);
                assert_eq!(p.journal_startup_psos, pci == AMD && wine);
            }
        }
    }

    #[test]
    fn compaction_default_follows_the_vendor_policy_and_the_variable() {
        for (pci, id) in [
            (NVIDIA, 0x2684), (AMD, 0x73df), (AMD, 0x744c), (AMD, 0x7550),
            (AMD, 0xffff), (0x8086, 0x7550), (0x1234, 0),
        ] {
            for wine in [false, true] {
                let default = pci == NVIDIA && !wine;
                assert_eq!(defaults(pci, id, wine).compact_prebuilt_rt, default);
                for (value, expected) in [(" 1 ", true), ("0", false), ("unknown", default)] {
                    let p = HostPolicy::detect(Vendor::from(pci), id, "", wine, || None, |key| {
                        (key == "LARP_RT_COMPACT_PREBUILT").then(|| value.to_owned()).ok_or(VarError::NotPresent)
                    });
                    assert_eq!(p.compact_prebuilt_rt, expected);
                }
            }
        }
    }

    #[test]
    fn tiled_alias_requires_explicit_native_radeon_opt_in() {
        for (pci, id) in [(AMD, 0x73df), (NVIDIA, 0x2684)] {
            for wine in [false, true] {
                let default = pci == NVIDIA && !wine;
                assert_eq!(defaults(pci, id, wine).tiled_alias_allowed, default);
                for (value, expected) in [(" 1 ", !wine), ("0", false), ("unknown", default)] {
                    let p = HostPolicy::detect(Vendor::from(pci), id, "", wine, || None, |key| {
                        (key == "LARP_ALIAS_TILED").then(|| value.to_owned()).ok_or(VarError::NotPresent)
                    });
                    assert_eq!(p.tiled_alias_allowed, expected);
                }
            }
        }
    }

    #[test]
    fn vendor_defaults_preserve_native_and_wine_paths() {
        for (pci, id, amd, nv, skip) in [
            (AMD, 0x73df, true, false, true),
            (AMD, 0x744c, true, false, false),
            (AMD, 0x7550, true, false, true),
            (AMD, 0x7590, true, false, true),
            (AMD, 0xffff, true, false, true),
            (NVIDIA, 0x2684, false, true, false),
            (0x8086, 0x7550, false, false, false),
            (0x1234, 0x73df, false, false, false),
        ] {
            for wine in [false, true] {
                let p = defaults(pci, id, wine);
                assert_eq!(p.skip_amd_glass_prepass, skip);
                assert_eq!(p.pipeline_worker_cap, amd.then_some(8));
                assert_eq!(
                    p.compiler_guard,
                    amd && !wine && cfg!(all(windows, target_env = "msvc", target_arch = "x86_64"))
                );
                assert_eq!(p.probe_large_heap, !wine && !amd);
                assert_eq!(p.tiled_alias_allowed, !wine && !amd);
                assert_eq!(p.static_sampler_order_nvidia, nv && !wine);
                assert_eq!(p.adaptive_driver_cache, nv && !wine);
                assert!(!p.shadow_od);
                for flag in [
                    p.bvh_fences,
                    p.radeon_descriptor_holds,
                    p.cbv_stride_word,
                    p.drop_unbuilt_rt,
                    p.keep_blas_compaction,
                    p.tiles_after_copies,
                ] {
                    assert_eq!(flag, amd);
                }
                for flag in [
                    p.limit_pager_budget,
                    p.whole_buffers,
                    p.keep_updatable_rt_whole,
                    p.order_rt_position_copies,
                ] {
                    assert_eq!(flag, nv && wine);
                }
            }
        }
    }

    #[test]
    fn overrides_keep_their_individual_parsing_rules() {
        let p = HostPolicy::detect(
            Vendor::Amd,
            0x7550,
            "",
            false,
            || None,
            |key| {
                Ok(match key {
                    "LARP_TILES_AFTER_COPIES" => "off",
                    "LARP_DROP_UNBUILT_RT" => "off",
                    "LARP_COMPILER_GUARD" => "FALSE",
                    "LARP_WINE_NO_SPARSE" => "false",
                    "LARP_UNCAPPED_VIEWS" => " 1 ",
                    _ => "",
                }
                .to_owned())
            },
        );
        assert!(p.tiles_after_copies && p.whole_buffers && p.probe_large_heap);
        assert!(!p.drop_unbuilt_rt && !p.compiler_guard);
        let nv = HostPolicy::detect(
            Vendor::Nvidia,
            0,
            "",
            true,
            || None,
            |key| {
                assert_ne!(key, "LARP_AMD_GLASS_PREPASS");
                Ok(" 0 ".to_owned())
            },
        );
        assert!(!nv.whole_buffers && nv.limit_pager_budget);
    }

    #[test]
    fn selection_publishes_once_even_after_an_early_probe() {
        // Isolate process-global translator settings from other library tests.
        const CHILD: &str = "TEST_VENDOR_POLICY_CHILD";
        let Ok(index) = std::env::var(CHILD) else {
            for i in 0..4 {
                let result = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "vendor::tests::selection_publishes_once_even_after_an_early_probe",
                    ])
                    .env(CHILD, i.to_string())
                    .env("LARP_BVH_FENCES", "0")
                    .output()
                    .unwrap();
                let stdout = String::from_utf8_lossy(&result.stdout);
                assert!(
                    result.status.success() && stdout.contains("1 passed"),
                    "child {i}: {stdout}\n{}",
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            return;
        };
        let (vendor, device) =
            [(AMD, 0x73df), (AMD, 0x7550), (NVIDIA, 0x2684), (0x8086, 0x7550)][index.parse::<usize>().unwrap()];
        assert_eq!(policy().vendor, Vendor::Other(0));
        assert!(!policy().journal_startup_psos);
        let selected = init(vendor, device, "", Some(32), || None);
        assert!(std::ptr::eq(selected, policy()));
        assert!(std::ptr::eq(selected, init(0, 0, "", Some(64), || panic!())));
        assert_eq!(selected.vendor, Vendor::from(vendor));
        assert_eq!(selected.journal_startup_psos, vendor == AMD && crate::host::on_wine());
        assert_eq!(emit::host_nvidia(), vendor == NVIDIA);
        assert_eq!(emit::host_is_amd(), vendor == AMD);
        assert_eq!(emit::host_is_rdna2(), selected.family == GpuFamily::Rdna2);
        assert_eq!(emit::host_max_wave(), 32);
        assert!(!selected.bvh_fences);
    }

    #[test]
    fn translator_switches_are_strict() {
        for value in ["0", " Off ", "false", "NO", "", "bad"] {
            let facts = TranslatorPolicy::resolve(true, false, GpuFamily::Other, |_| Ok(value.into()));
            assert!(!facts.join_edges && !facts.loop_exit && !facts.uniform_first_lane);
            assert!(!facts.promoted_cbv_shift && facts.kill_exclusions.is_empty() && facts.wine);
        }
        for value in ["1", " On ", "true", "YES"] {
            let facts = TranslatorPolicy::resolve(false, false, GpuFamily::Other, |_| Ok(value.into()));
            assert!(facts.promoted_cbv_shift);
            assert_eq!(facts.join_edges, value == "1");
        }
        assert_eq!(GpuFamily::detect(Vendor::Amd, 0x73f0, ""), GpuFamily::Rdna3);
        assert_eq!(
            TranslationProfile::ALL.map(TranslationProfile::name),
            emit::key::PROFILES
        );
        assert!(TranslationProfile::parse("unknown").is_none());
    }

    #[test]
    fn join_edges_overrides_do_not_enable_loop_experiments() {
        for (vendor, wine) in [(Vendor::Amd, false), (Vendor::Amd, true), (Vendor::Nvidia, false)] {
            for setting in [" 0 ", "1", "bad"] {
                let facts = HostPolicy::detect(vendor, 0x744c, "", wine, || None, |name| {
                    if name == "LARP_JOIN_EDGES" { Ok(setting.into()) } else { Err(VarError::NotPresent) }
                }).translator;
                assert_eq!(facts.join_edges, setting == "1" || (setting == "bad" && vendor == Vendor::Amd && !wine));
                assert!(!facts.loop_exit && !facts.uniform_first_lane);
            }
        }
    }

    #[test]
    fn tool_and_runtime_publish_same_settings() {
        const CHILD: &str = "TEST_TRANSLATION_FIXTURE";
        if let Ok(name) = std::env::var(CHILD) {
            let profile = TranslationProfile::parse(&name).unwrap();
            let fixture = profile.fixture();
            let early = emit::effective_settings();
            assert!(!selected());
            stand_in_for(profile).unwrap();
            assert!(stand_in_for(profile).is_err());
            assert!(!selected());
            let simulated = emit::effective_settings();
            assert_ne!(simulated, early);
            assert_eq!((simulated.view_heap, simulated.view_title), (999_999, 606_782));
            assert_eq!(simulated.facts.wine, fixture.wine);
            use TranslationProfile::*;
            assert_eq!(simulated.facts.join_edges, matches!(profile, Amd | AmdRdna2 | AmdRdna4));
            assert!(!simulated.facts.loop_exit && !simulated.facts.uniform_first_lane);
            let excluded: &[u64] = if matches!(profile, Amd | AmdRdna4) { &[0xc5d4_ff74_b695_d1f2] } else { &[] };
            assert_eq!(simulated.facts.kill_exclusions, excluded);
            assert_eq!(simulated.kills.as_deref(), match profile {
                Amd | AmdRdna4 => Some("all-but:c5d4ff74b695d1f2"),
                AmdWine => Some("all"),
                Nvidia | AmdRdna2 => None,
            });
            assert_eq!(simulated.max_wave, fixture.max_wave);
            assert_eq!(simulated.rdna2, profile == TranslationProfile::AmdRdna2);
            assert_eq!(simulated.rx9000, profile == TranslationProfile::AmdRdna4);
            let defaults = HostPolicy::defaults(
                Vendor::from(fixture.vendor_id),
                fixture.device_id,
                "",
                fixture.wine,
                || None,
            );
            publish_translator_facts(&defaults, Some(0), Some(2_097_151));
            let alternate = emit::effective_settings();
            assert_eq!((alternate.view_title, alternate.max_wave), (1_703_934, 0));
            publish_translator_facts(&defaults, Some(fixture.max_wave), None);
            crate::descriptor::translate_as_host(fixture.null_slot);
            assert_eq!(simulated, emit::effective_settings());
            return;
        }
        for profile in TranslationProfile::ALL {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            for name in larp_shader::SWITCHES
                .iter()
                .chain(emit::key::LATER_SWITCHES)
                .chain(emit::key::EMULATION)
            {
                cmd.env_remove(name);
            }
            let result = cmd
                .args(["--exact", "vendor::tests::tool_and_runtime_publish_same_settings"])
                .env(CHILD, profile.name())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(result.status.success() && stdout.contains("1 passed"), "{stdout}");
        }
    }

    // Preserve line numbers, quoted strings and code following nested comments.
    fn without_comments(source: &str) -> String {
        let mut bytes = source.as_bytes().to_vec();
        let (mut i, mut depth, mut string) = (0, 0, false);
        while i < bytes.len() {
            if string {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    string = false;
                }
            } else if bytes[i..].starts_with(b"/*") {
                depth += 1;
                bytes[i..i + 2].fill(b' ');
                i += 2;
                continue;
            } else if depth > 0 {
                if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    bytes[i..i + 2].fill(b' ');
                    i += 2;
                    continue;
                }
                if bytes[i] != b'\n' {
                    bytes[i] = b' ';
                }
            } else if bytes[i..].starts_with(b"//") {
                while i < bytes.len() && bytes[i] != b'\n' {
                    bytes[i] = b' ';
                    i += 1;
                }
                continue;
            } else if bytes[i] == b'"' && !bytes[i..].starts_with(b"\"'") {
                string = true;
            }
            i += 1;
        }
        String::from_utf8(bytes).unwrap()
    }

    // Skip indented test bodies, resuming at the next item even when a test
    // appears in the middle of a production module.
    fn production_lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
        let mut test_attr = false;
        let mut test_indent = None;
        source.lines().enumerate().filter_map(move |(i, line)| {
            let code = line.trim_end();
            let trimmed = code.trim_start();
            let indent = code.len() - trimmed.len();
            if trimmed.is_empty() || test_indent.is_some_and(|start| indent > start) {
                return None;
            }
            test_indent = None;
            if trimmed.starts_with("#[") {
                test_attr |= matches!(trimmed, "#[test]" | "#[cfg(test)]");
            } else if std::mem::take(&mut test_attr) {
                if trimmed.ends_with('{') {
                    test_indent = Some(indent);
                }
                return None;
            }
            Some((i + 1, trimmed))
        })
    }

    fn policy_violation<'a>(
        file: &str,
        source: &'a str,
        exceptions: &mut Vec<(&str, &str)>,
    ) -> Option<(usize, &'a str)> {
        let mut previous = "";
        let mut quoted = false;
        for (number, line) in production_lines(source) {
            if let Some(index) = exceptions.iter().position(|&pair| pair == (file, line)) {
                exceptions.swap_remove(index);
                previous = "";
                continue;
            }
            // Match identifiers across whitespace and line breaks, including
            // unqualified imports of the translator's host selectors.
            for word in line
                .split_inclusive('"')
                .filter(|s| {
                    let include = !quoted || s.contains("wine_get_version");
                    if s.ends_with('"') {
                        quoted = !quoted;
                    }
                    include
                })
                .flat_map(|s| s.split(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
                .filter(|s| !s.is_empty())
            {
                let value = word.split(['u', 'i']).next().unwrap().replace('_', "");
                let number_id = if let Some(hex) = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")) {
                    u32::from_str_radix(hex, 16)
                } else {
                    value.parse::<u32>()
                };
                let forbidden = matches!(
                    word,
                    "host_amd"
                        | "host_is_amd"
                        | "host_nvidia"
                        | "host_rdna2"
                        | "host_is_rdna2"
                        | "rdna2_device"
                        | "rx_9000_device"
                        | "host_rx_9000"
                        | "set_translator_facts"
                        | "set_view_heap_limit"
                        | "set_view_title_limit"
                        | "on_wine"
                        | "cached_wine"
                        | "wine_get_version"
                        | "GpuFamily"
                        | "amd_switch"
                        | "HOST_IS_AMD"
                        | "HOST_NVIDIA"
                        | "HOST_RDNA2"
                        | "RX_9000"
                        | "kills_go_on_default_for"
                        | "driver_labels"
                        | "TranslatorPolicy"
                        | "publish_translator_facts"
                        | "Rdna2"
                        | "Rdna3"
                        | "Rdna4"
                        | "NvidiaBlackwell"
                        | "Amd"
                        | "Nvidia"
                        | "Intel"
                        | "AMD"
                        | "NVIDIA"
                        | "INTEL"
                ) || word.starts_with("set_host_")
                    || matches!(
                        (previous, word),
                        ("HostPolicy", "detect" | "defaults") | ("policy", "family" | "translator")
                    )
                    || matches!(number_id, Ok(AMD | NVIDIA | INTEL | 0x73f0 | 0x7550 | 0x7590));
                if forbidden {
                    return Some((number, word));
                }
                previous = word;
            }
        }
        None
    }

    #[test]
    fn policy_lint_rejects_direct_vendor_checks() {
        for source in [
            "4318u32",
            "4_098",
            "32_902",
            "use crate::vendor::{self, AMD as X};",
            "use crate::vendor::Vendor::{Other, Nvidia as Card};",
            "use crate::vendor::GpuFamily as Family;",
            "set_translator_facts(facts)",
            "host::on_wine()",
            "host::cached_wine()",
            "policy().translator.join_edges",
            "0x10de",
            "0X10DE",
            "0x10_Deu32",
            "0x1002",
            "0X1002",
            "0x8086",
            "0X8086",
            "emit::rdna2_device(id)",
            "crate::vendor::AMD",
            "crate::vendor::NVIDIA",
            "crate::vendor::INTEL",
            "Vendor::Amd",
            "Vendor::Nvidia",
            "Vendor::Intel",
            "crate::vendor::Vendor::\n    Amd",
        ] {
            assert!(policy_violation("other.rs", source, &mut vec![]).is_some(), "{source}");
        }
        let source = "#[test]\nfn check() {\n    let _ = Vendor::Intel;\n}\n0x10020\nVendor::Amd";
        assert_eq!(policy_violation("other.rs", source, &mut vec![]), Some((6, "Amd")));
        let mut exceptions = vec![("dxgi.rs", "vendor: crate::vendor::AMD,")];
        let duplicate = "vendor: crate::vendor::AMD,\nvendor: crate::vendor::AMD,";
        assert_eq!(
            policy_violation("dxgi.rs", duplicate, &mut exceptions),
            Some((2, "AMD"))
        );
    }

    #[test]
    fn only_vendor_module_selects_host_policy() {
        use std::{fs, path::Path};
        // Each exact exception can occur only once.
        let mut exceptions = vec![
            // Exact existing selector reads and publication sites.
            ("host.rs", "crate::vendor::driver_labels(vendor, version)"),
            ("aftermath.rs", "if crate::host::on_wine() {"),
            (
                "allocators.rs",
                "let after = retirement_limit(asked.as_deref(), crate::host::on_wine());",
            ),
            (
                "descriptor/host.rs",
                "larp_shader::emit::set_view_heap_limit(views - 1);",
            ),
            ("descriptor/host.rs", "larp_shader::emit::set_view_title_limit(end);"),
            ("descriptor.rs", "larp_shader::emit::set_view_heap_limit(null_slot);"),
            (
                "descriptor.rs",
                "larp_shader::emit::set_view_title_limit(host::title_end(null_slot.saturating_add(1)));",
            ),
            (
                "dlss/nr/runtime.rs",
                "let card = card(Vendor::from(desc.VendorId), crate::host::on_wine(), &model)",
            ),
            ("drivercache.rs", "if crate::host::on_wine() {"),
            (
                "host.rs",
                "fn driver_labels(vendor: u32, version: Option<u64>) -> (String, Option<String>) {",
            ),
            ("host.rs", "let (umd, driver_source) = if on_wine() {"),
            (
                "host.rs",
                "let (driver_umd, release) = driver_labels(desc.VendorId, umd);",
            ),
            ("host.rs", "rdna2 = policy.family == crate::vendor::GpuFamily::Rdna2,"),
            ("host.rs", "&& !on_wine()"),
            ("host.rs", "pub(crate) fn cached_wine() -> Option<bool> {"),
            ("host.rs", "pub(crate) fn on_wine() -> bool {"),
            (
                "host.rs",
                "!ntdll.is_null() && GetProcAddress(ntdll, c\"wine_get_version\".as_ptr().cast()).is_some()",
            ),
            ("host.rs", "let wine = on_wine();"),
            ("host.rs", "let wine = on_wine();"),
            ("nvprofile.rs", "if crate::host::on_wine() {"),
            ("pipeline/blobs.rs", "if !crate::host::on_wine() {"),
            (
                "pipeline/blobs.rs",
                "if DIR.get().is_none() || !crate::host::on_wine() {",
            ),
            (
                "pipeline/make.rs",
                "fn parse_preload_no_depth_mode(val: Option<&str>, on_wine: bool) -> PreloadNoDepthMode {",
            ),
            ("pipeline/make.rs", "let default = if on_wine {"),
            (
                "pipeline/make.rs",
                "let mode = parse_preload_no_depth_mode(env.as_deref(), crate::host::on_wine());",
            ),
            ("pipeline/samplers.rs", "if crate::host::on_wine() || !nvidia(device) {"),
            (
                "pipeline.rs",
                "let mb = worker_stack_mb(crate::host::on_wine(), std::env::var(\"LARP_WORKER_STACK_MB\").ok().as_deref());",
            ),
            ("shader_replace.rs", "crate::host::on_wine(),"),
            ("streamline.rs", "if !crate::host::on_wine() {"),
            ("watch.rs", "None if crate::host::on_wine() => 20.0,"),
            (
                "shader/emit/bitcode/opt.rs",
                "if hash == 0 || !crate::emit::lower::host_nvidia() {",
            ),
            (
                "shader/emit/bitcode/opt.rs",
                ".unwrap_or_else(|| (wave_uniform_opt(), crate::emit::lower::host_nvidia()))",
            ),
            ("shader/emit/bitcode/opt.rs", "crate::emit::host_is_amd(),"),
            ("shader/emit/by_hash.rs", "asked.unwrap_or_else(super::host_is_amd)"),
            (
                "shader/emit/key.rs",
                "pub fn set_translator_facts(facts: TranslatorFacts) {",
            ),
            ("shader/emit/key.rs", "amd: host_is_amd(),"),
            ("shader/emit/key.rs", "rdna2: host_is_rdna2(),"),
            ("shader/emit/key.rs", "rx9000: host_rx_9000(),"),
            ("shader/emit/key.rs", "nvidia: host_nvidia(),"),
            (
                "shader/emit/lower.rs",
                "static HOST_NVIDIA: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
            ),
            (
                "shader/emit/lower.rs",
                "static HOST_IS_AMD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
            ),
            ("shader/emit/lower.rs", "pub fn set_host_amd(on: bool) {"),
            (
                "shader/emit/lower.rs",
                "HOST_IS_AMD.store(on, std::sync::atomic::Ordering::Relaxed);",
            ),
            ("shader/emit/lower.rs", "pub fn host_is_amd() -> bool {"),
            (
                "shader/emit/lower.rs",
                "HOST_IS_AMD.load(std::sync::atomic::Ordering::Relaxed)",
            ),
            (
                "shader/emit/lower.rs",
                "static HOST_RDNA2: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
            ),
            ("shader/emit/lower.rs", "pub fn set_host_rdna2(on: bool) {"),
            (
                "shader/emit/lower.rs",
                "HOST_RDNA2.store(on, std::sync::atomic::Ordering::Relaxed);",
            ),
            ("shader/emit/lower.rs", "pub fn host_is_rdna2() -> bool {"),
            (
                "shader/emit/lower.rs",
                "HOST_RDNA2.load(std::sync::atomic::Ordering::Relaxed)",
            ),
            ("shader/emit/lower.rs", "fn amd_switch(name: &str) -> bool {"),
            ("shader/emit/lower.rs", "_ => host_is_amd(),"),
            ("shader/emit/lower.rs", "amd_switch(\"LARP_PLAIN_INTS\")"),
            ("shader/emit/lower.rs", "amd_switch(\"LARP_COHERENT_VIEWS\")"),
            ("shader/emit/lower.rs", "amd_switch(\"LARP_BVH_FENCES\")"),
            ("shader/emit/lower.rs", "amd_switch(\"LARP_HEAP_FIRST_LANE\")"),
            ("shader/emit/lower.rs", "pub fn set_host_nvidia(on: bool) {"),
            (
                "shader/emit/lower.rs",
                "HOST_NVIDIA.store(on, std::sync::atomic::Ordering::Relaxed);",
            ),
            ("shader/emit/lower.rs", "pub fn host_nvidia() -> bool {"),
            (
                "shader/emit/lower.rs",
                "HOST_NVIDIA.load(std::sync::atomic::Ordering::Relaxed)",
            ),
            ("shader/emit/lower.rs", "user_zero_for(host_nvidia(), stage)"),
            (
                "shader/emit/lower.rs",
                "resolve_host_float_bits(bits, HOST_NVIDIA.load(std::sync::atomic::Ordering::Relaxed))",
            ),
            ("shader/emit/lower.rs", "pub fn set_host_max_wave(lanes: u32) {"),
            (
                "shader/emit/lower.rs",
                "let (is_buffer, cbv) = heap_load_kind(&mut self.s, self.cur, stride, host_is_amd());",
            ),
            ("shader/emit/lower.rs", "&& host_is_amd()"),
            (
                "shader/emit/mod.rs",
                "EffectiveSettings, TranslatorFacts, effective_settings, set_translator_facts,",
            ),
            (
                "shader/emit/mod.rs",
                "host_float_bits, host_max_wave, host_uses_wave32, set_host_max_wave, host_nvidia,",
            ),
            (
                "shader/emit/mod.rs",
                "set_host_nvidia, promote_bindings_enabled, root_budget_guard, with_promote_cbvs_disabled,",
            ),
            (
                "shader/emit/mod.rs",
                "pub use lower::{bvh_fences_enabled, coherent_views_enabled, heap_first_lane_enabled, host_is_amd, set_host_amd};",
            ),
            ("shader/emit/mod.rs", "pub use lower::{host_is_rdna2, set_host_rdna2};"),
            (
                "shader/emit/mod.rs",
                "VIEW_STRIDE_BITS, heap_view_slot, set_view_heap_limit, set_view_title_limit,",
            ),
            (
                "shader/emit/mod.rs",
                "static RX_9000: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);",
            ),
            (
                "shader/emit/mod.rs",
                "fn rx_9000_device(vendor: u32, device: u32) -> bool {",
            ),
            (
                "shader/emit/mod.rs",
                "vendor == 0x1002 && matches!(device, 0x7550 | 0x7590)",
            ),
            (
                "shader/emit/mod.rs",
                "pub fn set_host_rx_9000(vendor: u32, device: u32) -> bool {",
            ),
            ("shader/emit/mod.rs", "let selected = rx_9000_device(vendor, device);"),
            (
                "shader/emit/mod.rs",
                "RX_9000.store(selected, std::sync::atomic::Ordering::Relaxed);",
            ),
            ("shader/emit/mod.rs", "pub fn host_rx_9000() -> bool {"),
            (
                "shader/emit/mod.rs",
                "RX_9000.load(std::sync::atomic::Ordering::Relaxed)",
            ),
            ("shader/emit/mod.rs", "if !host_is_amd() {"),
            (
                "shader/emit/mod.rs",
                "} else if RX_9000.load(std::sync::atomic::Ordering::Relaxed) {",
            ),
            (
                "shader/emit/mod.rs",
                "if matches!(first, Err(ShaderError::Unsupported { .. })) && host_is_amd() && lower::host_runs_wave64() && !host_uses_wave32() {",
            ),
            (
                "shader/emit/mod.rs",
                "if kills_go_on_takes(kills_go_on(), lower::host_is_amd(), kills_go_on_default(), by_hash::hash(c))",
            ),
            ("shader/emit/mod.rs", "_ => lower::host_is_amd(),"),
            (
                "shader/emit/mod.rs",
                "kills_go_on_default_for(lower::host_is_amd(), lower::host_is_rdna2())",
            ),
            (
                "shader/emit/mod.rs",
                "fn kills_go_on_default_for(is_amd: bool, rdna2: bool) -> bool {",
            ),
            ("shader/emit/mod.rs", "pub fn rdna2_device(device: u32) -> bool {"),
            (
                "shader/emit/mod.rs",
                "device != 0x73F0 && matches!(device, 0x73A0..=0x73FF | 0x7420..=0x743F)",
            ),
            (
                "shader/emit/mod.rs",
                "kills_go_on_key_of(no_live_quads(), kills_go_on(), lower::host_is_amd(), kills_go_on_default())",
            ),
            (
                "shader/emit/mod.rs",
                "(!lower::host_is_amd()).then(|| kills_go_on().key(false)).flatten()",
            ),
            ("shader/emit/shader/nonuniform.rs", "lower::host_is_amd(),"),
            ("shader/emit/shader/nonuniform.rs", "lower::host_is_rdna2(),"),
            ("shader/emit/shader.rs", "pub fn set_view_heap_limit(null_slot: u32) {"),
            ("shader/emit/shader.rs", "pub fn set_view_title_limit(null_slot: u32) {"),
            ("pipeline/samplers.rs", ".is_ok_and(|d| d.VendorId == 0x10de)"),
            ("shader_replace.rs", "larp_shader::emit::host_is_amd(),"),
            // Guest adapter identity, candidate selection and device setup.
            ("dxgi.rs", "vendor: crate::vendor::AMD,"),
            (
                "host.rs",
                "if crate::vendor::Vendor::from(vendor) == crate::vendor::Vendor::Nvidia {",
            ),
            (
                "host.rs",
                "if crate::vendor::Vendor::from(desc.VendorId) != crate::vendor::Vendor::Amd",
            ),
            ("host.rs", "if policy.vendor == crate::vendor::Vendor::Nvidia {"),
            // Vendor-specific SDK eligibility and replay adapter verification.
            (
                "dlss.rs",
                "if crate::vendor::policy().vendor != crate::vendor::Vendor::Nvidia {",
            ),
            ("dlss/nr/runtime.rs", "if vendor != Vendor::Nvidia || wine {"),
            (
                "reflex.rs",
                "if crate::vendor::policy().vendor != crate::vendor::Vendor::Nvidia {",
            ),
            (
                "sharpen/replay/telemetry.rs",
                "if crate::vendor::Vendor::from(desc.VendorId) == crate::vendor::Vendor::Nvidia {",
            ),
        ];
        let base = Path::new(env!("CARGO_MANIFEST_DIR"));
        for (root, prefix) in [(base.join("src"), ""), (base.join("../larp-shader/src"), "shader/")] {
            let mut dirs = vec![root.clone()];
            while let Some(dir) = dirs.pop() {
                for entry in fs::read_dir(dir).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        dirs.push(path);
                        continue;
                    }
                    if !path.extension().is_some_and(|e| e == "rs") {
                        continue;
                    }
                    let file = format!(
                        "{prefix}{}",
                        path.strip_prefix(&root).unwrap().to_str().unwrap().replace('\\', "/")
                    );
                    if matches!(
                        file.as_str(),
                        "vendor.rs" | "framewarp/field/tests.rs" | "host/wait_test_support.rs"
                    ) {
                        continue;
                    }
                    let source = fs::read_to_string(&path).unwrap();
                    let clean = without_comments(&source);
                    if let Some((number, word)) = policy_violation(&file, &clean, &mut exceptions) {
                        panic!("{file}:{number}: use crate::vendor for {word}");
                    }
                }
            }
        }
        assert!(exceptions.is_empty(), "stale policy exceptions: {exceptions:?}");
    }
}
