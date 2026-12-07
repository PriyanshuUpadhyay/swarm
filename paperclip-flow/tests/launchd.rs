#![cfg(all(target_os = "macos", feature = "receiver"))]

mod common;

use common::TempDir;
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

const LAUNCHD: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/launchd.sh");

#[test]
fn launchd_help_prints_to_stdout_before_or_after_the_action() {
    for args in [&["--help"][..], &["install", "--help"], &["remove", "-h"]] {
        let help = launchd(args).output().unwrap();

        assert!(help.status.success(), "{args:?}: {:?}", help.stderr);
        assert!(help.stderr.is_empty(), "{args:?}");
        assert!(String::from_utf8_lossy(&help.stdout).starts_with("usage:"));
    }
}

#[test]
fn launchd_rejects_a_missing_home_argument() {
    let output = launchd(&["remove", "--home"]).output().unwrap();

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage:"));
}

#[test]
fn launchd_dry_run_installs_and_removes_credential_free_plists() {
    let scratch = TempDir::new();
    let home = scratch.path().join("Home & Flow");
    let mut config = common::base_config();
    config["paperclip_api_url"] = "http://127.0.0.1:3100".into();
    config["agent_api_url"] = "http://127.0.0.1:3199".into();
    write_config(&home, &config.to_string());
    install_flow_proxy(&home);

    let run = |action| {
        let output = launchd(&[action, "--dry-run", "--home"])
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

    let paths = ["flow-receiver", "flow-watchdog", "flow-proxy"].map(|job| {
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

/// The dry run reads config.json with the flow-proxy under the scratch home, as install does.
fn install_flow_proxy(home: &Path) {
    let bin = home.join(".swarm/flow-bin/bin");
    fs::create_dir_all(&bin).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_flow-proxy"), bin.join("flow-proxy")).unwrap();
}

fn write_config(home: &Path, text: &str) {
    let state = home.join(".swarm/flow");
    fs::create_dir_all(&state).unwrap();
    fs::write(state.join("config.json"), text).unwrap();
}

fn launchd(args: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg(LAUNCHD).args(args);
    command
}

fn plutil(args: &[&str], path: &Path) -> std::process::Output {
    Command::new("/usr/bin/plutil")
        .args(args)
        .arg(path)
        .output()
        .unwrap()
}
