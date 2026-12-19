//! Opt-in, one-dispatch GPU replay. Only the production direct linear RCAS
//! variant is a supported capture. The pass has no persistent mutable inputs,
//! no samplers and writes every texel. An unrelated recording cannot supply
//! its state. See docs/gpu-replay.md for the measurements and exclusions.

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use super::{GROUP_DIM, Mode, Pass, source};
use larp_shader::emit::validator::Validator;
use windows::core::s;

mod device;
pub(crate) mod record;
mod telemetry;
mod wire;

struct Capture {
    width: u32,
    height: u32,
    strength: f32,
    input: Vec<u8>,
    expected: Vec<u8>,
}

fn image_len(width: u32, height: u32, strength: f32) -> Result<usize, String> {
    if !(8..=4096).contains(&width)
        || !(8..=4096).contains(&height)
        || width * height > 4096 * 2160
        || !(strength > 0.0 && strength <= 1.0)
    {
        return Err("unsupported RCAS image extent or strength".into());
    }
    Ok(width as usize * height as usize * 8)
}

static LIVE: OnceLock<wire::Pipeline> = OnceLock::new();

pub(super) fn remember_pipeline(signature: &[u8], shader: &[u8]) {
    LIVE.get_or_init(|| wire::Pipeline {
        signature: signature.to_vec(),
        shader: shader.to_vec(),
    });
}

fn save_capture(path: &Path, pass: Capture) -> Result<(), String> {
    let pipeline = LIVE.get().ok_or("missing live RCAS pipeline")?;
    wire::save(path, &pass, pipeline)
}

fn compile(hlsl: &str) -> Result<Vec<u8>, String> {
    crate::host::compile(hlsl, s!("main"), s!("cs_5_1")).map_err(|e| e.to_string())
}

fn candidate(path: Option<&Path>) -> Result<Vec<u8>, String> {
    let Some(path) = path else {
        return compile(&source(Mode::Rcas, true, true));
    };
    use std::io::Read;
    let mut bytes = vec![];
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    file.take((1 << 20) + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if !bytes.starts_with(b"DXBC") || bytes.len() > (1 << 20) {
        return Err("expected a trusted RCAS DXIL container up to 1 MiB".into());
    }
    let mut validator = Validator::load(Validator::default_path().as_deref())?;
    validator.validate(&mut bytes)?;
    Ok(bytes)
}

// A valid write-only compute program with the same root layout and group size.
// Its full zero image must disagree with any admitted reference image.
const WRONG: &str = r#"
cbuffer Params : register(b0) { uint width; uint height; float strength; uint pad; };
RWTexture2D<float4> dst : register(u0);
[numthreads(8,8,1)]
void main(uint3 p : SV_DispatchThreadID) {
    if (p.x < width && p.y < height) dst[p.xy] = 0;
}
"#;

fn verify(label: &str, actual: &[u8], pass: &Capture) -> Result<(), String> {
    if actual.len() != pass.expected.len() {
        return Err(format!("{label}: truncated readback"));
    }
    if actual != pass.expected {
        let mut mismatches = actual
            .chunks_exact(8)
            .zip(pass.expected.chunks_exact(8))
            .enumerate()
            .filter(|(_, (a, b))| a != b);
        let (i, (got, expected)) = mismatches.next().unwrap();
        let count = 1 + mismatches.count();
        return Err(format!(
            "{label}: {count} RGBA16F texels differ, first at ({}, {}), received {got:02x?}, expected {expected:02x?}",
            i % pass.width as usize,
            i / pass.width as usize
        ));
    }
    Ok(())
}

fn order(block: u32) -> [usize; 4] {
    if block.is_multiple_of(2) {
        [0, 1, 1, 0]
    } else {
        [1, 0, 0, 1]
    }
}

// Repeat both orderings of the identical-code control and real comparison
// within each 16-dispatch cycle. The real scene advances between samples.
fn live_arm(index: usize) -> (&'static str, bool) {
    let phase = index / 4 % 2;
    let arm = order((index / 8 % 2) as u32)[index % 4];
    (
        ["aa-A", "aa-B", "ab-A", "ab-B"][phase * 2 + arm],
        phase == 1 && arm == 1,
    )
}

pub(super) fn live<'a>(
    pass: &Pass,
    device: &windows::Win32::Graphics::Direct3D12::ID3D12Device,
    baseline: &'a windows::Win32::Graphics::Direct3D12::ID3D12PipelineState,
) -> Option<(
    &'a windows::Win32::Graphics::Direct3D12::ID3D12PipelineState,
    &'static str,
)> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    static TILED: OnceLock<Option<windows::Win32::Graphics::Direct3D12::ID3D12PipelineState>> =
        OnceLock::new();
    let tiled = TILED
        .get_or_init(|| {
            if std::env::var("LARP_REPLAY_LIVE").as_deref() != Ok("1")
                || std::env::var_os("LARP_REPLAY_CAPTURE").is_some()
                || !crate::cardzones::times()
            {
                return None;
            }
            let pipeline = pass
                .make_with(device, Mode::Rcas, true, true)
                .map_err(|error| tracing::warn!(%error, "live RCAS comparison unavailable"))
                .ok()?;
            tracing::info!("live RCAS timing with identical and tiled controls enabled");
            Some(pipeline)
        })
        .as_ref()?;
    let (name, use_tile) = live_arm(NEXT.fetch_add(1, Ordering::Relaxed));
    Some((if use_tile { tiled } else { baseline }, name))
}

/// Runs in its own process. No title, game assets, profile or cache is required.
/// Trusted local DXIL is optional. Pipeline creation failure or a single changed
/// output rejects the whole comparison before the samples file is written.
pub fn run(path: &Path, out: &Path, shader: Option<&Path>, blocks: u32) -> Result<(), String> {
    let start = Instant::now();
    if !(2..=512).contains(&blocks) || !blocks.is_multiple_of(2) {
        return Err("use an even number of blocks from 2 through 512".into());
    }
    if out.exists() {
        return Err("choose a new replay output directory".into());
    }
    let snap = wire::load(path)?;
    let pass = &snap.pass;
    if pass
        .expected
        .chunks_exact(8)
        .all(|p| p == &pass.expected[..8])
    {
        return Err("uniform reference image, capture a representative scene".into());
    }
    let host = crate::host::offline_host()?;
    let device = &host.device;
    let baseline = &snap.pipeline.shader;
    let live_source = source(Mode::Rcas, true, false);
    if compile(&live_source)? != *baseline
        || Pass::new(device).map_err(|e| e.to_string())?.signature != snap.pipeline.signature
    {
        return Err("capture does not match this build's RCAS shader and root signature".into());
    }
    let replacement = candidate(shader)?;
    if replacement == *baseline {
        return Err("candidate bytecode equals the baseline".into());
    }
    let wrong = compile(WRONG)?;
    let mut engine =
        device::Engine::new(device, pass, &[baseline, baseline, &replacement, &wrong])?;
    let clock = telemetry::Clock::new(device);
    let hashes = [blake3::hash(baseline), blake3::hash(&replacement)];
    let frequency = engine.frequency();
    // Use separate PSOs for the identical-code control. Never time a fallback.
    for (variant, label) in [(0, "captured"), (1, "identical"), (2, "candidate")] {
        verify(label, &engine.run(variant)?.1, pass)?;
    }
    let rejected = engine.run(3)?.1;
    if rejected.len() != pass.expected.len()
        || rejected.iter().any(|&v| v != 0)
        || verify("negative control", &rejected, pass).is_ok()
    {
        return Err("the known-wrong dispatch did not produce the expected mismatch".into());
    }
    verify("restored after wrong output", &engine.run(0)?.1, pass)?;
    let mut rows = String::from(
        "phase,block,slot,variant,ticks,frequency,match,clock_mhz,vram_used_mib,vram_budget_mib,capture_hash,shader_hash\n",
    );
    // Give the GPU time to leave its idle clock and NVML to refresh. Do
    // this only once, before either phase and outside the measured samples.
    let warm = Instant::now();
    let mut conditioning = 0u64;
    while warm.elapsed().as_millis() < 900 {
        engine.run_timed(0)?;
        engine.run_timed(2)?;
        conditioning += 2;
    }
    let preflight_ms = start.elapsed().as_millis();
    let mut phases_ms = [0u128; 2];
    for (phase_id, phase) in ["aa", "ab"].into_iter().enumerate() {
        let phase_start = Instant::now();
        let variants = [0, 1 + phase_id];
        for n in 0..64 {
            engine.run_timed(variants[n % 2])?;
        }
        for block in 0..blocks {
            for (slot, arm) in order(block).into_iter().enumerate() {
                let (ticks, bytes) = engine.run(variants[arm])?;
                let mhz = clock
                    .as_ref()
                    .and_then(telemetry::Clock::mhz)
                    .map(|n| n.to_string())
                    .unwrap_or_default();
                let (used, budget) = host
                    .video_memory()
                    .filter(|sample| sample[0] >= 1 << 20)
                    .map(|[budget, used, ..]| {
                        ((used >> 20).to_string(), (budget >> 20).to_string())
                    })
                    .unwrap_or_default();
                verify(phase, &bytes, pass)?;
                if ticks == 0 || frequency == 0 {
                    return Err("invalid GPU timestamp".into());
                }
                let arm_name = ["A", "B"][arm];
                writeln!(rows, "{phase},{block},{slot},{arm_name},{ticks},{frequency},1,{mhz},{used},{budget},{},{}",
                    snap.hash, hashes[arm*phase_id]).unwrap();
            }
        }
        phases_ms[phase_id] = phase_start.elapsed().as_millis();
    }
    std::fs::create_dir(out).map_err(|e| e.to_string())?;
    let put = |name: &str, bytes: &[u8]| -> Result<(), String> {
        use std::io::Write;
        std::fs::File::create_new(out.join(name))
            .and_then(|mut f| f.write_all(bytes))
            .map_err(|e| format!("{name}: {e}"))
    };
    put("direct.hlsl", live_source.as_bytes())?;
    put("tiled.hlsl", source(Mode::Rcas, true, true).as_bytes())?;
    let elapsed = start.elapsed().as_millis();
    let kind = if shader.is_some() {
        "external-dxil"
    } else {
        "production-tiled-dxbc"
    };
    let metadata = format!(
        r#"{{
  "pass":"RCAS linear HDR", "format":"RGBA16F", "width":{}, "height":{}, "strength":{},
  "groups":[{},{},1], "dispatches_per_phase":{}, "warmups_per_phase":64, "conditioning_dispatches":{conditioning},
  "candidate":"{kind}", "capture_hash":"{}", "input_hash":"{}", "output_hash":"{}",
  "baseline_shader_hash":"{}", "candidate_shader_hash":"{}", "root_hash":"{}",
  "exact_match_every_sample":true, "negative_control_rejected":true,
  "preflight_ms":{}, "aa_wall_ms":{}, "ab_wall_ms":{}, "wall_ms":{},
  "frequency_hz":{}, "adapter_dedicated_bytes":{}
}}
"#,
        pass.width,
        pass.height,
        pass.strength,
        pass.width.div_ceil(GROUP_DIM),
        pass.height.div_ceil(GROUP_DIM),
        blocks * 4,
        snap.hash,
        blake3::hash(&pass.input),
        blake3::hash(&pass.expected),
        hashes[0],
        hashes[1],
        blake3::hash(&snap.pipeline.signature),
        preflight_ms,
        phases_ms[0],
        phases_ms[1],
        elapsed,
        frequency,
        host.adapter_memory()
    );
    put("run.json", metadata.as_bytes())?;
    put("samples.csv", rows.as_bytes())?;
    println!(
        "RCAS replay verified {} dispatch samples in {elapsed} ms. GPU times are in samples.csv.",
        blocks * 8
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_cycle_compares_both_orders_with_identical_code_controls() {
        let expected = [
            "aa-A", "aa-B", "aa-B", "aa-A", "ab-A", "ab-B", "ab-B", "ab-A", "aa-B", "aa-A", "aa-A",
            "aa-B", "ab-B", "ab-A", "ab-A", "ab-B",
        ];
        for i in 0..32 {
            let name = expected[i % 16];
            assert_eq!(live_arm(i), (name, name == "ab-B"));
        }
    }
    #[test]
    fn pass_rejects_partial_outputs_and_changed_channels() {
        let pass = Capture {
            width: 8,
            height: 8,
            strength: 1.0,
            input: vec![1; 512],
            expected: vec![2; 512],
        };
        assert!(verify("same", &pass.expected, &pass).is_ok());
        assert!(verify("short", &pass.expected[..511], &pass).is_err());
        let mut changed = pass.expected.clone();
        changed[511] ^= 1;
        assert!(
            verify("wrong", &changed, &pass)
                .unwrap_err()
                .contains("(7, 7)")
        );
        assert!(image_len(4096, 2160, 0.5).is_ok());
        assert!(image_len(u32::MAX, 4096, 1.0).is_err());
        assert!(image_len(8, 8, 0.0).is_err());
        assert_eq!(order(0), [0, 1, 1, 0]);
        assert_eq!(order(1), [1, 0, 0, 1]);
    }
}
