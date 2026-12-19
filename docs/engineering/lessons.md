# Engineering lessons

Append only. Use stable IDs and redacted evidence references. Dates record when the lesson was logged. Separate measured observations from suspected causes. Supersede an entry by appending a link from its ID to the new ID. Keep active invariants beside their code and [regression tests](../development/regressions.md).

## ENG-0001 | 2026-12-16 | 1080q W1/W4

Eager close, fast-drive, 1080p Quality, 8 GB RTX. Measured raw intervals >=50 ms went from 18 -> 193. Control 8cf7daa6 stopped at 75.02 s. Default 074cd431 was contaminated at 172.05 s. This comparison is INVALID. The counts warn against relying on prep means and cannot estimate an effect.

Cause: suspected driver contention or scheduling. Require matched complete clean runs, tail times and hitches per minute before revisiting. superseded-by: null

## ENG-0002 | 2026-12-16 | af43e43 shader_cache.rs

8 GB cache eligibility, RTX 3070 reporting 8017 MiB. Measured source behavior requires release host readiness, effective view limits, vendor eligibility and matching source, settings and signature. Do not gate out this adapter using an 8192 MiB cutoff. A table alone cannot prove cache neutrality.

Cause: suspected profile mismatch until the adapter, effective settings, signature and fallback reason are logged. Recheck a real embedded output-key hit and intentional source fallback in Full and Play, then warm reuse. superseded-by: null

## ENG-0003 | 2026-12-16 | Clancy v1.9.1 b8751fc0

Warm scored 1080q. Measured leg 3 device loss with exit 2289696773 after three_quarters, no finish, 139.06/172 s and 3338 intervals. The 75% checkpoint was the last marker. A summary still existed.

Cause: suspected device failure mechanism remains unresolved. Suppress the leg delta, mark the whole comparison INVALID and keep earlier legs diagnostic-only. Require a complete rerun. superseded-by: null

## ENG-0004 | 2026-12-16 | v0.7.7 opt-in A/B screen

RTX 3070, 6C/12T, fast-drive at 180 km/h. Measured p99 changes in the streaming screen were LARP_CBV_SCRATCH_REUSE=1 +14.7%, LARP_ASYNC_CLOSE=1 +27.9% with -3.7% FPS and LARP_COPY_SLAB_BINS=1 +19.0% despite -428 MB peak VRAM.

Cause: suspected streaming contention. Light-scene or VRAM wins did not offset worse streaming tails. Keep all three switches opt-in (default OFF). Retest independently after scheduling changes with repeated matched routes and separate visual and motion checks. superseded-by: null
