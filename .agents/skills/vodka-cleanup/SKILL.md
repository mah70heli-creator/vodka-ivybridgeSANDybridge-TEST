---
name: vodka-cleanup
description: "Reclaim disk space from completed VODKA builds and benchmark runs while preserving active work, evidence, caches and rollback."
---

# Clean completed work

Measure free space and list the largest artifacts under the known task roots. Separate disposable compilation output, inactive captures to retain, active caches and user-owned files. Check running tools and confirm origin. Use the local storage policy.

Remove only authorized, owned, regenerable outputs of finished jobs. Check resolved literal paths and parent directories against an explicit allowlist. Skip symlinks, junctions, unknown ownership and active targets. Keep operations within one shell. Do not use a blanket Git clean or remove a whole checkout.

Keep release artifacts, rollback copies, test scripts, pending work, saves and the player's warm cache. For a cold archive, copy into a new destination, verify each checksum, write the manifest, then remove only verified source files if authorized. Pause expensive transfers during timing runs. Report measured free space before and after, archive locations and anything deliberately retained.
