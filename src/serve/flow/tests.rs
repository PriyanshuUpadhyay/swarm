use crate::serve::{test_support::Fixture, *};
use std::fs;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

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
    Arc::get_mut(&mut fixture.app).unwrap().flow_clock = Some((NOW, DAY_START));
    let path = fixture.app.root.join("flow");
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

async fn request(app: &App, path: &str) -> (u16, Value) {
    tokio::time::timeout(Duration::from_secs(1), async {
        let addr = format!("127.0.0.1:{}", app.port);
        let mut stream = TcpStream::connect(&addr).await.unwrap();
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            app.token
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    }).await.expect("flow route returned a response")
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
    let (status, snapshot) = request(&fixture.app, "/api/flow").await;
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
    let (status, snapshot) = request(&fixture.app, "/api/flow").await;
    assert_eq!(status, 200);
    assert!(snapshot["runs"][2]["paperclip_url"].is_null());
    server.abort();
}
