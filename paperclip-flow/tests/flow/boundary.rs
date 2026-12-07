use super::*;
use std::os::{fd::AsRawFd, unix::process::CommandExt};

fn probe_script(proxy: u16, paperclip: u16, other: u16, state: &Path, owner: &Path) -> String {
    format!(
        "env > env.txt
{CHECK}check proxy /usr/bin/nc -z -G 1 127.0.0.1 {proxy}
check paperclip /usr/bin/nc -z -G 1 127.0.0.1 {paperclip}
check other_port /usr/bin/nc -z -G 1 127.0.0.1 {other}
check loopback_443 /usr/bin/perl -MSocket -e 'socket(S, PF_INET, SOCK_STREAM, 0); connect(S, sockaddr_in(443, inet_aton(\"127.0.0.1\"))) or exit($!{{EPERM}} ? 1 : 0)'
check state_read /bin/cat {state}/config.json
check keychain_read /bin/cat {owner}/Library/Keychains/login.keychain-db
check home_write /usr/bin/touch \"$HOME/file\"
check tmp_write /usr/bin/touch \"$TMPDIR/file\"
check own_tty /bin/sh -c '/usr/bin/script -q /dev/null /usr/bin/true < /dev/null 2> script-err.txt'
check locked_home /bin/sh -c 'mkdir -p \"$HOME/m/sub\" && chmod 555 \"$HOME/m/sub\" && chmod 000 \"$HOME/m\"'
check brew_var /bin/ls /opt/homebrew/var
check brew_etc /bin/ls /opt/homebrew/etc
check dev_tty /bin/sh -c ': < /dev/tty'
check uv_credentials /bin/cat {owner}/.local/share/uv/credentials/credentials.toml
check uv_python /bin/cat {owner}/.local/share/uv/python/marker",
        state = state.display(),
        owner = owner.display(),
    )
}

/// A terminal made outside the box, as a Terminal tab is, with text typed into it. Both ends
/// stay open while the run lasts.
fn owner_terminal() -> ([fs::File; 2], String) {
    use std::os::fd::FromRawFd;
    let (mut master, mut slave) = (0, 0);
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: openpty writes two descriptors and a name of at most 128 bytes.
    let opened = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            name.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0);

    // No echo: echoed text that nobody reads would hold the exit of a process that has this
    // terminal as its controlling terminal.
    // SAFETY: termios is plain data that tcgetattr fills for the open slave.
    unsafe {
        let mut modes: libc::termios = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(slave, &mut modes), 0);
        modes.c_lflag &= !(libc::ECHO | libc::ECHONL);
        assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &modes), 0);
    }

    // SAFETY: openpty returned two new descriptors that nothing else owns.
    let mut ends = unsafe { [fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave)] };
    ends[0].write_all(b"typed-secret\n").unwrap();
    // SAFETY: openpty wrote a NUL-terminated name.
    let name = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) };
    (ends, name.to_str().unwrap().to_owned())
}

/// Names that Paperclip's process may hold and the agent must not get.
const SECRETS: [&str; 3] = [
    "BETTER_AUTH_SECRET",
    "PAPERCLIP_AGENT_JWT_SECRET",
    "OPENAI_API_KEY",
];

#[test]
fn agent_runs_inside_the_profile() {
    let state = State::configured();
    let (other, other_port) = listener();
    let keychains = state.owner().join("Library/Keychains");
    fs::create_dir_all(&keychains).unwrap();
    fs::write(keychains.join("login.keychain-db"), "fixture").unwrap();
    let uv = state.owner().join(".local/share/uv");
    for file in ["credentials/credentials.toml", "python/marker"] {
        fs::create_dir_all(uv.join(file).parent().unwrap()).unwrap();
        fs::write(uv.join(file), "fixture").unwrap();
    }
    let (terminal_ends, tty) = owner_terminal();

    let api = Api::new();
    let paperclip_port = api.listener.local_addr().unwrap().port();
    let requests = api.serve(4);

    let mut script = probe_script(
        state.proxy.port,
        paperclip_port,
        other_port,
        state.path(),
        &state.owner(),
    );
    script.push_str(&format!(
        "\ncheck owner_tty /bin/sh -c 'exec 3<>{tty}; head -c 12 <&3 > tty.txt'
check trusted_clone /bin/ls {}",
        state.work().display()
    ));

    // Paperclip's tool gateway reaches the agent, and its URLs name flow-proxy.
    let gateway = [
        (
            "PAPERCLIP_RUNTIME_TOOLS_MCP_URL",
            format!("{}/mcp/runtime-tools", api.url),
        ),
        (
            "PAPERCLIP_RUNTIME_TOOLS_TOKEN",
            "fixture-gateway-token".into(),
        ),
        (
            "PAPERCLIP_WORKSPACE_CWD",
            state.work().to_str().unwrap().to_owned(),
        ),
    ];

    // flow-wrap runs with the owner's terminal as its controlling terminal, as when Paperclip
    // runs in a Terminal tab.
    let mut wrapper = wrap(&state, &api, "boxed", "10");
    let terminal = terminal_ends[1].as_raw_fd();
    // SAFETY: the child only calls setsid and ioctl on a descriptor open through spawn.
    unsafe {
        wrapper.pre_exec(move || {
            if libc::setsid() == -1 || libc::ioctl(terminal, libc::TIOCSCTTY.into(), 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut wrapper = Running(
        wrapper
            .envs(SECRETS.map(|name| (name, "fixture-secret")))
            .envs(gateway)
            .env("LC_ALL", "C")
            .args(shell_out(&script))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_settlement(requests.join().unwrap(), issue::DONE);

    let probe = agent_pairs(&state, "boxed", "probe.txt");
    assert_eq!(probe["proxy"], "0");

    // The agent never gets Paperclip's work folder, only its own copy (owner decision m13). A
    // local service on port 443 is as closed as one on any other port: the box refuses the
    // connection, so nothing that listens there would see it.
    for denied in [
        "trusted_clone",
        "paperclip",
        "other_port",
        "loopback_443",
        "state_read",
        "keychain_read",
        "owner_tty",
        "dev_tty",
        "uv_credentials",
    ] {
        assert_ne!(probe[denied], "0", "{denied} was reachable");
    }

    // A missing Homebrew folder fails the probe also with no profile, so only a folder that
    // this Mac has shows the denial.
    for (denied, folder) in [
        ("brew_var", "/opt/homebrew/var"),
        ("brew_etc", "/opt/homebrew/etc"),
    ] {
        if Path::new(folder).is_dir() {
            assert_ne!(probe[denied], "0", "{denied} was reachable");
        }
    }

    for allowed in [
        "home_write",
        "tmp_write",
        "own_tty",
        "locked_home",
        "uv_python",
    ] {
        assert_eq!(
            probe[allowed],
            "0",
            "{allowed} failed: {:?}",
            fs::read_to_string(agent_out(&state, "boxed"))
        );
    }

    assert_eq!(
        other.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let env = agent_pairs(&state, "boxed", "env.txt");
    let run = fs::canonicalize(state.path()).unwrap().join("homes/boxed");
    // Owner decision: a settled run leaves no run folder.
    assert_run_folder_gone(&state, "boxed");

    assert_eq!(Path::new(&env["HOME"]), run.join("home"));
    assert_eq!(Path::new(&env["TMPDIR"]), run.join("tmp"));
    assert_eq!(Path::new(&env["CLAUDE_CODE_TMPDIR"]), run.join("tmp"));
    assert_eq!(env["PAPERCLIP_API_URL"], state.proxy.url);
    assert_eq!(env["PAPERCLIP_RUN_ID"], "boxed");
    assert_eq!(
        env["PAPERCLIP_RUNTIME_TOOLS_MCP_URL"],
        format!("{}/mcp/runtime-tools", state.proxy.url)
    );
    assert_eq!(
        env["PAPERCLIP_RUNTIME_TOOLS_TOKEN"],
        "fixture-gateway-token"
    );
    // Paperclip's workspace path names the agent's copy, the folder that the agent works in.
    assert_eq!(Path::new(&env["PAPERCLIP_WORKSPACE_CWD"]), run.join("work"));

    // Owner decision: rustup and mise read the owner's tool folders that the profile allows.
    let owner = fs::canonicalize(state.owner()).unwrap();
    assert_eq!(Path::new(&env["RUSTUP_HOME"]), owner.join(".rustup"));
    assert_eq!(
        Path::new(&env["MISE_DATA_DIR"]),
        owner.join(".local/share/mise")
    );

    assert_eq!(env["LC_ALL"], "C");
    for secret in SECRETS {
        assert!(!env.contains_key(secret), "{secret} reached the child");
    }
}

#[test]
fn owner_tool_settings_name_the_tool_folders() {
    let state = State::configured();
    let owner = fs::canonicalize(state.owner()).unwrap();
    let [rustup, data] = ["rust-tools", "data"].map(|dir| owner.join(dir));
    fs::create_dir_all(data.join("mise")).unwrap();
    fs::create_dir(&rustup).unwrap();

    let state_dir = fs::canonicalize(state.path()).unwrap();
    let in_work = state.work().join(".rustup");
    fs::create_dir(&in_work).unwrap();

    for (run_id, rustup, starts) in [
        ("tools", &rustup, true),
        ("tools-owner", &owner, false),
        ("tools-state", &state_dir, false),
        ("tools-work", &in_work, false),
    ] {
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = Running(
            wrap(&state, &api, run_id, "5")
                .env("RUSTUP_HOME", rustup)
                .env("XDG_DATA_HOME", &data)
                .args(shell_out("env > env.txt"))
                .spawn()
                .unwrap(),
        );

        assert_eq!(wrapper.wait().success(), starts, "{run_id}");
        requests.join().unwrap();

        if starts {
            let env = agent_pairs(&state, run_id, "env.txt");
            assert_eq!(Path::new(&env["RUSTUP_HOME"]), rustup);
            assert_eq!(Path::new(&env["MISE_DATA_DIR"]), data.join("mise"));
        } else {
            // The agent could read all of the owner home or the state, or write the tool folder.
            let entries = needs::list(state.path()).unwrap();
            let entry = entries.iter().find(|entry| entry["run_id"] == run_id);
            assert_eq!(entry.unwrap()["kind"], NO_BOUNDARY, "{run_id}");
        }
    }
}

#[test]
fn copied_wrapper_starts_the_agent_in_its_built_in_profile() {
    let state = State::configured();
    let bin = state.owner().join("bin");
    fs::create_dir(&bin).unwrap();
    let bare = bin.join("flow-wrap");
    fs::copy(WRAP, &bare).unwrap();
    let script = format!(
        "{}; /bin/cat {}/config.json > leaked.txt",
        mark_started(),
        state.path().display()
    );

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap_with(bare.to_str().unwrap(), &state, &api, "copied", "5")
            .args(shell_out(&script))
            .spawn()
            .unwrap(),
    );

    assert!(!wrapper.wait().success());
    requests.join().unwrap();
    assert!(started(&state, "copied"));
    assert!(agent_file(&state, "copied", "leaked.txt").is_empty());
}

#[test]
fn command_cannot_set_a_profile_parameter() {
    let state = State::configured();
    let escaped = state.owner().join("escaped");
    let script = format!("/usr/bin/touch {}", escaped.display());

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "dash", "5")
            .args([cli::COMMAND_START, "-D", "WORK=/", "/bin/sh", "-c", &script])
            .spawn()
            .unwrap(),
    );

    assert!(!wrapper.wait().success());
    requests.join().unwrap();
    assert!(!escaped.exists(), "a -D in the command widened the profile");
}

#[test]
fn missing_or_silent_proxy_refuses_the_start() {
    // A listener that never accepts: the connect works, but no answer comes.
    let (_silent, silent_port) = listener();

    for (run_id, proxy, cause) in [
        (
            "no-agent-api-url",
            None,
            "config.json has no agent_api_url string",
        ),
        (
            "silent-proxy",
            Some(format!("http://127.0.0.1:{silent_port}")),
            "agent_api_url does not answer",
        ),
    ] {
        let state = State::configured();
        match proxy {
            Some(url) => state.set_config(|config| config["agent_api_url"] = json!(url)),
            None => state.remove_config("agent_api_url"),
        }

        let api = Api::new();
        let wrapper = wrap(&state, &api, run_id, "5");
        assert_refused(&state, &api, wrapper, NO_BOUNDARY, cause);
    }
}

/// The environment that a process started with, as any process of the owner can read it.
fn start_env(pid: i32) -> String {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut buffer = vec![0_u8; 1 << 20];
    let mut size = buffer.len();

    // SAFETY: the buffer holds `size` writable bytes and the name has three parts.
    let read = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };

    assert_eq!(read, 0);
    String::from_utf8_lossy(&buffer[..size]).into_owned()
}

#[test]
fn paperclip_secrets_leave_the_wrapper_start_environment() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    let release = copy(&state, "scrubbed").join("release");
    let script = format!(
        "{}; while [ ! -e release ]; do /bin/sleep 0.1; done",
        mark_started()
    );

    let mut wrapper = Running(
        wrap(&state, &api, "scrubbed", "30")
            .envs(SECRETS.map(|name| (name, "fixture-secret")))
            .args(shell(&script))
            .spawn()
            .unwrap(),
    );
    wait_started(&state, "scrubbed");

    let env = start_env(wrapper.0.id() as i32);
    fs::write(release, "").unwrap();
    assert!(wrapper.wait().success());
    requests.join().unwrap();

    assert!(env.contains("PAPERCLIP_RUN_ID=scrubbed"));
    for secret in SECRETS {
        assert!(
            !env.contains(secret),
            "{secret} is in the wrapper's start environment"
        );
    }
}

#[test]
fn proxy_check_holds_no_lock() {
    let state = State::configured();
    // A proxy that never answers keeps the wrapper in its 2 s proxy check.
    let (silent, silent_port) = listener();
    state.set_config(|config| {
        config["agent_api_url"] = json!(format!("http://127.0.0.1:{silent_port}"));
    });

    let api = Api::new();
    let requests = api.serve(6);
    let mut wrapper = Running(
        wrap(&state, &api, PARENT_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );
    let _connection = until(Instant::now() + WAIT, || silent.accept().ok());

    // A sibling child of the same lead can take the tree lock and the run lock meanwhile.
    let runs = runfile::dir(state.path());
    fs::create_dir_all(&runs).unwrap();
    for lock in [format!("{LEAD}.tree.lock"), format!("{PARENT_RUN}.lock")] {
        let taken = paperclip_flow::lock::exclusive(
            &runs.join(&lock),
            Instant::now() + Duration::from_millis(500),
        );
        assert!(taken.is_ok(), "{lock} was held across the proxy check");
    }

    assert_eq!(wrapper.wait().code(), Some(1));
    requests.join().unwrap();
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], NO_BOUNDARY);
}

#[test]
fn copy_is_made_before_the_run_lock() {
    let state = State::configured();
    let runs = runfile::dir(state.path());
    fs::create_dir_all(&runs).unwrap();
    let path = runfile::path(state.path(), "early-copy").unwrap();
    let held = runfile::LockedRun::acquire(path).unwrap();

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "early-copy", "10")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    // The copy is ready while the run lock is still held elsewhere.
    let copied = copy(&state, "early-copy").join(".git/HEAD");
    until(Instant::now() + WAIT, || copied.is_file().then_some(()));
    drop(held);

    assert!(wrapper.wait().success());
    requests.join().unwrap();
    assert!(started(&state, "early-copy"));
}
