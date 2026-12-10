mod common;

use std::process::Command;

/// Guard: `drop --force` skips the check for work that main lacks, so an agent's shell must
/// not run it (ADR 0173).
#[test]
fn an_agent_shell_cannot_force_a_drop() {
    let home = common::Home::new("task-drop");
    let root = home.join(".swarm");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("swarm-home"), "swarm\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .current_dir(&*home)
        .env("SWARM_HOME", &*home)
        .env("SWARM_AGENT_ID", "coder")
        .args(["task", "drop", "fix-x", "--force"])
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("ask the owner to run `swarm task drop fix-x --force`"),
        "{stderr}"
    );
}

/// Regression: in an agent shell, `swarm task drop` routes through `<swarm home>/drops/` instead
/// of running `wt remove` inline, and refuses dropping another session's task.
#[test]
fn an_agent_shell_routes_task_drop_through_the_server_queue() {
    let dir = common::Home::new("task-drop-queue");
    let main = common::git::git_hub(&dir, "a.txt", "a\n");
    let branch = "swarm/clean";
    let worktree = dir.join("wt/clean");

    common::git::git(
        &dir.join(".bare"),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            branch,
            worktree.to_str().unwrap(),
            "main",
        ],
    );

    let home = dir.join("home");
    let root = home.join(".swarm");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("swarm-home"), "swarm\n").unwrap();
    let (task, _) = swarm::task::record_chat(&root, &worktree, Some("sess-1".into())).unwrap();

    // Another session in another folder cannot drop this task.
    let denied = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .current_dir(&main)
        .env("SWARM_HOME", &home)
        .env("SWARM_AGENT_ID", "orchestrator")
        .env("SWARM_SESSION_ID", "sess-other")
        .args(["task", "drop", branch])
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("own task"),
        "{}",
        String::from_utf8_lossy(&denied.stderr)
    );

    // Pre-populate an in-flight `.taking` marker and completed `.result.json` so the CLI takes
    // the server result deterministically with zero timers or external `wt` calls.
    let drops = root.join("drops");
    std::fs::create_dir_all(&drops).unwrap();
    let req_key = swarm::task::key(&task.repo, &task.branch);
    let result_file = drops.join(format!("{req_key}.result.json"));
    std::fs::write(drops.join(format!("{req_key}.taking")), "{}\n").unwrap();
    std::fs::write(
        &result_file,
        serde_json::json!({"ok": true, "dropped": branch, "path": task.path}).to_string(),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .current_dir(&worktree)
        .env("SWARM_HOME", &home)
        .env("SWARM_AGENT_ID", "orchestrator")
        .env("SWARM_SESSION_ID", "sess-1")
        .args(["task", "drop", branch])
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("Dropped swarm/clean"), "{stdout}");
    assert!(!result_file.exists(), "CLI should consume result.json");
    assert!(
        worktree.is_dir(),
        "CLI routed to server queue instead of removing worktree inline"
    );
}
