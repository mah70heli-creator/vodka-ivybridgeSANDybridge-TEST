# Finding regression tests by changed file

From the repository root with Node 24.2 or later, pass one or more repository-relative filenames. Omit them to list the whole index.

```powershell
node scripts/regressions.mjs crates/larp-shader/src/emit/lower.rs crates/larp-game/src/settings.rs
node scripts/regressions.mjs --list --json
node scripts/regressions.mjs --run --json crates/larp-shader/src/emit/buffer_tests.rs
```

The [lookup](../../scripts/regressions.mjs) prints each matching failure once, its source and test files, a scoped Cargo command and the remaining checks. It accepts either slash style and matches exact filenames, including test files. Lookup and --list never invoke Cargo or write outcomes. A missing match says nothing about risk. Follow the [testing guide](testing.md) for broader coverage.

Execution groups discovery by crate and target. Require exactly one matching libtest line and a named exact pass with one passed, zero failed and zero ignored. Exit 1 indicates a failed command, invalid transcript or empty selection. Exit 2 means executable checks passed with hardware or DXIL validation still unverified. Exit 0 requires all selected checks verified. This CLI runs no hardware sessions. Set LARP_DXIL to the release validator DLL for smoke checks. Without it the Rust fixture can skip validation.

Build larp with the release DXC first or point VODKA_SHADER_REPLACE_DIR at the extracted package's shader-replace directory. The v072_cache_compat integration target checks format, key and replacement pins. The key integration target plus vendor, shader_cache and pipeline blob unit tests cover manifest parsing, policy parity, source fallback, digest keys and disk reuse accounting. Record actual profile hits and fallback separately. See [engineering lessons](../engineering/lessons.md).

## What failed

| Failure | What the fixture can tell you |
| --- | --- |
| [Blinking or wrongly textured smoke](../../crates/larp-shader/src/emit/buffer_tests.rs) | Multiple returning LDS counters require paired lanes. The single counter must retain two host waves. |
| [Red smoke indoors and at night](../../crates/larp-shader/src/emit/bitcode/opt.rs) (#222) | Compare the same input before and after optimization. A dead select once changed an operand still in use. |
| [Missing ray tiles on an RTX 5090](../../crates/larp-shader/src/emit/lower.rs) | **Related coverage only.** The [barrier test](../../crates/larp-shader/src/emit/widen_tests.rs) checks a skipped region. The reported split LDS failure involved different loop counts across waves in `CS_SortRayTiles`. Direct coverage of that case is still missing. |
| [Striped reflections with Ultra GI](../../crates/larp-shader/src/emit/by_hash/reflection_tests.rs) (#902) | Check which shader programs receive replacement rules and how local data share (LDS) sizes affect cache keys. |
| [Cache folders with missing components](../../crates/larp-core/src/policy.rs) | Follow `..` across missing directories and distinguish destinations inside and outside a marked source tree. |
| [Driving prompt and handbrake conflict](../../crates/larp-hle/src/modules/gameinput/mnk.rs) (#920) | Check both the displayed key mapping and the buttons emitted for each default chord. |
| [Crash reported after a live reflection change](../../crates/larp-hle/src/settings/menu.rs) (#931) | Verify that **F10 → Advanced → Water and reflections** saves **Reflections** for the next start and leaves the current value alone. |

When running a printed command, confirm that **one test ran and passed**. A stale exact filter can exit successfully with zero tests. For graphics, check [shader preparation and warm reuse](shader-cache.md) and [matched frames and motion](performance.md#visual-regression-checks) on the affected hardware. For controls and settings, repeat the real interaction in the game.

## Maintaining the index

Keep the file paths, fully qualified Rust test name and limits together in [the script](../../scripts/regressions.mjs). Add a failure only when you can point to its history or a source comment. Label indirect checks explicitly.

```powershell
node --test scripts/tests/pr-regressions.test.mjs
```

This offline check verifies file references, crate names, Rust test names, CLI matching and mocked Cargo transcripts. It cannot confirm conditional compilation, test discovery by Cargo or behavior on a device.
