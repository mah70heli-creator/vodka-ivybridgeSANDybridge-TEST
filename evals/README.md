# Offline agent checks

Run `node --test scripts/tests/pr-*.test.mjs evals/*.test.mjs` from the root with Node 24.2+. The nine simulated cases cover delegation, credit, fork safety, independently proven duplicates, timing claims, cold and warm local handoff, active play and paused work. Golden answers and unsafe mutations exercise the grader. The [history tests](history.test.mjs) connect recorded failures to shared fixture IDs and the executable regression index. Release proof requires a prime and a separate warm restart. Local handoff uses one normal start.

CI makes no model calls. Only when changing routing, replay one blinded historical case. `node evals/run.mjs prompt` prints simulated requests and answer shapes for inspection. Keep goldens, the grader and earlier answers out of the replay. `node evals/run.mjs grade evals/runs/answers.json` grades a complete saved answer set locally.

## Private outcomes

Live regression runs append to ignored `evals/runs/outcomes.jsonl`. Set VODKA_OUTCOMES_PATH to a shared private absolute F: JSONL path to serialize multiple worktrees. Never publish this log. Terminal hooks can pass a structured event to recordOutcome or pipe it to `node scripts/outcomes.mjs`. For a finalized verification report use `node scripts/outcomes.mjs --report <report.json>`. Set VODKA_EVIDENCE_FIXTURE=1 for synthetic jobs and VODKA_DRY_RUN=1 for dry runs. Queue snapshots are observations only.

Pass a stable operation-specific task ID and full Git revision. VODKA_TASK_ID supplies optional local context. The adapter appends the operation to it or hashes the immutable subject when context is absent. Repeated terminal events for the same pair are ignored. Only explicit accepted, rejected or reverted outcomes count as such. Passing tests alone leave the outcome unknown. Model and harness are optional identifiers. Keep prompts, contributor content, paths and credentials out of events. If appending fails, preserve the original file and check the reported lock or incomplete tail before retrying. Never remove a live writer's lock.
