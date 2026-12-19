---
name: takeover
description: "Continue an existing VODKA PR, branch or agent handoff when asked to take responsibility for finishing it."
---

# Take over VODKA work

Read the original request, later corrections, source PR or thread, review findings and complete diff. Match the handoff to the actual repository, base, contributor head SHA and uncommitted edits. For a T3 thread ID, read the thread first. Link a PR immediately on takeover with `link_pull_request` and the full URL where available.

Follow [full-stop](../full-stop/SKILL.md) permissions. Keep the original PR and unrelated work intact. Use [modernize](../modernize/SKILL.md) to assess whether the intent still fits. Respect the requested in-place, stacked or replacement approach. For an authorized replacement, preserve original commits and keep follow-up fixes separate. Retain authorship, verified co-author trailers and upstream human credit through any authorized squash. Link the source in the PR body.

Recheck the contributor head before integrating to avoid losing newer work. Independently verify the original failure and final behavior. Report inherited work, your changes, attribution, evidence and gaps. Use [file-pr](../file-pr/SKILL.md) for disclosure and [babysit-pr](../babysit-pr/SKILL.md) for requested monitoring. Default to human merge. Changing or closing the source PR requires separate explicit authorization.
