#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::cli::checked;

pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args);
    for marker in swarm::task::AGENT_MARKERS {
        command.env_remove(marker);
    }
    let output = checked(command.output());
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

pub fn git_hub(dir: &Path, initial_file: &str, contents: &str) -> PathBuf {
    git(dir, &["init", "-q", "--bare", ".bare"]);
    let bare = dir.join(".bare");
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let main = dir.join("wt/main");
    let path = checked(main.to_str().ok_or(&main));
    git(
        &bare,
        &["worktree", "add", "-q", "--orphan", "-b", "main", path],
    );
    checked(fs::write(main.join(initial_file), contents));
    git(&main, &["add", initial_file]);
    git(&main, &["commit", "-qm", "initial"]);
    git(dir, &["clone", "-q", "--bare", ".bare", "origin.git"]);
    let origin = dir.join("origin.git");
    let path = checked(origin.to_str().ok_or(&origin));
    git(&main, &["remote", "add", "origin", path]);
    git(&main, &["fetch", "-q", "origin"]);
    git(&main, &["remote", "set-head", "origin", "main"]);
    main
}
