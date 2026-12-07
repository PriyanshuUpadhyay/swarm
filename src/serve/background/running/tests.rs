//! Tests for the running task counts.

use super::*;
use crate::serve::background::tests::{call, launch, notification};
use std::os::unix::process::CommandExt;

#[test]
fn an_idle_agent_with_a_running_shell_task_shows_working_until_the_task_ends() {
    let dir = std::env::temp_dir().join(format!("swarm-bg-mark-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let output = dir.join("b1.output");
    std::fs::write(&output, "still going\n").unwrap();
    let log = dir.join("session.jsonl");
    std::fs::write(
        &log,
        [
            call("t1", "Bash", json!({"command": "sleep 30", "description": "Sleep", "run_in_background": true})),
            launch("t1", json!({"backgroundTaskId": "b1"}), &format!("Command running in background with ID: b1. Output is being written to: {}. You will be notified.", output.display())),
        ]
        .concat(),
    )
    .unwrap();
    let sessions = json!({"s1": [{
        "id": "orchestrator", "pane": "%1", "alive": true, "state": "idle",
        "provider": "claude", "log": log.to_str().unwrap(),
    }]});
    let mut running = RunningTasks::default();

    let mut marked = sessions.clone();
    running.mark(&mut marked);
    let agent = &marked["s1"][0];
    assert_eq!(agent["background"], 1);
    assert_eq!(tree::AgentStatus::agent(agent), tree::AgentStatus::Working);

    let mut file = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
    std::io::Write::write_all(&mut file, notification("b1", "completed").as_bytes()).unwrap();
    let mut marked = sessions.clone();
    running.mark(&mut marked);
    let agent = &marked["s1"][0];
    assert!(agent.get("background").is_none());
    assert_eq!(tree::AgentStatus::agent(agent), tree::AgentStatus::Done);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pi_task_whose_process_group_is_gone_no_longer_runs() {
    let mut task = Task::new("pi", "proc_1", TaskKind::Shell, "dev", None, None);
    task.pid = Some(unsafe { libc::getpgrp() });
    assert!(still_running(&task));

    let mut child = std::process::Command::new("true")
        .process_group(0)
        .spawn()
        .unwrap();
    task.pid = Some(child.id() as i32);
    child.wait().unwrap();
    assert!(!still_running(&task));
}
