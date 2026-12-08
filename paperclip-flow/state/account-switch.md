# Flow state: the account switch

Part of the Flow state contract. [`boundary.md`](boundary.md) owns the agent boundary, the
logins and the `no_account` refusals at the start; this file owns how a claude or codex run moves
to another account during the run (Phase 1b). It adds no state file and no field.

For `claude` and `codex`, the command's stdout goes through
flow-wrap: a thread copies every byte to flow-wrap's stdout unchanged, also when that write
fails, and reads each line of at most 1 MiB. Only the CLI's own top-level stdout events count,
never model text, a transcript or stderr, so a forged limit makes the run try each account at
most once: claude's `rate_limit_event` with `rate_limit_info.status` `rejected` (its reset is
`resetsAt`), and codex's `error` or `turn.failed` event with the text "hit your usage limit"
(no reset; codex names only a local time). When an attempt exits non-zero and its stdout had
such an event, flow-wrap stops the attempt's box, waits at most 2 s for the reader, and picks the
next account with `--skip` for each account tried; the new login must last until the command's
deadline plus 300 s, measured from now. Each account is tried at most once, and a pick that names
a tried account ends the loop, so an older `swarm` that ignores `--skip` cannot loop; one that
does not know it fails the pick. The next attempt starts as the bundle step does (it is recorded
as the run's group, and a run that the owner stopped starts none), in the same run home, with
the same environment and the same deadline, and logs `flow-wrap: account <a> hit its usage
limit; continuing on account <b>`:

- claude: CMD with `--continue` at the end and the new `CLAUDE_CODE_OAUTH_TOKEN`; claude 2.1.333
  continues the chat on another account, also after a limit on the first call.
- codex: CMD with `resume <THREAD_ID>` before its last word, the prompt
  (`codex exec [flags] resume <THREAD_ID> PROMPT`); the thread is the UUID of the first
  attempt's `thread.started` event on stdout. codex 0.169's `resume --last` lists only the
  current ChatGPT account's threads, so it is not used. With no thread, the next attempt runs CMD
  unchanged. The new login copy is written only after the box has stopped, and never through a
  link: flow-wrap opens the run folder, `home` and `.codex` with `O_NOFOLLOW`, removes
  `auth.json` and makes a new one with `O_EXCL | O_NOFOLLOW` (the agent could make `.codex` a
  link to its work folder, whose files the push sends); a run whose `.codex` is not a folder
  settles `blocked`. A resumed attempt that exits non-zero with no limit and no `thread.started`
  of that thread parks as `no_account`: codex with `cli_resume_account_check` refuses a thread
  that another ChatGPT account made, and prints that refusal only on stderr.
- With no account left, the run settles `blocked` with Needs-you kind `no_account`, and the
  cause names each tried account and why, and the first reset, for example `every claude account
  is spent or its login ends too soon: sid (limit, resets in 1 h 48 min), work (login ends before
  the time limit); first reset in 1 h 48 min`, or `reset time unknown`. A pick or login read that
  fails parks the same way. The run home is removed, as for every settled run; Start again
  starts the task fresh. pi keeps its single login and has no switch.
