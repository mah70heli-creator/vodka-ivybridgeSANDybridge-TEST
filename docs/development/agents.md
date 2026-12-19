# How we use agents

Start with [AGENTS.md](../../AGENTS.md) and [CONTRIBUTING.md](../../CONTRIBUTING.md). [CLAUDE.md](../../CLAUDE.md) imports the shared instructions. Put machine paths, preferred reviewers, install details and private operational procedures in ignored `AGENTS.local.md`. Never include that file in prompts to external contributors or release packages.

## Choose the smallest workflow

Read the relevant SKILL.md in [.agents/skills](../../.agents/skills) if your client does not discover repository skills. The ten general workflows are adapted from [tstack](https://github.com/t3dotgg/tstack/tree/1b7c50ecfdd85154180fa0282a75a7f635ea451e) under its [MIT notice](../../.agents/skills/TSTACK-LICENSE.txt).

| Request | Skill |
| --- | --- |
| Resume or inherit work | `catch-up` summarizes, `modernize` checks relevance, `takeover` continues the original goal with author credit |
| Handle a report or fork | `contribution-triage` checks eligibility, `vodka-investigate` traces a report, `vodka-upstream` compares source revisions |
| Verify behavior | `verify-fix`, `vodka-shader-review`, `vodka-benchmark` |
| Get an independent opinion | `sol-loop` for one bounded review, `council` routes to `vodka-council` for an explicitly requested panel |
| Prepare and follow a PR | `file-pr`, `leaving-pr-comments`, `babysit-pr` |
| Deliver a change | `full-stop` leaves the merge to a human. `full-send` also handles a specifically authorized merge. |
| Prepare a release or test | `vodka-release`, `vodka-playtest`, `vodka-cleanup` |

A workflow name never grants permission to publish, merge, overwrite or contact others. A coordinator records the target checkout and result, splits independent tasks, and gives workers ownership boundaries, forbidden side effects and an acceptance check. Keep the reviewed snapshot stable and give one person or agent control of hardware. Integrate the result against the original goal. Keep disagreements with evidence in the handoff.

## Choose the next verification step

Run `node scripts/pr-queue.mjs` with Node 24.2+ and an authenticated GitHub CLI from a trusted checkout. Use `--json` for the full inventory. The default repository is `skuza-oss/vodka`. Set `GITHUB_REPOSITORY` for a fork. The [daily digest](../../.github/workflows/pr-queue.yml) uses the underlying metadata reader on the default branch and writes only a workflow summary. Use the local command for peer coverage and omitted match counts. The scheduled reader alone cannot rule out overlaps with incomplete peers.

1. Start with a reported failure or a change awaiting a workflow decision. Check shared issues for overlapping fixes before requesting more work. An issue link alone does not establish duplication. The digest shows up to 20 overlaps and 10 examples each for failures and action required, ordered by ancestry, open issue presence and number.
2. Open the run and confirm the repository, exact head and current diff. `ACTION_REQUIRED` can indicate approval is pending. Inspect the actual banner and job history. Review workflow, dependency and build changes before a maintainer decides to run anything. Keep untrusted code off personal machines and privileged runners. Never approve from the report alone.
3. Use [the regression index](regressions.md) to choose a check for the changed paths. Record the head SHA, failing control, candidate result and outstanding hardware evidence. If multiple patches were tested together, isolate each before crediting a result.

The report fetches up to 30 pages of 100 files, labels, linked issues and Actions suites per PR. It compares the default branch tip to each head and retries the snapshot once if revisions move. Inspect gaps and unknown ancestry manually. The latest observed run ID per pull_request workflow counts. Ambiguous reruns and incomplete suites cannot prove success. A green observation never establishes merge readiness.

Inspect changes under `.github/` and incomplete file lists, including drafts in the JSON inventory. Pairwise shared paths, blob hashes, shader identifiers and open issues indicate `possibleOverlap` only. Review the actual diff for equivalence. Scope tags summarize metadata, including mixed or generic fixes. Keep both candidates for human review.

## Offline policy checks

The disclosure checker and size and limits helpers are exercised only by [offline tests](../../evals/README.md). No action enforces those policies or writes to PRs. The [trust list](../../.github/VOUCHED.td) is input to policy tests only.

## Private task outcomes

Connect a trusted task host's terminal callback to node scripts/outcomes.mjs
--terminal on stdin, or import finishOperation from that module. Send one JSON
object per completed operation. Keep VODKA_OUTCOMES_PATH on private F: storage.
Supply actor.model and actor.harness from execution metadata or set VODKA_MODEL
and VODKA_HARNESS. Use a stable opaque operationKey, the original full subject
revision even for a later revert, and the SHA-256 of the private evidence.
Never send prompts, reports, reviewer names or credentials.

~~~json
{
  "terminal": true, "operation": "review", "operationKey": "review-2",
  "task": "repo/pr/42", "revision": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  "actor": {"model": "example", "harness": "example"},
  "disposition": "rejected", "verification": "passed",
  "evidenceSha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
}
~~~

Use implementation or review with an explicit accepted or rejected disposition,
and revert with reverted only after the revert completes. Other dispositions
remain unknown. Retries of the same operation and disposition are idempotent.
The visual decision command records verification automatically. A visual
defect alone leaves the code disposition unknown. CI, dry runs, pending work,
observations and fixtures are excluded. No external task host is installed
by the repository.
