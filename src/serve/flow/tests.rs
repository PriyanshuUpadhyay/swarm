use super::{Clock, HandledError, StopRunError, handled_error, state_dir, stop_run_error};
use crate::serve::{
    test_support::{Fixture, json_request},
    *,
};
use std::fs;
use tokio::{net::TcpListener, task::JoinHandle};

const NOW: u64 = 1796150325;
const DAY_START: u64 = 1796108400;

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn flow_fixture() -> (Fixture, PathBuf) {
    let mut fixture = Fixture::new();
    Arc::get_mut(&mut fixture.app).unwrap().flow_clock = Some(Ok(Clock {
        now_unix_secs: NOW,
        day_start_unix_secs: DAY_START,
    }));
    let path = state_dir(&fixture.app);
    copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("paperclip-flow/tests/fixtures/state"),
        &path,
    );
    (fixture, path)
}

fn change_json(path: &Path, update: impl FnOnce(&mut Value)) {
    let mut data = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    update(&mut data);
    fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
}

async fn serve_fixture(fixture: &mut Fixture) -> JoinHandle<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    Arc::get_mut(&mut fixture.app).unwrap().port = listener.local_addr().unwrap().port();
    let app = fixture.app.clone();
    tokio::spawn(async move { axum::serve(listener, router(app)).await.unwrap() })
}

#[tokio::test]
async fn flow_snapshot_filters_runs_and_projects_only_page_fields() {
    let (mut fixture, path) = flow_fixture();
    change_json(&path.join("runs/run-superseded.json.settled"), |run| {
        run["settled"]["at_unix_secs"] = json!(DAY_START - 1);
    });
    change_json(&path.join("runs/run-failed.json.settled"), |run| {
        run["issue_key"] = json!("EX/#-42");
        run["future_run_field"] = json!("not a page field");
        run["settled"]["future_settled_field"] = json!("not a page field");
    });

    change_json(&path.join("config.json"), |config| {
        config["paperclip_web_url"] = json!("http://127.0.0.1:3100");
        config["future_config_field"] = json!("not a page field");
    });
    change_json(&path.join("needs-you.json"), |needs| {
        needs[0]["future_need_field"] = json!("not a page field");
    });
    change_json(&path.join("sources.json"), |sources| {
        sources["slack"]["future_source_field"] = json!("not a page field");
    });

    let events_path = path.join("events.jsonl");
    let events = fs::read_to_string(&events_path).unwrap();
    let mut later: Value = serde_json::from_str(events.lines().last().unwrap()).unwrap();
    later["delivery_id"] = json!("later");
    later["at_unix_secs"] = json!(NOW - 1);
    later["future_event_field"] = json!("not a page field");
    fs::write(events_path, format!("{events}{later}\n")).unwrap();

    let server = serve_fixture(&mut fixture).await;
    let (status, snapshot) = json_request(&fixture.app, "/api/flow", None).await;
    assert_eq!(status, 200, "{snapshot}");
    assert_eq!(snapshot["version"], 1);
    assert_eq!(snapshot["now_unix_secs"], NOW);
    assert_eq!(snapshot["day_start_unix_secs"], DAY_START);
    assert_eq!(snapshot["unavailable"], json!([]));

    let runs = snapshot["runs"].as_array().unwrap();
    let ids: Vec<_> = runs
        .iter()
        .map(|run| run["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["run-refused", "run-working", "run-failed", "run-older"]
    );

    assert_eq!(runs[0]["state"], "not_started");
    assert!(runs[0]["workspace"].is_null());
    assert_eq!(
        runs[2]["paperclip_url"],
        "http://127.0.0.1:3100/EX%2F%23/issues/EX%2F%23-42"
    );
    assert!(runs[2].get("wrapper_pid").is_none());
    assert!(runs[2].get("api_url").is_none());
    assert!(snapshot["config"].get("project_id").is_none());
    assert!(!snapshot.to_string().contains("not a page field"));

    let events = snapshot["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["delivery_id"], "later");
    assert_eq!(events[1]["result"], "run_started");

    change_json(&path.join("config.json"), |config| {
        config["paperclip_web_url"] = json!("javascript:invalid");
    });
    let (status, snapshot) = json_request(&fixture.app, "/api/flow", None).await;
    assert_eq!(status, 200);
    assert!(snapshot["runs"][2]["paperclip_url"].is_null());

    let runs_path = path.join("runs");
    fs::rename(&runs_path, path.join("runs-before-error")).unwrap();
    fs::write(runs_path, "not a directory").unwrap();
    let (status, snapshot) = json_request(&fixture.app, "/api/flow", None).await;
    assert_eq!(status, 200);
    assert_eq!(snapshot["unavailable"], json!(["runs"]));
    assert_eq!(snapshot.get("runs"), Some(&Value::Null));
    assert!(snapshot["needs"].is_array());
    server.abort();
}

async fn handle(app: &App, id: &str, handled: bool) -> (u16, Value) {
    json_request(
        app,
        "/api/flow/handled",
        Some(json!({"id": id, "handled": handled})),
    )
    .await
}

fn handled_at<'a>(entries: &'a Value, id: &str) -> &'a Value {
    entries
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap()
        .get("handled_unix_secs")
        .unwrap()
}

#[tokio::test]
async fn flow_handled_posts_mark_and_undo_in_the_file_and_snapshot() {
    let (mut fixture, path) = flow_fixture();
    let server = serve_fixture(&mut fixture).await;
    let id = "run-failed:failed";
    let needs_path = path.join("needs-you.json");

    for (handled, expected) in [(true, json!(NOW)), (false, Value::Null)] {
        let (status, snapshot) = handle(&fixture.app, id, handled).await;
        assert_eq!(status, 200, "{snapshot}");
        assert_eq!(snapshot["version"], 1);
        assert_eq!(handled_at(&snapshot["needs"], id), &expected);
        let entries: Value = serde_json::from_slice(&fs::read(&needs_path).unwrap()).unwrap();
        assert_eq!(handled_at(&entries, id), &expected);
    }
    server.abort();
}

#[tokio::test]
async fn flow_stop_checks_clock_before_writing_stop_flag() {
    let (mut fixture, path) = flow_fixture();
    fs::remove_file(path.join("runs/run-working.json")).unwrap();
    Arc::get_mut(&mut fixture.app).unwrap().flow_clock = Some(Err(()));
    let server = serve_fixture(&mut fixture).await;

    let (status, reply) = json_request(&fixture.app, "/api/flow/stop", Some(json!({}))).await;
    assert_eq!(status, 500, "{reply}");
    assert_eq!(reply["error"], "Could not read Flow clock");
    assert!(!path.join("stopped.json").exists());
    server.abort();
}

#[tokio::test]
async fn flow_owner_controls_return_checked_snapshots() {
    let (mut fixture, path) = flow_fixture();
    fs::remove_file(path.join("runs/run-working.json")).unwrap();
    let id = "linear:delivery:wake_unknown";
    let entry = paperclip_flow::needs::Entry::new(
        "",
        "linear:delivery",
        "wake_unknown",
        "unconfirmed",
        NOW,
    );
    paperclip_flow::needs::upsert(&path, entry).unwrap();

    let server = serve_fixture(&mut fixture).await;
    let app = &fixture.app;

    let (status, stopped) = json_request(app, "/api/flow/stop", Some(json!({}))).await;
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(stopped["stopped"]["paperclip_paused"], false);
    assert_eq!(stopped["report"]["pause"], "not_sent");
    assert!(path.join("stopped.json").exists());

    let (status, blocked) = handle(app, id, true).await;
    assert_eq!(status, 409);
    assert_eq!(blocked["code"], "wake_unknown");

    let (status, proof) = json_request(
        app,
        "/api/flow/resolve?id=linear%3Adelivery%3Awake_unknown",
        None,
    )
    .await;
    assert_eq!(status, 200, "{proof}");
    assert_eq!(proof["choice"], "none");

    assert_eq!(
        json_request(
            app,
            "/api/flow/resolve",
            Some(json!({"id":id,"choice":"bogus"}))
        )
        .await
        .0,
        422
    );

    let (status, _) = json_request(
        app,
        "/api/flow/resolve",
        Some(json!({"id":id,"choice":"no_run"})),
    )
    .await;
    assert_eq!(status, 409);

    let (status, _) = json_request(app, "/api/flow/stop-run", Some(json!({"run_id":"gone"}))).await;
    assert_eq!(status, 404);

    let requests = path.join("wake-resolutions");
    fs::create_dir(&requests).unwrap();
    fs::write(requests.join("linear-delivery.json"), "{}").unwrap();

    fs::write(path.join("stopped.json"), br#"{"at_unix_secs":1}"#).unwrap();
    let (status, active) = json_request(app, "/api/flow/turn-on", Some(json!({}))).await;
    assert_eq!(status, 200, "{active}");
    assert_eq!(
        active["report"]["notice"],
        "Paperclip resume skipped: no company configured"
    );
    assert!(active["stopped"].is_null());
    assert!(!path.join("stopped.json").exists());

    let row = active["needs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == id)
        .unwrap();
    assert_eq!(row["resolving"], true);
    assert!(row["handled_unix_secs"].is_null());
    server.abort();
}

#[tokio::test]
async fn flow_stop_run_requires_an_open_source_closure() {
    let (mut fixture, _) = flow_fixture();
    let server = serve_fixture(&mut fixture).await;
    let payload = Some(json!({"run_id":"run-working"}));
    let (status, reply) = json_request(&fixture.app, "/api/flow/stop-run", payload).await;
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["code"], "no_open_source_closure");
    server.abort();
}

#[test]
fn flow_pause_report_matches_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let union = page
        .lines()
        .find_map(|line| line.trim().strip_prefix("pause: "))
        .unwrap();
    let values: std::collections::BTreeSet<_> = union
        .trim_end_matches(';')
        .split(" | ")
        .map(|word| word.trim_matches('"'))
        .collect();

    assert_eq!(
        values,
        paperclip_flow::killswitch::Pause::WIRE_NAMES
            .iter()
            .copied()
            .collect()
    );
}

#[test]
fn flow_control_codes_match_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let (_, codes) = page.split_once("export const FLOW_ERROR = {\n").unwrap();
    let (codes, _) = codes.split_once("} as const;").unwrap();
    let mut page_codes: Vec<_> = codes
        .lines()
        .map(|line| line.split_once(": ").unwrap().1.trim_end_matches(','))
        .collect();
    page_codes.sort_unstable();

    let mut serve_codes: Vec<_> = super::ControlCode::ALL
        .iter()
        .map(|code| serde_json::to_string(code).unwrap())
        .collect();
    serve_codes.sort_unstable();

    assert_eq!(page_codes, serve_codes);
}

#[test]
fn flow_resolve_choices_match_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let (_, choices) = page.split_once("export type ResolveOffer =\n").unwrap();
    let (choices, _) = choices.split_once("export type ResolveChoice").unwrap();
    let page_choices: std::collections::BTreeSet<_> = choices
        .lines()
        .filter_map(|line| line.trim().strip_prefix("| { choice: \""))
        .map(|choice| choice.split_once('"').unwrap().0)
        .filter(|choice| *choice != "none")
        .collect();

    assert_eq!(
        page_choices,
        paperclip_flow::resolve::Choice::WIRE_NAMES
            .iter()
            .copied()
            .collect()
    );
}

#[test]
fn flow_unproved_group_stop_has_a_distinct_conflict_code() {
    let super::ControlError::Reply(ApiError {
        status,
        body: Json(body),
    }) = stop_run_error(StopRunError::NotProved)
    else {
        panic!("expected a conflict reply");
    };
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "stop_not_proved");
}

#[test]
fn flow_handled_lock_timeout_response_tells_the_client_when_to_retry() {
    let response = handled_error(HandledError::LockTimeout).into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
}

#[tokio::test]
async fn flow_handled_refuses_superseded_undo_without_changing_file_bytes() {
    let (mut fixture, path) = flow_fixture();
    let server = serve_fixture(&mut fixture).await;
    let needs_path = path.join("needs-you.json");
    let before = fs::read(&needs_path).unwrap();
    let (status, reply) = handle(&fixture.app, "run-superseded:failed", false).await;
    assert_eq!(status, 409, "{reply}");
    assert_eq!(reply["code"], "superseded");
    assert_eq!(fs::read(&needs_path).unwrap(), before);
    server.abort();
}
