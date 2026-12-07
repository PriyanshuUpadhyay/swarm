//! The owner's Phase 3 actions through their library and command entries, against a Paperclip
//! stand-in: setup rows, Start again, ask-first requests and a failed push answer.
#![cfg(target_os = "macos")]

mod common;

use common::{TempDir, base_config, executable, read_http_request, write_http_response};
use paperclip_flow::{
    needs::{self, Entry},
    restart::{self, RestartError},
    setup::{self, Checks, Env, SlackForm, Step},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::BufReader,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const COMPANY: &str = "company-A";
const PROJECT: &str = "project-A";
const OLD: &str = "issue-old";

type Calls = Arc<Mutex<Vec<(String, String, Value)>>>;

/// A `local_trusted` Paperclip stand-in: `answer` gives the status and body of each request
/// but `GET /api/health`, and each request is recorded.
fn fake_paperclip(
    answer: impl Fn(&str, &str, &Value) -> (u16, Value) + Send + 'static,
) -> (String, Calls) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Calls::default();
    let recorded = calls.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (start, _, body) = read_http_request(&mut BufReader::new(&stream));
            let mut parts = start.split(' ');
            let (method, path) = (
                parts.next().unwrap().to_owned(),
                parts.next().unwrap().to_owned(),
            );
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let (status, reply) = if path == "/api/health" {
                (200, json!({"deploymentMode": "local_trusted"}))
            } else {
                recorded
                    .lock()
                    .unwrap()
                    .push((method.clone(), path.clone(), body.clone()));
                answer(&method, &path, &body)
            };
            let _ =
                write_http_response(&mut stream, &format!("{status} X"), "", &reply.to_string());
        }
    });
    (url, calls)
}

fn configured(dir: &Path, url: &str) {
    let mut config = base_config();
    config["paperclip_api_url"] = url.into();
    config["company_id"] = COMPANY.into();
    config["project_id"] = PROJECT.into();
    fs::write(dir.join("config.json"), config.to_string()).unwrap();
}

/// A scratch keychain file; `security create-keychain` does not add it to the search list.
struct ScratchKeychain(PathBuf);

impl ScratchKeychain {
    fn new(dir: &Path) -> Self {
        let path = dir.join("scratch.keychain-db");
        let made = Command::new("/usr/bin/security")
            .args(["create-keychain", "-p", "scratch-only"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        Self(path)
    }

    fn read(&self, service: &str) -> Option<String> {
        let output = Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service, "-w"])
            .arg(&self.0)
            .output()
            .unwrap();
        output.status.success().then(|| {
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }
}

impl Drop for ScratchKeychain {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/security")
            .arg("delete-keychain")
            .arg(&self.0)
            .output();
    }
}

/// Fake programs for the rows: launchctl knows no job and records its arguments.
fn fake_env(dir: &Path, keychain: Option<PathBuf>) -> Env {
    let launchctl = dir.join("launchctl");
    executable(
        &launchctl,
        &format!(
            "echo \"$@\" >> '{}/launchctl.log'\n[ \"$1\" = kickstart ]",
            dir.display()
        ),
    );
    Env {
        keychain,
        launchctl,
        curl: "/usr/bin/false".into(),
        expose: "/usr/bin/false".into(),
        flow_bin: dir.join("flow-bin/bin"),
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

/// Every file under `dir`, for a search of a secret.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_fresh_state_folder_offers_the_first_step_and_no_error() {
    let dir = TempDir::new();
    let state = dir.path().join("flow");
    let env = fake_env(dir.path(), None);

    let rows = setup::read(&state, &env, &Checks::default(), deadline());
    let states: Vec<_> = rows.iter().map(|row| (row.id, row.state)).collect();
    assert_eq!(
        states[0],
        ("paperclip", setup::State::NeedsAction),
        "{states:?}"
    );
    assert!(rows[0].action.is_some());
    for row in &rows[1..] {
        assert!(
            matches!(row.state, setup::State::NeedsAction | setup::State::Waiting),
            "{}: {:?} {}",
            row.id,
            row.state,
            row.detail
        );
    }
}

#[test]
fn the_trigger_bearer_and_the_slack_token_reach_only_keychain() {
    const BEARER: &str = "bearer-made-up-1234";
    const TOKEN: &str = "xapp-made-up-5678";
    let dir = TempDir::new();
    let state = dir.path().join("flow");
    fs::create_dir(&state).unwrap();
    let keychain = ScratchKeychain::new(dir.path());
    let env = fake_env(dir.path(), Some(keychain.0.clone()));
    let (url, calls) = fake_paperclip(|method, path, _| match (method, path) {
        ("GET", "/api/companies/company-A/agents" | "/api/companies/company-A/routines") => {
            (200, json!([]))
        }
        ("POST", "/api/companies/company-A/agents") => (201, json!({"id": "agent-A"})),
        ("POST", "/api/companies/company-A/routines") => (201, json!({"id": "routine-A"})),
        ("GET", "/api/routines/routine-A") => (200, json!({"id": "routine-A", "triggers": []})),
        ("POST", "/api/routines/routine-A/triggers") => (
            201,
            json!({
                "trigger": {"id": "trigger-A", "publicId": "public-A"},
                "secretMaterial": {"webhookSecret": BEARER, "webhookUrl": "http://x"},
            }),
        ),
        _ => (404, json!({"error": "not found"})),
    });
    configured(&state, &url);

    let notice = setup::act(&state, &env, &Checks::default(), Step::Routine, deadline()).unwrap();
    let slack = SlackForm {
        workspace_id: "T0001".into(),
        channel_ids: vec!["C0001".into()],
        app_token: Some(TOKEN.into()),
    };
    let slack_notice = setup::act(
        &state,
        &env,
        &Checks::default(),
        Step::Slack(slack),
        deadline(),
    )
    .unwrap();

    assert_eq!(
        keychain.read(setup::TRIGGER_BEARER).as_deref(),
        Some(BEARER)
    );
    assert_eq!(keychain.read(setup::SLACK_TOKEN).as_deref(), Some(TOKEN));
    let receiver: Value =
        serde_json::from_slice(&fs::read(state.join("receiver.json")).unwrap()).unwrap();
    assert_eq!(receiver["routine_trigger_id"], "public-A");
    assert_eq!(receiver["slack"]["channel_ids"], json!(["C0001"]));
    for path in files(&state) {
        let text = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
        assert!(
            !text.contains(BEARER) && !text.contains(TOKEN),
            "{}",
            path.display()
        );
    }
    for answer in [notice, slack_notice].into_iter().flatten() {
        assert!(!answer.contains(BEARER) && !answer.contains(TOKEN));
    }

    let made = calls.lock().unwrap();
    let agent = made
        .iter()
        .find(|(method, path, _)| method == "POST" && path.ends_with("/agents"))
        .unwrap();
    assert_eq!(agent.2["adapterConfig"]["args"][1], json!(state));
    let restarts = fs::read_to_string(dir.path().join("launchctl.log")).unwrap();
    assert_eq!(restarts.matches("kickstart -k").count(), 2, "{restarts}");
}

/// A settled stopped run of `OLD` with its open entry.
fn stopped_run(state: &Path) {
    fs::create_dir_all(state.join("runs")).unwrap();
    let record = json!({"run_id": "r1", "issue_id": OLD, "settled": {"outcome": "stopped"}});
    fs::write(state.join("runs/r1.json.settled"), record.to_string()).unwrap();
    let mut entry = Entry::new(OLD, "r1", "stopped", "owner stop", 1);
    entry.issue_key = Some("ENG-7".into());
    needs::upsert(state, entry).unwrap();
}

fn restart_paperclip(created: (u16, Value)) -> (String, Calls) {
    fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/issues/issue-old") => (
            200,
            json!({
                "id": OLD, "projectId": PROJECT, "status": "blocked", "title": "Fix the import",
                "description": "text", "parentId": "lead-A", "assigneeAgentId": "agent-A",
            }),
        ),
        ("GET", "/api/companies/company-A/heartbeat-runs?agentId=agent-A") => {
            (200, json!([{"issueId": OLD, "status": "failed"}]))
        }
        ("PATCH", "/api/issues/issue-old") => (200, json!({"id": OLD, "status": "cancelled"})),
        ("POST", "/api/companies/company-A/issues") => created.clone(),
        ("POST", "/api/issues/issue-old/comments") => (201, json!({})),
        _ => (404, json!({})),
    })
}

#[test]
fn start_again_cancels_first_and_makes_one_new_task() {
    let dir = TempDir::new();
    stopped_run(dir.path());
    let (url, calls) = restart_paperclip((201, json!({"id": "issue-new", "identifier": "ENG-8"})));
    configured(dir.path(), &url);

    let restarted = restart::start_again(dir.path(), "r1", deadline()).unwrap();
    assert_eq!(restarted.new_issue_key, "ENG-8");
    assert!(!restarted.comment_failed);

    let calls = calls.lock().unwrap();
    let steps: Vec<_> = calls
        .iter()
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect();
    assert_eq!(
        steps,
        [
            "GET /api/issues/issue-old",
            "GET /api/companies/company-A/heartbeat-runs?agentId=agent-A",
            "PATCH /api/issues/issue-old",
            "POST /api/companies/company-A/issues",
            "POST /api/issues/issue-old/comments",
        ]
    );
    let create = &calls[3].2;
    assert_eq!(create["idempotencyKey"], "flow-restart:issue-old:r1");
    assert_eq!(
        (&create["parentId"], &create["assigneeAgentId"]),
        (&json!("lead-A"), &json!("agent-A"))
    );

    let entry = &needs::list(dir.path()).unwrap()[0];
    assert_eq!(entry["restarted_issue_key"], "ENG-8");
    assert!(entry["handled_unix_secs"].is_u64());
}

#[test]
fn start_again_never_takes_a_title_dedupe_as_success() {
    let dir = TempDir::new();
    stopped_run(dir.path());
    let reply = json!({"id": "issue-other", "deduplicationReason": "recent_open_title"});
    let (url, _) = restart_paperclip((200, reply));
    configured(dir.path(), &url);

    let error = restart::start_again(dir.path(), "r1", deadline())
        .err()
        .unwrap();
    assert!(matches!(error, RestartError::Paperclip(_)), "{error:?}");
    let entry = &needs::list(dir.path()).unwrap()[0];
    assert!(entry["handled_unix_secs"].is_null());
}

#[test]
fn the_watchdog_declines_a_late_request_and_lists_a_new_one() {
    let dir = TempDir::new();
    let fresh = "2999-01-01T00:00:00.000Z";
    let (url, calls) = fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/companies/company-A/tools/action-requests?status=pending") => (
            200,
            json!({"actionRequests": [
                {"request": {"id": "late", "issueId": "issue-A", "createdAt": "2020-01-01T00:00:00.000Z"}, "toolName": "send_mail"},
                {"request": {"id": "new", "issueId": "issue-B", "createdAt": fresh}, "toolName": "send_mail"},
            ]}),
        ),
        ("POST", "/api/tool-gateway/action-requests/late/decline") => {
            (200, json!({"status": "declined"}))
        }
        _ => (404, json!({})),
    });
    configured(dir.path(), &url);

    let once = Command::new(WATCHDOG)
        .arg("--state-dir")
        .arg(dir.path())
        .arg("once")
        .output()
        .unwrap();
    assert!(once.status.success(), "{once:?}");

    let declines: Vec<_> = calls
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, _, _)| method == "POST")
        .cloned()
        .collect();
    assert_eq!(declines.len(), 1, "{declines:?}");
    assert_eq!(declines[0].2["companyId"], COMPANY);
    let entries = needs::list(dir.path()).unwrap();
    let by_run = |run: &str| {
        entries
            .iter()
            .find(|entry| entry["run_id"] == run)
            .unwrap()
            .clone()
    };
    assert!(by_run("ask:late")["handled_unix_secs"].is_u64());
    assert_eq!(
        by_run("ask:late")["cause"],
        "declined: no answer within 30 min"
    );
    assert!(by_run("ask:new")["handled_unix_secs"].is_null());
    assert_eq!(by_run("ask:new")["cause"], "asks to run send_mail");
}

#[test]
fn a_failed_push_answer_keeps_its_error_and_the_entry() {
    let dir = TempDir::new();
    let state = dir.path();
    fs::create_dir(state.join("runs")).unwrap();
    // A work folder that is no git clone: removing the run's ref fails.
    let record = json!({"run_id": "r1", "workspace": state.join("missing"), "settled": {"outcome": "blocked"}});
    fs::write(state.join("runs/r1.json.settled"), record.to_string()).unwrap();
    needs::upsert(
        state,
        Entry::new("issue-A", "r1", needs::CI_CHANGE, "CI files", 1),
    )
    .unwrap();

    let refuse = Command::new(WATCHDOG)
        .arg("--state-dir")
        .arg(state)
        .args(["refuse-push", "r1"])
        .output()
        .unwrap();
    assert!(!refuse.status.success());

    let answer: Value =
        serde_json::from_slice(&fs::read(state.join("push-answers/r1.json")).unwrap()).unwrap();
    assert_eq!(answer["state"], "failed");
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()),
        "{answer}"
    );
    assert!(needs::list(state).unwrap()[0]["handled_unix_secs"].is_null());
}
