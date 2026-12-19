//! Read-only evidence for the opt-in Full and Play collector.
use super::{blobs, make, manifest};
use crate::{
    host,
    hostmem::{Place, Pool},
    shader_cache,
};
use larp_shader::emit::{
    self,
    key::{self, Covered, Expected},
};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};

type Observer = fn(&str, &[(&str, u64)]);
static SESSION: OnceLock<Session> = OnceLock::new();

pub(crate) struct Session {
    observer: Observer,
    force: bool,
    profile: OnceLock<Option<Profile>>,
    prepared: OnceLock<()>,
    checkpoints: Mutex<u8>,
    fallback: OnceLock<bool>,
    ready_at: OnceLock<u64>,
    presents: AtomicU64,
}

/// Register before the first lookup. Each process owns exactly one run.
pub fn install_evidence(observer: Observer, force_fallback: bool) {
    let _ = SESSION.set(Session::new(observer, force_fallback));
}

impl Session {
    fn new(observer: Observer, force: bool) -> Self {
        Self {
            observer,
            force,
            profile: OnceLock::new(),
            prepared: OnceLock::new(),
            checkpoints: Mutex::new(0),
            fallback: OnceLock::new(),
            ready_at: OnceLock::new(),
            presents: AtomicU64::new(0),
        }
    }
}

#[inline]
pub(crate) fn session() -> Option<&'static Session> {
    SESSION.get()
}

/// Only inspect the device selected by the real launch.
pub fn evidence_device(requested: Option<u32>) -> Option<(String, String, u64, u32)> {
    host::evidence_device(requested)
}

/// Full has drained all workers and translation canaries by this point.
pub fn evidence_prepare() -> (bool, u64) {
    let hit = session().is_some_and(|s| s.prepared.get().is_some() && s.current());
    (hit, blobs::write_failures())
}

struct Profile {
    generation: u64,
    id: u16,
}

impl Profile {
    // Mirror shader_cache::build admission. The pinned source stamp includes
    // shader_cache.rs itself, so use its read-only persistence probe below.
    fn selected() -> Option<Self> {
        if !key::release_build()
            || cfg!(feature = "diagnostics")
            || shader_cache::offline_warp()
            || !crate::vendor::selected()
            || !crate::vendor::policy().translation_supported
            || !shader_cache::check_warm_index()
        {
            return None;
        }
        let generation = emit::settings_generation();
        let settings = emit::effective_settings();
        if settings.diagnostics
            || settings.custom()
            || !matches!(settings.max_wave, 32 | 64)
            || settings.view_heap == 0
            || settings.view_title == 0
        {
            return None;
        }
        let id = key::manifest()?.profile_for(
            key::SOURCES_DIGEST,
            &emit::signature_of(&settings),
            &settings.text(),
        )?;
        Some(Self { generation, id })
    }

    // Only a covered, unstripped base program can prove an output-key hit.
    // cached_dxil validates the key binding and complete body digest without
    // publishing, incrementing hits/misses or triggering another canary.
    fn read(&self, container: &[u8]) -> Option<(u64, Vec<u8>)> {
        let hash = blake3::hash(container);
        let Expected::Digest(digest) =
            key::manifest()?.expected(self.id, hash.as_bytes(), Covered::Base)?
        else {
            return None;
        };
        if shader_cache::postfx_strips(container).any() || !shader_cache::warm_index_allowed() {
            return None;
        }
        let dxil = shader_cache::cached_dxil(container, false)?;
        (self.generation == emit::settings_generation() && shader_cache::warm_index_allowed())
            .then_some((digest, dxil))
    }
}

// Deliberately bypass persistence for this one lookup. Use the same source
// translator and strip scope as the ordinary base miss path. Never publish
// the result or change trust, even when the comparison fails.
fn verify_source(container: &[u8], digest: u64, dxil: &[u8]) -> bool {
    std::panic::catch_unwind(|| {
        emit::with_postfx_strips(emit::Strips::default(), || emit::translate(container))
            .is_ok_and(|shader| shader.dxil == dxil && shader_cache::body_digest(&shader) == digest)
    })
    .unwrap_or(false)
}

impl Session {
    fn current(&self) -> bool {
        self.profile
            .get()
            .and_then(Option::as_ref)
            .is_some_and(|p| {
                shader_cache::check_warm_index() && p.generation == emit::settings_generation()
            })
    }

    pub(super) fn prepared_shader(&self, container: &[u8], shader: &emit::HostShader) {
        if self.prepared.get().is_none()
            && let Some(profile) = self.profile.get_or_init(Profile::selected)
            && let Some((digest, dxil)) = profile.read(container)
            && shader.dxil == dxil
            && shader_cache::body_digest(shader) == digest
        {
            let _ = self.prepared.set(());
        }
    }

    fn verify_fallback(&self, container: &[u8], digest: u64, dxil: &[u8]) -> bool {
        self.force
            && *self
                .fallback
                .get_or_init(|| verify_source(container, digest, dxil))
    }

    fn play_proof(&self) -> (bool, bool) {
        let Some(profile) = self.profile.get_or_init(Profile::selected) else {
            return (false, false);
        };
        // A warm manifest can skip the entire creation. Probe a real entry
        // from the shared startup containers, outside the registry lock.
        let shaders: Vec<_> = super::SHADERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .flat_map(|map| map.values().cloned())
            .collect();
        for shader in shaders {
            if let Some((digest, dxil)) = profile.read(&shader.container) {
                let verified = self.verify_fallback(&shader.container, digest, &dxil);
                return if self.current() {
                    (true, verified)
                } else {
                    (false, false)
                };
            }
        }
        (false, false)
    }

    pub(super) fn checkpoint(&self, name: &str) {
        let bit = match name {
            "startup" => 1,
            "render phases" => 2,
            _ => return,
        };
        // The two fences can race. Keep their callbacks ordered and establish
        // the cumulative baseline before doing any work for the second one.
        let mut seen = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
        if *seen & bit != 0 {
            return;
        }
        *seen |= bit;
        let (hit, verified) = if *seen == 3 {
            let _ = self.ready_at.set(make::evidence_counts().2);
            self.play_proof()
        } else {
            (false, false)
        };
        let entries = manifest::original_entries();
        (self.observer)(
            name,
            &[
                ("order_violations", host::sendprep::order_violations()),
                ("profile_hit", hit.into()),
                ("source_fallback_verified", verified.into()),
                ("manifest_current", entries.is_some().into()),
                ("entries", entries.unwrap_or_default() as u64),
                ("manifest_skipped", manifest::SKIPPED.load(Relaxed)),
            ],
        );
    }

    pub(crate) fn sample(&self, frames: u32, draws: u64, dropped: u64, indirect: u64, gpu: f64) {
        let frames = u64::from(frames);
        let present = self.presents.fetch_add(frames, Relaxed) + frames;
        let Some(&baseline) = self.ready_at.get() else {
            return;
        };
        let cache = blobs::cache_summary();
        let (listing, waiting, finished) = make::evidence_counts();
        let pools = crate::hostmem::now().pools;
        let (used, capacity) = crate::descriptor::host::singles_peak();
        (self.observer)(
            "sample",
            &[
                ("dropped_count", dropped),
                ("indirect_count", indirect),
                ("pending", super::making()),
                ("making", make::making_now()),
                ("late_work", finished.saturating_sub(baseline)),
                ("order_violations", host::sendprep::order_violations()),
                ("shader_misses", cache.shader_misses),
                ("shader_store_failures", cache.shader_store_failures),
                ("made_without", cache.made_without),
                ("no_entry", cache.no_entry),
                ("damaged", cache.damaged),
                ("blob_refused", cache.refused),
                ("write_failed", cache.write_failed),
                ("no_blob_from_host", cache.no_blob_from_host),
                ("not_kept_no_room", cache.not_kept_no_room),
                ("pending_writes", cache.pending_writes),
                ("replacement_refused", crate::shader_replace::counts()[1]),
                ("listing", listing.into()),
                ("waiting", waiting),
                ("present", present),
                ("frames", frames),
                ("draws", draws),
                (
                    "RayTracing",
                    pools[Pool::RayTracing as usize][Place::Card as usize] >> 20,
                ),
                (
                    "Bind",
                    pools[Pool::Bind as usize][Place::Card as usize] >> 20,
                ),
                ("used", used.into()),
                ("capacity", capacity.into()),
                ("card_refused", crate::pager::total_refusals()),
                ("pressure", crate::cardmem::pressure_level().into()),
                ("disk_loaded", blobs::DISK_LOADED.load(Relaxed)),
                ("gpuPercent", gpu.round() as u64),
            ],
        );
    }

    pub(crate) fn end(&self) {
        (self.observer)("end", &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, process::Command};

    // Synthetic 1x1x1 compute program containing just an end instruction.
    // One compressed FSSM record inside XBCH, XDAT and DXBC headers.
    fn compute() -> [u8; 169] {
        key::unhex(concat!(
            "445842430000000000000000000000000000000001000000a900000001000000240000004458494c7d000000",
            "0000000000000000000000000000000000000000000000005844415401000000240000000d00000030000000",
            "4d00000058424348030000003500000000000000140100000000000078da730b0ef665646460600162106083",
            "500ceff7adbd470a664003b8c40bd005a0f6b220092930d0073022610468dc0f00dc56302f"
        )).unwrap()
    }

    #[test]
    fn forced_fallback_translates_once_and_fails_closed() {
        let bytes = compute();
        let expected = emit::translate(&bytes).unwrap();
        let digest = shader_cache::body_digest(&expected);
        let new = |force| Session::new(|_, _| unreachable!(), force);
        let off = new(false);
        assert!(!off.verify_fallback(&bytes, digest, &expected.dxil));
        assert!(off.fallback.get().is_none());
        let good = new(true);
        assert!(good.verify_fallback(&bytes, digest, &expected.dxil));
        assert!(good.verify_fallback(b"must not retry", 0, &[]));
        for (input, hash, output) in [
            (bytes.as_slice(), digest ^ 1, expected.dxil.as_slice()),
            (&bytes, digest, &[]),
            (&bytes[..16], digest, &expected.dxil),
        ] {
            let bad = new(true);
            assert!(!bad.verify_fallback(input, hash, output));
            assert!(!bad.verify_fallback(&bytes, digest, &expected.dxil));
        }
    }

    #[test]
    fn live_callbacks() {
        use crate::{dlss::nr::clean_exit, hostmem};
        // Isolate the process-wide session, memory accounting and NR shutdown.
        const CHILD: &str = "VODKA_TEST_GPU_EVIDENCE_CHILD";
        if env::var_os(CHILD).is_some() {
            assert!(session().is_none());
            assert!(evidence_device(None).is_none());
            assert!(!host::hardware_host_attempted());
            assert_eq!(evidence_prepare(), (false, 0));
            let checkpoints = || {
                blobs::report_cache_reuse("startup");
                blobs::report_cache_reuse("render phases");
            };
            checkpoints();
            host::evidence_sample(7, 90, 1, 2, 45.0);
            clean_exit(0);
            assert!(session().is_none());
            install_evidence(
                |event, fields| {
                    use std::fmt::Write;
                    let mut row = format!(r#"{{"event":"{event}""#);
                    for (name, value) in fields {
                        write!(row, r#","{name}":{value}"#).unwrap();
                    }
                    println!("GPU_TEST {row}}}");
                },
                false,
            );
            checkpoints();
            checkpoints();
            hostmem::piece(Pool::RayTracing, Place::Card, 23 << 20);
            hostmem::piece(Pool::Bind, Place::Card, 7 << 20);
            host::evidence_sample(21, 2049, 0, 0, 74.7);
            clean_exit(1);
            host::evidence_sample(32, 3001, 0, 0, 87.1);
            clean_exit(0);
            assert!(!host::hardware_host_attempted());
            return;
        }
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "pipeline::evidence::tests::live_callbacks",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(child.status.success(), "{child:?}");
        let script = r#"
import sys, pathlib, tempfile, json
sys.path.insert(0,sys.argv[1])
import telemetry, proof
events=[proof.loads(l.split('GPU_TEST ',1)[1]) for l in sys.stdin if 'GPU_TEST ' in l]
assert [r['event'] for r in events]==['startup','render phases','sample','sample','end'],events
for r in events[:2]:
    assert set(r)==set('event order_violations profile_hit source_fallback_verified manifest_current entries manifest_skipped'.split())
    assert not any(v for k,v in r.items() if k!='event')
    r.update(replacement_refused=0,shader_misses=0,shader_store_failures=0)
for r,(frames,draws,present,gpu) in zip(events[2:4],[(21,2049,21,75),(32,3001,53,87)]):
    assert set(r)==set(telemetry.ZERO+telemetry.MEASURE+['gpuPercent','event'])
    assert (r['frames'],r['draws'],r['present'],r['gpuPercent'])==(frames,draws,present,gpu)
    assert (r['RayTracing'],r['Bind'])==(23,7)
    r['settingsSha256']=proof.digest({})
# Supply just the application envelope around the actual GPU callbacks.
events.insert(0,dict(event='effective',settings={},payloadSha256='a'*64))
for i,row in enumerate(events):
    row.update(pid=1,qpcNs=i*1000000000,processStartUtc='2026-01-01T00:00:00Z',utc=f'2026-01-01T00:00:0{i}Z')
with tempfile.TemporaryDirectory(dir=sys.argv[2]) as tmp:
    root=pathlib.Path(tmp)
    log=''.join(telemetry.MARKER+json.dumps(row)+'\n' for row in events)
    refs=[]
    for role in ['stdout','stderr','victory']:
        (root/role).write_text('' if role=='stderr' else log, encoding='utf8')
        refs.append(proof.reference(root,role,role))
    p=dict(mode='prime',pid=1,processStartUtc=events[0]['utc'],endedUtc=events[-1]['utc'],
           settingsSha256=proof.digest({}),package=dict(payloadSha256='a'*64),
           telemetry=dict(samples=2,logSha256=refs[-1]['sha256'],startQpcNs=3000000000,endQpcNs=3999999999))
    assert telemetry.parse(root,dict(payload=p,artifacts=refs))==events[3:5]
"#;
        use std::io::Write;
        let mut python = Command::new("python")
            .args(["-I", "-B", "-c", script])
            .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/evidence"))
            .arg(env::current_exe().unwrap().parent().unwrap())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        python
            .stdin
            .take()
            .unwrap()
            .write_all(&child.stdout)
            .unwrap();
        assert!(python.wait().unwrap().success());
    }
}
