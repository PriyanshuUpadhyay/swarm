//! Tests for server new chat.

use super::*;
use crate::serve::test_support::*;

#[tokio::test]
async fn new_chat_route() {
    let fixture = action_fixture();
    let body = json!({"cwd": env!("CARGO_MANIFEST_DIR"), "provider": "codex", "model": "gpt-test", "account": "auto"});
    let response = start_chat(&fixture, body).await.unwrap();
    assert!(uuid::Uuid::parse_str(response["session"].as_str().unwrap()).is_ok());
    assert_eq!(response["workspace"], env!("CARGO_MANIFEST_DIR"));
    // A page whose stream was down reads the done frame again.
    let query = HashMap::from([("id".into(), response["start"].as_str().unwrap().to_owned())]);
    let kept = start::chat_start_done(State(fixture.app.clone()), Query(query)).await;
    assert_eq!(kept.0["done"], response);
    let query = HashMap::from([("id".into(), "unknown".to_owned())]);
    let unknown = start::chat_start_done(State(fixture.app.clone()), Query(query)).await;
    assert_eq!(unknown.0, json!({}));
    let calls = action_calls(&fixture);
    let lines: Vec<_> = calls.lines().collect();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].ends_with("|init"));
    assert!(lines[1].ends_with("|session new lane"));
    assert!(
        lines[2].ends_with(
            "|launch orchestrator chat --provider codex --model gpt-test --account auto"
        )
    );
    assert_eq!(
        call_action(
            &fixture,
            "/api/chat/new",
            json!({"cwd": "/not-in-snapshot"})
        )
        .await
        .unwrap_err()
        .status,
        StatusCode::FORBIDDEN
    );
    for bad in [
        json!({}),
        json!({"cwd": 3}),
        json!({"cwd": "relative"}),
        json!({"cwd": env!("CARGO_MANIFEST_DIR"), "model": "--bad"}),
    ] {
        assert_eq!(
            call_action(&fixture, "/api/chat/new", bad)
                .await
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(action_calls(&fixture), calls);
    let _ = start_chat(&fixture, json!({"cwd": env!("CARGO_MANIFEST_DIR")}))
        .await
        .unwrap();
    assert!(action_calls(&fixture).ends_with("|launch orchestrator chat --account auto\n"));
}

fn git_project(fixture: &Fixture) -> PathBuf {
    let repo = fixture.dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    let repo = std::fs::canonicalize(repo).unwrap();
    let cwd = repo.to_str().unwrap();

    lifecycle::check_git(cwd, &["init", "-qb", "main"]).unwrap();

    lifecycle::check_git(
        cwd,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-qm",
            "base",
        ],
    )
    .unwrap();

    repo
}

#[tokio::test]
async fn a_review_cannot_start_in_swarm_home_after_init_loses_its_checkout() {
    let fixture = action_fixture();
    let repo = git_project(&fixture);
    let cwd = repo.to_str().unwrap();
    let origin = "https://github.com/acme/demo";
    lifecycle::check_git(cwd, &["remote", "add", "origin", origin]).unwrap();

    let review = PrCheckout {
        common: format!("{cwd}/.git"),
        meta: swarm::view::pr_meta::PrWorktreeMeta {
            repo: "acme/demo".into(),
            pr: 7,
            head_ref_name: "main".into(),
            is_cross_repository: false,
            is_default_branch: false,
            detached_oid: None,
        },
    };
    swarm::view::pr_meta::write_pr_meta(&repo, &review.meta).unwrap();

    std::fs::write(
        &fixture.app.cli,
        r#"#!/bin/sh
printf '%s\n' "$1" >> "$SWARM_HOME/actions"
if [ "$1" = init ]; then mv "$PWD" "$PWD-away"; fi
"#,
    )
    .unwrap();
    let result = open_session(&fixture.app, cwd, Some(&review)).await;
    assert!(!repo.exists());
    assert!(result.is_err());
    assert_eq!(action_calls(&fixture), "init\n");
}

#[tokio::test]
async fn implicit_chat_refuses_a_hub_with_an_unknown_default() {
    let fixture = action_fixture();
    let repo = git_project(&fixture);
    let root = repo.parent().unwrap();
    let hub = root.join("hub/.bare");
    let bare = hub.to_str().unwrap();
    lifecycle::check_git(repo.to_str().unwrap(), &["clone", "--bare", ".", bare]).unwrap();
    let main = root.join("hub/wt/main");
    let cwd = main.to_str().unwrap();
    lifecycle::check_git(bare, &["worktree", "add", cwd, "main"]).unwrap();

    // A malformed symbolic ref exercises the same unknown result as a discovery timeout.
    lifecycle::check_git(
        bare,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/heads/main",
        ],
    )
    .unwrap();
    choices_store::update(&fixture.app.root, None, |owner, _| {
        owner.project_paths.push(cwd.into());
        Ok(())
    })
    .unwrap();

    let response = call_action(&fixture, "/api/chat/new", json!({"cwd": cwd}))
        .await
        .unwrap_err();
    assert_eq!(response.status, StatusCode::CONFLICT);
    assert!(
        response.body.0["error"]
            .as_str()
            .unwrap()
            .contains("hub default branch")
    );
}

#[tokio::test]
async fn an_archived_git_root_can_start_only_in_a_new_worktree() {
    let fixture = action_fixture();
    let repo = git_project(&fixture);
    let cwd = repo.to_str().unwrap();
    choices_store::update(&fixture.app.root, None, |owner, _| {
        owner.project_paths.push(cwd.into());
        owner.archived.insert(cwd.into());
        Ok(())
    })
    .unwrap();

    let here = call_action(
        &fixture,
        "/api/chat/new",
        json!({"cwd":cwd,"place":{"kind":"here"}}),
    )
    .await
    .unwrap_err();
    assert_eq!(here.status, StatusCode::CONFLICT);

    let files = menu::new_chat_files(
        State(fixture.app.clone()),
        Query(serde_json::from_value(json!({"cwd": cwd})).unwrap()),
    )
    .await
    .unwrap_err();
    assert_eq!(files.status, StatusCode::CONFLICT);
    assert_eq!(
        files.body.0["error"],
        "Files and commands are not listed for an archived workspace."
    );

    for (kind, automated) in [("new", false), ("flow-new", true)] {
        let started = start_chat(&fixture, json!({"cwd":cwd,"place":{"kind":kind}}))
            .await
            .unwrap();
        assert_ne!(started["workspace"], cwd);
        assert!(Path::new(started["workspace"].as_str().unwrap()).is_dir());
        let calls = action_calls(&fixture);
        let launch = calls.lines().last().unwrap();
        assert_eq!(launch.contains(" --automated"), automated, "{launch}");
    }
}

#[tokio::test]
async fn start_status_keeps_the_first_send_failure() {
    let fixture = action_fixture();
    let session = uuid::Uuid::now_v7();

    std::fs::write(
        &fixture.app.cli,
        format!(
            r#"#!/bin/sh
case "$1 $2" in
  'session new') printf '%s\n' '{session}' ;;
  'launch orchestrator') printf 'fixture-pane\n' ;;
  type\ *) printf 'The chair is not ready.\n' >&2; exit 1 ;;
esac
"#
        ),
    )
    .unwrap();

    let done = start_chat(
        &fixture,
        json!({"cwd": env!("CARGO_MANIFEST_DIR"), "prompt": "Fix it"}),
    )
    .await
    .unwrap();

    let query = HashMap::from([("id".into(), done["start"].as_str().unwrap().to_owned())]);
    let kept = start::chat_start_done(State(fixture.app.clone()), Query(query)).await;
    assert_eq!(kept.0["done"], done);
    assert_eq!(done["session"], session.to_string());
    assert!(
        done["sendError"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
}

#[tokio::test]
async fn new_chat_commands_lists_a_provider_in_the_folder_before_a_chat_exists() {
    let fixture = action_fixture();
    std::fs::write(
        &fixture.app.cli,
        r#"#!/bin/sh
printf '%s\n' "$PWD|$*" >> "$SWARM_HOME/actions"
printf '{"commands":[{"insert":"/swarm:plan"}],"note":null}\n'
"#,
    )
    .unwrap();
    let read = |cwd: &str| {
        new_chat_commands(
            State(fixture.app.clone()),
            Query(serde_json::from_value(json!({"cwd": cwd, "provider": "claude"})).unwrap()),
        )
    };
    let list = read(env!("CARGO_MANIFEST_DIR")).await.unwrap().0;
    assert_eq!(list["commands"][0]["insert"], "/swarm:plan");
    assert_eq!(
        action_calls(&fixture),
        format!(
            "{}|commands --provider claude --json\n",
            env!("CARGO_MANIFEST_DIR")
        )
    );
    // A folder outside the workspace tree is not read.
    assert_eq!(
        read("/not-in-snapshot").await.unwrap_err().status,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn resume_chat_route_launches_the_chair_with_resume_in_its_chat() {
    let fixture = action_fixture();
    let body = json!({"session": fixture.session});
    let response = call_action(&fixture, "/api/chat/resume", body)
        .await
        .unwrap()
        .0;
    assert_eq!(
        (&response["session"], &response["pane"]),
        (&json!(fixture.session), &json!("fixture-pane"))
    );
    let calls = action_calls(&fixture);
    assert!(
        calls.starts_with(&format!("tmux-swarm|{}|", fixture.session))
            && calls.ends_with("|launch orchestrator chat --resume\n"),
        "{calls}"
    );
    let unknown = json!({"session": uuid::Uuid::now_v7().to_string()});
    let refused = call_action(&fixture, "/api/chat/resume", unknown).await;
    assert_eq!(refused.unwrap_err().status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn flow_resume_keeps_the_archive_on_failure_and_reuses_a_live_chair() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    db.execute("UPDATE session SET archived_at = 42", [])
        .unwrap();
    let archive_time = || {
        db.query_row("SELECT archived_at FROM session", [], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .unwrap()
    };

    let resume = |archived: bool| {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": fixture.session, "flow_archived": archived}),
        )
    };

    assert_eq!(
        resume(false).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert_eq!(archive_time(), Some(42));

    std::fs::write(&fixture.app.cli, "#!/bin/sh\necho \"$*\" >&2\nexit 1\n").unwrap();
    let automated = "launch orchestrator chat --resume --automated";
    assert_eq!(resume(true).await.unwrap_err().text(), automated);
    assert_eq!(archive_time(), Some(42));

    // A stopped host may have left its old pane id. Only a live pane avoids launch.
    let adapter = fixture.app.root.join("adapters/tmux-swarm.conf");
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    std::fs::write(&adapter, "list = true\n").unwrap();
    assert_eq!(resume(true).await.unwrap_err().text(), automated);
    assert_eq!(archive_time(), Some(42));

    let listed = |line: &str, screen: &str| {
        let config = format!("list = echo \"{line}\"\nscreen = printf '{screen}'\n");
        std::fs::write(&adapter, config).unwrap();
    };
    let chair = "session=swarm_${SWARM_SESSION_ID}_orchestrator";
    let composer = r"────\n❯\n────\n";
    listed("%1 swarm session=swarm_other_worker", composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    // Even the right terminal can be a shell left by a failed launch, with stale output.
    listed(&format!("%1 zsh {chair}"), composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    listed(&format!("%1 swarm {chair}"), "$ ");
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    db.execute("UPDATE session SET chair_provider = 'agy'", [])
        .unwrap();
    listed(&format!("%1 agy {chair}"), r"────\n> unsent note\n────\n");
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));
    db.execute("UPDATE session SET chair_provider = 'claude'", [])
        .unwrap();

    let hosted = format!("pty:{}:1", fixture.session);
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", &hosted).unwrap();
    listed(&format!("{hosted} - activity=0"), composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    listed(&format!("%1 swarm {chair}"), composer);
    for archived in [true, false] {
        let response = resume(archived).await.unwrap();
        assert_eq!(response["pane"], "%1");
        assert_eq!(response["resumed"], false);
        assert_eq!(archive_time(), None);
    }
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);

    swarm::store::set_pane(&db, &fixture.session, "orchestrator", &hosted).unwrap();
    listed(&format!("{hosted} - activity=0 chair=pty"), composer);
    assert_eq!(resume(false).await.unwrap()["pane"], hosted);
}

#[tokio::test]
async fn flow_send_checks_the_chair_again_before_typing() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    let cli = swarm::adapter::shell_line(&[real_cli().to_string_lossy().into_owned()]);
    std::fs::write(&fixture.app.cli, format!("#!/bin/sh\nexec {cli} \"$@\"\n")).unwrap();
    let delivered = fixture.app.root.parent().unwrap().join("delivered");
    let send = || {
        call_action(
            &fixture,
            "/api/chat/send",
            json!({"session":fixture.session,"agent":"chair","text":"review","flow_followup":true}),
        )
    };

    let pane = |command: &str, agent: &str, before_screen: &str| {
        let config = format!(
            r#"list = echo "%1 {command} session=swarm_${{SWARM_SESSION_ID}}_{agent}"
capture = printf '────\n❯\n────\n'
screen = {before_screen}printf '────\n❯\n────\n'
ring = printf '%s' "$SWARM_TEXT" >> "$SWARM_HOME/delivered"
"#
        );
        std::fs::write(fixture.app.root.join("adapters/tmux-swarm.conf"), config).unwrap();
    };
    for (command, agent) in [("swarm", "worker"), ("zsh", "orchestrator")] {
        pane(command, agent, "");
        assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
        assert!(!delivered.exists());
    }

    // The CLI keeps its working directory when the saved folder moves during readiness.
    let cwd = fixture.dir.join("home/chat");
    std::fs::create_dir(&cwd).unwrap();
    db.execute("UPDATE session SET cwd = ?1", [cwd.to_str().unwrap()])
        .unwrap();
    pane(
        "swarm",
        "orchestrator",
        r#"mv "$SWARM_HOME/chat" "$SWARM_HOME/moved" && "#,
    );
    assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
    assert!(!delivered.exists());
    std::fs::rename(fixture.dir.join("home/moved"), &cwd).unwrap();

    pane("swarm", "orchestrator", "");
    let _ = send().await.unwrap();
    assert_eq!(std::fs::read_to_string(delivered).unwrap(), "review");
}

#[tokio::test]
async fn flow_resume_does_not_undo_an_unarchive_during_launch() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let cli = swarm::adapter::shell_line(&[real_cli().to_string_lossy().into_owned()]);
    let resume = || {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": fixture.session, "flow_archived": true}),
        )
    };

    // Unarchive by owner during a failed launch, or by launch itself after a successful spawn.
    for success in [false, true] {
        db.execute("UPDATE session SET archived_at = 42", [])
            .unwrap();
        let result = if success {
            "echo fixture-pane"
        } else {
            "echo refused >&2; exit 1"
        };
        let launch =
            format!("#!/bin/sh -e\n{cli} session unarchive \"$SWARM_SESSION_ID\"\n{result}\n");
        std::fs::write(&fixture.app.cli, launch).unwrap();

        if success {
            let response = resume().await.unwrap();
            assert_eq!(response["pane"], "fixture-pane");
            assert_eq!(response["resumed"], true);
        } else {
            assert_eq!(resume().await.unwrap_err().text(), "refused");
        }

        let state = swarm::store::continuation_source_state(&db, &fixture.session).unwrap();
        assert_eq!(state, (false, false));
        assert_eq!(resume().await.unwrap_err().status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn flow_resume_checks_the_saved_target_before_launch() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let resume = |session: &str| {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": session, "flow_archived": false}),
        )
    };

    let no_identity = new_test_session(&db, None);
    let superseded = new_test_session(&db, Some(("claude", "old")));
    new_linked_test_session(&db, &superseded, None);
    let imported = |cwd: &Path, adapter| {
        swarm::store::create_session(
            &db,
            swarm::message::TalkMode::Lane,
            cwd,
            Some(("claude", "saved")),
            adapter,
        )
        .unwrap()
    };

    let missing = imported(&fixture.dir.join("gone"), None);
    let incompatible = imported(&fixture.dir, Some("tmux"));
    for id in [no_identity, superseded, missing, incompatible] {
        assert_eq!(resume(&id).await.unwrap_err().status, StatusCode::CONFLICT);
    }
    assert!(action_calls(&fixture).is_empty());
    let valid = imported(&fixture.dir, None);
    assert_eq!(resume(&valid).await.unwrap()["pane"], "fixture-pane");
}

#[tokio::test]
async fn ended_resume_launches_the_picked_run_in_the_same_session() {
    let fixture = action_fixture();

    let response = call_action(
        &fixture,
        "/api/chat/resume",
        json!({
            "session": fixture.session, "model": "sonnet", "effort": "high", "account": "work"
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(response["session"], fixture.session);
    let calls = action_calls(&fixture);
    assert!(
        calls.starts_with(&format!("tmux-swarm|{}|", fixture.session)),
        "{calls}"
    );
    assert!(
        calls.ends_with(
            "|launch orchestrator chat --resume --model sonnet --effort high --account work\n"
        ),
        "{calls}"
    );
}

#[tokio::test]
async fn recent_models_include_the_model_an_ended_resume_started() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    // The stand-in launch does not publish runtime metadata; provide the stores it would update.
    db.execute("UPDATE agent SET provider = 'claude', model = 'sonnet' WHERE session_id = ?1 AND id = 'orchestrator'", [&fixture.session]).unwrap();

    let prefs = || {
        choices_store::load(&fixture.app.root, false)
            .unwrap()
            .owner
            .prefs
    };
    assert!(prefs()["recentModels"].is_null());
    let response = call_action(
        &fixture,
        "/api/chat/resume",
        json!({"session": fixture.session}),
    )
    .await
    .unwrap();
    assert_eq!(response["session"], json!(fixture.session));
    assert_eq!(
        prefs()["recentModels"],
        json!([{"provider":"claude", "model":"sonnet"}])
    );
}
