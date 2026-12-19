---
name: vodka-playtest
description: "Install or prepare a VODKA build for human testing, verify offline pipeline preparation and one local warm-up, and protect player data."
---

# Deliver a warm build

One agent owns deployment and startup. Check the private runbook when available. If the player is active, leave the install and cache alone, defer resource-heavy work and report pending preparation. Never terminate the session. Use the designated install and build, not a benchmark copy.

1. Check free space, the package hashes and expected build ID. When deployment is authorized and both game and launcher are closed, preserve rollback copies and an inventory of files added. Replace only package-owned files. Match the complete packaged shader set without deleting custom files. Preserve saves, profiles, settings, mods and runtimes. Recheck installed hashes and both executable IDs.
2. Follow [shader cache](../../../docs/development/shader-cache.md). With the installed executable, exact game path, adapter, launcher environment, cache and graphics settings, run Full preparation. Verify successful exit, nonzero translations or cache hits, nonzero pipelines and no unresolved failures. An old log, different adapter or Fast pass cannot prove readiness.
3. Use scripts/stage-playtest.ps1 -Profile with the independently pinned settings in docs/visual-regression.md for the authorized install and one launch with the normal launcher save and cache. Recheck idle before changes. Verify the launcher path, frame progress, stable drain with 0 being made and pending_writes=0, clean exit and no background preparation. A separate restart is required for release proof only.
4. Report **ready to play** only after those checks. Supply the build ID and fallback location. If a gate fails, identify the exact missing step and avoid asking the user to wait through compilation. Do not promise every possible in-game pipeline is cached.
