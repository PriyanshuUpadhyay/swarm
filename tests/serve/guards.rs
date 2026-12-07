// Tests for guards.

use super::*;

#[test]
fn bearer_host_origin_and_body_guards_run_on_the_real_server() {
    let server = Server::new();
    let (status, headers, _) = server.request("GET", "/api/snapshot", "", "", false);
    assert_eq!(status, 401);
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("www-authenticate: bearer realm=\"swarm\"")
    );
    assert!(!headers.contains("invalid_token"));
    let (status, headers, _) = server.request(
        "GET",
        "/api/snapshot",
        "Authorization: Bearer wrong\r\n",
        "",
        false,
    );
    assert_eq!(status, 401);
    assert!(headers.contains("error=\"invalid_token\""));
    // A refused body is read before the socket closes, so a client with no token or a stale one
    // and a large upload sees the 401, not a connection reset.
    let upload = "x".repeat(200_000);
    for _ in 0..10 {
        let refused = server.request(
            "POST",
            "/api/chat/send",
            "Content-Type: application/json\r\n",
            &upload,
            false,
        );
        assert_eq!(refused.0, 401);
    }
    let mut stream = server.connection();
    write!(stream, "GET /api/snapshot HTTP/1.1\r\nHost: evil.test\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n", server.token).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 403"), "{response}");
    assert_eq!(
        server
            .request(
                "GET",
                "/api/snapshot",
                "Origin: https://evil.test\r\n",
                "",
                true
            )
            .0,
        403
    );
    assert_eq!(
        server.request("POST", "/api/subscribe", "", "{}", true).0,
        415
    );
    let (status, headers, _) = server.request(
        "GET",
        "/api/snapshot",
        "Origin: http://127.0.0.1:5173\r\n",
        "",
        true,
    );
    assert_eq!(status, 200);
    assert!(!headers.to_ascii_lowercase().contains("access-control-"));
    // Each of 10 sends sees the 413; the rest of a body over the limit is read, not left to reset.
    let body = json!({"stream": "unknown", "keys": [], "padding": "x".repeat(300_000)}).to_string();
    for _ in 0..10 {
        let too_large = server.request(
            "POST",
            "/api/subscribe",
            "Content-Type: application/json\r\n",
            &body,
            true,
        );
        assert_eq!(too_large.0, 413);
    }
    assert_eq!(server.request("GET", "/api/unknown", "", "", false).0, 401);
    comment_guards(&server);
}

/// The shell's Dock badge (ADR 0077) counts the chats that wait, and the owner can turn it off.
#[test]
fn badge_counts_waiting_chats_and_honours_the_badge_preference() {
    // Panes from the fixture adapter keep the agents alive; an ended agent never waits.
    let server = Server::configured(true, true);
    let badge = |want: u64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (status, _, body) = server.request("GET", "/api/badge", "", "", true);
            assert_eq!(status, 200, "{body}");
            let count = serde_json::from_str::<Value>(&body).unwrap()["count"].clone();
            if count == want || Instant::now() > deadline {
                assert_eq!(count, want);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let root = server.dir.join("home/.swarm");
    let connection = swarm::store::open(&root.join("swarm.db")).unwrap();
    swarm::store::set_state(
        &connection,
        &server.session,
        "worker",
        &swarm::agent_state::AgentState::waiting(None),
        swarm::agent_state::Source::Hook,
        1,
    )
    .unwrap();
    badge(1);
    let mut choices: Value =
        serde_json::from_str(&fs::read_to_string(root.join("choices.json")).unwrap()).unwrap();
    choices["prefs"] = json!({"notices": {"badge": false}});
    fs::write(root.join("choices.json"), choices.to_string()).unwrap();
    badge(0);
}

#[test]
fn a_refused_key_write_keeps_its_value_out_of_the_error_log() {
    let server = Server::new();
    // An unknown name fails in `swarm keys` before any Keychain call.
    let (status, ..) = server.request(
        "POST",
        "/api/keys",
        "Content-Type: application/json\r\n",
        &json!({"name": "NOT_A_KEY", "value": "secret-in-body"}).to_string(),
        true,
    );
    assert_eq!(status, 409);
    let log = fs::read_to_string(server.dir.join("home/.swarm/errors.jsonl")).unwrap();
    assert!(log.contains("/api/keys"));
    assert!(!log.contains("secret-in-body"));
}

fn comment_guards(server: &Server) {
    let path = "/api/changes/comment-range";
    let headers = "Content-Type: application/json\r\n";
    let valid = r#"{"op":"range","patch":"@@ -1 +1 @@\n+x","from":1,"to":1}"#;
    let mut got = Vec::new();
    let (status, challenge, _) = server.request("POST", path, headers, valid, false);
    got.push(json!({"status":status,"challenge":challenge.to_ascii_lowercase().contains("www-authenticate: bearer")}));
    got.push(json!(
        server
            .request(
                "POST",
                path,
                &format!("{headers}Origin: https://evil.test\r\n"),
                valid,
                true
            )
            .0
    ));
    for body in [
        "{",
        r#"{"op":"range","patch":"x","from":0,"to":0,"extra":true}"#,
        r#"{"op":"range","patch":"x","from":-1,"to":0}"#,
        r#"{"op":"range","patch":"x","from":0.5,"to":0}"#,
        r#"{"op":"message","comments":[],"extra":true}"#,
        r#"{"op":"message","comments":[{"path":"p","lines":"line 1","quoted":[],"text":"x","extra":true}]}"#,
    ] {
        got.push(json!(server.request("POST", path, headers, body, true).0));
    }
    let large = json!({"op":"message","comments":[{"path":"p","lines":"line 1","quoted":[],"text":"x".repeat(65536)}]}).to_string();
    got.push(json!(server.request("POST", path, headers, &large, true).0));
    assert_eq!(
        json!(got),
        json!([{"status":401,"challenge":true},403,400,400,400,400,400,400,413])
    );
}
