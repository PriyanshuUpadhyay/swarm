#![cfg(target_os = "macos")]

mod common;

use common::TempDir;
use serde_json::{Value, json};
use std::{path::Path, process::Command};

const LAUNCHD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/launchd.sh");

#[test]
fn launchd_help_prints_to_stdout_before_or_after_the_action() {
    for args in [&["--help"][..], &["install", "--help"], &["remove", "-h"]] {
        let help = Command::new("/bin/sh")
            .arg(LAUNCHD)
            .args(args)
            .output()
            .unwrap();

        assert!(help.status.success(), "{args:?}: {:?}", help.stderr);
        assert!(help.stderr.is_empty(), "{args:?}");
        assert!(String::from_utf8_lossy(&help.stdout).starts_with("usage:"));
    }
}

#[test]
fn launchd_rejects_a_missing_home_argument() {
    let output = Command::new("/bin/sh")
        .arg(LAUNCHD)
        .args(["remove", "--home"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage:"));
}

#[test]
fn launchd_dry_run_installs_and_removes_credential_free_plists() {
    let scratch = TempDir::new();
    let home = scratch.path().join("Home & Flow");

    let run = |action| {
        let output = Command::new("/bin/sh")
            .arg(LAUNCHD)
            .args([action, "--dry-run", "--home"])
            .arg(&home)
            .output()
            .unwrap();

        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    run("install");

    let paths = ["flow-receiver", "flow-watchdog"].map(|job| {
        let label = format!("io.github.priyanshuupadhyay.swarm.{job}");
        let path = home.join(format!("Library/LaunchAgents/{label}.plist"));
        let lint = plutil(&["-lint", "--"], &path);
        assert!(
            lint.status.success(),
            "{}",
            String::from_utf8_lossy(&lint.stderr)
        );

        let output = plutil(&["-convert", "json", "-o", "-", "--"], &path);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut args = vec![
            json!(home.join(".swarm/flow-bin/bin").join(job)),
            json!("--state-dir"),
            json!(home.join(".swarm/flow")),
        ];
        if job == "flow-watchdog" {
            args.push(json!("run"));
        }

        assert_eq!(doc["Label"], label);
        assert_eq!(doc["ProgramArguments"], json!(args));
        assert_eq!(doc["KeepAlive"], true);
        assert!(doc.get("EnvironmentVariables").is_none());
        path
    });

    run("remove");
    assert!(paths.iter().all(|path| !path.exists()));
}

fn plutil(args: &[&str], path: &Path) -> std::process::Output {
    Command::new("/usr/bin/plutil")
        .args(args)
        .arg(path)
        .output()
        .unwrap()
}
