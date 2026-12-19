---
name: vodka-release
description: "Prepare or verify a VODKA release candidate, including exact artifacts, contributor credit, version alignment and rollback."
---

# Release verification

Establish whether the user requested a local preview, release preparation or actual publication. Keep version changes, Git writes, public releases, announcements and deployment within explicit authorization. Read the private release checklist when present.

1. Inventory the intended base, modified and new files, unresolved findings, attribution, licensing, cache impact and hardware gaps. Check that new modules, shaders, translations and packaging support are actually included. Exclude personal icons, caches, logs, local guidance and game data.
2. Verify agreement among apps/larp/Cargo.toml and Cargo.lock (larp), launcher/package.json, launcher/src-tauri/Cargo.toml, launcher/src-tauri/Cargo.lock (larp-launcher), launcher/src-tauri/tauri.conf.json and the release heading in CHANGELOG.md. A local preview may retain a previous version string. Use its build ID.
3. Follow [testing](../../../docs/development/testing.md) including packaging checks. Use scripts/build-release.ps1 on a clean release checkout. Reserve -AllowDirty for local previews. Record checksums and compare ZIP and installer payload paths and hashes, accounting for installer-only metadata. Both executables must carry the same **expected fresh** VODKA-BUILD-ID. Confirm retired shaders are absent.
4. Use scripts/verify-release-gate.ps1 -Mode Full -CollectPlan and -Resume with the same -Profile (docs/visual-regression.md). Replay scripts/release-check.ps1 with -Profile and evidence for the exact package, including replacements, Full preparation, prime and a distinct warm restart with shader_misses=0. Require vendor and profile checks and separate visual and motion review. Report readiness, actual artifacts, failing checks and unverified claims. If publication was authorized, verify the tag and downloaded hashes on each requested host. Treat community replies as separate external actions.
5. When asked to install for testing use [vodka-playtest](../vodka-playtest/SKILL.md). Release packaging alone does not make the build ready for the player.
