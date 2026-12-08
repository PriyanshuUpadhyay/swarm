# Flow state: the agent user

Part of the Flow state contract. [`boundary.md`](boundary.md) owns the agent boundary and the run
folder; this file owns the separate user that runs each boxed step (Phase 1c).

Any process can read the environment that another process of
its own user started with (`KERN_PROCARGS2`); Seatbelt does not check that read. So every boxed
step, the agent's command and the bundle step, runs as the hidden user `_flowagent`: its own
group, no password, shell `/usr/bin/false`, home `/var/db/flowagent` (an empty folder of root;
not `/var/empty`, because macOS then makes every user preference volatile and codex fails to
start with "Failed to synchronize managed preferences"), not in `admin` or `staff`. It
cannot read the start environment, the 0600 files, the home folder (mode 750, group `staff`) or
the Keychain of the owner, nor signal the owner's processes. The owner makes it once with
`sudo paperclip-flow/scripts/agent-user.sh install`, which also writes the one sudoers rule
`/etc/sudoers.d/swarm-flow`; `agent-user.sh check` reads both back, and `remove` undoes them.
The script and flow-wrap state the same facts (the user, `--as-agent`, the op names, the gate
descriptor, the `admin` group's ID and the install path); `check` compares its own with
`flow-wrap --print-agent-user-facts`, so the two cannot drift apart unseen.

- **The rule.** The owner may run only `flow-wrap --as-agent exec`, `--as-agent sweep RUN` and
  `--as-agent remove RUN` of the installed flow-wrap (`~/.swarm/flow-bin/bin/flow-wrap`) as
  `_flowagent`, with no password, and descriptor 3 stays open (`closefrom=4`). A dev build
  elsewhere cannot use it. `paperclip-flow/src/agent_user.rs` owns the three commands. The
  agent side exits 125 when it refuses, and 124 when its sweep or removal fails.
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
  marker; it reads `.` and `..` parts from the path's text, before any normalizing.
- **Each run start proves it.** The profile probe starts through the same path, so a missing
  user, rule or gate refuses the start with kind `no_boundary` and the cause "agent user is not
  set up; run agent-user.sh install", and starts nothing. `flow-wrap --state-dir DIR
  --check-agent-user` runs the same probe in a scratch run folder and prints `agent user: ok`;
  the setup panel's `agent_user` row reads it ([`page-api.md`](page-api.md)). `flow-wrap
  --state-dir DIR --probe` starts the same way with three checks of what the profile blocks,
  for the `box` row. When sudo or the agent side refuses the start of either check, no box ran,
  so the owner removes the scratch folder at once.
- **Folder rights by ACL.** The owner cannot give a file to another user, so flow-wrap adds ACL
  entries (`chmod +a`): `search` on the run folder; on `home`, `tmp` and `work` (made empty
  before the clone into it) full rights that the folder's entries inherit, but not `delete` on
  the folder itself, so the agent cannot rename them; read-only on the codex or pi login copy.
  The box marker, `out.bundle`, `bundle.err` and `publish/` keep owner-only modes. The owner
  made the copy, so flow-wrap writes `[safe] directory` for it into the run home's
  `.gitconfig`, which the agent's git and the bundle step read through `HOME`. `agent-user.sh`
  gives `search` on `~`, `~/.swarm`, `~/.swarm/flow`, `~/.swarm/flow/homes` and pi's `~/.pi`,
  `~/.pi/agent`, and `list` and `search` on each folder of pi's `~/.pi/agent/install` by an entry
  that a new folder there inherits, because pi's installer makes each release folder 0700;
  `remove` takes the entry, also an inherited one, from each folder there. With `search` on `~`
  the agent user could open any file there that others may
  read when it knows the path, so install takes every right of "others" from `~/.paperclip` and
  `~/.swarm/swarm.db` (owner decision D3 B) and, with the same intent, from `swarm.db-wal`,
  `swarm.db-shm`, the `swarm.db.pre-*-rollback*` copies, `~/.swarm/runs`, `~/.swarm/reports`
  and each entry of `~/.pi/agent` but `bin` and `install`, which the agent's pi runs from.
  It records each old mode in `~/.swarm/flow/agent-user-modes` before its first change, also for
  a place that appeared after an earlier install, and `remove` restores only those. Seatbelt
  still blocks those reads; the modes are a second guard. A place that install would close but
  that another user owns and others may use (a right of "others", or an ACL entry for
  everyone), such as a world-readable `swarm.db-wal` that a root process made, cannot be closed
  as the owner: `check` prints a failing row for it, and install names it at the end with
  `sudo chown <owner> <path>` and exits 1. Such a place that others may not use, such as a root
  0600 file, passes.
- **Root changes no owner file.** Every `chmod` and `chmod +a` in the owner home runs as the
  owner, with `chmod -h`. `chmod -h` guards only the last part of a path, so install refuses a
  link at `~/.swarm`, `~/.swarm/flow`, `~/.pi`, `~/.pi/agent`, `~/.pi/agent/install`, a fixed
  place or the modes file
  before it changes anything, and skips a listed entry that is a link; `remove` restores no
  mode and drops no search entry through a link in any part of the path, and prints one line
  for each such skip. A mode that `remove` cannot restore, or a recorded place that is a link
  now, is named; it goes on with the rest, deletes the rule and the user, keeps the modes file
  for that place, and exits 1. The owner may write the
  modes file, so `remove` restores a line only when its mode is plain and its path has the form
  of a place that install closes; with the owner's rights, a changed line can change no file of
  another user.
- **Stops go through the agent user.** The owner cannot signal a process of `_flowagent`, so
  flow-wrap stops a boxed step with a TERM to sudo, its own child, which relays it to the
  command; after 5 s `--as-agent sweep` kills what is left of the box. The kill switch and
  flow-watchdog run the sweep first and count the run stopped when its group is then empty, else
  they stop the group as before. The push stays an owner process with its group stop. The owner
  reads the group, start time and user of sudo and `_flowagent` processes from the short record
  and `sysctl kern.proc.pid`, as `ps` does. The kill switch holds a run's lock for the sweep and
  the group stop, so a run's lock waits 30 s, longer than both.
- **Removal after a sweep, in two passes, with an owner fallback.** flow-wrap and flow-watchdog
  remove a run folder with a sweep, the agent pass and then the owner pass
  (`agent_user::remove_run_folder`). The box marker records who the box runs as: the agent
  user, or the owner (a `same-user-agent` build, or the scratch folder of an owner push). When
  sudo or the agent side does not take the sweep or the agent pass, the owner stands in only
  for a folder with no box marker, or whose marker records a box of the owner, or whose marker
  records nothing (made before Phase 1c) and that grants the agent user no `search`: it stops
  the box and removes the folder as the owner. Else the owner cannot see the agent user's
  processes, also one that wrote no file, so the folder and its box marker stay. They stay too
  when the sweep ran and failed, or ran past its limit, so a later sweep can still find the box. flow-watchdog writes
  one line that names the cause (sudo, the agent side's refusal with its exit, or the limit) and
  `agent-user.sh check`, tries again at each tick, and after 20 tries writes one Needs-you entry
  `run_folder_kept` and tries once an hour until sudo works. It gives up until a restart only
  when a sweep or a removal ran and failed.
  `agent-user.sh remove` refuses while a flow-wrap runs. It first lets the agent side sweep and
  empty each run folder that the owner may not remove alone, and then writes `box-user owner`
  into its marker, so flow-watchdog removes the rest as the owner. When one cannot be emptied,
  it names it and stops before it changes anything else, so a later remove can finish.
- **Tests run as one user.** The cargo feature `same-user-agent` runs the same agent side as the
  owner, with no sudo, no identity check and no ACL. Only `scripts/dev.sh` and the CI job
  `flow-tests` turn it on; `launchd.sh install` never does.

**Known limit: other readable files in the owner home.** Install closes only the places above.
Any other file or folder under `~` that others may read, and every folder on its path that others
may search, stays open to the agent user by name, such as a world-readable dotfile or a link in
`~/.pi/agent` to a file elsewhere in `~`. Seatbelt is the first guard for those reads.

**Known limit: runs of the agent user.** Runs share `_flowagent`, so one agent can still read
another run's `PAPERCLIP_API_KEY` and `CLAUDE_CODE_OAUTH_TOKEN` (owner decision m11, item 4).
Any owner process may use the rule. flow-wrap still starts itself again with only the names that
it or the agent reads (`FLOW_WRAP_OWN_ENV` marks the restart and names the pipe that holds the
publish names), so Paperclip's own secrets leave flow-wrap's start environment.
