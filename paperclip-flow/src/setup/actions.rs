//! The one action of each setup row. Secret fields go to Keychain and nowhere else.

use super::{
    Checks, EdgeCheck, Env, LINEAR_SECRET, SETUP_LOCK, SLACK_TOKEN, SetupError, client_for,
    clone::branch_name,
    clone_origin, lock_error, object, restart_receiver, text,
    write::{check_merged, saved_public_host, write_fields, write_receiver},
};
use crate::{
    keychain, lock,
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

/// The owner's limits in `config.json`; a missing one keeps its saved value.
pub struct LimitsForm {
    pub tree_task_limit: Option<u64>,
    pub ask_first_deadline_secs: Option<u64>,
}

pub enum Step {
    Paperclip { api_url: String, web_url: String },
    Keys,
    Company(CompanyForm),
    Routine,
    Proxy { agent_api_url: String },
    Limits(LimitsForm),
    Box,
    Slack(SlackForm),
    Linear(LinearForm),
    Edge,
    Tunnel,
}

/// Run the action of one row, alone: a second action while one runs is `Busy`. The answer is a
/// notice for the page, such as the next outside step, or none.
pub fn act(
    state: &Path,
    env: &Env,
    checks: &Checks,
    step: Step,
    deadline: Instant,
) -> Result<Option<String>, SetupError> {
    std::fs::create_dir_all(state)?;
    let _alone = lock::try_exclusive(&state.join(SETUP_LOCK))
        .map_err(lock_error)?
        .ok_or(SetupError::Busy)?;

    match step {
        Step::Paperclip { api_url, web_url } => {
            let web_url = if web_url.is_empty() {
                api_url.clone()
            } else {
                web_url
            };
            let fields = [
                ("paperclip_api_url", json!(api_url)),
                ("paperclip_web_url", json!(web_url)),
            ];
            write_fields(state, map(fields)).map(|()| None)
        }

        Step::Keys => paperclip_auth::make_board_key(state, false, env.keychain.as_deref())
            .map(|stored| Some(stored.message()))
            .map_err(|error| SetupError::Paperclip(error.to_string())),
        Step::Company(form) => company(state, env, form, deadline).map(|()| None),
        Step::Routine => super::routine::routine(state, env, deadline).map(Some),
        Step::Proxy { agent_api_url } => {
            write_fields(state, map([("agent_api_url", json!(agent_api_url))])).map(|()| None)
        }
        Step::Limits(form) => limits(state, form).map(|()| None),
        Step::Box => super::agent::probe(state, env, checks, deadline).map(|()| None),

        Step::Slack(form) => {
            let slack = json!({"workspace_id": form.workspace_id, "channel_ids": form.channel_ids});
            write_receiver(state, map([("slack", slack)]), || {
                store_secret(SLACK_TOKEN, form.app_token.as_deref(), env, deadline)
            })?;
            Ok(Some(restart_receiver(env, deadline)))
        }

        Step::Linear(form) => {
            let linear = json!({
                "organization_id": form.organization_id, "team_id": form.team_id,
                "trigger_label_id": form.trigger_label_id,
                "closed_state_ids": form.closed_state_ids,
                "canceled_state_ids": form.canceled_state_ids,
                "public_host": form.public_host,
            });
            write_receiver(state, map([("linear", linear)]), || {
                store_secret(LINEAR_SECRET, form.signing_secret.as_deref(), env, deadline)
            })?;
            Ok(Some(restart_receiver(env, deadline)))
        }

        Step::Edge => edge(state, env, checks, deadline).map(|()| None),
        Step::Tunnel => tunnel(env, deadline).map(Some),
    }
}

pub(super) fn map<const N: usize>(fields: [(&str, Value); N]) -> Map<String, Value> {
    fields
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// Store a secret field and read it back, because `security -i` exits 0 also when its command
/// failed. An empty field keeps a stored item; a missing item is an error.
pub(super) fn store_secret(
    service: &str,
    secret: Option<&str>,
    env: &Env,
    deadline: Instant,
) -> Result<(), SetupError> {
    let keychain = env.keychain.as_deref();
    let refused = || SetupError::Local("Keychain did not store the secret".into());

    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return match keychain::exists(service, keychain, deadline) {
            Ok(true) => Ok(()),
            Ok(false) => Err(SetupError::Invalid("the secret is required".into())),
            Err(_) => Err(SetupError::Local("Keychain could not be read".into())),
        };
    };

    // A secret that Keychain's command line cannot take is the request's fault, not the Mac's.
    if !keychain::storable(secret) {
        return Err(SetupError::Invalid(
            "the secret has a character (\", \\ or a control character) or length that Keychain cannot take".into(),
        ));
    }
    keychain::store(service, KEYCHAIN_ACCOUNT, secret, keychain, deadline)
        .map_err(|_| refused())?;
    match keychain::read_in(service, keychain, deadline) {
        Ok(Some(stored)) if stored == secret => Ok(()),
        _ => Err(refused()),
    }
}

/// The address and board client of a write, with the board key in `authenticated` mode, and the
/// deadline of all its calls.
pub(super) struct Board {
    client: Client,
    pub(super) url: String,
    pub(super) deadline: Instant,
}

pub(super) fn board(state: &Path, env: &Env, deadline: Instant) -> Result<Board, SetupError> {
    let config = object(&state.join("config.json"))?;
    let url = text(&config, "paperclip_api_url")
        .ok_or_else(|| SetupError::Invalid("save the Paperclip address first".into()))?
        .to_owned();
    let mode = Client::deployment_mode(&url, deadline)
        .map_err(|_| SetupError::Paperclip("Paperclip does not answer".into()))?;

    let client = client_for(&url, &mode, BOARD_KEY, env, deadline)?.ok_or_else(|| {
        SetupError::Paperclip("the Paperclip board key is not in Keychain; use Make keys".into())
    })?;
    Ok(Board {
        client,
        url,
        deadline,
    })
}

impl Board {
    /// One Paperclip call that must succeed; `what` names the step in the error.
    pub(super) fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        what: &str,
    ) -> Result<Value, SetupError> {
        self.client
            .request_until(method, path, body.as_ref(), &[], self.deadline)
            .and_then(Response::require_success)
            .map_err(|error| SetupError::Paperclip(format!("{what} failed in Paperclip: {error}")))
    }

    /// `call`, and the `id` of its answer.
    pub(super) fn make(&self, path: &str, body: Value, what: &str) -> Result<String, SetupError> {
        id_of(&self.call("POST", path, Some(body), what)?, what)
    }
}

pub(super) fn id_of(value: &Value, what: &str) -> Result<String, SetupError> {
    value["id"]
        .as_str()
        .filter(|id| path_id(id).is_ok())
        .map(str::to_owned)
        .ok_or_else(|| SetupError::Paperclip(format!("{what}: Paperclip returned no ID")))
}

/// The list item whose `key` is `name`, by its ID.
pub(super) fn named(list: &Value, key: &str, name: &str) -> Option<String> {
    list.as_array()
        .into_iter()
        .flatten()
        .find(|item| item[key] == name)
        .and_then(|item| item["id"].as_str())
        .filter(|id| path_id(id).is_ok())
        .map(str::to_owned)
}

/// Make the company and its Flow project. Every field is checked before the first Paperclip
/// call, so a bad form makes nothing in Paperclip.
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

    let repo = clone_origin(Path::new(&form.clone), deadline)
        .map_err(|reason| SetupError::Invalid(format!("trusted clone: {reason}")))?;
    if !branch_name(&form.base_branch, deadline) {
        return Err(SetupError::Invalid("invalid base_branch".into()));
    }

    let config = object(&state.join("config.json"))?;
    if text(&config, "project_id").is_some() {
        return Err(SetupError::Conflict(
            "Flow already has a company and project".into(),
        ));
    }
    let Some(api_url) = text(&config, "paperclip_api_url") else {
        return Err(SetupError::Invalid(
            "save the Paperclip address first".into(),
        ));
    };

    // The file that the last write saves, with stand-in IDs, must pass that write's check before
    // the first Paperclip call: a refused write after the project exists would leave its ID
    // unsaved, and a retry would make a second project.
    let mut fields = map([
        ("repo", json!(repo)),
        ("base_branch", json!(form.base_branch)),
    ]);
    if text(&config, "paperclip_web_url").is_none() {
        fields.insert("paperclip_web_url".into(), json!(api_url));
    }
    if config.get("tree_task_limit").is_none() {
        fields.insert("tree_task_limit".into(), json!(DEFAULT_TREE_TASK_LIMIT));
    }

    let mut planned = fields.clone();
    planned.insert("project_id".into(), json!("planned-project"));
    if text(&config, "company_id").is_none() {
        planned.insert("company_id".into(), json!("planned-company"));
    }
    check_merged(config.clone(), planned)?;

    let board = board(state, env, deadline)?;

    // A company made by an earlier try is kept, so a retry makes no second one.
    let company = match text(&config, "company_id") {
        Some(company) => company.to_owned(),
        None => {
            let company = board.make(
                "/api/companies",
                json!({"name": name}),
                "Making the company",
            )?;
            write_fields(state, map([("company_id", json!(company))]))?;
            company
        }
    };

    let workspace = json!({"name": "Flow trusted clone", "cwd": form.clone, "isPrimary": true});
    let body = json!({"name": "Flow", "workspace": workspace});
    let path = format!("/api/companies/{company}/projects");
    let project = board.make(&path, body, "Making the project")?;

    fields.insert("project_id".into(), json!(project));
    write_fields(state, fields)
}

fn limits(state: &Path, form: LimitsForm) -> Result<(), SetupError> {
    let fields: Map<String, Value> = [
        ("tree_task_limit", form.tree_task_limit),
        ("ask_first_deadline_secs", form.ask_first_deadline_secs),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some((key.to_owned(), json!(value?))))
    .collect();
    if fields.is_empty() {
        return Err(SetupError::Invalid("give a limit to change".into()));
    }
    write_fields(state, fields)
}

/// Three probes of the public Linear host, with no secret: two must be refused at the edge,
/// and a bad signature must reach the receiver and get its 401.
fn edge(state: &Path, env: &Env, checks: &Checks, deadline: Instant) -> Result<(), SetupError> {
    let receiver = object(&state.join("receiver.json"))?;
    let host = saved_public_host(&receiver)
        .ok_or_else(|| SetupError::Invalid("save the Linear public host first".into()))?
        .to_owned();

    let probe = |method: &str, path: &str, extra: &[&str]| {
        let mut curl = Command::new(&env.curl);
        curl.args(["--max-time", "10", "-s", "-o", "/dev/null"])
            .args(["-w", "%{http_code}", "-X", method])
            .args(extra)
            .arg(format!("https://{host}{path}"));
        let (_, code) = crate::group::output_until(&mut curl, deadline, 64).ok()?;
        let code = String::from_utf8_lossy(&code).trim().to_owned();
        (code.len() == 3 && code != "000").then_some(code)
    };

    let json = ["-H", "Content-Type: application/json", "--data", "{}"];
    let signed = [&json[..], &["-H", "Linear-Signature: invalid"]].concat();
    let probes: [(&str, &str, &[&str], &[&str]); 3] = [
        ("GET", "/linear", &[], &["403", "404"]),
        ("POST", "/api/health", &[], &["403", "404"]),
        ("POST", "/linear", &signed, &["401"]),
    ];

    let mut check = EdgeCheck {
        ok: true,
        no_answer: false,
        lines: Vec::new(),
    };
    for (index, (method, path, extra, wanted)) in probes.into_iter().enumerate() {
        let seen = probe(method, path, extra);
        check.no_answer |= index == 0 && seen.is_none();
        check.ok &= seen.as_deref().is_some_and(|code| wanted.contains(&code));
        let seen = seen.as_deref().unwrap_or("no answer");
        check.lines.push(format!(
            "{method} {path}: {seen} (want {})",
            wanted.join(" or ")
        ));
    }

    checks.save_edge(check);
    Ok(())
}

/// Start the Cloudflare tunnel with `expose flow-linear` (Decision 8 A). A failure here is on
/// this Mac, not in the request.
fn tunnel(env: &Env, deadline: Instant) -> Result<String, SetupError> {
    // stdout goes nowhere: a tunnel that `expose` leaves running may hold a pipe open.
    let status = Command::new(&env.expose)
        .arg("flow-linear")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .and_then(|mut child| crate::group::wait_child(&mut child, deadline));

    match status {
        Ok(status) if status.success() => Ok("Tunnel started; run Check edge".into()),
        Ok(status) => Err(SetupError::Local(format!(
            "expose flow-linear failed ({status})"
        ))),
        Err(_) => Err(SetupError::Local("expose flow-linear could not run".into())),
    }
}
