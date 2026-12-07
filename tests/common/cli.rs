#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::Home;
use std::{
    ffi::OsStr,
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
};

impl Home {
    pub fn marked(name: &str) -> Self {
        let home = Self::new(name);
        let root = home.join(".swarm");
        checked(fs::create_dir(&root));
        checked(fs::write(root.join("swarm-home"), "swarm\n"));
        home
    }
}

/// Isolate the CLI from the owner's config, including the branch-specific dev home (ADR 0027).
pub fn clean(exe: impl AsRef<OsStr>, home: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .env_clear()
        .env("HOME", home)
        .env("SWARM_HOME", home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        );
    command
}

pub fn swarm_command(home: &Path, args: &[&str]) -> Command {
    let mut command = clean(env!("CARGO_BIN_EXE_swarm"), home);
    command.args(args);
    command
}

pub fn tool(home: &Path, name: &str, body: &str) {
    let bin = home.join("bin");
    checked(fs::create_dir_all(&bin));
    let path = bin.join(name);
    checked(fs::write(&path, format!("#!/bin/sh\n{body}\n")));
    checked(fs::set_permissions(path, fs::Permissions::from_mode(0o755)));
}

pub fn adapter(home: &Path, name: &str, verbs: &str) {
    let dir = home.join(".swarm/adapters");
    checked(fs::create_dir_all(&dir));
    checked(fs::write(dir.join(format!("{name}.conf")), verbs));
}

pub fn json(output: impl std::borrow::Borrow<Output>) -> serde_json::Value {
    let output = output.borrow();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    checked(serde_json::from_slice(&output.stdout))
}

pub(super) fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| panic!("{error:?}"))
}
