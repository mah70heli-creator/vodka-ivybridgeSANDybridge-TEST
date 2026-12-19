---
name: verify-fix
description: "Verify a VODKA bug fix independently against its baseline, including a negative control and the actual user path."
---

# Prove a fix

Read the requested outcome and baseline before reading the implementation summary. Identify a concrete pre-fix failure and the nearest case that should stay unchanged. Use a disposable fixture or previous capture if running the original would risk user data. Preserve local edits.

Run the same check against both versions when possible. Confirm which executable and code actually ran. For UI, exercise event order and the next action in a real client when permitted. For concurrency, use explicit synchronization and check cancellation, failure and teardown. For graphics use the shader review skill.

Report expected and observed outcomes, reproduction steps, verification scope, actionable findings with file references and the remaining unknowns. A review-only request stays read-only. Keep a permanent test when the failure is likely to recur or especially costly. Read [testing](../../../docs/development/testing.md) for commands.
