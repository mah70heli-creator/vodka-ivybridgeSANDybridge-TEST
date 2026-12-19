# Visual regression checks

Every performance comparison needs a separate rendering check. Faster frames can result from lost draws, missing textures or disabled effects. Keep the timing run free of capture, replay recording, debug layers and shader diagnostics. The timing and visual runs answer different questions.

## Release collection and review

Run from the intended checkout. Use its tracked scripts/virage/run-vodka-virage.ps1,
visual-probe.py, record-session.py, review.py and compare-virage-runs.py for
manual and unattended work. The external suite supplies tracks and zone data.
The pinned recorder checkout supplies VIrage v0.7.0. External wrappers, old
settings manifests and PIX diagnostics cannot qualify a release. Re-collect
pre-v1 baselines missing `profileLock` or `gameExit`. Never backfill either field.

Prepare expected-settings.json independently before launching. Use every field
of the settings definition in scripts/evidence/v1.schema.json, including the
graphics preset, adapter, driver, VRAM, overrides and time. For 1080q-60 use
1920x1080, internalScale 67 (percent), quality "quality", frameCap 60, the
intended dlss or fsr backend, weather "track" and lazy false. Other named
locks are 1080q-30, 720cpu-60 (1280x720, 50 percent) and 4k-default-30
(3840x2160, 50 percent). Freeze the resulting profile outside the session.
Only the rain track substitutes "rain" and the prologue pair substitutes
"off" and "on". A separately supplied lazy restart may change lazy alone.

~~~powershell
python -I -B scripts/evidence/proof.py profile $expected --preset 1080q-60 --json-out $profile
$gate = './scripts/verify-release-gate.ps1'
$options = @{Mode='Full'; Dist=$dist; Profile=$profile; JsonOut=(Join-Path $session 'release.json')}
& $gate @options -CollectPlan $plan
~~~

Use a new private session directory on F: outside Git and all inputs. The
private plan is a JSON object with these keys. Supply absolute paths.

| Keys | Inputs |
| --- | --- |
| baselineInventory, baselineStage | Shipped v1 inventory and clean extracted package |
| log, notes, manifest | Clean build log, release notes, checked translation manifest.txt |
| buildArgv, buildExitCode | Actual JSON argument array starting with scripts/build-release.ps1 and integer exit status |
| game, cache, settings | Game executable, frozen warm seed, frozen title settings directory |
| prologue | Checkpoint directory named 7952987A containing saves and storage |
| runtime, runtimeSha256 | Private runtime directory and reviewed tree digest |
| suite, virage | Suite data root and pinned recorder checkout |

Collection writes tools.json with the checkout revision, paths and digests.
It copies the build evidence, verifies sidecars, runs Full, prime and a distinct
eager restart, then two isolated prologue runs. Both scored pairs finish before
any visual runs. The recorder adapter waits for post-window telemetry before
requesting a normal close of its own child. It records the game exit separately.
Run B from the verified private candidate copy throughout. Each process gets
fresh title settings from settings.ini and storage/settings under the frozen
directory. Prime, restart and both prologues also get fresh copies of saves
and storage, excluding the checkpoint's own storage/settings. Full, prime and
restart share one cache. Leave the original inputs untouched.

Budget for the archives, extracted candidate, four checkpoints, settings and
media. Allow for 13 cache seed copies over a session. Three remain on disk
(one warm cache and two prologues). Each of four scored and six visual runs
creates a temporary copy and normally removes it before the next run. Peak
normal usage is four copies plus cache growth. Interrupted runs may retain
their copies.

On exit 3 retain the printed session digest. Inspect both bundles as described
below. For each of vodka-gate and vodka-rain-gate, pass its *-bundle.json to
review.py decide and write the sibling *-review.json. Keep findings specific
to that suite. Resume with the same options and the printed digest.

~~~powershell
& $gate @options -Resume $digest
~~~

Resume reopens the pinned subjects and regenerates comparisons without running
the game. Resume removes the prior release.json before validation. Missing
decisions leave review pending. A stale session or substituted
decision is invalid. Only the full release checker can publish a passing report.
To replay a completed session use scripts/release-check.ps1 with -Dist, -Profile,
-Evidence pointing at release-input.json and -JsonOut pointing at release.json.
Treat any nonzero exit as blocking.

For a local playtest, use the same profile command with --preset local for
custom launcher settings. Pass -Profile to scripts/stage-playtest.ps1 when
staging. Both Full and the one local warm-up must match the intended settings.
Restore needs only the receipt and output path. Replay the stage report with
proof.py validate $report --kind playtest --root $receiptDirectory.

## VIrage v1 gate

Python 3.11+ runs the contract and scoring with the standard library. Visual
collection and validation need Pillow, NumPy, FFmpeg with libx264 and ffprobe.
In a Windows x64 CPython 3.12 virtual environment, install the pinned wheels
for media checks and JSON Schema validation with the following command.

~~~powershell
python -I -B -m pip install --require-hashes -r scripts/evidence/requirements.lock
~~~

Keep the private v0.7.0 checkout, five presets with their original relative
includes, zone data and evidence off Git. Use an idle machine, extracted release
packages outside the player install, a reviewed staged runtime directory and
one frozen cache and title settings seed. The collector creates independent copies.

**Exact telemetry is required.** Historical rounded logs cannot prove zero loss.
The collector rejects these builds. Never enable replay, tracing or capture to
fill gaps in scored evidence. Check collection.json for failures and the separate
recorder and probe exits. Each new run seals a copy of collection.json beside
launch.json. Scored runs record a null probe exit because no probe ran.
Never score a failed collection.

~~~powershell
python -I -B scripts/virage/visual-probe.py verify-suite --suite $suite --virage $virage
python -I -B scripts/evidence/proof.py inventory $stageA --revision $revA --version $verA --build-id $idA --json-out $inventoryA
python -I -B scripts/evidence/proof.py inventory $stageB --revision $revB --version $verB --build-id $idB --json-out $inventoryB
python -I -B scripts/virage/visual-probe.py runtime-hash $runtime
~~~

Pin the reviewed runtime digest and SHA-256 of budgets.v1.json before measuring B.
The checked-in margins are provisional. Calibrate them using independent clean A/A2
recordings before making performance claims. Set the variables to absolute private
paths. Store reports directly in the private parent of the run directories.
Stop on any failed collection. The collector prints the exact child path on success.

~~~powershell
$run = './scripts/virage/run-vodka-virage.ps1'
$common = @{Profile=$profile; SuiteRoot=$suite; VirageDir=$virage; GameExe=$game; RunsDir=$private;
            CacheDir=$seed; TitleSettingsDir=$settings; DlssDir=$runtime; RuntimeSha256=$runtimePin}
$a = @{Executable=(Join-Path $stageA 'vodka.exe'); Inventory=$inventoryA}
$b = @{Executable=(Join-Path $stageB 'vodka.exe'); Inventory=$inventoryB}
$scored = 'vodka-gate'
$visual = 'vodka-visual-all-zones'
$A1 = & $run @common @a -Role A -Track $scored
$B1 = & $run @common @b -Role B -Track $scored
$VA = & $run @common @a -Role A -Track $visual -CaptureVisuals -CaptureVideo
$VA2 = & $run @common @a -Role A2 -Track $visual -CaptureVisuals -CaptureVideo
$VB = & $run @common @b -Role B -Track $visual -CaptureVisuals -CaptureVideo
$bundle = Join-Path $private "$scored-bundle.json"
$review = Join-Path $private "$scored-review.json"
$result = Join-Path $private "$scored-comparison.json"
python -I -B scripts/virage/review.py collect $A1 $B1 $VA $VA2 $VB --out $bundle
~~~

Repeat the entire five-run set with **both** track variables set to **vodka-rain-gate**.
Release proof requires both comparisons. The shorter visual-gate and fast-drive-visual
presets are for diagnosis. Inspect indoor shadows, downtown day/night, 180 km/h
streaming, abismo-key-road, atlantic-coast, emerald-spring and port-gellhorn-road.
Check the rain trio for overcast skies and visible falling rain in both lighting phases.

Inspect all original triplets, side-by-side images, 16x16 local errors and heatmaps
in the adjacent analysis directory. Play the original MP4s. Capture native PNGs at
8/20/35 seconds and five-second H.264 clips at 10 fps starting at 12/32 seconds.
Fast-drive adds both formats at 65/100/155 seconds. Each frame must land within
100 ms of its scheduled flight QPC. Recapture noisy controls and mismatched scenes.
Record routes and timestamps for missing geometry, flickering clothes or textures,
shimmer, reflections, rain artifacts and LOD or texture pop-in. Separate A/A2 noise,
existing defects and B regressions. Supply one or more --finding arguments.

~~~powershell
python -I -B scripts/virage/review.py decide $bundle --reviewer $name --decision approved --finding $notes --out $review
python -I -B scripts/virage/compare-virage-runs.py $A1 $B1 --review $review --json-out $result
~~~

Use --decision defect for a confirmed regression. The detached digest binds sorted
relative file references, measured subjects, coverage and policy. Run seals bind
package inventories, launch and effective settings snapshots, events, logs and CSVs.
Revalidation decodes the clips again. Hash binding detects changes but cannot
authenticate reviewer identity. Keep old bundles intact when recording a new pair.

| Verdict | Exit | Meaning |
| --- | --- | --- |
| INVALID | 2 | Broken evidence, render loss or incomplete leg. Only completed legs may have diagnostic deltas. |
| REGRESSION | 1 | Per-route budget violation or confirmed visible defect. |
| REVIEW REQUIRED | 3 | Missing, unsigned or outdated approval with intact scoring. |
| PASS | 0 | All route budgets and bound visual approval verified. |

Rows show precedence. Each run reports inclusive 50 and 100 ms hitch rates
per measured minute. Budget checks use `60 * (countB - countA) / routeSeconds`
with the nominal route duration so timing jitter cannot penalize equal counts.
The 8 GB GPU requirement allows DXGI readings of at least 7500 MB.
Tails use nearest rank on raw QPC differences. Low-sample p99.9 is flagged.
Use --root for an explicit private reference root when needed. The optional outcomes
adapter runs after publication. Fixture jobs set VODKA_EVIDENCE_FIXTURE=1.

### Evidence adapter

Use [proof.py](../scripts/evidence/proof.py) with python -I -B and separate argv
elements. All commands accept --json-out or emit UTF-8 JSON on stdout. Check the
current exit code. Inventory accepts a folder or ZIP. The package command verifies
a saved inventory against --root. Validate takes an envelope path, optional --kind
and optional --root (defaults to the envelope parent). Restart takes prime and
restart evidence paths. Reduce takes a JSON array of checks. Report takes a JSON
object containing kind, payload, checks, artifacts and diagnostics. Use fail for a
measured regression and unverified for broken prerequisites. See the
[v1 schema](../scripts/evidence/v1.schema.json).

Store evidence.json beside the original run.json. Retain the merged game output
in victory.log, separate recorder stdout and stderr and any declared port log.
Each exact line includes VODKA_EVIDENCE followed by a space and one JSON object
with event, pid, processStartUtc, utc and qpcNs. Emit effective with settings and
payloadSha256, then startup and render phases in either order, sample records
through the first interval past the measured window, then end. The parser in
[telemetry.py](../scripts/evidence/telemetry.py) names the required counters.
Use raw interval totals, progressing presents, cumulative late work, pool sizes
and descriptor usage and capacity. The [fixture](../scripts/tests/evidence/make_fixture.py)
shows the wire format. Synthetic routes are injected only in tests.

### Settings for the runtime emitter

Use one startup snapshot for Full and Play, including a local lock. Resolve
valid environment overrides before the title's settings.ini and then runtime
defaults. Use the same parsers as the running build. Never read the expected
lock to fill a field. Reject ambiguous values or unavailable required hardware
data. Do not sample the world clock, weather simulation or changing render size.

| v1 settings field | Source and wire value |
| --- | --- |
| width, height | Use LARP_RESOLUTION when valid, otherwise use the resolved startup output size. Emit integer pixels before upscaling. |
| internalScale | Resolve upscalerScale from LARP_UPSCALER_SCALE (raw f64), then upscaler_mode in settings.ini, then dlss::default_scale(profile). Use the resolved ratio before tile rounding. Emit round(100 * ratio). Quality is 2/3 (0.6666666666666666), encoded as 67. Performance is 0.5, encoded as 50. |
| quality | Match that same ratio to the lowercase upscaler_mode choice in larp-game settings.rs before rounding. Emit "custom" for an unmatched ratio. A raw 0.67 cannot claim "quality". |
| preset | Use the graphics_quality_preset choice in settings.ini as a decimal string ("0" through "3"), or "default" for no override. |
| profile | Use the console selected by run --console ("series-x" or "series-s"). The current collector omits --console and uses the "series-x" default for both Full and Play. A nondefault launcher plan must carry its launch.console through to Full as well. |
| upscaler | LARP_UPSCALER or upscaler in settings.ini. Emit the resolved backend's lowercase choice, including "off" for the title upscaler. Resolve auto on the selected device. |
| rr | LARP_RR or ray_reconstruction in settings.ini, resolved boolean. |
| fg | LARP_FRAME_GENERATION or frame_generation in settings.ini. Emit true for an enabled multiplier (2x, 3x or 4x). |
| frameCap | `LARP_FRAME_RATE` accepts integers from 1 to 1000 FPS (e.g. `120` to raise the cap above 60). Missing or invalid values, including `0`, fall back to `frame_rate` in `settings.ini`. A recorded `0` means no override was resolved. The game may still cap FPS. |
| sync | Host vsync_requested() from LARP_VSYNC, false by default. |
| hdr | LARP_HDR or hdr in settings.ini, resolved boolean. |
| overrides | Sort remaining explicit graphics overrides by settings.rs key. Serialize each once as key=value with its resolved choice text. Exclude the dedicated fields above and below, paths, diagnostic switches and evidence variables. Emit [] when empty. |
| weather | The pinned rain track's nonempty LARP_WEATHER with LARP_RAIN_FIX=1 gives "rain". With LARP_WEATHER absent, explicit LARP_RAIN_FIX=1 gives "on", 0 gives "off", and both absent give "track". Use the runtime's equivalent boolean spellings. Reject other combinations. LARP_WEATHER_FIX is a separate switch. |
| time | Emit "track" for all v1 launches. The collector has no time override. Lighting phases and save time never change this field. |
| lazy | Resolve LARP_LAZY_PIPELINES through lazy_pipelines(), false by default. |
| adapter | Trim the selected DXGI adapter's Description at the first NUL and strip surrounding whitespace. |
| driver | Use the full dotted UMD version from driver_labels on the selected adapter's CheckInterfaceSupport result. |
| vramMB | Use that adapter's DedicatedVideoMemory in bytes shifted right by 20. |

upscalerScale is an intermediate value. The closed v1 settings object stores
internalScale and quality only. The lock name (including "local") is separate
from both preset and profile.

### Runtime emitter contract

Only enable evidence for LARP_EVIDENCE_TELEMETRY=1. Flush one UTF-8 line per
event to a single redirected stream. Use the exact marker above and the shared
fields on every record. Use the Windows process creation FILETIME in UTC,
ISO timestamps ending in Z and strictly increasing absolute QPC nanoseconds.
Wall and QPC deltas must agree within 100 ms.

- run.rs and prepare.rs share the effective record. LARP_EVIDENCE_INVENTORY
  points to the private package inventory. Resolve its safe paths relative to
  the executable, verify actual bytes and the entire shader-replace tree,
  including nvidia-od. Recompute payloadSha256 using proof.inventory. Hash
  UTF-8 lines sorted by relative path bytes, each containing lowercase file
  SHA-256, two spaces, slash path and LF. Exclude extra local runtime files.
  Report actual resolved settings using the closed settings schema. Hash
  canonical sorted compact UTF-8 JSON for settingsSha256. Never echo a requested
  digest as observed evidence.
- On Full and restart, effective must report profileHit from a real match.
  Only the release restart sets LARP_EVIDENCE_TEST_SOURCE_FALLBACK=1.
  With telemetry enabled, force exactly one real source fallback on an eligible
  lookup, alongside an independent ordinary profile hit. Set sourceFallbackTested
  true only after successful verification. A missing or failed check blocks
  restart. Leave this switch unset for Full, prime, prologues, local warm-up,
  scored and visual runs. Batch 2 must add it, LARP_EVIDENCE_TELEMETRY and
  LARP_EVIDENCE_INVENTORY to RUNTIME_ONLY in pipeline/manifest.rs. None may
  change the warm manifest identity or the settings hash.
  Eager reuse requires manifest "current", positive entries and manifest_skipped.
  Lazy reuse requires positive cumulative disk_loaded from accepted blobs only.
- host.rs should reuse one snapshot of the interval counters without consuming
  them twice. Emit startup and render phases once with replacement_refused,
  shader_misses, shader_store_failures and order_violations. Emit sample about
  once per second, gaps strictly below two seconds. Include settingsSha256 and
  every integer in telemetry.ZERO and telemetry.MEASURE. Use actual values.
  A passing run requires all ZERO values to be zero. The cumulative present
  delta must equal interval frames. Require positive draws, frames, RayTracing,
  Bind and capacity, used at most capacity and nondecreasing disk_loaded.
  Include integer gpuPercent from 1 to 100 for the prologue. Start before
  scoring, cover the first sample past the last measured QPC and flush end
  on normal close. Preserve the standalone local five-second drain.
- prepare.rs must retain the Full summary and emit end with positive pipelines
  and translated (completed translations including cache hits), zero write_failed,
  replacement_refused and shader_store_failures on success. Never synthesize
  missing counters. Verify opt-out, early close, real restart and both vendor
  families before treating the collector as release evidence.

## Collect three private prologue runs

1. Pin a release executable, an unchanged repeat of that executable and the candidate. Record version, source revision, binary and replacement hashes, GPU, driver, display, settings, seed, input script, camera path, cache state and environment overrides. Record shader and driver cache hits, queue drain and first world timing. Use isolated copies of the save and separate warm caches per build. Keep logs, settings, assets, captures and review images outside Git on the work drive.
2. Use the saved prologue for repeatable scripted shots. Use the same profile, resolution, RT, upscaler, sharpening, frame generation, cap, VSync and camera as the comparison. First verify a normal warm start. Reject a mismatched scene, a missing pass, a dropped draw or indirect execution, or outstanding pipelines in the comparison interval. Record intentional cold-start or low-memory fault reproductions separately. Check the picture even if every pipeline counter looks healthy.
3. For each visual run set the child process variables below. Use a new private directory each time. Capture the final back buffer to include the game's HUD. Leave `LARP_CAPTURE_SCENE` unset unless a separate scene-only check is specifically needed. The developer overlay may be drawn after readback.

```powershell
$env:LARP_CAPTURE = $newDirectory
$env:LARP_CAPTURE_FULLRES = '1'
$env:LARP_CAPTURE_WORLD = '1'
$env:LARP_CAPTURE_WORLD_EVERY = '12'
$env:LARP_LOG = 'info'
```

4. The world anchor is the first frame with at least 500 draws. Retain the log and original frame numbers. Review a contact sheet and match several recognizable shots by event, camera, subject position, animation and lighting. A fixed process age or absolute frame number is insufficient. Use a bounded search around the same event and record offsets. Never crop, register, recolor or warp inputs to hide differences. Reject unmatched shots.
5. For motion, set `LARP_CAPTURE_FRAMES` to a short burst length and create an empty file named `now` inside the capture directory. The trigger schedules a burst starting two presents later. A single numeric value also names an absolute frame. Verify contiguous frame IDs and compare the same event at matching cadence. Align the start of each sequence once, then keep every frame in order. Separate camera movement, duplicate frames and capture stalls from actual rendered motion. Use capture-free frame intervals to assess stutter.
6. Start a fresh process with all capture variables removed for timing. Never include the act of taking or encoding screenshots in FPS results.

## Compare and review

Use Python 3 with NumPy and Pillow. Keep original frames unchanged. Place copies of the selected PNGs in three separate directories with matching names such as `010.png` and `020.png`. Keep a manifest mapping each to the original frame, event, run and settings. Use a fresh output directory per comparison. Add `--sequence` only for an aligned contiguous burst in lexical order.

```powershell
python -B scripts/visual_compare.py --reference $reference --control $repeat --candidate $candidate --out $report --require-metadata
python -B -m unittest discover -s scripts/tests -p test_visual_compare.py
```

For benchmark reviews include a `run.json` in each input directory. Use distinct run IDs, identical settings and matching reference and control executable hashes. Set `ready` only after checking the logs for complete rendering. Put comparable conditions in `settings`, and per-build evidence such as shader inventory and startup counters in separate fields. For example, replace the placeholders below with the actual hashes and settings. The comparator validates the frame hashes, event names and ordering. A motion sequence must have consecutive present numbers on all three runs. Omit `--require-metadata` only for exploratory comparisons or synthetic fixtures.

```json
{
  "run_id": "reference-01",
  "build_sha256": "<64 hex digits>",
  "settings": {"profile": "series-s", "resolution": [1920, 1080]},
  "ready": true,
  "draw_samples": [[5.1, 5267, 0, 0, 0], [10.2, 5876, 0, 0, 0]],
  "require_interval_totals": true,
  "frames": {
    "010.png": {"event": "patrol-car", "present": 1306, "sha256": "<lowercase SHA-256>"}
  }
}
```

Each `draw_samples` row gives elapsed seconds from a common scene anchor, draws per frame, dropped draws per frame, outstanding pipelines and dropped indirect executions per frame, in that order. Include all host summaries covering the comparison window, in time order. Record the initial queue drain and later render-phase batches separately. A clean initial drain alone is insufficient. Keep `ready` false for gaps in coverage, capture errors, known skips or missing effects. The checker rejects nonzero drops or outstanding work even when the manifest says ready. Include `replacements_sha256` for the ordered replacement inventory. The unchanged control must match the reference.

For developer builds with the `replay` feature, retain the full log and put every `render interval totals` line covering the selected window in `intervals.log` beside `run.json`. Keep recording through the first interval report after the last selected frame. Use `require_interval_totals` as shown and verify timestamp coverage by eye. The checker reads these raw counts separately because one missing draw in 60 frames rounds to zero in the normal summary. Older builds without these totals are diagnostic only and cannot satisfy the v1 gate. Avoid inferring exact zero loss from rounded samples.

Keep the original timestamps, including their time zones. The capture meter reports once a second. The checker rejects out-of-order intervals, duplicates and gaps of two seconds or more. Such a gap can reflect a real stall or a missing sample. Preserve it for diagnosis. Include an `interval_review` object with `intervals` and `frames` counts from the full selected window to catch truncated evidence at either end.

### Investigating late geometry

Use a fresh private capture directory per run. A replay build records successful graphics pipeline keys in `phase-ready-graphics.txt` when the render phases finish loading. Compare these keys with earlier `capture: requested pipeline still unavailable` entries. The log records up to 128 distinct missing keys per process. A base miss can skip a draw. A quad mask miss can use the base pipeline and change coverage during a fade even if the draw counters stay clean. Flag both for review. Retain the interval counts and inspect the affected scene even when every expected key is present.

To test selective preloading, use `LARP_LAZY_PIPELINES=1` with `LARP_LAZY_DRAWN_REPLAY=1` in the candidate only, keeping lazy mode enabled in the control. This opt-in experiment replays recorded graphics pipelines that have draw or mask history. It requires a populated creation and shader history and respects the preload memory limits. Record the switch separately from graphics settings. Use independent copies of the same starting cache for a performance comparison. Check the selected, unresolved and skipped counts, startup time and memory pressure alongside the first-use results. Keep the feature off by default until matched visual and performance checks pass.

Exit code 2 indicates incomplete input or an error. Exit code 0 means a report was generated. It does not approve the candidate. Check `report.json` for coverage and flags. The side-by-side PNGs show reference, unchanged control and candidate from left to right. The heatmap highlights excess RGB error above the unchanged control. The report includes mean absolute RGB differences, luminance structural similarity, local errors, worst coordinates and optional temporal differences. Keep thresholds fixed across a comparison. They are review aids, especially near moving silhouettes.

Inspect original images, representative matched frames, every flagged region and temporal differences. Check geometry and silhouettes, texture detail, lighting, shadows, reflections, HUD and edge coverage. Verify the unchanged control and test a known visible defect such as an erased patch on a synthetic fixture. Document the evidence paths, findings, exclusions and unresolved differences. A noisy control or mismatched camera requires better capture alignment. Never accept a candidate merely because its errors fit a noisy baseline.

Include driving and city scenes for streaming, a fixed nighttime shoreline and slow pan for water glints, and high-contrast turns for ghosting and Frame Warp edges. Explicitly list untested scenes and hardware. Keep exact byte comparisons for deterministic GPU and CPU replay outputs. Require repeatable performance gains and visual correctness in the affected scenes before enabling any optimization by default.
