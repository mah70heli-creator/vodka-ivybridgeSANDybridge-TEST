---
name: babysit-pr
description: "Watch a VODKA pull request through CI and review when monitoring was requested or authorized work depends on pending results."
---

# Watch a VODKA PR

Follow [full-stop](../full-stop/SKILL.md) permissions. Monitoring alone authorizes observation. Check the live URL, head and base SHAs, draft status, mergeability, required checks, reviews and unresolved threads. Use native PR tools and `ci_logs` where available. Match failures to the current head and distinguish product failures from infrastructure problems. Verify bot claims against code and account for unresolved human objections.

For requested fixes, keep the diff narrow and repeat proof. Use `ci_rerun` for authorized reruns. Require explicit authorization for each commit, push, rebase, [reply](../leaving-pr-comments/SKILL.md), resolution or other mutation. Link a pushed PR immediately with `link_pull_request` where available. Questions never change draft or WIP status.

Handle actionable events before waiting. Only the owning thread watches. Delegated children report to the parent. When waiting is required, call `watch_pull_request` once for the PR and end the turn. On notification, recheck the current head, base and outstanding work. Never poll, sleep, run a CLI watcher or fabricate a background watch. If event watching is unavailable, report the snapshot and monitoring gap.

Apply the full-stop readiness checks again after each update. Call `unwatch_pull_request` for your watch before handoff, a blocking question or stopping. Report PR link, head, checks, reviews and remaining blockers. Report readiness for human merge only when all gates pass.
