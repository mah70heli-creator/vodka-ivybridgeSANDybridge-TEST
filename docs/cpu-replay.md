# Offline descriptor table replay

Check production rendering with the [visual regression procedure](visual-regression.md) before promoting a faster path. A missing descriptor or dropped draw can improve timing while breaking the picture.

This developer tool measures the CPU work of decoding a descriptor layout. It reuses the decoder that builds the table's ordered slot and class entries. Inputs and references come from the same live calls. There is no game, D3D12 device, GPU submission or driver work during replay. Locks, memory residency, descriptor creation and submission waits fall outside this measurement.

## Capture once

Use the same feature build and isolated test profile as [GPU replay](gpu-replay.md). Use a private directory on a filesystem supporting hard links. Clear the GPU capture and live comparison variables. In the shell that launches the test build, set a new absolute path and the number of valid calls to skip before recording.

```powershell
$work = Join-Path $env:TEMP 'vodka-replay'
New-Item -ItemType Directory -Path $work -Force | Out-Null
$env:LARP_TABLE_REPLAY_CAPTURE = Join-Path $work 'tables.vkt'
$env:LARP_TABLE_REPLAY_AFTER = '8500000'
```

The skip is a call count. Estimate it from an earlier run's `descriptor tables from the title's fills` reports, summing the number of frames multiplied by both table counts for each interval. The example targets a busy part of one saved prologue sequence. Check the actual capture timestamp and surrounding logs. A different save, route, build or frame rate can change the sampled scene.

Wait for `table replay capture saved`, then close the isolated game. The recorder takes 65,536 successful decodes and serializes the snapshot briefly on the calling threads. Avoid using capture runs to measure live performance. Keep traces private. The 32 MiB limit applies to the complete trace. A failed or interrupted recording needs a fresh path.

## Replay and read the evidence

Use the staged executable from a clean shell, or unset both recording variables. Choose a new result directory for every run. The available worker count is bounded by the number of recorded threads, at most 32.

```powershell
Remove-Item Env:LARP_TABLE_REPLAY_CAPTURE, Env:LARP_TABLE_REPLAY_AFTER -ErrorAction SilentlyContinue
& $exe replay-tables "$work\tables.vkt" --out "$work\one" --workers 1
$run = Get-Content -Raw "$work\one\run.json" | ConvertFrom-Json
$workers = [Math]::Min(4, $run.captured_threads)
if ($workers -gt 1) {
    & $exe replay-tables "$work\tables.vkt" --out "$work\parallel" --workers $workers
}
cargo test --locked -p larp-gpu --features replay --lib tablefill::
```

The VKTABLE1 format stores the layout fields used by the decoder, slot index bits, table kind, anonymized thread and ordinal, and the complete expected output. The reader checks the BLAKE3 digest, count, record boundaries and order. Entries past the slot count follow the same filtering as live calls. Duplicate entries stay in order. The reference checks before and after measurement cover every decoded output. A mismatch invalidates the run.

`run.json` gives batch wall time in nanoseconds, worker times, capacity growth during preflight, worker distribution and paired A/A noise. Increasing the worker count partitions independent recorded lanes. Each lane stays on one worker in original order. Wall time includes signaling the workers. Worker times cover only their decoding loops, which use warmed scratch vectors. Capacity growth counts only scratch expansions. This trace does not measure allocator traffic elsewhere or recreate live lock contention.

The default 12 blocks of four batches alternate ABBA and BAAB using identical code on both sides. The paired spread estimates how much timing can change without a code change. Treat differences between worker counts as scaling in this isolated workload. Establish a CPU bottleneck separately with a live trace and check any improvement in normal gameplay.

## Live CPU headroom diagnostic

With `LARP_THIN_TRACE_MS` enabled, a slow submission can include two records about its last recording to finish. The lifetime record includes work before submission. Use the second record to measure time inside the submission window. `translate_overlap_us` counts elapsed time inside translation, including any blocking. `close_chunk_overlap_us` is a subset and can include earlier calls in the same chunk. `uncovered_us` combines leading, inter-chunk and trailing gaps. An overflow retains the newest 64 chunks and marks the missing interval as `unknown_us`.

The timeline uses signed nanosecond offsets from submission. Each entry describes a whole chunk, including any part before submission. Only fully contained chunks contribute to `full_calls` and `full_cycles`. Check `cycle_samples` against `full_chunks` before comparing thread cycle counts. A long elapsed interval can include descheduling. A trace of the last recording alone cannot attribute other workers' time or establish the cause of a stall.

The title can request a 16,667 microsecond interval even after accepting a higher frame-rate setting. A `replay` build supports `LARP_REPLAY_UNPACED=1` to bypass full frame-event waits. Short polls retain their timeout semantics and the title still receives consecutive frame tokens. The switch leaves game settings and other limiters alone. A run can still be limited by the GPU, the title or another wait.

1. Use an isolated test profile and a copy of the same checkpoint. Clear all replay capture variables. Set frame generation, VSync, Reflex and RT off. Use the same upscaler, preset, output and camera for both runs. Record the driver, game and binary identities.
2. Set `LARP_REPLAY_UNPACED=1`, `LARP_CARD_TIMES=1` and `LARP_THIN_TRACE_MS=2` for the child process. Confirm the startup warning about bypassing blocking waits. Check the reported frame-event sleep in each measured interval and the applied internal dimensions. The logged interval request alone does not tell you how long the thread actually waited.
3. Compare two low internal resolutions. Check pipeline drain, skipped draws, scene alignment, GPU busy time, clocks and submission stalls in the same window. A throughput increase at lower resolution indicates remaining GPU sensitivity. A plateau requires a thread or queue trace before assigning the cause to the CPU.
4. Clear all three switches. Use ordinary builds and unchanged player settings to measure gameplay gains. Changing RT changes CPU work too. Avoid using these diagnostics as release scores or judging simulation speed from the presented rate.
