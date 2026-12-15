// Provider launch profiles and host contract tests.

use super::*;

/// A non-chat role takes a one-off `--model` and `--effort` on its first runner's provider, and
/// the agent row keeps that model and effort with the role as its profile (ADR 0163).
#[test]
fn a_non_chat_role_launches_with_a_one_off_model_and_effort() {
    let home = scratch("role-one-off");
    let env = trust_session(&home);
    let env: Vec<(&str, &str)> = env
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let output = swarm(
        &home,
        &env,
        &[
            "launch",
            "seat",
            "review.deep",
            "--model",
            "gpt-6-sol",
            "--effort",
            "low",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let listed = swarm(&home, &env, &["agents", "--json"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let seat = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "seat")
        .unwrap();
    assert_eq!(seat["profile"], "review.deep");
    assert_eq!(seat["runner"], "codex/gpt-6-sol/low");
    assert_eq!(seat["model"], "gpt-6-sol");
    assert_eq!(seat["effort"], "low");
}

#[test]
fn a_codex_chair_is_named_at_launch_and_its_log_gives_the_thread_id() {
    let home = scratch("codex-chair");
    tool(&home, "codex", "true");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/tmux-swarm.conf"),
        "self = printf chair\nspawn = printf pane\nring = true\nlist = true\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let app = [("SWARM_ADAPTER", "tmux-swarm")];
    let session = swarm(&home, &app, &["session", "new", "lane"]);
    assert!(session.status.success(), "{}", stderr(&session));
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let env = [
        ("SWARM_ADAPTER", "tmux-swarm"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let cwd = home.join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let output = swarm(
        &home,
        &env,
        &[
            "launch",
            "orchestrator",
            "chat",
            "--provider",
            "codex",
            "--model",
            "gpt-6-luna",
            "--cwd",
            &cwd,
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let chair = || {
        let sessions = swarm(&home, &[], &["sessions", "--json"]);
        let sessions: serde_json::Value = serde_json::from_slice(&sessions.stdout).unwrap();
        sessions["sessions"][0].clone()
    };
    assert_eq!(chair()["chair_provider"], "codex");
    assert!(chair()["chair_id"].is_null());

    let thread = "01a14385-ff51-7000-8000-000000000001";
    let log = home.join(format!("rollout-2026-10-16T12-33-37-{thread}.jsonl"));
    std::fs::write(&log, "").unwrap();
    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    swarm::store::set_chair_log(&connection, &session, &log).unwrap();
    assert_eq!(chair()["chair_provider"], "codex");
    assert_eq!(chair()["chair_id"], thread);
}

fn codex_chair_recording_keys(home: &Path) -> [(&'static str, String); 3] {
    let env = trust_session(home);
    launch_in(home, &env, "orchestrator", "review.deep", home);
    crate::common::cli::adapter(
        home,
        "fake",
        "self = printf chair\nspawn = printf pane\nlist = printf pane\nclose = true\n\
         capture = if test -f \"$HOME/status\"; then code=$(cat \"$HOME/status\"); \
         rm \"$HOME/status\"; exit \"$code\"; fi; cat \"$HOME/history\"\n\
         screen = cat \"$HOME/screen\"\n\
         ring = printf '%s\\n' \"$SWARM_TEXT\" Enter >> \"$HOME/keys\"\n\
         key = printf '%s\\n' \"$SWARM_KEY\" >> \"$HOME/keys\"\n",
    );
    std::fs::write(home.join("keys"), "").unwrap();
    env
}

fn assert_hook_refusal(home: &Path, case: &str, refused: Output) {
    let keys = std::fs::read_to_string(home.join("keys")).unwrap();
    assert_eq!(keys, "", "{case}");
    let error = stderr(&refused);
    assert!(!refused.status.success(), "{case}");
    assert!(error.to_lowercase().contains("hook"), "{case}: {error}");
}

fn check_clipped_hook_choices(home: &Path, rows: &str, send: &impl Fn() -> Output) {
    // A short pane can lose choice 1. Neither remaining cursor is a composer.
    let tail = rows.lines().skip(5).collect::<Vec<_>>().join("\n");
    let second = tail.replacen("  2.", "› 2.", 1);
    std::fs::write(home.join("history"), format!("{rows}\n› Ask")).unwrap();
    std::fs::write(home.join("screen"), &second).unwrap();
    std::fs::write(home.join("status"), "1").unwrap();
    assert_hook_refusal(home, &second, send());

    let last = tail.split_once('\n').unwrap().1.replacen("  3.", "› 3.", 1);
    std::fs::write(home.join("history"), &last).unwrap();
    std::fs::write(home.join("screen"), &last).unwrap();
    assert_hook_refusal(home, &last, send());
}

fn check_hook_frames(home: &Path, rows: &str, send: &impl Fn() -> Output) {
    let clipped = rows.split_once('\n').unwrap().1;
    for frame in [clipped, &format!("$ codex\n{rows}"), rows] {
        std::fs::write(home.join("screen"), frame).unwrap();
        std::fs::write(home.join("history"), frame).unwrap();
        assert_hook_refusal(home, frame, send());
    }

    // A failed or empty first capture hides the hooks. The next capture sees a composer.
    std::fs::write(home.join("history"), format!("{rows}\n› Ask")).unwrap();
    for (status, case) in [("1", "failed capture"), ("0", "empty capture")] {
        std::fs::write(home.join("status"), status).unwrap();
        assert_hook_refusal(home, case, send());
    }
}

fn check_clipped_codex_trust(tail: &str) {
    let home = scratch("type-codex-trust");
    let env = codex_chair_recording_keys(&home);
    let app = env.each_ref().map(|(key, value)| (*key, value.as_str()));
    let send = || swarm_input(&home, &app, &["type", "orchestrator"], Some("1"));
    let keys = || std::fs::read_to_string(home.join("keys")).unwrap();
    std::fs::write(home.join("history"), "").unwrap();
    std::fs::write(home.join("screen"), tail).unwrap();
    let sent = send().status.success();
    assert_eq!((sent, keys()), (false, String::new()), "{tail}");

    let composer = format!("{tail}\n› Ask");
    std::fs::write(home.join("history"), &composer).unwrap();
    std::fs::write(home.join("screen"), &composer).unwrap();
    assert!(send().status.success());
    assert_eq!(keys(), "1\nEnter\n");
}

#[test]
fn a_first_message_cannot_answer_clipped_codex_folder_trust() {
    check_clipped_codex_trust("› 2. Back to Agent Command Center\n\nenter continue · esc back");
    check_clipped_codex_trust("› 2. Quit\n\nenter continue · esc quit");
}

#[test]
fn a_first_message_cannot_answer_codex_hook_review() {
    let home = scratch("type-codex-hooks");
    let rows = include_str!("../fixtures/screens/codex-hooks-review.txt");
    let env = codex_chair_recording_keys(&home);
    let app = env.each_ref().map(|(key, value)| (*key, value.as_str()));
    let send = || swarm_input(&home, &app, &["type", "orchestrator"], Some("2"));
    check_clipped_hook_choices(&home, rows, &send);
    check_hook_frames(&home, rows, &send);

    std::fs::write(home.join("screen"), format!("{rows}\n› Ask")).unwrap();
    assert!(send().status.success());
    let keys = std::fs::read_to_string(home.join("keys")).unwrap();
    assert_eq!(keys, "2\nEnter\n");
}

/// The owner's send starts a turn, so the agent lists as working at once, not when its own first
/// report comes a second or two later.
#[test]
fn a_typed_prompt_marks_the_agent_working_at_once() {
    let home = scratch("type-working");
    tool(&home, "codex", "true");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/tmux-swarm.conf"),
        // An idle Codex input box, so the send does not wait for one to draw.
        "self = printf chair\nspawn = printf pane\nring = true\nlist = printf pane\nclose = true\ncapture = printf '› Ask'\n",
    )
    .unwrap();
    let app = [("SWARM_ADAPTER", "tmux-swarm")];
    let session = swarm(&home, &app, &["session", "new", "lane"]);
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let env = [
        ("SWARM_ADAPTER", "tmux-swarm"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let cwd = home.join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let launched = swarm(
        &home,
        &env,
        &[
            "launch",
            "orchestrator",
            "chat",
            "--provider",
            "codex",
            "--model",
            "m",
            "--cwd",
            &cwd,
        ],
    );
    assert!(launched.status.success(), "{}", stderr(&launched));
    let mut typed = Command::new(env!("CARGO_BIN_EXE_swarm"));
    typed
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .envs(app)
        .env("SWARM_SESSION_ID", &session)
        .current_dir(&home)
        .args(["type", "orchestrator"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = typed.spawn().unwrap();
    std::io::Write::write_all(&mut child.stdin.take().unwrap(), b"hello").unwrap();
    let typed = child.wait_with_output().unwrap();
    assert!(typed.status.success(), "{}", stderr(&typed));
    let listed = swarm(&home, &env, &["agents", "--json"]);
    assert!(listed.status.success(), "{}", stderr(&listed));
    let listed: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let chair = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == "orchestrator")
        .unwrap();
    assert_eq!(chair["state"], "working", "{listed}");
    // Nothing is written, so the agent's own report decides the state.
    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    let state: Option<String> = connection
        .query_row(
            "SELECT state FROM agent WHERE session_id = ?1 AND id = 'orchestrator'",
            [&session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(state, None);
}

/// tmux answers no OSC 7501 probe, so on an adapter whose pane feeds `swarm status-feed`, a CLI
/// that sends reports runs under `swarm pty`, which answers it; Codex sends none (ADR 0123).
#[test]
fn a_feed_pane_runs_claude_agy_and_pi_under_swarm_pty_and_codex_bare() {
    let home = scratch("pty-wrap");
    for cli in ["claude", "codex", "agy", "pi"] {
        tool(&home, cli, "true");
    }
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/tmux-swarm.conf"),
        "self = printf chair\nspawn = : \"$SWARM_FEED\"; printf pane\nring = true\nlist = true\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let app = [("SWARM_ADAPTER", "tmux-swarm")];
    let session = swarm(&home, &app, &["session", "new", "lane"]);
    assert!(session.status.success(), "{}", stderr(&session));
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let env = [
        ("SWARM_ADAPTER", "tmux-swarm"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let cwd = home.join("repo");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    for (seat, provider, model) in [
        ("seat-claude", "claude", "opus"),
        ("seat-codex", "codex", "gpt-6-luna"),
        ("seat-agy", "agy", "flash"),
        ("seat-pi", "pi", "anthropic/claude-haiku-5-5"),
    ] {
        let output = swarm(
            &home,
            &env,
            &[
                "launch",
                seat,
                "chat",
                "--provider",
                provider,
                "--model",
                model,
                "--cwd",
                &cwd,
            ],
        );
        assert!(output.status.success(), "{seat}: {}", stderr(&output));
        let script =
            std::fs::read_to_string(home.join(format!(".swarm/runs/{session}/{seat}.sh"))).unwrap();
        // An account seat runs `env ... -- <cli>`, so the wrapped part must name this CLI.
        let wrapped = script
            .split_once("'pty' '--' ")
            .is_some_and(|(_, rest)| rest.contains(&format!("'{provider}' '--model'")));
        assert_eq!(wrapped, provider != "codex", "{seat}: {script}");
        assert_eq!(
            script.contains("'PI_PROGRAM_STATUS=1'"),
            provider == "pi",
            "{seat}: {script}"
        );
    }
}
