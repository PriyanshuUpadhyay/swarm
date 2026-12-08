//! Phase 3 owner routes: setup, the held push answer, ask-first answers and Start again
//! (`paperclip-flow/state/page-api.md`, "Setup, push, ask-first and Start again routes").

use super::*;
use paperclip_flow::{
    ask::{self, AskError},
    needs, push_answer,
    restart::{self, RestartError},
    setup::{self, CompanyForm, Env, LimitsForm, LinearForm, SetupError, SlackForm, Step},
};
use std::{os::unix::process::CommandExt, time::Instant};

/// The deadline of a Paperclip answer or write that the page waits for.
const WRITE: Duration = Duration::from_secs(10);
/// The edge probes run three 10 s requests; the tunnel start waits as long, and the box probe
/// waits up to 20 s for its box.
const PROBES: Duration = Duration::from_secs(35);
const SETUP_READ: Duration = Duration::from_secs(5);

pub(in crate::serve) async fn setup_read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let state = state_dir(&app);
        let env = setup_env(&state);
        let rows = setup::read(&state, &env, &app.flow_setup, Instant::now() + SETUP_READ);
        Json(json!({"rows": rows.iter().map(setup::Row::to_json).collect::<Vec<_>>()}))
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read Flow setup",
        )
    })
}

#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::serve) enum SetupRequest {
    Paperclip {
        api_url: String,
        #[serde(default)]
        web_url: String,
    },
    Company {
        name: String,
        clone: String,
        base_branch: String,
    },
    Routine,

    Proxy {
        agent_api_url: String,
    },
    Limits {
        #[serde(default)]
        tree_task_limit: Option<u64>,
        #[serde(default)]
        ask_first_deadline_secs: Option<u64>,
    },
    Keys,
    Box,

    Slack {
        workspace_id: String,
        channel_ids: Vec<String>,
        #[serde(default)]
        app_token: Option<String>,
    },
    Linear {
        organization_id: String,
        team_id: String,
        trigger_label_id: String,
        closed_state_ids: Vec<String>,
        canceled_state_ids: Vec<String>,
        public_host: String,
        #[serde(default)]
        signing_secret: Option<String>,
    },

    Edge,
    Tunnel,
}

impl SetupRequest {
    fn step(self) -> Step {
        match self {
            Self::Paperclip { api_url, web_url } => Step::Paperclip { api_url, web_url },
            Self::Company {
                name,
                clone,
                base_branch,
            } => Step::Company(CompanyForm {
                name,
                clone,
                base_branch,
            }),

            Self::Routine => Step::Routine,
            Self::Proxy { agent_api_url } => Step::Proxy { agent_api_url },
            Self::Limits {
                tree_task_limit,
                ask_first_deadline_secs,
            } => Step::Limits(LimitsForm {
                tree_task_limit,
                ask_first_deadline_secs,
            }),
            Self::Keys => Step::Keys,
            Self::Box => Step::Box,

            Self::Slack {
                workspace_id,
                channel_ids,
                app_token,
            } => Step::Slack(SlackForm {
                workspace_id,
                channel_ids,
                app_token,
            }),

            Self::Linear {
                organization_id,
                team_id,
                trigger_label_id,
                closed_state_ids,
                canceled_state_ids,
                public_host,
                signing_secret,
            } => Step::Linear(LinearForm {
                organization_id,
                team_id,
                trigger_label_id,
                closed_state_ids,
                canceled_state_ids,
                public_host,
                signing_secret,
            }),

            Self::Edge => Step::Edge,
            Self::Tunnel => Step::Tunnel,
        }
    }
}

pub(in crate::serve) async fn setup_write(
    State(app): State<App>,
    body: Result<Json<SetupRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    // serde's rejection text quotes the wrong value, which can be a pasted secret.
    let step = body
        .map_err(|rejection| {
            ControlError::Reply(error(
                rejection.status(),
                "The setup request has a missing, unknown or wrong-typed field.",
            ))
        })?
        .0
        .step();
    let limit = if matches!(step, Step::Edge | Step::Tunnel | Step::Box) {
        PROBES
    } else {
        WRITE
    };

    let checks = app.clone();
    mutate(app, move |state, _| {
        let env = setup_env(state);
        let notice = setup::act(
            state,
            &env,
            &checks.flow_setup,
            step,
            Instant::now() + limit,
        )
        .map_err(setup_error)?;
        Ok(notice.map(|notice| json!({"notice": notice})))
    })
    .await
}

/// The setup programs. A unit test reads and writes only a keychain file in its own state
/// folder, never the owner's login keychain; each `keychain` call refuses a file that is missing.
/// The `accounts` row reads this swarm's own account list; a unit test reads none.
fn setup_env(state: &Path) -> Env {
    #[cfg(test)]
    return Env {
        keychain: Some(state.join("test.keychain-db")),
        swarm: "/usr/bin/false".into(),
        ..Env::for_state(state)
    };
    #[cfg(not(test))]
    Env {
        swarm: std::env::current_exe().unwrap_or_else(|_| "swarm".into()),
        ..Env::for_state(state)
    }
}

fn setup_error(failure: SetupError) -> ControlError {
    let (status, message) = match failure {
        SetupError::Invalid(message) => (StatusCode::BAD_REQUEST, message),
        SetupError::Conflict(message) => (StatusCode::CONFLICT, message),
        SetupError::Paperclip(message) => (StatusCode::BAD_GATEWAY, message),
        SetupError::Local(message) => (StatusCode::INTERNAL_SERVER_ERROR, message),
        SetupError::Busy => return ControlError::LockTimeout("Flow setup is busy. Try again."),
        SetupError::State(cause) => return state_error(cause),
    };
    ControlError::Reply(error(status, &message))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::serve) struct PushRequest {
    run_id: String,
    approve: bool,
}

/// `flow-watchdog --state-dir <state> approve-push|refuse-push <run>`, apart from serve.
pub(super) fn watchdog_command(
    watchdog: &Path,
    state: &Path,
    approve: bool,
    run_id: &str,
) -> std::process::Command {
    let verb = if approve {
        paperclip_flow::cli::APPROVE_PUSH
    } else {
        paperclip_flow::cli::REFUSE_PUSH
    };

    let mut command = std::process::Command::new(watchdog);
    command
        .arg(paperclip_flow::cli::STATE_DIR)
        .arg(state)
        .args([verb, run_id])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // Its own group, so a signal to serve's group does not stop a push.
        .process_group(0);

    command
}

/// Start flow-watchdog's answer to a held push and return at once: a push can take minutes
/// (`push_answer::RUNNING_SECS`). serve claims the answer file first, so a second answer gets 409,
/// and marks the answer failed when flow-watchdog ends before it takes the claim over.
pub(in crate::serve) async fn push(
    State(app): State<App>,
    body: Result<Json<PushRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;
    mutate(app, move |state, _| {
        if needs::held_push(state, &body.run_id)
            .map_err(state_error)?
            .is_none()
        {
            return Err(ControlError::Reply(error(
                StatusCode::NOT_FOUND,
                "No push of this run waits for you",
            )));
        }

        // A missing install is not a short outage, so it is a 500, not a 503.
        let watchdog = Env::for_state(state).flow_bin.join("flow-watchdog");
        if !watchdog.is_file() {
            return Err(ControlError::Reply(error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Flow binaries are not installed",
            )));
        }

        if let push_answer::Claim::Running =
            push_answer::claim(state, &body.run_id, body.approve, None).map_err(state_error)?
        {
            return Err(coded_error(
                StatusCode::CONFLICT,
                ControlCode::PushRunning,
                "An answer to this push is already running",
            ));
        }

        let started = watchdog_command(&watchdog, state, body.approve, &body.run_id).spawn();

        match started {
            Ok(mut child) => {
                let (state, run_id) = (state.to_owned(), body.run_id);
                std::thread::spawn(move || {
                    // The owner reads this line on the entry.
                    let status = child.wait().map_or_else(
                        |_| "its exit status could not be read".to_owned(),
                        |status| status.to_string(),
                    );

                    let ended = format!(
                        "flow-watchdog ended before the push started ({status}). Answer the push again."
                    );
                    if let Err(cause) = push_answer::fail_serve_claim(&state, &run_id, &ended) {
                        eprintln!(
                            "swarm serve: could not record the failed push answer of {run_id} ({})",
                            cause.kind()
                        );
                    }
                });

                Ok(None)
            }

            Err(_) => {
                let _ = push_answer::fail(state, &body.run_id, "flow-watchdog could not start");
                Err(ControlError::Reply(error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "flow-watchdog could not start",
                )))
            }
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::serve) struct AskRequest {
    id: String,
    approve: bool,
}

pub(in crate::serve) async fn ask(
    State(app): State<App>,
    body: Result<Json<AskRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;

    mutate(app, move |state, _| {
        ask::answer(state, &body.id, body.approve, Instant::now() + WRITE).map_err(ask_error)?;
        Ok(None)
    })
    .await
}

fn ask_error(failure: AskError) -> ControlError {
    match failure {
        AskError::NotFound => ControlError::Reply(error(
            StatusCode::NOT_FOUND,
            "No open ask-first request has this ID",
        )),
        AskError::NotPending => coded_error(
            StatusCode::CONFLICT,
            ControlCode::AskNotPending,
            "Paperclip no longer holds this request",
        ),
        AskError::Paperclip(message) => {
            ControlError::Reply(error(StatusCode::BAD_GATEWAY, &message))
        }
        AskError::State(cause) => state_error(cause),
    }
}

pub(in crate::serve) async fn start_again(
    State(app): State<App>,
    body: Result<Json<StopRunRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;
    mutate(app, move |state, _| {
        let restarted = restart::start_again(state, &body.run_id, Instant::now() + WRITE)
            .map_err(restart_error)?;
        let mut report = json!({"new_issue_key": restarted.new_issue_key});
        if restarted.comment_failed {
            report["notice"] = "The comment on the old task in Paperclip failed".into();
        }
        Ok(Some(report))
    })
    .await
}

fn restart_error(failure: RestartError) -> ControlError {
    let (code, message) = match failure {
        RestartError::NotBlockedYet => (
            ControlCode::NotBlockedYet,
            "Paperclip has not blocked the task yet. Try again when the run has ended.",
        ),
        RestartError::RunLive => (
            ControlCode::RunLive,
            "A run of this task is still live in Paperclip",
        ),

        RestartError::NotFound => {
            return ControlError::Reply(error(
                StatusCode::NOT_FOUND,
                "No stopped or failed run with this ID waits for you",
            ));
        }
        RestartError::WrongProject => {
            return ControlError::Reply(error(
                StatusCode::CONFLICT,
                "The task is not in the Flow project",
            ));
        }

        RestartError::TooManyRuns => {
            return ControlError::Reply(error(
                StatusCode::CONFLICT,
                "The agent has more runs since this task than Paperclip lists, so Flow cannot rule out a live run. Cancel the task and make a new one in Paperclip.",
            ));
        }

        RestartError::Paperclip(message) => {
            return ControlError::Reply(error(StatusCode::BAD_GATEWAY, &message));
        }
        RestartError::LockTimeout => {
            return ControlError::LockTimeout("Needs-you is busy. Try again.");
        }
        RestartError::State(cause) => return state_error(cause),
    };
    coded_error(StatusCode::CONFLICT, code, message)
}
