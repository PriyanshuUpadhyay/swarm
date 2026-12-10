//! Stage 0 flow primitives.
//!
//! - `group::{identity, members, process_start}` read live process identities.
//! - `group::{child_status, wait}` observe a child without reaping it.
//! - `group::{stop, stop_verified}` stop an owned or independently verified group.
//! - `lock::exclusive` holds an exclusive lock while the returned file is open.
//! - `paperclip::Client::{new, request, issue_for_run, set_status, block, comment, free}`
//!   send loopback JSON requests. `Response::require_success` checks the HTTP status;
//!   `paperclip::path_id` validates identifiers used in paths.
//!
//! - `runfile` works with atomic run records.
//! - `needs::{upsert, set_handled, link_newer, list}` work with version-1 needs-you state.
//!
//! Run records supplement the leader's whole-second time with `wrapper_start_marker`
//! and `group_members` (`{pid, start_marker}` pairs). Markers record process start
//! time at the OS's precision, in Unix microseconds. A watchdog must find a live
//! member with the same PID, start marker and group before it sends either signal.

pub mod cli {
    pub const HELP: &str = "--help";
    pub const SHORT_HELP: &str = "-h";

    pub fn is_help(arg: &std::ffi::OsStr) -> bool {
        matches!(arg.to_str(), Some(HELP | SHORT_HELP))
    }

    pub const STATE_DIR: &str = "--state-dir";
    pub const TIME_LIMIT_SECS: &str = "--time-limit-secs";
    pub const AGENT: &str = "--agent";
    pub const PROFILE: &str = "--profile";
    /// The agents and their `--agent` names, in one list.
    macro_rules! agents {
        ($($variant:ident => $name:literal),+ $(,)?) => {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub enum Agent {
                $($variant),+
            }

            pub const AGENTS: [Agent; [$($name),+].len()] = [$(Agent::$variant),+];

            impl Agent {
                pub const fn name(self) -> &'static str {
                    match self {
                        $(Agent::$variant => $name),+
                    }
                }
            }
        };
    }

    agents!(Claude => "claude", Codex => "codex", Pi => "pi");

    impl Agent {
        pub fn parse(name: &str) -> Option<Self> {
            AGENTS.into_iter().find(|agent| agent.name() == name)
        }
    }

    /// The `--agent` values whose runs start on the account that `swarm accounts pick` names
    /// and move to the next one at a usage limit (Phase 1b); pi keeps its one login.
    pub const ACCOUNT_AGENTS: [&str; 2] = [Agent::Claude.name(), Agent::Codex.name()];
    pub const COMMAND_START: &str = "--";
    pub const TICK_SECS: &str = "--tick-secs";
    pub const API_URL: &str = "--api-url";
    pub const AGENT_ID: &str = "--agent-id";

    pub const RUN: &str = "run";
    pub const ONCE: &str = "once";
    pub const LIST: &str = "list";
    pub const FREE: &str = "free";
    pub const STOP: &str = "stop";
    pub const TURN_ON: &str = "turn-on";
    pub const RESOLVE: &str = "resolve";
    pub const APPROVE_PUSH: &str = "approve-push";
    pub const REFUSE_PUSH: &str = "refuse-push";
    /// flow-wrap's own modes for flow-watchdog's approve-push and refuse-push.
    pub const PUSH_APPROVED: &str = "--push-approved";
    pub const PUSH_REFUSED: &str = "--push-refused";
    pub const PAPERCLIP_AUTH: &str = "paperclip-auth";
    pub const KEYCHAIN: &str = "--keychain";
    pub const ROTATE: &str = "--rotate";
    pub const CHECK_CONFIG: &str = "--check-config";
    /// flow-wrap's read-back of the agent user: one probe start through the sudoers rule.
    pub const CHECK_AGENT_USER: &str = "--check-agent-user";
    /// flow-wrap's box probe: three checks of what the agent profile blocks, as the agent user.
    pub const PROBE: &str = "--probe";
    /// flow-wrap's facts about the agent user, which `agent-user.sh check` compares with its own.
    pub const PRINT_AGENT_USER_FACTS: &str = "--print-agent-user-facts";

    /// The optional `--agent` or `--profile` target of a `flow-wrap` run command.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum WrapTarget {
        Agent(Agent),
        Profile(String),
    }

    /// Parsed arguments of a `flow-wrap` run command.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct WrapArgs {
        pub state: std::path::PathBuf,
        pub limit: u64,
        pub agent: Option<Agent>,
        pub profile: Option<String>,
        pub command: Vec<std::ffi::OsString>,
    }

    impl WrapArgs {
        pub fn target(&self) -> Option<WrapTarget> {
            if let Some(agent) = self.agent {
                Some(WrapTarget::Agent(agent))
            } else {
                self.profile.clone().map(WrapTarget::Profile)
            }
        }
    }

    /// Parse `flow-wrap`'s run command line. Shared by `flow-wrap` and the setup page so both
    /// accept the exact same `--agent` and `--profile` grammar.
    pub fn parse_wrap_args(mut args: impl Iterator<Item = std::ffi::OsString>) -> Option<WrapArgs> {
        let (mut state, mut limit, mut agent, mut profile) = (None, None, None, None);

        while let Some(arg) = args.next() {
            match arg.to_str()? {
                STATE_DIR if state.is_none() => {
                    state = Some(std::path::PathBuf::from(args.next()?))
                }
                TIME_LIMIT_SECS if limit.is_none() => {
                    limit = Some(args.next()?.to_str()?.parse().ok()?)
                }

                AGENT if agent.is_none() && profile.is_none() => {
                    agent = Some(Agent::parse(args.next()?.to_str()?)?)
                }
                PROFILE if profile.is_none() && agent.is_none() => {
                    let name = args.next()?.into_string().ok()?;
                    if name.is_empty() {
                        return None;
                    }
                    profile = Some(name);
                }

                COMMAND_START => {
                    let command: Vec<_> = args.collect();
                    if profile.is_some() {
                        if command.len() != 1 || command[0].is_empty() {
                            return None;
                        }
                    } else if command.is_empty() {
                        return None;
                    }

                    return Some(WrapArgs {
                        state: state?,
                        limit: limit?,
                        agent,
                        profile,
                        command,
                    });
                }
                _ => return None,
            }
        }
        None
    }

    /// The `DIR` of `PROGRAM --state-dir DIR`, the only form of a listener job, and whether the
    /// optional `flag` follows it. Help prints the usage and stops with success; any other form
    /// prints it and stops with code 2.
    pub fn state_dir_only(
        program: &str,
        flag: Option<&str>,
    ) -> Result<(std::path::PathBuf, bool), std::process::ExitCode> {
        let args = std::env::args_os().skip(1).collect::<Vec<_>>();
        let usage = match flag {
            Some(flag) => format!("usage: {program} {STATE_DIR} DIR [{flag}]"),
            None => format!("usage: {program} {STATE_DIR} DIR"),
        };

        match args.as_slice() {
            [arg] if is_help(arg) => {
                println!("{usage}");
                Err(std::process::ExitCode::SUCCESS)
            }

            [first, dir] if first == STATE_DIR && !dir.is_empty() => Ok((dir.into(), false)),

            // With no flag, a third argument is an error, also one that is not UTF-8.
            [first, dir, last]
                if first == STATE_DIR
                    && !dir.is_empty()
                    && flag.is_some_and(|flag| last.to_str() == Some(flag)) =>
            {
                Ok((dir.into(), true))
            }

            _ => {
                eprintln!("{usage}");
                Err(std::process::ExitCode::from(2))
            }
        }
    }

    /// Ends at the first SIGTERM or SIGINT, so the job can stop gracefully. A second signal ends
    /// the process at once, so a request that never finishes cannot hold the stop.
    #[cfg(feature = "receiver")]
    pub fn shutdown_signal(
        program: &'static str,
    ) -> std::io::Result<impl Future<Output = ()> + Send + 'static> {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = signal(SignalKind::terminate())?;
        let mut interrupt = signal(SignalKind::interrupt())?;

        let mut next = async move || {
            tokio::select! {
                _ = terminate.recv() => (),
                _ = interrupt.recv() => (),
            }
        };

        Ok(async move {
            next().await;

            tokio::spawn(async move {
                next().await;
                eprintln!("{program}: second signal, stopping now");
                std::process::exit(1);
            });
        })
    }
}

/// The claude account names that `swarm accounts pick` reads, which flow-wrap keeps across its
/// environment restart. swarm's `Provider::Claude.account_env_keys` reads the same file.
pub mod account_env {
    pub const CLAUDE: [&str; 3] = include!("claude_account_env.rs");
}

pub mod base64 {
    include!("base64_text.rs");
}

/// The provider of a pi run, which swarm's launch reads too.
pub mod pi {
    include!("pi_provider.rs");
}

pub mod profile;

/// The git login and network names that only flow-wrap's push gets (owner decision m12). The
/// agent and the bundle step get no `GIT_AUTHOR_*` or `GIT_COMMITTER_*` value of flow-wrap's own
/// environment, but flow-wrap gives them the run's git identity in those names (m22).
pub mod publish_env {
    pub const SSH_AUTH_SOCK: &str = "SSH_AUTH_SOCK";
    pub const GH_TOKEN: &str = "GH_TOKEN";
    pub const GITHUB_TOKEN: &str = "GITHUB_TOKEN";
    /// The names of a proxy URL, which may hold a user and password.
    pub const PROXIES: [&str; 4] = ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"];
    /// The names of the hosts that a proxy does not serve.
    pub const NO_PROXIES: [&str; 2] = ["NO_PROXY", "no_proxy"];
    /// The publish names besides PROXIES and NO_PROXIES.
    pub const PUBLISH_ONLY: &[&str] = &[
        SSH_AUTH_SOCK,
        GH_TOKEN,
        GITHUB_TOKEN,
        "GIT_ASKPASS",
        "SSH_ASKPASS",
    ];
    /// The git identity names, such as `GIT_AUTHOR_NAME`.
    pub const PUBLISH_PREFIXES: [&str; 2] = ["GIT_AUTHOR_", "GIT_COMMITTER_"];
}

/// flow-wrap's Seatbelt profiles and the parameters that they name, in one place for flow-wrap
/// and for the tests that start a process in the same box.
pub mod sandbox {
    use std::{ffi::OsString, path::Path};

    /// The deny-default base of both profiles.
    pub const BASE_PROFILE: &str = include_str!("../sandbox/base.sb");
    /// The agent's profile: the base and its own part.
    pub const AGENT_PROFILE: &str = concat!(
        include_str!("../sandbox/base.sb"),
        include_str!("../sandbox/agent.sb")
    );
    /// The publish profile's own part, after the base and the ssh read rules.
    pub const PUBLISH_PART: &str = include_str!("../sandbox/publish.sb");

    /// The base parameters of both profiles: the owner home, the owner's rustup and mise
    /// folders, and Paperclip's own port.
    pub fn base_params(
        owner: &Path,
        rustup: &Path,
        mise: &Path,
        paperclip: u16,
    ) -> [(&'static str, OsString); 4] {
        [
            ("OWNER", owner.into()),
            ("RUSTUP", rustup.into()),
            ("MISE", mise.into()),
            ("PAPERCLIP", format!("localhost:{paperclip}").into()),
        ]
    }

    /// The agent profile's own places.
    pub struct AgentPlaces<'a> {
        /// The agent's copy of the trusted clone.
        pub work: &'a Path,
        pub home: &'a Path,
        pub tmp: &'a Path,
        /// The agent's copy of its codex or pi login file, in `home`.
        pub login: Option<&'a Path>,
        /// The run's box marker (runfile::box_marker).
        pub marker: &'a Path,
        /// flow-proxy's port.
        pub proxy: u16,
    }

    /// The agent profile's own parameters, after the base ones.
    pub fn agent_params(places: &AgentPlaces) -> [(&'static str, OsString); 6] {
        [
            ("WORK", places.work.into()),
            ("HOME", places.home.into()),
            ("TMP", places.tmp.into()),
            (
                "LOGIN",
                places.login.map(OsString::from).unwrap_or_default(),
            ),
            ("PROXY", format!("localhost:{}", places.proxy).into()),
            ("MARKER", places.marker.into()),
        ]
    }
}

/// git for the test and stage-0 fixtures' scratch repos: no owner or system config, nothing from
/// the caller's environment (such as a `GIT_DIR` of a hook that started the check), and a fixed
/// identity.
pub mod scratch_git {
    use std::{
        fs, io,
        net::{TcpListener, TcpStream},
        path::Path,
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    /// Run git in `dir`; its trimmed output, or an error that holds git's.
    pub fn git(dir: &Path, args: &[&str]) -> io::Result<String> {
        let output = Command::new("/usr/bin/git")
            .current_dir(dir)
            .env_clear()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=scratch",
                "-c",
                "user.email=scratch@example.invalid",
            ])
            .args(args)
            .output()?;

        if !output.status.success() {
            return Err(io::Error::other(format!("git {args:?}: {output:?}")));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    /// Write a file in the repo `dir` and commit it.
    pub fn commit_file(dir: &Path, name: &str, data: &[u8]) -> io::Result<()> {
        fs::write(dir.join(name), data)?;
        git(dir, &["add", name])?;
        git(dir, &["commit", "-q", "-m", name]).map(drop)
    }

    /// A git server that serves and takes pushes to the bare repos in `root`, on a free loopback
    /// port, once it accepts a connection. The caller stops it.
    pub fn daemon(root: &Path) -> io::Result<(Child, u16)> {
        let free = TcpListener::bind("127.0.0.1:0")?;
        let port = free.local_addr()?.port();
        drop(free);

        let exec_path = git(root, &["--exec-path"])?;
        let mut daemon = Command::new(Path::new(&exec_path).join("git-daemon"))
            .env_clear()
            // git-daemon starts `git receive-pack` and `git upload-pack` through PATH.
            .env("PATH", "/usr/bin:/bin")
            .arg(format!("--base-path={}", root.display()))
            .args(["--export-all", "--enable=receive-pack", "--reuseaddr"])
            .args(["--listen=127.0.0.1", &format!("--port={port}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if Instant::now() >= deadline || daemon.try_wait()?.is_some() {
                let _ = daemon.kill();
                let _ = daemon.wait();
                return Err(io::Error::other("the scratch git server did not start"));
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok((daemon, port))
    }
}

pub mod agent_user;
pub mod ask;
mod fd;
mod flow_event;
pub mod group;
pub mod keychain;
pub mod killswitch;
pub mod lock;
pub mod needs;
pub mod page;
pub mod paperclip;
pub mod paperclip_auth;
#[cfg(feature = "receiver")]
pub mod proxy;
pub mod push_answer;
#[cfg(feature = "receiver")]
pub mod receiver;
mod receiver_config;
pub mod resolve;
pub mod restart;
pub mod runfile;
pub mod setup;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod test_support;

use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

const INVALID_RUN_FILE: &str = "invalid flow run file";

pub(crate) fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// The one value of a header, as text. A missing, repeated or non-text header is `None`.
#[cfg(feature = "receiver")]
pub(crate) fn single_header(
    headers: &axum::http::HeaderMap,
    name: impl axum::http::header::AsHeaderName,
) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

/// The 8-4-4-4-12 shape of a UUID: hyphens at 8, 13, 18 and 23, and `hex` for each other byte.
pub fn uuid_shape(id: &str, hex: impl Fn(u8) -> bool) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => hex(byte),
        })
}

pub(crate) fn read_json(path: &Path) -> io::Result<Value> {
    let file = fs::File::open(path)?;
    serde_json::from_reader(file).map_err(|error| match error.io_error_kind() {
        Some(kind) => kind.into(),
        None => invalid("invalid flow state JSON"),
    })
}

/// A file that holds one JSON object; `None` when it is missing, `not_object` for other JSON.
pub(crate) fn read_object(
    path: &Path,
    not_object: impl FnOnce() -> io::Error,
) -> io::Result<Option<serde_json::Map<String, Value>>> {
    match read_json(path) {
        Ok(Value::Object(fields)) => Ok(Some(fields)),
        Ok(_) => Err(not_object()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub(crate) fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid(INVALID_RUN_FILE))?;

    let (temp, mut file) = loop {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".{name}.{}.{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = (|| {
        serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
