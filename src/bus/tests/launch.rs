// Provider launch argument tests.
use super::*;

#[test]
fn model_refusal_names_the_accounts_and_models_and_omits_empty_accounts() {
    let listed = model_refusal(
        Provider::Codex,
        "missing",
        Some("work"),
        &["personal".into(), "backup".into()],
        &["model-b".into(), "model-a".into()],
    );
    assert!(
        listed.contains("missing") && listed.contains("work"),
        "{listed}"
    );
    assert!(
        listed.contains("--account personal, --account backup"),
        "{listed}"
    );
    assert!(listed.contains("model-b, model-a"), "{listed}");
    let own_login = model_refusal(Provider::Claude, "missing", None, &[], &["opus".into()]);
    assert!(
        own_login.contains("missing") && own_login.contains("opus"),
        "{own_login}"
    );
    assert!(!own_login.contains("--account"), "{own_login}");
}

mod tests {
    use super::*;

    #[test]
    fn builds_each_provider_and_optional_flags() {
        let mut claude = role(Provider::Claude);
        claude.permission = Some("acceptEdits".into());
        let claude_args = argv(
            "orchestrator",
            "code.complex",
            &claude,
            "/home",
            std::path::Path::new("/"),
        )
        .unwrap();
        assert_eq!(
            claude_args[..7],
            [
                "claude",
                "--model",
                "model-1",
                "--effort",
                "high",
                "--permission-mode",
                "acceptEdits"
            ]
        );
        assert_eq!(
            claude_args[7..11],
            [
                "--disallowedTools",
                "AskUserQuestion",
                "--allowedTools",
                crate::question::CLAUDE_MCP_TOOL_NAME,
            ]
        );

        assert_eq!(claude_args[11], "--mcp-config");
        let mcp: serde_json::Value = serde_json::from_str(&claude_args[12]).unwrap();
        assert_eq!(
            mcp["mcpServers"][crate::question::MCP_SERVER_NAME]["args"],
            serde_json::json!(["mcp"])
        );

        assert_eq!(claude_args[13], "--settings");
        let settings: serde_json::Value = serde_json::from_str(&claude_args[14]).unwrap();
        assert!(
            settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .contains("session chair claude:")
        );

        let mut codex = role(Provider::Codex);
        codex.sandbox = Some("workspace-write".into());
        codex.approval = Some("never".into());
        let codex_args = argv(
            "coder",
            "coder",
            &codex,
            "/home x",
            std::path::Path::new("/"),
        )
        .unwrap();
        assert_eq!(
            codex_args[..15],
            [
                "codex",
                "--model",
                "model-1",
                "-c",
                "model_reasoning_effort=\"high\"",
                "-c",
                "check_for_update_on_startup=false",
                "-c",
                "allow_login_shell=false",
                "-c",
                "default_permissions=\"swarm-code\"",
                "-c",
                &format!(
                    r#"permissions.swarm-code={{extends=":workspace",filesystem={{":workspace_roots"={{".git"="write",".git/hooks"="read",".git/config"="read",".git/modules"="read",".codex"="read",".agents"="read"}},"/home x/.swarm"="write"}},network={{enabled=true,unix_sockets={{{}="allow"{}}}}}}}"#,
                    serde_json::to_string(&tmux_socket_dir(
                        std::env::var("TMUX_TMPDIR").ok().as_deref(),
                        unsafe { crate::hud::getuid() }
                    ))
                    .unwrap(),
                    pty_socket(
                        std::env::var("SWARM_PTY_HOST").ok().as_deref(),
                        None,
                        unsafe { crate::hud::getuid() }
                    )
                    .map(|pty| format!(r#",{}="allow""#, serde_json::to_string(&pty).unwrap()))
                    .unwrap_or_default()
                ),
                "--ask-for-approval",
                "never"
            ]
        );
        // After hooks come the swarm MCP server pair (`-c mcp_servers.swarm=...`) and the optional
        // summary pair, missing only when the machine's own config sets it.
        let mcp_at = 15 + 2 * CODEX_STATE_EVENTS.len();
        let env_vars = serde_json::to_string(&crate::question::MCP_ENV_VARS).unwrap();

        assert_eq!(codex_args[mcp_at], "-c");
        assert!(
            codex_args[mcp_at + 1].starts_with("mcp_servers.swarm={command=")
                && codex_args[mcp_at + 1].contains(&format!(
                    r#"args=["mcp"],env_vars={env_vars},tool_timeout_sec=86400}}"#
                )),
            "{}",
            codex_args[mcp_at + 1]
        );
        let fixed = mcp_at + 2;
        match codex_args.len() - fixed {
            0 => {}
            2 => assert_eq!(codex_args[fixed + 1], "model_reasoning_summary=\"auto\""),
            other => panic!("{other} extra Codex args"),
        }

        let mut agy = role(Provider::Agy);
        agy.permission = Some("skip".into());
        assert_eq!(
            argv("coder", "coder", &agy, "/home", std::path::Path::new("/")),
            Ok(vec![
                "agy",
                "--model",
                "model-1",
                "--effort",
                "high",
                "--dangerously-skip-permissions"
            ]
            .into_iter()
            .map(String::from)
            .collect())
        );
        agy.model = "default".into();
        agy.permission = Some("plan".into());
        assert_eq!(
            argv("coder", "coder", &agy, "/home", std::path::Path::new("/")),
            Ok(vec!["agy", "--effort", "high", "--mode", "plan"]
                .into_iter()
                .map(String::from)
                .collect())
        );
        agy.permission = None;
        let agy_args = argv("coder", "coder", &agy, "/home", std::path::Path::new("/")).unwrap();
        assert_eq!(
            agy_args,
            vec!["agy", "--effort", "high"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        );
        assert!(!agy_args.iter().any(|arg| arg.contains("SessionStart")));
        assert!(agy_takes_effort("gemini-3.8-flash"));
        assert!(!agy_takes_effort("claude-sonnet-4-6"));
        agy.model = "gemini-3.8-flash-high".into();
        assert_eq!(
            argv("coder", "coder", &agy, "/home", std::path::Path::new("/")),
            Ok(vec!["agy", "--model", "gemini-3.8-flash-high"]
                .into_iter()
                .map(String::from)
                .collect())
        );
    }

    #[test]
    fn pi_reports_its_state_by_osc_7501() {
        let mut pi = role(Provider::Pi);
        pi.model = "anthropic/claude-haiku-5-5".into();
        assert_eq!(
            argv("coder", "coder", &pi, "/home", std::path::Path::new("/")),
            Ok(vec![
                "env",
                "PI_PROGRAM_STATUS=1",
                "pi",
                "--model",
                "anthropic/claude-haiku-5-5",
                "--thinking",
                "high"
            ]
            .into_iter()
            .map(String::from)
            .collect())
        );
        pi.model = "default".into();
        assert_eq!(
            argv("coder", "coder", &pi, "/home", std::path::Path::new("/")).unwrap()[3..],
            ["--thinking", "high"]
        );
        assert!(extra_args(Provider::Pi, &strings(&["--thinking", "max"]), false).is_err());
        assert!(extra_args(Provider::Pi, &strings(&["--session-id", "x"]), false).is_err());
        // Launch keeps the configured skills and controls which extensions Pi may load.
        for flag in ["--extension", "-e", "--no-skills", "-ns"] {
            assert!(
                extra_args(Provider::Pi, &strings(&[flag]), false).is_err(),
                "{flag}"
            );
        }
        // The app finds a pi log by its fixed id under pi's own session folder (ADR 0086).
        for flag in [
            "--no-session",
            "--session-dir=/x",
            "--continue",
            "-c",
            "--resume",
            "-r",
            "--fork",
        ] {
            assert!(
                extra_args(Provider::Pi, &strings(&[flag]), false).is_err(),
                "{flag}"
            );
        }
        assert!(extra_args(Provider::Pi, &strings(&["--name", "x"]), false).is_ok());
        assert!(
            extra_args(
                Provider::Pi,
                &strings(&["--name", "x", "--no-session"]),
                false
            )
            .is_err()
        );
    }

    /// `--force` lets a role's own flag through to the CLI (ADR 0163).
    #[test]
    fn force_lets_an_owned_flag_into_the_launch_args() {
        assert!(extra_args(Provider::Pi, &strings(&["--no-skills"]), false).is_err());
        assert_eq!(
            extra_args(Provider::Pi, &strings(&["--no-skills"]), true).unwrap(),
            strings(&["--no-skills"])
        );
    }

    /// Guard: the model, effort and pi's session flags stay launch's own, also with `--force`, so
    /// the stored run and the chat log id stay true.
    #[test]
    fn force_still_refuses_the_locked_flags() {
        for (provider, flag) in [
            (Provider::Pi, "--session-id"),
            (Provider::Claude, "--model"),
        ] {
            let error = extra_args(provider, &strings(&[flag, "x"]), true).unwrap_err();
            assert!(error.contains("also with --force"), "{error}");
        }
    }

    #[test]
    fn every_launched_agent_reports_state_through_swarm_hook() {
        let claude_command = state_hook_command(Provider::Claude).unwrap();
        assert!(claude_command.starts_with('\'') && claude_command.ends_with("' hook claude"));
        for agent in ["orchestrator", "coder"] {
            let args = argv(
                agent,
                "coder",
                &role(Provider::Claude),
                "/home",
                std::path::Path::new("/"),
            )
            .unwrap();
            assert_eq!(args.iter().filter(|arg| *arg == "--settings").count(), 1);
            let at = args.iter().position(|arg| arg == "--settings").unwrap();
            let settings: serde_json::Value = serde_json::from_str(&args[at + 1]).unwrap();
            for event in CLAUDE_STATE_EVENTS {
                let timeout = if event == "PermissionRequest" {
                    crate::permission::HOOK_TIMEOUT_SECONDS
                } else {
                    STATE_HOOK_TIMEOUT
                };
                assert_eq!(
                    settings["hooks"][event],
                    serde_json::json!([{"hooks": [{"type": "command", "command": claude_command, "timeout": timeout}]}]),
                    "{agent} {event}"
                );
            }
            let start: Vec<&str> = settings["hooks"]["SessionStart"]
                .as_array()
                .unwrap()
                .iter()
                .map(|group| group["hooks"][0]["command"].as_str().unwrap())
                .collect();
            let chair = chair_hook_command(Provider::Claude).unwrap();
            let expected = if agent == "orchestrator" {
                vec![chair.as_str(), claude_command.as_str()]
            } else {
                vec![claude_command.as_str()]
            };
            assert_eq!(start, expected, "{agent} SessionStart");
        }

        let hook_args = |agent: &str| {
            let args = argv(
                agent,
                "coder",
                &role(Provider::Codex),
                "/home",
                std::path::Path::new("/"),
            )
            .unwrap();
            args.windows(2)
                .filter(|pair| pair[0] == "-c" && pair[1].starts_with("hooks."))
                .map(|pair| pair[1].clone())
                .collect::<Vec<_>>()
        };
        let coder = hook_args("coder");
        assert_eq!(coder, hook_args("reviewer"));
        let codex_command = serde_json::to_string(&shared_hook_command("codex")).unwrap();
        assert_eq!(
            coder,
            CODEX_STATE_EVENTS
                .map(|event| format!(
                    "hooks.{event}=[{{hooks=[]}},{{hooks=[{{type=\"command\",command={codex_command},timeout=3}}]}}]"
                ))
                .to_vec()
        );
    }

    #[test]
    fn validates_agent_ids() {
        assert!(valid_agent_id("coder-1"));
        assert!(!valid_agent_id("Coder-1"));
        assert!(!valid_agent_id("-coder"));
        assert!(!valid_agent_id(&"a".repeat(41)));
    }

    #[test]
    fn finds_the_command_model_and_checks_it_against_the_catalog() {
        let command = |args: &[&str]| args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>();
        assert_eq!(
            command_model(&command(&[
                "claude", "--model", "opus[1m]", "--effort", "high"
            ])),
            Some("opus")
        );
        assert_eq!(
            command_model(&command(&["codex", "-m", "gpt-6-sol"])),
            Some("gpt-6-sol")
        );
        assert_eq!(
            command_model(&command(&["codex", "--model=gpt-6-luna"])),
            Some("gpt-6-luna")
        );
        assert_eq!(
            command_model(&command(&["agy", "--", "--model", "x"])),
            None
        );
    }
}
