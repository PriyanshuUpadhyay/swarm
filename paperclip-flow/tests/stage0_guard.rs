#![cfg(target_os = "macos")]

mod common;

use common::TempDir;
use std::{fs, os::unix::fs::symlink, process::Command};

const RUN_SH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/checks/run.sh");

/// Each case links one place outside the scratch root: its name, the link, and the refusal.
const CASES: [(&str, &str, &str); 5] = [
    (
        "home",
        "tmp/stage0/home",
        "/tmp/stage0/home is not inside the scratch folder",
    ),
    (
        "database",
        "tmp/stage0/data/instances/default/db",
        "/tmp/stage0/data/instances/default/db is not inside the scratch folder",
    ),
    (
        "key-file",
        "tmp/stage0/data/instances/default/secrets/master.key",
        "/tmp/stage0/data/instances/default/secrets/master.key is not inside the scratch folder",
    ),
    ("root", "tmp/stage0", "/tmp/stage0 is a symlink"),
    ("tmp", "tmp", "/tmp/stage0 is not inside the repo"),
];

/// The scratch Paperclip runs outside any sandbox, so run.sh refuses before it makes anything
/// when the scratch root, or a folder that the server gets, leads outside the scratch root.
#[test]
fn run_sh_refuses_a_scratch_folder_that_resolves_outside_the_scratch_root() {
    for (case, link, cause) in CASES {
        let repo = TempDir::new();
        let checks = repo.path().join("paperclip-flow/checks");
        fs::create_dir_all(&checks).unwrap();
        fs::copy(RUN_SH, checks.join("run.sh")).unwrap();

        let outside = TempDir::new();
        let link = repo.path().join(link);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(outside.path(), &link).unwrap();

        let output = Command::new("/bin/bash")
            .arg(checks.join("run.sh"))
            .arg("start")
            .output()
            .unwrap();

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{case}: {stderr}");
        assert!(stderr.contains("Refusing to run"), "{case}: {stderr}");
        assert!(stderr.contains(cause), "{case}: {stderr}");
        assert!(
            fs::read_dir(outside.path()).unwrap().next().is_none(),
            "{case}: the guard must run before anything is made"
        );
    }
}
