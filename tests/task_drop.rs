use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn hub_fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("swarm-task-drop-{name}-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(dir).unwrap();
    let script = "git init -q --bare .bare && git -C .bare symbolic-ref HEAD refs/heads/main \
        && git --git-dir=.bare worktree add -q --orphan -b main wt/main \
        && echo a > wt/main/a.txt && git -C wt/main add a.txt \
        && git -C wt/main -c user.email=t@t -c user.name=t commit -q -m a \
        && git --git-dir=.bare worktree add -q -b swarm/clean wt/clean main";
    let status = Command::new("/bin/sh")
        .args(["-c", script])
        .current_dir(&dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .unwrap();
    assert!(status.success(), "{script}");
    dir
}

/// Worktrunk itself, not a wrapper on PATH that may refuse a hub in a temp folder.
fn real_wt() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [
        home.join(".cargo/bin/wt"),
        PathBuf::from("/opt/homebrew/bin/wt"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

/// Guard: `drop --force` skips the check for work that main lacks, so an agent's shell must
/// not run it (ADR 0173).
#[test]
fn an_agent_shell_cannot_force_a_drop() {
    let home = std::env::temp_dir().join(format!("swarm-task-drop-{}", uuid::Uuid::now_v7()));
    let root = home.join(".swarm");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("swarm-home"), "swarm\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .current_dir(&home)
        .env("SWARM_HOME", &home)
        .env("SWARM_AGENT_ID", "coder")
        .args(["task", "drop", "fix-x", "--force"])
        .output()
        .unwrap();
    std::fs::remove_dir_all(&home).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("ask the owner to run `swarm task drop fix-x --force`"),
        "{stderr}"
    );
}

/// Regression: in an agent shell, `swarm task drop` queues a request under `<swarm home>/drops/`
/// for `serve_landings` rather than running `wt remove` inside the agent's sandbox.
#[test]
fn an_agent_shell_routes_task_drop_through_the_server_queue() {
    let Some(wt) = real_wt() else {
        eprintln!("skipped: Worktrunk is not installed");
        return;
    };
    let dir = hub_fixture("server-route");
    let home = dir.join("home");
    let root = home.join(".swarm");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("swarm-home"), "swarm\n").unwrap();
    let worktree = dir.join("wt/clean");
    swarm::task::record_chat(&root, &worktree, None).unwrap();

    // Serve drop requests from another thread once the CLI queues one in `drops/`.
    let server_root = root.clone();
    let server_wt = wt.clone();
    let server = std::thread::spawn(move || {
        let drops = server_root.join("drops");
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let queued = std::fs::read_dir(&drops).ok().is_some_and(|mut entries| {
                entries.any(|entry| {
                    entry
                        .ok()
                        .and_then(|e| e.path().extension().map(|ext| ext == "json"))
                        .unwrap_or(false)
                })
            });
            if queued {
                swarm::task::serve_landings(&server_root, &server_wt);
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    });

    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .current_dir(&worktree)
        .env("SWARM_HOME", &home)
        .env("SWARM_AGENT_ID", "orchestrator")
        .env("HOME", &home)
        .args(["task", "drop", "swarm/clean"])
        .output()
        .unwrap();
    let served = server.join().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        served,
        "expected agent drop to queue a request in drops/ for the server; stdout={stdout} stderr={stderr}"
    );
    assert!(output.status.success(), "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("Dropped swarm/clean"), "{stdout}");
    assert!(!Path::new(&worktree).exists());
    let _ = std::fs::remove_dir_all(&dir);
}
