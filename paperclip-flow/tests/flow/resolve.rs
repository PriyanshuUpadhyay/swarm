use super::*;
use paperclip_flow::resolve::{self, Choice};

#[test]
fn resolve_records_only_the_verified_paperclip_run_and_issue() {
    let state = State::new();
    let api = Api::new();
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

    thread::scope(|scope| {
        let request = scope.spawn(|| {
            resolve::request(
                state.path(),
                "linear:delivery:wake_unknown",
                Choice::RunStarted,
            )
        });
        for (path, reply) in [
            ("/api/health", json!({"deploymentMode":"local_trusted"})),
            (
                "/api/routines/routine",
                json!({"id":"routine", "triggers":[{"publicId":"public"}]}),
            ),
            (
                "/api/routines/routine/runs?limit=200",
                json!([{
                    "triggerPayload":{"source":"linear","item_key":"linear:item"},
                    "idempotencyKey":"delivery", "status":"issue_created",
                    "id":"routine-run", "linkedIssueId":"issue",
                }]),
            ),
        ] {
            let (mut stream, _) = until(Instant::now() + Duration::from_millis(800), || {
                api.listener.accept().ok()
            });
            stream.set_nonblocking(false).unwrap();
            assert_eq!(
                read_request(&mut stream).line,
                format!("GET {path} HTTP/1.1")
            );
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
