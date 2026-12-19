---
name: full-send
description: "Coordinate an explicitly requested end-to-end VODKA change through proof, review and PR delivery, with a separate merge decision."
---

# Full send

Follow [full-stop](../full-stop/SKILL.md) for authorization, implementation, proof and readiness. “Full send” alone grants no action or testing permissions. Default to human merge.

1. Check the intended scope against the actual diff. Reproduce and verify the change, review it and fix material regressions. Repeat proof after behavioral changes or conflict resolution.
2. Prepare a [PR](../file-pr/SKILL.md) with contributor credit and disclosure. Carry out only explicitly authorized steps. Recheck the remote head before any authorized update. Use [babysit-pr](../babysit-pr/SKILL.md) when the requested work depends on pending checks or reviews.
3. Only with explicit authorization to merge this PR, verify all full-stop gates again on the same head and current base immediately before merging. Stop on drift, stale evidence, objections or a protection failure. Preserve human authorship and use the repository's permitted merge method with a head check. Never bypass protections or silently enable automatic merging.
4. Verify the actual outcome. Report the PR link, head, proof, review outcome, remaining risks and confirmed merge SHA if merged. Merge permission excludes tagging, release publication and installation.
