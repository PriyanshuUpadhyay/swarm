//! Tests for CLI spawn.

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    #[test]
    fn a_pi_replacement_keeps_its_log_identity_when_its_pane_exits() {
        let root = swarm::paths::scratch("pi-exit-id").unwrap();
        let session = uuid::Uuid::now_v7().to_string();
        std::fs::create_dir_all(root.join("runs").join(&session)).unwrap();
        let launch = uuid::Uuid::now_v7().to_string();
        staged::commit_handoff(&root, &session, CODER, "%2", Some(&launch), || Ok(())).unwrap();

        assert_eq!(pi_worker_id(&root, &session, CODER, "%2"), launch);
        assert_eq!(pi_worker_id(&root, &session, CODER, ""), launch);
        assert_eq!(
            pi_worker_id(&root, &session, CODER, "%1"),
            format!("{session}-{CODER}")
        );

        let next = uuid::Uuid::now_v7().to_string();
        let failed = staged::commit_handoff(&root, &session, CODER, "%3", Some(&next), || {
            Err("worker log changed".into())
        });
        assert!(failed.is_err());
        assert_eq!(pi_worker_id(&root, &session, CODER, ""), launch);
        assert_eq!(
            pi_worker_id(&root, &session, CODER, "%3"),
            format!("{session}-{CODER}")
        );
        assert!(!handoff_held(&root, &session, CODER, "%3"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_session_link_names_a_cellar_swarm_through_opt() {
        let root = std::env::temp_dir().join(format!("swarm-bin-opt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Cellar/swarm/0.0.9/bin")).unwrap();
        std::fs::write(root.join("Cellar/swarm/0.0.9/bin/swarm"), "").unwrap();
        std::fs::create_dir_all(root.join("opt")).unwrap();
        std::os::unix::fs::symlink("../Cellar/swarm/0.0.9", root.join("opt/swarm")).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let exe = root.join("Cellar/swarm/0.0.9/bin/swarm");
        let dir = swarm_bin(&root, "0199a000-0000-7000-8000-000000000001", &exe).unwrap();
        assert_eq!(
            std::fs::read_link(dir.join("swarm")).unwrap(),
            root.join("opt/swarm/bin/swarm")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_run_script_refuses_an_agent_id_that_leaves_runs() {
        let root =
            std::env::temp_dir().join(format!("swarm-script-escape-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let session = "0199a000-0000-7000-8000-000000000001";
        for bad in ["../../x", "../x", "a/b", "X", ""] {
            assert!(script_line(&root, session, bad, "true").is_err(), "{bad}");
        }
        assert!(script_line(&root, "../session", "coder", "true").is_err());
        assert!(!root.join("x.sh").exists() && !root.parent().unwrap().join("x.sh").exists());
        assert!(!root.join("runs").exists());
        let line = script_line(&root, session, "coder", "true").unwrap();
        assert!(
            line.ends_with(&format!("runs/{session}/coder.sh'")),
            "{line}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_long_command_is_rung_as_a_short_line_that_sources_it() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("swarm-script-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let session = "0199a000-0000-7000-8000-000000000001";
        let command = format!("'claude' '--settings' '{}'", "x".repeat(2000));

        let line = script_line(&root, session, CODER, &command).unwrap();
        let script = root.join(format!("runs/{session}/{CODER}.sh"));
        assert_eq!(line, format!(". '{}'", script.display()));
        assert!(line.len() < 256);
        assert_eq!(
            std::fs::read_to_string(&script).unwrap(),
            format!("{command}\n")
        );
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&script), 0o600);
        assert_eq!(mode(script.parent().unwrap()), 0o700);

        std::fs::write(&script, "echo ran\n").unwrap();
        let shell = std::process::Command::new("sh")
            .args(["-c", &format!("{line}; echo after")])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&shell.stdout), "ran\nafter\n");
    }

    #[test]
    fn a_failed_adapter_spawn_rolls_back_the_agent() {
        let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            None,
            None,
        )
        .unwrap();
        let failed = swarm::adapter::parse(
            "failed",
            "self = true\nspawn = echo refused >&2; exit 1\nring = true\nlist = true\nclose = true\ncapture = true\n",
        )
        .unwrap();

        assert!(
            register_spawned_pane(
                &connection,
                &failed,
                &session,
                CODER,
                "coder",
                None,
                &[],
                None,
                || Ok(None),
            )
            .is_err()
        );
        assert!(
            swarm::store::agents(&connection, &session)
                .unwrap()
                .is_empty()
        );

        let working = swarm::adapter::parse(
            "working",
            "self = true\nspawn = printf '%s' '%2'\nring = true\nlist = true\nclose = true\ncapture = true\n",
        )
        .unwrap();
        assert_eq!(
            register_spawned_pane(
                &connection,
                &working,
                &session,
                CODER,
                "coder",
                None,
                &[],
                None,
                || Ok(None),
            )
            .unwrap()
            .0,
            "%2"
        );
    }

    #[test]
    fn a_pi_or_agy_chair_resumes_too() {
        let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        for (provider, kind) in [("pi", Provider::Pi), ("agy", Provider::Agy)] {
            let session = swarm::store::create_session(
                &connection,
                TalkMode::Lane,
                std::path::Path::new("/test"),
                Some((provider, "id-1")),
                None,
            )
            .unwrap();
            assert_eq!(
                resume_target(&connection, &session).unwrap(),
                (kind, "id-1".to_string())
            );
        }
    }

    #[test]
    fn a_resumed_chair_takes_back_its_ended_row() {
        let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            Some(("codex", "thread")),
            None,
        )
        .unwrap();
        swarm::store::add_agent(&connection, &session, "orchestrator", "orchestrator").unwrap();
        assert_eq!(
            resume_target(&connection, &session).unwrap(),
            (Provider::Codex, "thread".to_string())
        );
        let adapter = |spawn: &str| {
            swarm::adapter::parse(
                "fake",
                &format!("self = true\nspawn = {spawn}\nring = true\nlist = true\nclose = true\ncapture = true\n"),
            )
            .unwrap()
        };
        let register = |adapter: &swarm::adapter::Adapter, id: &str| {
            register_spawned_pane(
                &connection,
                adapter,
                &session,
                id,
                "chat",
                None,
                &[],
                None,
                || Ok(None),
            )
        };
        let failed = adapter("exit 1");
        assert!(register(&failed, "orchestrator").is_err());
        let rows = swarm::store::agents(&connection, &session).unwrap();
        assert_eq!(rows.len(), 1, "a failed resume keeps the ended row");
        assert_eq!(
            register(&adapter("printf '%s' '%2'"), "orchestrator")
                .unwrap()
                .0,
            "%2"
        );
        let rows = swarm::store::agents(&connection, &session).unwrap();
        assert_eq!(
            (rows.len(), rows[0].role.as_str(), rows[0].pane.as_deref()),
            (1, "chat", Some("%2"))
        );
        let running = resume_target(&connection, &session)
            .unwrap_err()
            .to_string();
        assert!(running.contains("still running"), "{running}");
        assert!(
            register(&adapter("printf '%s' '%3'"), "orchestrator").is_err(),
            "a live chair keeps its pane"
        );
        swarm::store::add_agent(&connection, &session, CODER, "coder").unwrap();
        assert!(
            register(&adapter("printf '%s' '%4'"), CODER).is_err(),
            "only a chair takes a row back"
        );
    }

    #[test]
    fn orchestrator_registration_sets_the_session_adapter() {
        let root =
            std::env::temp_dir().join(format!("swarm-chair-adapter-test-{}", std::process::id()));
        let adapters = root.join("adapters");
        std::fs::create_dir_all(&adapters).unwrap();
        std::fs::write(
            adapters.join("fake.conf"),
            "self = printf '%s' '%1'\nspawn = true\nring = true\nlist = true\nclose = true\ncapture = true\n",
        )
        .unwrap();
        let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            None,
            Some("tmux"),
        )
        .unwrap();

        add_agent(
            &connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            "orchestrator",
        )
        .unwrap();

        let stored = swarm::store::sessions(&connection).unwrap();
        assert_eq!(stored[0].adapter.as_deref(), Some("fake"));
    }

    #[test]
    fn refused_orchestrator_registration_leaves_no_agent() {
        let root =
            std::env::temp_dir().join(format!("swarm-empty-chair-test-{}", std::process::id()));
        let adapters = root.join("adapters");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&adapters).unwrap();
        std::fs::write(
            adapters.join("fake.conf"),
            "self = true\nspawn = true\nring = true\nlist = true\nclose = true\ncapture = true\n",
        )
        .unwrap();
        let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            None,
            None,
        )
        .unwrap();

        let error = add_agent(
            &connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            "orchestrator",
        )
        .unwrap_err()
        .to_string();

        assert_eq!(error, "swarm: adapter gave no pane for orchestrator");
        assert!(
            swarm::store::agents(&connection, &session)
                .unwrap()
                .is_empty()
        );
    }
}
