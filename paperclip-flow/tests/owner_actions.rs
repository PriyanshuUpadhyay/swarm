//! The owner's Phase 3 actions through their library and command entries, against a Paperclip
//! stand-in: setup rows, Start again, ask-first requests and a failed push answer.
#![cfg(target_os = "macos")]

mod common;

use common::{
    ScratchKeychain, TempDir, base_config, deadline, executable, files_holding, read_http_request,
    write_http_response,
};
use paperclip_flow::{
    ask,
    needs::{self, Entry},
    restart::{self, RestartError},
    scratch_git::git,
    setup::{self, Checks, CompanyForm, Env, SetupError, SlackForm, Step},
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
        swarm: "/usr/bin/false".into(),
    }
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

    for secret in [BEARER, TOKEN] {
        assert_eq!(files_holding(&state, secret), Vec::<PathBuf>::new());
    }
    // launchctl gets the secrets in no argument; keychain::store gives security the secret on
    // stdin.
    let launchctl = fs::read_to_string(dir.path().join("launchctl.log")).unwrap();
    assert!(!launchctl.contains(BEARER) && !launchctl.contains(TOKEN));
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

#[test]
fn the_company_step_checks_the_file_it_will_save_before_paperclip() {
    let dir = TempDir::new();
    let clone = dir.path().join("clone");
    fs::create_dir(&clone).unwrap();
    git(&clone, &["init", "-q"]).unwrap();
    git(
        &clone,
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    )
    .unwrap();

    let (url, calls) = fake_paperclip(|_, _, _| (201, json!({"id": "made"})));
    // A hand-edited limit out of range, with the company of an earlier try and no project.
    let config = json!({"paperclip_api_url": url, "company_id": COMPANY, "tree_task_limit": 5000});
    fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
    let form = CompanyForm {
        name: "Flow".into(),
        clone: clone.to_string_lossy().into_owned(),
        base_branch: "main".into(),
    };

    // A keychain file that is missing: any Keychain call fails rather than read the owner's.
    let env = fake_env(dir.path(), Some(dir.path().join("missing.keychain-db")));
    let error = setup::act(
        dir.path(),
        &env,
        &Checks::default(),
        Step::Company(form),
        deadline(),
    )
    .err()
    .unwrap();
    assert!(matches!(error, SetupError::Invalid(_)), "{error:?}");
    assert_eq!(*calls.lock().unwrap(), Vec::new());
}

#[test]
fn ask_first_requests_on_unreadable_issues_stop_filling_the_pass_and_are_read_again_later() {
    let dir = TempDir::new();
    let mut requests: Vec<Value> = (0..20)
        .map(|n| json!({"request": {"id": format!("gone-{n}"), "issueId": "issue-gone"}}))
        .collect();
    requests.push(json!({"request": {"id": "flow", "issueId": "issue-B"}, "toolName": "t"}));

    let back = Arc::new(Mutex::new(false));
    let issue_back = back.clone();
    let (url, _) = fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/companies/company-A/tools/action-requests?status=pending") => {
            (200, json!({"actionRequests": requests}))
        }
        ("GET", "/api/issues/issue-B") => (200, json!({"id": "issue-B", "projectId": PROJECT})),
        ("GET", "/api/issues/issue-gone") if *issue_back.lock().unwrap() => {
            (200, json!({"id": "issue-gone", "projectId": PROJECT}))
        }
        _ => (404, json!({})),
    });
    configured(dir.path(), &url);

    let mut memory = ask::Memory::default();
    let listed = |dir: &TempDir, run_id: &str| {
        needs::list(dir.path())
            .unwrap()
            .iter()
            .any(|entry| entry["run_id"] == run_id)
    };

    for _ in 0..3 {
        ask::sweep(dir.path(), 1, deadline(), &mut memory).unwrap();
    }
    assert!(!listed(&dir, "ask:flow"));
    ask::sweep(dir.path(), 1, deadline(), &mut memory).unwrap();
    assert!(listed(&dir, "ask:flow"));

    // Paperclip returns the issue again: the capped requests wait an hour, then are read.
    *back.lock().unwrap() = true;
    ask::sweep(dir.path(), 2, deadline(), &mut memory).unwrap();
    assert!(!listed(&dir, "ask:gone-0"));
    ask::sweep(dir.path(), 1 + 3600, deadline(), &mut memory).unwrap();
    assert!(listed(&dir, "ask:gone-0"));
}

/// A settled stopped run of `OLD` with its open entry.
fn stopped_run(state: &Path) {
    settled_run(state, "stopped", "stopped");
}

/// A settled run of `OLD` with its open entry of `kind`.
fn settled_run(state: &Path, outcome: &str, kind: &str) {
    fs::create_dir_all(state.join("runs")).unwrap();
    let record = json!({"run_id": "r1", "issue_id": OLD, "settled": {"outcome": outcome}});
    fs::write(state.join("runs/r1.json.settled"), record.to_string()).unwrap();
    let mut entry = Entry::new(OLD, "r1", kind, "owner stop", 1);
    entry.issue_key = Some("ENG-7".into());
    needs::upsert(state, entry).unwrap();
}

/// The old issue as Paperclip answers it: blocked, in the Flow company and project.
fn old_issue() -> Value {
    json!({
        "id": OLD, "companyId": COMPANY, "projectId": PROJECT, "status": "blocked",
        "title": "Fix the import", "description": "text", "parentId": "lead-A",
        "assigneeAgentId": "agent-A",
    })
}

fn restart_paperclip(created: (u16, Value)) -> (String, Calls) {
    let runs = json!([{"issueId": OLD, "status": "failed"}]);
    restart_paperclip_with(old_issue(), runs, created)
}

fn restart_paperclip_with(issue: Value, runs: Value, created: (u16, Value)) -> (String, Calls) {
    fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/issues/issue-old") => (200, issue.clone()),
        ("GET", "/api/companies/company-A/heartbeat-runs?agentId=agent-A&limit=1000") => {
            (200, runs.clone())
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
    start_again_steps(&calls, dir.path());

    // A run that every account's usage limit parked starts the task again, fresh: its home is
    // gone, as for every settled run.
    let dir = TempDir::new();
    settled_run(dir.path(), "blocked", needs::NO_ACCOUNT);
    let (url, calls) = restart_paperclip((201, json!({"id": "issue-new", "identifier": "ENG-8"})));
    configured(dir.path(), &url);
    let restarted = restart::start_again(dir.path(), "r1", deadline()).unwrap();
    assert_eq!(restarted.new_issue_key, "ENG-8");
    start_again_steps(&calls, dir.path());
}

/// Start again's Paperclip calls, cancel first, and its handled entry.
fn start_again_steps(calls: &Calls, state: &Path) {
    let calls = calls.lock().unwrap();
    let steps: Vec<_> = calls
        .iter()
        .map(|(method, path, _)| format!("{method} {path}"))
        .collect();
    assert_eq!(
        steps,
        [
            "GET /api/issues/issue-old",
            "GET /api/companies/company-A/heartbeat-runs?agentId=agent-A&limit=1000",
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

    let entry = &needs::list(state).unwrap()[0];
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
fn start_again_cancels_nothing_outside_the_flow_project_or_on_an_unreadable_run_list() {
    let mut other_company = old_issue();
    other_company["companyId"] = "company-B".into();
    let mut other_project = old_issue();
    other_project["projectId"] = "project-B".into();
    let runs = json!([]);
    let cases = [
        (
            other_company,
            runs.clone(),
            "the task is not in the Flow project",
        ),
        (other_project, runs, "the task is not in the Flow project"),
        (
            old_issue(),
            json!({"error": "busy"}),
            "Reading the runs of ENG-7 failed in Paperclip",
        ),
    ];

    for (issue, runs, said) in cases {
        let dir = TempDir::new();
        stopped_run(dir.path());
        let (url, calls) = restart_paperclip_with(issue, runs, (201, json!({"id": "issue-new"})));
        configured(dir.path(), &url);

        let error = restart::start_again(dir.path(), "r1", deadline())
            .err()
            .unwrap();
        assert_eq!(error.to_string(), said);
        let calls = calls.lock().unwrap();
        assert!(
            calls.iter().all(|(method, ..)| method == "GET"),
            "{calls:?}"
        );
    }
}

#[test]
fn the_watchdog_declines_a_late_request_and_lists_a_new_one() {
    let dir = TempDir::new();
    let fresh = "2999-01-01T00:00:00.000Z";
    let late = "2020-01-01T00:00:00.000Z";
    let (url, calls) = fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/companies/company-A/tools/action-requests?status=pending") => (
            200,
            json!({"actionRequests": [
                {"request": {"id": "late", "issueId": "issue-A", "createdAt": late}, "toolName": "send_mail"},
                {"request": {"id": "new", "issueId": "issue-B", "createdAt": fresh}, "toolName": "send_mail"},
                {"request": {"id": "other", "issueId": "issue-C", "createdAt": late}, "toolName": "send_mail"},
            ]}),
        ),

        // A request of another project in the same company is not Flow's to list or decline.
        ("GET", "/api/issues/issue-A" | "/api/issues/issue-B" | "/api/issues/issue-C") => {
            let id = path.trim_start_matches("/api/issues/");
            let project = if id == "issue-C" {
                "project-other"
            } else {
                PROJECT
            };
            (200, json!({"id": id, "projectId": project}))
        }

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
    assert!(!entries.iter().any(|entry| entry["run_id"] == "ask:other"));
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
