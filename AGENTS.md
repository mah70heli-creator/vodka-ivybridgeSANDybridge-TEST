# Working on VODKA

Make the problem reproducible and keep the change easy to review. For a local checkout, read `AGENTS.local.md` if present. Keep its contents private. Claude reads this same guide through CLAUDE.md.

## Start with the goal

- Confirm the checkout, branch, local edits and requested outcome. Preserve existing changes and human authorship. Stop work on a paused goal. A status question alone does not change the goal.
- Read [CONTRIBUTING.md](CONTRIBUTING.md) before proposing a PR. Follow the [architecture map](docs/development/architecture.md) to the producer and every affected consumer. Prefer the smallest fix that covers the actual failure.
- Delegate independent implementation and verification in parallel when useful and allowed. Give each worker a distinct scope, checkout, constraints and concrete acceptance checks. The coordinator owns integration, decisions and final proof. Keep one owner for hardware, deployment and timing measurements.
- For a risky change, request a focused independent review. Resolve findings against the code and evidence. Stop on nits. Recheck only changed behavior and open findings. Three rounds normally suffice. Escalate a remaining blocker with its reproduction.
- Use [project skills](docs/development/agents.md) for recurring tasks. A skill name grants no extra permissions. Respect the user's scope for commits, remote actions, publishing and installs. Default to a human merge.

## Protect users and prove the change

- Keep personal settings, game files, private reports, dumps, saves and caches out of commits and packages. Use isolated fixtures. Never replace a running installation or interrupt a player's session.
- Check relevant paths in the launcher, command line, F10, configuration, localization and runtime. For graphics, compare online and offline preparation, driver behavior and fallbacks on NVIDIA RTX and AMD RX 6000+ with at least 8 GB VRAM. For input, verify both the displayed prompt and the emitted action.
- Run [focused checks](docs/development/testing.md). Report the observed result, untested hardware and any limitations. Keep regression tests for realistic or consequential failures. A build alone cannot establish gameplay behavior.
- Pair performance measurements with separate [visual checks](docs/development/performance.md). Keep scored runs capture-free, inspect matched reference, unchanged control and candidate frames, and inspect separate motion clips. Missing rendering, mismatched scenes or unexplained regressions disqualify a win. Require both credible speed and visual evidence before changing defaults.
- For [performance](docs/development/performance.md), compare like-for-like runs, include tails and document confounders. For shader or release work state [cache impact](docs/development/shader-cache.md). Use one normal warm-up for local playtests. Verify a separate warm restart for release.
- Use "the game" or "the title" in public prose. Do not expose local paths, private reports or unpublished build details.

## Command map

```text
python -I -B scripts/virage/compare-virage-runs.py A B --review review.json --json-out comparison.json
.\scripts\release-check.ps1 -Dist dist -Evidence release-input.json -JsonOut release.json
.\scripts\stage-playtest.ps1 -Package dist\vodka-win64.zip -JsonOut playtest.json
```

## Pull requests

Follow the [PR template](.github/pull_request_template.md). Lead with the problem and provide verification. Credit upstream contributors and link the original work. End every PR with **AI Disclosure**. Name each model and harness that implemented the change, including code-writing delegates. Use reported execution metadata. Separate reviewers and omit a model used only to write the description from implementation credit. Never guess a model. State explicitly when no AI was used.
