use super::*;
use paperclip_flow::resolve::{self, Choice};

const ENTRY_ID: &str = "linear:delivery:wake_unknown";

fn park_wake(state: &State, api: &Api) {
    fs::write(
        state.path().join("receiver.json"),
        json!({"paperclip_api_url": api.url, "routine_id": "routine", "routine_trigger_id": "public"}).to_string(),
    )
    .unwrap();

    let wake = json!({"source":"linear", "delivery_id":"delivery", "verified":true,
        "item_key":"linear:item", "result":"waking", "wake_paperclip_api_url":api.url,
        "wake_routine_trigger_id":"public"});
    let mut unknown = wake.clone();
    unknown["result"] = "wake_unknown".into();
    fs::write(
        state.path().join("events.jsonl"),
        format!("{wake}\n{unknown}\n"),
    )
    .unwrap();

    needs::upsert(
        state.path(),
        needs::Entry::new("", "linear:delivery", "wake_unknown", "unconfirmed", 1),
    )
    .unwrap();
}

#[test]
fn resolve_reports_an_unreadable_read_key() {
    const SCRATCH: &str = "FLOW_TEST_UNREADABLE_KEY_STATE";
    if let Some(state) = std::env::var_os(SCRATCH) {
        let offer = resolve::offer(Path::new(&state), ENTRY_ID).unwrap();
        assert_eq!(
            offer.to_json(),
            json!({
                "choice": "none", "reason": "The Paperclip read key is unreadable"
            })
        );
        return;
    }

    let state = State::new();
    let api = Api::new();
    park_wake(&state, &api);

    let command = state.path().join("fake-security");
    let arguments = state.path().join("security-arguments");
    fs::write(
        &command,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"$FLOW_TEST_SECURITY_ARGUMENTS\"\nexit 13\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&command, fs::Permissions::from_mode(0o700)).unwrap();

    let probe = thread::spawn(move || {
        let (mut stream, request) =
            accept_request(&api.listener, Instant::now() + Duration::from_secs(5));
        assert_eq!(request.line, "GET /api/health HTTP/1.1");
        send_response(
            &mut stream,
            "200 OK",
            r#"{"deploymentMode":"authenticated"}"#,
        );
    });
    let output = Command::new(std::env::current_exe().unwrap())
        .env("SWARM_SECURITY_CMD", command)
        .env("FLOW_TEST_SECURITY_ARGUMENTS", &arguments)
        .env(SCRATCH, state.path())
        .args(["--exact", "resolve::resolve_reports_an_unreadable_read_key"])
        .output()
        .unwrap();

    probe.join().unwrap();
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && log.contains("1 passed"), "{log}");
    assert_eq!(
        fs::read_to_string(arguments).unwrap().trim(),
        "find-generic-password -s swarm-flow-read-key -w"
    );
}

#[test]
fn resolve_records_only_the_verified_paperclip_run_and_issue() {
    let state = State::new();
    let api = Api::new();
    park_wake(&state, &api);

    thread::scope(|scope| {
        let request = scope.spawn(|| resolve::request(state.path(), ENTRY_ID, Choice::RunStarted));

        let runs = json!([{
            "triggerPayload":{"source":"linear","item_key":"linear:item"},
            "idempotencyKey":"delivery", "status":"completed",
            "id":"routine-run", "linkedIssueId":"issue",
        }]);

        for (path, reply) in [
            ("/api/health", json!({"deploymentMode":"local_trusted"})),
            (
                "/api/routines/routine",
                json!({"id":"routine", "triggers":[{"publicId":"public"}]}),
            ),
            ("/api/routines/routine/runs?limit=200", runs),
        ] {
            let (mut stream, received) =
                accept_request(&api.listener, Instant::now() + Duration::from_millis(800));
            assert_eq!(received.line, format!("GET {path} HTTP/1.1"));
            send_response(&mut stream, "200 OK", &reply.to_string());
        }

        request.join().unwrap().unwrap();
    });

    let request: Value = serde_json::from_slice(
        &fs::read(state.path().join("wake-resolutions/linear-delivery.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(request["choice"], "run_started");
    assert_eq!(request["routine_run_id"], "routine-run");
    assert_eq!(request["issue_id"], "issue");
}
