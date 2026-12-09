//! Setup rows and owner setup actions against a Paperclip stand-in.
#![cfg(target_os = "macos")]

mod common;

use common::{
    ScratchKeychain, TempDir, base_config, deadline, executable, fake_paperclip, files_holding,
};
use paperclip_flow::{
    scratch_git::git,
    setup::{self, Checks, CompanyForm, Env, SetupError, SlackForm, Step},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const COMPANY: &str = "company-A";
const PROJECT: &str = "project-A";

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
    const CLONE: &str = "/Users/owner/work/repo";

    let dir = TempDir::new();
    let state = dir.path().join("flow");
    fs::create_dir(&state).unwrap();
    let keychain = ScratchKeychain::new(dir.path());
    let env = fake_env(dir.path(), Some(keychain.0.clone()));

    let (url, calls) = fake_paperclip(|method, path, _| match (method, path) {
        ("GET", "/api/projects/project-A") => (
            200,
            json!({"id": "project-A", "primaryWorkspace": {"cwd": CLONE}}),
        ),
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
    assert_eq!(agent.2["adapterConfig"]["cwd"], json!(CLONE));
    let restarts = fs::read_to_string(dir.path().join("launchctl.log")).unwrap();
    assert_eq!(restarts.matches("kickstart -k").count(), 2, "{restarts}");
}

#[test]
fn the_routine_row_requires_the_project_workspace_as_agent_cwd() {
    let dir = TempDir::new();
    let state = dir.path().join("flow");
    fs::create_dir(&state).unwrap();
    let clone = dir.path().join("clone");
    fs::create_dir(&clone).unwrap();
    git(&clone, &["init", "-q"]).unwrap();
    git(
        &clone,
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    )
    .unwrap();

    let keychain = ScratchKeychain::new(dir.path());
    let env = fake_env(dir.path(), Some(keychain.0.clone()));
    let wrap = env.flow_bin.join("flow-wrap");
    let clone_str = clone.to_string_lossy().into_owned();
    let agent_cwd = Arc::new(Mutex::new(None::<String>));
    let read_cwd = agent_cwd.clone();
    let state_for_server = state.clone();

    let (url, _) = fake_paperclip(move |method, path, _| match (method, path) {
        ("GET", "/api/companies/company-A") => (
            200,
            json!({"id": COMPANY, "name": "Flow", "status": "active"}),
        ),
        ("GET", "/api/projects/project-A") => (
            200,
            json!({"id": PROJECT, "name": "Flow", "primaryWorkspace": {"cwd": clone_str}}),
        ),
        ("GET", "/api/routines/routine-A") => (
            200,
            json!({
                "id": "routine-A",
                "projectId": PROJECT,
                "assigneeAgentId": "agent-A",
                "concurrencyPolicy": "always_enqueue",
                "activityGatePolicy": "always",
                "triggers": [{"publicId": "public-A", "kind": "webhook", "signingMode": "bearer", "enabled": true}],
            }),
        ),
        ("GET", "/api/agents/agent-A") => {
            let mut adapter = json!({
                "command": wrap,
                "args": ["--state-dir", state_for_server, "--time-limit-secs", "1800", "--", "/usr/bin/true"],
            });
            if let Some(cwd) = read_cwd.lock().unwrap().clone() {
                adapter["cwd"] = json!(cwd);
            }
            (
                200,
                json!({"id": "agent-A", "adapterType": "process", "adapterConfig": adapter}),
            )
        }
        _ => (404, json!({"error": "not found"})),
    });
    configured(&state, &url);
    fs::write(
        state.join("receiver.json"),
        json!({"routine_id": "routine-A", "routine_trigger_id": "public-A", "paperclip_api_url": url}).to_string(),
    )
    .unwrap();
    paperclip_flow::keychain::store(
        setup::TRIGGER_BEARER,
        "flow",
        "bearer-test",
        Some(&keychain.0),
        deadline(),
    )
    .unwrap();

    let rows = setup::read(&state, &env, &Checks::default(), deadline());
    let routine = rows.iter().find(|row| row.id == "routine").unwrap();
    assert_eq!(
        routine.state,
        setup::State::NeedsAction,
        "{}",
        routine.detail
    );
    assert!(
        routine.detail.contains("working folder"),
        "{}",
        routine.detail
    );

    *agent_cwd.lock().unwrap() = Some(clone.to_string_lossy().into_owned());
    let rows = setup::read(&state, &env, &Checks::default(), deadline());
    let routine = rows.iter().find(|row| row.id == "routine").unwrap();
    assert_eq!(routine.state, setup::State::Ok, "{}", routine.detail);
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
