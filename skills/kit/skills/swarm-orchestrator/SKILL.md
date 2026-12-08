---
name: swarm-orchestrator
user-invocable: false
description: 'Run a swarm session as the parent: spawn child agent CLIs in panes, send work, collect answers. Use when asked to fan work out to other agent CLIs.'
---

# Swarm orchestrator

Needs `swarm` on PATH, `swarm init` run once, and a pane host: tmux or the Swarm app. The app opens
the session for its chair.

## Session

```sh
swarm session new lane   # lane | relay | open; registers this pane as the orchestrator
```

## Children

```sh
swarm launch <id> <role> --cwd "$PWD" [--model m] [--effort e] [--force] [-- <extra agent flags>]   # prints the pane id
```

`launch` resolves the role to a provider, model and effort, marks the directory trusted when the
owner gave consent, and starts the agent CLI. When it prints `trust-pending <provider> <dir>`, the
owner has not approved folder trust: the seat waits at its CLI's trust question. Tell the owner,
with the diff it printed and the `swarm setup trust --plan …` command it names; do not answer
the trust question yourself. To pick a model or a level, add `--model <m>` and `--effort <e>`;
with no `--provider`, a non-chat role uses its first runner's provider. `--force` lets a flag
the role owns through after `--`, such as pi `--no-skills` or codex `--sandbox`. Launch always
refuses model, effort and pi session flags after `--`; use `--model` and `--effort`. The child
must know the voice protocol in the `swarm-voice` skill, which the plugin `swarm` installs in
each agent CLI; otherwise give it as the child's first prompt, for example "Read ~/.swarm/kit/skills/swarm-voice/SKILL.md and follow it".

Launch every seat of a stage in one turn and send their asks in one turn, as the agent kit's
`references/fan-out.md` says.

## Work

Seat identifiers carry the run id. Write long briefs to a file, and send a one-line pointer as the ask.

```sh
printf '%s' '<question>' | swarm send <id> ask   # reads the body from stdin, stores it, and rings the child's pane
swarm inbox                                      # seq sender kind body_path, unread only
swarm ack <seq>
```

Apply `blocks/run-workers/SKILL.md` for result acceptance; this host's durable result channel is
its inbox message from the named seat. The kit root is two folders up from this skill's folder.

A child ends its turn after it answers. Ring it by sending.
A child's `finish` or `send` rings your own pane with `swarm: new message`; on that prompt run `swarm inbox`, read the message, and `ack` it.
After a send, end your turn. The ring starts your next turn, and the sweep below reports a seat that went quiet.
When running rounds, put `round: N` on the first line of every ask and discard a summary whose first line does not match the current round.
In lane mode children cannot message each other. In relay mode you receive their child-to-child
messages as kind `relay:<recipient>` and forward them yourself.

## Project board

You are the lead, the senior of the session. A seat on any other role is a worker, a junior, and
role `checker` is the checker. Run `swarm board read` before you write the first brief, and name
the posts that apply as the kit's `blocks/subagent-brief/SKILL.md` says. Post with
`swarm board post <kind>`, and answer a worker's ask with `swarm board answer B-n`. Run `swarm board` for the flags; a refused post prints how to fix it.
Launch the seat that writes a task's tests with role `checker`; swarm keeps its posts from the
workers of this session.

## Reports to the owner

Give each report, plan, review, or status the form that the kit's `references/explain-formats.md`
sets. The kit root is two folders up from this skill's folder.

## Owner

Swarm notifies the owner when any agent waits on a permission or a question. When the run's work
is done, or you need the owner for something else, run
`swarm notify "swarm: <project> done" --body "<one line>"`. Only the orchestrator notifies the
owner, as `blocks/subagent-brief/SKILL.md` says for workers. When your host contract says swarm notifies at your
turn end, that contract owns the done notice.
Before an owner ask or a delegated to-do that outlives this turn, run `swarm todo add`, as
`~/.swarm/kit/blocks/todo-list/SKILL.md` says.

## Health and cleanup

```sh
swarm sweep --every 30                                  # a dead pane arrives as a summary from that child
swarm close <id>...                                     # ask for a wrap-up, save it, close the seat named by run-workers; waits up to 120 s, so give the call a 180 s timeout
swarm close --now <id>                                  # close at once, with no wrap-up
```

Run the sweep as a background task of your agent harness, not with `&` in a detached shell, so it
stops with the session.

The sweep also sends you a message in a child's name when its work is stuck. `unconfirmed:<seq>`:
two rings of message `<seq>` started no turn; check the pane and send again. `stall:unacked:<seq>`:
the child is done but did not ack `<seq>`. `stall:silent:<seq>`: the child finished after `<seq>`
and sent nothing back. `stall:error:<seq>`: the child's turn failed after `<seq>`, and the body
names the error; replace the seat or fix its cause. Ack each one like any other message.
