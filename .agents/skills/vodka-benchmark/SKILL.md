---
name: vodka-benchmark
description: "Run or assess a controlled VODKA performance comparison with frame-time and cache evidence."
---

# Compare builds

Use the visual regression procedure in [performance](../../../docs/development/performance.md) with every benchmark. Capture separate runs, calibrate using unchanged controls and inspect the actual output. Report scene coverage, unexpected differences and paths to private evidence. Follow docs/visual-regression.md. Use the intended checkout's scripts/virage/run-vodka-virage.ps1 with -Profile and scripts/virage/compare-virage-runs.py with the artifact-bound review. This applies to unattended runs too. Keep the external suite for tracks and zone data and the pinned recorder for VIrage. Re-collect pre-v1 baselines missing profileLock or gameExit. Reject legacy runs without v1 seals. For release collection use scripts/verify-release-gate.ps1 -Mode Full -CollectPlan and resume with -Resume as described in docs/visual-regression.md. Require shader_misses=0, high-resolution keyframes, 16x16 local differences and direct MP4 inspection for indoor shadows, city day and night, fast-drive and rain. Never promote a change on frame times alone.

Apply the local performance delegation preferences when present. Parallelize analysis of independent bottlenecks on completed captures. Keep all timed runs with one owner and defer heavy analysis until those runs finish.

Read [performance](../../../docs/development/performance.md). Respect a paused investigation. For an analysis-only request use existing captures. When new runs are authorized, give one owner exclusive access to the test machine. Suspend competing builds, scans and samplers you own.

Record exact build IDs and settings. Use the same isolated scenario, input timeline, camera, adapter, driver, limiter and frame generation state. Keep separate caches per build and establish equally warm starts. Verify the scene and input state before scoring. Alternate the order and retain failed attempts with reasons.

Export raw frame intervals and monotonic markers outside Git. Use the same scoring window in both builds. Record medians across repeats, tails, worst gaps and duration-normalized hitch counts. Separate base frames from displayed frames. Cross-check any outlier with logs or a trace before naming its cause. Change one variable for the next discriminating run.

Return the run matrix, formula, exclusions, variability and any regression, even if the mean improved. Never generalize a synthetic speedup to gameplay.
