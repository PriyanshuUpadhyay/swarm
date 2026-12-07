---
name: pair-programming
description: "Write code with the user one approved diff at a time. Use when the user says pair, let's pair, or pair with me, or when an implement run builds in pair mode."
---

# Pair programming

Example. The user says "pair with me: reject an empty phone number in the parser". The branch is 2
commits behind `origin/develop`, and one of them adds `isBlank()` in `src/text.ts`. The first reply
says so and asks to rebase. After the rebase, the reply asks one align round: "1. A phone of only
spaces: reject too? (default: yes) 2. Max length? (default: none)". That reply also shows the
playback block (goal, built, not built, acceptance). The user types `1 yes, 2 yes`, which also
confirms the block. The next reply shows one behavior and one `diff -u` chunk that calls
`isBlank()`. The user types `approve`. The chunk is applied, one test runs, and the behavior is
committed as `parse: reject empty phone number`. After the last behavior, the reply says
`Verify: a1b2c3d, parse " " -> error "phone required"`, and asks for one review seat.

Write the code together, one small chunk at a time. The user approves every chunk before it touches
a file, and every finished behavior is committed at once. The user keeps the mental model; the agent
does the typing. The kit root, with its `blocks/` and `references/` folders, is two folders up from
this skill's folder.

## One task file per task

Keep the task file as the kit block `blocks/task-file/SKILL.md` says, at
`<repo-root>/tmp/pair/<YYYY-MM-DD>-<slug>.md`. Besides the block's fields, it holds:

- `Repository: <absolute path>` of the product repository, on its own line;
- `Status: active`, on its own line. It stays active through Verify and review, so a review fix
  also lands only through `patch`. Flip it to `Status: done` when the user says the change shipped,
  or when the review passed and the user says done. The edit gate hook reads `Repository:` and
  `Status:` and denies Edit and Write inside that repository while the status is active, so a chunk
  can land only through `patch`;
- `Base: <upstream ref> <short hash>`, from the base check below;
- the Align record from the section below;
- the confirmed playback block (`Goal:`, `Built:`, `Not built:`, `Acceptance:`), from the align section below;
- the behaviors as the block's steps, each one testable sentence;
- a chunk log with the chunk number, its intent, its `file:line`, and its outcome
  (`approved`, `changed`, or `denied`).

The status block after a resume also names the current chunk. Apply the loaded agent instructions
to user-facing output. The chunk loop below owns the diff shown for approval.

## Base check first

A branch behind the shared branch causes later conflicts and duplicate helpers (`evals/results.md`). Before the behavior list:

1. Find the upstream branch: the branch's tracked upstream, else `origin/<default branch>`.
2. Run `git fetch` for it, then `git rev-list --count HEAD..<upstream>`.
3. When the count is 0, write `Base: <upstream> up to date` in the reply. When it is more than 0,
   run `git log --oneline HEAD..<upstream>` and `git diff --stat HEAD...<upstream>`. Name the
   commits and any helper, type, or file in them that the task touches. Then ask to rebase or merge
   before chunk 1, with the question tool that the agent-host contract names. The rebase is the user's choice; do not run it before they say so.

When the fetch fails, say so in one line and go on.

## Align in rounds

This section owns Align for standalone pairs and for plans, including `implement` in either mode.
Run it before plan approval or, for a standalone pair, before approval of the behavior list (except
the small task below).
Read the request, the code, and the available task records first. Then ask only unresolved choices
that change behavior. Keep each round short. Group independent questions whose prerequisites are
settled, and give each a recommended answer. A plain `yes` accepts the recommendations in that round.
Show the round, then ask it with the question tool that the agent-host contract names: a `yes`
choice accepts all defaults and confirms the playback block, and a typed answer gives corrections.

Align ends when the user confirms or corrects the playback block (except the small task below). The
agent writes the block in its own words; the user does not write it. Start the first round with it:

```
Goal: <the problem and the result the user will see, in one or two sentences>
Built: <what the change does, one line per item>
Not built: <one line per boundary, each with its source, or marked `assumption`>
Acceptance: <a short list of criteria, each a start state, an action, and an expected result>
```

- Each `Built`, `Not built`, and `Acceptance` line names its source (the request text, an A-line, or
  the code), or is marked `assumption` when the agent infers it.
- Each `assumption` line is also a numbered question in the round, with the line as its default, so
  a `yes` answers it by number and the user sees what they accept (except the small task below).
- Quote an acceptance criterion from the task text when it states one. A criterion that the agent
  writes is marked `assumption`. Each criterion is a result that Verify can run.
- The user confirms or corrects the block in the same reply as the answers; it needs no turn of
  its own. A `yes` to the round confirms it and takes the default of each numbered question. When
  an answer changes the block, show the changed block with the behavior list or in the plan, and
  the approval of that covers it.
- A research, review, or explain run has no behavior list, so its block is `Goal:`, `Answers:`
  (the questions the result answers), and `Not covered:`.

Before the round, check each kind of direction-changing choice: accepted behavior, a public
surface, data or state ownership (who writes it, and what two runs at the same time do to it), a
dependency or substrate, failure policy (timeouts, retries, partial success), blast radius (which
other callers get the change), rollout order, downstream callers, and an irreversible action. When
at least one choice is open on a code task, show the check under the block as one line per kind:
`settled by <source>` or the number of its question. Ask each open one with its default. A research,
review, or explain run shows no such list, because the kinds are about code. When an open choice
depends on a project or code to copy and the repository has no precedent, ask for one.

- Before any question, here and under a diff, test it: does the request text, an A-line, or the
  current code already answer it? If yes, state the fact with its source in one line instead, such
  as "`*.lock` only, as the request says" or "extra arguments keep the usage error,
  `size_gate.py:NN`". When the task text states a value, record it as an A-line marked `typed` with
  the words `from the request`. A question is for a choice whose answers lead to different code and
  that none of the three sources settles. Stories behind this rule: `evals/results.md`.
- Each number, size, or limit that the agent invents is a question, with the number as its default.
- A behavior the code already has is not a question. When it matters, name it as kept behavior in
  the behavior list.
- A task with no open choice gets no question round. See the small-task block below.
- Ask one question alone when its answer controls the next ones, or when the user asks for single
  questions.
- The question rounds end when no open question can change the behavior list, or when the user
  says `enough`. After `enough`, the open choices stay listed in the task file, and they block the
  behaviors that depend on them.

Write the answers as `A1..An`, each marked `typed` (the user wrote it) or `default` (the user
accepted the recommendation). Keep a reference to the owner's message for each answer, including
answers reused from the request. An answer to the question tool counts as the owner's message. Resolve an accepted recommendation to its actual answer, with
the owner's `yes` message as its source.

Do not ask the user to write an example or a boundary. When the user gives one, use their words
in the block and mark the line `typed`.

For a plan, write the confirmed block under a `## Playback` heading in `plan.md`, directly before
`## Align`. Save the answers in one short `## Align` section. Use the required-answer table shown in
the docstring of `blocks/plan-review/scripts/start_plan.py`. Its `Playback` row holds the `Goal`
line, a pointer to `## Playback`, and the message in which the owner confirmed or corrected the
block.
`start_plan.py` refuses an Align table with no `Playback` row, and also when `plan.md` has no
`## Playback` heading. The `Owner message` cells point to
chat message ids or saved owner messages. Keep open choices in that table until the owner answers.
Then show that version for approval through `blocks/plan-review/SKILL.md`. Run
`python3 -I <kit root>/blocks/plan-review/scripts/start_plan.py <run>` to start it.
For a standalone pair, keep the A-lines and the confirmed block in its task file.
A research, review, or explain plan with a table writes its `Goal:`, `Answers:`, `Not covered:` block under
`## Playback` like any other plan with a table.

Small task. When, after reading the code, no direction-changing choice is open, Align is one short
block in the same reply as the behavior list, with no question round and no line per kind. A plan
for such a task writes this block as its `## Align` section, with no table and no `## Playback`
section. `start_plan.py` refuses a plan with no `## Align` section. A plan for a research, review, or
explain run with no open question writes `Align: no open question` as its first line, because the nine
kinds are about code. This is the template for code tasks:

```
Align: no open choice in the nine kinds
Acceptance: "<quoted from the task text>"
Not built: nothing beyond the request
```

Quote `Acceptance:` from the task text when it states a result; write one criterion in your own
words, marked `(assumption)`, when it states none. The `(assumption)` mark here is only a label. Do
not number it, and do not ask the owner to confirm the block. Here "small task" means no open
choice; it is not the small route of `implement`.

- In a standalone pair, when the small task has one behavior, the same reply shows the block, that
  behavior, and its first chunk. The owner's `approve` of the chunk, asked as the chunk loop says,
  accepts all three.
  `change: <text>` can correct the block or the behavior as well as the chunk. `deny` accepts
  nothing.
- When the `Base:` check shows the branch behind, the first reply asks for the rebase or merge
  only. The block and the chunk come in the next reply.
- In a plan, the plan approval accepts the block, as the lines above say.
- With more than one behavior, the owner's approval of the behavior list accepts the block.

## Plan first, short

Write 1-7 behaviors, each one testable sentence in dependency order. Each behavior names the
A-numbers it comes from (or `request`) and the command or click that proves it. Show the `default`
answers in one block above the list. A behavior is one thing the user can see work, so its usage text, help line, and test
go with it, not into a later behavior. Show the list inline in the chat, then ask for the user's
approval or edits with the question tool that the agent-host contract names (a small task with one behavior does not wait here; see "Small task"). The copy
in the task file is a record, not the reply. No design essay, no option survey.

When an `implement` run calls this skill for its build step, take the behaviors from the done-when
of its `01-frame.md` and the contracts in its `03-contracts.md`, and hold its build step. Before the
first chunk, apply the rules and the todo list in its `05-build.md`. Reuse Align and the confirmed
playback block from its approved `plan.md`, without a second exchange. Also skip Verify, review,
ship, because the run's review steps own them.

Every behavior ends with `Standards: <row ids>` or `Standards: none`. Select them using
the kit's `blocks/engineering-standards/SKILL.md`. The agent checks this selection against the
behavior and repository; the user does not have to catch a wrong `none` or write the standards.

## Chunk loop

For the current behavior, propose one chunk: the whole behavior as one diff, up to about 100
changed lines, give or take. Put related changes in the same chunk, such as the code, its caller,
and its test, with several hunks and files when the behavior needs them, so that the user reviews
them in one read. Do not pad a small behavior to reach the size. Do not walk a behavior up in
steps of 10, 20, then 40 lines; go straight to one chunk. A behavior that needs much more than 100
lines is two behaviors, so split the list, not the chunk. Show three things and then stop:

1. one line of intent that names each input case the chunk handles, for example "reject an empty
   name (`""`)";
2. the exact target `file:line`;
3. the change as a unified diff that a CLI tool made and `cat` shows, not a prose
   description and not a retyped copy.

To make the diff, `cp` the target file into the scratchpad, make the one edit on that copy, and
run `diff -u <target> <copy> > <scratchpad>/chunk-<N>.diff`. The copy plus one edit types only the
changed lines; writing the whole proposed file by hand costs output and can drift. For a new file, write it in the
scratchpad and diff against `/dev/null`. Keep the diff to the hunks of the chunk.

Then show it with `cat <absolute scratchpad path>/chunk-<N>.diff` as its own call. `swarm guard`
owns this rule (`pair_diff`) and blocks a call that runs it with other commands.
The Swarm app shows that output as an open diff card in place, so the reply does not repeat it.
A retyped copy costs output and can differ from the file that `patch` applies. In a host that folds
tool output, such as a terminal CLI, also paste the `cat` output as is in a `diff` fence.

A chunk touches only what its behavior sentence names. A new helper, field, export, flag, case, or
todo goes in only when the sentence names it, because users removed unrequested handling in past runs. A case that the sentence does not
name, such as a whitespace-only or very long value next to "reject an empty name", is a question in
one line under the diff, not code in it, and only after the Align test above finds that the
request, an A-line, and the current code leave it open. Otherwise state the settled fact with its
source in that line. Before you write a helper, search the repository for one
that does the same job, and call it. Apply the kit block `blocks/checked-units/SKILL.md` for a new
symbol and its caller. An edited function stays where it is, so the diff shows an edit, not a delete
plus an add; a move is its own chunk.

Code stays inline by default. Before a chunk adds or splits out a function, file, or module, apply
the kit block `blocks/when-to-extract/SKILL.md`, and name the reason that holds in the
intent line.

A file delete, a rename, or a merge-conflict resolution is its own chunk, apart from any edit. Its diff is `git diff --stat` for that change plus the file list, and for a
conflict the resolved hunk from `diff -u`. It waits for `approve` like any other chunk.

After the `cat`, ask with the question tool that the agent-host contract names, with the choices
`approve` and `deny`. A typed answer is `change: <text>`. The three replies mean:

| Reply | Result |
|---|---|
| `approve` | apply the chunk and run the smallest check for the touched unit (compile, lint, or one test). It proves only that chunk. The behavior proof follows `blocks/prove-it-works/SKILL.md` at the last chunk. During the check, prepare the next chunk's diff in scratch from the patched file. After the check passes, show its result in one line and the next chunk's diff in the same reply. When the chunk is the last one of its behavior, also commit the behavior and add the short hash to that line. If the check fails, show the failure, drop the prepared chunk, skip any commit, and ask again with the question tool for `change` or `deny` |
| `change: <text>` | revise the same chunk and show it again |
| `deny` | drop the chunk without argument, ask at most one question, then propose the next chunk |

The check line is the check's own output, such as `1 passed`, and `1 passed, a1b2c3d` after a
behavior commit.

On `approve`, apply the shown file yourself with
`patch <target> <scratchpad>/chunk-<N>.diff`. Do the apply yourself, with no chunk writer or other worker; the
diff already is the change, and a worker would only re-type it. Pair mode is an explicit exception
to a host contract that sends edits to a coding seat.

Apply a chunk only after `approve`, because the user owns what lands in the tree. Propose one chunk per turn. Exactly one chunk
stands in front of the user at a time, however many agents or panes are working; the others wait in
the task file.

## Commit per behavior

The `approve` of a behavior's last chunk is the commit order. Earlier chunks of the behavior stay
uncommitted in the working tree, so one behavior is one commit. The agent writes the message: a subject of one line in the
imperative, under 60 characters, that names the file or unit and the change; a body is optional
and goes in only when the chunk cut a corner, left a risk open on purpose (name the risk and the
reason), or rejected an option, in two sentences at most.
The approve already orders the commit, so ask neither "yes to commit" nor for a commit message.

## Behavior done

When every chunk of the current behavior is applied and its check passes, show, in this order:

1. one normal example, with its input and its result;
2. one failure example;
3. the test command and its result.

Then propose the first chunk of the next behavior. No commit question; the behavior commits
are the record. After the last behavior, go to Verify below. Inside an `implement` run, print the
implement workflow's `Next:` line for the review step and stop; do not start the review. There is
no cleanup gate, no readability review, and no extra tooling to set up or tear down.

## Verify, review, ship

After the last behavior of a standalone run:

1. Run each acceptance criterion on the real build through the user entry point. Show the revision
   (short hash), the action, and the observed output or screenshot path. When no tool can drive the
   product, say so and name the nearest check.
2. Ask for one fresh review seat on `Base..HEAD`, with the question tool that the agent-host
   contract names, one round, by the small route's review rule in
   `<kit root>/skills/implement/references/small.md`, steps 4-5. Each fix is an approved chunk. A
   second `REQUEST CHANGES` goes to the user. When the session cannot start a seat, say
   `needs review seat: <base>..<head>` and stop there.
3. The user ships. `Status: active` stays until the user says so.

When Verify or review shows a wrong intent, go back to Align and amend the A-line. When the intent
is right and the code is wrong, it is a fix chunk.

## Guards

- Update the task file after every approved chunk.
- Keep replies to the chunk itself. No progress essays and no restated plan. Show the list or the chunk itself, not a file path
  that stands in for it.
