//! Independent observations of original, unstripped translations. The manifest
//! framework is adapted from ka1qux / Clancy. No translation cache, device or replacements.
use super::{Fingerprints, load_fingerprint_set, lock, pool, save_fingerprint_set};
use crate::shader::{MAX_FILE, Source, sources};
use anyhow::{Context, Result, ensure};
use larp_shader::{
    HwStage, ShaderError,
    emit::{self, validator::Validator},
};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

static FIXTURE: OnceLock<(String, u32, u32, bool)> = OnceLock::new();

pub(crate) fn publish(profile: &str) -> Result<()> {
    let selected = larp_gpu::TranslationProfile::parse(profile).context("unknown translation profile")?;
    for name in emit::key::EMULATION {
        ensure!(std::env::var_os(name).is_none(), "unexpected {name}");
    }
    larp_gpu::stand_in_for(selected).map_err(anyhow::Error::msg)?;
    let f = selected.fixture();
    FIXTURE
        .set((profile.into(), f.vendor_id, f.device_id, f.wine))
        .map_err(|_| anyhow::anyhow!("profile already selected"))?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Form {
    Base,
    Quad,
    BaseLean,
    QuadLean,
}
impl Form {
    fn name(self) -> &'static str {
        match self {
            Self::Base => "base",
            Self::Quad => "quad",
            Self::BaseLean => "base-lean",
            Self::QuadLean => "quad-lean",
        }
    }
    fn for_stage(stage: Option<HwStage>, promoted_only: bool) -> &'static [Self] {
        match stage {
            Some(HwStage::Ps) if promoted_only => &[Self::Base, Self::Quad],
            Some(_) if promoted_only => &[Self::Base],
            Some(HwStage::Ps) => &[Self::Base, Self::Quad, Self::BaseLean, Self::QuadLean],
            Some(_) => &[Self::Base, Self::BaseLean],
            None => &[Self::Base],
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    NotDxbc,
    Malformed,
    Isa,
    Unsupported,
}
impl From<ShaderError> for Status {
    fn from(error: ShaderError) -> Self {
        match error {
            ShaderError::NotDxbc => Self::NotDxbc,
            ShaderError::Malformed(_) => Self::Malformed,
            ShaderError::Isa { .. } => Self::Isa,
            ShaderError::Unsupported { .. } => Self::Unsupported,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Validation {
    Pass,
    Fail,
    Off,
    Na,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observation {
    pub full: [u8; 32],
    pub stage: Option<HwStage>,
    pub form: Form,
    pub status: Status,
    pub dxil: Option<[u8; 32]>,
    pub abi: Option<[u8; 32]>,
    pub body: Option<u64>,
    pub validation: Validation,
    pub live_fallback: bool,
}
#[derive(Default)]
pub(crate) struct Metadata {
    pub facts: BTreeMap<String, String>,
    pub details: BTreeMap<String, String>,
}
pub(crate) struct Inventory {
    pub rows: Vec<Observation>,
    pub meta: Metadata,
    // Never serialized into inventory facts or passed to the reversed child.
    prior_validation: Fingerprints,
}

fn hex(full: [u8; 32]) -> String {
    blake3::Hash::from_bytes(full).to_hex().to_string()
}
fn lines(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{}={}\n", k.escape_default(), v.escape_default()))
        .collect()
}
pub(crate) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}
// VDXV0001 | BLAKE3(dxil.dll) | sorted BLAKE3(DXIL) entries | BLAKE3 checksum.
fn validation_header(validator_hash: &str) -> Result<[u8; 40]> {
    let mut header = [0; 40];
    header[..8].copy_from_slice(b"VDXV0001");
    header[8..].copy_from_slice(blake3::Hash::from_hex(validator_hash)?.as_bytes());
    Ok(header)
}

impl Inventory {
    // Only publish after the DLL recheck and independent child comparison.
    // Count calls and hits per row, including duplicate outputs within a profile.
    pub fn finish_validation(&mut self, path: Option<&Path>) -> Result<(usize, usize)> {
        let mut prior = std::mem::take(&mut self.prior_validation);
        let mut new = Vec::new();
        let mut reused = 0;
        for row in &self.rows {
            if let Some(dxil) = row.dxil {
                ensure!(row.validation == Validation::Pass, "unvalidated DXIL");
                if prior.contains(&dxil) {
                    reused += 1;
                } else {
                    new.push(dxil);
                }
            }
        }
        let count = new.len();
        if let Some(path) = path {
            let dll = &self.meta.facts["validator"];
            prior.extend(new);
            // Across builds, obsolete outputs can fill the bounded file. Start
            // a fresh generation with this profile's checked outputs then.
            if prior.len() > super::MAX_FINGERPRINTS {
                prior.clear();
                prior.extend(self.rows.iter().filter_map(|row| row.dxil));
            }
            let mut sorted: Vec<_> = prior.iter().collect();
            sorted.sort_unstable();
            save_fingerprint_set(path, &validation_header(dll)?, sorted.into_iter())
                .with_context(|| format!("saving DXIL validation cache {}", path.display()))?;
        }
        Ok((count, reused))
    }

    pub fn tsv(&self) -> String {
        let mut out = String::new();
        for r in &self.rows {
            let full = hex(r.full);
            let stage = r.stage.map(|s| format!("{s:?}").to_lowercase()).unwrap_or("-".into());
            let hash = |h: Option<[u8; 32]>| h.map(hex).unwrap_or("-".into());
            writeln!(
                out,
                "{}\t{full}\t{stage}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                &full[..16],
                r.form.name(),
                format!("{:?}", r.status).to_lowercase(),
                hash(r.dxil),
                hash(r.abi),
                r.body.map(|h| format!("{h:016x}")).unwrap_or("-".into()),
                format!("{:?}", r.validation).to_lowercase(),
                u8::from(r.live_fallback)
            )
            .unwrap();
        }
        out
    }
    pub fn facts(&self) -> String {
        lines(&self.meta.facts)
    }
    pub fn write(&self, out: &Path) -> Result<()> {
        std::fs::write(sidecar(out, ".facts"), self.facts())?;
        std::fs::write(sidecar(out, ".meta"), lines(&self.meta.details))?;
        std::fs::write(out, self.tsv())?;
        Ok(())
    }
}

fn validate_copy(dxil: &[u8], validate: impl FnOnce(&mut [u8]) -> Result<(), String>) -> Result<(), String> {
    validate(&mut dxil.to_vec())
}

fn validate_dxil(
    prior: &Fingerprints,
    digest: &[u8; 32],
    dxil: &[u8],
    validate: impl FnOnce(&mut [u8]) -> Result<(), String>,
) -> Result<(), String> {
    if prior.contains(digest) {
        return Ok(());
    }
    validate_copy(dxil, validate)
}

fn observe(
    c: &[u8],
    full: [u8; 32],
    promoted_only: bool,
    validator: &mut Option<Validator>,
    prior: &Fingerprints,
    details: &mut BTreeMap<String, String>,
) -> Vec<Observation> {
    let stage = emit::translation_stage(c).ok();
    Form::for_stage(stage, promoted_only)
        .iter()
        .map(|&form| {
            let _ = emit::live_quads_fell_back();
            let translate = || match form {
                Form::Quad | Form::QuadLean => emit::translate_quad_masked(c),
                _ => emit::translate(c),
            };
            let shader = emit::with_postfx_strips(emit::Strips::default(), || match form {
                Form::BaseLean | Form::QuadLean => emit::with_promote_cbvs_disabled(translate),
                _ => translate(),
            });
            let live_fallback = emit::live_quads_fell_back().is_some();
            let mut row = Observation {
                full,
                stage,
                form,
                status: Status::Ok,
                dxil: None,
                abi: None,
                body: None,
                validation: Validation::Na,
                live_fallback,
            };
            match shader {
                Ok(shader) => {
                    let digest = *blake3::hash(&shader.dxil).as_bytes();
                    row.dxil = Some(digest);
                    row.abi = Some(larp_gpu::shader_cache::abi_digest(&shader));
                    row.body = Some(larp_gpu::shader_cache::body_digest(&shader));
                    row.validation = match validator {
                        // The manifest child reports no validation result. Keep the
                        // ordinary unvalidated inventory's "off" marker unchanged.
                        None if promoted_only => Validation::Na,
                        None => Validation::Off,
                        Some(v) => match validate_dxil(prior, &digest, &shader.dxil, |bytes| v.validate(bytes)) {
                            Ok(()) => Validation::Pass,
                            Err(error) => {
                                details.insert(format!("{}.{}", hex(full), form.name()), error);
                                Validation::Fail
                            }
                        },
                    };
                }
                Err(e) => {
                    details.insert(format!("{}.{}", hex(full), form.name()), e.to_string());
                    row.status = e.into();
                }
            }
            row
        })
        .collect()
}

fn file_hash(path: &Path) -> Result<String> {
    let mut h = blake3::Hasher::new();
    h.update_reader(std::fs::File::open(path)?)?;
    Ok(h.finalize().to_hex().to_string())
}

#[derive(Clone, Copy)]
pub(crate) struct CollectOptions<'a> {
    pub validated_cache: Option<&'a Path>,
    pub validate: bool,
    pub jobs: usize,
    pub promoted_only: bool,
    pub reverse: bool,
}

pub(crate) fn collect(paths: &[PathBuf], validate: bool, jobs: usize) -> Result<Inventory> {
    collect_with(paths, CollectOptions { validate, jobs, promoted_only: false, reverse: false, validated_cache: None })
}

pub(crate) fn collect_with(paths: &[PathBuf], options: CollectOptions) -> Result<Inventory> {
    let CollectOptions { validate, jobs, promoted_only, reverse, validated_cache } = options;
    ensure!(validated_cache.is_none() || (validate && promoted_only && !reverse), "invalid validation cache mode");
    ensure!(jobs > 0, "jobs must be positive");
    let (profile, vendor, device, wine) = FIXTURE.get().context("missing profile")?;
    let dll = validate
        .then(|| Validator::default_path().context("set LARP_DXIL to the validator DLL"))
        .transpose()?;
    // Fingerprint before loading the validator. Refuse a changed DLL after measurement.
    let validator_hash = dll.as_deref().map(file_hash).transpose()?.unwrap_or_default();
    let prior_validation = if let Some(path) = validated_cache {
        let prior = load_fingerprint_set(path, &validation_header(&validator_hash)?);
        tracing::info!("loaded {} DXIL validation fingerprints from {}", prior.len(), path.display());
        prior
    } else {
        Fingerprints::new()
    };
    let mut rows = Vec::new();
    let mut meta = Metadata::default();
    let counts = Mutex::new(BTreeMap::<[u8; 32], u64>::new());
    let mut files = 0;
    for root in paths {
        for entry in walkdir::WalkDir::new(root).sort_by_file_name() {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            let path = entry.path();
            ensure!(
                entry.file_type().is_file() && entry.metadata()?.len() <= MAX_FILE,
                "unsupported or oversized input {}",
                path.display()
            );
            let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            files += 1;
            let inputs = sources(&data);
            if larp_game::sgd5::is_sgd5(&data) {
                let n = inputs.iter().filter(|s| matches!(s, Source::Packed(_))).count();
                ensure!(
                    n == larp_game::sgd5::record_headers(&data).count() && (n > 0 || !data.starts_with(b"SGD5")),
                    "damaged archive {}",
                    path.display()
                );
            }
            if inputs.is_empty() {
                ensure!(
                    path != root && !data.starts_with(b"DXBC"),
                    "no valid records in {}",
                    path.display()
                );
                continue;
            }
            let next = AtomicUsize::new(0);
            let results = Mutex::new(Vec::new());
            pool::<()>(jobs.min(inputs.len()), None, |_| {
                let mut validator = validate
                    .then(|| Validator::load(dll.as_deref()))
                    .transpose()
                    .map_err(anyhow::Error::msg)?;
                let mut batch = Vec::new();
                let mut details = BTreeMap::new();
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= inputs.len() {
                        break;
                    }
                    let input = &inputs[if reverse { inputs.len() - 1 - idx } else { idx }];
                    let c = input
                        .bytes()
                        .with_context(|| format!("corrupt record {}{}", path.display(), input.label()))?;
                    let full = *blake3::hash(&c).as_bytes();
                    {
                        let mut seen = lock(&counts);
                        let n = seen.entry(full).or_default();
                        *n += 1;
                        if *n > 1 {
                            continue;
                        }
                    }
                    let observed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        observe(&c, full, promoted_only, &mut validator, &prior_validation, &mut details)
                    }))
                    .map_err(|_| anyhow::anyhow!("translator panic for {}", hex(full)))?;
                    batch.extend(observed);
                }
                lock(&results).push((batch, details));
                Ok(())
            })?;
            for (batch, details) in results.into_inner().unwrap() {
                rows.extend(batch);
                meta.details.extend(details)
            }
        }
    }
    ensure!(!rows.is_empty(), "empty inventory");
    rows.sort_unstable_by_key(|r| (r.full, r.form));
    let counts = counts.into_inner().unwrap();
    let mut corpus = blake3::Hasher::new();
    let mut previous = None;
    for (full, n) in &counts {
        ensure!(previous != Some(&full[..8]), "ambiguous program ID {}", hex(*full));
        previous = Some(&full[..8]);
        corpus.update(full);
        corpus.update(&n.to_le_bytes());
    }
    let occurrences = counts.values().sum::<u64>();
    let mut environment = blake3::Hasher::new();
    for name in larp_shader::SWITCHES.iter().chain(emit::key::LATER_SWITCHES) {
        if let Some(value) = std::env::var_os(name) {
            environment.update(name.as_bytes());
            environment.update(&[0]);
            environment.update(value.as_encoded_bytes());
            environment.update(&[0]);
        }
    }
    if let Some(path) = &dll {
        ensure!(file_hash(path)? == validator_hash, "validator changed during measurement");
    }
    let facts = &mut meta.facts;
    macro_rules! record {($($name:literal => $value:expr),*$(,)?)=>{$(facts.insert($name.into(),($value).to_string());)*}}
    record!(
        "profile"=>profile,"vendor"=>vendor,"device"=>device,"wine"=>wine,
        "amd"=>emit::host_is_amd(),"nvidia"=>emit::host_nvidia(),"rdna2"=>emit::host_is_rdna2(),"rx9000"=>emit::host_rx_9000(),
        "max_wave"=>emit::host_max_wave(),"wave32"=>emit::host_uses_wave32(),"heap"=>emit::view_heap_limit(),"title"=>emit::view_title_limit(),
        "float"=>emit::host_float_bits(),"passes"=>emit::shader_opt(),"kills"=>emit::kills_go_on_key().unwrap_or_default(),
        "coherent"=>emit::coherent_views_enabled(),"bvh"=>emit::bvh_fences_enabled(),"first_lane"=>emit::heap_first_lane_enabled(),
        "classifier"=>emit::classifier_uint(),"no_live"=>emit::no_live_quads(),"promote"=>emit::promote_bindings_enabled(),
        "root_guard"=>emit::root_budget_guard(),"loop_limit"=>emit::loop_limit(),"loop_report"=>emit::loop_report(),
        "environment"=>environment.finalize().to_hex(),"toolchain"=>include_str!("../../../../rust-toolchain.toml").replace("\r\n","\n"),
        "diagnostics"=>cfg!(feature="diagnostics"),"debug"=>cfg!(debug_assertions),"host"=>true,
        "validator"=>validator_hash,
        "files"=>files,"occurrences"=>occurrences,"duplicates"=>occurrences-counts.len() as u64,"programs"=>counts.len(),
        "errors"=>rows.iter().filter(|r|r.status!=Status::Ok).count(),"skips"=>0,
        "fallbacks"=>rows.iter().filter(|r|r.live_fallback).count(),"corpus"=>corpus.finalize().to_hex(),
    );
    let settings = emit::effective_settings();
    meta.details.insert("plain_ints".into(), settings.plain_ints.to_string());
    meta.details.insert("sources".into(), emit::key::SOURCES_DIGEST.into());
    meta.details
        .insert("settings_hash".into(), emit::key::hex(&emit::settings_hash(&settings)));
    meta.details.insert("policy".into(), format!("{:?}", settings.facts));
    meta.details.insert("jobs".into(), jobs.to_string());
    meta.details
        .insert("binary".into(), file_hash(&std::env::current_exe()?)?);
    meta.details
        .insert("validator_path".into(), dll.unwrap_or_default().display().to_string());
    meta.details.insert(
        "kills_elsewhere".into(),
        emit::kills_go_on_elsewhere().unwrap_or_default(),
    );
    Ok(Inventory { rows, meta, prior_validation })
}

pub(crate) fn run(paths: Vec<PathBuf>, out: &Path, profile: &str, options: CollectOptions) -> Result<()> {
    ensure!(options.jobs > 0, "jobs must be positive");
    let paths = crate::default_paths(paths)?;
    publish(profile)?;
    let inventory = if options.promoted_only || options.reverse {
        collect_with(&paths, options)?
    } else {
        collect(&paths, options.validate, options.jobs)?
    };
    inventory.write(out)?;
    ensure!(
        !inventory.rows.iter().any(|r| r.validation == Validation::Fail),
        "DXIL validation failed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validation_reuse_requires_exact_dxil_and_validator_and_counts_actual_calls() {
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("validated-{}-{nonce}.bin", std::process::id()));
        let dxil = b"shader";
        let digest = *blake3::hash(dxil).as_bytes();
        let mut meta = Metadata::default();
        let dll = blake3::hash(b"dll-1");
        let header = validation_header(&dll.to_string()).unwrap();
        meta.facts.insert("validator".into(), dll.to_string());
        let row = Observation {
            full: [1; 32],
            stage: Some(HwStage::Cs),
            form: Form::Base,
            status: Status::Ok,
            dxil: Some(digest),
            abi: None,
            body: None,
            validation: Validation::Pass,
            live_fallback: false,
        };
        let mut inventory = Inventory { rows: vec![row], meta, prior_validation: Fingerprints::new() };
        let finish = |i: &mut Inventory| i.finish_validation(Some(&path)).unwrap();
        assert_eq!(finish(&mut inventory), (1, 0));
        let prior = load_fingerprint_set(&path, &header);
        validate_dxil(&prior, &digest, dxil, |_| panic!("unexpected validator call")).unwrap();
        let changed = b"shadeR";
        let other = *blake3::hash(changed).as_bytes();
        let reject = |_: &mut [u8]| Err(String::from("called"));
        assert_eq!(validate_dxil(&prior, &other, changed, reject).unwrap_err(), "called");
        let other_header = validation_header(&blake3::hash(b"dll-2").to_string()).unwrap();
        let mismatch = load_fingerprint_set(&path, &other_header);
        assert!(mismatch.is_empty());
        assert_eq!(validate_dxil(&mismatch, &digest, dxil, reject).unwrap_err(), "called");

        inventory.prior_validation = prior;
        let mut second = inventory.rows[0].clone();
        second.dxil = Some(other);
        second.validation = Validation::Fail;
        inventory.rows.push(second);
        assert!(inventory.finish_validation(Some(&path)).is_err());
        let prior = load_fingerprint_set(&path, &header);
        assert!(!prior.contains(&other));
        inventory.prior_validation = prior;
        inventory.rows[1].validation = Validation::Pass;
        assert_eq!(finish(&mut inventory), (1, 1));
        assert_eq!(load_fingerprint_set(&path, &header), Fingerprints::from([digest, other]));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn validation_cache_is_sorted_atomic_and_cold_on_corruption() {
        use std::fs;
        let nonce = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("validation-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("cache.bin");
        let dll = blake3::hash(b"validator");
        let header = validation_header(&dll.to_string()).unwrap();
        let load = || load_fingerprint_set(&path, &header);
        assert!(load().is_empty());
        let mut meta = Metadata::default();
        meta.facts.insert("validator".into(), dll.to_string());
        let hashes = Fingerprints::from([[3; 32], [1; 32], [2; 32]]);
        let mut inventory = Inventory { rows: vec![], meta, prior_validation: hashes.clone() };
        fs::write(&path, b"old").unwrap();
        inventory.finish_validation(Some(&path)).unwrap();
        assert_eq!(load(), hashes);
        let data = fs::read(&path).unwrap();
        assert_eq!(&data[..8], b"VDXV0001");
        assert_eq!(&data[8..40], dll.as_bytes());
        assert_eq!(&data[40..136], [[1; 32], [2; 32], [3; 32]].concat());
        for len in [0, 39, data.len() - 32, data.len() - 1] {
            fs::write(&path, &data[..len]).unwrap();
            assert!(load().is_empty());
        }
        for offset in [7, 40, data.len() - 1] {
            let mut damaged = data.clone();
            damaged[offset] ^= 1;
            fs::write(&path, damaged).unwrap();
            assert!(load().is_empty());
        }
        // A failed rename onto a directory must also clean up its temporary file.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(inventory.finish_validation(Some(&path)).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pixel_has_four_forms() {
        assert_eq!(
            Form::for_stage(Some(HwStage::Ps), false),
            [Form::Base, Form::Quad, Form::BaseLean, Form::QuadLean]
        );
    }
    #[test]
    fn nonpixel_has_two_forms() {
        for stage in [HwStage::Vs, HwStage::Cs, HwStage::Ms] {
            assert_eq!(Form::for_stage(Some(stage), false), [Form::Base, Form::BaseLean])
        }
    }
    #[test]
    fn promoted_forms_match_manifest_coverage() {
        assert_eq!(Form::for_stage(Some(HwStage::Ps), true), [Form::Base, Form::Quad]);
        for stage in [HwStage::Vs, HwStage::Cs, HwStage::Ms] {
            assert_eq!(Form::for_stage(Some(stage), true), [Form::Base]);
        }
        assert_eq!(Form::for_stage(None, true), [Form::Base]);
    }
    #[test]
    fn replacement_failure_cannot_be_hidden() {
        let mut details = BTreeMap::new();
        let rows = observe(b"invalid", [1; 32], false, &mut None, &Fingerprints::new(), &mut details);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, Status::NotDxbc);
        assert!(rows[0].body.is_none() && rows[0].abi.is_none() && rows[0].dxil.is_none());
        assert_eq!(details.len(), 1);
    }
    #[test]
    fn validator_mutation_cannot_change_digests() {
        let shader = emit::host::stub_ps();
        let hash = larp_gpu::shader_cache::body_digest(&shader);
        let original = shader.dxil.clone();
        validate_copy(&shader.dxil, |bytes| {
            bytes.fill(0);
            Ok(())
        })
        .unwrap();
        assert_eq!(original, shader.dxil);
        assert_eq!(hash, larp_gpu::shader_cache::body_digest(&shader));
    }
    #[test]
    fn distinct_containers_with_identical_code_survive() {
        let a=emit::key::unhex::<172>("445842430000000000000000000000000000000001000000ac00000001000000240000004458494c800000000000000000000000000000000000000000000000000000005844415401000000240000000d0000003000000050000000584243480300000038000000000000001401000000000000789c730b0ef66564646060616400033608c5f07edfda7ba460a83638c0259e016340ed6341925340574c2300b21a863141e37e00d8763027").unwrap();
        let mut b = a;
        b[4] = 1;
        assert_ne!(blake3::hash(&a), blake3::hash(&b));
        assert_eq!(emit::translate(&a).unwrap().dxil, emit::translate(&b).unwrap().dxil);
        assert_eq!(sources(&[a, b].concat()).len(), 2);
    }
    #[test]
    fn invalid_arguments_precede_publication() {
        let options = CollectOptions { validate: false, jobs: 0, promoted_only: false, reverse: false, validated_cache: None };
        assert!(run(vec![], Path::new("unused"), "amd", options).is_err());
        assert!(publish("unknown").is_err());
        assert!(FIXTURE.get().is_none());
    }
}
