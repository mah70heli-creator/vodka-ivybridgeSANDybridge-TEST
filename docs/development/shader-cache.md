# Shader preparation and cache reuse

Treat three caches separately.

| Layer | What can change it | Evidence |
| --- | --- | --- |
| CPU translation | [Translation key](../../crates/larp-gpu/src/shader_cache.rs), hashed source including shader_cache.rs itself, settings and program rules | Prepared shader hits and misses, program keys and DXIL digests |
| Driver pipeline blobs | [Pipeline description and compiled code](../../crates/larp-gpu/src/pipeline/blobs.rs), adapter and driver compatibility | Successful loads, cache refusals and fresh creations |
| Startup manifest | [Manifest identity](../../crates/larp-gpu/src/pipeline/manifest.rs), including executable hash, settings, replacements and adapter bucket | Manifest load, skipped entries and startup timings on a repeat start |

A binary rebuild can change the manifest while preserving driver blobs. Never promise zero recompilation from the list of touched directories. Keep compatible data. Do not clear the player's cache to simulate a cold start.

## Before requesting a human playtest

Use the deployed package and the same adapter, working directory, shader replacements, configuration and cache path as the launcher's [child process](../../launcher/src-tauri/src/process.rs). Use the normal launcher save and cache for local handoff. Check disk space and ensure the player is idle.

```powershell
.\vodka.exe prepare-shaders "<game folder>" --prepare-mode full
```

The CLI defaults to translation only. Full requests driver pipelines for eligible shaders. Balanced uses compute and previously drawn graphics shaders. Capture both output streams. Check exit code, shader and pipeline counts, skips and any reported failures. A successful command with zero containers or zero pipelines cannot prove preparation.

Use the command map in AGENTS.md. Pass the ZIP to stage-playtest.ps1 and a private report path to -JsonOut. One local start must show frame progress, stable startup drain, 0 being made, pending_writes=0, clean exit and no remaining preparation load.

## Release evidence

Pass the package directory, expected -Profile and evidence JSON to release-check.ps1. Follow [release collection](../visual-regression.md) for the tracked collector and resume commands. Bind Full preparation, a prime and a distinct warm restart to the exact executables, shader replacements, settings, adapter and cache. Require zero shader misses and refused replacements. Eager mode needs a current manifest hit and positive manifest_skipped. Lazy mode needs a positive count of accepted disk loads. Combined queued and disk counts cannot prove reuse.

Verify a real embedded output-key hit and a forced source fallback in both Full and Play. Confirm signature, settings, source and host eligibility including on 8 GB devices. Table presence alone cannot establish reuse. Keep evidence private.
