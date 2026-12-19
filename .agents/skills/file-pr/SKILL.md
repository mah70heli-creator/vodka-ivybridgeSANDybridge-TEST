---
name: file-pr
description: "Draft, open or update a VODKA pull request using the public contribution rules, observed evidence and AI disclosure."
---

# File a VODKA PR

Read `CONTRIBUTING.md` and `.github/pull_request_template.md` for the target repository. Check the actual base, head, existing PRs and complete diff. Keep one problem per PR. Confirm maintainer agreement first for new features, major design changes and platform support. Flag discrepancies before submission. Follow [full-stop](../full-stop/SKILL.md) permissions. Default to a draft in the reply. Creating, editing or publishing a PR requires explicit authorization for that action.

Use a concise title describing the effect. In **What changed**, lead with the problem, link the report and any approval, and explain how the fix fits the agreed scope. Credit upstream projects and human contributors with source links. Retain license notices. Preserve authors and co-author trailers separately from AI disclosure.

In **How to verify**, give reproducible steps, observed before/after behavior, commands and results, and what remains untested. For rendering or performance, include matched scene, GPU model, driver, settings, measurement method, before/after captures or measurements, cache state and invalidation. For UI, supply before/after screenshots or a motion recording outside the repository. For crashes, input or saves, include a negative case and use synthetic saves. Identify missing proof explicitly. Keep automated checks here.

## Disclosure rules

End every PR body, including drafts, with a visible section outside HTML comments. Replace the placeholders with actual names.

```markdown
## AI Disclosure

- Implementation: MODEL via HARNESS
- Review: MODEL via HARNESS
```

Give each implementing model and harness its own line, including code-writing subagents. Drafting PR prose alone earns no implementation credit. Use reported names, or `Unknown model via HARNESS` when unavailable. List AI reviewers separately and omit Review if unused. For AI review of human work use `- Implementation: Human` and the Review line. Add `- Human verification: …` only for checks a human actually performed. If no AI assisted, the section contains only `No AI assistance used.` Never guess at missing history.

Before submission, check all text and attachments for secrets, private paths and title names. Say “the game” or “the title”. Never upload saves, proprietary content, caches or unredacted dumps. Prefer native PR tools. Immediately link each created, taken-over or pushed PR by full URL using `link_pull_request` unless automatically linked. Verify the published body and head, and report the URL. Use [leaving-pr-comments](../leaving-pr-comments/SKILL.md) for separately requested replies.
