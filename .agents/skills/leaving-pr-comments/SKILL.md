---
name: leaving-pr-comments
description: "Draft a VODKA PR comment, inline review or thread reply on the user’s behalf, or post one when explicitly authorized."
---

# VODKA PR comments

Read the live thread, current head and cited lines. Address the question directly, credit the original contributor and cite observed behavior, a check or a code location. Identify unverified judgments. Recheck old findings against the current diff.

For agent-authored replies on the user's behalf, use verified public identities in a short note followed by the reply.

```markdown
> [!NOTE]
> 🤖 **MODEL via HARNESS responding on behalf of USER**

Reply text
```

Never guess an identity. Respect a request for verbatim wording. PR bodies use [file-pr](../file-pr/SKILL.md) disclosure instead. Preview the rendered text, including quotes and attachments. Remove private details, paths and secrets. Refer to “the game” or “the title”.

Return a local draft unless explicitly authorized to post to that destination. Follow [full-stop](../full-stop/SKILL.md) permissions. Use native PR tools where available, check for a duplicate before retrying and verify the returned URL. Posting grants no permission to resolve, dismiss, approve or change PR state.
