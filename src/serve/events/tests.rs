//! Tests for server events.

use super::*;
use crate::serve::test_support::*;

#[test]
fn queue_overflow_resets_every_affected_key_and_stays_bounded() {
    let mut stream = client(&[("s:one", 0), ("s:two", 0)]);
    for index in 0..QUEUE_LIMIT {
        let key = if index % 2 == 0 { "s:one" } else { "s:two" };
        stream.push(Frame::new("rows", json!({"index": index}), Some(key)));
    }
    stream.push(Frame::new("rows", json!({}), Some("s:three")));
    assert!(stream.queue.len() <= QUEUE_LIMIT);
    assert_eq!(stream.queue.len(), 3);
    for key in ["s:one", "s:two", "s:three"] {
        assert!(
            stream
                .queue
                .iter()
                .any(|frame| frame.name == "reset" && frame.key.as_deref() == Some(key))
        );
    }
    for version in 0..2000 {
        stream.push(Frame::new("snapshot", json!({"version": version}), None));
    }
    assert_eq!(stream.queue.len(), 4);
    assert_eq!(
        serde_json::from_str::<Value>(&stream.queue.back().unwrap().data).unwrap()["version"],
        1999
    );
}
#[test]
fn a_stalled_client_keeps_only_the_newest_live_text_of_each_key() {
    let mut stream = client(&[("s:one", 0), ("s:two", 0)]);
    for index in 0..2000 {
        let key = if index % 2 == 0 { "s:one" } else { "s:two" };
        stream.push(Frame::new("live", json!({"text": index}), Some(key)));
    }
    let texts: Vec<_> = stream
        .queue
        .iter()
        .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap()["text"].clone())
        .collect();
    assert_eq!(texts, [json!(1998), json!(1999)]);
}
#[test]
fn cold_row_cache_keeps_only_four_keys() {
    let fixture = Fixture::new();
    let mut hub = fixture.app.hub.lock().unwrap();
    for number in 0..12 {
        hub.cache_rows(format!("chat-{number}"), ReaderRows::empty(0, false));
    }
    assert_eq!(hub.row_cache.len(), 4);
    assert_eq!(hub.row_cache[0].0, "chat-8");
}
#[tokio::test]
async fn twelve_row_keys_keep_live_state_and_drop_all_children() {
    let fixture = Fixture::new();
    codex_log(&fixture, 2);
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    for number in 0..12 {
        let agent = format!("worker-{number}");
        swarm::store::add_agent(&connection, &fixture.session, &agent, "chat").unwrap();
        swarm::store::set_provider(
            &connection,
            &fixture.session,
            &agent,
            swarm::providers::Provider::Codex,
        )
        .unwrap();
        swarm::store::set_log(&connection, &fixture.session, &agent, &fixture.log).unwrap();
    }
    drop(connection);
    fixture
        .app
        .hub
        .lock()
        .unwrap()
        .streams
        .insert("all".into(), client(&[]));
    let from = std::fs::metadata(&fixture.log).unwrap().len();
    let keys = (0..12)
        .map(|number| SubscriptionKey {
            key: format!("{}:worker-{number}", fixture.session),
            from,
        })
        .collect();
    let _ = subscribe(
        State(fixture.app.clone()),
        Json(Subscription {
            stream: "all".into(),
            keys,
        }),
    )
    .await
    .unwrap();
    let mut receivers = {
        let hub = fixture.app.hub.lock().unwrap();
        assert_eq!(hub.followers.len(), 12);
        assert!(hub.followers.values().all(|follower| {
            follower
                .rows
                .as_ref()
                .is_some_and(|rows| rows.records.len() == 2)
        }));
        hub.followers
            .values()
            .map(|follower| follower.done.clone())
            .collect::<Vec<_>>()
    };
    drop(Events {
        app: fixture.app.clone(),
        id: "all".into(),
    });
    for done in &mut receivers {
        tokio::time::timeout(Duration::from_secs(2), done.wait_for(|finished| *finished))
            .await
            .unwrap()
            .unwrap();
    }
    let hub = fixture.app.hub.lock().unwrap();
    assert!(hub.followers.is_empty());
    assert_eq!(hub.row_cache.len(), 4);
}
#[tokio::test]
async fn show_tells_each_open_page_to_open_the_chat() {
    let fixture = Fixture::new();
    fixture
        .app
        .hub
        .lock()
        .unwrap()
        .streams
        .insert("all".into(), client(&[]));
    let Json(answer) = show(
        State(fixture.app.clone()),
        Ok(Json(Show {
            session: "01a1-b2".into(),
        })),
    )
    .await
    .unwrap();
    assert_eq!(answer["pages"], 1);
    {
        let hub = fixture.app.hub.lock().unwrap();
        let frame = hub.streams["all"].queue.back().unwrap();
        assert_eq!(frame.name, "show");
        assert_eq!(
            serde_json::from_str::<Value>(&frame.data).unwrap()["session"],
            "01a1-b2"
        );
    }
    let bad = show(
        State(fixture.app.clone()),
        Ok(Json(Show {
            session: "../x".into(),
        })),
    )
    .await;
    assert!(bad.is_err());
}
#[tokio::test]
async fn a_working_chair_streams_its_screen_text_and_keeps_the_ended_turn() {
    let fixture = Fixture::new();
    let screen = fixture.dir.join("screen.txt");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/screens/claude-turn-text.txt"),
        &screen,
    )
    .unwrap();
    std::fs::create_dir_all(fixture.app.root.join("adapters")).unwrap();
    std::fs::write(
        fixture.app.root.join("adapters/tmux-swarm.conf"),
        format!("capture = cat '{}'\n", screen.display()),
    )
    .unwrap();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::add_agent(
        &connection,
        &fixture.session,
        "orchestrator",
        "orchestrator",
    )
    .unwrap();
    drop(connection);
    let agents = |state: &str| {
        let agent = json!({"id": "orchestrator", "pane": "%1", "alive": true, "state": state});
        json!({ fixture.session.as_str(): [agent] })
    };
    {
        let mut hub = fixture.app.hub.lock().unwrap();
        hub.agents = agents("working");
        hub.streams.insert("all".into(), client(&[]));
    }
    // The page names the chair's chat `chair`; the store names it `orchestrator`.
    let key = format!("{}:chair", fixture.session);
    let from = std::fs::metadata(&fixture.log).unwrap().len();
    let _ = subscribe(
        State(fixture.app.clone()),
        Json(Subscription {
            stream: "all".into(),
            keys: vec![SubscriptionKey {
                key: key.clone(),
                from,
            }],
        }),
    )
    .await
    .unwrap();
    let live = |app: &App| {
        let hub = app.hub.lock().unwrap();
        hub.streams["all"]
            .queue
            .iter()
            .filter(|frame| frame.name == "live")
            .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap())
            .collect::<Vec<_>>()
    };
    until_live(&fixture.app, &live, 1).await;
    let frames = live(&fixture.app);
    assert_eq!(frames[0]["key"], key.as_str());
    assert!(
        frames[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("In the 1860s, French makers")
    );
    // A failed read keeps the shown text, so the row does not blink.
    std::fs::remove_file(&screen).unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(live(&fixture.app)[0]["text"].is_string());
    fixture.app.hub.lock().unwrap().agents = agents("idle");
    // The queue keeps the ended text until a rows frame clears it.
    for _ in 0..40 {
        if live(&fixture.app)[0]["ended"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let frames = live(&fixture.app);
    assert_eq!(frames.len(), 1);
    assert!(frames[0]["text"].is_string());
    assert_eq!(
        json!({"ended": frames[0]["ended"], "hide_text": frames[0]["hide_text"], "hide_thinking": frames[0]["hide_thinking"]}),
        json!({"ended": true, "hide_text": false, "hide_thinking": false})
    );
    drop(Events {
        app: fixture.app.clone(),
        id: "all".into(),
    });
}

#[tokio::test]
async fn a_working_pi_chair_streams_its_extension_file_and_not_its_screen() {
    let fixture = Fixture::new();
    // The screen holds a running bash box, its clock, and queued messages (ADR 0131).
    let screen = fixture.dir.join("screen.txt");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/screens/pi-queued.txt"),
        &screen,
    )
    .unwrap();
    std::fs::create_dir_all(fixture.app.root.join("adapters")).unwrap();
    std::fs::write(
        fixture.app.root.join("adapters/tmux-swarm.conf"),
        format!("capture = cat '{}'\n", screen.display()),
    )
    .unwrap();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::add_agent(
        &connection,
        &fixture.session,
        "orchestrator",
        "orchestrator",
    )
    .unwrap();
    swarm::store::set_provider(
        &connection,
        &fixture.session,
        "orchestrator",
        swarm::providers::Provider::Pi,
    )
    .unwrap();
    drop(connection);
    let file = swarm::bus::pi_live_file(&fixture.app.root, &fixture.session, "orchestrator");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        r#"{"thinking":"Plan the walk.","text":"The river bends."}"#,
    )
    .unwrap();
    {
        let mut hub = fixture.app.hub.lock().unwrap();
        let agent = json!({"id": "orchestrator", "pane": "%1", "alive": true, "state": "working"});
        hub.agents = json!({ fixture.session.as_str(): [agent] });
        hub.streams.insert("all".into(), client(&[]));
    }
    let key = format!("{}:chair", fixture.session);
    let from = std::fs::metadata(&fixture.log).unwrap().len();
    let _ = subscribe(
        State(fixture.app.clone()),
        Json(Subscription {
            stream: "all".into(),
            keys: vec![SubscriptionKey {
                key: key.clone(),
                from,
            }],
        }),
    )
    .await
    .unwrap();
    let live = |app: &App| {
        let hub = app.hub.lock().unwrap();
        hub.streams["all"]
            .queue
            .iter()
            .filter(|frame| frame.name == "live")
            .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap())
            .collect::<Vec<_>>()
    };
    until_live(&fixture.app, &live, 1).await;
    let frames = live(&fixture.app);
    assert_eq!(frames[0]["text"], "The river bends.");
    assert_eq!(frames[0]["thinking"], "Plan the walk.");
    // pi empties the file when the message ends, while its tools run.
    std::fs::write(&file, "").unwrap();
    for _ in 0..40 {
        if live(&fixture.app)[0]["ended"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let frames = live(&fixture.app);
    assert_eq!(
        {
            let mut actual = frames[0].clone();
            actual.as_object_mut().unwrap().remove("live_body");
            actual
        },
        json!({"key": key, "text": "The river bends.", "thinking": "Plan the walk.",
        "display": {"blocks": [{"type": "paragraph", "value": [{"type": "text", "value": "The river bends."}]}]},
        "ended": true, "hide_text": false, "hide_thinking": false})
    );
    drop(Events {
        app: fixture.app.clone(),
        id: "all".into(),
    });
}

#[tokio::test]
async fn a_working_pi_chair_streams_the_display_of_its_live_text() {
    let fixture = Fixture::new();
    let screen = fixture.dir.join("screen.txt");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/screens/pi-queued.txt"),
        &screen,
    )
    .unwrap();
    std::fs::create_dir_all(fixture.app.root.join("adapters")).unwrap();
    std::fs::write(
        fixture.app.root.join("adapters/tmux-swarm.conf"),
        format!("capture = cat '{}'\n", screen.display()),
    )
    .unwrap();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::add_agent(
        &connection,
        &fixture.session,
        "orchestrator",
        "orchestrator",
    )
    .unwrap();
    swarm::store::set_provider(
        &connection,
        &fixture.session,
        "orchestrator",
        swarm::providers::Provider::Pi,
    )
    .unwrap();
    drop(connection);
    let file = swarm::bus::pi_live_file(&fixture.app.root, &fixture.session, "orchestrator");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let text = "**The** river: `bends`";
    std::fs::write(
        &file,
        json!({"thinking": "Plan the walk.", "text": text}).to_string(),
    )
    .unwrap();
    {
        let mut hub = fixture.app.hub.lock().unwrap();
        let agent = json!({"id": "orchestrator", "pane": "%1", "alive": true, "state": "working"});
        hub.agents = json!({ fixture.session.as_str(): [agent] });
        hub.streams.insert("all".into(), client(&[]));
    }
    let key = format!("{}:chair", fixture.session);
    let from = std::fs::metadata(&fixture.log).unwrap().len();
    let _ = subscribe(
        State(fixture.app.clone()),
        Json(Subscription {
            stream: "all".into(),
            keys: vec![SubscriptionKey {
                key: key.clone(),
                from,
            }],
        }),
    )
    .await
    .unwrap();
    let live = |app: &App| {
        let hub = app.hub.lock().unwrap();
        hub.streams["all"]
            .queue
            .iter()
            .filter(|frame| frame.name == "live")
            .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap())
            .collect::<Vec<_>>()
    };
    until_live(&fixture.app, &live, 1).await;
    let frames = live(&fixture.app);
    // HAND: supported text has no later node, so this frame must serve tree.
    let display = json!({"blocks": [{"type": "paragraph", "value": [
        {"type": "strong", "value": [{"type": "text", "value": "The"}]},
        {"type": "text", "value": " river: "}, {"type": "code", "value": "bends"}
    ]}]});
    assert_eq!(
        json!({"display": frames[0]["display"], "live_body": frames[0]["live_body"]}),
        json!({"display": display, "live_body": {"kind": "tree"}})
    );
    // pi empties the file when the message ends; its unlanded thought keeps both fields.
    std::fs::write(&file, "").unwrap();
    for _ in 0..40 {
        if live(&fixture.app)[0]["ended"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let frames = live(&fixture.app);
    assert_eq!(
        frames[0],
        json!({"key": key, "text": "**The** river: `bends`", "thinking": "Plan the walk.",
        "display": {"blocks": [{"type": "paragraph", "value": [{"type": "strong", "value": [{"type": "text", "value": "The"}]}, {"type": "text", "value": " river: "}, {"type": "code", "value": "bends"}]}]},
        "live_body": {"kind": "tree"},
        "ended": true, "hide_text": false, "hide_thinking": false})
    );
    drop(Events {
        app: fixture.app.clone(),
        id: "all".into(),
    });
}

async fn until_live(app: &App, live: &impl Fn(&App) -> Vec<Value>, count: usize) {
    for _ in 0..40 {
        if live(app).len() >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_new_watcher_tells_the_page_that_no_turn_runs() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::add_agent(
        &connection,
        &fixture.session,
        "orchestrator",
        "orchestrator",
    )
    .unwrap();
    drop(connection);
    {
        let mut hub = fixture.app.hub.lock().unwrap();
        let agent = json!({"id": "orchestrator", "pane": "%1", "alive": true, "state": "idle"});
        hub.agents = json!({ fixture.session.as_str(): [agent] });
        hub.streams.insert("all".into(), client(&[]));
    }
    let key = format!("{}:chair", fixture.session);
    let from = std::fs::metadata(&fixture.log).unwrap().len();
    let _ = subscribe(
        State(fixture.app.clone()),
        Json(Subscription {
            stream: "all".into(),
            keys: vec![SubscriptionKey {
                key: key.clone(),
                from,
            }],
        }),
    )
    .await
    .unwrap();
    // A page that kept an old turn's text from an earlier watcher gets null at once.
    let live = |app: &App| {
        let hub = app.hub.lock().unwrap();
        hub.streams["all"]
            .queue
            .iter()
            .filter(|frame| frame.name == "live")
            .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap())
            .collect::<Vec<_>>()
    };
    until_live(&fixture.app, &live, 1).await;
    let frames = live(&fixture.app);
    assert_eq!(frames.len(), 1);
    assert_eq!(
        {
            let mut actual = frames[0].clone();
            actual.as_object_mut().unwrap().remove("live_body");
            actual
        },
        json!({"key": key, "text": null, "thinking": null, "display": null,
        "ended": false, "hide_text": false, "hide_thinking": false})
    );
    drop(Events {
        app: fixture.app.clone(),
        id: "all".into(),
    });
}

#[path = "tests_live_shown.rs"]
mod live_shown;
