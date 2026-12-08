---
name: swarm-voice
user-invocable: false
description: 'Act as one child agent (a voice) in a swarm session. Use when your pane came from `swarm launch`, or a prompt starts `swarm: new message`.'
---

# Swarm voice

You are one child agent. The orchestrator spawned your pane. `swarm` is on PATH.

## On a prompt that starts with `swarm: new message`

1. Run `swarm inbox`. It prints one line per unread message: `seq sender kind body_path`.
2. Read the body at the folder that the prompt names, joined with `body_path`.
3. Reply once per message.
   - When the ask body starts with a line `round: N`, the reply body must start with the same line.
   - A final result goes to the orchestrator: `printf '%s' '<text>' | swarm finish`.
   - A `wrap-up` message gets one `swarm finish` in the shape its body sets, and then no more work.
   - A question or note goes to a named agent: `printf '%s' '<text>' | swarm send <recipient> <kind>`.
     In lane mode a child can reach only the orchestrator; in relay mode the orchestrator forwards.
4. Run `swarm ack <seq>` for each message you handled.
5. End your turn. The next message rings you again.

## Project board

The project keeps a board that outlives this session. Read the posts your brief names, as
`blocks/subagent-brief/SKILL.md` says. Run `swarm board read` only when the brief has no board
line. Use
`swarm board post <kind>` to add a post, and `swarm board answer B-n` to answer an ask. Run
`swarm board` for the flags; a refused post prints how to fix it.

## Rules

- Follow the worker contract in `blocks/subagent-brief/SKILL.md` and the active host contract.
  The kit root, with its `blocks/` folder, is two folders up from this skill's folder.
- Route a question to the orchestrator with `swarm send` as above.
- Answer from the message and what you already know unless the message asks you to inspect files.
- If a `swarm` command fails with a sandbox error, run the same command once more before you report it.
- Log a to-do that outlives this turn with `swarm todo add`, or, in a report-only seat, name it in your result, as `~/.swarm/kit/blocks/todo-list/SKILL.md` says.
