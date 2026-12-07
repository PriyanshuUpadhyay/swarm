---
status: accepted
date: 2026-12-07
deciders: [user]
amends: ["0045", "0067", "0068", "0084", "0085", "0126"]
related: ["0131"]
informed-by:
  - 'ADR 0131 quotes the owner: "We don''t have to support any other adapter."'
  - 'owner: keep plain tmux so a chair can still run in the owner''s own tmux server'
---

# 0178. Swarm keeps PTY and tmux as its pane hosts

## Decision

Swarm no longer detects or starts panes in Herdr, Superset, or Rex. The Swarm app uses the
headless PTY host by default, or its own `tmux-swarm` server when the owner selects tmux and it is
available. The `tmux` adapter still uses the owner's tmux server. The old `swarm pty --host` mode
from ADR 0126 is gone. `swarm pty host` and the tmux terminal shim stay.

Stored sessions still keep their adapter names. Sessions on a removed adapter have no live panes,
so their agent listings show them as ended. The app can still import a readable transcript. These
changes amend ADRs 0084 and 0085 where they name other adapters and preserve the import of old logs.

ADR 0067 no longer applies to host selection. The notice rules in ADRs 0045 and 0068 no longer refer
to Herdr or Rex panes. Plain tmux still supports pane focus.

The `.herdr/workers` directory name stays for Claude workers. It is a transcript location, not a
terminal integration. Keeping the path lets existing Claude worker transcripts stay where Claude
expects them.
