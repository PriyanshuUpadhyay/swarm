# Flow state: the account switch

Part of the Flow state contract. [`boundary.md`](boundary.md) owns the agent boundary, the
logins and the `no_account` refusals at the start; this file owns how a claude or codex run moves
to another account during the run (Phase 1b). It adds no state file and no field.

For `claude` and `codex`, the command's stdout, and codex's stderr, go through flow-wrap. Before
the command starts, flow-wrap starts two threads for each: a reader reads each line of at most
1 MiB, and a writer copies every byte unchanged to flow-wrap's own stdout or stderr. The reader
reads a line for the events below before its bytes wait for the writer, so a consumer that is
slow cannot hide a limit. flow-wrap holds at most 1 MiB (`MAX_HELD` in `wrap/output.rs`) that
the consumer has not taken, with the bytes that the writer is writing; a read that would hold more
waits, so a consumer that stops reading blocks the CLI on its full pipe, as an inherited stdout
did before the switch. A failed write drops its bytes, so a
consumer that has gone never blocks the CLI. When a thread cannot start, the run keeps
flow-wrap's own stdout or stderr: with no stdout reader, a usage limit ends the run. At the end
of the run, also of one whose command did not start, the readers stop waiting as after a box stop
(below), and flow-wrap waits at most 10 s for the consumer to take what is held.

Only the CLI's own top-level stdout events count, never model text, a transcript or stderr, so a
forged limit makes the run try each account at most once: claude's `rate_limit_event` with
`rate_limit_info.status` `rejected` (its reset is `resetsAt`), and codex's `error` or `turn.failed`
event with the text "hit your usage limit" (no reset; codex names only a local time). When an
attempt exits non-zero and its stdout had such an event, flow-wrap stops the attempt's box, and the
reader then reads what the pipe still holds without waiting for the writer, so it reaches the end
within 2 s and a limit event at the end is still read. It still holds at most 1 MiB: the first
read that would hold more is dropped with the rest of the attempt's output, so the consumer gets
the output up to that cut and nothing after it. The readers never write to flow-wrap's own
streams; at the end of the run flow-wrap says in one line on its stderr how many bytes were
dropped, unless codex's stderr copy still holds output there. When a reader, of
the stdout or of codex's stderr, has not reached the end 2 s later, or a read of the pipe failed,
the run settles `failed` with no switch, so no reader of an old pipe feeds the next attempt. Each
account is tried at most once, and a pick that names a tried account ends the loop, so an older
`swarm` that ignores `--skip` cannot loop; one that does not know it fails the pick.

The pick is `swarm accounts pick --provider <agent> --json` with `--skip=<name>` for each account
tried, bounded at 20 s: swarm loads the accounts within 2 s and may refresh their usage for 15 s.
The next attempt needs time: before the pick, at least 50 s (the pick and 30 s) must be left of the
command's time limit, and after it 30 s; with less, the run settles `blocked` as at its time limit,
with the cause `account <a> hit its usage limit with <n> s of the time limit left, too little to
start on another account`. A stop signal or a stopped Flow that comes during the pick ends the pick
and the Keychain read at once, and wins over their answer. Limit: the stop checks in the pick, in
the Keychain read and before each pass only make the stop end the pick sooner; the stop check
after the pick keeps the outcome right, and the test case `stop-in-pick` guards it. A test that
the stop comes sooner needs a timed run, which ADR 0178 bars, so no test guards those three. A picked account whose login cannot be
read or used (no Keychain item, no token or expiry, a missing or unreadable codex login file), or
whose token does not last until the command's deadline plus 300 s, is passed over like a spent one,
and the pick runs again. The next attempt starts as the bundle step does (it is recorded as the
run's group, and a run that the owner stopped starts none), in the same run home, with the same
environment and the same deadline, and logs `flow-wrap: account <a> hit its usage limit; continuing
on account <b>`:

- claude: CMD with `--continue` at the end and the new `CLAUDE_CODE_OAUTH_TOKEN`; claude 2.1.333
  continues the chat on another account, also after a limit on the first call.
- codex: CMD with `resume <THREAD_ID>` before its last word, the prompt
  (`codex exec [flags] resume <THREAD_ID> PROMPT`); the thread is the UUID of the first
  attempt's `thread.started` event on stdout. codex 0.169's `resume --last` lists only the
  current ChatGPT account's threads, so it is not used. With no thread, the next attempt runs CMD
  unchanged. The new login copy is written only after the box has stopped, and never through a
  link: flow-wrap opens the run folder's `home` (the agent may not change the run folder) and
  `.codex` with `O_NOFOLLOW`, removes
  `auth.json` and makes a new one with `O_EXCL | O_NOFOLLOW` (the agent could make `.codex` a
  link to its work folder, whose files the push sends); only the read-only right then goes on by
  path, which is safe because no process of the box runs. A run whose `.codex` is not a folder
  settles `blocked`.
- A resumed codex attempt that exits non-zero with no limit and no `thread.started` of its
  thread parks as `no_account` only when its stderr holds codex's refusal "created with a
  different ChatGPT account" (`cli_resume_account_check`); otherwise it settles `failed`. The
  agent could print that line itself, so it only names the run: it can make a failed run
  `no_account`, and it never starts another attempt.
- With no account left, the run settles `blocked` with Needs-you kind `no_account`, and the
  cause names each tried account and why, and, when one hit its limit, the first reset, for
  example `no claude account is left: sid (limit, resets in 1 h 48 min), work (login ends before
  the time limit), spare (account login has no token); first reset in 1 h 48 min`, or `reset
  time unknown` when no spent account named one. A pick that fails parks the same way, with the
  cause `account <a> hit its usage limit; <agent> account pick failed`. The run home is removed,
  as for every settled run; Start again starts the task fresh. pi keeps its single login and has
  no switch.
