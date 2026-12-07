# Flow state: the push

Part of the Flow state contract. [`boundary.md`](boundary.md) owns the agent boundary, the bundle
step and the git config of each git outside the box; this file owns the publish step that follows
them.

The publish step is one fixed push (owner decision m15): `git push origin
refs/flow/<run_id>:refs/heads/flow/<run_id>` in the trusted clone, never to another ref and
never forced, with no submodule push, in its own session under its own profile (owner decision
m12): `base.sb` and then `paperclip-flow/sandbox/publish.sb`. No publish command of the owner or
of the agent runs. Before the push, flow-wrap lists the files that the run's commits change
against the base (`git diff --name-only --no-renames`; every file for a repo with no base). When
one of them is a CI place that a CI service reads from the repo root, in any letter case, it
pushes nothing: the run settles `blocked` with a Needs-you entry of kind `ci_change` that names
the files (control characters removed, at most 10 names). The CI places are the folders
`.github/workflows`, `.github/actions`, `.gitea/workflows`, `.forgejo/workflows`, `.gitlab`,
`.circleci`, `.buildkite`, `.azure-pipelines`, `.woodpecker` and `.semaphore` (a path in one,
the folder's own path, such as a link or a submodule there, or a folder that holds one, such as
`.github`), and the files `.gitlab-ci.yml`, `bitbucket-pipelines.yml`, `azure-pipelines.yml`,
`Jenkinsfile`, `.drone.yml`, `.travis.yml`, `appveyor.yml`, `.appveyor.yml`, `.cirrus.yml`,
`.cirrus.star`, `.woodpecker.yml`, `.woodpecker.yaml`, `buildkite.yml`, `buildkite.yaml` and
`cloudbuild.yaml`. A change to code that an existing workflow runs is no CI change (owner
decision m15). Before the push, flow-wrap reads the push's GitHub token once (below) and asks
with that login, outside the box, whether it may push to the GitHub repo of `origin` (`gh api
repos/<owner>/<repo> --jq .permissions.push`, 10 s): gh gets a config folder in the push's temp
folder whose only login is that token, so the token is in no start environment, and the folder
goes after the call. gh also gets the push's proxy names (`HTTPS_PROXY`, `HTTP_PROXY`, `NO_PROXY`
and their lower case forms), so it reaches GitHub the way the push does; the fork call below gets
the same names. An origin that is not on GitHub, no token, or any failure counts as no
access. Without access it pushes nothing and settles `blocked` with kind `needs_fork` (owner
decision m16). The answer goes into the settled record (`push_access`), and an approval uses it:
the run has one access check. A trusted clone with no remote `origin` settles `blocked` with kind
`no_remote`, before any check. The work stays in `refs/flow/<run_id>` in each case. The owner
answers an entry with `flow-watchdog --state-dir DIR approve-push <run_id>`, which runs the same
push through flow-wrap (the same config, profile and token path, at most 600 s): to `origin` when
the run's check found access, else to the owner's fork, the remote `flow`, which approve-push
makes with `gh repo fork --remote --remote-name flow` and the same login when the trusted clone
has none; a `no_remote` run is checked at the approval. Or the owner answers with `refuse-push
<run_id>`, which deletes `refs/flow/<run_id>`; each then marks the entry handled. SIGTERM or
SIGINT stops an approve-push and its push.

The push may write only inside the trusted clone and its own temp folder
`homes/<run_id>/publish`, which the agent cannot reach. It reads the system folders and tool
folders of the base profile, `~/.ssh/config`, the files that its `Include` lines name (no
wildcard, no file named like a key), and `~/.ssh/known_hosts`, each at its real path, but no ssh
key and no owner git or gh config; the ssh-agent socket signs. Its network allows any host for
the push (a host allowlist is deferred, owner decision m5), DNS, and the one unix socket
`SSH_AUTH_SOCK` names, but no loopback address (`127.0.0.1` and `::1`), so no local service such
as Paperclip's database or `swarm serve`, except the one port that `publish_loopback_port` in
`config.json` names, and no other unix socket. Seatbelt's `localhost` also matches the Mac's own
network address, so a service that listens on all addresses is closed too. Neither profile can
start a setuid program.
flow-wrap passes the publish names to its restarted copy through a pipe, not its start
environment, so the agent cannot read them there with `KERN_PROCARGS2`: `SSH_AUTH_SOCK`,
`GH_TOKEN`, `GITHUB_TOKEN`, `GIT_ASKPASS`, `SSH_ASKPASS`, `HTTPS_PROXY`, `HTTP_PROXY`,
`NO_PROXY` (also in lower case), and every `GIT_AUTHOR_*` and `GIT_COMMITTER_*`. The push starts
with only `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, its `TMPDIR`, the fixed config and these
names, but not `GH_TOKEN` and `GITHUB_TOKEN`. Its GitHub token, read once for the access check
and the push of a github.com remote, is a `GH_TOKEN` or `GITHUB_TOKEN` that is not empty, else
what `gh auth token --hostname github.com` prints, run outside the box with only `PATH`, `HOME`,
`USER`, `LOGNAME`, `GH_CONFIG_DIR` and `XDG_CONFIG_HOME` (5 s within the publish limit, at most
4 KiB); a token with a character other than letters, digits, `_`, `-` and `.` counts as none.
git gets it only for an `https://github.com` remote, and only from a pipe on descriptor 4, which
its credential helper for `https://github.com` reads, so no start environment and no argument
holds it. A login helper that the publish profile cannot read, such as a `GIT_ASKPASS` program
in a folder that it does not allow, fails the push. The proxy names stay in the push's start
environment, so a proxy URL with a user or password (`HTTPS_PROXY`, `HTTP_PROXY` or their lower
case forms, such as `http://user:pass@proxy:3128`) refuses the push: the run settles `blocked`
with a cause that names the setting, and the URL is in no start environment. The run checks it
right after it takes the agent's work, before the access check, and approve-push checks it
first, before the access check or the fork.

## Push answer

`push-answers/<run_id>.json` holds the progress of an answer, which may take 660 s, so the page
does not wait for it:

```json
{"approve": true, "state": "pushing", "at_unix_secs": 1796150000, "pid": 4242, "error": null}
```

- `flow-watchdog approve-push` and `refuse-push` claim the file at start. Each claim reads,
  checks and writes under `push-answers.lock`, and the write renames a whole file in, so two
  answers cannot both pass and no empty file is left. A second answer of the same run stops
  with `a push answer is already running`. A `pushing` file older than `RUNNING_SECS` (700 s:
  flow-wrap's 600 s push and 60 s fork, `push_answer::OWNER_PUSH_LIMIT` and `FORK_LIMIT`, and
  40 s) counts as ended and may be replaced; a `failed` or unreadable file is replaced.
- serve's push route writes the claim first, with `pid: null`, and then starts flow-watchdog,
  which takes over a running claim whose `pid` is null. A second page answer gets 409. When
  flow-watchdog ends while serve's claim is still there, serve writes `failed`.
- Success: the entry is handled, then the file is removed. Failure: `state: "failed"` and
  `error`, the last line of flow-wrap's stderr (control characters and the `user:password@`
  of any URL removed, at most 240 characters); the entry stays open and a new answer replaces
  the file. flow-watchdog copies each line of flow-wrap's stderr to its own stderr the same way,
  reads it to the end with any byte that is not UTF-8 replaced, and waits for flow-wrap before it
  writes the answer. A repeat approval after a push that went through pushes the same ref again, which git
  reports as up to date.
- The page shows the file on the open held-push entry as `push` (`state`, `at_unix_secs`,
  `error`); a `pushing` file past 700 s shows as `failed` with `the push answer did not finish`.
