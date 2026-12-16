---
name: code-review
description: 'Review code, walk a GitHub PR, or run a cleanup pass. Use when asked to review code, a PR or a range, on "review continue", or at delivery of a big diff.'
---

# Code review

Example. The owner types `/swarm:code-review` on a branch with open work. The reply asks one question: check
the range, walk a GitHub PR, or run a cleanup pass. The owner answers "walk 42", so the walk starts directly from [references/walk.md](references/walk.md).

The kit root, with its `blocks/` and `references/` folders, is two folders up from this skill's folder.

## Modes

Pick the mode from the request and start directly from its reference file. Ask the owner only when the request neither names nor implies a mode, and not when the Activation section of [references/cleanup.md](references/cleanup.md) starts cleanup at a delivery gate.

| Mode | Runs | Rules |
|---|---|---|
| `check` | a script verdict on a commit range or on local changes | [references/check.md](references/check.md) |
| `walk` | a GitHub PR walk with comments in the reviewer's voice in a pending review | [references/walk.md](references/walk.md) |
| `cleanup` | the six-step cleanup pass on work already written | [references/cleanup.md](references/cleanup.md); its Activation section owns when it runs |

More references, each read on its own trigger:

- [references/simplify.md](references/simplify.md): read when check mode starts the `simplify` seat.
- [references/whole.md](references/whole.md): read when check mode starts the `whole` seat.
- [references/maintain.md](references/maintain.md): read when you add or change a rule, a lens, or a repo rules file.
- [references/cleanup-rules.md](references/cleanup-rules.md): read at cleanup steps 2 to 5, for the user's rules the global file lacks.
- [references/lens.md](references/lens.md): read when you add or change a rule; a review seat reads the run's `rules.md` instead.

## Continue

`review continue <run>` goes directly to the mode that owns that run folder (`tmp/review-walk/` is walk, `tmp/review-check/` is check). Walk runs `review_walk.py status <run>` and takes the first ready step, as [references/walk.md](references/walk.md) says. Check runs `review_check.py verdict <run>` again on the same run, as the Asks section of [references/check.md](references/check.md) says. Callers such as `implement` run check mode directly from [references/check.md](references/check.md); `swarm task land` reads its completed `03-verdict.md` (ADR 0185).
