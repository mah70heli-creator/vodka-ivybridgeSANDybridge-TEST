---
name: vodka-investigate
description: "Investigate a specific VODKA report, crash or regression using logs and a falsifiable reproduction."
---

# Investigate a report

For performance reports, use the local performance delegation preferences when present. Assign independent hypotheses in parallel, each with a way to disprove it. Keep one owner for live reproduction.

Identify the reported build, last known good build, profile, adapter and settings. Separate launcher, preparation, startup, loading, play and shutdown. Partition appended logs by child and build. Work on a sanitized copy and keep private data out of replies.

1. Reconstruct the last successful action, earliest relevant error, terminal failure and exit code. A final breakpoint or a nearby shader popup can be secondary. Check the producer of each log field in the **reported revision**.
2. Compare with current source and open upstream fixes. Distinguish the same symptom from the same cause. Record one observation that could disprove the leading explanation.
3. Reproduce with synthetic data or a bounded isolated test. For saves, exercise incomplete sibling containers, cancellation, restart and recovery without reading player saves. For controls, check the prompt, sustained action and release across contexts.
4. If asked for a fix, change only the verified path. Check an unaffected path and record before/after evidence. For a diagnosis alone return findings, confidence and the cheapest discriminating check.

Stop at a user pause. Do not turn an unconfirmed cause into a release claim.
