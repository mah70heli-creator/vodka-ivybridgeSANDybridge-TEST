# Contributing to VODKA

The most useful contribution is a problem you can reproduce and a change someone else can verify. A good report, independent test or confirmation that a bug is fixed on the latest release can save as much review time as a patch.

## Before you write code

Search open issues and PRs. If someone has a fix, test it and share the result on that thread. Report bugs with the version, setup and minimum reproduction. Remove personal paths and identifying data from evidence. Never upload saves, proprietary game content, caches or unredacted dumps.

Small, obvious bug fixes can go straight to a PR. For larger changes, link the report or discussion. For new features, substantial design changes and platform support, agree on scope with a maintainer first and link that decision. A measured regression counts as a bug.

## One problem per PR

Include every part needed for that fix, including configuration, translations and recovery paths. Split unrelated cleanup. Credit the original author and link the source when adapting other work. Maintain attribution and license notices even if the original PR is replaced.

Use the [template](.github/pull_request_template.md) for drafts too. Give the steps that failed before, expected behavior, what you observed afterward and what remains untested. A passing test count alone leaves the reviewer guessing.

- For UI changes attach before and after screenshots, or a short recording for motion and timing. Keep these out of the repository.
- For graphics and performance give the GPU, driver, scene, settings, [measurement method](docs/development/performance.md), [cache state and invalidation](docs/development/shader-cache.md). Distinguish a shader validation result from a visible fix.
- For crashes, input and saves give a reproduction and the negative case that must continue to work. Use synthetic save data.
- Run [targeted checks](docs/development/testing.md). Say which checks or hardware were unavailable.

## AI disclosure

We accept work from any model. You own the result. End every PR with a visible `## AI Disclosure` section. If you used AI, identify the implementation model and harness, including delegates that wrote code. Separate review assistance. Use the name the tool actually reports. Never infer authorship from style.

```markdown
## AI Disclosure

- Implementation: GPT-6.3 Astra via Codex
- Review: Claude Opus 5.5 via OpenCode
```

For work with no AI assistance use this instead.

```markdown
## AI Disclosure

No AI assistance used.
```

Repeat the implementation and review bullets for each model involved. For AI review of human code use `- Implementation: Human` with a review line. If your tool hides the model, use `Unknown model via Codex` with your actual harness. Omit unused review lines. An optional `- Human verification: ...` bullet records only checks a person performed. Put automated checks under How to verify.

Disclosure is self-reported. The [offline checks](evals/README.md) exercise formatting with examples. The [verification digest](docs/development/agents.md) is read-only. Maintainers review scope and evidence individually. No PR limits, size labels or automatic disclosure checks are active.

Hardware coverage is NVIDIA RTX and AMD RX 6000+ with at least 8 GB VRAM. Describe the supported portion of a mixed change and identify any hardware you could not verify.
