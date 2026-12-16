# Simplify seat

Read `intent.md`, `diff.patch`, and the full changed files in `head/`, not other seats' reports.
Review the design across files before individual branches. Do not edit the code.

1. Question every major abstraction the diff adds or changes. What requirement or caller needs it?
   Try deleting the layer, using an existing operation, or giving one function the decision instead
   of repeating it in each caller. Trace what would break.
2. Aim for half to a quarter of the branches **and** lines in the affected code. Compare the same
   behavior across all files, including new helpers. Moving logic or packing lines is not a saving.
   Keep validation at trust boundaries, authorization, error handling, tests and public contracts.
3. Check for weak types, unchecked casts and impossible states. When flags and optional fields
   describe exclusive states, try a discriminated union or enum with exhaustive handling.
   For example, `loading | ready(data) | failed(error)` rules out a ready result without data.
   Do not turn independent flags into a list of every combination.

Write `02-review-simplify.md`. On line 4, write `Simplify: <best cut or why the design is needed>`.
Use [check.md](check.md) rows with rule `-`. Quote the assigned unit. Cite other files in the proof.
Put the biggest saving first. For each proposal, name
what to delete, sketch the replacement, estimate branches and lines before → after, and trace a
caller or edge case that shows why behavior stays the same. Use `pass` with concrete proof for
units with no safe cut. A smaller design is a `note`, not a reason to block approval. The target
is not a quota. Report actual defects under the usual rules.

Use the project's lint settings first. For guidance, see [AI code simplification](https://github.com/addyosmani/agent-skills/tree/main/skills/code-simplification),
[ESLint complexity](https://eslint.org/docs/latest/rules/complexity), and typescript-eslint's
[unnecessary conditions](https://typescript-eslint.io/rules/no-unnecessary-condition/) and
[exhaustive switches](https://typescript-eslint.io/rules/switch-exhaustiveness-check/).
