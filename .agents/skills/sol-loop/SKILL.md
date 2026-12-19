---
name: sol-loop
description: "Run a bounded GPT Sol review of a VODKA change only when the user explicitly requests Sol review or a Sol loop."
---

# Sol loop

1. Pin the intended base, head and scoped diff including relevant untracked files. Exclude unrelated work. Give one read-only Sol reviewer the intent, exclusions, reproduction, checks and gaps. No nested delegation, edits or posting by the reviewer. If Sol is unavailable, report that without substitution.
2. Use the host’s authorized Sol route. When T3 delegation is required, resolve Sol with `orchestrator_capabilities` once per thread, then use a fresh `delegate_task` per round. Follow its completion instructions and never poll. Keep the reviewed files stable during each pass.
3. Round one covers the scoped change. Record each finding by stable ID, severity, location, consequence and disposition. Verify claims yourself. For authorized implementation work, fix only demonstrated in-scope bugs and repeat the relevant proof. For review-only tasks, report findings without edits.
4. Use at most **three rounds** by default. Recheck only changed behavior and unresolved material findings, with the prior decisions and evidence. Stop on approval of the current diff, nits only, repeated disagreement without new evidence or exhausted budget. Skip speculative hardening, unrelated refactors and extra tests requested solely for style.

Report model and harness, rounds, verified fixes, declined items with reasons and unresolved risks. A timeout or exhausted budget is never approval. Follow [full-stop](../full-stop/SKILL.md) permissions and [file-pr](../file-pr/SKILL.md) disclosure rules. No push or PR mutation during review.
