# Changelog

## 0.8.1 - Launcher startup crash fix with mod proxies and native Ultrawide Auto resolution

**Upgrade from v0.8.0.** Keep your shader cache. Zero shader or runtime changes (all 25,904 verified programs and existing driver pipelines stay 100% warm).

### Launcher hotfixes
- **Ignore stray game mod proxy DLLs on Windows startup:** Restrict `vodka-launcher.exe` DLL loading strictly to Windows `System32` (`/DEPENDENTLOADFLAG:0x800` and process-local `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`) so third-party proxy DLLs such as `winmm.dll` (language patches, ViceHook, older unlockers) sitting beside `vodka.exe` no longer crash the launcher on startup, while child `vodka.exe` keeps normal DLL search so mods continue to work.
- **Keep native resolution for Auto + Ultrawide:** Stop forcing `LARP_RESOLUTION=3440x1440` when **Resolution** is set to **Auto** and **Ultrawide** is enabled on displays such as `3840x1600`, `5120x2160` and `5120x1440`, restoring native ultrawide output and `uw-options.ini` settings alongside matching VRAM estimates and resolution previews.

## 0.8.0 - Major CPU and VRAM gains, AMD RDNA 4 crash fixes, redesigned launcher and overlays

**Upgrade from v0.7.7.** Keep your shader cache. Across all 25,904 verified programs, 194 NVIDIA shader outputs (99.25% unchanged) and 9,073 to 9,863 AMD shader outputs (61.9% to 65.0% unchanged, due to the global AMD plain-branch terrain fix and ray-query hit guards) differ from v0.7.7, so compatible cached translations and driver pipelines stay reusable. Allow a brief first-launch pass to prepare the changed shaders and 13 updated ray-query replacement shaders.

### Launcher, overlays and controls
- Press **F9** for the redesigned compact translucent performance overlay: displayed FPS is the hero readout with real FPS beside it when Frame Generation is active, and both Compact and Full modes include a smoothed 12-second color-highlighted frame-time graph.
- Press **F10** for the compact translucent mouse-friendly in-game settings overlay (with TrueKeys and Alt-key mouse-capture fixes) to switch between **Graphics**, **Display**, **Controls**, **Key bindings** and **Advanced**. Adjust **Overlay Opacity** (`40%` to `100%`, default `80%`, alpha-blended across SDR, HDR10, scRGB and DLSS Frame Generation with smooth rounded corners), **F9 Position** (all four corners), and **F10 Size** (`75%` to `115%`) live under **Display**. Low-opacity text contrast and glyph backing now scale cleanly with **F10 Size**, **F9** stays visible whenever it does not overlap **F10**, and performance advice waits one extra sample at the frame cap before warning of a CPU or GPU bottleneck; press **F11** to dismiss warnings.
- On Windows, warn when the launcher and selected VODKA core come from different builds so portable updates offer a one-click switch to the matching bundled core (or keep a custom core) before automatic runtime installation, and clarify shader preparation CLI mismatch errors and navigation paths across all 13 locales.
- The redesigned single-window launcher opens with VODKA branding, the Dawn startup splash, and six distinct themes (**VODKA**, **Obsidian**, **Paper**, **Vice**, **Ocean** and **Leonida**) synced with the window chrome and in-game overlays across all 13 locales. Find resolution and HDR in **Settings → Display** and game, save and cache paths in **Settings → Launcher → Folders**.
- Profile JSON imports now name profiles from the JSON `"name"` field when present and report the exact invalid field and rejected value when validation fails. User-facing window titles and runtime messages now consistently display **VODKA**.
- In **Settings → Graphics**, choose **Console quality** (Series S, Series X or PS5 Pro) independently of the **Quality preset** (Max FPS, Performance, Balanced or Quality). **Undo** restores only the settings affected by the last console profile or preset change in the current session.
- Settings pages use one layout: presets on top, all settings below and an info panel that says what the selected setting does to FPS, VRAM and input lag. Open the **VRAM** card to see what uses the most and jump to that setting. **Trim to fit** appears when the total is too high.
- See the installed version and check for updates at the bottom left on every page.
- Automatically install missing runtimes recommended for your GPU. Review optional downloads and repair existing files under **System → Runtimes**.
- On Windows, **Auto** resolution accounts for the primary monitor and console profile. When reducing draw distance, keep object LOD at or above 0.5 unless the game already uses a lower value. Add a **120 FPS** cap.
- Pass `--console` to offline shader preparation so Series S prepares the same pipelines it uses in game. Clear stale frame generation overrides on Linux. At startup, rotate `launcher.log` to `launcher.log.1` when it exceeds 5 MiB.
- Add Windows checks for DXR and the page file under **System → Health → PC recommendations**, with an undoable NVAPI repair. Fix a false shader warning ([#3733](https://github.com/skuza-oss/vodka/issues/3733)) and show the exact `shader-replace` folder next to the selected executable when files are missing (@HombaGay420 [#3806](https://github.com/skuza-oss/vodka/pull/3806)).
- Accept verified mirror redirects to `lucia.st` ([#2490](https://github.com/skuza-oss/vodka/issues/2490)) and fall back to the matching GitHub release archive and checksums if a mirror update times out or fails (@HombaGay420 [#3956](https://github.com/skuza-oss/vodka/pull/3956), [#3937](https://github.com/skuza-oss/vodka/issues/3937)). Compare prerelease versions correctly so the launcher can update from a prerelease to the corresponding stable release. Handle UTF-8 byte order marks in launcher files.
- Map the exact center value of 128 to zero on both DualSense and DualShock 4 sticks over USB and Bluetooth. Return map navigation to the keyboard on a new key press after moving the mouse (@HombaGay420 via VGLALALA / @ddxsuperman [RDNA #323](https://github.com/VGLALALA/vodka-rdna/pull/323), [#4179](https://github.com/skuza-oss/vodka/issues/4179)).

### VRAM estimates and the Last run badge
- Show estimated VRAM use as a range rounded to one decimal place. The launcher and in-game advisor share a calibrated model in `vram-model.json`. It uses separate pool sizes for budgets below 10 GiB and budgets of 10 GiB or more.
- Account for internal and output megapixels separately. Adjust estimates for Ray Reconstruction, Frame Generation, Frame Warp, neural rendering, PS5 Pro detail, texture quality and AMD RDNA.
- For a matching GPU and settings, the **Last run** badge uses `vram-observed.json` to show measured peak usage against the available budget and whether the game encountered memory pressure.

### Ray-traced reflections, lighting and sharpening
- Turn `LARP_PINGPONG_EXCHANGE` off by default to fix doubled, smeared or ghosted reflections on NVIDIA Wave32 since v0.7.2 and the `CS_IrradianceCache_Shade` slowdown (@HombaGay420 [#2835](https://github.com/skuza-oss/vodka/pull/2835), reports [#2264](https://github.com/skuza-oss/vodka/issues/2264), [#2222](https://github.com/skuza-oss/vodka/issues/2222), [#2662](https://github.com/skuza-oss/vodka/issues/2662), [#2789](https://github.com/skuza-oss/vodka/issues/2789) and [#2185](https://github.com/skuza-oss/vodka/issues/2185)). Prevent `coalesce_exchanges` from moving `ReadOnly` loads ahead of a barrier.
- Restore light from distant streetlamps by sampling their profiles as cube arrays (PandaChanMan). Fix black squares in sunlight with corrected tile packing (nerofrizzy/Whiskey) and sun-shadow atlas sampling. Correct how underwater volumetric lighting divides work across columns (larp-more-better via recompdev/tequila).
- Preserve bright HDR highlights and bloom with RCAS and CAS. Add selectable **NVIDIA Image Scaling** (NIS) sharpening in linear HDR, including support for FSR without double sharpening.
- Correct Format 26 (`R11G11B10_FLOAT`) alias-pool accounting to prevent blue or cyan artifacts. Check overlapping tiled resources and synchronize reads and writes when textures share memory across formats (recompdev/tequila, ka1qux/Clancy and nerofrizzy).
- Resolve FSR inputs and finish mask copies before transitioning resources. Restore their previous states even when a dispatch fails or is skipped. Thanks to VGLALALA (@ddxsuperman) for [#3606](https://github.com/skuza-oss/vodka/pull/3606).
- Keep hair shadow sampling local to each NVIDIA Wave32 half while preserving the final reductions (motixo [#1850](https://github.com/skuza-oss/vodka/pull/1850)).
- Apply the AMD plain-branch rewrite (`br i1 (xor i1 c, true)` → swapped targets) across all AMD shaders to fix black terrain and stretched mud/ground geometry on RDNA GPUs while leaving NVIDIA unchanged (@silverspell03 [#3969](https://github.com/skuza-oss/vodka/pull/3969)).
- Guard all DXR committed-triangle ray-query getters behind `COMMITTED_TRIANGLE_HIT` in both the shader translator (slashkeyvalue via `vodka-rdna` / @ddxsuperman, ported by FrancescoGrazioso in [#2060](https://github.com/skuza-oss/vodka/pull/2060)) and across all 13 affected replacement compute shaders (38 sites, expanded from Vados2343 [#3699](https://github.com/skuza-oss/vodka/pull/3699) and LiquidChrist's RGD analysis) to prevent AMD RDNA 4 out-of-bounds ray-query GPU hangs and device losses.
- Fix dark, gray or patchy reflections in bathroom and full-length mirrors on NVIDIA and AMD when split lighting is on. The lighting and Phase 11 splits are enabled by default, and the mirror's temporal filter weights now carry over to the context that resolves it in the 2-way, 3-way and 4-way splits (@CHampppppppp [#3543](https://github.com/skuza-oss/vodka/pull/3543), report [#3270](https://github.com/skuza-oss/vodka/issues/3270)).

### DLSS 5 (openNR) and Frame Generation
- Restore openNR with native 2× DLSS Frame Generation on RTX 40. The guard checks the requested and active frame counts. With MFGUnlocker at 3× or 4×, openNR stays paused to avoid a known GPU hang (@HombaGay420 [#3790](https://github.com/skuza-oss/vodka/pull/3790), [#2435](https://github.com/skuza-oss/vodka/issues/2435) and [#3756](https://github.com/skuza-oss/vodka/issues/3756)). Return `nr/timing.rs` GPU timing logs to `DEBUG`.
- Use native DLSS Frame Generation on RTX 50 and native 2× on RTX 40 without loading MFGUnlocker. On RTX 20/30, choosing the INT8 path sets `LARP_DLSS_INT8_FG=1` without loading the unlocker ([#3798](https://github.com/skuza-oss/vodka/issues/3798)). Warn before launch when the combination will pause openNR ([#3797](https://github.com/skuza-oss/vodka/issues/3797)).
- On RTX 20/30, load DLSS Frame Generation with the game when **Unlock frame generation** or DLSS INT8 is selected, even while frame generation is off, so you can turn it on in **F10** without a restart. The launcher now includes the packages this needs in the recommended runtimes. If openNR is on and DLSS Frame Generation is not selected, the unlocker stays out. Switching to or from XeSS still needs a restart.
- **F10** now says when the selected frame generation cannot run and tracks actual live generation across DLSS, FSR and XeSS (clearing stale observations on pause, focus loss, resize or XeSS status errors). The row shows a warning such as **Restart required**, the info panel explains the reason and names a generator that works now, **Auto** shows the generator it uses, and a rate above the supported maximum shows the rate that really runs.
- Show the Frame Generation provider and estimated multiplier in the full F9 overlay. Stop Reflex sleeps and markers when Reflex is off. Delay recreating an unused DLSS Super Resolution standby while Ray Reconstruction is active (@Foam0 [#3238](https://github.com/skuza-oss/vodka/pull/3238)). Serialize the Ray Reconstruction conversion root signature on the host so Ray Reconstruction initializes cleanly under Proton (@hodenbaer [#4047](https://github.com/skuza-oss/vodka/pull/4047), [#4041](https://github.com/skuza-oss/vodka/issues/4041)).

### Runtime stability and memory
- Under Wine and Proton, prepare streamed texture views before use and synchronize ray-tracing acceleration structure copies to help prevent reported NVIDIA GPU hangs (@ddm-j and @vanya890, ported by XmYx in [#2424](https://github.com/skuza-oss/vodka/pull/2424)). Prefer the game window when creating the swap chain so tiny 1x1 native overlay or trainer windows cannot cause a white screen at startup (@HombaGay420 [#3996](https://github.com/skuza-oss/vodka/pull/3996), [#3989](https://github.com/skuza-oss/vodka/issues/3989)).
- Split oversized indirect trail and scattering dispatches so indirect compute work stays within D3D12's 65,535-group limit (@Vukolak, @CoverRat and @mirjomi [#4224](https://github.com/skuza-oss/vodka/pull/4224)) and flush pending barriers before recording indirect clamps (recompdev/tequila). Repair incomplete streamed 2D textures on complete reads (@Htaie [#4020](https://github.com/skuza-oss/vodka/pull/4020)), preserve unused descriptor ranges across bundle refills (@Htaie [#4007](https://github.com/skuza-oss/vodka/pull/4007)), identify comparison samplers via filter reduction bits for mip bias (@akaydesu [#4160](https://github.com/skuza-oss/vodka/pull/4160)), and retry failed zlib DirectStorage reads (up to 4 MiB) without the Windows file cache before falling back to buffered reads (@faisalkindi, recompdev/tequila [#8](https://github.com/recompdev/tequila/pull/8)).
- Fix the draw-record pool exhaustion crash at `+0x4f3fc13`. Expand the pool to 40,000 records and redirect overflow writes to thread-local scratch space. An affected draw may temporarily lack textures until its record is rebuilt (@sanleesam [#3802](https://github.com/skuza-oss/vodka/pull/3802)).
- Release idle sharpening textures when sharpening is disabled. For Frame Warp, this covers only the output, margin and distortion-field textures (@NebulaeTUT [#3741](https://github.com/skuza-oss/vodka/pull/3741)). Detect NVIDIA DXCache folders relocated through junctions or symbolic links (@HombaGay420 [#3816](https://github.com/skuza-oss/vodka/pull/3816)).
- Evict unmapped placed textures in batches to prevent memory buildup and stale texture flashes on long drives. Keep resources alive through pending work, retire slots in stages and clamp direct compute dispatches to 65,535 groups per axis (recompdev/tequila and larp-more-better).
- Use smaller geometry allocations on tight budgets. Correct ray-tracing spill handling and prevent traces from using unsubmitted acceleration structures (@necrobytes [#3295](https://github.com/skuza-oss/vodka/pull/3295)).
- Improve scratch reuse, 3D mip sizing, VRAM budget tracking, frame pacing and pipeline stall reporting (@andrewpozdnakov7-jpg, @hodenbaer and @Kal0s-design in [#3546](https://github.com/skuza-oss/vodka/pull/3546), [#3680](https://github.com/skuza-oss/vodka/pull/3680), [#3555](https://github.com/skuza-oss/vodka/pull/3555), [#3674](https://github.com/skuza-oss/vodka/pull/3674), [#3584](https://github.com/skuza-oss/vodka/pull/3584) and [#3685](https://github.com/skuza-oss/vodka/pull/3685)).
- Group command recording and close command lists on worker threads. Reuse descriptor and pipeline lookups, keep texture updates from invalidating unrelated buffer caches and refine worker scheduling (@andrewpozdnakov7-jpg [#3579](https://github.com/skuza-oss/vodka/pull/3579)). Reduce redundant DirectStorage wakeups and update Opus and XMA decoding.
- Major CPU, streaming and VRAM optimization pass: parallelize subrender lighting and post-pass splits with per-role viewport isolation and scene-UAV tracking (@uttogg [#3051](https://github.com/skuza-oss/vodka/pull/3051), @iPixzl [#3186](https://github.com/skuza-oss/vodka/pull/3186)), replace global descriptor-table mutex stalls with per-block RwLocks, batch promoted descriptor reads, optimize `WaitOnAddress` heap gates, list reset/translation, AVX2 SafeCopy/Opus SILK, and add adaptive NVAPI Reflex low-latency pausing when CPU-bound (`NvAPI_D3D_GetLatency`). Add single-pass CPU-readable mip-0 detiling and direct plain-file DirectStorage reads into held mip buffers (EmanuelErnesto, [larp-more-better #219](https://github.com/larp-more-better/larp-more-better/pull/219), GPL-3.0-or-later), per-slice mask tracking for streamed mip completions (@fantastic-candy [#2764](https://github.com/skuza-oss/vodka/pull/2764)), shared 4 KiB pager slot protection during pending DirectStorage writes (@v8816 [#4232](https://github.com/skuza-oss/vodka/pull/4232)), recycled `HostList` reset fast path and clean submission ranges (@lixonik [#4111](https://github.com/skuza-oss/vodka/pull/4111)), submission list reservation fix (@akaydesu [#4159](https://github.com/skuza-oss/vodka/pull/4159)), bounded 1,024-shard `texture_layout` CPU cache (joshdude/[PengVIn](https://git.gtahub.st/joshdude/PengVIn), GPL-3.0-or-later), re-entry-safe shadow refresh scratch reuse and fast range hashing (@Finesse9x [#4270](https://github.com/skuza-oss/vodka/pull/4270)), atomic descriptor-teardown registry filtering with overlap-safe claims (@QuantumOracle [#4088](https://github.com/skuza-oss/vodka/pull/4088)), and warm startup pipeline worker scaling (@liandraraiane [#2997](https://github.com/skuza-oss/vodka/pull/2997)). Add VRAM-aware copy-slab retirement, 2 MiB ray-tracing slabs, lazy depth-plane twins, small-buffer packing and faster VRAM pressure recovery.

### Preparation and diagnostics
- Skip previously prepared pipelines only after a driver cache check succeeds. Reuse shader validation across GPU profiles and limit lockfile hashing to shader dependencies. Release builds check shader keys and the replacement pack checksum. Trim large clean file-backed scan working sets once under RAM pressure during offline preparation so 16 GB and 32 GB systems avoid false `COMPILE_LIMIT` throttling.
- Improve GPU residency and allocation diagnostics (@icalx212 [#3693](https://github.com/skuza-oss/vodka/pull/3693)). Clarify the `LARP_FRAME_RATE=0` warning to document the valid 1 to 1000 FPS range. Release telemetry and experiments with asynchronous texture uploads, scoped barriers, heap placement and ray-tracing allocation remain opt-in.
- On Linux, check PCIe link width, upstream bridge width and CPU-visible VRAM (Resizable BAR) per supported GPU under **System → Health**, and strip ANSI formatting from launcher log search, highlighting and copied text while preserving raw diagnostic logs (adapted from joshdude/[PengVIn](https://git.gtahub.st/joshdude/PengVIn), GPL-3.0-or-later).
- Collect DRED breadcrumbs and page-fault reports once across generic GPU removal, relay-fence, DLSS/FSR Frame Generation and DLSS Neural Rendering failures without losing the removal reason or active submission lists when several threads fail together. Distinguish prebuilt vs title ray-tracing compactions and report free space per placed-buffer heap kind in memory summaries, and distinguish queue vs post-resume gaps in deferred-list traces (@YusufDemirtasGit [#3716](https://github.com/skuza-oss/vodka/pull/3716)).
- Align Streamline Reflex with NVIDIA's SDK, Tequila (`0704de8a`, `cbae3edd`) and LarpCity (`#4643`). Default `use_markers_to_optimize` off (`LARP_SL_REFLEX_MARKERS_OPT=1` opts in), end RenderSubmit before blocking flip-pacing waits, tightly bracket DXGI `Present()` with `PresentStart`/`PresentEnd`, rebase per-event-kind flip deadlines on missed blocking waits (`LARP_FLIP_REBASE=0` disables), and add opt-in missed frame-cap tick recovery on short waits (`LARP_FRAME_CATCH_UP=1`, @HombaGay420 and @iGlideForever [#4108](https://github.com/skuza-oss/vodka/pull/4108)). In the default `LARP_SL_REFLEX_SLEEP=auto` mode, bypass `slReflexSleep` during unlocked DLSS Frame Generation unless the Streamline limiter (`LARP_SL_REFLEX_LIMIT`) is active. Set `LARP_SL_REFLEX_SLEEP=1` to force sleep or `=0` to disable it. Add opt-in `RUNTIME_ONLY` diagnostics `LARP_SL_REFLEX_LIMIT`, `LARP_REFLEX_WITH_XEFG`, `LARP_PRESENT_MAX_INFLIGHT` and `LARP_D3D12_BG_MODE`, and surface significant Reflex sleeps and mismatch counters at `INFO`.

## 0.7.7 - Shareable profiles, Photo Mode PNGs and GPU-specific shader caching

**Upgrade from v0.7.6.** Keep the cache and allow one shader translation pass, pipeline preparation and a startup manifest refresh. VSH5 translations use new keys. Compatible driver PSO blobs remain reusable. With matching verified GPU profiles, future releases can keep unchanged shader outputs warm. Water replacements, pixel discard cleanup and Radeon translation changes can require new pipelines.

### Launcher, controls and captures
- Create, rename, switch, import and export settings profiles. Preserve local paths and DLC choices across profiles. Add profile strings in 13 locales (@kenmadev [#521](https://github.com/skuza-oss/vodka/pull/521)). Clarify preparation, texture bias, decoration, streaming and VRAM guidance.
- Log driver versions per adapter, query live Windows GPU scheduling status (@PowerGame2002 [#3192](https://github.com/skuza-oss/vodka/pull/3192)) and retry a reset update connection once before reading the body (@HombaGay420 [#2283](https://github.com/skuza-oss/vodka/pull/2283)).
- Tune sensitivity and response curves for each stick (@60un [#2812](https://github.com/skuza-oss/vodka/pull/2812)), respect Windows button swapping (@Kal0s-design [#1994](https://github.com/skuza-oss/vodka/pull/1994)) and correct XMA quantization extension bounds and accumulation (@blurzzd [#1020](https://github.com/skuza-oss/vodka/pull/1020)).
- Save full-resolution SDR PNGs from Photo Mode, including HDR10 conversion (@itzdaimy [#1756](https://github.com/skuza-oss/vodka/pull/1756)). Correct non-16:9 phone photo and thumbnail pitch (Aintor, [RDNA #118](https://github.com/VGLALALA/vodka-rdna/pull/118)).

### Translation, lighting and preparation
- Unify host and translator policy and effective settings for preparation and Play. Add checked per-profile output digests adapted from ka1qux / Clancy. Skip nested output during discovery (@fantastic-candy [#3028](https://github.com/skuza-oss/vodka/pull/3028)), distinguish cache activity in the startup banner and journal interrupted offline and startup PSO work (issue [#3182](https://github.com/skuza-oss/vodka/issues/3182)).
- Share water transmission code across the full grid and local-light tiles (@Elijah-J [#2585](https://github.com/skuza-oss/vodka/pull/2585)). Deduplicate pixel discards with identical conditions (@cesar51 [#2512](https://github.com/skuza-oss/vodka/pull/2512)). Retry over-budget root signatures one stage at a time where possible (@HombaGay420 [#2810](https://github.com/skuza-oss/vodka/pull/2810)). Extend coverage for the existing sun-tile guard (@ripsnortntear [#2571](https://github.com/skuza-oss/vodka/pull/2571)).
- Mask Wave32 pixel lane IDs on wider waves (popgirl993 via @LiquidChrist [#2573](https://github.com/skuza-oss/vodka/pull/2573)). Narrow the tinted-glass exception (@LiquidChrist [#1928](https://github.com/skuza-oss/vodka/pull/1928), EdouardSence [RDNA #87](https://github.com/VGLALALA/vodka-rdna/pull/87)). Skip empty joins by default on native AMD (Aintor / cool_fox, [RDNA #164](https://github.com/VGLALALA/vodka-rdna/pull/164)). Keep loop-exit and first-lane experiments opt-in (Aintor's [RDNA #159](https://github.com/VGLALALA/vodka-rdna/pull/159) proposal and cool_fox).
- Keep native rendering within stock host buffer budgets (@hodenbaer [#2451](https://github.com/skuza-oss/vodka/pull/2451)). Make lighting and Phase 11 splitting opt-in as a reflection mitigation (@HombaGay420 [#2751](https://github.com/skuza-oss/vodka/pull/2751), reports [#2696](https://github.com/skuza-oss/vodka/issues/2696) and [#2862](https://github.com/skuza-oss/vodka/issues/2862)). Add an optional fixed instance-list guard (@sanleesam [#3217](https://github.com/skuza-oss/vodka/pull/3217), report [#2700](https://github.com/skuza-oss/vodka/issues/2700)).

### GPU memory, pacing and stability
- Compact eligible prebuilt BLAS on native NVIDIA by default (ka1qux / Clancy), including eligible leased non-updatable compactable title BLAS spills. Track RT memory and use dedicated 4 MiB RT slabs. Release stale RT tables and streamline geometry retirement (@fantastic-candy [#2892](https://github.com/skuza-oss/vodka/pull/2892), [#2844](https://github.com/skuza-oss/vodka/pull/2844)). Retire late alias views (@hodenbaer [#1532](https://github.com/skuza-oss/vodka/pull/1532)).
- Replace bump-only 16 MiB copy slabs with slot-reusing 4 MiB producer-segregated slabs (`LARP_COPY_SLAB_REUSE`), GPU zero-fill on reuse, fence-retired freed slots, and dynamic per-bin `Bind` spare caps (`32 MiB` on tight cards) with two-window cold trimming. Isolate 16 MiB `CardGeometryTiles` heaps and 32 MiB small card heaps, unmap over-budget sparse tiles at 0.5 s, add elastic pager shrink ([#3521](https://github.com/skuza-oss/vodka/pull/3521)) and bounded pager refusal backoff, and allow opt-in AMD tiled aliasing (`LARP_ALIAS_SHARE=1`).
- Keep owned resources alive through delayed barriers and release recordings outside locks. Saturate subresource ends and validate cube ranges (mynzjerko and MrEikka / jaxe via ByBogdy). Reclaim descriptor snapshots and staging slots (@fantastic-candy [#2886](https://github.com/skuza-oss/vodka/pull/2886), [#2855](https://github.com/skuza-oss/vodka/pull/2855)).
- Use absolute frame-cap deadlines, fence frame-generation inputs, defer retirement after disabling FG (@fantastic-candy [#2918](https://github.com/skuza-oss/vodka/pull/2918)), recover XeSS, XeFG and Reflex state, and fence Frame Warp timing. Guard Neural Rendering sessions, GPU headroom and direct mode (report [#3123](https://github.com/skuza-oss/vodka/issues/3123)).
- Collect device-removal details without blocking a failed signal path (@HombaGay420 [#2752](https://github.com/skuza-oss/vodka/pull/2752)). Harden heap-corruption logging, spatial audio fallback and controller diagnostics.

### CPU, textures and storage
- Optimize CPU draw, descriptor, command-list, upload and audio hot paths (Waves 1-3 + LLVM PGO release build): L1 `StagedMemo`, batched stripe table snapshots, `TransientTableCache`, `FlatBundleCache`, `BundleRecordCache`, static-only Root Signature 1.1 `Sent` invalidation, empty thin-list short-circuit, ordered mixed barrier coalescing, restored async-compute overlap, single-flush `CopyBatch` / `CardClock`, adaptive `sendprep` splitting, batched texture descriptor remakes, persistent plain-ZLIB DirectStorage decode store (8 GiB cap), AVX2+FMA DSP convolver/FFT, `larp-opus` AVX2 RTCD, and 64-bit XMA SIMD decoding.
- Spread aligned texture reads across workers (ending3729 [RDNA #99](https://github.com/VGLALALA/vodka-rdna/pull/99)). Drain pending uploads in order (report [#2612](https://github.com/skuza-oss/vodka/issues/2612)), rotate texture checks and honor secondary sampler bias (@ilovetoscam [#1099](https://github.com/skuza-oss/vodka/pull/1099)). Reduce heap-range lock contention and cache per-list descriptor lookups.
- Account for uploads during preparation, streamline fixed-size command recording and batch adjacent DirectStorage writes (@fantastic-candy [#3009](https://github.com/skuza-oss/vodka/pull/3009), [#2737](https://github.com/skuza-oss/vodka/pull/2737), [#2826](https://github.com/skuza-oss/vodka/pull/2826)). Group scans, evict decoded data outside locks, retry allocation and retain scratch across bursts. Skip empty XMem clears.
- Trim idle bind and indirect buffers, reserve room on constrained cards and add optional copy slab bins (@likecrank-dotcom [#2008](https://github.com/skuza-oss/vodka/pull/2008)), CBV scratch reuse (@hodenbaer [#2469](https://github.com/skuza-oss/vodka/pull/2469)) and asynchronous command-list close.

Thanks to VGLALALA (@ddxsuperman) for maintaining [vodka-rdna](https://github.com/VGLALALA/vodka-rdna) and sharing the texture, capture and shader work above.

### RTX 3070 8 GB verification (Windows, driver 621.47, 6C/12T CPU)
- **VIrage `vodka-gate` (`1080q-60`, Series S, indoor shadows + downtown + 180 km/h `fast-drive`, clean mod-free PGO binaries, `shader_misses=0`):**
  - `jason-house`: **41.04 FPS** vs 38.58 FPS (**+6.4%**), 0 hitches >= 50 ms.
  - `vice-city-downtown-1`: **40.34 FPS** vs 37.88 FPS (**+6.5%**), p99 **35.74 ms** vs 36.87 ms, 0 hitches >= 50 ms.
  - `fast-drive` (180 km/h): **36.78 FPS** vs 32.55 FPS (**+13.0%**), p99 **42.88 ms** vs 59.20 ms (**-27.6%**), hitches >= 50 ms **10** vs 135 (**-92.6%**), hitches >= 100 ms **0** vs 6, worst frame **74.2 ms** vs 3,410.7 ms.
  - VRAM: `card_mb` median **5,655 MB** vs 6,572 MB (**-917 MB**), `Copies` peak **746 MB** vs 1,194 MB (**-448 MB**), `RayTracing` peak **391 MB** vs 729 MB (**-338 MB**), `Bind` peak **136 MB** vs 232 MB (**-96 MB**), **0 VRAM pressure events** (`+438 MB` min headroom vs 11 pressure events / `-56 MB` in v0.7.6).
- **Separate visual + MP4 video gate (`vodka-gate` + `vodka-rain-gate`, `shader_misses=0`):** Confirmed lit bathroom mirror reflections, clean open-water transmission (`#2585`), sharp highway signs (`#1099`), clean overcast rain reflections, and zero VRAM-full banner during downtown and fast-drive runs.

## 0.7.6 - Driving texture streaming & freeze fix, promoted-cache hardening, SMT/hybrid audio hardening, Auto Perf Alerts & stability fixes

**Upgrading from v0.7.2, v0.7.3, v0.7.4, or v0.7.5?** Keep your existing shader cache. v0.7.6 preserves **100% of existing CPU VSH5 shader translations and cached PSO blobs** with **zero full shader rebuild**.

### Driving texture streaming & freeze fix (`#1896`)
- **Stop fast-driving freezes and late texture pop-in without disabling deferred lists:** Fix CPU oversubscription and priority starvation between `subrender`, `larp-list-*` translators, `pipeline::make`, and DirectStorage/mip/texevent streaming workers on 6C-12T CPUs (and eliminate `LARP_DEFER_LISTS=0` workarounds).
  - Add Dekker-epoch priority inheritance in `pipeline::make` so requested pipelines run promptly without stranding compiler threads at elevated priority.
  - Elevate `Rewriting` writers in `thin.rs`, demote excess and external-queue translators, add copy/compute queue fairness, and add an opt-in topology-gated streaming-pressure shedding mode (`LARP_THIN_STREAM_YIELD=1`, off by default after VIrage A/B testing showed default-off delivers +7.2% `fast-drive` FPS and -41% severe hitches without extra RT/Bind VRAM retention).
  - Add urgent DirectStorage reader boost, bounded Win32 error 1450 retry, and decoded-cache reclamation under memory pressure. Thanks to [@Elijah-J](https://github.com/skuza-oss/vodka/pull/2619).

### CPU prep & frame-pacing overhaul (PIX-guided, zero shader rebuild)
- **Non-blocking async logger (`logging.rs`, `crash.rs`, `threads.rs`):** Move log formatting and stderr/file writes off the frame submission thread onto a bounded background drainer (`LARP_SYNC_LOG=1` to revert), with clean shutdown flush hooks across title exits and lock-free file-first SEH crash draining so console/file I/O stalls no longer hitch gameplay.
- **Bulk heap upload staging, pre-warmed query chunks & batched GPU detiling (`heapfeed.rs`, `query.rs`, `detile_gpu.rs`):** Stage sharded heap writes through a 256 KiB cached-RAM buffer into single contiguous write-combined copies, pool and reset D3D12 query chunks instead of creating/destroying resources mid-frame, and batch non-overlapping GPU detile dispatches with hoisted PSO/root-signature binding (`VODKA_BATCH_DETILE=0` kill-switch).
- **Coalesced copy-queue batches & lower submit-thread overhead (`host.rs`, `sendprep.rs`):** Coalesce upload copy batches within each submission phase, expand per-list held/used texture tracking caches (`HELD_LATELY` 2-way 128-slot, `USED_LATELY` 32-slot), gate diagnostic-only `sendprep` post-checks, and keep deferred command-list close as default (`LARP_DEFER_CLOSE=0` for eager close).
- **Faster promoted descriptor & raw SRV reuse (`draw.rs`, `descriptor/stage.rs`, `texevents.rs`):** Cache constant-record raw buffer SRVs with publication-aware placeholder retries, upgrade `PromotedStageCache` to 64 two-way MRU sets with live-prefix copies, and use inline `SmallVec` bundle cache keys to cut translator CPU overhead.

### HDR picture settings
- F10 now keeps core display, upscaling and performance settings on **Picture** and groups HDR, camera, screen effects, title render options and overlay settings on **HDR & FX**.
- Adjust **HDR peak brightness** (`hdr_peak_brightness`, 400 to 4000 nits), **black level** (`hdr_black_level`, 0 to 100), **brightness** (`hdr_brightness`, 0 to 100) and **HUD brightness** (`hdr_paper_white`, 80 to 500 nits) in `settings.ini`, the launcher or **F10 → HDR & FX**. F10 changes apply immediately. The launcher includes all 13 translations and dims the sliders while HDR10 is off. Thanks to [@somacoder](https://github.com/skuza-oss/vodka/pull/1287) for the controls and startup refresh.
- To address dim HDR at startup, the game receives a one-frame black level adjustment after the world starts drawing. Set `LARP_HDR_REFRESH=0` to disable it. The launcher clears inherited `LARP_HDR_PAPER_WHITE` values, so use the HUD brightness slider there.
- Thanks to [@hodenbaer](https://github.com/skuza-oss/vodka/pull/1538) for keeping paper white out of the pipeline cache identity. We extended this to `LARP_HDR_MAX_NITS` and `LARP_HDR_REFRESH`. These controls require no shader or PSO rebuild.

### Rendering, descriptor & GPU memory hardening
- **Fix 8 GB VRAM spill when using DLSS Ray Reconstruction (`dlss.rs`, `overlay/advisor.rs`):** On GPUs under 10 GiB DXGI budget (or under 1 GiB free budget), automatically release the fallback DLSS Super Resolution feature after 3 seconds of steady Ray Reconstruction instead of keeping both SR and RR permanently resident after pause-menu or cutscene fallbacks (with a 15-second thrash backoff, plus `LARP_DLSS_KEEP_SR=1|0` override). Also log a neutral startup/alert `config_fit` line in the runtime log to make VRAM budget triage instant.
- **Eliminate multi-second in-world NVIDIA DXCache freezes (`drivercache.rs`, `pipeline/make.rs`):** Warm-map and trim NVIDIA's driver shader cache at startup so the first uncached in-world pipeline no longer triggers a 4 to 12 second lazy DXCache mapping freeze during gameplay, wake the trimmer proactively, and bound in-world waits for uncached non-cull graphics pipelines while keeping startup and culling waits exact.
- **Fix split-lighting striping, banding, Phase 11 RT flag leak, and LPT wait convoys (`#2784`):** Default split-lighting sync to `Past46`, restore Part A2's retail `dil` predicate without clobbering B/C's `rdi`, clear Phase 11 Part A's leaked `gctx+0x1237c` RT-active flag, and schedule lighting producers ahead of Part C in both 4-way and 3-way modes to fix striping and banding over lit surfaces and prevent LPT wait convoys (`#2676`, `#2704`, `#2747`; may also address missing sunlight/shadows reports `#2690`/`#2820`/`#2696`, pending confirmation). Thanks to [@lixonik](https://github.com/skuza-oss/vodka/pull/2784).
- **Apply sun-tile unpromoted compute guard across all GPU vendors (`#2571`):** Remove the NVIDIA-only gate on the two 16x16 sun-tile compute shaders (`2f03a2df10503cef`, `9991e29feaa26e3e`) to address sun-tile black blocks on AMD and Intel GPUs (`#2516`, `#2436`, `#2206`) while leaving NVIDIA byte-identical (AMD and Intel translate those two compute shaders once on first launch). Thanks to [@ripsnortntear](https://github.com/skuza-oss/vodka/pull/2571).
- **Series S default Quality upscaler mode:** Default Series S `Auto` upscaling to **Quality** (2/3 scale, giving exact `1280x720` internal rendering at `1920x1080`) across DLSS, FSR, and XeSS while keeping strict 16-pixel reflection-buffer alignment (`#807`), explicit Performance (`960x544`), Series X defaults (`1920x1088` at 4K), and native TAAU unchanged.
- **Fix promoted-stage descriptor cache poisoning (`draw.rs`, `descriptor/host.rs`):** Never cache recoverable fallback placeholders, refused/gone views, or unready first-bind raw buffer SRVs in `table_srv_slot_cache` or `LARP_PROMOTED_STAGE_CACHE`, while keeping intentional descriptor-defined nulls fast. Synchronize dynamic descriptor accounting under the allocator lock, eliminate oversized bundle reservations, and add atomic peak-slot telemetry.
- **Descriptor & memory stability fixes:** Return unused held descriptor slots on batch completion (thanks to [@Anon0ne](https://github.com/skuza-oss/vodka/pull/2453), [#2454](https://github.com/skuza-oss/vodka/pull/2454)), clear stale descriptor table entries safely on release (thanks to [@BUZZARDGTA](https://github.com/skuza-oss/vodka/pull/2414)), harden host lease/pool lifetime and zero-DXGI-budget pressure guards (thanks to [@Vikitore11](https://github.com/skuza-oss/vodka/pull/2329), [#2327](https://github.com/skuza-oss/vodka/pull/2327), and [@HombaGay420](https://github.com/skuza-oss/vodka/pull/2311)), and add opt-in Wine/RADV command-allocator retirement (`LARP_ALLOCATOR_RESETS`, off by default on Windows; thanks to [@DevilRange](https://github.com/skuza-oss/vodka/pull/2375)).

### SMT & hybrid CPU audio hardening (`#416`)
- **Keep audio workers off E-cores and EcoQoS throttling:** Bind `larp-apu-*`, `larp-dsp-*`, and `larp XMA decoder` threads to fast/P-cores (`LARP_AUDIO_CORES=fast|primary|all`), apply Windows EcoQoS opt-out to audio pools and title `TIME_CRITICAL` audio threads, and size `Pool::Dsp` by physical fast core count to reduce wakeup contention on 6P+8E and 8C/16T CPUs. Add opt-in `LARP_AUDIO_MMCSS=1` (off by default to prevent hybrid/6C priority inversion, while preserving existing XMA `LARP_AUDIO_PRIORITY` behavior).

### Auto Perf Alerts (`F11`) & live `Limiter:` advisor
- **Live bottleneck & memory alerts:** Add an on-screen `Perf Alerts` banner (`Auto`, `Always`, `Off` in F10 and the launcher across all 13 locales; press `F11` to dismiss) and a live `Limiter:` readout in F9/F10 showing whether FPS is capped, GPU-bound, CPU-bound, VRAM/RAM-constrained, or waiting on shader compilation. `Auto` only alerts on sustained real impairment and avoids overlapping F9/F10 panels. Adapted from [Darner](https://github.com/TrustNo1/Darner) (`04007a3`, GPL-3.0-or-later).

### Reflex 2 Frame Warp, controls, launcher & regression guards
- **Launcher VRAM fit guide, Experimental badges & 1-click Trim-to-fit (13 locales):** Add GPU architecture detection, a shared VRAM fit estimator aligned with the in-game advisor, subtle context-sensitive `Experimental` / `Heavy VRAM` row badges, a segmented `Approx. VRAM fit` bar in Graphics & Performance, an inline dismissible `Trim to fit` helper with 1-click `Undo` on the Play card (never blocks Play, never touches the FPS cap), and a neutral `Config fit:` triage line in copied launcher diagnostics.
- **Reflex 2 Frame Warp (stays off by default):** Lazily initialize the unpadded NGX Latewarp backend only when needed, skip input sampling with zero cost when Frame Warp is off or blocked, and smooth right-stick jitter via pad-span velocity averaging and discontinuity guards. Thanks to [@tomk134](https://github.com/skuza-oss/vodka/pull/2629) ([#2633](https://github.com/skuza-oss/vodka/pull/2633)).
- **Fix intermittent HUD scaling loss when Windows loads the game at high ASLR addresses (`#2830`):** Search executable stub memory below the game image as well as above it (with wrapped negative RVAs) so HUD scaling and page-pool stubs still attach when Windows maps the image near the top of user address space. Thanks to [@60un](https://github.com/skuza-oss/vodka/pull/2830).
- **Launcher, crash diagnostics & community fixes:** Harden `shader-replace/` sidecar migration so custom/older packs are never mixed with mismatched sidecars (`#2623`), preserve primary same-child exception codes separately from terminal CRT abort codes in crash reports (`#2624`), and integrate community fixes for texevent worker sizing, spatial audio fallback, window state restore, MnK bindings, settings search, and DLSS 5 locale entries. Thanks to [@hodenbaer](https://github.com/skuza-oss/vodka/pull/2600) ([#2581](https://github.com/skuza-oss/vodka/pull/2581), [#2052](https://github.com/skuza-oss/vodka/pull/2052)), [@KelboLive](https://github.com/skuza-oss/vodka/pull/2625), [@BUZZARDGTA](https://github.com/skuza-oss/vodka/pull/2413), [@CHampppppppp](https://github.com/skuza-oss/vodka/pull/2608), and [@lenigmacedo](https://github.com/skuza-oss/vodka/pull/2520).
- **Deterministic regression gates:** Add unit/source guards for zero-`VirtualQuery` steady-state rain ticks (`rain.rs`), scoped buffer barriers (`barriers.rs`), and an automated release gate (`scripts/verify-release-gate.ps1`) with pinned VIrage v0.7.0 moving-route support.

## 0.7.5 - 1-click Reflex 2 Frame Warp runtime installer

**Upgrading from v0.7.2, v0.7.3, or v0.7.4?** Keep your existing shader cache. v0.7.5 preserves **100% of existing CPU VSH5 shader translations and cached PSO blobs** with **zero full shader rebuild**.

### 1-click Reflex 2 Frame Warp runtime (`nvngx_latewarp.dll`)
- **Get Runtimes integration:** Add `NVIDIA Reflex 2 Frame Warp 310.7` (`dlss-latewarp`, ~0.9 MB, NVIDIA Authenticode-signed `nvngx_latewarp.dll` 310.7.0.0 hosted on `skuza-oss/vodka-runtimes` and verified strictly by SHA-256) to **System -> Get Runtimes** in the launcher and to `scripts/get-runtimes.ps1` (`-Components DLSSLATEWARP`).
- **Automatic recommendation:** Enabling **Reflex 2 Frame Warp** on an NVIDIA RTX GPU now automatically includes `dlss-latewarp` in the launcher's recommended runtimes list so players can install it in one click.
- **Clearer guidance across all 13 locales:** Update the in-game F9/F10 missing-DLL status text, `docs/frame-warp.md`, and all 13 launcher translations to point directly to **Get Runtimes**.

## 0.7.4 - Zero-rebuild CPU & streaming overhaul, falling rain fix, Reflex 2 Frame Warp upgrade, MnK & stability fixes

**Upgrading from v0.7.2 or v0.7.3?** Keep your existing shader cache — v0.7.4 preserves **100% of existing CPU VSH5 shader translations and cached PSO blobs** with **zero full shader rebuild** (only the startup manifest index refreshes quickly on first launch from cached PSO blobs).

### Falling rain particles fix & opt-in Rain Fix
- **Fix missing falling rain streaks on promoted shaders:** Replace legacy D3D12 UAV barriers in `HostList::card_srv_padded()` and `HostList::card_constants_at()` with tightly scoped Enhanced Buffer Barriers (`shader_sync | SYNC_CLEAR_UAV | SYNC_COPY`, `ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST` for sources; `SYNC_DRAW | SYNC_ALL_SHADING` for direct-list `DATA_STATIC_WHILE_SET_AT_EXECUTE` destinations — no `SYNC_ALL` or `ACCESS_COMMON` full-GPU drains) so 4-byte GPU-written weather particle counters are visible to `CopyBufferRegion`. Also handle raw-SRV reinterpretation of shape-10 typed buffers in `draw.rs`. Verified live on stock shaders with full airborne rain streaks and splashes.
- **Opt-in Rain Fix (`LARP_RAIN_FIX`, off by default):** Add a live F10 / launcher toggle (all 13 locales) that remaps non-mission seasonal wet weather presets to working rainy presets and keeps falling-rain intensity synchronized with weather blends while preserving scripted mission/cutscene weather and external FX overrides. Cache verified committed memory regions in a 16-slot `MappedCache` (invalidated on root pointer changes) so steady-state weather ticks make zero `VirtualQuery` syscalls and avoid Windows VAD lock contention (**35.90 FPS / 99% GPU** vs **35.80 FPS / 98% GPU** off on `city-spin`). Ported from [#2326](https://github.com/skuza-oss/vodka/pull/2326) (originally [#1652](https://github.com/skuza-oss/vodka/pull/1652) by `@kGierek`, adapted from Enlil / KetcappDev).

### Reflex 2 Frame Warp upgrade (Experimental, off by default)
- **Adaptive controller & mouse prediction:** Replace fixed-gain right-stick calibrators with adaptive `cam_rate` velocity tracking, smooth slow-pan mouse velocity blending, `even`/`span` timing normalization, `slow_fade` deadband, input-delay parity, and hardened reset/reversal suppression. Eliminates `"calibrating camera..."` dropouts on eased controller pans.
- **Sane opt-in defaults & DLSS Frame Generation pairing:** Keep `frame_warp` off by default, while enabling `WITH_FG`, `FG_FIELD`, pure-rotation `ORBIT=0`, `PITCH=0`, and 96 px mirrored `EDGE_PAD` when opted in (all remain env-overridable) on top of VODKA's analytic `RotationField` (`field.rs`), bounded fence-leased `margin.rs`, and strict Streamline tag-failure guards.
- **Live F10, reach control & honest telemetry:** Expose **Reflex 2 Frame Warp** and **Frame Warp reach** (`1.0°–4.0°`, default `1.9°`, `LARP_FRAME_WARP_MAX_DEG`) live in F10 and the launcher, unblock Frame Warp alongside 2×/3×/4× DLSS Frame Generation (keeping FSR/XeSS FG blocked with localized hints across all 13 locales), and show exact `WarpState` status in F9/F10.
- Adapted from [tomk134/vodka-fw](https://github.com/tomk134/vodka-fw) (Build 21, `0ede3b2`, GPL-3.0-or-later). Thanks to `tomk134` (`tomgks#1371`).

### CPU, streaming, ray tracing & audio performance (zero cache rebuild)
- **Command recording & draw hot paths:** Lock-free `List::state` and direct `thin::translate()` dispatch, 16-shard `LIST_COUNTERS`, stack `BARRIER_GROUPS`, `PromotedStageCache` with direct-CBV and cross-slot invalidation, yielding `read_record` spin budget (`128` spins with yield at `64`, adapted from `larpcity/larp#1419`), lock-free `HostHeap` bitsets (`larpcity/larp#888`), and `replay.rs` dirty fast-path.
- **Render-phase scheduling & 8C/16T audio stability:** Restore `Auto` `subrender_workers` in the launcher (preserving 6C/12T core-aware worker scaling), 4,096-slot `track_cell`, and Dynamic LPT scheduling + 4-way Lighting & Phase 11 splits + critical-path priority boost (`ABOVE_NORMAL` default, strictly below `+2` Opus/DSP & `+15` XMA/mixer) with CET-safe stubs and drain guards (adapted from `larp-more-better` / `cuddlyblanket/larp-frontier`, GPL-3.0-or-later). Restore `(logical / 4).clamp(1, 4)` Opus worker scaling and extend streaming/submission guardrails (`mips`, `dstorage`, `sendprep`) through `<= 16T` to eliminate audio crackling and `prep_ms` priority inversion on 8C/16T CPUs.
- **D3D12 host, RT/BVH & memory:** Lock-free `titleviews` seqlock + `SectionIndex`, release `safecopy::Step` elision (`larpcity/larp#1260`), non-target `TARGET_VIEW_EPOCH` filtering, collapsed `Host::submit` scans, `boost_mmcss_games` guard, sharded `heaps::POOLS`, single-pass RT `heap_structures` + 4-entry live cache + batched `publish_builds` + scoped UAV barriers (`larpcity/larp#6757`) + BVH TLS scratch, 3-level 64 KiB `PageBits` radix table in `watch.rs`, and opt-in `LARP_HEAP_DIRECT=1` direct GPU upload path (thanks to `@ddxsuperman` / `VGLALALA/vodka-rdna#79`).
- **Streaming, audio, HLE & build:** DirectStorage fast-driving starvation fix + 16-shard index + over-cap CRC32 skip, 6C/8C-safe FIFO sharded `texevents` + bounded mip/detile pools, Stream Pager refusal yield + bounded LIFO `WarmPool` + off-lock `VirtualFree` (`larpcity/larp#6659`, `#6758`), 32-shard `xmem` registry, shared-read XMA heap + active-slot bitsets + lock-free XApu slots + bit-exact AVX2 XMA FFT/overlap-add, default EcoQoS disable (`LARP_DISABLE_ECOQOS=0` to opt out) with independent `IGNORE_TIMER_RESOLUTION` fallback so the 5.3 ms audio mixer never silently loses timer-throttling opt-out, and release `codegen-units = 1`.

### Controls, display, stability & launcher UX
- **Keyboard & mouse fixes (`#1380`):** Discriminate safe-drilling from weightlifting via the drill control signature (adapted from `@Strykus` PR `#1084`) so gym clicks respond immediately while safe drills keep smooth analog pressure and survive transient F10/pause overlays; clarify the default `V` binding as **Map / View** with Quick Navigation (`D-Pad Down` + `Space`) and `F7` camera hints across all 13 locales; add NPC dialogue prompt/input regression coverage across Standard, Classic, and custom layouts.
- **Hardening & diagnostics (adapted from [Beer-by-Foxhound](https://github.com/readmet3xt-lab/Beer-by-Foxhound), GPL-3.0-or-later):**
  - Alt+Enter DXGI fullscreen hardening & automatic exclusive-fullscreen recovery across both plain and Streamline-wrapped DXGI factories (`b001b2f`).
  - Native 5K2K (`5120×2160`) indirect final-gather lighting split `SPLIT = 6` (`1f0317d`).
  - Controller **View + Menu** chord to toggle the in-game F10 overlay (`58ac30e`).
  - Process & system RAM/commit telemetry (`ram_mb`, `committed_mb`, `pc_ram_free_mb`, `pc_commit_free_mb`) in the 30-second `cardmem` summary (`8605958`).
  - Named camera-hook `abort_lost_return` crash logging to tracing and `crashes.log` (`9b40356`).
  - Atomic `settings.ini` and `bindings.ini` persist retry on transient Windows antivirus `PermissionDenied` locks (`7cfbd14`).
  - Deterministic `prepare-shaders` skipped-shader breakdown by normalized reason with hash prefixes (`3a862ed`).
- **Launcher, DLSS 5 & localization:** Add Japanese (`ja`) localization (bringing total to 13 languages), DLSS 5 **25%** scale preset, workstation RTX DLSS 5 support (`#2255`), and 18 zero-rebuild community PRs covering shader discovery, streaming, Windows checks, and Linux launcher scripts.

## 0.7.3 - Zero-rebuild RTX 40 tile fix, all-RTX DLSS 5, streaming & CPU pacing, unified Linux launcher

**Upgrading from v0.7.2?** Keep your existing shader cache — v0.7.3 preserves all v0.7.2 CPU shader translations and cached pipelines with **zero full shader rebuild** (only the two guarded NVIDIA sun-tile compute pipelines compile once in milliseconds and stay cached).

**Upgrading straight from v0.7.1 via the launcher?** v0.7.3 automatically restores any missing promoted shader sidecar files skipped by the older v0.7.1 updater on startup and before launch.

### RTX 40 dark 16×16 tile hotfix & `shader-replace/` protection
- Route the two affected NVIDIA sun-tile compute shaders (`2f03a2df10503cef` depth processor and `9991e29feaa26e3e` sun-tile classifier) through unpromoted bindings (`lean = true`) on NVIDIA without altering global shader translations or rebuilding the rest of the pipeline cache, keeping v0.7.2's promoted-binding FPS gains everywhere else. Thanks to `@PandaChanMan` for isolating `2f03a2df10503cef`.
- Fix promoted-binding runtime cache and write-ordering bugs in `draw.rs` and `host.rs`: expire CPU-padded piece snapshots on GPU writes, use exact range-aware pending-write overlap checks for same-list GPU writes, prevent unrelated barriers from forcing uncached CBV copies, and refresh texture readiness without evicting cached buffer descriptors.
- Harden `shader-replace/` integrity end-to-end: reject incompatible resource dimensions, conflicting shift fields, corrupt bundled DXIL, and mismatched promoted sidecars at runtime; verify the bundled pack against its SHA-256 fingerprint in PC Setup; quarantine stale files with rollback on update failure; auto-restore missing v0.7.2+ promoted sidecars on upgrades from v0.7.1; and use a safe explicit sidecar allowlist for future launcher updates.

### Experimental DLSS 5 Neural Rendering on all RTX GPUs (RTX 20 / 30 / 40 / 50)
- Add a dual native Neural Rendering backend (opt-in, off by default):
  - **RTX 50:** Uses NVIDIA's signed NGX runtime (`dlss/nvngx_dlssnr.dll`).
  - **RTX 20 / 30 / 40:** Uses a strict SHA-256-pinned direct openNR compatibility loader (`dlss-nr-compat/nvngx_dlssnr.dll`, `310.9.16.0`, requires NVIDIA driver 610.88+ and native Windows) with zero global Authenticode weakening and no OptiScaler proxy.
- Wire optional 1-click **DLSS 5 Neural Rendering** downloads into **Get Runtimes**, extracting only the SHA-256-verified DLL for each backend. Updated launcher UI, F10 overlay text, and all 12 translations.
- Thanks to [clshortfuse](https://github.com/clshortfuse/openNR) for openNR, [ShyVortex](https://github.com/ShyVortex/dlss-unlocked/releases/tag/NR-v0.10.11) for the packaged binaries, and `@Git-Uzair` / `@morphberry` for the earlier compatibility investigation.

### Streaming, driving stutter & CPU/frame-pacing improvements
- **GPU detile scratch pool (`#1310`):** Expand card-heap scratch arenas to 16 MiB (covering 4096×4096 BC7 mips), add VRAM-aware burst caps, fix the arena re-pinning livelock across in-flight frames, and trim idle arenas. Add opt-in `VODKA_BATCH_DETILE=1` wave batching.
- **2× faster BCPack decompression (`#470`):** Integrate pinned `fast-bcpack 0.2.0` with byte-identical `dstorage` cache keys and batched `store.rs` writes (16 MiB cap). Thanks to [SergeAx](https://github.com/skuza-oss/vodka/pull/470).
- **DirectStorage & mip maintenance:** Add up to two below-normal overflow burst workers on ≤12-thread CPUs, convert the mip map lock to `RwLock` with atomic kept-byte tracking, default mip compaction to background worker slices with deadline cursor advancement, and offload GPU heap teardown to `larp-heap-release` (capped at 256 MiB pending and bypassed under memory pressure).
- **CPU scheduling & `thin_wait_ms` tail latency (`#2091`):** Switch command-list translator priority to demand-driven inheritance (`PriorityMode::Demand`) so translators stop preempting title workers on CPU-bound rigs, enable early-priority and largest-first dispatch by default (`WORKER_QUANTUM=1`), move `back_list()` off the queue lock, and apply core-aware subrender worker defaults (6 on ≤12T, 7 on 14T, 8 on ≥16T). Matched prologue tests on Ryzen 5 7600 + RTX 3070 measured **+4.4% heavy-scene FPS, −14.3% median p99 frame time, and −34 MiB Bind VRAM** vs v0.7.2.
- **Host D3D12 barriers & descriptor safety:** Fix descriptor sweep publication timestamp ordering, reduce barrier/cleanup allocations, and add opt-in `VODKA_SCOPED_BARRIERS=1` scoped waits (adapted from [@frizzynero](https://github.com/nerofrizzy)'s Whiskey work).

### Audio, Linux & stability
- **Unified cross-platform Linux launcher:** Retire the legacy Python/Tk `linux/launcher.py` and make the shared Tauri `vodka-launcher` the single launcher on Windows and Linux (preserving `run.sh`, `common.sh`, Proton logging, and settings migration). Thanks to [dim-ghub](https://github.com/skuza-oss/vodka/pull/1820).
- **SMT audio stability (`#416`):** Fix XMA buffer lifetime, atomic context updates, independently pinned decoder input ranges, and strict overlap rejection so synchronous audio notifications no longer stall the mixer.
- **Proton/Wine watchdog diagnostics (`#1889`):** Add opt-in `LARP_TITLE_WATCHDOG=lock-retry` backoff and semaphore diagnostics.
- **RDNA review:** Reviewed [vodka-rdna](https://github.com/VGLALALA/vodka-rdna) through `v1.4.1-pre.2` (`20b03d55`) and confirmed existing VRAM pressure and ray-tracing lifetime changes remain covered. Thanks to `@ddxsuperman` (VGLALALA).

## 0.7.2 - Launcher redesign, shader performance, memory use and ray tracing stability

**Upgrading from v0.7.1 on Windows?** Run `VODKA-Setup.exe` or extract the full `vodka-win64.zip`, including `shader-replace/`. The v0.7.1 updater skips the new shader binding files. If you already used it, v0.7.2 automatically uses translated shaders for incomplete replacements. Install the full package to restore all four optimized shaders.

The v0.7.2 launcher includes `.cbvs`, `.srvs`, `.tsrvs` and `.tuavs` in future updates and checks for missing files. The Linux archive includes them too.

### GPU and shader performance
- Bind eligible shader resources directly through the D3D12 root signature. Set `LARP_PROMOTE_BINDINGS=0` to disable promotion. Update four replacement compute shaders and their binding sidecars to match. Thanks to [@frizzynero](https://github.com/nerofrizzy) for the direct bindings and shader work in [Whiskey v0.1.1](https://github.com/nerofrizzy/Whiskey/releases/tag/v0.1.1).
- Share constant buffers across command lists through `CardConstPool`. Keep at most 32 MiB of spare buffers and cache up to 48 lightweight lists per queue type. This avoids roughly 600 MiB of extra Bind VRAM seen with per-list buffers in development tests.
- Recover early depth testing for eligible pixel shaders (`LARP_EARLY_DEPTH_RECOVER`). Select compiler profiles per shader and skip wave and lighting work when no lane needs it.
- Pair lanes in selected shadow shaders. Thanks to [megafist-dragon](https://github.com/skuza-oss/vodka/pull/468) for the local shadow work and @frizzynero for the paired versions.
- Combine adjacent texture transitions and compatible barriers on the same command list (`LARP_TRANSITION_RUNS` and `LARP_COALESCE_LIST_BARRIERS`). Track each depth texture and its color copy separately so writing one pair leaves unrelated copies in sync.
- Read consecutive `s_buffer_load` values in groups of up to four while preserving address wraparound. Adapted from [Arkenoz](https://github.com/skuza-oss/vodka/pull/1088).
- Restore shader compiler settings after a translation failure so the next shader on the same worker starts with its own settings. Thanks to [hodenbaer](https://github.com/skuza-oss/vodka/pull/1505).
- Store promoted bindings in the VSH5 shader cache and check each entry against a BLAKE3 digest before loading it. Upgrading from 0.7.1 rebuilds CPU shader translations once. Keep your existing cache.

### VRAM, memory and streaming
- Check streamed memory releases against the pages actually committed. Thanks to [borxR](https://github.com/skuza-oss/vodka/pull/1689).
- Limit the pager to 64 MiB of returned pages by default on PCs with 16 GiB of RAM or less. Trim spare heaps sooner on systems with less RAM. Thanks to [JamesCicada](https://github.com/skuza-oss/vodka/pull/1675).
- Compact textures only when a fuller heap in the same pool has room for them. Skip repeatedly refused moves without holding up other textures. Thanks to [JamesCicada](https://github.com/skuza-oss/vodka/pull/1675), [hodenbaer](https://github.com/skuza-oss/vodka/pull/1580) and [HailLucifer666](https://github.com/skuza-oss/vodka/pull/1678).
- Let streaming pressure reach level 4 when VRAM use exceeds the budget. This allows nearby textures to drop detail under pressure and releases eligible spare heaps after one second of inactivity. Thanks to [allanmst4-source](https://github.com/skuza-oss/vodka/issues/1905) for the RX 6600M report, [Testgithub-cpu](https://github.com/skuza-oss/vodka/pull/1377), [hodenbaer](https://github.com/skuza-oss/vodka/pull/1541) and [VGLALALA](https://github.com/VGLALALA/vodka-rdna/releases/tag/v1.4.1-pre.1).
- Check for cold NVIDIA driver cache pages after bursts of pipeline compilation during gameplay on Windows. Trimming these pages frees RAM and leaves the cache files on disk intact.
- Set `LARP_DSTORAGE_PRIORITY=match` to let storage workers match the command list translators' priority. Set `LARP_ADAPTIVE_MIP_LIMITS=1` to adjust texture job limits together when frames fall behind. Both options are off by default. Thanks to [marquezinii](https://github.com/skuza-oss/vodka/pull/1276) for the priority change and [adaptive limits](https://github.com/skuza-oss/vodka/pull/1296).
- Add opt-in tests for preloading cutscene and related pipelines (`LARP_CUT_PSO_PRELOAD=1` and `LARP_WARM_SIBLINGS=1`), splitting descriptor cleanup across passes (`LARP_STRIPED_SWEEP=1`) and reusing spare space at the end of upload buffers (`LARP_UPLOAD_TAILS=1`).

### Ray tracing and D3D12 stability
- Keep each generation of ray tracing data unchanged and available while the GPU can still use it. Publish a rebuilt top-level acceleration structure only after its GPU fence completes. Restore missing UAV barriers around geometry decoding, builds and copies. Thanks to [Bebew31](https://github.com/skuza-oss/vodka/issues/1568) for the RX 7900 XTX report.
- Release replaced GPU heaps after dropping the allocation lock so other workers can continue while the driver frees memory. Thanks to [VGLALALA](https://github.com/skuza-oss/vodka/pull/1644), [Yahiake](https://github.com/larpcity/larp/pull/6276) and [VictoryX-dev](https://github.com/VictoryX-dev/Revive/pull/110).
- Thanks to [@ddxsuperman (VGLALALA)](https://github.com/VGLALALA) for the ray tracing lifetime, barrier and VRAM pressure work in vodka-rdna. Reviewed [v1.4.1-pre.1](https://github.com/VGLALALA/vodka-rdna/releases/tag/v1.4.1-pre.1) (`9cd83d07`) and [main at `098203d4`](https://github.com/VGLALALA/vodka-rdna/commit/098203d4).
- Skip compaction of updatable ray tracing structures on NVIDIA under Wine and Proton. Thanks to [lysergia25](https://github.com/larpcity/larp/pull/6204) and [dekrom](https://github.com/larpcity/larp/pull/4021).
- Release DXIL validator COM objects before unloading their DLL. Thanks to [Assaf112](https://github.com/skuza-oss/vodka/pull/1711).
- Use the correct D3D12 layout values when mapping barriers for compute command lists. Thanks to [kench3n](https://github.com/skuza-oss/vodka/pull/1659).

### Experimental DLSS 5 Neural Rendering
- Add Neural Rendering for GeForce RTX 50 cards on native Windows. It is disabled by default and costs FPS and VRAM. Enable DLSS, FSR or XeSS upscaling and supply an NVIDIA-signed `dlss/nvngx_dlssnr.dll` locally. VODKA does not bundle or download the model.
- Render to a separate output texture, handle HDR10 highlights in the conversion shaders and preserve Frame Warp. Adjust Neural Rendering in the launcher or F10 in all 12 languages. GPU timing stays local. Neural Rendering sends no remote telemetry.
- Adapted from [bangforyourbuck-sudo](https://github.com/skuza-oss/vodka/pull/479) with capability checks, debouncing of settings changes and local timing from [somacoder](https://github.com/skuza-oss/vodka/pull/272). Thanks to [Git-Uzair](https://github.com/larpcity/larp/pull/579) and [morphberry](https://github.com/larpcity/larp/pull/3157) for the original work, [Giuseppe Barchetta (giuseppe99barchetta)](https://github.com/larpcity/larp/pull/3190) for HDR and [Jx275](https://github.com/larpcity/larp/pull/5231) for resolution scaling.

### Launcher and Linux
- Guide first-run setup through folder checks, save imports and shader preparation. See what still needs attention on Play, search Settings and check conflicting bindings. The redesigned launcher is available in all 12 languages.
- Check your PC and installed components in System. Preview save slots before importing, back up saves and restore a previous backup from Saves.
- Filter Logs, see recovery steps on Play after a crash and review diagnostics with private details redacted locally.
- Add a Quick Play desktop shortcut, remember window placement between launches and open Fluxer and Ko-fi from the sidebar.
- Share the Windows Tauri launcher with an optional native Linux preview. Platform adapters handle paths, setup and launching through Proton or Wine. Tk remains the default on Linux. In archives that include the preview, run `./vodka-launcher-native` to try it. Adapted from [dim-ghub](https://github.com/skuza-oss/vodka/pull/1820).
- Guard the launcher's Update action while another operation is running. Keep a `last-run.log` when Proton drops console output. Override the log path with `LARP_LOG_FILE`. Thanks to YusufDemirtasGit for the [updater](https://github.com/skuza-oss/vodka/pull/1898) and [Proton logging](https://github.com/skuza-oss/vodka/pull/1890) changes.
- Reuse the warm pipeline list after changing the frame rate cap or memory logging. Thanks to [sanleesam](https://github.com/skuza-oss/vodka/pull/1873).

### Keyboard and controls
- Keep actions reachable when `AutoPadLayout` would assign the same key twice. The launcher and game now read older custom bindings literally unless the file explicitly enables automatic layout changes.
- Keep the current action and prompt until you release a held key if a layout rescan would move it.
- Recover each key separately after closing F10. Limit how long a missed release can block that key while letting unrelated keys work immediately.

### Prologue measurements (diagnostic)

Ryzen 5 7600 and RTX 3070 8 GiB at 1080p with DLSS Quality, hardware ray tracing, a 60 FPS cap and frame generation off. We compared two candidate runs with a saved v0.7.1 run. Times start at the first DLSS frame.

| Scene | v0.7.1 FPS | v0.7.2 median FPS | Second run (F1_02) FPS | Mean GPU busy time per frame, baseline to candidate median |
| --- | ---: | ---: | ---: | ---: |
| Prologue, 15–75 s | 52.07 | 56.42 (+8.4%) | 56.77 (+9.0%) | 19.12 → 16.63 ms (−13.0%) |
| Heavy exterior, 15–40 s | 45.44 | 51.44 (+13.2%) | 52.20 (+14.9%) | 21.81 → 18.53 ms (−15.1%) |

Peak VRAM stayed close to v0.7.1. The second run used 6,880 MiB overall and 144 MiB for Bind, compared with 6,889 MiB and 142 MiB on v0.7.1. The first run peaked at 6,910 MiB overall and 153 MiB for Bind.

**These results are preliminary.** Both runs had outstanding pipelines and the separate visual check dropped an indirect execution. We couldn’t confirm matching rendering. The first run’s 1% low fell from 32.72 to 28.37 FPS and the second reached 33.87 FPS. Peak resident RAM rose from 10,317 MiB to 21,973 and 18,438 MiB. These runs don’t establish a repeatable performance gain.

## 0.7.1 - Particle fix, Linux launcher, shader preparation and stability

### Startup, streaming and audio
- Keep the previous complete texture visible if an in-place detail change runs out of GPU memory or fails to load every requested array slice. A complete later read can restore missing levels.
- Show a launcher hint when repeated zero-filled archive reads precede the matching game crash. Thanks to [sabir00311](https://github.com/skuza-oss/vodka/issues/1346) for the bridge report.
- Reject inconsistent or oversized save reads before returning data to the game. Thanks to [borxR](https://github.com/skuza-oss/vodka/pull/1324).
- Show the missing DLL and function in the launcher when a fatal import error stops Play. Thanks to [YCX81](https://github.com/skuza-oss/vodka/pull/1327).
- Stop before gameplay if Direct3D 12 initialization fails. The launcher reports the device error and distinguishes missing enhanced barriers from a failed capability query.
- Preserve the untouched end of an archive read when a verified retry returns fewer bytes than the failed decode.
- Reserve space for early game allocations on Windows and release it on demand. If Windows denies access to NVIDIA's model cache, skip Streamline initialization and keep DLSS upscaling available. Thanks to [DriifterSelf](https://github.com/larpcity/larp/pull/736) and timorjay (#979).
- Count uncompressed file reads against the streaming memory limit. Reuse bounded scratch buffers and command storage between requests. Thanks to [eyyun](https://github.com/larpcity/larp/pull/1544), [suicidal](https://github.com/larpcity/larp/pull/1984) and [erdtreefaithful](https://github.com/larpcity/larp/pull/339).
- Avoid dropping texture detail while the streaming pool is growing to meet demand. Read back only uploaded texture levels and slices, including when textures move. Skip optional cache cleanup when a streaming worker is busy. Thanks to Ki4o112 (#1199, #962).
- Keep audio decode commands in order, handle overlapping audio buffers and prevent invalid samples from contaminating reverb. Thanks to [JonasGMorsch](https://github.com/larpcity/larp/pull/3858) and [liam-mcelhaney122](https://github.com/larpcity/larp/pull/5132). Crackling on some SMT systems remains under investigation.

### Frame pacing and shader preparation
- Use the same graphics settings for Balanced shader preparation and Play when identifying warm pipelines.
- Keep offline WARP shader validation on the software device when loading draw history and cached shaders.
- Fix a compiler error in two replacement shaders on versions of DXC that reserve the name `matrix`. Thanks to [CreativeNa](https://github.com/skuza-oss/vodka/issues/1323) and [phantrieu2006-blip](https://github.com/skuza-oss/vodka/pull/1343).
- Keep separate lists of warm pipelines for up to eight configurations that share a cache. Switching back to a previous configuration can reuse its list. Thanks to [wh0am-i](https://github.com/skuza-oss/vodka/pull/1314).
- Keep translated shaders usable when the disk cache cannot save them. Prepare Shaders reports incomplete writes, and gameplay keeps the bytecode in memory until a matching copy is available on disk. Thanks to [@frizzynero](https://github.com/nerofrizzy) for the in-memory fallback in [Whiskey v0.1.1](https://github.com/nerofrizzy/Whiskey/releases/tag/v0.1.1).
- On NVIDIA GPUs under Windows, check for cold driver shader cache pages sooner when startup runs low on physical RAM. This leaves the cache files on disk intact.
- Resume preloading graphics pipelines when memory recovers so a brief dip in available RAM no longer pushes all remaining work into gameplay.
- Add [opt-in Frame Warp experiments](docs/frame-warp.md) for camera prediction, screen edges and DLSS frame generation. Frame Warp remains disabled by default. Thanks to [tomk134](https://github.com/tomk134/vodka-fw/tree/02792df2492a711c77b4903384f251dcb30741f6).
- Check for fragmented texture heaps sooner when the GPU approaches its placement limit. Thanks to Arkenoz (#1008).
- Preserve shader precision through divisions and their inputs when computing positions, depth or checks for nonfinite values. Adapted from Arkenoz (#1141).
- Skip redundant zero checks when scaling integer color channels in shaders. Thanks to Arkenoz for identifying the cost of these checks (#1065).
- Reuse buffer address limits across shader reads while keeping bounds checks on each offset.
- Keep the shader scan progress moving while workers process a full queue. Resume discovery when memory recovers, even if a busy driver has yet to finish a pipeline.
- Let rendering workers keep reading existing buffers while another worker allocates a new one. Recheck memory ownership before sharing it and keep alternate views alive while they are in use.
- Let shader workers resume as memory recovers even if other workers are still inside the driver. Report which pipelines are still pending during a long startup. Thanks to hodenbaer (#1201).
- Keep shader preparation controls and errors visible during setup. Check the shader cache subfolder before starting and flag empty scans or a completely failed pipeline pass as incomplete.
- Keep an explicit 40 FPS cap when the game requests a 60 Hz interval at startup or after a display change. Thanks to Anon0ne (#1073, #1023).
- Reset FSR history on the next successful frame after a missed upscale. Discard stale frame generation inputs when recording stops or a command list is reused. Thanks to ilovetoscam (#1143).
- Show when low available RAM or Windows commit capacity limits compilation workers during startup and shader preparation. The limit lifts as memory recovers (#1195).
- Preserve pipeline history after an interrupted write. Reuse warm pipelines when changing resource placement or command recording options. Thanks to Shweepsi (#1188), ilovetoscam (#1097) and mihalij (LarpCity #6192).
- Allow troubleshooting GPU copy allocations with `LARP_COPY_SLAB=0`. The default stays enabled. Thanks to [VGLALALA](https://github.com/skuza-oss/vodka/pull/1634).

### Controls and launcher
- Keep R and Ctrl separate when the Standard on-foot layout temporarily hides reload. The interaction prompt follows your existing binding. No binding reset is needed.
- Use the displayed keyboard buttons on the vehicle radial wheel without triggering lean or handbrake shortcuts.
- Clear scripted trigger pressure and unread keyboard and mouse taps after a brief focus loss, including when the game regains focus between input polls.
- Disable automatic on-foot layout changes in Controls or F10 if your custom bindings already account for the game's pad layout. Vehicle controls remain independent. Preserve quick map clicks when mouse messages arrive late. Thanks to hodenbaer (#1201, #1202, #218).
- Return control after closing F10 even if stick drift or an unrelated held key prevents neutral input. Keep blocking the closing press until release. Thanks to oVolkra (#1118) and chooranBaba (#1078).
- Release mouse buttons when the window misses a button-up event. Show the direct A binding before the sprint shortcut on shared prompts. Thanks to Kal0s-design (#1125) and the reporter of #1137.
- Edit the bindings Play actually uses, preserve Focus when saving older layouts and detect external edits before overwriting them. Thanks to Shweepsi (#1110, #1180).
- Wait for GPU detection when selecting an automatic frame generator. Correct unavailable multipliers and improve translated setup, shader and update messages. Thanks to Shweepsi (#1187, #1181, #1131).

### Radeon
- Add an opt-in check for five pixel shaders linked to Radeon device hangs. Set `LARP_KILLS_GO_ON=rdna-exclusions` to let discarded pixels exit early in those shaders. Thanks to [VGLALALA](https://github.com/VGLALALA/vodka-rdna/pull/63). Hardware validation is pending.
- Skip the car glass shader on RX 6000 during preparation and play to avoid a reported driver hang near the end of startup. Car windows may appear dark or flicker on affected cards. Selected RX 7000 cards keep the shader. Thanks to [VGLALALA and the vodka-rdna contributors](https://github.com/VGLALALA/vodka-rdna/releases/tag/v1.3.0).
- Apply the RDNA 3 shader defaults to the Radeon RX 7600M XT, whose device ID falls inside the older RDNA 2 range.
- Use more conservative lighting math on Radeon while keeping v0.7.0's default optimization passes on RX 9000 devices with IDs `7550` and `7590`. Use `LARP_AMD_FAST_FP=0` to force conservative math on those cards. Thanks to [VGLALALA](https://github.com/VGLALALA/vodka-rdna/pull/76) for identifying the device-specific behavior.
- Adjust shadow classification, animated geometry and ray-tracing updates. Adapted from [larp-amd via vodka-rdna](https://github.com/VGLALALA/vodka-rdna/commit/6b35050b130eefdf4b68892ef5d2a2736d383bab) and [LeagueRaINi's work](https://github.com/iceboerg00/larp-amd/pull/1026).
- Keep buffer views available while the GPU can still read them. Check buffer types and strides before loading data. Thanks to [lemonteaau](https://github.com/iceboerg00/larp-amd/pull/209) and [vodka-rdna](https://github.com/VGLALALA/vodka-rdna/commit/1d86ea3ea2bd69f633267c6d9b104220730f236f).
- Use per-lane resource selection in one shader on RDNA 2 to avoid a reported driver crash. Adapted from [Clancy](https://github.com/ka1qux/clancy-larp/tree/d2050385f5f13f4beded0bcc384a51bb8c446dd9).
- Add a facial animation shader for compatible Radeon Wave64 devices on Proton and Wine. Thanks to [iws322112](https://github.com/larpcity/larp/pull/183), [lanjak](https://github.com/larpcity/larp/pull/5459), [lucasreis1](https://github.com/VGLALALA/vodka-rdna/pull/51) and m0rsec for the matching source and RX 7900 GRE test (#1192). These Radeon changes still need hardware verification in VODKA.

### CPU and rendering
- Keep particle emitters matched to their own textures and positions on 32-lane GPUs by pairing single-wave compute shaders that update multiple group-memory counters in order, eliminating intermittent blinking and wrong-textured particle cards (such as flashing smoke plumes).
- Avoid a possible GPU hang when two halves of a compute wave reach different numbers of barriers in a loop. Keep the existing decal replacement available when those lanes cannot run together. Thanks to [brunofgmag](https://github.com/larpcity/larp/pull/4326), [lysergia25](https://github.com/larpcity/larp/pull/6131), [christopear](https://github.com/larpcity/larp/pull/6131#pullrequestreview-6313566458) and [Yahiake](https://github.com/larpcity/larp/pull/6509). This translator change refreshes the CPU shader cache once.
- Correct the layout of 3D textures that span multiple depth blocks, including cloud textures. Match the depth of each streamed mip level to its source. Thanks to [oVolkra](https://github.com/skuza-oss/vodka/pull/991) for the layout fix.
- Keep an existing complete 3D texture visible when a streaming request leaves part of its replacement unwritten.
- Keep submissions together when the game needs to read a texture back from the GPU. This targets exposure flashes. Thanks to CUWF (#1048).
- Preserve broader GPU memory access when combining barriers. Thanks to Adham (@DoMaBOY, #1320).
- Stop padded fog tiles from taking slots needed by visible tiles. Thanks to [geektechniquestudios](https://github.com/larpcity/larp/pull/2998) and [rinsrevenge](https://github.com/skuza-oss/vodka/pull/404).
- Add an opt-in test for sun-shadow tile flags with `LARP_SUN_TILE_PACK=1`. Thanks to [@frizzynero](https://github.com/nerofrizzy) for the packing correction in [Whiskey v0.1.1](https://github.com/nerofrizzy/Whiskey/releases/tag/v0.1.1). It remains off by default pending visual checks.
- Batch checks for overlapping memory writes and reuse command list storage during submission. Thanks to victorportelada for the batching idea (#1019).
- Size ray-tracing geometry for a full rebuild if an update no longer fits the previous layout. Recheck that the backing memory is available before building.
- Skip redundant buffer descriptor checks while keeping later writes visible. Batch adjacent reads of table constants when a single range check covers them safely. Adapted from [larp-amd](https://github.com/iceboerg00/larp-amd/commit/9fc9808c00c3ed28ab7eeccb53e10101b77e18b3), larp-amd-refined and [SnakeD's work](https://github.com/larpcity/larp/pull/5409).
- Combine repeated GPU checksum work without expanding the ranges copied back to memory. Release idle buffer copies in batches and reuse matching pipeline keys at startup. Thanks to [Xyzstk](https://github.com/larpcity/larp/pull/3392), [ExzoTikStyle](https://github.com/larpcity/larp/pull/6291), ZerefDragnee1l and [mlmarcus](https://github.com/larpcity/larp/pull/2905).
- Allow rendering workers to look up existing memory windows concurrently. Creation and invalidation stay serialized. Adapted from [Jardiim's work in Clancy](https://github.com/ka1qux/clancy-larp/commit/b51bd24aae2f928233ba80d99d30b49026e88532).
- Extend the optional direct-upload paths to the first write on supported hardware. Keep queued uploads when a copy is pending or the GPU cannot map the buffer. Adapted from Clancy's [buffer](https://github.com/ka1qux/clancy-larp/commit/b7352bf0) and [heap](https://github.com/ka1qux/clancy-larp/commit/25f21397) changes.
- Full and Balanced shader preparation now check the replacements selected for gameplay, including screen-effect settings. The original translations stay cached.
- Add two opt-in CPU settings for testing. `LARP_RECORD_PRIORITY=1` raises the priority of threads during render recording within the existing title priority cap. `LARP_TEXTURE_AT_CACHE=1` lets each worker reuse recent texture lookups. Both default to off. Thanks to [ka1qux](https://github.com/ka1qux/clancy-larp/commit/9be9ccfce900fce2cf2a6fd839461632db4b7141) and [Bud-Open](https://github.com/larpcity/larp/pull/1279).

### Water reflections
- Keep full-resolution coordinates when sampling previous water reflections and split large full-resolution dispatches at the GPU group limit. Thanks to PoolBoyVI for the history correction (#1285).
- Keep the scene color used by water separate from other render targets when the GPU memory budget allows. This targets colored dots near waterlines. Thanks to [Clancy](https://github.com/ka1qux/clancy-larp/commit/adae0edb2aa023db6ed8b7077fefecb594787cb6).
- Prepare the game's reactive mask for DLSS and restore its original state after upscaling or Ray Reconstruction. Adapted from [ZerefDragnee1l's work](https://github.com/larpcity/larp/pull/1558). Shimmer in bright nighttime reflections remains under investigation.
- Check the game's invalid-ray flag before using fallback colors and prevent overlapping writes in the full-resolution water pass. This targets bright fringes near water at night. Thanks to TibixDev ([larp-amd #720](https://github.com/iceboerg00/larp-amd/pull/720)).
- Correct the full-resolution water dispatch and tile coordinates at Ultra global illumination, and restore finite reflection ranges for the supported 1.0.2.1 build. Thanks to aqu1nex (#533), Nerr and sov87.
- Keep your shader cache. Shader translations rebuild once after this update. Compatible driver pipeline blobs can still be reused.

### Linux
- Launch from an x86-64 Linux desktop with a dedicated portable archive. Select Proton or Wine, configure graphics, check the installation, install the verified shader compiler and export recent logs. The game runtime still runs through Proton or Wine. Linux gameplay compatibility varies by GPU and driver.
- Prepare shaders from the desktop or terminal in Full, Balanced or Fast mode using the same prefix and cache as Play. The desktop reports skipped shaders and pipeline failures.
- Prefer recent GE-Proton installations across Steam and system directories, then Proton Experimental. Explicit `PROTONPATH` still takes priority. Thanks to HadesX23 (#1103) and XiRIseven (#204).

## 0.7.0 - Camera controls, background saves and experimental Radeon support

### Camera and launcher
- Resize the F9 performance overlay from Graphics or F10 → Picture to keep more of the HUD visible. Thanks to Christopher-Sundeby (#936).
- Accept both `vodka nv-profile` and `vodka nvprofile` so third-party launchers can use either spelling. Thanks to rinsrevenge (#906).
- Suggest verifying game files when repeated `packs.rpf` read failures immediately precede the matching crash (#927).
- Include the interface and tile padding when expanding Series X ultrawide back buffers. At 5440×1440 the output alone exceeded the old budget by 512 KiB (#940).
- Choose 3440×1440 directly in Resolution. VODKA applies the ultrawide fixes automatically. Thanks to pskocir (#933).
- F10 saves Reflection Quality changes for the next launch to avoid a live renderer reset reported before a crash (#931). Ultra remains available.
- Roll back to a previous stable VODKA release from Game & Paths. Verify the download and matching launcher and runtime before replacing files. If file replacement fails or Windows cannot start the new launcher process, the updater tries to restore the previous files.
- Choose Full, Balanced or Fast shader preparation. Show progress during discovery, explain incompatible processors, and offer optional GPU crash details.
- Adjust first-person FOV in Graphics or the F10 menu on the supported 1.0.2.1 game executable. Use Default for the original view. The slider uses horizontal degrees at 16:9.
- Manage native mods and detected VISE plugins and scripts from **Mods**. Check folder conflicts and disable native mods separately.
- Added shortcuts to repair Direct3D 12 or choose a supported game folder when startup fails. Opening the shader cache now waits for folder changes to save. Thanks to Altroo (#602, #634).
- Start on Play, review PC recommendations in the background, and find save imports and shader files directly from Game & Paths. Check required paths before preparing shaders.
- Use consistent switches, keyboard navigation and localized labels. Runtime recommendations follow graphics settings and flag files that need repair.
- Detect incomplete bundled shader packs, retain shader preparation results, and prevent multiple keys on single-key actions. Keep existing save locations and recognize more save folder layouts.
- Increased the default worker stack on Windows to prevent stack overflows during shader translation and gameplay. Thanks to rinsrevenge (#905).
- Scan large shader files in smaller chunks to limit memory use during preparation.
- Windows Setup now estimates its size from the packaged files, skipping scans of installed mods and caches. The updater writes all files before replacement and preserves files changed by another program during rollback.
- Release scripts check for NSIS early, handle bracketed checkout paths, restore unset build variables in PowerShell 7 and stop before pushing to the mirror if GitHub release lookup fails.

### Compatibility preview
- Added experimental Radeon support based on [VGLALALA/vodka-rdna](https://github.com/VGLALALA/vodka-rdna/tree/e096f26), with contributions from SousaTrashBin, ReVictory-RDNA3, shadow9owo and LarpCity. Shader preparation and play use the same adapter policy.
- Backported [reflection and ray tracing fixes](https://github.com/VGLALALA/vodka-rdna/pull/39) from [vodka-rdna v1.2.3](https://github.com/VGLALALA/vodka-rdna/tree/v1.2.3), including work by SousaTrashBin and frontier.
- Restored the [car glass shader](https://github.com/VGLALALA/vodka-rdna/pull/27) on selected RX 6000 and 7000 cards. It stays off by default on RX 9000 and unrecognized Radeon cards. Radeon texture remapping now waits for outstanding GPU copies.
- Added a [Radeon shader compiler safeguard](https://github.com/VGLALALA/vodka-rdna/commit/bbd26617eb06106b210224801d970312bcc14ff9) from iceboerg00 and vodka-rdna. On native Windows, certain read faults in `amdxc64.dll` during shader preparation or play now return a pipeline creation error. Affected effects may still be missing.
- Added experimental [Linux command-line support](linux/README.md) through Proton with umu or Wine with vkd3d-proton. A compute test passed on integrated Radeon graphics under Windows. Gameplay on Linux and Radeon still needs testing.
- CPU shader translations will rebuild once. Keep your existing cache so unaffected driver pipelines can be reused.

### Stability and controls
- Correct the allocation of local ray-traced shadow samples and the handling of shadow masks on GPUs that process 32 lanes at a time. These changes target grainy columns and square blocks in shadows.
- Prepare the Super Resolution fallback when Ray Reconstruction first succeeds and enough GPU memory is available. Discard old reflection inputs on a camera reset.
- Reduce repeated work when checking large NVIDIA shader-cache mappings, preparing graphics descriptors and waiting for command lists.
- Reuse GPU scratch buffers by size within the existing memory limit. Thanks to Altroo (#909).
- Release the audio mixer lock when no output is available. Thanks to SlyWater (#930) and larpcity/larp#211.
- Skip redundant Ray Reconstruction work and refresh its inputs when a complete set of render targets follows an incomplete one. Thanks to Altroo (#695).
- Limit how long upload requests wait for another thread to reserve memory. Thanks to otormund (#677).
- Control aircraft throttle with W/S and pitch with Shift/Ctrl. Press G for landing gear. Rebind these controls from the launcher or F10.
- Reuse command buffers and free pending uploads when a recording is discarded. Avoid reading a released resource when clearing a graphics descriptor (#910).
- Prevent delayed work from running on a newer request after the game reuses an asynchronous operation. Thanks to s3lverd (larpcity/larp#4913).
- Reduce repeated work when uploading data and looking up texture descriptors. Release excess temporary storage after large batches.
- Added an optional memory threshold for extra GPU copies. Thanks to dazacode (#919), larpcity/larp#1162 and Kelvaroq.
- Use smaller texture memory blocks when the GPU budget is tight. This reduces unused space without lowering texture detail.
- Identify crashes inside the AMD shader compiler during shader preparation when Windows reports the faulting module.
- Keep the original crash report when C++ exception details are missing or unreadable, or when the launcher closes its log pipe (#894).
- Include copy time and data volume in individual hitch reports to help investigate frame drops (#315).
- Prevent copied button prompts from reusing character IDs and handle cache folders with missing path components.
- Auto now accepts PlayStation input alongside idle controllers and sends vibration to one controller at a time. Thanks to rinsrevenge (#898).
- Hold and adjust LT and RT independently on the keyboard, including in single-trigger minigames. Use U for LT and O for RT. Add Alt outside detected trigger pairs. Thanks to joldibaev (#667) and fuloskop (larpcity/larp#1579) for the analog trigger work and ideas (#619, #650, #891).
- Driving and motorcycle prompts now account for handbrake, horn and lean bindings. On the standard layout, use **X** for controller X and **E + X** for Right + X. Space remains the handbrake (#920).
- When the launcher detects an existing TrueKeys installation, Play routes mouse input through the game window unless you chose a different route. Thanks to rinsrevenge (#400).
- Choose **Auto**, **Native** or **SDL** under **Controls → DualSense Controller → PlayStation input**. Try SDL if your controller stops responding (#862, #924). Thanks to Altroo (#635).
- Write saves on a separate worker so the game can keep rendering during disk writes. Save operations stay in order and report success only after the files are committed.
- Preserve old saves during migration, keep deleted slots from reappearing and rank imports by the newest readable save. F10 keeps unrelated settings and lets you retry failed saves.
- Limit background pipeline work when memory runs low, check memory separately for used and unseen pipelines, and wake workers that can run queued jobs. Count failed jobs so compilation can finish after a worker error.
- Shut down the game when its window closes or disappears to reduce crashes on exit.
- Apply mouse sensitivity shortcuts only after saving succeeds. Preserve edits made in the settings file.
- Log a warning when save storage or quota checks fail, without including file paths or player identifiers (#942).
- Check each listed save file before pruning an older version. Stop imports with unreadable save containers and show which ones need another backup (#886).
- Allow Shift to trigger repeated taps on foot when assigned to both Run and Auto-Sprint. Keep Enter available for menus.
- Follow the active controller layout for keyboard and mouse play. Keep menu confirmation separate and use N for the horn by default so leaning with Ctrl stays quiet.
- Respect zero Vibration & Haptics Strength and clear queued controller effects. Improve mouse input during long frames.
- Retry failed archive reads and recover short zlib trailers only when the full record and checksum verify. Thanks to ifaftertime for the report (#827).
- Fixed a cause of striped reflections when Global Illumination is set to Ultra. Thanks to MarkPorohnja (#902) and zeldapkmn (larpcity/larp#5225).
- Corrected ray start distances, shader rounding and texture detail queries for array textures. Thanks to Jaerin (#893).
- Extended the indirect lighting dispatch limit to cover native 4K. Thanks to jokinclown1 (#502), KleynArt (#601) and upstream LarpCity. Diagnostic builds flag oversized lighting requests when command lists are reused. Thanks to rinsrevenge (#904).
- Reduced memory use during pipeline preparation, removed redundant work, and fixed stale descriptor handling. Rewrote the tiled shadow shader to address runaway driver memory use on Blackwell. Older and unrecognized packs retain the workaround on Windows drivers 616.00 through 620.99. Thanks to ly05010419 (#939), jstBRA (larpcity/larp#5603) and KleynArt (#585).
- Improved save recovery, storage checks, audio fallback, Windows startup errors and ultrawide output handling. On the supported Series X 1.0.2.1 executable, enable the optional parachute recovery guard with `LARP_PARACHUTE_GUARD=1`.
- Improved driving input, short clicks, trigger minigames, and the accuracy of frame-time and frame-generation readouts.

### Contributors
- Shadow rendering, upscaler fallback and CPU optimizations adapted from Xmarc / recompdev's [Tequila v0.2.0](https://github.com/recompdev/tequila/tree/94e3ef884a2abf9ed48337ca2a23569587bf26ed). Thanks to Hoernchen (larpcity/larp#3958), megafist-dragon (#468), ZerefDragnee1l (larpcity/larp#3765) and vaststudios (#641, #669).
- Windows ultrawide tests — fromthemoonx (#564). Linux build testing — portastorta.
- Keyboard tap tests — mihalij (larpcity/larp#3596) and byburak3525 (larpcity/larp#3364). Camera research references — ChuangHoward902 and erfet.
- Keyboard flight controls — Altroo (#656) and rinsrevenge (#896).
- Deferred command recording and recycling — Altroo (#844, #889).
- Launcher translations and coverage tests (#842) and log attachment checks from #830 — kstaff123.
- Upload batching and descriptor lookups — Altroo (#758, #870) and parts of mpea3’s overlap handling (#435).
- Texture memory sizing — adapted from huesss (#793), with measurements informed by x0sman (#547) and the hospital report (#871).
- Paths, cache and decoder tests, prompt graphics and crash reporting — kstaff123 (#834, #835, #836, #837, #861).
- Installer, release scripts, updates and save recovery — kstaff123 (#828, #829, #858, #859) and SovietBearz0r (#848).
- Pipeline preparation and shutdown — kstaff123 (#857), Altroo (#743, #854), rinsrevenge (#385, #402) and vaststudios (worker scheduling from #670).
- Shader preparation, diagnostics and launcher fixes — v8816 (#805, #806), Altroo (#737, #804), MaybeMeibeMaybi (#819), rinsrevenge (#411) and kstaff123 (#838, #839, #840).
- Launcher, packaging and saves — Nickollasgarroio (#790), Yoshi-233 (#749, #752, #755, #776), Altroo (#600, #612, #613, #628, #634), druvrmenon (#788) and rinsrevenge (#399).
- Linux and graphics — XiRIseven (#204), freasy (#356), theolindqvistcode (#745, #746), justr4mzi (#527), KleynArt (#585, #591), Robilol (#598), Altroo and outcome (#651), adwen-007 (#729), rison1337 (#443), OmarAlaaeldein (#721), and vaststudios (#641).
- Pipelines and shaders — Altroo (#698, #701, #708, #716, #726, #765, #780, #783), Yoshi-233 (#754, #766, #767, #768, #771, #773, #774) and brunofgmag (#503).
- Input and stability — borxR (#802), LarpCity, aqu1nex (#528, #532), joldibaev (#667), Yoshi-233 (#769), Sans0001010 (#719) and bakdakonusuruz (#556). Some contributions were adapted or used for regression coverage.

## 0.6.3 - First menu input and reflections

- Fixed the first menu ignoring keyboard, mouse and controller input during startup compilation on supported builds. Thanks to the players who reported this in #756 and #781.
- Loading still waits for queued graphics work before gameplay. Unsupported builds retain the earlier startup check.
- Restored 16-pixel alignment for scaled DLSS to address lines on reflective surfaces (#807). At 3440×1440, Balanced now uses 2000×832 again. Native DLAA stays at the selected resolution.
- The shader pack is unchanged. Shader translation cache invalidation is 0%.

## 0.6.2 - Smoother aiming, Series S DLAA and Arabic support

### Smoother camera zoom
- Fixed a recurring hitch when zooming in to aim. The game now reuses recently decoded textures and avoids making rendering threads wait on unrelated texture updates.
- In our 11-zoom test on one PC, the median of the slowest frame per zoom fell from 62.8 ms to 45.1 ms. Over the full 44 seconds, frames slower than 60 ms fell from 14 to zero. We used the same 1080p DLSS Quality settings in both runs. Other causes of stutter can still occur.

### Easier setup
- The launcher follows your Windows display language on first use. Choose a different language in Settings → Game & Paths. Existing language choices stay in place.
- Added Arabic with a right-to-left layout. Translated more settings, PC checks, progress messages and buttons across all 13 launcher languages. Raw logs stay in their original language.
- Shortened setting descriptions. Moved detailed DLSS tuning and the sharpening filter to Advanced.
- Save imports check the new files before moving your saves and keep a backup. A blank `vodka-portable.txt` beside the launcher enables portable settings.
- PC Setup checks the game executable and counts pagefiles across drives. A declined administrator prompt is reported as a failure. The pagefile button changes only the pagefile.
- Crash notices preserve GPU error codes and distinguish internal errors from low video memory. The launcher can recover from a missing custom bindings file. It reloads settings if saving fails.

### Graphics and controls
- Texture streaming improvements include work by [s3lverd, LarpCity #4910](https://github.com/larpcity/larp/pull/4910), [qwe4559999, LarpCity #5400](https://github.com/larpcity/larp/pull/5400) and [MrHumanRebel, LarpCity #5698](https://github.com/larpcity/larp/pull/5698).
- Renamed Off to Game Default (TAAU). This keeps the built-in upscaler. Existing settings stay the same.
- Added experimental Series S DLAA through **2560×1440** with DLSS. If memory checks fail, the renderer uses Quality. Both profiles now use pixel-accurate DLSS sizes. The launcher previews each mode’s input resolution and F9 shows the actual input and output.
- Reduced memory use when saving pipelines and avoided unnecessary work when binding textures. The game can reclaim more video memory after switching DLSS modes. Frame generation now reports when it fails to restart.
- Addressed crashes involving texture data and simultaneous memory allocations. F9 now distinguishes video memory use, target and budget.
- Fixed vehicle radio and horn controls, controller prompts, duplicate controller input and mouse clicks when switching back to the game. Saved keyboard bindings reload during play.
- Keep your shader cache. This update invalidates 0% of translated shaders and leaves replacement shaders unchanged. The warm-start list refreshes for the new executable.

### Other fixes
- Shader preparation reports progress during discovery and skips unrelated files on the second pass ([Altroo, #690](https://github.com/skuza-oss/vodka/pull/690)). Existing shader and pipeline caches remain valid.
- The van door minigame now recognizes mouse movement without holding Alt ([joldibaev, #683](https://github.com/skuza-oss/vodka/pull/683)).
- PC Setup leaves shader removal to its own button. Cleanup and updates preserve notes, backups and unrelated files. The updater checks for missing or empty executables before writing files ([rinsrevenge, #398](https://github.com/skuza-oss/vodka/pull/398), [Altroo, #632](https://github.com/skuza-oss/vodka/pull/632) and [#637](https://github.com/skuza-oss/vodka/pull/637)).

### Development
- Added Windows checks for pull requests and local builds, parallelized replacement shader compilation and tightened release package checks. The launcher permits esbuild's install step with pnpm 11 ([rinsrevenge, #353](https://github.com/skuza-oss/vodka/pull/353)).

### Community contributions
Thanks to everyone who contributed fixes, translations and testing. This build adapts work from the following pull requests.

- Altroo — [#603](https://github.com/skuza-oss/vodka/pull/603), [#614](https://github.com/skuza-oss/vodka/pull/614), [#615](https://github.com/skuza-oss/vodka/pull/615), [#616](https://github.com/skuza-oss/vodka/pull/616), [#629](https://github.com/skuza-oss/vodka/pull/629), [#630](https://github.com/skuza-oss/vodka/pull/630), [#631](https://github.com/skuza-oss/vodka/pull/631), [#633](https://github.com/skuza-oss/vodka/pull/633), [#652](https://github.com/skuza-oss/vodka/pull/652), [#653](https://github.com/skuza-oss/vodka/pull/653), [#654](https://github.com/skuza-oss/vodka/pull/654), [#655](https://github.com/skuza-oss/vodka/pull/655), [#657](https://github.com/skuza-oss/vodka/pull/657), [#659](https://github.com/skuza-oss/vodka/pull/659), [#682](https://github.com/skuza-oss/vodka/pull/682), [#688](https://github.com/skuza-oss/vodka/pull/688)
- Anon0ne — [#664](https://github.com/skuza-oss/vodka/pull/664)
- aqu1nex — [#529](https://github.com/skuza-oss/vodka/pull/529)
- bangforyourbuck-sudo — [#467](https://github.com/skuza-oss/vodka/pull/467), [#472](https://github.com/skuza-oss/vodka/pull/472)
- Bauboy — [#558](https://github.com/skuza-oss/vodka/pull/558)
- cergo666 — [#313](https://github.com/skuza-oss/vodka/pull/313)
- ChildishKauai — [#692](https://github.com/skuza-oss/vodka/pull/692)
- Dark3581 — [#345](https://github.com/skuza-oss/vodka/pull/345)
- Excaliburcccc — [#276](https://github.com/skuza-oss/vodka/pull/276)
- Fentom — [#703](https://github.com/skuza-oss/vodka/pull/703)
- Kal0s-design — [#363](https://github.com/skuza-oss/vodka/pull/363), [#364](https://github.com/skuza-oss/vodka/pull/364)
- rinsrevenge — [#360](https://github.com/skuza-oss/vodka/pull/360), [#367](https://github.com/skuza-oss/vodka/pull/367), [#369](https://github.com/skuza-oss/vodka/pull/369), [#370](https://github.com/skuza-oss/vodka/pull/370), [#371](https://github.com/skuza-oss/vodka/pull/371), [#373](https://github.com/skuza-oss/vodka/pull/373), [#376](https://github.com/skuza-oss/vodka/pull/376), [#377](https://github.com/skuza-oss/vodka/pull/377), [#384](https://github.com/skuza-oss/vodka/pull/384), [#386](https://github.com/skuza-oss/vodka/pull/386), [#387](https://github.com/skuza-oss/vodka/pull/387), [#388](https://github.com/skuza-oss/vodka/pull/388), [#389](https://github.com/skuza-oss/vodka/pull/389), [#390](https://github.com/skuza-oss/vodka/pull/390), [#391](https://github.com/skuza-oss/vodka/pull/391), [#392](https://github.com/skuza-oss/vodka/pull/392), [#393](https://github.com/skuza-oss/vodka/pull/393), [#394](https://github.com/skuza-oss/vodka/pull/394), [#396](https://github.com/skuza-oss/vodka/pull/396), [#397](https://github.com/skuza-oss/vodka/pull/397)
- xiuyanawa — [#294](https://github.com/skuza-oss/vodka/pull/294)
- Zerohoon00 — [#281](https://github.com/skuza-oss/vodka/pull/281)

Additional thanks to megumiss for the original Simplified Chinese translation, SlickAmogus for alias-pool work, fromthemoonx for save import testing, and rtho782, deebsy and vMohammad24 for upstream texture and allocation fixes.

## 0.6.1 - Nightclub lighting and aiming stutter

- Fixed bright blocks in nightclub fog by restoring the original lighting shader. Updates also ignore the affected file left by 0.6.0 ([#663](https://github.com/skuza-oss/vodka/issues/663), [#675](https://github.com/skuza-oss/vodka/issues/675)).
- Reduced texture loading stalls that can cause frame drops when aiming or during gunfights ([#680](https://github.com/skuza-oss/vodka/issues/680)). Thanks to [iPixzl](https://github.com/iPixzl/larp/tree/ba78cbcbebeb9a236ac6ce1632a5e6ca3cdfb484) for the texture streaming work adapted for VODKA.
- Keep your shader cache. Only pipelines that used the affected shader need to rebuild.

## 0.6.0 - Frame pacing, streaming and cutscene transitions

### Rendering and memory
- VODKA keeps DLSS Super Resolution available while Ray Reconstruction runs. When the first upscale uses Ray Reconstruction and the GPU has enough spare memory, VODKA prepares the fallback early. This reduces the risk of a pause when a cutscene needs Super Resolution. The renderer still checks that lighting and surface data are current.
- Fixed a startup race that could discard previously used graphics pipelines. Lazy Pipeline Compilation now prepares compute pipelines and previously drawn graphics during loading to reduce the risk of the opening cutscene dropping into an unfinished world during a long stall.
- Previously drawn pipelines and shadow casters load ahead of gameplay while memory permits. The runtime checks free RAM and Windows commit headroom before retaining more. Some startup work may take longer in exchange for fewer pipeline builds during play.
- Added GPU texture detiling, sparse texture allocation on supported hardware and compaction under VRAM pressure. Released unused shader data after warmup and reduced redundant graphics barriers.
- Reduced heap creation during busy transitions by allocating textures in larger blocks when VRAM permits. Limited GPU detiling scratch space to 16 MiB. Bursts can fall back to CPU detiling. Optional texture compaction now checks memory pressure before inspecting heaps and skips busy streaming queues.
- Fixed copy-queue and texture mapping races, shoreline color fringes and invalid ray-tracing geometry. Updated the volumetric lighting shader.

### Scheduling and diagnostics
- Fixed a delay where waiting on a CPU fence could start graphics-device initialization before there was any GPU work to finish.
- Adjusted command-list translation priority and CPU power policy. On supported hybrid CPUs, background decompression and in-game pipeline workers can use a separate set of efficiency cores. Worker counts now account for the processors available to the frame threads.
- Added timing details for long frames and reasons for DLSS Frame Generation pauses. The timing fields can overlap across threads. See the README for tuning and troubleshooting.
- These changes target stalls. Results depend on scene, driver, available memory and cache state.

### Installation and cache
- Use **VODKA-Setup.exe** for a per-user Windows install or **vodka-win64.zip** for a portable install. Verify either download with **SHA256SUMS.txt**. Existing portable installations can continue using the launcher updater.
- **Keep your existing cache.** The shader translator is unchanged from 0.5.5. The new executable refreshes the warm pipeline manifest and changed shaders can rebuild affected pipelines. The first launch can take longer.

### Credits
Thanks to the upstream larp and LarpCity contributors, OceanDrive, DarlingLucia, rison1337 for the shoreline fix (#443), and Xmarc / [recompdev](https://github.com/recompdev/tequila) for Tequila's scheduling, pipeline retention and hitch diagnostics work. VODKA adapts those changes with its own memory limits and camera-data checks.

## 0.5.5 — Warm Pipeline Manifest, Red Smoke Compiler Fix, Ray Reconstruction Moiré Fix, 16:10, Languages & Launcher Polish

> **First launch after upgrading (~5–7 min one-time, >92% cache preserved):** Fixing the `narrow_guarded_selects` shader compiler bug triggers a one-time CPU DXIL re-translation and recompiles only the ~5% of pipelines (`~5,520` of `107,356`) whose DXIL actually changed — **over 92% of your existing D3D12 pipeline blobs remain cached on disk**. Every launch after that uses the new **Warm Pipeline Manifest** (`warm-manifest-v1.bin`) and completes startup in **~10 seconds**.

### Startup Speed & Pipeline Caching
- **Near-instant warm launches via `warm-manifest-v1.bin` (ported from `larpcity/larp`):**
  - Persists a validated mapping from title pipeline keys to on-disk blob hashes (`crates/larp-gpu/src/pipeline/manifest.rs`), skipping ~97% of already-cached graphics pipelines (`~104,665` of `107,356` in ~70 ms) without re-translating shaders or rebuilding host descriptions (`LARP_WARM_MANIFEST=0|1|verify`, default on).
- **Hide "Compiling pipelines" banner option (#223):**
  - Added **Hide Compiling Pipelines Banner** in **Settings → Graphics** (`LARP_HIDE_PIPELINE_BANNER=1`) to hide the top-of-screen banner while background compilation continues.

### Visual & Shader Fixes
- **Fixed red/orange smoke & explosions at night and indoors (#222 — huge credit to Heyguys34 for isolating `6a17862db2c70793` and the `FOLD` pass):**
  - Fixed a live-arm corruption bug in `narrow_guarded_selects()` (`crates/larp-shader/src/emit/bitcode/opt.rs`) where dead `select` instructions (`uses == 0`) mutated operands shared with live arms during the backward pass, stripping the `Texture3D` volumetric ambient Red channel on `ptfx_PS_alphathreshold_mv_uvdistort` and ~5,500 affected pipeline permutations.
- **Fixed bright screen-door moiré in DLSS Ray Reconstruction (PR #242 by @Jaerin):**
  - Preserved the signed normal-to-view dot product in `crates/larp-gpu/src/rr/convert.rs` and clamped `saturate(abs(NoV))` inside `EnvBRDFApprox2` so back-facing normals no longer collapse to grazing angles.
- **Cleaned retired shader overrides from the release package (#227):**
  - Excluded 13 retired `.dxil` files from `vodka-win64.zip` (now ships 163 active shaders instead of 176).

### Frame Generation & Display
- **Fixed `frame_generator = xess` in `settings.ini` silently falling back to DLSS FG (#265):**
  - `dlssfg::ask_generator()` now retains `3` (`xess`) and `xefg::asked()` falls back to `settings.ini` when `LARP_XESS_FG` is unset.
- **Cleaner DLSS-G re-arm & fewer sync-present mutex skips (#227):**
  - Split `dlssg_rearm()` into a clean two-frame `Off → On` transition to eliminate same-frame duplicate `slDLSSGSetOptions` calls.
- **16:10 resolutions & auto-ultrawide support (PR #233 by @SixEyedVixen):**
  - Added `3840×2400`, `2560×1600`, `1920×1200`, `1680×1050`, and `1280×800` presets with automatic `larp-ultrawide` scaling and proper UI plane backbuffer budgeting.
- **Dynamic Default resolution label (#227):**
  - Resolution dropdown now shows `Default (3840×2160 · Series X)` or `Default (1920×1080 · Series S)` dynamically based on the active console profile.

### Languages, Controls & Launcher Quality-of-Life
- **In-game Language selector + 12-language Launcher UI (#231, building on PR #137 by @megumiss):**
  - Added **Game Language** in **Settings → Game & Paths** (`LARP_GAME_LANGUAGE`, supporting all 13 title locales via `GetUserDefaultLocaleName` and `XPackageGetUserLocale`).
  - Added **Launcher Language** selector supporting 12 languages: English, Simplified Chinese, Traditional Chinese, Spanish, Portuguese (Brazil), French, German, Russian, Italian, Polish, Turkish, and Korean.
- **Auto-minimize launcher while playing:**
  - Automatically minimizes `vodka-launcher.exe` when the game starts and restores it on exit (default on; helps prevent WebView2 from interfering with NVIDIA Instant Replay / ShadowPlay).
- **Configurable Texture Retention Cache Budget in Launcher (#263):**
  - Exposed **Texture Retention Cache Budget (MiB)** (`LARP_KEPT_MIPS_MB`) under **Settings → Advanced** so 16–32 GB GPUs can keep more streamed texture mips resident in VRAM.
- **Right-stick minigame KBM prompts & control-enabled detection:**
  - Replaced `(R)` right-stick prompt glyphs in KBM mode with `Mouse` / directional mouse labels (`crates/larp-game/src/prompts.rs`) and upgraded `native_actions.rs` to check the title's per-control resolved enabled bit (`[control + 0x158] & 2`).

## 0.5.4 — 8 GB VRAM DLSS Frame Gen Hotfix, 32 GB Compile RAM Guard & PC Setup Pagefile Fix (No Shader Recompile)

Drop-in hotfix over `v0.5.3` with **zero shader or pipeline cache invalidation** (all `v0.5.3` compiled shaders and pipelines stay intact):

- **Fixed DLSS Frame Generation shutting itself off past ~7 GB VRAM on 8 GB GPUs:**
  - Accepted `sl::Result::eWarnOutOfVRAM` (`39`) in `slDLSSGGetState` alongside `slDLSSGSetOptions` (`dlssg_result_ok`). Previously, Streamline's non-fatal VRAM warning made `dlssg_state()` return `None`, causing the stuck-FG watchdog to shut off working DLSS Frame Generation every 90 frames.
- **Fixed physical RAM exhaustion / pagefile thrashing during startup pipeline compilation on 32 GB PCs (#239):**
  - `wait_for_commit_headroom` now monitors both virtual commit (`ullAvailPageFile`) and available physical RAM (`ullAvailPhys`), throttling extra bulk compile workers whenever either drops below 2 GiB until both recover above 3 GiB, and caps default 32 GB RAM worker concurrency at 8.
- **Fixed false PC Setup pagefile free-space warning when the pagefile is on a non-`C:` drive (#236):**
  - PC Setup now reads the actual configured drive(s) from Windows `PagingFiles` / `ExistingPageFiles` instead of always checking free space on `C:`.

## 0.5.3 — Stability, Mouse Smoothness, Visual Fixes, GPU Crash Prevention & Faster Startup Compiles

> **Partial pipeline rebuild on first launch:** The mirror makeup shader fix (`larpcity/larp` #3260 + #3261) triggers a quick one-time CPU DXIL re-translation and rebuilds ~6,000 affected pipelines through the GPU driver (~93% of existing pipeline blobs remain cached on disk). Startup worker scaling has also been upgraded to speed up that rebuild.

### Mouse & Camera Smoothness
- **Fixed mouse camera stepping/stutter at locked frame rates:**
  - Spawned a dedicated `HWND_MESSAGE` raw-input thread (`vodka-raw-mouse`, `RIDEV_INPUTSINK`) so raw mouse reports accumulate in real time instead of beating against the title's once-per-frame `PeekMessageA` pump (`LARP_MOUSE_RAW_THREAD=0` opt-out, automatic fallback).
  - Packed `(dx, dy)` into an indivisible lock-free `AtomicPair` and extended multi-camera latch sharing across the same engine tick (`ENGINE_TIME_MS`).
- **Fixed fast mouse-turn motion-vector breakup (#117 — ported from `larpcity/larp` PR #3362 / SASKOMANDO):**
  - Removed the title's ~330 deg/s camera turn-rate clamp (`0x87_52D4`, opt-out `LARP_TURN_LIMIT=1`) so DLSS/XeSS and Frame Generation get accurate motion vectors during quick flicks.

### Visual Fixes
- **Fixed mirror makeup turning faces dark and glossy (#199 — ported from `larpcity/larp` PRs #3260 + #3261 by @iPixzl):**
  - Routed compact pixel exports to the enabled `SV_Target` rows (`CB_SHADER_MASK`) and bounded the decoration blur's scalar table SRV reads so out-of-bounds reads return zero as on console.
- **Fixed blue/red/purple haloing & outlines around water and edges (#215 — ported from `larpcity/larp` #1816 by @hasmangreg & @ivorycrayon):**
  - Bounded host alias-pool overlaps to each pair's common console bytes scaled to host size (`LARP_ALIAS_OVERLAP_LIMIT`, default on).

### Stability, Crashes & GPU Device-Removed Prevention
- **Fixed GPU device-removed (`0x887A0005` / `0x887A0006`) & async-compute illegal state barriers (#206, #165, #220):**
  - Stopped `PreludeWork::Fills`, `card_constants_at`, and `own_use`/`own_back` from emitting graphics-only resource states (`GENERIC_READ`, `PIXEL_SHADER_RESOURCE`, etc.) on `D3D12_COMMAND_LIST_TYPE_COMPUTE` command lists, hardened compute enhanced-barrier sanitization, and added an **Async Compute Queue** toggle in **Settings → Advanced** (`LARP_ASYNC_COMPUTE=0` when off).
  - Ported 11 upstream stability fixes from `larp` / Clancy `v1.7.1`: cross-queue RT ordering (`rt_read`/`rt_write` in `Touch::meet`), `PERFORM_UPDATE` BLAS geometry/flag validation (`#5464`), owned `Shifts<B>` backing buffers + `VIEW_SLACK = 4096` for typed buffer views (`#5488`/`#5522`), post-refresh `HeapPass` stamp publication (`#5504`), relay-merge `write_mapped`/`take_stored` + off-lock shadow retirement (`#5122`/`#5470`), `wcheap` read-lock unlock guard (`#5466`), unaligned `Bytecode` reads in `create_stream` (`#5473`), `QueuedRequest` `IDStorageFile` lifetime pins (`#5461`), and `xasync` completion queue/routine retention (`#5490`).
- **Fixed pipeline compilation worker deadlock on low commit headroom (PR #209 adapted, thanks @Ioneelll):**
  - Moved `wait_for_commit_headroom` before popping work so workers `>= 2` never sleep while holding queued pipelines, exiting cleanly once bulk startup finishes (`COMMIT_LOW_BYTES = 2 GiB`, `RESUME_BYTES = 3 GiB`).
- **Faster & safer startup pipeline compilation (ported from `larpcity/larp`):**
  - Scales startup menu-hold workers up to 100% of logical cores capped by installed RAM (4 on 16 GB, 6 on 24 GB, 12 on 32 GB, 16 on 64 GB, 24 on >64 GB; extra burst threads exit once gameplay begins) and accepts `LARP_PRELOAD_THREADS` / `LARP_PRELOAD_CPU` alongside `LARP_PIPELINE_WORKERS`.
- **Fixed 8 GB VRAM FPS collapse after 15–20 minutes (#210 — PR #186 by @Pharex38):**
  - Restored `D3D12_RESIDENCY_PRIORITY_HIGH` on alias-pool heaps for `<10 GiB` GPUs (`LARP_RESIDENCY_ALIAS_POOL`, default on).
- **Fixed XeSS FG + NVIDIA Reflex sleeper contention (#224):**
  - Automatically pauses raw NVAPI Reflex while Intel XeSS Frame Generation runs its own XeLL pacer (`LARP_REFLEX_WITH_XEFG=1` opt-in override).
- **Fixed DLSS-G stuck recovery & out-of-VRAM error code (#205, thanks @ghosted111):**
  - Corrected `RESULT_WARN_OUT_OF_VRAM` from `24` (`eErrorExceptionHandler`) back to `39` (`eWarnOutOfVRAM`), fed persistent `dlssg_state() == None` failures into stuck-FG recovery, and logged `dlssg_rearm()` results.
- **Fixed MFG-Unlocker 3×/4× detection on RTX 20/30/40 (#198, thanks @ancodctrl):**
  - Detects loaded MFG-Unlocker DLLs so 3×/4× stays selectable on older RTX cards (`LARP_MFG_STREAMLINE_MOST=1` opt-out, while still honoring `stepped_down_max`).
- **Fixed live F10 frame-rate cap changes applying the previous value (#219, thanks @41437y):**
  - `apply_live_fps()` now applies the new interval immediately and guards against stale `SetFrameIntervalX` calls from the title during commit.
- **Fixed DirectStorage audio/streaming slowdown on busy CPUs (#185, thanks @zaafonin):**
  - Restored decompression worker priority to `THREAD_PRIORITY_NORMAL` (while keeping audio threads protected at `HIGHEST` / `TIME_CRITICAL`).
- **Slab backing for oversized ray-tracing BLAS (#158 — RT fix from PR #178 by @Jaerin):**
  - Added dedicated slab backing for oversized bottom-level RT acceleration structures while keeping `LARP_WAIT_PIPELINES` non-blocking by default.
- **Fixed 1 px-short borderless window when tearing is disabled (#207 — PR #196 by @endcerro):**
  - Stopped `LARP_NO_TEARING` and oversized swap chains from forcing the 1 px-short composed borderless mode (`LARP_BORDERLESS_COMPOSED=1` opt-in).
- **Cross-platform release zip entry paths (PR #179 by @endcerro):**
  - Release archives now use forward-slash `/` paths cleanly on Windows PowerShell 5.1.

## 0.5.2 — DLSS Frame Gen Pacing Fix, Explicit VSync, Deferred-List Crash Fix, RT Compaction, Weather Fix & Community PRs (No Full Shader Recompile)

Drop-in update over `v0.5.0`/`v0.5.1` with **zero shader-translator cache invalidation** (all `v0.5.0` compiled shaders stay intact; only the single particle light-atlas replacement shader `2561af9577c47289` recompiles):

- **Fixed DLSS Frame Generation pacing, camera jumpiness, random cut-outs & inflated FPS overlay (#156, #157, #161):**
  - Restored the proven Streamline 2-buffer swap-chain and tagging path (re-enabling RTX 50 hardware flip metering and eliminating the `v0.5.0` sync-present mutex sawtooth), with optional `LARP_SL_BUFFERS` (`2..=8`, default `2`).
  - Expanded the DLSS-G input copy ring (`COPY_SLOTS = 12`), persisted `slDLSSGSetOptions` step-down so Ada/Ampere cards never churn options per present, auto-promoted Reflex `Off -> On` while DLSS FG is active, disabled Streamline debug text, cleanly disabled DLSS-G during `ResizeBuffers`, and replaced fabricated generated-frame counts with a honest 5-present post-rearm grace window.
- **Explicit VSync toggle + Streamline DLSS-G VSync support (#145, thanks @thesedperson):**
  - Added a dedicated **VSync** toggle (`LARP_VSYNC=1`) beside **Allow Tearing** in **Settings → Graphics**.
  - Wired `is_vsync_support_available` from `slDLSSGGetState` and switched presents to `Present(1, 0)` when VSync is on and supported (including Streamline DLSS-G), logging `tearing`, `vsync`, and `sync_interval`.
- **Fixed background / minimized crash in `nvwgf2umx.dll` on deferred list threads (`0xC0000005`):**
  - Pinned every COM object pointer (`Pipeline`, `Resource`, `Heap`, `Signature`, query heaps, barriers, copy textures) recorded into deferred command lists (`thin.rs`) via `IUnknown::AddRef` until translation finishes or drops.
- **Fixed cars vanishing when shot/crashed & RT copy refusals (#158, #66, #164 — PR #154 by @NAJEMWEHBE):**
  - Preserved `Structure::compactable` across in-place RT acceleration-structure updates, kept custom user `LARP_*` environment overrides intact (#57), and added `pnpm` preflight checks to `build-release.ps1` (#128).
- **Fixed 32 GB RAM exhaustion during shader/pipeline compilation (#149, #129 — PR #153 by @NAJEMWEHBE):**
  - Bounded the pipeline blob writer queue (`min(256 MiB, commit_headroom / 8)`) with Condvar backpressure and shared a single D3D12 device across offline shader preparation.
- **Ray Reconstruction descriptor ring & tight-budget VRAM headroom (#114, #99 — PR #150 by @NAJEMWEHBE):**
  - Replaced per-frame `CreateDescriptorHeap` + destroy in RR G-buffer conversion with a persistent shader-visible descriptor heap ring, lazy optional guides, and reserved tight-budget VRAM headroom.
- **DLSS / CPU polish (#67, #88, #40 — PR #151 by @NAJEMWEHBE) & particle light-atlas `precise` restore (#106 — PR #152 by @NAJEMWEHBE):**
  - Monotonic `DLSS_MOST` (never transiently drops 4× on resume), non-finite/non-positive `pre_exposure` sanitization, direct `list7.OMSetDepthBounds` (no per-call `QueryInterface`), zero-alloc stack tag arrays in `streamline::tag()`, and restored 1,721 `precise` qualifiers on `2561af9577c47289.compute.hlsl`.
- **Automatic foreign `shader-replace` safety & PC Setup cleanup:**
  - Automatically falls back to the unreplaced translated shader if D3D12 refuses a root signature or PSO using a foreign/stale `shader-replace` override, and flags foreign shader packs in **PC Setup** with one-click **Remove foreign shaders**.
- **Experimental Dynamic Weather Fix (opt-in, off by default):**
  - Ported from `sov87/larp-weather-fix` & LarpCity PR #3715 (`@sov87`, `@maxdoorman`, GPL-3.0-or-later) with atomic 11-hook install and full rollback on partial failure. Enable under **Settings → Game → Dynamic Weather Fix (Experimental)** (`LARP_WEATHER_FIX=1`).
- **Launcher & XeSS UX polish:**
  - Clarified Intel's hardware 2× cap for XeSS Frame Generation on NVIDIA/AMD GPUs (3×/4× require Intel Arc), auto-clamped 3×/4× to 2× in the launcher for FSR and non-Intel XeSS, and removed the broken `Ray Tracing: Off` toggle (migrating legacy `rt: "off"` configs to hardware RT).

## 0.5.1 — Audio Crackling & Frame-Pacing Hotfix (No Shader Recompile)

Drop-in hotfix over `v0.5.0` with **zero shader-cache or PSO-cache invalidation** (all `v0.5.0` compiled shaders stay intact):

- **Fixed audio crackling regression on 6-core / busy CPUs:**
  - `placement::SetThreadPriority` now always preserves `THREAD_PRIORITY_TIME_CRITICAL` so the game's real-time audio mixer is never clamped down to `ABOVE_NORMAL` on `<=12T` CPUs.
  - Restored `THREAD_PRIORITY_HIGHEST` for `larp-apu` (Opus audio decode) and `larp-dsp` (FFT convolution reverb) on all CPUs so heavy render/translator threads never preempt audio.
- **Fixed frame pacing & micro-stutter across 30/40/60 FPS caps and 8C+ CPUs:**
  - Restored frame-cap `SPIN_MARGIN` from `250 µs` back to `1500 µs` (`1.5 ms`) to absorb Windows `sleep()` timer overshoot for smooth capped frame pacing.
  - Restored `larp-relay` (GPU submit) and `larp-land` (fence landing) worker priority to `ABOVE_NORMAL` on `<=12T` CPUs and full MMCSS `"Games"` on `>12T` CPUs instead of dropping them to `NORMAL`.
  - Ported LarpCity `#5602`: raised `fence_wait_detour` `WaitOnAddress` safety-net timeout from `1 ms` to `25 ms`, eliminating tens of thousands of spurious 1 ms OS timer wakeups per session.
  - Restored DirectStorage decompression workers to `BELOW_NORMAL` priority so streaming bursts never preempt frame submission or audio.

## 0.5.0 — Massive City CPU Speedup (+27%), Intel XeSS 3.0.2 (SR & FG), RTX 50 White Cutscenes Fix & NVIDIA Visual Overhaul

> **One-time shader recompile:** This release includes DXIL compiler optimizations and the RTX 50 auto-exposure fix, so your shader cache will rebuild once after updating (click **Prepare Shaders** before playing). All saves, settings, and runtimes stay intact.

### Major Performance (+27.1% CPU-bound City FPS)
Measured in symmetric alternating A/B runs vs `v0.4.15` on an RTX 3070 + 6C/12T CPU (Series S, RT Hardware):
- **City Spin (CPU-bound, 720p DLSS Ultra Perf):** `30.60 → 38.90 FPS` (**+27.1%**), 1% low `28.10 → 34.80 FPS` (**+23.8%**), median CPU frame prep `9.00 → 5.90 ms` (**−34.4%**).
- **City Spin (1080p DLSS Quality):** `28.70 → 31.20 FPS` (**+8.7%**), 1% low `26.00 → 28.70 FPS` (**+10.4%**), median CPU frame prep `9.60 → 5.10 ms` (**−46.9%**).
- **Prologue (GPU-bound, 1080p DLSS Quality):** `50.20 → 51.40 FPS` (**+2.4%**).
- **What's under the hood:**
  - Multi-threaded deferred command lists + true async compute queue enabled by default, batch-stealing `thin::submitted` with priority promotion, lock-free `HostHeap::make_from` / `resource::hosted` / `DONE_WAITERS`, and `WaitOnAddress` fence waits.
  - Zero-copy standing descriptor table fast path, `byte_views` SRV cache (~2,500 SRVs/frame), `HostList` MRU/dirty-mask tracking, minimal-span `SetRoot32BitConstants`, sharded barrier-aware heap-feed coalescing, O(1) wave-batched `mips_send`, and 128-byte unrolled AVX2 `safecopy`.
  - 6-core scheduler pack (bounded watch backoff, empirical 6-translator default, 4-class DirectStorage priority, ToolHelp32 D3D Background Thread throttling, `NtQuery` overlay telemetry) and 8 GB VRAM shield (cold-residency tuning + fixed `0x887A0001` illegal `SetResidencyPriority` on placed mips).
  - Shader compiler upgrades: OceanDrive `fold_simple_diamonds` + 4-lane descriptor loads, CFG simplification (`#3758`), parallel shader indexing, and cold-compile dedup (`#4434`).

### Intel XeSS 3.0.2 Super Resolution & Frame Generation (2×–4×)
- **Full Intel XeSS 3.0.2 support:** Works on **NVIDIA GPUs** as well as Intel/AMD. Includes **XeSS Super Resolution** and **XeSS Frame Generation (2×, 3×, 4×)** with **1-click Install XeSS** in the launcher (Play, Settings, and Runtimes, verified via pinned SHA-256).
- **Recommended Frame Generation:** In testing on NVIDIA GPUs, **XeSS Frame Generation** currently delivers the smoothest frame pacing and cleanest horizontal camera pans compared to DLSS FG and FSR FG.
- **Streamline DLSS-G overhaul:** Upgraded Streamline swap chains to 4 back buffers (`LARP_SL_BUFFERS`, default `4`), proxied direct command queue + DXGI factory, automatic NVIDIA Reflex On when DLSS FG is active, `use_markers_to_optimize = false`, `VALID_UNTIL_PRESENT` tagging, and validated camera/projection constants (`LARP_SLFG_NO_CAMERA=1` toggle) + Alt-Tab and map-screen auto re-arm (`#67`).

### Visual & Stability Fixes
- **RTX 50 white cutscenes / auto-exposure runaway fixed (PR #142 by @nuntax; fixes #39, #40, #54, #90, #115, #146):** Stops `narrow_raw_loads` from shifting leading components on wide `rawBufferLoad` calls, fixing solid-white 21:9 letterboxed cutscenes on Blackwell / 610.x drivers while keeping trailing-component trimming.
- **NVIDIA black objects, tree model swapping & flickering fixed (#109, #31, #63):** Retired 13 hand-written graphics-stage shader replacements that lacked the `#2811` `USER_ZERO` fix and added automatic stale-shader pruning during launcher updates (all 92 compute replacements remain active).
- **Unbounded commit charge during shader/pipeline compilation fixed (#129):** Throttles bulk pipeline compilation workers automatically whenever Windows available commit headroom runs low (plus `LARP_PIPELINE_WORKERS` override).
- **Ray-traced sunlight leaks indoors fixed (#66):** Applied `fast_trace_flags` only to TLAS ray queries instead of BLAS geometry.
- **Prevent display sleep & zombie headless window (#96, #121):** Keeps the display awake during gamepad play (`SetThreadExecutionState`) and exits cleanly if the game window handle is destroyed externally.
- **20-second stall stack dumps & clearer crash diagnostics (#122, #119, os error 1455):** Captures thread stacks at 20 s (before the title's 30 s watchdog kills the process), classifies `0xC0000005` watchdog exits and Windows pagefile OOM (`os error 1455`) accurately, and moves noisy `RT-HOST` messages off stderr (`#42`).

### New Launcher Controls & Polish
- **World & Performance sliders (applied live):** Draw Distance, Crowd Density, and Traffic Density under **Settings → Graphics** to cut CPU load in the city.
- **Allow Tearing toggle (#145):** Turn Off under **Settings → Graphics** (`LARP_NO_TEARING=1`) if you see horizontal tearing on non-VRR or hybrid laptop displays.
- **20 FPS cap option (#144):** Added `20` to FPS Cap choices (Play, Graphics, and F10 menu) for lower-end CPUs pairing a 20 FPS base with 2×/3× Frame Generation.
- **Subrender Workers clamped to 5–8 (#95):** Matches the runtime bitmask cap so selecting higher values never silently falls back to 5.
- **Launcher fixes:** Clear `Experimental` badges (`#79`), `dataDir` path warning (`#60`), fixed failure banner action buttons (`refineFailureNotice`), and merged community PRs `#74` (window restore) and `#82` (runtime download polish).

## 0.4.15 — Fixed v0.4.14 Package (Correct Game Executable)

- **v0.4.14 shipped an old `vodka.exe`:** the v0.4.14 download had the new launcher but a game executable from before v0.4.12. Ultrawide, DualSense triggers and haptics, DLAA / Ultra Quality, the City CPU Pack, the NVIDIA black-objects fix and the `mods` folder did not work, even though the launcher showed their options. This release ships the right `vodka.exe` with everything listed for 0.4.12–0.4.14. Update and everything works as described; no settings change is needed.
- **Release check:** both programs now carry a build ID, and the release script refuses to package an executable from any other build, so this cannot happen again. `vodka.exe` writes its build ID at the top of its log.
- **VI-Ultrawide credits** are back in `licenses\` (left out of the v0.4.14 zip).

## 0.4.14 — City CPU Pack (+7% FPS), DualSense Adaptive Triggers & Haptics, DLAA / Ultra Quality, Simple F9 Overlay

Drop-in update over `v0.4.13` with **zero shader-cache or PSO-cache invalidation**:

- **City CPU Performance Pack (+2.25 fps / +7.4% median in city A/B benchmark on RTX 3070, even larger on CPU-bound setups):**
  - **8-shard fed graphics heap (`#3859`):** eliminates global mutex contention across worker threads and copies upload bytes outside the lock.
  - **Pager refusal spin-loop backoff (`#3746`):** stops streaming threads from burning a full CPU core when VRAM budget saturates in the city.
  - **Intel `CLZERO` load-time binary patching (`#4648`):** replaces Xbox `clzero` zeroing loops with native x86-64 thunks on Intel CPUs instead of trapping via Windows VEH exceptions.
  - **Multi-threaded row-band texture detile (`#3635`):** splits large (>= 16 MiB) texture detiles across up to 4 threads.
  - **Faster decompression, audio & memory:** `libdeflate 1.27` (3x faster zlib), `libopus 1.5.2`, XMA 2-level O(1) VLC + `quant_table()`, and 256 MB arena page retention (`LARP_ARENA_KEEP`, default 256 MB).
  - **Direct GPU alias copies (`LARP_ALIAS_DIRECT`):** copies same-family aliased textures directly on the GPU; opt-in `LARP_ASYNC_COMPUTE=1` for true compute queue.
- **DualSense adaptive triggers, PS5 rumble, light bar & USB haptics (#48, #52, #55):** ported from LarpCity (`#1525`, `#840`, `#1380`, `#1672`) with launcher controls under **Controls** (adaptive triggers, trigger strength, light bar, USB haptics).
- **Native / DLAA and Ultra Quality upscaler modes (PR #46 by @endcerro):**
  - **Native / DLAA (1.0):** renders at full output resolution (DLAA on DLSS, Native AA on FSR). Series X only (hidden and safely clamped to Quality on Series S).
  - **Ultra Quality (0.77):** 1472x832 at 1080p, between Quality and Native, works on both profiles.
- **Simple F9 Performance Overlay:** pressing **F9** now cycles **Off → Simple** (compact 2-row corner HUD: FPS, frame-gen rate, frame time, and 1% low) **→ Full** (graph, lows, GPU, CPU, busiest thread, RAM, VRAM breakdown, pipelines) **→ Off**. `LARP_PERF_OVERLAY=mini` starts in Simple mode.
- **Controller tutorial pop-ups fix:** detects connected Xbox/XInput controllers at startup (matching PlayStation detection) so tutorial pop-ups show controller prompts instead of keyboard keys.
- **Smarter crash banner & launcher guard (#32):** GPU reset (`0x887A0005`) banners only suggest fixes not yet applied in PC Setup (with 1-click **Apply missing fixes** / **Open Graphics Settings** / **Open Logs Folder** buttons), and the launcher refuses to spawn `vodka-launcher.exe` recursively if mistakenly selected instead of `vodka.exe`.

## 0.4.13 — Ultrawide, CPU in the Overlay

- **Ultrawide support (#35):** new **Ultrawide** toggle in the Graphics page. With it on, the game renders at your monitor's own resolution (21:9 such as 3440x1440, 32:9 such as 5120x1440, or any other shape) with the HUD, menus and loading art laid out for it. This is [VI-Ultrawide](https://github.com/outcome/VI-Ultrawide) v0.1.9 by **outcome**, built into `vodka.exe`; thanks to outcome for it. Options (fixed resolution, FOV, HUD size) are in `ultrawide\uw-options.ini`. Off by default.
- **CPU in the performance overlay (F9):** VODKA's CPU use, the whole PC's, and the busiest thread as a share of one core (shown in orange from 90 %, where that thread limits the frame rate).

## 0.4.12 — Black Textures Fix, PC Setup, Mods Folder

- **Fewer black or flashing cars, faces, props and terrain on NVIDIA (#31, #36, #38):** ported LarpCity's fix (PR #2811) for an NVIDIA driver bug that hands some shaders an older draw's data, which got worse over a session and happens on every VRAM size. The shader cache is rebuilt once after updating.
- **New PC Setup page:** checks pagefile, NVIDIA shader cache profile, the GPU used on two-GPU PCs, hardware-accelerated GPU scheduling, driver, game files, controller remappers, overlays, RAM and disk, and the right settings for your VRAM (Series S; texture detail −2 on 6 GB cards). **Apply all recommended** fixes them in one go. Opens once on first start.
- **Import saves from LarpCity:** PC Setup finds LarpCity saves (or a folder you pick) and copies them in, backing up your VODKA saves first.
- **Mods folder:** `.dll` / `.asi` mods in `mods\` beside `vodka.exe` load before the game starts (ported from LarpCity; `.asi` files beside ViceHook are left to it; `LARP_NO_MODS=1` turns it off).
- **MFG-Unlocker menu no longer pops up on first start:** VODKA already configures it; open it with its hotkey when you need it.
- **Clearer crash messages:** `0xE06D7363` crashes now say what failed with a hint, and crashes while preparing shaders get their own advice (click Prepare Shaders again; it continues where it stopped).
- **NVIDIA only:** VODKA is now stated as NVIDIA-only. AMD users: please use LarpCity's AMD build.

## 0.4.11 — Series S at 4K Crash Fix

- **Series S no longer crashes at start with a 4K output (`0x80000003` at `+0x247af2d`):** switching the console profile to Series S after playing on Series X (which saves a 3840x2160 output), or choosing 4K on Series S, crashed the game right away. VODKA now sizes the title's back-buffer memory for 4K on both profiles.

## 0.4.10 — Update Mirror

- **Updates keep working when GitHub is down:** the launcher checks GitHub first and falls back to the mirror at [git.gtahub.st/skuza/vodka](https://git.gtahub.st/skuza/vodka) when GitHub cannot be reached or the download fails. Each download is still checked against the `SHA256SUMS.txt` of the release it came from.

## 0.4.9 — Foliage Vertex Explosion Fix

- **No more vertex explosions on palms, plants and ground cover (#16):** the four hand-written mesh shader replacements added in v0.4.6 (`adc5c689`, `89a62261` foliage, `a6a6702e` ground cover, `b7a81f5b` PBR mesh) are no longer shipped, and `vodka.exe` skips them even if an older copy is still in `shader-replace\` (the launcher update only adds files); the layer's own translated shaders are used for them again. The foliage ones mixed up meshlets in packed groups, so some triangles joined vertices from the wrong meshlet. Thanks to @dliedke for narrowing it down.

- **Clearer crash message (#12, #15):** when VODKA itself stops on an internal error, the launcher now says so and shows where, instead of blaming VRAM, the pagefile or the GPU choice.

## 0.4.8 — Borderless Letterboxing on 16:10 & Ultrawide, Community & Support Links

- **Borderless fullscreen keeps the picture's shape (PR #22 by @SixEyedVixen):** on monitors that are not 16:9 (16:10 such as 2560x1600 or 1920x1200, ultrawide such as 3440x1440), borderless mode no longer stretches the 16:9 picture. The game window is sized to the picture and centred, with black bars over the rest of the monitor; the bars hide when the game is minimized and follow the window to another monitor or after a display or scaling change. 16:9 monitors behave as before. `LARP_BORDERLESS_STRETCH=1` brings back the stretched picture. Not applied under Wine.
- **Launcher:** new **Join Fluxer** (VODKA community server) and **Support VODKA** (Ko-fi) buttons at the bottom of the sidebar, above the version card. They open in your default browser.
- **README:** links to the [VODKA Fluxer server](https://fluxer.gg/KWtkSeP9) and [Ko-fi](https://ko-fi.com/skuza).

## 0.4.7 — AMD RX 9070 XT `amdxc64.dll` Crash Fix, Async Opus/DSP Audio Crackling Cure, O(1) XMA Cursor & Fixed Launcher Crash Log Reader

Drop-in stability & audio hotfix over `v0.4.6` built with **Fat LTO (`x86-64-v3`)** and `vodka-launcher.exe` `0.4.7`:

- **AMD RDNA4 / RX 9070 XT `amdxc64.dll+0x861b9f` Crash Fix (Issue #8, LarpCity `#1723`):**
  - `getDimensions` on descriptor-heap buffers now uses a dedicated non-uniform handle (`size_view_handle` in `lower.rs`), `merge()` keeps uniform and non-uniform heap-handle indices apart (`heap_index_kinds` in `opt.rs`), and `fold_uniform_wave_reads` no longer clears `nonUniformIndex` on handles feeding `getDimensions`. Fixes the repeatable `0xC0000005` (`read 0x8`) crash in `amdxc64.dll` during shader compilation on RX 9070 XT (Adrenalin 25.x / 26.x).
- **Audio Crackling Fix — Async Opus Decode & DSP Reverb + O(1) XMA Reads (Issue #7, LarpCity `#3858` & `#3828`):**
  - **Async Opus & DSP Convolution (`apu.rs`, `dsp.rs`, `LARP_AUDIO_ASYNC`, default on):** Moves Opus packet decoding (`1..=4` `THREAD_PRIORITY_HIGHEST` workers) and 1024-frame FFT convolution reverb (`1..=2` `THREAD_PRIORITY_HIGHEST` workers) off the title's real-time audio mixing thread, preventing audio crackles during frame pacing or streaming spikes.
  - **O(1) Sequential XMA Frame Cursor (`xma.rs`, `audio.rs`):** Adds `PacketCursor` to carry the within-packet frame index across sequential XMA reads instead of rescanning from `first_frame_bit` on every frame (`O(N^2)` → `O(1)`).
- **Fixed Launcher Crash Log Lookup (`launcher/src-tauri/src/process.rs`, Issue #9):**
  - Fixed `read_recent_crash_tail` resolving `data\data\7952987A\crashes.log` instead of `data\7952987A\crashes.log`, so exact `0x80000003` offsets (like `+0x2237178` missing/corrupt `appdata0.rpf`) and faulting DLLs are now diagnosed reliably.

## 0.4.6 — Live Mid-Game KBM/PS5/Xbox Button Prompts, Native PS5/DS4 Controller Support (No SDL3 Needed), Crash Diagnostics & LarpCity Stability/Streaming PRs (0% Shader & PSO Cache Impact)

Drop-in update over `v0.4.5` with **0% DXIL shader-cache and 0% PSO-cache invalidation** (all cached shaders, pipelines, saves, settings, and runtimes stay intact). Built with **Fat LTO (`x86-64-v3`)** and `vodka-launcher.exe` `0.4.6`:

- **Live Mid-Game Auto-Switching Button Prompts (`Prompts = auto` — KBM ↔ PS5 ↔ Xbox, ported from LarpCity `#3135`):**
  - Embeds PC key caps, PlayStation symbols, and stock Xbox icons together into a single live Scaleform icon movie (`larp_live.LiveIcon`) with an `ApplicationDomain.getDefinition` detour, so **every prompt already on screen** (HUD, instructional buttons bar, weapon wheel, map, settings, doors, vehicles, QTEs) switches live on the very next frame based on the last active input device, with stick-drift filtering and a 4-count raw mouse motion threshold so bumping the desk doesn't flip prompts.
- **Native Windows HID PlayStation Controller Support (`gameinput/playstation.rs`):**
  - DualSense, DualSense Edge, DualShock 4, and Sony Wireless Adapter now work out of the box over **USB and Bluetooth** with **zero `SDL3.dll` required** (automatically falls back to native HID whenever SDL3 is not installed or doesn't claim the pad), fixing "No controller input" reports on PS5/PS4 pads.
- **Ported LarpCity Stability & Streaming PRs:**
  - **`#3033` (`fence.rs`, `queue.rs`):** Held queue `Wait`/`Signal` entries now retain a COM reference (`FenceRef`), preventing `0xC0000005` use-after-free crashes when a fence is released while queued.
  - **`#3951` (`dstorage.rs`):** Per-worker `ReOpenFile` handle pool eliminates Windows `FILE_OBJECT` lock serialization across storage workers (~4× faster parallel archive reads during loading and driving).
- **Friendly Crash Diagnostics in VODKA Launcher (`launcher/src-tauri/src/process.rs`):**
  - Automatically reads `data\7952987A\crashes.log` on non-zero exit and displays plain-English causes & fixes for `0xC0000005`, `0x887A0005`/`0x887A0006` (GPU device removed), `0xC0000409` (`WaterTarget`/iGPU/pagefile), `0x80000003` (exact `+0x...` game assertion offsets), and exit `78` (unsupported GPU).
- **Known Issue:**
  - **Glass RT reflections (#5):** Jason's body/clothes are missing in glass ray-traced reflections (only hair/cap/beard silhouette appears); tracked in [#5](https://github.com/skuza-oss/vodka/issues/5).

## 0.4.5 — HDR10 Output, Ray Tracing Off Moved to Advanced & Missing `shader-replace` Pre-Launch Guard (0% Shader & PSO Cache Impact)

Drop-in update over `v0.4.4` with **0% DXIL shader-cache and 0% PSO-cache invalidation** (all cached shaders, pipelines, saves, settings, and runtimes stay intact). Built with **Fat LTO (`x86-64-v3`)** and `vodka-launcher.exe` `0.4.5`:

- **HDR10 Output (`hdr = on` / `LARP_HDR=1`, ported from Darner/bandaid):**
  - Queries Windows HDR display luminance via `IDXGIOutput6` (`XDisplayTryEnableHdrMode`), sets `DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` + HDR10 static metadata on 10-bit swap chains, and falls back cleanly to SDR when Windows HDR is off.
  - Handles two-plane HDR10 presentation (Series S HUD plane over HDR10 scene) with sRGB→BT.2020→PQ UI conversion at configurable paper white (`LARP_HDR_PAPER_WHITE`, default 150 nits), PQ-encodes the in-game `F9`/`F10` overlays, and wires `TRANSFER_PQ` into FSR Frame Generation.
  - Selectable via **VODKA Launcher** (**Settings → Graphics → HDR10**), the in-game **F10 → Picture** menu, `settings.ini` (`hdr = on | off`), or `LARP_HDR=1`.
- **Moved Ray Tracing Off to Advanced (`launcher`):**
  - Removed **Ray tracing** from the **Play** screen Quick Settings and moved it to **Settings → Advanced** with a clear warning, since the title relies on hardware RTGI/reflections and turning RT Off causes broken indoor lighting and blown-out bloom.
- **Friendly Missing `shader-replace` Pre-Launch Check (`launcher`):**
  - Validates that the `shader-replace` folder exists beside `vodka.exe` before launching and shows a clear message telling users to extract the full `vodka-win64.zip` archive instead of failing with exit code 1.

## 0.4.4 — Redesigned VODKA Launcher UI (Downhill Revived-Style Shell, Archivo Typography & Interface Scaling) (0% Shader & PSO Cache Impact)

Drop-in launcher update over `v0.4.3` with **0% DXIL shader-cache and 0% PSO-cache invalidation** (all cached shaders, pipelines, saves, settings, and runtimes stay intact; `vodka.exe` runtime is identical to `v0.4.3` Fat LTO `x86-64-v3`):

- **New Downhill Revived-Style Launcher Shell (`launcher/src/shell.css`, `main.ts`):**
  - Clean sidebar rail with the VODKA wordmark and a persistent footer bar holding live status, **Prepare Shaders**, and the **Play / Stop** button.
  - Bundled **Archivo** webfont (`archivo-latin.woff2` / `archivo-italic-latin.woff2`, SIL OFL) and rebuilt layout strictly using the 14 existing theme tokens so every color theme continues to sync seamlessly.
  - Redesigned **Play** screen quick-settings rows, live FPS/stats panel, unified page headers, and cleaner **Settings** tab bar.
- **Interface Size / WebView Zoom (`Appearance → Interface size`):**
  - Added live UI scaling powered by Tauri's `getCurrentWebview().setZoom(...)` (with `core:webview:allow-set-webview-zoom` capability) and updated default window dimensions (`1040×700`, minimum `820×560`, dark `#0c0b0a` background on startup to prevent white flash).

## 0.4.3 — HDR-Safe AMD RCAS/CAS Sharpening (Replacing NIS) + Native Hybrid Rockstar PC Keyboard & Mouse + PC Key-Cap Prompts (0% Shader & PSO Cache Impact)

Drop-in update over `v0.4.2` with **0% DXIL shader-cache and 0% PSO-cache invalidation** (all cached shaders, pipelines, saves, settings, and runtimes stay intact). Built with **Fat LTO (`x86-64-v3`)**, `_Mtx_init_in_situ` verified, `384/384` unit tests passing, and `vodka-launcher.exe` `0.4.3`:

- **HDR-Safe AMD RCAS & CAS Sharpening (`larp-gpu/sharpen.rs`, replaces NVIDIA NIS):**
  - Dropped NVIDIA NIS (`nis/` removed) and added native compute shaders for **AMD FidelityFX RCAS** (default — analytical anti-ringing lobe bounds + single-pixel denoise damping for RT/DLSS) and **AMD FidelityFX CAS** (3×3 contrast-adaptive micro-contrast), selectable live via **VODKA Launcher** (**Settings → Upscaling & Frame Gen**), the in-game **F10 overlay**, `settings.ini` (`upscaler_sharpener = rcas | cas`), or `LARP_SHARPENER`.
  - Both shaders wrap linear pre-tonemap HDR in a hue-preserving perceptual Reinhard transform with a local neighborhood radiance ceiling, eliminating NIS's dark halos, shimmering midtones, and bloom blowups.
  - Default upscaler sharpening is now subtle **`0.2` HDR-safe RCAS** (`Auto (0.2)`), easily adjustable (`0.1`–`1.0`) or disabled (`Off`) live.
- **Native Hybrid Rockstar PC Keyboard & Mouse Support (ported from `CNF-Mouse-Keyboard`, `Night6767/NativeKeyboardandMouse`, `Darner`, and `larpcity/larp`, GPL-3.0-or-later):**
  - **Surgical Native RAGE Action Bridge (`larp-hle/native_actions.rs`):** Scroll-wheel weapon switching (`WheelUp`/`WheelDown` on foot and in Weapon Wheel, leaving Map zoom & Menus untouched), `H` headlights without ducking, `G` quick-throw / detonate explosives, `X` swap camera shoulder while aiming (suppresses jump), `Ctrl` underwater dive, `RMB` car/boat drive-by aim without braking or opening Weapon Wheel, and **0 ms** instant minigame right-stick detection (lockpicking, hotwiring, fishing).
  - **Per-Seat Driving, Boats, Aircraft & Smart Camera Auto-Center (`larp-hle/vehicle.rs`, `mouselook.rs`):** Land vehicles (`W`/`S` gas/brake, `Shift`/`Ctrl` lean, `Space` handbrake, `LMB` fire, `RMB` aim), boats (`Space` stays boat-to-boat jump), Cinematic Camera (`Space` Auto Drive, `LMB`/`RMB` speed), aircraft (`Q`/`E` rudder yaw, `Space` fire), wheelchair detection, and `VehicleAutoCenter = auto` (1.5 s GTA V PC free-look hold, `F8` cycles live).
  - **PC Keyboard Key-Cap & PlayStation Button Prompts (`larp-game/prompts.rs`, `Prompts = auto`):** Replaces on-screen Xbox icons with crisp vector PC key caps dynamically matching `bindings.ini` (switchable to `auto`, `keys`, `xbox`, or `playstation`).
  - **Live `F10 → Controls` Editor & Upgraded Launcher Keybinds Tab (`menu.rs`, `bindings.rs`, `launcher`):** Live in-game rebinding (including `Mouse1`–`Mouse5` and `CapsLock`) with atomic saves, `0xE000` extended scan codes, Settings header/separator hover skip & scroll-edge clipping, controller coexistence without stationary mouse stealing focus, automatic default `bindings.ini` creation, and `Classic` in-game controller scheme reminders.

## 0.4.2 — Borderless Fullscreen Default, Window Modes & Alt-Tab Pipeline Compilation Fix (0% Shader & PSO Cache Impact)

Drop-in update over `v0.4.1` with **0% DXIL shader-cache and 0% PSO-cache invalidation** (all cached shaders, pipelines, saves, settings, and runtimes stay intact). Built with **Fat LTO (`x86-64-v3`)**, `_Mtx_init_in_situ` verified, `274/274` unit tests passing, and `vodka-launcher.exe` `0.4.2`:

- **Window Modes (`Borderless Fullscreen` default + `Windowed`) — ported from `larpcity/larp` (`#116`, `#804`, `#1650`, `#2533`):**
  - Launches into **Borderless Fullscreen** by default with Direct Flip / Independent Flip (MPO), G-SYNC/VRR support, and instant Alt+Tab.
  - Added **Window mode** (`Borderless` | `Windowed`) to the **VODKA Launcher** (**Settings → Graphics**), the in-game **F10 overlay** (live switching, `When::Now`), `settings.ini` (`display_mode`), and `LARP_DISPLAY_MODE` env var, while keeping **Alt+Enter** instant toggling in sync.
  - Added **Per-Monitor DPI v2** borderless placement (`PerMonitorDpiAwareness`) so 125%/150%/200% Windows scaling places borderless windows at exact physical monitor pixels, plus oversized-swapchain / Composed Flip `WM_ACTIVATE` topmost Z-order handling so Alt+Tab never gets trapped behind the game.
- **Fixed Alt-Tab Pipeline Compilation Slowdown on Windows 11 (`larp-hle/runtime.rs`, `larp-gpu/pipeline/make.rs`):**
  - Opted the process out of `PROCESS_POWER_THROTTLING_EXECUTION_SPEED` (Windows 11 EcoQoS / background CPU throttling) in addition to `PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION`.
  - Opted `larp-pipelines-*` compile workers out of `THREAD_POWER_THROTTLING_EXECUTION_SPEED` and kept them at `THREAD_PRIORITY_NORMAL` during bulk startup/loading pipeline compilation (`HOLD` / `AT_PHASES`), automatically dropping back to `THREAD_PRIORITY_BELOW_NORMAL` once gameplay begins so Alt-Tabbing to a browser no longer starves pipeline builds.

## 0.4.1 — Fixed Warm-Start & Startup Blocky Shadows + DLSS Ray Reconstruction Car-Window & Denoiser Fixes (0% Shader Cache Impact)

Drop-in update over `v0.4.0` with **0% DXIL shader-cache invalidation** (all 25,689 translated shaders stay cached; static-sampler PSO blobs re-save once on first launch via NVIDIA's driver cache). Built with **Fat LTO (`x86-64-v3`)**, `_Mtx_init_in_situ` verified, `211/211` `larp-gpu` + `larp-game` unit tests passing, and `vodka-launcher.exe` `0.4.1`:

- **Warm-Start Blocky Shadows & Scrambled Static Samplers Fix (ported `larpcity/larp` `#1858` + `#3431`):**
  - Added [samplers.rs](crates/larp-gpu/src/pipeline/samplers.rs) priming all **27** static samplers in a fixed deterministic order right after `D3D12CreateDevice` on Windows NVIDIA and hashing their hardware table places into PSO blob names — permanently fixing warm-start blocky shadows and sampler mismatches across launches.
- **First-30s Blocky / Missing Shadows Fix (`pipeline/host.rs`):**
  - Kept depth-only shadow-map / static shadow-cache passes (`NumRenderTargets == 0`) synchronous while leaving depth-tested color world geometry (`NumRenderTargets > 0`) asynchronous, preventing dropped shadow casters during initial shadow-cache population.
- **DLSS Ray Reconstruction Car-Window Red Artifact & Shadow Grain Fix (`run.rs`, `larp-game`, `dlss.rs`, `rr.rs`, `rr/convert.rs`):**
  - Stopped automatically disabling the title's shadow and reflection spatial denoisers under `ray_reconstruction = on` (eliminating red/salmon car-window reflection blotches, stationary shadow grain, and `-16%` to `-34%` reflective-scene GPU regressions; `LARP_TITLE_DENOISERS=0` / `=reflections` kept as opt-in switches).
  - Wired `DLSS.Input.Bias.Current.Color.Mask` into DLSS Ray Reconstruction (preferring the title's reactive transparency mask with a computed `R8_UNORM` bright-specular reactive fallback).

## 0.4.0 — Open-World Performance Sprint (+19.7% City FPS vs LarpCity v1.2.6-rc.2), DLSS Ray Reconstruction, Lock-Free Recording & Water Foam Fix

Major performance, visual quality, and correctness release built with **Fat LTO (`x86-64-v3`)** and `_Mtx_init_in_situ` verified:

> **Note:** Because `v0.4.0` includes the `#3145` DXIL optimizer and water-foam shader fixes, shaders will re-translate once on first launch (or ahead of time via `vodka.exe prepare-shaders`). Your saves, settings, and runtimes are untouched.

- **Open-World CPU & GPU Performance Sprint (`larp-gpu`, `larp-formats`, `larp-hle`, `apps/larp`):**
  - **Lock-Free Recording & Sharded Hot Maps (`subrender.rs`, `draw.rs`, `list.rs`, `passes.rs`, `texevents.rs`):** Sharded hot lookup maps, cached `DispatchMesh` List7 recording paths, and eliminated recording-thread mutex contention — cutting dense open-world City CPU frame prep by **38.1%** (`3.9 ms` vs `6.3 ms` on `LarpCity v1.2.6-rc.2`).
  - **GPU Queue Overlap & Coalesced Uploads (`host.rs`, `heapfeed.rs`, `fence.rs`, `mips.rs`):** Coalesced graphics uploads, early copy-fence dispatch, deferred detiling, `mimalloc` global allocator, **AVX2 BCPack** texture decompression, and 2-worker XMA audio decoding (`#2458`).
  - **DXIL Shader Optimizer (`larpcity/larp` `#3145`, `#3096`, `#3121`, `#1965`):** Multi-pass bitcode optimizer (`opt.rs`) + updated hand-written compute shader replacements (`111` signed `.dxil` total, including `b1317a69b11072be`).
- **DLSS Ray Reconstruction & RTX 20/30 INT8 Acceleration (`larp-gpu`, `vodka-launcher.exe` `0.4.0`):**
  - Ported **DLSS Ray Reconstruction** (`PR #930`, `rr.rs` + G-buffer conversion) and RTX 20/30 **INT8 DLSS-G acceleration (`dlssg_sm86`)** with full launcher & `scripts/get-runtimes.ps1` support.
- **Expanding Water Foam Bug Fix & Upstream Water/SSR Fixes (`larp-shader`):**
  - **Water Foam Simulation Fix (`bitcode.rs`, `lower.rs`):** Guarded `v_mul_legacy_f32` (`0.0 * ±Inf` / `0.0 * NaN` always returns `0.0`), expanded `strict_fp_insts()` across the full backward dataflow cone of `dx.op.isSpecialFloat.*` / `ORD` / `UNO` and non-finite producers/consumers (`ShallowWaterSim:CS_SweepX/Y/Sweep`, `PS_FoamIntensity`, `PS_InteractionFoam`), and preserved the `< 1.0` clamp in `fract()` under `fast_fp` (`ShallowWaterSim:CS_AdvectionStep`) — fixing the expanding white foam band covering open water.
  - **Upstream Water/SSR Fixes:** Ported `larpcity/larp` `#3251` (`rcp_quantized`/`rcp_rounded`, fixing 4×4 water/glass SSR squares on NVIDIA) and `#3531` (`CS_CullWaterPatchesUsingCalmingInfo` + plane-shot idle LDS read fault). All `148/148` `larp-shader` unit tests pass.

### Benchmark Summary (`v0.4.0` vs `LarpCity v1.2.6-rc.2` — Back-to-Back Warm Runs)
Measured on **RTX 3070 8 GB + Ryzen 5 7600**, Xbox Series S preset, **1920×1080 DLSS Quality (Preset K)**, **Hardware Ray Tracing ON**, **Native / Frame Generation OFF**, 8 workers, `-NoCardTimes`:

| Benchmark | **VODKA v0.4.0** | LarpCity `v1.2.6-rc.2` (`06c7b857`) | Gain |
| --- | ---: | ---: | ---: |
| **City — Median (120 s open world)** | **`30.4 fps`** (`33.0 ms`) | `25.4 fps` (`39.4 ms`) | **+19.7%** (`+5.0 fps` / `-6.4 ms`) |
| **City — Matched Draws (`8.4k–9.1k`)** | **`29.8 fps`** | `26.0 fps` | **+14.6%** (`+3.8 fps`) |
| **City — 1% Low (p99 frametime)** | **`23.4 fps`** (`42.8 ms`) | `20.4 fps` (`49.1 ms`) | **+14.7%** (`+3.0 fps`) |
| **City — CPU Frame Prep** | **`3.9 ms`** | `6.3 ms` | **-38.1%** (`-2.4 ms`) |
| **Prologue — Median (best of 2 `rc.2`)** | **`47.0 fps`** | `43.2 fps` | **+8.8%** (`+3.8 fps`) |
| **Prologue — 1% Low (p99 frametime)** | **`36.2 fps`** | `33.0 fps` | **+9.7%** (`+3.2 fps`) |
| **Prologue — Peak VRAM** | **`6,122 MB`** | `6,414 MB` | **-292 MB** |

## 0.3.2 — Phone/Map/Shirt Streaming Fix, DLSS MIP Bias, Boxon CPU/Bandwidth Turbo, First-Person View & DualSense Touchpad (0% Shader & PSO Cache Impact)

Drop-in update over `v0.3.1` with **0% shader-cache and 0% PSO-cache invalidation** (keeps your entire warm shader/PSO cache, saves, settings, and runtimes). Built with **Fat LTO (`x86-64-v3`)**, `_Mtx_init_in_situ` verified, and **234+ unit tests passing**:

- **Phone/Map Stall & Stuck Low-Res Shirt/Textures Fix (`larpcity/larp` `#2411`, fixes `#2026` & `#2062`):**
  - Preserves the native `3977 MB` total streaming pool on 8 GB GPUs while still scaling category targets (`2416 MB`), reserves large-block costs before allocation, and allows existing small-page slots to be reused at the budget limit — fixing black/delayed in-game phone & map screens and character clothing/world textures getting stuck blurry.
- **Automatic DLSS/FSR Texture Sharpness (`larpcity/larp` `#2018`, `LARP_MIP_BIAS`):**
  - Applies NVIDIA's official `log2(render_w / display_w) - 1.0` sampler LOD bias (`auto`, `auto-soft`, or explicit float; `LARP_MIP_BIAS=0` to disable) while DLSS/FSR is active so textures stay crisp under DLSS Quality.
- **Black Phone Photos & Heap Leak Fixes (`larpcity/larp` `#2259`, `#1836`, `#1903`):**
  - Brackets `copy_into_block` readbacks with `COPY_SOURCE` Enhanced Barriers (fixing black in-game phone camera photos on AMD), evicts per-heap caches when descriptor heaps are destroyed (`#1836`), and computes F9 1%/0.1% frame-time lows consistently in O(N) (`#1903`).
- **City CPU, Write-Watch & Copy-Queue Turbo (`Androtim/MiniXS` `#482` / `CaullenOmdahl/Boxon` + `larpcity/larp` `#1066`, `#1073`, `#1161`, `#1566`, `#1602`, `#1926`, `#2158`, `#2159`, `#2167`):**
  - 64-way address-striped `watch.rs` (`JOURNALS[64]`, `WRITE_WATCH_LOCKS[64]`, two-level lock-free `PUBLISHED` bitmap, off-lock VEH block opening) + single-pass mapped-view alias lookup (`#1926`).
  - 4 KiB sub-page dirty tracking (`LARP_DIRTY_4K`) + 2 MiB `cold_skip` (`LARP_COLD_SKIP`) cutting shadow upload bandwidth, plus hybrid 1.5 ms frame-pacing spin tail (`frame.rs`) and dynamic `avrt.dll` MMCSS `"Games"` worker boost (zero static import).
  - Early copy-fence signaling during prep (`#1161`), preordered disjoint copy streaming (`#1066`/`#1073`), coalesced `heapfeed` copy regions (`#1602`), seqlock `finals` bounds (`#1566`), sorted-cursor RT instance scan (`#2167`), and retained allocator/query capacities (`#2158`/`#2159`).
  - **Measured gains (even before Fat LTO):** Prologue 1% low jumped to **`36.70 fps`** (new all-time record, **+11.30 FPS vs v0.2.2**), `3000–4500` draws broke **`40.70 fps`**, `cpu_med` hit **`2.90 ms`**, and City `7000+` draws 1% low jumped to **`27.60 fps`** (with `LARP_CARD_TIMES=1`).
- **HLE Stability & QOL Pack (`larpcity/larp` `#86`, `#2151`, `#2215`, `#2217`, `#2287`, `#2392`, `#2485`, `#2514`):**
  - **First-Person View Toggle (`#86`):** Toggle first-person camera via **`F7`**, the **`F10` menu**, or `LARP_FIRST_PERSON=1` (diagnostic capture moved to `F6`).
  - **DualSense / DualShock 4 Touchpad (`#2485`):** Touchpad click now maps cleanly to `VIEW` (camera/interaction).
  - **Keep Compiled Pipelines on Exit/Restart (`#2514`)**, zero-alloc keyboard polling (`#2151`), `ID3D12Fence::SetEventOnCompletion(NULL)` blocking (`#2215`), `XTaskQueueTerminate` & `XAsyncGetStatus` race fixes (`#2217`/`#2287`), and `xmem` placeholder joins (`#2392`).

## 0.3.1 — Black Close-Up Terrain & Streamed Texture Fixes (0% Shader Cache Impact)

Fixes black ground/terrain textures appearing up close (and intermittent black placed-texture slots) with **zero shader-cache invalidation**:

- **First-Filled Mip Level View Clamping (`LARP_FILLED_LEVELS`, default ON; `=0` to disable) — ported from `DropItLikeItsHot` (`RicerBoy/DropItLikeItsHot`) / `larpcity/larp` `#764`:**
  - When a placed texture's finer mip levels (`mip 0`/`mip 1`) have unmapped pages that would otherwise sample as zeros (rendering normal from afar on coarse mips, then black up close), views now clamp to the first mip level whose bytes are all present (`shown_from`) and re-check every 8 frames (`filled_watch`) to automatically upgrade the slot once finer mips arrive.
- **Placed Descriptor Remake & Pending Heap Queue Fix — ported from `larpcity/larp` `#939` + `Androtim/MiniXS` `#469` / `#471`:**
  - Fixes a `normalize_placed_desc()` interaction where re-placing a texture of the same shape at the same address reused the prior normalized descriptor key, causing `mirror` / `texture_drain` to skip rebuilding the D3D12 SRV before `unmake_shown` nulled the old texture's slot (black squares/ground patches).
  - `placed_record()` and `texture_drain()` now force `descriptor::remake()`, and `remake()` shares `with_host_or_pending()` so slots written before a shader-visible heap materializes are queued in `heap.pending` instead of silently dropped.
- **DirectStorage Unrun Mip-Read Cleanup — ported from `larpcity/larp` `#2231`:**
  - Calls `larp_gpu::mips::landed(into, false)` whenever unrun mip reads are dropped in `close_lane` or early-return `queue`, preventing leaked transient mip buffers and stuck `reads_pending` state.

## 0.3.0 — Major FPS & 1% Low Overhaul, Audio Crackling Cure, RAM/VRAM Leak Fixes, Fat LTO + PGO & Themed Overlays

Massive performance, stability, audio, memory, and UX release built with **Fat LTO + real Prologue/City Profile-Guided Optimization (`x86-64-v3`)**, integrating verified fixes from upstream `larpcity/larp` (GPL-3.0-or-later) and **GIMZZY v3.0.0** (GPL-3.0-or-later):

- **Audio Crackling Cure (`larp-hle` — ported from GIMZZY v3.0.0):**
  - Elevated the XMA decoder thread to `THREAD_PRIORITY_TIME_CRITICAL` with Windows MMCSS `"Pro Audio"` registration (`critical=true mmcss=true`) and preserved Windows wake priority boosts (`LARP_PRIORITY_BOOST=keep`).
  - Enabled x86_64 MXCSR Flush-to-Zero + Denormals-Are-Zero (`0x8040`, default ON; `LARP_DENORMALS=keep` to opt out) on all title and audio threads to eliminate denormal CPU spikes.
  - Added a 60 ms decoded-ahead XMA lead buffer, pooled `(VecDeque<i16>, Vec<i16>, Vec<u8>)` audio scratch wired to VODKA's `xma::read_frame_into()`, non-blocking `try_lock()` instant refill in `advance_read()` (with ring wrap fix), 50 ms `dry_since` underrun hold + `refill` resume, and pooled `OpusDecoder` instances in `apu.rs`.
- **RAM & VRAM Leak Fixes + Hitch Elimination (`larp-gpu`, `larp-hle` — GIMZZY v3.0.0 + upstream `#1017`, `#1403`, `#1549`, `#1585`, `#1717`):**
  - Added NVIDIA DXCache working-set trimmer (`drivercache.rs`, `LARP_DRIVER_CACHE_TRIM`, default ON) using `VirtualUnlock` — reclaimed up to **2,992 MB (~3.0 GB)** of system RAM working set in live open-world runs.
  - Added non-blocking `sweepfree` retirement (`LARP_SWEEP`, `LARP_BURY_LAG=64`) eliminating multi-second GPU settle hitches, and `cardwait` (`LARP_CARD_WAIT`) with 1 s wait slices and device-removal watchdog.
  - Gated diagnostic `PLACED_RAW`/`PLACED_TWINS` tables behind `#[cfg(feature = "diagnostics")]`, normalized placed descriptors with an unconditional 1M ownerless cap, and added a lock-free epoch-validated per-frame placed-view shape ring (`LARP_VIEW_SHAPES`).
  - Ported size-segregated texture heaps (`#1017`, preserving VODKA's 32 MiB compact mode), 16 MiB GPU-owned copy slabs (`#1717` `ownedslab.rs`), 4-arena idle staging cap (`#1403`), DirectStorage RAM-capped workers & exact 48-byte store keys (`#1549` + GIMZZY `dstorage/store.rs`), and BCPack/XMA/Opus/DSP scratch reductions (`#1585`).
  - Peak Prologue VRAM dropped by **>1.0 GB** (`7428 MB` → **`6415 MB`**); City open-world peak VRAM sits at **`5867 MB`** on RTX 3070 8 GB with Hardware RT ON.
- **CPU, GPU, DXR & Compute RT Performance (`larp-gpu`, `larp-formats`, `shaders/replace`):**
  - Optimized **81 compute-only RT & shadow HLSL replacements** (removed release `u252` counter atomics in all 6 `RaytraceVBuffer` shaders — dropping the #1 RT shader `6d7fe7745ab9c6d8` from `1.442 ms peak / 0.425 ms avg` to `< 0.10 ms`; added 253 `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` flags across 48 `RayQuery` shaders; kept all vertex/mesh/pixel `SV_Position` untouched). All 110 `.dxil` validated with Windows SDK `dxil.dll`.
  - Ported `#1444` 2 MiB VRAM `LiveSlab` + `RwLock` fast path + `INSTANCES` `Load4` + scoped UAV barriers, plus `LARP_RT_FAST_TRACE` (`PREFER_FAST_TRACE` for TLAS & static BLAS).
  - Ported scoped Enhanced `D3D12_BUFFER_BARRIER`s, `#1477` 64→1 group-aggregated clamp atomics, `#1437`/`#1447`/`#1459`/`#1526`/`#1713`/`#1716` (CLOCK-pinned RTV/DSV cache, seqlock `regions.rs`, `OnceLock` plans, macro-tile LUT detile/tile), `#1712` pre-decoded `[u64; 4]` records & lock-free `mirror_sampler_fast`, `#1432` chunk-stealing `WideBatch`, `#1400` `IN_AIR` fast path, `#1700` single-pass store classifier, `#1640` non-blocking quad-mask base-PSO fallback, and `#1684`/`#1719` sharded parallel PSO blob writers + 256-bucket `DiskIndex` (**world entry dropped from `52.4 s` → `42.4 s`**).
  - Ported GIMZZY `sendprep` (`LARP_SEND_AS_PREPARED`, splitting heavy submissions into up to 3 dependency-closed groups for up to **1.29 ms/frame** of CPU/GPU overlap and **+4–7 FPS 1% low**), `placeline` (`LARP_PLACE_MOVE`, promoting hot spilled read-only shadows back into VRAM up to 64 MiB/frame), and `cullfirst` (`LARP_CULL_FIRST`, preventing depth-pyramid/culling PSO skips).
- **Shader Translator & Correctness Fixes (`larp-shader`, `larp-gpu`, `larp-hle`):**
  - Ported GIMZZY `meshexact`/`meshcounts` (`LARP_MESH_EXACT`, exact `setMeshOutputCounts`), `interphigh` (`LARP_INTERP_HIGH_HALF`, fixing `v_interp_p2_f16` high half/clamp/omod), and `f16native` (`LARP_F16_NATIVE`), plus upstream `#1092`, `#1140`, `#1769`/`#1874`, `#1860`, `#1837` (signed overflow SCC), and `#1465` (barrier widening guard).
  - Ported `#1418` purple-outline NaN/visibility guards (`7c649c422f6208e4`, `b96880482a17f632`, `c4183d3cbee28e8e`) and 9 upstream stability/correctness fixes (`#1436` thick 3D mip layout, `#1127` APU checked bounds, `#1864` null staged SRVs, `#1755` `stage::changed`, `#1735` slot recycle race, `#1820` typed buffer validation, `#1818` neutral gray waiting texture fallback, `#1774` readback seqlock race, `#1679` zero-alloc replacement hash lookup).
- **Themed In-Game Overlays & Launcher UX (`vodka-launcher.exe` `0.3.0`):**
  - Synchronized all 3 in-game overlays (`F9` performance HUD, `F10` menu, Compiling Pipelines banner) to the launcher's active palette via `LARP_OVERLAY_THEME` (default Ember dark + orange).
  - Moved Palette Studio into **Settings → Game & Paths**, added an interactive **Settings → Keybinds** tab backed by `bindings.ini` (`bindings.rs`), and added a Lazy Pipelines visual-stutter warning.
- **Fat LTO + Profile-Guided Optimization (`vodka.exe`, `x86-64-v3`):**
  - Built with `lto = "fat"`, `codegen-units = 1`, and a merged `9.71 MB` LLVM PGO profile (`31,246` functions, `539B` counter hits) trained across both Prologue and dense 7000+ draw City — delivering an extra **+4.10 FPS median / +4.50 FPS on `500–2000` draws / −0.50 ms CPU prep** on top of Round 3.5 thin-LTO, with `_Mtx_init_in_situ` verified for full VC++ Redistributable compatibility.

### Benchmark Summary (`v0.3.0` — RTX 3070 8 GB + Ryzen 5 7600, 1080p Series S, DLSS Quality, Hardware RT ON, Native / No FG)

- **Apples-to-Apples Same-Path `v0.2.2` → `v0.3.0` (`LARP_CARD_TIMES=1`, `-Fast`):**
  - Overall Median: `38.70` → **`50.00 fps` (`20.00 ms`, +29.2% / +11.30 FPS)**
  - Overall Mean: `39.67` → **`47.14 fps` (+7.47 FPS)** · 1% Low: `25.40` → **`33.40 fps` (+31.5% / +8.00 FPS)**
  - CPU Prep Median: `6.20 ms` → **`3.00 ms` (>2× faster)** · `500–2000` draws: `49.50` → **`55.70 fps`** · `3000–4500` draws: `30.20` → **`37.60 fps`**
- **Full 120 s Prologue (`-NoCardTimes`):** `49.70 fps` median, **`47.11 fps` mean**, `55.20 fps` (`500–2000`), `38.60 fps` (`3000–4500`), `36.90 fps` (`4500–7000`), **`42.4 s` world entry (−10.0 s vs v0.2.2)**, **`6415 MB` peak VRAM (−1,013 MB vs v0.2.2)**.
- **Full 120 s City (`-NoCardTimes`, 7000+ draws):** **`33.00 fps` median**, **`32.96 fps` mean**, `37.70 fps` (`3000–4500`), `33.10 fps` (`4500–7000`), `32.00 fps` (`7000+`), **`48.4 s` world entry**, **`5867 MB` peak VRAM**.

## 0.2.2 — NVIDIA Shadow, Water & Reflection Fixes + GPU/CPU Perf Pack

Ported battle-tested shadow, graphics, ray-tracing, and CPU/GPU performance fixes from Community Enhanced larp (`gamingwithhomie/larp`, GPL-3.0-or-later):

- **Tiled Sun, Hair & Local-Light Shadow Fixes (`#432`, `#1249`, `1903165`, `b7a19c6`, `eae4837`, `11db1ac`, `4e4e005`):**
  - Fixed 16×16 blocky/staircase local-light shadows (`CS_ShadowRenderTiledMiscCB`) and dark square sun/hair shadows on 32-lane NVIDIA GPUs (`9` `CS_ShadowRenderTiled*` programs now translate in exact wave-exchanged form with `LOOPS_OPEN` + Darner's `CS_TransmissionVolumetrics_Tiled` stall guard).
  - Fixed `R32_UINT` shadow classifier UAV typing, cascade tile-list scalar `UINT` SRV reads (`191ecaed66eea3b1.compute.hlsl`), and heap-picked buffer atomics on typed `R32_UINT`/`R32_SINT` views.
- **Water Mosaic, Car/Window Reflections & Shader Correctness (`#1090`, `#1293`, `#1347`, `#1691`):**
  - Added hand-written `1aa247ed3653b616.compute.hlsl` (`CS_TransmissionVolumetrics_GenerateTiles`) fixing the dark water tile mosaic near lights on NVIDIA (110 replacement shaders total).
  - Fixed approximate wave32 reflection/probe/shadow passes (`CS_GenerateShadowMasks*`, `CS_DeferredFallback_*`, `CS_Gather_Reference`, `CS_ResolveVBuffer_Voxels`, `CS_IrradianceCache_Shade*`, `CS_TV_Tiled*`) for cleaner vehicle paint and glass reflections.
  - Emitted `textureLoad.i32` for integer `image_load` views and widened/non-uniformed scalar descriptors joined across per-lane skips.
- **Ray-Tracing Stability & Performance (`7e0a7f0`, `d6fd4bf`, `#1690`):**
  - Added `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` to translated `RayQuery` calls for faster hardware triangle traversal.
  - Stripped `ALLOW_COMPACTION` on in-place BLAS updates to prevent NVIDIA `Xid 109` / 10 s `CardWait` hangs.
  - Guarded heap-indexed RT light records with `SHIFT_STRUCTURE` (`shows_structure`) to prevent RDNA 2 world-entry crashes.
- **GPU/CPU Hot-Path Optimizations (`#1587`, `#1576`, `#1683`, `#1223`, `#1642`):**
  - Zero-allocation write-watch clean-guard scan, binary-searched ahead runs, and single-block VEH fast path (`watch.rs`).
  - Stamped prefix cursor in `slotfree.rs` eliminating $O(N^2)$ deferred-free rescans.
  - In-place resting-block settlement in `pager.rs`, lock-free `peek_host_pipeline()` for read-only draw probes, and symmetric dual-CCD L3 domain pinning in `placement.rs`.

## 0.2.1 — Zero-Stutter Async PSO Compilation, Auto `nvprofile` & Series S TAAU Fallback

- **Async Geometry / Shadow / Depth-Only / Quad-Mask PSO Compilation** *(ported from OceanDrive by SpaYco)*: Non-lasting depth-tested world geometry, depth-only/shadow, and quad-mask geometry pipelines now compile asynchronously on background workers instead of stalling the render thread, eliminating almost all mid-gameplay shader-compilation stutters while keeping compute, bake, fullscreen lighting, post-processing, and UI passes synchronous. Set `LARP_WAIT_PIPELINES=1` to force synchronous compilation for deterministic benchmarks.
- **Slow PSO Stall Telemetry:** Any remaining synchronous `wait_for` pipeline stall `>= 50 ms` now logs its duration, kind (`compute`, `bake`, `graphics_depth`, `graphics_no_depth`), render-target count, and whether it compiled inline.
- **Automatic NVIDIA Shader-Heap Profile (`nvprofile`) on Play:** On NVIDIA GPUs, `vodka-launcher.exe` now silently ensures the driver shader-heap profile is registered for `vodka.exe` before launching (prompting UAC once only if administrator permission is needed, and continuing cleanly if declined).
- **Series S Native TAAU Fallback:** Hooks `frame_upscaler_pick_mode` even when DLSS/FSR is off or unavailable so Series S cleanly falls back from `FFX_FSR4` to the title's native TAAU instead of stalling or failing on unsupported Xbox FSR4 shaders.

## 0.2.0 — Auto-Updater & `vodka.exe` Rename

- **GitHub Releases Auto-Updater:** `vodka-launcher.exe` now checks `skuza-oss/vodka` GitHub Releases automatically on startup (plus a manual **Check updates** button in the sidebar footer). When a newer release is available, clicking **Update & Restart** downloads `vodka-win64.zip`, verifies its SHA-256 digest against `SHA256SUMS.txt`, updates `vodka.exe`, `shader-replace/`, `scripts/`, and self-replaces `vodka-launcher.exe` atomically while preserving saves (`data/`), `settings.ini`, shader caches, and installed runtimes.
- **Renamed Core Executable to `vodka.exe`:** Renamed the core runner binary from `larp.exe` to `vodka.exe` across Cargo packaging, release builds, and the launcher UI. Existing `launcher-config.json` files pointing to `larp.exe` automatically migrate to `vodka.exe` on load.

## 0.1.1 — Heat Haze Toggle, App Icon & MSVC Compatibility Fix

- **Heat Haze Toggle (`heat_haze` / `LARP_HEAT_HAZE=0`):** Added an experimental **Heat Haze** toggle in **VODKA → Settings → Graphics → Post-Processing & Screen Effects**, `settings.ini`, and the in-game `F10` menu. Patches the 4 `PS_EarlyComposite_HeatHaze_*` pixel shaders and 2 `CS_*ApplyDiffusionInScattering_HeatHaze` compute shaders to take their built-in zero-heat-haze paths — skipping heat shimmer distortion, motion-vector perturbation, and 6–8 spherical noise texture samples per pixel while keeping sky and atmospheric in-scattering intact.
- **Fixed `0xc0000005` in `MSVCP140.dll!_Mtx_lock` on older VC++ Redistributables:** Compiled `D3D12MemAlloc.cpp` with `_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR` so `larp.exe` initializes `std::mutex` safely on every Visual C++ 2015–2022 Redistributable version (`< 14.40` and `>= 14.40`).
- **VODKA `V` App Icon:** Replaced the launcher executable icon with a multi-resolution (`16×16`–`256×256`) Ember dark + orange `V` icon.

## 0.1.0 — VODKA (by skuza)

First standalone Windows x64 release of **VODKA**. It includes an x86-64-v3 core binary (`larp.exe`), the custom-titlebar **VODKA** Tauri v2 desktop launcher (`vodka-launcher.exe`) with the default dark + ember-orange theme, 109 compiled replacement shaders, a SHA-256 manifest, and a verified runtime downloader (`scripts/get-runtimes.ps1`).

| Sprint | Changes |
| --- | --- |
| 1 | Removed recurring draw, barrier, and range allocations, reduced lock and COM traffic, and added 1080p output and DLSS controls. |
| 2 | Coalesced copy-queue drains, reduced descriptor allocation overhead, cached root signatures, and added integer-range DXIL optimizations. |
| 3 | Hoisted redundant descriptor operations, vectorized raw buffer loads, simplified sampler and lane operations, and added depth-of-field and foliage replacements. |
| 4 | Bypassed a redundant geometry-shader path, deferred state replay, and improved depth-twin and barrier handling. Added fast-math and native DXIL operations where applicable. |
| 5 | Coalesced command lists and batched ray-tracing BVH barriers. Widened more raw loads and added native SM 6.6 replacements for classification, terrain, and deferred lighting. |
| 6 | Coalesced maintenance lists, reused ray-tracing work, and made NIS sharpening zero-copy. Added native floating-point class tests, fold optimizations, and post-processing and foliage replacements. |
| 7 | Extended copy-back coalescing and read-only depth-twin synchronization. Removed redundant bitcasts, widened more loads, and added native SM 6.6 replacements for mesh and global illumination shaders. |
| 8 | Coalesced trailing copy-back and comparison work, tightened depth-twin subresource synchronization, and trimmed a 128 MiB spare DEFAULT heap. Added guarded select elimination and further Wave32 replacements for material masks, pedestrian meshes, cloud, and hair shaders. |
| Release Polish | Fixed `DepthFunc = EQUAL` Z-fighting black spots on character skin/clothing below the neck by keeping RDNA2 unfused `v_mad_*` / `v_mac_*` as separate `fmul + fadd` (disabling `FMad` contraction and LLVM `fast` `UnsafeAlgebra` flags in `larp-shader`, and using exact `precise` unfused `SV_Position` math in `ped_mesh_common.hlsli`). Restored `precise` qualifiers on the 83 stock RT/compute replacement shaders. Added `larp prepare-shaders` for offline disk cache prewarming with live progress output. Built the player-first minimal monochrome Tauri v2 launcher with instant auto-save, clean underline settings tabs, contextual option dimming, quick graphics controls on Play, built-in **Universal MFG-Unlocker v1.7.3** (`dashdogy/MFG-Unlocker`) for native RTX 20/30/40 Streamline DLSS Frame Generation + Reflex, live palette studio, and verified runtime manager. Fixed `LARP_CAPTURE` (`note_gpu_work`) so full-res 1080p PNG captures work reliably. |
| Community Fixes | Ported 16 verified stability, accuracy, VRAM, and performance fixes from [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp): save-slot recovery & identity checks (`d522834`, `4a13f4b`), unfilled indirect draw/mesh record guards (`037e2b7`), rebound descriptor stride-table lifetime retention (`a3eef66`), GPU-owned buffer copy synchronization (`c2821e4`), disjoint GPU write-range readback preservation (`eb7ea1f`), byte-exact BC7 dictionary index decoding (`7aecddd`), `Wait32BitValueX` guest mask enforcement (`7f6b7a3`), Chapter 1 boat/binoculars view-finish hang fix (`cf2ef8f`), per-submission buffer upload deduplication (`a7b8618`), auto-lowered stream budget on `<10 GiB` GPUs (`a086408`), earlier unused mip & idle upload arena reclamation (`e159429`), 64 MiB shadow snapshot pool cap with lock-free drops (`ed3d31d`), `RwLock` on RT structure map + cached `empty_gpu`/`counts_gpu` addresses (`da4376e`), hoisted 3×4 transform loads in the RT `TRIANGLES` compute shader (`8a84753`), and idle `query::drawn` fast-path + diagnostics-gated `halves` atomics (`de3ab30`). |

| Post-Processing | Ported experimental post-processing screen-effect toggles from Darner `v2026.12.04.01` / VIda / ZiZc3 VI-Patch & `gamingwithhomie/larp` PR #591: **Depth of Field** (`depth_of_field`), **Vignette** (`vignette`), **Aim & Speed Vignette** (`aim_vignette`, build 1.0.2.1), and **Dark Screen Edges** (`dark_edges`), with per-program shader cache keying (so only the ~10–13 modified shaders re-translate when toggled off), composite shader-replacement bypass when stripped, in-game `F10` menu entries, and dedicated **Post-Processing & Screen Effects** toggles in **VODKA → Settings → Graphics**. |

D3D12 submissions fell from **152.5 to 78 command lists per frame**. Level 1–5 DXIL compiler optimizations removed **more than 28,000 static DXIL instructions** from the benchmark shader corpus.

### Benchmark Summary (Prologue Cutscene — RTX 3070 8 GB, 1080p, Series S, DLSS Quality, Hardware RT ON, Native / No FG, 8 workers, Warm Cache)

- **Original `cnf` v2 (`ce75e9b`):** `40.20 fps` median (`25.60 ms`), `36.34 fps` mean, `60.5 s` load, `7511 MB` peak VRAM.
- **VODKA Final (`x86-64-v3`):** **`49.70 fps` median (`20.10 ms`, +23.6%)**, **`45.59 fps` mean (+25.5%)**, **`52.4 s` load (-13.4%)**, **`7428 MB` peak VRAM (-83 MB)**.
  - `500–2000` draws: `43.80` → **`52.50 fps`** (+19.9%)
  - `2000–3000` draws: `32.70` → **`47.90 fps`** (+46.5%)
  - `3000–4500` draws: `27.60` → **`35.90 fps`** (+30.1%)
  - `4500–7000` draws: `31.50` → **`35.90 fps`** (+14.0%)

The project is GPL-3.0-or-later and credits VIctory, XCL, Darner, larp (CNF build), and community contributors in the [README](README.md). The source and release archives contain no game files, game code, game assets, or proprietary SDK binaries. See [LICENSE](LICENSE) for the distribution terms.
