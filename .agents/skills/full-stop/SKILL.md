---
name: full-stop
description: "Prepare a VODKA change for human merge. Use for an implementation handoff or a PR readiness check, never for incidental emphasis."
---

# Full stop

Default to an open PR ready for a human to merge. For a readiness question, inspect and report only. If there is no PR and filing is outside scope, hand back the local diff or draft.

## Authority for every VODKA workflow

A skill name grants no permissions. Follow the actual request and repository rules. Require explicit authorization for each action to change remotes, stage, commit, rebase, push (including force pushes), create or change a PR, post, merge, publish, perform destructive work or touch the active install. Do not run live tests or deploy without explicit authorization. Respect existing grants within scope. Questions and disagreements never trigger WIP, draft, title, queue or auto-merge changes.

## Prepare and verify

1. Identify the intended base and exact change, including untracked files. Protect unrelated edits and contributor authorship. Complete only requested edits.
2. Observe the failure and fix with the same reproduction where possible. Record commands, results, skipped checks and limits. For rendering or performance, require matched scene, GPU model, driver, settings, measurement method, before/after evidence, cache state and shader or pipeline invalidation. Report missing evidence. A build alone cannot establish visual correctness.
3. Review the final diff. Use [Sol](../sol-loop/SKILL.md) or [council](../council/SKILL.md) only on request. Use [file-pr](../file-pr/SKILL.md) for PR text and [babysit-pr](../babysit-pr/SKILL.md) for requested monitoring.

## Handoff

Verify the open PR is mergeable and current against its actual base. Require proof for the final head, green required checks, required approvals, completed reviews and no unresolved blockers. A draft, WIP, auto-merge or queued merge prevents a human-only handoff. Flag it without changing state. Never merge in this workflow.

Report the PR link, head, open/merged state, evidence and remaining risks. Say **ready for human merge** only when all gates pass, **waiting for approval** if that alone remains, or **blocked** with the specific gap. Report closed or merged work as observed.
