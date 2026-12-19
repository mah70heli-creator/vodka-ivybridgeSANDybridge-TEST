# Frame Warp experiments

VODKA uses NVIDIA NGX directly for Frame Warp. It looks for the optional `nvngx_latewarp.dll` at startup (available as a 1-click SHA-256-verified download in the launcher under **System → Runtimes**, or via `scripts/get-runtimes.ps1 -Components DLSSLATEWARP`). The Streamline Latewarp bridge is unnecessary.

Frame Warp stays off by default. Turn it on with `frame_warp = on` in `settings.ini` or use **F10 → Graphics → Reflex Frame Warp** while playing. It needs an NVIDIA RTX GPU, `nvngx_latewarp.dll` in `dlss/` or `streamline/` (or beside `vodka.exe`) and an active upscaler. It works alone and, experimentally, with DLSS Frame Generation. FSR and XeSS frame generation take no distortion field, so the warp pauses while either runs. **F10 → Advanced → Frame Warp reach** (`frame_warp_reach`, 1.0 to 4.0 degrees, default 1.9) caps the turn per frame before the third-person, vehicle, frame-rate and zoom limits. Values above 1.9 leave NGX's clean single-pass gather kernel and can smear screen edges.

## Attribution

- The online axis calibrator and trust gate are ported from `chasmlol/reflex2-framewarp-reshade`.
- The camera controls, mirrored margins and field experiment adapt [tomk134's fw4 patch](https://github.com/tomk134/vodka-fw/tree/02792df2492a711c77b4903384f251dcb30741f6) for VODKA's presentation path.
- The stick velocity predictor, the mouse slow-pan smoother, warp timing normalization, the slow-turn fade, the eased calibrator weight and the enabled-mode defaults are adapted from [tomk134/vodka-fw Build 21](https://github.com/tomk134/vodka-fw/blob/0ede3b2/patches/vodka-v0.7.3-framewarp.patch) (commit `0ede3b2`) by tomk134 (`tomgks#1371` on Fluxer). Both tomk134 sources are GPL-3.0-or-later, the same license as VODKA.

VODKA keeps its own analytic rotation field, fence-leased mirrored margin, warp work lifetime and tag-failure policy instead of the Build 21 inline versions. It does not include Build 21's draw ahead, truekeys mouse hook or 6x DLSS-G. It also clears all predictor state after a camera cut, reset or missed present. Build 21 kept the stick rate across a missed present.

## Defaults and overrides

The defaults below apply once Frame Warp is on. Set environment overrides before starting the process. Remove them and restart to restore defaults.

| Variable | Default | Effect |
| --- | --- | --- |
| `LARP_FRAME_WARP_ORBIT` | 0 | Scales third-person translation from 0 to 1. At 0 the warp turns the view around the eye: nothing inside the picture is uncovered, and near objects lean with the turn by at most the warp's angle. At 1 the eye orbits the inferred pivot and leaves a dotted strip beside the character. |
| `LARP_FRAME_WARP_PITCH` | 0 | Scales the predicted stick pitch from 0 to 1. A stick pushed sideways is rarely level, and a self-levelling third-person camera ignores that small pitch. Without this limit the warp shows a band without picture at the top or bottom of the screen. Mouse pitch and a newer view's measured pitch remain intact. |
| `LARP_FRAME_WARP_EDGE_PAD` | 96 | Mirrors color and depth at each edge before warping and crops afterward. Values are output pixels per edge, rounded down to multiples of 8 and capped at 256. `0` disables. Mirrored edges can briefly duplicate objects at the screen edge. |
| `LARP_FRAME_WARP_WITH_FG` | 1 | Warps the frame DLSS Frame Generation generates from. `0`, `off`, `false` or `no` pauses the warp while DLSS-G runs. |
| `LARP_FRAME_WARP_FG_FIELD` | 1 | With DLSS-G, tags a bidirectional distortion field so generation matches the warped picture to unwarped depth and motion vectors. Forces rotation only. `0`, `off`, `false` or `no` sends the warped picture without a field. |
| `LARP_FRAME_WARP_MAX_DEG` | 1.9 | The reach in degrees (0.5 to 15). Overrides `frame_warp_reach`. |
| `LARP_FRAME_WARP_INPUT_DELAY_MS` | 0 | Reads mouse input this many milliseconds before the warp (0 to 50). |
| `LARP_FRAME_WARP_TRACE` | unset | `1` logs every frame's observed, predicted and applied turn. |

At startup the log records the effective values in a `frame warp: effective tuning` line.

## Prediction

The warp turns each frame by the camera motion that arrives after the frame's input snapshot. A newer validated viewport from the render thread takes precedence. The remaining motion comes from the input device that last moved.

- **Stick.** The title eases and accelerates its stick camera, so no fixed gain follows it. The predictor instead uses the title camera's measured angular rate. The rate is smoothed over about 0.27 s below 4 deg/s and about 0.037 s above 40 deg/s. Each axis scales it by the current stick deflection against its mean over the last frame, capped at 1.25. Releasing or reversing an axis, a deflection below 0.02, a stick report older than 50 ms or a camera rate older than 150 ms predicts nothing. The stick needs no calibration.
- **Mouse.** The online calibrator learns the scale from the camera's own turns. Its weight eases in and out, so trust gained or lost on one frame cannot shake the prediction. Two or fewer unconsumed counts use the mouse's rate over its recent reports, which reads a slow pan evenly. Eight or more counts use the exact counts, which keeps flicks immediate. Values in between blend the two. The full F9 overlay shows when the mouse is calibrating.
- **Timing.** Each prediction is normalized to the smoothed time from input to warp. A warp that runs a few milliseconds early or late therefore leads by the usual amount. Turns slower than 1 deg/s fade out completely, and turns from 4 deg/s apply fully. The lead from very slow turns is not visible, but its jitter is.

A camera cut, look lock, menu, view switch or missed present clears the camera rate, stick mean, frame time, timing estimate, correction, orbit and mouse calibration.

## Status

With Frame Warp enabled, press **F9** until the full overlay appears. Check the Frame Warp status.

| F9 | Meaning |
| --- | --- |
| Angle in degrees, **Input age** and **Warp GPU time** | Warping. |
| `Ready` | Armed. The camera is still. |
| `Calibrating mouse` | Mouse input is in use and its scale is not yet known. |
| `Missing Frame Warp library` | `nvngx_latewarp.dll` was not found. |
| `NVIDIA feature failed` | NGX or feature 15 failed. This stays for the session. See the log. |
| `Incompatible frame generation` | FSR or XeSS frame generation is running. |
| `Off with frame generation` | DLSS-G is running and `LARP_FRAME_WARP_WITH_FG=0`. |
| `Warp rejected` | Streamline refused the distortion field. The warp pauses under DLSS-G until a resize. |
| `Off while stretched` | The picture is stretched to the window, which bypasses the warp. |

## Frame generation

The mirrored path tracks at most two padded sizes and eight in-flight descriptor ranges. An unsupported layout or busy range falls back to the original warp. A failed evaluation leaves the picture unwarped.

The field maps both directions between the original camera and the displayed camera. The depth and motion vectors stay in rendered coordinates. After the first field, stationary frames write zero offsets. A refused field disables corrected warping until resize or restart. If Streamline rejects the tags, that frame uses the ordinary presentation path and skips generation.

[NVIDIA's Reflex 2 guide](https://www.nvidia.com/en-us/geforce/news/reflex-2-the-finals-pc-latency-optimization-guide/) lists a compatibility restriction with DLSS Frame Generation. The field follows the [Streamline normalized UV example](https://github.com/NVIDIA-RTX/Streamline/blob/v2.14.16/docs/ProgrammingGuideDLSS_G.md#54-bidirectional-distortion-field-buffer-generation-code-sample). [Issue 63](https://github.com/NVIDIA-RTX/Streamline/issues/63) concerns how the plugin interprets non-unit motion scales. The combination remains experimental.

None of these settings changes the title's shader cache, pipeline blobs or warm manifest. `LARP_FRAME_WARP*` variables are runtime-only for the manifest. The two helper compute shaders compile on the first active warp.

## Verification

```powershell
cargo test --locked --offline -p larp-gpu --lib -- framewarp:: dlssfg::tests streamline::tests overlay::perf::tests pipeline::manifest::tests
cargo test --locked --offline -p larp-gpu --lib framewarp::field::tests::gpu_rotation_and_identity_match_reference -- --ignored --nocapture --test-threads=1
```

The second command requires an NVIDIA D3D12 adapter. It checks both directions at every texel and checks for stale offsets on the next frame. It runs independently of the game and DLSS-G.

For live checks, use the same camera turns, input device and resolution with one change per run. Compare controller slow, medium and fast pans, abrupt stops, reversals, vehicles and aiming. Compare mouse slow pans and flicks. Inspect HUD stability, screen edges, near characters, rapid direction reversals and stops. Test resizing, Alt-Tab, toggling **Reflex Frame Warp** and **Frame generation** under **F10 → Graphics**, and repeated changes in render size. Remove `nvngx_latewarp.dll` to check the failure status. Record allocation pressure and verify that generation resumes after a rejected frame. Check generation on a supported RTX 40 or newer card. Measure input-to-display latency independently. The F9 GPU timer covers the warp and any padding. It excludes the subsequent field pass and cannot measure end-to-end latency.
