# Offline GPU replay

Keep exact replay output checks. Before changing a default, follow the [visual regression procedure](visual-regression.md) on matched gameplay runs as well. Isolate capture overhead from scored frame times.

Use `replay` to test a shader change on a private snapshot with the title closed. The first supported workload is VODKA's direct linear HDR RCAS pass after DLSS. The normal build omits the recorder, CLI, GPU timing and telemetry. A single pass can tell us whether that pass changed on one input. Only a separate matched gameplay run can establish a frame-rate gain.

## Build and capture

Use the Windows development environment for the usual runtime build, including its matching D3D12 runtime files. Add the feature when building the executable.

```powershell
cargo build --locked --release -p larp --features replay
cargo test --locked -p larp-gpu --features replay --lib sharpen::replay
python -B -m unittest discover -s scripts/tests -p test_replay_stats.py
```

Use a private scratch directory with free space for two uncompressed images, about 32 MiB together at 1080p. Keep captures, generated shaders and local paths out of source control and issue attachments. Use an isolated test data directory and cache for live captures. Confirm them with `vodka.exe config` before launching. Run the feature build from its own staging directory with the same adapter and settings as the workload of interest.

```powershell
$work = Join-Path $env:TEMP 'vodka-replay'
New-Item -ItemType Directory -Path $work -Force | Out-Null
$env:LARP_REPLAY_CAPTURE = Join-Path $work 'scene.vkr'
$env:LARP_REPLAY_AFTER = '900'
$env:LARP_SHARPEN_RCAS_TILE = '0'
```

Set DLSS, AMD RCAS and positive sharpening strength in the test profile. Use a scene with visible detail. The DLSS target must be linear RGBA16F. The HDR designation here refers to the internal render target. Start the title with the test executable from the same shell. The recorder skips the specified number of eligible dispatches (default 120), then captures one. Choose a new absolute path ending in `.vkr` each time. Wait for `RCAS replay capture saved` in the log, then close the game normally. Exclude the capture run from performance measurements because it includes copies, synchronization and disk writes.

## Run with the game closed

The following examples assume the checkout is the current directory and `$exe` points to the staged executable. Use a fresh output directory for every run.

```powershell
Remove-Item Env:LARP_REPLAY_CAPTURE, Env:LARP_REPLAY_AFTER -ErrorAction SilentlyContinue
& $exe replay "$work\scene.vkr" --out "$work\tiled" --blocks 24
python -B scripts/replay_stats.py "$work\tiled\samples.csv" --output "$work\tiled\report.json"
```

The default comparison uses the production FXC `cs_5_1` baseline and the groupshared RCAS variant. Both are DXBC. To try a different compiler or implementation, edit a private copy of the exported HLSL and compile just that shader. Use only trusted local shaders with the same binding contract. DXIL validation and PSO creation cannot prove that an arbitrary shader is safe or semantically equivalent.

```powershell
dxc.exe -T cs_6_0 -E main -O3 -Fo "$work\candidate.dxil" "$work\tiled\direct.hlsl"
& $exe replay "$work\scene.vkr" --candidate "$work\candidate.dxil" --out "$work\external"
python -B scripts/replay_stats.py "$work\external\samples.csv" --output "$work\external\report.json"
```

The new candidate must validate, produce a distinct bytecode hash and create its own PSO. When switching compilers, any measured change includes compiler effects. A changed output invalidates timing even if the visual difference looks small. A failed run never substitutes the original shader.

For an example that preserves the production compiler's operation order more closely, try the following on the exported tiled source. On one RTX 3070 capture the unmodified DXC compilation of the direct source changed 99 texels. This variant passed the full comparison there. Recheck each input and driver.

```powershell
$text = Get-Content -Raw "$work\tiled\tiled.hlsl"
$text = $text.Replace('0.25 * c.r + 0.5 * c.g + 0.25 * c.b', 'dot(c.rbg, float3(0.25, 0.25, 0.5))')
$text = $text.Replace('1.0 - u2', 'mad(-u, u, 1.0)')
$text = $text.Replace('lobe * (b + d + f + h) + e', 'mad(lobe, b + d + f + h, e)')
Set-Content -Encoding ascii "$work\tiled-mad.hlsl" $text
dxc.exe -T cs_6_0 -E main -O3 -Fo "$work\tiled-mad.dxil" "$work\tiled-mad.hlsl"
& $exe replay "$work\scene.vkr" --candidate "$work\tiled-mad.dxil" --out "$work\tiled-mad"
python -B scripts/replay_stats.py "$work\tiled-mad\samples.csv" --output "$work\tiled-mad\report.json"
```

## What the measurements mean

- `run.json` records exact dimensions, groups, strength, bytecode and data hashes, frequency and elapsed time. `samples.csv` includes every scored dispatch. Keep both files with the report, build identity, driver, GPU and test settings.
- Replay uses the production offline D3D12 device selection, root signature, descriptor construction and dispatch helper. A is the actual recorded shader and must also match the current production compilation. Each sample restores the destination to the bitwise complement of the reference. The SRV input is immutable. The preflight runs both identical PSOs, the candidate, a deliberately wrong all-zero writer, then the restored original. Uniform references are rejected.
- Both phases warm up for 64 dispatches. The first compares identical code in two PSOs. The second compares A with the candidate. Each phase alternates ABBA and BAAB. Supply an even number of blocks, at least eight for a directional result. A GPU timestamp pair surrounds only Dispatch. The frame is read back and checked byte for byte after every scored sample. CPU work, copies, barriers outside the pair and fence waits contribute to elapsed time. This isolated queue does not reproduce gameplay overlap or cache state.
- `report.json` gives the median paired change in GPU time, a bootstrap interval stratified by order, both order medians and the 95th percentile of absolute A/A changes. Negative means less time. Use `verdict` for the screened result. Both order medians and the whole interval must clear the A/A noise. Missing telemetry, clock imbalance of at least 2% at p95, or process-local DXGI usage at or above 90% of budget make the result inconclusive. These are screening thresholds. Clock readings require one NVIDIA GPU in both DXGI and NVML, with the DXGI adapter matching the replay device. Samples taken after each submission can miss short clock changes.
- Upstream draws can be missing while pipelines are still compiling. Check the live log around the capture for skipped draws, pending pipelines and the intended scene before using an isolated pass as a representative workload. Byte equality validates only the selected pass given its recorded input.
- Before promoting a change, compare the same pass in live captures with matching settings and scene, then measure uninstrumented gameplay separately. A mismatch in direction, resource pressure or output needs investigation.

The current runner conditions the GPU for about 900 ms before the two phases. A clock range of 10% or more across both phases also invalidates a result. This catches idle clocks at startup even when A and B share the same frequency within every block.

### Live direction check

After offline equivalence, start a separate isolated run with `LARP_REPLAY_CAPTURE` unset, `LARP_SHARPEN_RCAS_TILE=0`, `LARP_CARD_TIMES=1` and `LARP_REPLAY_LIVE=1`. This option compares only the built-in tiled shader to the direct path. The feature build alternates identical-code and candidate blocks, reversing order every eight eligible dispatches. The game renders once per dispatch. The log reports each arm's ticks, queue frequency and sample count under `live RCAS dispatch timing`. Divide ticks by frequency and sample count for seconds per dispatch. Compare complete intervals after warmup with no skipped or pending work. Scenes advance between samples, so this only checks direction. Avoid using these runs as gameplay scores. Clear both timing variables afterwards.

## Coverage and provenance

`VKRCAS01` is a fixed binary contract. It contains all four b0 constants, the dispatch dimensions, serialized root signature, live bytecode, complete t0 image and expected u0 image, with a BLAKE3 checksum. Both textures are distinct single-sample, single-mip 2D RGBA16F resources with one slice. The pass fully overwrites its output. There are no samplers, embedded GPU addresses, other writable resources or cross-queue dependencies to reconstruct. Width and height must each be 8–4096 and the pixel count at most 4096 × 2160. Incompatible layouts, partial data, extra bytes, changed identities and readback errors reject the comparison.

The existing `passrec` diagnostic records selected views and bounded constants. It can miss dynamic descriptor accesses. Its dumps cannot supply this contract. Translated game shaders, indirect dispatches, graphics, RT, aliasing, additional queues and whole frames remain unsupported. Supporting another pass requires accounting for every bound resource and mutable intermediate, then establishing live output parity before scoring.

This is an independent VODKA implementation. These GPL-3.0-or-later projects informed the design.

- [ReVIctory replay by zeex64 / ReTerryDavis](https://github.com/ReTerryDavis/ReVIctory/tree/dd307da3d8d33d38b29e1eb2dabd3cb9c9ac0967/crates/victory-replay) separates recording and playback but depends on its own GPU layer.
- [Butucas replay limitations](https://github.com/lennix1337/butucas-build/blob/29349428c0fa7f8e8f7c11423dffe19785514125/docs/replay.md) and [reversed-order experiments](https://github.com/lennix1337/butucas-build/blob/29349428c0fa7f8e8f7c11423dffe19785514125/docs/tried.md) by lennix1337 and contributors informed the completeness and ordering checks.
- [Miranda replay](https://github.com/OBERON-gg/miranda/blob/79e932e8203fe5749ac111aa81e30272458adcf0/docs/replay.md) and [rrxlb's variant selection fix](https://github.com/OBERON-gg/miranda/commit/1fc61231b1064111da76a773553a42a2dcdef1b0) illustrate why restoration and exact shader identity matter.
- [VIda's card timing notes](https://github.com/Zelbrad/VIda/blob/719e670df21cc4a29544fee8b77c6f51dfb9c558/docs/card-time.md) motivate the identical-code control and memory screening.
