# review mode: walk

The `code-review` skill owns the mode choice. This file owns the PR walk, its steps, and its GitHub writes.

Contents: Contract, Run folder, Steps, Roles, Voice, Callers, Output.

Example. A walk of PR 42 (`review_walk.py start 42`) makes `<repo>/tmp/review-walk/pr-42-01/` with five step files.
The agent maps the files into groups, runs check mode on the PR range, and drafts 15
short comments in your voice. You say yes, and they go into your pending review on GitHub. You walk
the PR there, mark files viewed, edit or delete drafts, and submit. The author pushes again.
A second walk of PR 42 then makes `pr-42-02`, which shows only what changed in each file after you
viewed it, and marks the unchanged files viewed again on GitHub after you say yes.

## Contract

- The review is report-only, as `check.md` says; the user's checkout stays as it is.
  `git fetch` gets objects and `FETCH_HEAD` only.
- Leave submitting or publishing the review to the user on GitHub; do not submit it yourself, because a published review is an outside action.
- Every GitHub write (`post`, `remark`) needs the user's yes in chat for that run.
- Check mode owns the findings, the lens, the repo rules, and the verdict. This mode states only a verdict that check mode printed.
- No findings about secrets in plain text in a public comment. Tell the user in chat instead.
  `post` refuses a body with a known token or key shape, but that check is partial, so read each
  body for other secrets too.

## Run folder

`<repo-root>/tmp/review-walk/<run>/`. `<run>` is `pr-<n>-NN`, `local-NN`, or
`range-<base7>-<head7>-NN`, where `NN` counts rounds of the same target. The script adds `/tmp/`
to `.git/info/exclude`, so no one else sees the folder.

```sh
W=<kit root>/skills/code-review/scripts/review_walk.py
python3 $W start <pr-number|url|local|base..head>   # makes the run and writes 01-scope.md
python3 $W status [<run>]                            # status, ready, stale, and each problem it can prove
python3 $W done <run> <step>                         # stamps Uses revisions and marks <step> done
python3 $W post <run> <run>/comments.json            # drafts into your pending review
python3 $W viewed <run>                              # records viewed marks for the next round
python3 $W remark <run>                              # marks unchanged-since-view files viewed
```

Run the script from the repo root. To continue in a new chat, run `status` and take the first
ready step. Each step file's line 1 is `Status: open | done <rev> | skipped <reason> | blocked <reason>` and line 2 is `Uses: <step>@<rev>, ...`. `<rev>` is the first 12 hex characters of the SHA-1 of lines 2+ of that step file; finish each step by running `python3 $W done <run> <step>` so the script stamps every `Uses:` revision and `Status: done <rev>`. A step is ready when every step it uses is `done` or `skipped` and no done step on the chain before it is stale; a done step is stale when any file named on its `Uses:` line changed revision. `review_walk.py status` checks readiness and staleness against these rules.

## Steps

| File | Who | Uses | Holds |
|---|---|---|---|
| `01-scope.md` | script | none | target, base, head, every file with its state: new to you, changed since view, unchanged since view, whitespace only |
| `02-map.md` | chair | 01 | the intent, files in groups by feature in reading order with one cited line of purpose per group, the critical path, and a diagram when the change needs one |
| `03-check.md` | chair | 01 | line 3 of the check run's `03-verdict.md`, then `Run: <its run folder>` |
| `04-comments.md` | chair | 02, 03 | the verdict, and the comments in the reviewer's voice |
| `05-walk.md` | user, chair | 04 | viewed marks, the user's own comments, what was submitted |

1. **Scope.** Run `start`. In a new round, review only the files that are new to you or changed
   since view. If `unchanged.txt` is not empty, tell the user the count and run `remark` after a
   yes.
2. **Map.** Put every file of `01-scope.md` into exactly one group. Use the PR body and the code
   to name each group, for example `s1 storage`, `s2 api routes`, `mig migrations`. Order the
   groups so a reader meets a type before its users. End with `Files: <mapped> of <total>`, and
   the two numbers must be equal. Mark lock files, generated code, and vendored code
   `skipped: generated` in their group, and do not explain them.

   Above the groups, write the intent in one or two lines, the problem and the approach, from the
   PR body. If the body does not say, write `intent not stated; inferred from <path:line>`. Below
   the groups, trace one critical path, the most important changed behavior from input to output,
   with a `path:line` for each hop and each guard on the way.

   Add a diagram when the kit's `references/explain-formats.md` says that one helps, and draw it
   as that file says for the place it is read.

   Cite new-side lines with the repo-relative path, and cite a removed line as `deleted`. Then run
   `python3 <kit root>/skills/code-review/scripts/validate_citations.py <run>/diff.patch <run>/02-map.md`. Fix or
   drop each citation that it rejects, because a wrong citation looks as sure as a right one. The
   map explains and leaves judging to step 03. Findings belong to step 03.
3. **Check.** Run check mode on `<Base>..<Head>` from `01-scope.md`, or `local` for a local
   target, with `--parent-loop review-walk:<run>`, where `<run>` is this walk run's folder name.
   When `01-scope.md` names a prior run (`Previous run:` is not `none`), add
   `--patch <run>/since-view.patch`, which holds what changed since view and the whole diff of
   each file new to you; if `since-view.patch` is empty in that repeat round (no file changed since
   view and no file is new to you), mark `03-check.md` `Status: skipped unchanged since view` (do
   not run `done` on it) so step 04 can still run. When `Previous run: none`, run check mode on the
   full range without `--patch`. Follow check mode to its verdict. Line 3 of
   `03-check.md` is line 3 of its `03-verdict.md`, and line 4 is `Run: <its run folder>`, relative
   to the repo root. An `INCOMPLETE` or `STALE` verdict keeps this step open. `status` prints a problem when
   the map skips a file or names one twice, or when line 3 does not match a done check run
   of this head.
4. **Comments.** Take the `fix`, `ask`, and `note` rows of the check run. For a GitHub PR target,
   also check prior review threads marked resolved on GitHub (via `gh api`); if the current code in
   the PR's full diff still exhibits an issue a resolved thread named and did not solve it another
   way, add a draft comment for it in `comments.json` even if that file was unchanged since your
   last view. Apply the kit block
   `blocks/voice-review/SKILL.md` for wording, repeated findings, and comment placement. Write
   `comments.json` as a list of `{path, body, first, last}`, where `first` and `last` are exact
   quotes from the new side and a file-level comment has no `first`. A row that quotes a removed
   line becomes a file-level comment.
   Line 3 of `04-comments.md` is the verdict line of `03-check.md` (or `Verdict: skipped unchanged
   since view` when step 03 was skipped). Below it, write one line for
   each `fix` row: `` `<file:line>`: comment ``, `` `<file:line>`: commit <hash> `` when the change is
   yours and you fixed it, or `` `<file:line>`: dropped: <the user's words> ``. `status` prints a
   problem for each `fix` row that has no such line, so no `fix` row is lost. Show the comments in chat,
   grouped by the groups of step 02. Run `post` only after the user says yes.
5. **Walk.** The user reads the PR on GitHub, edits or deletes drafts, adds their own comments,
   marks files viewed, and submits. Then run `viewed` and write in `05-walk.md` the count of viewed
   files and whether the review was submitted. For a local or range target, this step is skipped.

## Roles

The chair does every step, because steps 01, 02, 04, and 05 need the user. Step 03 uses
the check mode's seats, as `../orchestration-check.json` declares.

## Voice

The kit block `blocks/voice-review/SKILL.md` owns the review voice and its private preferences.
The repo rules belong to check mode.

## Callers

`implement` and `swarm task land` call check mode, not this mode.

## Output

In chat, give the intent, the map with its diagram, and the verdict with its counts, then the
comments by group, each with its `file:line`.
Then give the run folder and the next step.
