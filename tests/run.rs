mod common;

use common::{
    Home,
    cli::{swarm_command, tool},
};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

#[path = "run/execution.rs"]
mod execution;
#[path = "run/model_usage.rs"]
mod model_usage;
#[path = "run/selection.rs"]
mod selection;

fn fixture(name: &str) -> Home {
    let home = Home::marked(name);
    for directory in [
        ".claude/.profiles/work",
        ".claude/.profiles/personal",
        ".codex-work",
        ".codex-personal",
    ] {
        std::fs::create_dir_all(home.join(directory)).unwrap();
    }
    tool(
        &home,
        "claude",
        r#"if [ "$*" = 'auth status' ]; then
case "$CLAUDE_CONFIG_DIR" in */personal) echo '{"loggedIn":false}';; *) echo '{"loggedIn":true}';; esac
else
/usr/bin/env > "$HOME/child-env"
printf '%s\0' "$@" > "$HOME/child-args"
printf '%s' "$$" > "$HOME/child-pid"
printf 'child stdout\n'
printf 'child stderr\n' >&2
fi"#,
    );
    tool(
        &home,
        "codex",
        &format!(
            r#"if [ "$*" = 'app-server --listen stdio://' ]; then
{}
else
/usr/bin/env > "$HOME/child-env"
printf '%s\0' "$@" > "$HOME/child-args"
fi"#,
            include_str!("fixtures/accounts/work-app-server.sh")
        ),
    );
    home
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut command = swarm_command(home, args);
    // Long enough for fake CLIs on a loaded Mac.
    command
        .current_dir(home)
        .env("SWARM_TEST_ACCOUNT_PICK_MS", "30000");
    command
}

fn env(home: &Path) -> String {
    std::fs::read_to_string(home.join("child-env")).unwrap()
}

#[test]
fn a_named_pick_reads_every_account_within_the_pick_deadline() {
    let home = fixture("slow-logins");
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(home.join(format!(".codex-{name}"))).unwrap();
    }
    // Each login read takes 0.25 s, so five reads in a row pass the 1 s pick deadline.
    tool(
        &home,
        "codex",
        &format!(
            "sleep 0.25\n{}",
            include_str!("fixtures/accounts/work-app-server.sh")
        ),
    );
    for name in ["work", "a", "b", "c"] {
        let output = command(
            &home,
            &[
                "accounts",
                "pick",
                "--provider",
                "codex",
                "--account",
                name,
                "--json",
            ],
        )
        .env("SWARM_TEST_ACCOUNT_PICK_MS", "1000")
        .output()
        .unwrap();
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
