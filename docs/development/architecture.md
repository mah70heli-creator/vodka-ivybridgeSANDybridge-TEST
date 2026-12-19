# Where a VODKA change belongs

Start at the observable failure. Distinguish the launcher's child process, the runtime, and a driver call before selecting a fix.

| Concern | Start here | Check alongside it |
| --- | --- | --- |
| Launch and configuration | [Frontend](../../launcher/src) and [Tauri backend](../../launcher/src-tauri/src) | Child arguments and environment in process.rs, standalone CLI in apps/larp/src, persisted defaults and every translation |
| Game startup | [Application](../../apps/larp/src) and [loader](../../crates/larp-loader/src) | Supported image checks, patch refusal and normal teardown |
| Controls | [GameInput](../../crates/larp-hle/src/modules/gameinput.rs) and its mnk module | [Prompt inversion](../../crates/larp-game/src/prompts.rs), seat and layout, held input, focus changes, physical controllers |
| Settings and F10 | [Game settings](../../crates/larp-game/src/settings.rs) and [F10 tabs and labels](../../crates/larp-hle/src/settings/menu/catalog.rs) | [Launcher labels](../../launcher/src/pages/settings/copy.ts), localization, defaults, serialization, live versus restart-only changes |
| Storage and saves | [Service implementations](../../crates/larp-hle/src/modules) | Provider discovery, async completion, shutdown, launcher import and recovery |
| Rendering | [GPU host](../../crates/larp-gpu/src/host.rs) and [recording](../../crates/larp-gpu/src/draw.rs) | Queue ordering, descriptors, residency, fence completion, optional paths and device removal |
| Translation and replacements | [Translator](../../crates/larp-shader/src) and [replacement sources](../../shaders/replace) | Offline and live pipelines, adapter selection, wave width, manifest and packaging |

Follow a value through the caller, conversion, consumer and fallback. A setting that appears in the launcher can still be overridden by the child environment. A displayed key can differ from a routed virtual button. A warm shader translation can still require driver work.

Read [testing](testing.md), [performance](performance.md) or [shader cache](shader-cache.md) only as needed.
