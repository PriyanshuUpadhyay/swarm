# Flow state: the agent boundary

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table; [`runs.md`](runs.md) owns the run file and admission.

After the tree check, CMD starts only through
`/usr/bin/sandbox-exec -p <profile>`, with the agent profile: `paperclip-flow/sandbox/base.sb`
and then `paperclip-flow/sandbox/agent.sb`. The profiles are built into flow-wrap and passed as
text, so the binary and the profiles cannot differ. The agent profile denies by default. It allows reads of the system and the agent CLIs' install folders,
of Homebrew only its tool parts (`bin`, `sbin`, `lib`, `libexec`, `opt`, `Cellar`, `Caskroom`,
`share`, `include`, `Frameworks`; not `var` or `etc`, which hold the data and settings of the
owner's local services, so a Homebrew `openssl` or `curl` in the box cannot read its CA file in
`etc`), and of uv only `python` and `tools` (not `credentials`),
reads and writes of the work folder and the run folder only (but not of the run's home folder
itself, so the agent cannot remove, rename or replace it), HTTPS to any host but no loopback
address (`127.0.0.1` and `::1`), and the port of `agent_api_url`. So a local service on port 443
is as closed as one on any other local port. It denies Paperclip's own port, the owner's `Library/Keychains`, Apple Events,
setuid programs, and every other path and local port. It allows a named list of system facts
(`sysctl`), not all of them. Of the terminal devices it allows `/dev/tty`, `/dev/ptmx` and only
the terminals that the agent makes itself; no other terminal of the owner can be opened.

The agent never gets Paperclip's work folder, the trusted clone (owner decision m13). Before it
takes a lock, flow-wrap makes `homes/<run_id>` (a folder that exists already refuses the start),
holds it with a lock on the folder until it has removed it, and copies the trusted clone into
`homes/<run_id>/work` with `git clone --no-local --no-hardlinks`, then copies up to 20 most
recently updated `refs/flow/*` (ordered by trusted-clone loose ref file mtime; `fixed_config` sets
`gc.auto=0` and `maintenance.auto=false` so Flow refs stay loose, and any packed/unreadable ref
logs a warning and falls back to name order; bounded by a 15 s wall-clock cap without a separate
bundle-size cap) into `refs/remotes/flow/*` of the copy (best-effort, via `git fetch` with no tags
and no submodules, retrying surviving refs individually if a batch fetch hits a deleted ref; a
failure logs a warning and still starts the run) so later runs can inspect or build on earlier Flow
branches offline; the copy's HEAD is the run's
base. It starts the agent there, in a new session with no controlling terminal, so the agent
cannot open the owner's terminal through `/dev/tty`; the agent profile's work folder is that copy.
A `PAPERCLIP_WORKSPACE_*` path in the trusted clone names the same place in the copy.

When the command exits 0, flow-wrap stops every process of the box, also one that the agent
moved to its own session (`setsid`), which left the command's group but not the box. `homes/<run_id>/box-marker` is a small file that
flow-wrap makes with the run folder, outside every folder that the agent may change, and that
records who the box runs as ([`agent-user.md`](agent-user.md)); only this
run's agent profile may read it, and that profile may not read the run folder itself. So a
process is in the box when its sandbox may read the marker but not the run folder, whatever the
agent did to its home. flow-wrap finds them with `proc_listallpids` and the private
`sandbox_check` call of macOS, kills them, and lists again until none is left (at most 5 s; else
the run settles `blocked`). The sweep runs as the agent user (`flow-wrap --as-agent sweep`,
[`agent-user.md`](agent-user.md)), and only processes of that user are candidates, by the short process record
that every user may read; one whose sandbox check fails is not killed but keeps the sweep from
success. The sweep runs again
after the bundle step; the take and the push run outside the box, so no process of the box is
alive while git outside the box takes the agent's work or the push holds the login. A stop
signal is checked again right before the push starts. The sweep also runs when the run
settles, also after a failed or stopped command and after a group stop that failed.
flow-watchdog does the same before it removes a run folder. After the first sweep, flow-wrap
runs the bundle step in the agent profile, in its own session, with only `PATH`, `HOME`,
`TMPDIR`, `LANG` and the run's git identity (see Environment), so no agent secret such as
`CLAUDE_CODE_OAUTH_TOKEN` or `PAPERCLIP_API_KEY` is in its start environment: `git add -A`, a
commit of what the agent left uncommitted with that identity as author and committer, and
`git bundle create` of HEAD without the base into
`homes/<run_id>/out.bundle`. With nothing new against the base, the run settles `done` with
`nothing to publish`; a bundle step that fails, also a git that cannot list the new commits,
settles `blocked` with the end of git's error, its control characters removed. The bundle, the
fetch and the push have their own time limit of 300 s after the agent's limit; a fetched ref
stays in the trusted clone when the push hits it.
Out of the box, flow-wrap fetches the bundle, only when it is a regular file, no link, that
starts with a git bundle header, into `refs/flow/<run_id>` of the trusted clone with every
object checked (`fetch.fsckObjects`) and no submodule fetched (`--no-recurse-submodules`); an
object that fails the check stops the run. No git
outside the box runs in the agent's copy after the agent started, so no config, hook, filter,
nested repo or broken `.git/HEAD` that the agent leaves there reaches git with the owner's login.

Each git outside the box gets a fixed config in its environment: no owner or system config
(`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`), `core.hooksPath=/dev/null`,
`core.fsmonitor=false`, and no prompt. The fetch and the push also check every object; the
copy does not, as its objects come from the trusted clone. The agent profile still denies writes
to the copy's `.git` itself, `.git/config`, `.git/config.worktree`, `.git/commondir`,
`.git/hooks`, `.git/info`, the same names under `.git/modules`, and any `.git` below the copy
other than its own (in any letter case). They guard nothing outside the box: the bundle step's
git also reads the run home's git config, which the agent writes, and it runs in the box.

The publish step, one fixed push outside the box, is in [`push.md`](push.md).

Each step records its process group in the run file before it runs: the command, the bundle
step and the push, so Stop and flow-watchdog reach the step that runs. flow-wrap checks for
SIGTERM and SIGINT between the steps and starts no step after one.

**The agent user (Phase 1c).** Every boxed step, the agent's command and the bundle step, runs
as the hidden user `_flowagent`, so the agent cannot read the start environment
(`KERN_PROCARGS2`), the 0600 files or the Keychain of the owner. [`agent-user.md`](agent-user.md)
owns the user, its sudoers rule, the folder rights, the stops through it, and its known limit.

- **Run folder.** flow-wrap makes `homes/<run_id>/home` and `homes/<run_id>/tmp` (mode 0700) and
  sets the child's `HOME`, `TMPDIR` and `CLAUDE_CODE_TMPDIR` to them, and `PAPERCLIP_API_URL` to
  `agent_api_url`. It removes `homes/<run_id>` when the run settles, and also when it refuses a
  start after it made the folder, so the state folder does not grow with each run. The removal
  has two passes: the owner cannot empty a folder that the agent user made, so `--as-agent
  remove` first empties `home`, `tmp` and `work`, and then the owner removes the rest; each pass
  leaves an entry of the other user to the unlink, which the folder's rights allow. It first clears
  each entry's file flags and ACL and gives it owner rights, because the agent may have made one
  user-immutable, undeletable (`chmod +a`) or unreadable, and logs a removal that fails. A file
  with more than one hard link is only unlinked, as it may share its inode with an owner file;
  only the agent pass clears such a file, and only one that the agent user owns. The
  push's scratch folder is the owner's alone, so it gets no agent rights and no agent pass. A process
  that the agent left behind may swap a folder for a link meanwhile, so the removal works on open
  folders and never follows a link. The agent sets the depth of the tree, so the removal holds one
  open folder at a time, and checks that each parent it goes back up to is the folder it came from. The profile still allows `chflags`, because Python's `shutil.copy2` fails
  without it. flow-wrap handles SIGTERM and SIGINT (Paperclip's timeout sends SIGTERM): it
  stops the command group, settles the run `blocked` and exits 1 (it used to end by the signal;
  Paperclip reads any non-zero exit as a failure), so this cleanup runs. When flow-wrap dies
  without it (SIGKILL, a crash, a restart of the Mac), flow-watchdog removes `homes/<run_id>` of
  each run that has no active record and whose folder no live flow-wrap holds. A folder that it
  cannot remove it reports once, and it tries again only after flow-watchdog restarts; a folder
  whose box sudo did not stop it keeps and tries at each tick (`state/agent-user.md`).
- **Environment.** The child starts from an empty environment. From flow-wrap's own environment it
  gets only `PATH`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `TERM`, every `LC_*`, and the run's
  `PAPERCLIP_API_KEY`, `PAPERCLIP_RUN_ID`, `PAPERCLIP_AGENT_ID`, `PAPERCLIP_COMPANY_ID`,
  `PAPERCLIP_TASK_ID`, `PAPERCLIP_WAKE_*`, `PAPERCLIP_APPROVAL_*`,
  `PAPERCLIP_LINKED_ISSUE_IDS`, and Paperclip's tool gateway and workspace names
  (`PAPERCLIP_RUNTIME_TOOLS_*`, `PAPERCLIP_WORKSPACE_*`). A value that starts with Paperclip's
  own origin, such as the gateway's URLs, gets `agent_api_url` in its place, so the gateway goes
  through flow-proxy. So no Paperclip secret, such as `BETTER_AUTH_SECRET`, and no claude account
  selector reaches it. flow-wrap adds the run folder, the proxy and the login, the git identity,
  and
  sets `RUSTUP_HOME` and `MISE_DATA_DIR` to the owner's tool folders, which the profile allows
  read-only, so the rustup proxies and mise shims find their tools. They follow the owner's own
  `RUSTUP_HOME`, `MISE_DATA_DIR` or `XDG_DATA_HOME`, as the tools do, else `~/.rustup` and
  `~/.local/share/mise`; a tool folder that holds the owner home, holds or lies in the state
  folder (and so the run folder), or lies in the work folder, where the agent could plant a
  program that the owner's tools run later, refuses the start with kind `no_boundary`. `CARGO_HOME`
  stays in the run home, so cargo's registry cache is writable.
  The git identity is `GIT_AUTHOR_NAME`, `GIT_COMMITTER_NAME`, `GIT_AUTHOR_EMAIL` and
  `GIT_COMMITTER_EMAIL`, because the agent's git cannot read the owner's git config (owner
  decision m22). Before it takes a lock and before the agent starts, outside the box, flow-wrap
  reads `user.name` and `user.email` as the owner's git does when it commits in the trusted
  clone: `git config --get` in the trusted clone, with `GIT_CONFIG_NOSYSTEM=1` and only the
  owner's `HOME` and `XDG_CONFIG_HOME`, 2 s each. So it reads `~/.gitconfig`,
  `$XDG_CONFIG_HOME/git/config`, their `include.path` and `includeIf` sections and the clone's
  own config, but no system config. This read may run outside the box, because only swarm
  writes the trusted clone, never the agent, and `git config --get` runs no hook or other
  program. When either one is unset or unreadable, is longer than 256 bytes, holds a control or
  format character, or has no letter or digit (git strips a value such as `;` or `<>` to
  nothing and refuses the commit), both are `swarm flow` and `flow@swarm.invalid`, and flow-wrap
  logs one line with the cause. The bundle step gets the same four names.
- **Work folder.** It is the folder that Paperclip starts flow-wrap in: the trusted clone, which
  the agent gets a copy of and the push writes. It must be inside the owner's home, so a system
  or tool folder such as `/opt/homebrew`, `/usr/local` or `/Applications` is refused. It may not
  hold the state folder, be inside the state folder, or be inside the owner's `Library` or a dot
  folder of the owner's home (such as `~/.paperclip` or `~/.ssh`), because the push writes the
  agent's commits into it.
  It must be a full git clone with a `.git` folder, for example `git clone <repo> <work>`: a
  linked worktree (a `.git` file) keeps its git folder outside the work folder, so flow-wrap
  refuses it (owner decision).
- **`--agent claude|codex|pi`** names the CLI that CMD runs. With no flag, CMD gets no login.
  - `claude`: before it takes a lock, flow-wrap runs `swarm accounts pick --provider claude
    --json` from its own `PATH` (15 s, which covers the pick's 2 s load and 8 s usage refresh),
    reads the Keychain item that the pick names in `keychain_service` (5 s, at most 64 KiB; a
    pick without it settles `no_account`), and passes
    `claudeAiOauth.accessToken` to the child only as `CLAUDE_CODE_OAUTH_TOKEN`. The token never
    goes in a file, a log, an error or argv. claude does not refresh a token from its
    environment, so an account whose token's `expiresAt` is earlier than the start plus the time
    limit plus 300 s is skipped: the pick runs again with `--skip <account>`, and the run starts
    on the next account (see Account switch).
  - `codex`: `CODEX_HOME` is `<home>/.codex`, with `auth.json` a copy that flow-wrap makes of
    the login file of the codex account that `swarm accounts pick --provider codex --json`
    names: `<home>/auth.json` of the pick's `home` (Phase 1b, Decision 9). flow-wrap no longer
    reads `CODEX_HOME` from its own environment for the login; the pick may. The agent never
    gets the owner's file, and the profile lets it only
    read the copy (`LOGIN`), so a boxed CLI cannot change a login that the owner's own CLI then
    runs. The copy holds only what codex needs to use the current access token: `auth_mode`,
    `last_refresh`, and `tokens` with `id_token`, `access_token`, `account_id` and an empty
    `refresh_token` (codex 0.169 accepts it: `codex login status` reads such a file), so an
    agent cannot take a login that outlives the run. codex refreshes a token whose JWT `exp`
    is less than 5 minutes away, and reads `last_refresh` only for a token with no readable
    `exp`, so an account whose access token expires before the start plus the time limit plus
    300 s is skipped as claude's is; a login with no readable expiry refuses the start with
    `no_account`. A login with
    an `OPENAI_API_KEY` only gets that key and has no token to expire. The codex command must use
    `--dangerously-bypass-approvals-and-sandbox`: codex's own sandbox cannot start inside the
    profile (`sandbox_apply` fails with rc 71), and the profile is the boundary.
  - `pi`: `PI_CODING_AGENT_DIR` is `<home>/.pi/agent`, with `auth.json` copied the same way, from
    `$PI_CODING_AGENT_DIR/auth.json` or `~/.pi/agent/auth.json`. The copy holds only the entry of
    the run's provider, as pi 1.6 chooses it in the box (`src/pi_provider.rs`, which swarm's launch
    shares): CMD's `--provider` with a `--model`, else the `provider/` prefix of `--model`. The
    box's pi reads its global settings from `<home>/.pi/agent`, which holds no `settings.json`, so
    it has no default provider; it merges the agent copy's `.pi/settings.json` only when it trusts
    the project, which flow-wrap cannot know. So a run with no `--model` or with a `--model` whose
    provider pi would search for, and a login with no entry for the provider, refuse the start
    with `no_account`; the refusal names `.pi/settings.json` when the agent copy may hold one.
    An `oauth` entry gets an empty `refresh` (pi 1.6 accepts it), and its `expires`
    (milliseconds) is checked as codex's token is, since pi refreshes 5 minutes before it; an
    `api_key` entry has none, and an entry of another type refuses the start.
- **Account switch.** A claude or codex run that hits a usage limit continues on the next
  account; [`account-switch.md`](account-switch.md) owns it.
- **Refusals.** flow-wrap makes every check that needs no lock, the proxy check, the agent's
  copy, the login and the profile start included, in that order, before it takes the run lock
  and the tree lock, and records the result under them. These settle `not_started` with kind `no_boundary`: a missing
  `sandbox-exec`, a profile that cannot start, an unknown owner home, an unsafe work folder or
  one that is not a full clone, a
  missing, non-loopback or silent `agent_api_url`, one on Paperclip's own port, a run folder
  that exists already or cannot be made, or a work folder that cannot be copied. A short lock on
  the run ID (`runs/<run_id>.start`, 10 s) comes before these checks, so a second start of the
  same run waits, then finds its record and refuses with no run folder of its own. These settle `not_started` with kind `no_account`: a failed claude or codex pick or
  one that names no account (also after it named only accounts whose login could not be read or
  used, such as a failed Keychain read or token parse, a missing codex login file or one with no
  readable token expiry, or whose token was too short-lived; the cause lists each), a missing pi
  login file, one with no readable token expiry, a pi login that expires too soon, or a pi run
  with no provider that the login can serve (see `pi` above). Both block the issue in
  Paperclip with one comment, as the tree limit does, and start nothing.
- **Nested sandboxes.** `sandbox-exec` cannot start inside another sandbox. Paperclip must run
  flow-wrap unsandboxed, and a test that runs flow-wrap cannot run inside another sandbox. So the
  stage-0 harness (`checks/run.sh`) runs its scratch Paperclip with the scratch environment only,
  not inside `loopback.sb`; its agent is a copy of the driver in the scratch home's `.local/bin`,
  and a small loopback forwarder stands in for `flow-proxy`. Because the scratch server is not in
  the profile, `checks/run.sh` makes nothing and refuses to run unless the scratch root
  `tmp/stage0` is no symlink and lies in the repo, and every home, data and config place that it
  passes (`HOME`, `PAPERCLIP_HOME`, the XDG, npm and run-log folders, and the database, log,
  backup and storage folders and the key file that the scratch config names, each by one marker
  in `run.sh`, which refuses a template marker it does not name) resolves inside the scratch
  root, also past a symlink, and each stage-0 check fails when a listing of the owner's `~/.paperclip`
  (paths, sizes and mtimes, no file content) differs before and after the run. Before
  the gate, flow-wrap starts the profile once with `/usr/bin/true`; when that fails, the run
  settles `not_started` with kind `no_boundary` and holds no tree slot.
