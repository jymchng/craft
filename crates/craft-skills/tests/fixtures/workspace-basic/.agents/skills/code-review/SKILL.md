---
name: code-review
description: Review a diff for correctness bugs. Use when the user asks for a code review.
allowed-tools: fs_read shell(git diff:*)
---

Read the diff, then report one finding per line.
