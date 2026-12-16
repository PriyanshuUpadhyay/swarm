//! Server actions.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ActionTarget {
    pub(super) session: String,
    pub(super) agent: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendAction {
    pub(super) session: String,
    pub(super) agent: String,
    pub(super) text: String,
    #[serde(default)]
    pub(super) flow_followup: bool,
    #[serde(skip, default = "std::time::Instant::now")]
    pub(super) received: std::time::Instant,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerAction {
    pub(super) session: String,
    pub(super) agent: String,
    pub(super) prompt_id: String,
    #[serde(default)]
    pub(super) choice: Option<usize>,
    /// Typed text for a question that takes text (`Prompt::input`), sent in place of a choice.
    #[serde(default)]
    pub(super) text: Option<String>,
    /// Full batch of answers for multi-question / MCQ / always-typeable prompts.
    #[serde(default)]
    pub(super) answers: Option<Vec<swarm::question::QuestionAnswer>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SessionAction {
    pub(super) ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewChat {
    pub(super) cwd: String,
    pub(super) role: Option<String>,
    pub(super) provider: Option<String>,
    pub(super) model: Option<String>,
    pub(super) account: Option<String>,
    pub(super) effort: Option<String>,
    /// The first prompt, sent once the chair is ready. It names a new chat worktree (ADR 0149).
    pub(super) prompt: Option<String>,
    /// Where the chat runs. Absent keeps ADR 0146: a hub's main makes the chat's own worktree.
    pub(super) place: Option<Place>,
}

/// Where a new chat runs (ADR 0149). `new` makes the chat its own worktree in `cwd`'s git
/// project, and `here` starts it in `cwd`. `branch`, `pr` and `issue` make or open a worktree in
/// `cwd`'s project, as New workspace did.
#[derive(Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Place {
    New,
    /// Like `new`, but Flow, not the owner, requested the start.
    FlowNew,
    Here,
    Branch {
        branch: String,
    },
    Pr {
        number: u64,
    },
    /// The owner did not pick this checkout. Require Flow's source repository.
    FlowPr {
        number: u64,
        repo: String,
    },
    Issue {
        number: u64,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResumeChat {
    pub(super) session: String,
    /// Flow's expected archive state. Omit for an ordinary, active-chat resume.
    pub(super) flow_archived: Option<bool>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) account: Option<String>,
}

pub(super) enum Action {
    Send(SendAction),
    PullBack(ActionTarget),
    Interrupt(ActionTarget),
    Answer(AnswerAction),
    Close(ActionTarget),
    Archive(SessionAction),
    Unarchive(SessionAction),
    New(NewChat),
    Resume(ResumeChat),
    Continue(ContinueChat),
    Recover(fallback::Failure, i64),
    Archived,
    Choices(choices::ChoiceWrite),
    RefreshView,
    Lifecycle(LifecycleAction),
    UsageRefresh(swarm::providers::Provider),
    Hud(HudWrite),
    Setup(SetupWrite),
    Owner(OwnerWrite),
}

pub(super) struct ActionJob {
    pub(super) action: Action,
    pub(super) reply: oneshot::Sender<Result<Value, ApiError>>,
}

pub(super) struct CliCall {
    pub(super) args: Vec<String>,
    pub(super) cwd: PathBuf,
    pub(super) session: Option<String>,
    pub(super) adapter: String,
}

impl CliCall {
    pub(super) fn default_adapter(&mut self) {
        if self.adapter.is_empty() {
            self.adapter = "tmux-swarm".into();
        }
    }

    pub(super) fn args(&self, args: &[&str]) -> Self {
        Self {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: self.cwd.clone(),
            session: self.session.clone(),
            adapter: self.adapter.clone(),
        }
    }
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value).map_err(|err| error(StatusCode::BAD_REQUEST, &err.to_string()))
}

// A bridge that predates sendUnconfirmed can replay an existing batch or mark a new
// one delivered. Check support before queueing work, not after dispatch.
fn require_send_capability(
    action: &Action,
    headers: &axum::http::HeaderMap,
) -> Result<(), ApiError> {
    let sends = matches!(action, Action::Send(_))
        || matches!(action, Action::New(chat) if matches!(chat.place, Some(Place::Issue { .. }))
            || chat.prompt.as_deref().is_some_and(|p| !p.trim().is_empty()));
    if sends
        && headers
            .get("x-swarm-send-unconfirmed")
            .is_none_or(|v| v != "1")
    {
        return Err(error(
            StatusCode::PRECONDITION_REQUIRED,
            "Update the app or Flow bridge before sending. Clients must support X-Swarm-Send-Unconfirmed: 1.",
        ));
    }
    Ok(())
}

pub(super) fn post_action<T: serde::de::DeserializeOwned>(
    make: impl Fn(T) -> Action + Clone + Send + Sync + 'static,
    object_only: bool,
) -> MethodRouter<App> {
    post(
        move |State(app): State<App>, headers: axum::http::HeaderMap, Body(body): Body<Value>| {
            let make = make.clone();
            async move {
                if object_only && !body.is_object() {
                    return Err(error(StatusCode::BAD_REQUEST, "JSON object required"));
                }
                let action = make(decode(body)?);
                require_send_capability(&action, &headers)?;
                enqueue_action(&app, action).await.map(Json)
            }
        },
    )
}

pub(super) fn post_chat<T: serde::de::DeserializeOwned + 'static>(
    make: fn(T) -> Action,
) -> MethodRouter<App> {
    post_action(make, true)
}

pub(super) async fn archived_sessions(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    enqueue_action(&app, Action::Archived).await.map(Json)
}

pub(super) async fn enqueue_action(app: &App, action: Action) -> Result<Value, ApiError> {
    let (reply, result) = oneshot::channel();
    app.actions
        .send(ActionJob { action, reply })
        .await
        .map_err(|_| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "action coordinator stopped",
            )
        })?;
    result.await.map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "action coordinator failed",
        )
    })?
}

type Lanes = HashSet<Option<String>>;

impl Action {
    // Archive batches keep the shared lane and cannot race a resume or send for any target.
    fn lanes(&self) -> (Lanes, bool) {
        let (primary, bump) = self.policy();
        let mut lanes = Lanes::from([primary.map(str::to_owned)]);
        if let Self::Archive(body) | Self::Unarchive(body) = self {
            lanes.extend(body.ids.iter().cloned().map(Some));
        }
        (lanes, bump)
    }

    pub(super) fn policy(&self) -> (Option<&str>, bool) {
        match self {
            Self::Send(body) => (Some(&body.session), true),
            Self::Recover(failure, _) => (Some(&failure.session), true),
            Self::Continue(body) => (Some(&body.old_session), true),
            Self::Resume(body) => (Some(&body.session), true),
            Self::Interrupt(body) | Self::Close(body) | Self::PullBack(body) => {
                (Some(&body.session), true)
            }
            Self::Answer(body) => (Some(&body.session), true),
            Self::New(_) | Self::Archive(_) | Self::Unarchive(_) => (None, true),
            Self::Archived
            | Self::Choices(_)
            | Self::Lifecycle(_)
            | Self::UsageRefresh(_)
            | Self::Hud(_)
            | Self::Owner(_)
            | Self::RefreshView => (None, false),
            // A plugin install can take minutes, so do not queue it behind folds and archives.
            Self::Setup(_) => (Some("setup"), false),
        }
    }
}

pub(super) fn start_action_queue(app: &App, mut queue: mpsc::Receiver<ActionJob>) {
    let weak = Arc::downgrade(app);
    tokio::spawn(async move {
        let mut pending: VecDeque<(Lanes, bool, ActionJob)> = VecDeque::new();
        let mut active = Lanes::new();
        let mut workers = tokio::task::JoinSet::new();

        let mut accepting = true;

        loop {
            let mut index = 0;
            while index < pending.len() {
                // A send must not pass an archive waiting for another target's resume.
                let lanes = &pending[index].0;
                if !active.is_disjoint(lanes)
                    || pending
                        .range(..index)
                        .any(|(prior, _, _)| !prior.is_disjoint(lanes))
                {
                    index += 1;
                    continue;
                }

                let (lanes, bump, job) = pending.remove(index).unwrap();
                let Some(app) = weak.upgrade() else { return };
                active.extend(lanes.iter().cloned());
                workers.spawn(async move {
                    // An accepted action continues if its HTTP connection closes.
                    let result = execute_action(&app, job.action).await;
                    if bump {
                        app.hub.lock().unwrap().bump();
                        app.wake_coordinator();
                    }
                    let _ = job.reply.send(result);
                    lanes
                });
            }

            if !accepting && workers.is_empty() {
                break;
            }
            tokio::select! {
                // A batch can hold many lanes, but counts as one job.
                job = queue.recv(), if accepting && pending.len() + workers.len() < 64 => {
                    match job {
                        Some(job) => {
                            let (lanes, bump) = job.action.lanes();
                            pending.push_back((lanes, bump, job));
                        }
                        None => accepting = false,
                    }
                }

                result = workers.join_next(), if !workers.is_empty() => {
                    match result {
                        Some(Ok(lanes)) => {
                            for lane in lanes {
                                active.remove(&lane);
                            }
                        }
                        // A failed owner stops all lanes rather than retrying uncertain mutations.
                        _ => break,
                    }
                }
            }
        }
    });
}

pub(super) fn action_session(app: &Server, session: &str) -> Result<CliCall, ApiError> {
    let connection = read_connection(&app.root)?;
    session_call(&connection, session)
}

fn session_call(connection: &rusqlite::Connection, session: &str) -> Result<CliCall, ApiError> {
    let row = connection
        .query_row(
            "SELECT cwd, adapter FROM session WHERE id = ?1",
            [session],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
        )
        .optional()?;
    let (cwd, adapter) = row.ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown session"))?;
    Ok(CliCall {
        args: Vec::new(),
        cwd: cwd.into(),
        session: Some(session.to_owned()),
        adapter: adapter.unwrap_or_default(),
    })
}

pub(super) fn current_source(app: &App, id: &str) -> Result<CliCall, ApiError> {
    let connection = read_connection(&app.root)?;
    let call = session_call(&connection, id)?;

    let (archived, continued) = swarm::store::continuation_source_state(&connection, id)?;
    if archived {
        return Err(error(
            StatusCode::CONFLICT,
            "This chat is archived. Unarchive it first.",
        ));
    }

    if continued {
        return Err(error(
            StatusCode::CONFLICT,
            swarm::store::CHAT_CONTINUED_MESSAGE,
        ));
    }
    Ok(call)
}

pub(super) fn history_read_error(err: rusqlite::Error) -> ApiError {
    map_history_error(
        err,
        HistoryErrorMessages {
            missing: "Chat not found. Open a chat from the sidebar.",
            invalid: "This chat has an invalid history link. Open a different chat.",
            failed: "Could not read this chat's history. Try again.",
        },
    )
}

pub(super) struct HistoryErrorMessages {
    pub(super) missing: &'static str,
    pub(super) invalid: &'static str,
    pub(super) failed: &'static str,
}

pub(super) fn map_history_error(
    err: rusqlite::Error,
    HistoryErrorMessages {
        missing,
        invalid,
        failed,
    }: HistoryErrorMessages,
) -> ApiError {
    match err {
        rusqlite::Error::QueryReturnedNoRows => error(StatusCode::NOT_FOUND, missing),
        rusqlite::Error::InvalidQuery => error(StatusCode::CONFLICT, invalid),
        _ => error(StatusCode::INTERNAL_SERVER_ERROR, failed),
    }
}

#[cfg(test)]
#[path = "actions/tests.rs"]
mod tests;
