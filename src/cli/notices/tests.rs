use super::*;

fn status(authorization: &str, style: &str) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({"authorization": authorization, "style": style}))
}

#[test]
fn judge_names_the_fix_for_each_state() {
    let cases = [
        (status("notDetermined", "banner"), "allow", Some("allow")),
        (status("denied", "banner"), "blocked", Some("notifications")),
        (
            status("authorized", "none"),
            "blocked",
            Some("notifications"),
        ),
        (status("authorized", "alert"), "ok", None),
        (status("provisional", "banner"), "ok", None),
        // A failed read, or a value this code does not know, never reads as ok.
        (Err("no answer".into()), "unknown", None),
        (status("unknown", "banner"), "unknown", None),
        (Ok(serde_json::json!({})), "unknown", None),
    ];
    for (status, state, action) in cases {
        let health = judge(status);
        assert_eq!(health["state"], state, "{health}");
        assert_eq!(health["action"].as_str(), action, "{health}");
    }
}

#[test]
fn the_settings_link_names_the_helper() {
    assert!(NOTIFICATIONS_URL.ends_with("io.github.priyanshuupadhyay.swarm.notify"));
}

/// ADR 0147: a wait lasts while its pane is open. A chair whose pane closed during a wait is no
/// "needs you" card, and its pane is forgotten so the working list drops it too.
#[test]
fn the_inbox_drops_a_wait_whose_pane_is_gone() {
    let root = std::env::temp_dir().join(format!("swarm-inbox-pane-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("adapters")).unwrap();
    // Only %1 is open; `screen` prints nothing, so the live card has no prompt.
    std::fs::write(
        root.join("adapters/fake.conf"),
        "self = true\nspawn = true\nring = true\nlist = echo %1\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
    let mut sessions = Vec::new();
    for pane in ["%1", "%2"] {
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            Some(("claude", "chair-id")),
            Some("fake"),
        )
        .unwrap();
        swarm::store::add_agent(&connection, &session, "orchestrator", "orchestrator").unwrap();
        swarm::store::set_pane(&connection, &session, "orchestrator", pane).unwrap();
        swarm::store::set_state(
            &connection,
            &session,
            "orchestrator",
            &AgentState::waiting(None),
            Source::Hook,
            1,
        )
        .unwrap();
        sessions.push(session);
    }

    let inbox = inbox(&root, &connection).unwrap();

    assert_eq!(inbox["needs_total"], 1, "{inbox}");
    assert_eq!(inbox["needs"][0]["session"], sessions[0].as_str());
    let running: Vec<_> = swarm::store::running_agents(&connection)
        .unwrap()
        .into_iter()
        .map(|agent| agent.session)
        .collect();
    assert_eq!(running, [sessions[0].clone()]);
    std::fs::remove_dir_all(root).unwrap();
}

/// ADR 0156: the HUD lists each chat that still works, so a chat whose chair is done while a child
/// works shows as active, not as done.
#[test]
fn the_inbox_lists_a_chat_whose_child_still_works() {
    let root = std::env::temp_dir().join(format!("swarm-inbox-active-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
    let session = swarm::store::create_session(
        &connection,
        TalkMode::Lane,
        std::path::Path::new("/work/lane"),
        Some(("claude", "chair-id")),
        None,
    )
    .unwrap();
    for (agent, state) in [("orchestrator", "done"), ("reviewer", "working")] {
        swarm::store::add_agent(&connection, &session, agent, agent).unwrap();
        swarm::store::set_pane(&connection, &session, agent, &format!("%{agent}")).unwrap();
        swarm::store::set_provider(&connection, &session, agent, Provider::Claude).unwrap();
        let now = swarm::usage::now_seconds();
        swarm::store::set_state(
            &connection,
            &session,
            agent,
            &AgentState::from_sql(state, None, None).unwrap(),
            Source::Hook,
            now,
        )
        .unwrap();
    }

    let inbox = inbox(&root, &connection).unwrap();

    assert_eq!(inbox["active_total"], 1, "{inbox}");
    assert_eq!(
        inbox["active"][0],
        serde_json::json!({"session": session, "title": "lane", "working": 1, "blocked": 0})
    );
    std::fs::remove_dir_all(root).unwrap();
}
