---
name: modernize
description: "Assess a stale VODKA PR against its current base, recommend whether to keep it, and refresh it when authorized."
---

# Modernize a VODKA PR

Apply [full-stop](../full-stop/SKILL.md) permissions. Record the PR link, author, head repository, branch and SHA, actual base SHA, merge base, review state and original intent. Compare the full proposed change with intervening base commits and competing fixes. Check for moved responsibilities, new invariants, obsolete paths and duplicate behavior even if Git reports no conflicts.

Recommend **MODERNIZE** if the implementation still fits, **REWORK** if the goal needs a different design, or **CLOSE** if superseded. Cite evidence and the smallest next step. A recommendation grants no authorization to rewrite, close or update anything.

Only for an explicitly authorized rebase, isolate the recorded head from dirty work, preserve authorship and resolve conflicts against current behavior. Stop on ambiguous design changes. Compare old and new series with `git range-diff`, inspect the resulting diff and repeat focused proof. An authorized rebase does not authorize a push.

Only with explicit permission to rewrite the remote branch, use a lease pinned to the original head SHA. Stop on drift or a failed lease. Immediately link the PR after a push where supported. Report disposition, actual changes, checks and outstanding decisions. Leave merge to a human.
