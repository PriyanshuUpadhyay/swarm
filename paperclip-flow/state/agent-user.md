# Flow state: the agent user

Part of the Flow state contract. [`boundary.md`](boundary.md) owns the agent boundary and the run
folder; this file owns the separate user that runs each boxed step (Phase 1c).

Any process can read the environment that another process of
its own user started with (`KERN_PROCARGS2`); Seatbelt does not check that read. So every boxed
step, the agent's command and the bundle step, runs as the hidden user `_flowagent`: its own
group, no password, shell `/usr/bin/false`, home `/var/empty`, not in `admin` or `staff`. It
cannot read the start environment, the 0600 files, the home folder (mode 750, group `staff`) or
the Keychain of the owner, nor signal the owner's processes. The owner makes it once with
`sudo paperclip-flow/scripts/agent-user.sh install`, which also writes the one sudoers rule
`/etc/sudoers.d/swarm-flow`; `agent-user.sh check` reads both back, and `remove` undoes them.

- **The rule.** The owner may run only `flow-wrap --as-agent exec`, `--as-agent sweep RUN` and
  `--as-agent remove RUN` of the installed flow-wrap (`~/.swarm/flow-bin/bin/flow-wrap`) as
  `_flowagent`, with no password, and descriptor 3 stays open (`closefrom=4`). A dev build
  elsewhere cannot use it. `paperclip-flow/src/agent_user.rs` owns the three commands.
- **Nothing secret in sudo's start.** sudo resets the environment and logs its command line. So
  flow-wrap starts sudo with no environment and argv `... --as-agent exec`, and writes the
  command's working folder, argv and environment, with the claude token, on the gate at
  descriptor 3. The agent side reads them, refuses unless argv starts with
  `/usr/bin/sandbox-exec`, waits for the gate to open, and then runs it with exactly that
  environment. So every process of the agent user is in the box, and a token is only in the
  boxed command's own start record. The Keychain read and the token stay on the owner's side.
- **The agent side checks who it is.** Before each op it refuses (exit 125) unless its user is
  `_flowagent`, not root, not the sudo caller (`SUDO_UID`), and not in `admin`. `sweep` and
  `remove` refuse a run folder that is not a plain absolute path in a `homes` folder with a box
  marker.
- **Each run start proves it.** The profile probe starts through the same path, so a missing
  user, rule or gate refuses the start with kind `no_boundary` and the cause "agent user is not
  set up; run agent-user.sh install", and starts nothing. `flow-wrap --state-dir DIR
  --check-agent-user` runs the same probe in a scratch run folder and prints `agent user: ok`.
- **Folder rights by ACL.** The owner cannot give a file to another user, so flow-wrap adds ACL
  entries (`chmod +a`): `search` on the run folder; on `home`, `tmp` and `work` (made empty
  before the clone into it) full rights that the folder's entries inherit, but not `delete` on
  the folder itself, so the agent cannot rename them; read-only on the codex or pi login copy.
  The box marker, `out.bundle`, `bundle.err` and `publish/` keep owner-only modes. The owner
  made the copy, so flow-wrap writes `[safe] directory` for it into the run home's
  `.gitconfig`, which the agent's git and the bundle step read through `HOME`. `agent-user.sh`
  gives `search` on `~`, `~/.swarm`, `~/.swarm/flow`, `~/.swarm/flow/homes` and pi's `~/.pi`,
  `~/.pi/agent`; it takes the rights of "others" from `~/.paperclip` and their read right from
  `~/.swarm/swarm.db` (owner decision D3 B), because with `search` on `~` the agent user could
  open any file there that others may read when it knows the path. Seatbelt still blocks those
  reads; the modes are a second guard.
- **Stops go through the agent user.** The owner cannot signal a process of `_flowagent`, so
  flow-wrap stops a boxed step with a TERM to sudo, its own child, which relays it to the
  command; after 5 s `--as-agent sweep` kills what is left of the box. The kill switch and
  flow-watchdog run the sweep first and count the run stopped when its group is then empty, else
  they stop the group as before. The push stays an owner process with its group stop. The owner
  reads the group, start time and user of sudo and `_flowagent` processes from the short record
  and `sysctl kern.proc.pid`, as `ps` does.
- **Tests run as one user.** The cargo feature `same-user-agent` runs the same agent side as the
  owner, with no sudo, no identity check and no ACL. Only `scripts/dev.sh` turns it on;
  `launchd.sh install` never does.

**Known limit: runs of the agent user.** Runs share `_flowagent`, so one agent can still read
another run's `PAPERCLIP_API_KEY` and `CLAUDE_CODE_OAUTH_TOKEN` (owner decision m11, item 4).
Any owner process may use the rule. flow-wrap still starts itself again with only the names that
it or the agent reads (`FLOW_WRAP_OWN_ENV` marks the restart and names the pipe that holds the
publish names), so Paperclip's own secrets leave flow-wrap's start environment.
