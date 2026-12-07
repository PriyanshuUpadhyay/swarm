//! The one action of each setup row. Secret fields go to Keychain and nowhere else.

use super::{
    AGENT_NAME, Checks, EdgeCheck, Env, LINEAR_SECRET, ROUTINE_TITLE, SLACK_TOKEN, SetupError,
    TIME_LIMIT_SECS, TRIGGER_BEARER, client_for, clone_origin, object, restart_receiver, text,
    write::{write_fields, write_receiver},
};
use crate::{
    cli, keychain,
    paperclip::{Client, Response, path_id},
    paperclip_auth::{self, BOARD_KEY, KEYCHAIN_ACCOUNT},
    runfile::DEFAULT_TREE_TASK_LIMIT,
};
use serde_json::{Map, Value, json};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

pub struct CompanyForm {
    pub name: String,
    /// The trusted clone, the Flow project's workspace folder.
    pub clone: String,
    pub base_branch: String,
}

pub struct SlackForm {
    pub workspace_id: String,
    pub channel_ids: Vec<String>,
    /// Empty keeps the stored token.
    pub app_token: Option<String>,
}

pub struct LinearForm {
    pub organization_id: String,
    pub team_id: String,
    pub trigger_label_id: String,
    pub closed_state_ids: Vec<String>,
    pub canceled_state_ids: Vec<String>,
    pub public_host: String,
    /// Empty keeps the stored secret.
    pub signing_secret: Option<String>,
}

pub enum Step {
    Paperclip { api_url: String, web_url: String },
    Keys,
    Company(CompanyForm),
    Routine,
    Proxy { agent_api_url: String },
    Slack(SlackForm),
    Linear(LinearForm),
    Edge,
    Tunnel,
}

/// Run the action of one row. The answer is a notice for the page, such as the next outside
/// step, or none.
pub fn act(
    state: &Path,
    env: &Env,
    checks: &Checks,
    step: Step,
    deadline: Instant,
) -> Result<Option<String>, SetupError> {
    match step {
        Step::Paperclip { api_url, web_url } => {
            let web_url = if web_url.is_empty() {
                api_url.clone()
            } else {
                web_url
            };
            let fields = [
                ("paperclip_api_url", api_url),
                ("paperclip_web_url", web_url),
            ];
            write_fields(state, map(fields.map(|(key, value)| (key, json!(value)))))?;
            Ok(None)
        }
        Step::Keys => paperclip_auth::make_board_key(state, false, env.keychain.as_deref())
            .map(|stored| Some(stored.message()))
            .map_err(|error| SetupError::Paperclip(error.to_string())),
        Step::Company(form) => company(state, env, form, deadline).map(|()| None),
        Step::Routine => routine(state, env, deadline).map(Some),
        Step::Proxy { agent_api_url } => {
            write_fields(state, map([("agent_api_url", json!(agent_api_url))]))?;
            Ok(None)
        }
        Step::Slack(form) => {
            store_secret(SLACK_TOKEN, form.app_token.as_deref(), env, deadline)?;
            let slack = json!({"workspace_id": form.workspace_id, "channel_ids": form.channel_ids});
            write_receiver(state, map([("slack", slack)]))?;
            Ok(Some(restart_receiver(env, deadline)))
        }
        Step::Linear(form) => {
            store_secret(LINEAR_SECRET, form.signing_secret.as_deref(), env, deadline)?;
            let linear = json!({
                "organization_id": form.organization_id, "team_id": form.team_id,
                "trigger_label_id": form.trigger_label_id,
                "closed_state_ids": form.closed_state_ids,
                "canceled_state_ids": form.canceled_state_ids,
                "public_host": form.public_host,
            });
            write_receiver(state, map([("linear", linear)]))?;
            Ok(Some(restart_receiver(env, deadline)))
        }
        Step::Edge => edge(state, env, checks, deadline).map(|()| None),
        Step::Tunnel => tunnel(env, deadline).map(Some),
    }
}

fn map<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// Store a secret field; an empty field keeps a stored item, and a missing item is an error.
fn store_secret(
    service: &str,
    secret: Option<&str>,
    env: &Env,
    deadline: Instant,
) -> Result<(), SetupError> {
    let keychain = env.keychain.as_deref();
    match secret.filter(|secret| !secret.is_empty()) {
        Some(secret) => {
            keychain::store(service, KEYCHAIN_ACCOUNT, secret, keychain, deadline)
                .map_err(|_| SetupError::Invalid("Keychain refused the secret".into()))?;
            // `security -i` exits 0 also when its command failed.
            if !keychain::exists(service, keychain, deadline)? {
                return Err(SetupError::Invalid("Keychain refused the secret".into()));
            }
            Ok(())
        }
        None if keychain::exists(service, keychain, deadline)? => Ok(()),
        None => Err(SetupError::Invalid("the secret is required".into())),
    }
}

/// The address, project and board client of a write; the board key in `authenticated` mode.
struct Board {
    client: Client,
    url: String,
}

fn board(state: &Path, env: &Env, deadline: Instant) -> Result<Board, SetupError> {
    let config = object(&state.join("config.json"))?;
    let url = text(&config, "paperclip_api_url")
        .ok_or_else(|| SetupError::Invalid("save the Paperclip address first".into()))?
        .to_owned();
    let mode = Client::deployment_mode(&url, deadline)
        .map_err(|_| SetupError::Paperclip("Paperclip does not answer".into()))?;
    let client = client_for(&url, &mode, BOARD_KEY, env, deadline)?.ok_or_else(|| {
        SetupError::Paperclip("the Paperclip board key is not in Keychain; use Make keys".into())
    })?;
    Ok(Board { client, url })
}

fn send(
    board: &Board,
    method: &str,
    path: &str,
    body: Option<Value>,
    what: &str,
    deadline: Instant,
) -> Result<Value, SetupError> {
    board
        .client
        .request_until(method, path, body.as_ref(), &[], deadline)
        .and_then(Response::require_success)
        .map_err(|error| SetupError::Paperclip(format!("{what} failed in Paperclip: {error}")))
}

fn id_of(value: &Value, what: &str) -> Result<String, SetupError> {
    value["id"]
        .as_str()
        .filter(|id| path_id(id).is_ok())
        .map(str::to_owned)
        .ok_or_else(|| SetupError::Paperclip(format!("Paperclip returned no {what} ID")))
}

fn company(
    state: &Path,
    env: &Env,
    form: CompanyForm,
    deadline: Instant,
) -> Result<(), SetupError> {
    let name = form.name.trim();
    if name.is_empty() || name.len() > 100 || name.chars().any(char::is_control) {
        return Err(SetupError::Invalid("invalid company name".into()));
    }
    let repo = clone_origin(Path::new(&form.clone))
        .map_err(|reason| SetupError::Invalid(format!("trusted clone: {reason}")))?;

    let config = object(&state.join("config.json"))?;
    if text(&config, "project_id").is_some() {
        return Err(SetupError::Conflict(
            "Flow already has a company and project".into(),
        ));
    }
    let board = board(state, env, deadline)?;

    // A company made by an earlier try is kept, so a retry makes no second one.
    let company = match text(&config, "company_id") {
        Some(company) => company.to_owned(),
        None => {
            let made = send(
                &board,
                "POST",
                "/api/companies",
                Some(json!({"name": name})),
                "Making the company",
                deadline,
            )?;
            let company = id_of(&made, "company")?;
            write_fields(state, map([("company_id", json!(company))]))?;
            company
        }
    };

    let project = send(
        &board,
        "POST",
        &format!("/api/companies/{company}/projects"),
        Some(json!({"name": "Flow", "workspace": {
            "name": "Flow trusted clone", "cwd": form.clone, "isPrimary": true,
        }})),
        "Making the project",
        deadline,
    )?;
    let project = id_of(&project, "project")?;

    let mut fields = map([
        ("project_id", json!(project)),
        ("repo", json!(repo)),
        ("base_branch", json!(form.base_branch)),
    ]);
    if text(&config, "paperclip_web_url").is_none() {
        fields.insert("paperclip_web_url".into(), json!(board.url));
    }
    if config.get("tree_task_limit").is_none() {
        fields.insert("tree_task_limit".into(), json!(DEFAULT_TREE_TASK_LIMIT));
    }
    write_fields(state, fields)
}

/// Make or repair the agent, the routine and its webhook trigger; store the trigger bearer in
/// Keychain (it never reaches a screen) and save the routine in `receiver.json`.
fn routine(state: &Path, env: &Env, deadline: Instant) -> Result<String, SetupError> {
    let config = object(&state.join("config.json"))?;
    let (Some(company), Some(project)) = (text(&config, "company_id"), text(&config, "project_id"))
    else {
        return Err(SetupError::Invalid("create the company first".into()));
    };
    let (company, project) = (path_id(company)?.to_owned(), path_id(project)?.to_owned());
    let board = board(state, env, deadline)?;
    let named = |list: &Value, key: &str, name: &str| {
        list.as_array()
            .into_iter()
            .flatten()
            .find(|item| item[key] == name)
            .and_then(|item| item["id"].as_str())
            .filter(|id| path_id(id).is_ok())
            .map(str::to_owned)
    };

    let adapter = json!({
        "command": env.flow_bin.join("flow-wrap"),
        "args": [cli::STATE_DIR, state, cli::TIME_LIMIT_SECS, TIME_LIMIT_SECS.to_string(),
            cli::COMMAND_START, "/usr/bin/true"],
        // The time limit, the 600 s push and a minute of margin.
        "timeoutSec": TIME_LIMIT_SECS + 660, "graceSec": 30,
    });
    let agents = send(
        &board,
        "GET",
        &format!("/api/companies/{company}/agents"),
        None,
        "Listing agents",
        deadline,
    )?;
    let agent = match named(&agents, "name", AGENT_NAME) {
        Some(agent) => {
            send(
                &board,
                "PATCH",
                &format!("/api/agents/{agent}"),
                Some(
                    json!({"adapterType": "process", "adapterConfig": adapter, "replaceAdapterConfig": true}),
                ),
                "Changing the agent",
                deadline,
            )?;
            agent
        }
        None => id_of(
            &send(
                &board,
                "POST",
                &format!("/api/companies/{company}/agents"),
                Some(
                    json!({"name": AGENT_NAME, "adapterType": "process", "adapterConfig": adapter}),
                ),
                "Making the agent",
                deadline,
            )?,
            "agent",
        )?,
    };

    let policy = json!({
        "title": ROUTINE_TITLE, "projectId": project, "assigneeAgentId": agent,
        "concurrencyPolicy": "always_enqueue", "activityGatePolicy": "always",
    });
    let routines = send(
        &board,
        "GET",
        &format!("/api/companies/{company}/routines"),
        None,
        "Listing routines",
        deadline,
    )?;
    let routine = match named(&routines, "title", ROUTINE_TITLE) {
        Some(routine) => {
            send(
                &board,
                "PATCH",
                &format!("/api/routines/{routine}"),
                Some(policy),
                "Changing the routine",
                deadline,
            )?;
            routine
        }
        None => id_of(
            &send(
                &board,
                "POST",
                &format!("/api/companies/{company}/routines"),
                Some(policy),
                "Making the routine",
                deadline,
            )?,
            "routine",
        )?,
    };

    let found = send(
        &board,
        "GET",
        &format!("/api/routines/{routine}"),
        None,
        "Reading the routine",
        deadline,
    )?;
    let trigger = found["triggers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|trigger| {
            trigger["kind"] == "webhook"
                && trigger["signingMode"] == "bearer"
                && trigger["enabled"] == true
        });
    let receiver = object(&state.join("receiver.json"))?;
    let keychain = env.keychain.as_deref();
    let (public, secret) = match trigger {
        // The bearer is shown once, so a trigger whose bearer is not stored gets a new one.
        Some(trigger)
            if trigger["publicId"].as_str() == text(&receiver, "routine_trigger_id")
                && keychain::exists(TRIGGER_BEARER, keychain, deadline)? =>
        {
            (trigger["publicId"].as_str().map(str::to_owned), None)
        }
        Some(trigger) => {
            let id = id_of(trigger, "trigger")?;
            let rotated = send(
                &board,
                "POST",
                &format!("/api/routine-triggers/{id}/rotate-secret"),
                Some(json!({})),
                "Rotating the trigger bearer",
                deadline,
            )?;
            (
                trigger["publicId"].as_str().map(str::to_owned),
                rotated["secretMaterial"]["webhookSecret"]
                    .as_str()
                    .map(str::to_owned),
            )
        }
        None => {
            let made = send(
                &board,
                "POST",
                &format!("/api/routines/{routine}/triggers"),
                Some(json!({"kind": "webhook", "signingMode": "bearer"})),
                "Making the trigger",
                deadline,
            )?;
            (
                made["trigger"]["publicId"].as_str().map(str::to_owned),
                made["secretMaterial"]["webhookSecret"]
                    .as_str()
                    .map(str::to_owned),
            )
        }
    };
    let public = public
        .filter(|id| path_id(id).is_ok())
        .ok_or_else(|| SetupError::Paperclip("Paperclip returned no trigger ID".into()))?;
    if let Some(secret) = secret {
        store_secret(TRIGGER_BEARER, Some(&secret), env, deadline)?;
    }

    write_receiver(
        state,
        map([
            ("routine_id", json!(routine)),
            ("routine_trigger_id", json!(public)),
            ("paperclip_api_url", json!(board.url)),
        ]),
    )?;
    Ok(restart_receiver(env, deadline))
}

/// Three probes of the public Linear host, with no secret: two must be refused at the edge,
/// and a bad signature must reach the receiver and get its 401.
fn edge(state: &Path, env: &Env, checks: &Checks, deadline: Instant) -> Result<(), SetupError> {
    let receiver = object(&state.join("receiver.json"))?;
    let host = receiver
        .get("linear")
        .and_then(|linear| linear["public_host"].as_str())
        .filter(|host| super::write::public_host(host))
        .ok_or_else(|| SetupError::Invalid("save the Linear public host first".into()))?
        .to_owned();

    let probe = |method: &str, path: &str, extra: &[&str]| {
        let output = crate::group::output_until(
            Command::new(&env.curl)
                .args([
                    "--max-time",
                    "10",
                    "-s",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{http_code}",
                    "-X",
                    method,
                ])
                .args(extra)
                .arg(format!("https://{host}{path}")),
            deadline,
            64,
        );
        output
            .ok()
            .map(|(_, code)| String::from_utf8_lossy(&code).trim().to_owned())
            .filter(|code| code.len() == 3 && code != "000")
    };

    let mut lines = Vec::new();
    let mut ok = true;
    let mut no_answer = false;
    let checks_list: [(&str, &str, &[&str], &[&str]); 3] = [
        ("GET", "/linear", &[], &["403", "404"]),
        ("POST", "/api/health", &[], &["403", "404"]),
        (
            "POST",
            "/linear",
            &[
                "-H",
                "Content-Type: application/json",
                "-H",
                "Linear-Signature: invalid",
                "--data",
                "{}",
            ],
            &["401"],
        ),
    ];
    for (index, (method, path, extra, wanted)) in checks_list.into_iter().enumerate() {
        let seen = probe(method, path, extra);
        let passed = seen.as_deref().is_some_and(|code| wanted.contains(&code));
        if index == 0 && seen.is_none() {
            no_answer = true;
        }
        ok &= passed;
        lines.push(format!(
            "{method} {path}: {} (want {})",
            seen.as_deref().unwrap_or("no answer"),
            wanted.join(" or ")
        ));
    }
    checks.save_edge(EdgeCheck {
        ok,
        no_answer,
        lines,
    });
    Ok(())
}

/// Start the Cloudflare tunnel with `expose flow-linear` (Decision 8 A).
fn tunnel(env: &Env, deadline: Instant) -> Result<String, SetupError> {
    let status = Command::new(&env.expose)
        .arg("flow-linear")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| crate::keychain::wait(&mut child, deadline));
    match status {
        Ok(status) if status.success() => Ok("Tunnel started; run Check edge".into()),
        Ok(status) => Err(SetupError::Invalid(format!(
            "expose flow-linear failed ({status})"
        ))),
        Err(_) => Err(SetupError::Invalid(
            "expose flow-linear could not run".into(),
        )),
    }
}
