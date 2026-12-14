//! Server action execute.

use super::*;
use std::collections::BTreeSet;

pub(super) fn action_target(
    app: &Server,
    session: &str,
    agent: &str,
) -> Result<(CliCall, String), ApiError> {
    let call = action_session(app, session)?;
    let agent = if agent == "chair" {
        "orchestrator"
    } else {
        agent
    };
    let connection = read_connection(&app.root)?;
    let exists = connection
        .query_row(
            "SELECT 1 FROM agent WHERE session_id = ?1 AND id = ?2",
            (session, agent),
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if !exists {
        return Err(error(StatusCode::NOT_FOUND, "unknown session or agent"));
    }
    if call.adapter.trim().is_empty() {
        return Err(error(
            StatusCode::CONFLICT,
            "This session does not record an adapter, so Swarm cannot reach its panes.",
        ));
    }
    Ok((call, agent.to_owned()))
}

pub(super) async fn execute_action(app: &App, action: Action) -> Result<Value, ApiError> {
    match action {
        Action::Recover(failure, seq) => failure.recover(app, seq).await,
        Action::Send(body) => send(app, body).await,
        Action::Interrupt(body) => interrupt(app, body).await,
        Action::Close(body) => {
            let (call, agent) = action_target(app, &body.session, &body.agent)?;
            // The app closes at once; only an orchestrator's `swarm close` waits for a wrap-up.
            run_ok(app, call.args(&["close", "--now", &agent]), None).await
        }
        Action::Answer(body) => answer(app, body).await,
        Action::Archive(body) => set_archived(app, body, true).await,
        Action::Unarchive(body) => set_archived(app, body, false).await,
        Action::Archived => archived(app).await,
        Action::Choices(body) => {
            let app = app.clone();
            blocking(move || apply_choice(&app, body)).await?
        }
        Action::Lifecycle(action) => execute_lifecycle(app, action).await,
        Action::UsageRefresh(provider) => refresh_usage(app, provider).await,
        Action::Hud(body) if body.on => {
            run_cli(app, home_call(app, &["setup", "hud", "--yes"]), None).await?;
            hud_cli(app, "status").await
        }
        Action::Hud(_) => hud_cli(app, "uninstall").await,
        Action::Setup(body) => run_setup_write(app, body).await,
        Action::Owner(write) => run_owner_write(app, write).await,
        Action::RefreshView => {
            let app = app.clone();
            blocking(move || refresh_tree(&app)).await?
        }
        Action::PullBack(body) => pull_back(app, body).await,
        Action::New(body) => new_chat(app, body).await,
        Action::Resume(body) => {
            if body.flow_archived.is_some() {
                check_flow_workspace(app, &body.session).await?;
            }
            resume_chat(app, body).await
        }
        Action::Continue(body) => execute_continue(app, body).await,
    }
}

async fn run_ok(app: &App, call: CliCall, stdin: Option<String>) -> Result<Value, ApiError> {
    run_cli(app, call, stdin).await?;
    Ok(json!({"ok": true}))
}

async fn check_flow_workspace(app: &App, session: &str) -> Result<(), ApiError> {
    let app = app.clone();
    let id = session.to_owned();
    blocking(move || {
        let cwd = action_session(&app, &id)?.cwd;
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(error(StatusCode::CONFLICT, "The chat folder is missing."));
        }

        // The saved path and its symlink destination can belong to different workspaces.
        let resolved = cwd
            .canonicalize()
            .map_err(|_| error(StatusCode::CONFLICT, "Cannot resolve the chat folder."))?;
        refuse_read_only_paths(
            &app,
            &[&cwd.to_string_lossy(), &resolved.to_string_lossy()],
            "chat",
        )
    })
    .await?
}

async fn send(app: &App, body: SendAction) -> Result<Value, ApiError> {
    // Reserve the full CLI budget (including Enter) and a second for the HTTP reply
    // inside the Flow client's 25 seconds. Queueing and workspace checks share the rest.
    let latest_start = body.received + Duration::from_secs(4);
    let expired = || {
        error(
            StatusCode::GATEWAY_TIMEOUT,
            "Flow follow-up expired before typing.",
        )
    };
    if body.flow_followup && std::time::Instant::now() >= latest_start {
        return Err(expired());
    }

    let empty = || error(StatusCode::BAD_REQUEST, "swarm: empty text");
    if body.text.trim().is_empty() {
        return Err(empty());
    }

    let (call, agent) = action_target(app, &body.session, &body.agent)?;
    // A queued send must not reach a replaced chair. Ordinary sends can still
    // target archived chats; Flow checks both conditions again before typing.
    if agent == "orchestrator" && !body.flow_followup {
        let db = read_connection(&app.root)?;
        let (_, continued) = swarm::store::continuation_source_state(&db, &body.session)?;
        if continued {
            return Err(error(
                StatusCode::CONFLICT,
                swarm::store::CHAT_CONTINUED_MESSAGE,
            ));
        }
    }

    let text = if action_provider(app, &body.session, &agent)?
        == Some(swarm::providers::Provider::Claude)
    {
        claude_text::cleaned(&body.text)
    } else {
        body.text
    };
    if text.trim().is_empty() {
        return Err(empty());
    }

    // The source can change while Flow reads history after resume.
    if body.flow_followup {
        tokio::time::timeout_at(
            latest_start.into(),
            check_flow_workspace(app, &body.session),
        )
        .await
        .map_err(|_| expired())??;
        let current = current_source(app, &body.session)?;
        if current.cwd != call.cwd || current.adapter != call.adapter {
            return Err(error(StatusCode::CONFLICT, "The chat's target changed."));
        }

        if std::time::Instant::now() >= latest_start {
            return Err(expired());
        }
        let send = current.args(&["type", &agent, "--flow-followup"]);
        run_cli_in_cwd(app, send, Some(text.clone()), ACTION_TIMEOUT).await?;
        tokio::spawn(name_chat_worktree(app.clone(), current.cwd, text));
        return Ok(json!({"ok": true}));
    }

    // The prompt goes at once; the model can take seconds to name the branch (ADR 0158).
    tokio::spawn(name_chat_worktree(
        app.clone(),
        call.cwd.clone(),
        text.clone(),
    ));
    run_ok(app, call.args(&["type", &agent]), Some(text)).await
}

async fn answer(app: &App, body: AnswerAction) -> Result<Value, ApiError> {
    if body.prompt_id.trim().is_empty() || body.prompt_id.contains('\0') {
        return Err(error(StatusCode::BAD_REQUEST, "prompt_id required"));
    }

    let (call, agent) = action_target(app, &body.session, &body.agent)?;

    let (arg, stdin) = match (body.choice, body.text, body.answers) {
        (Some(choice), None, None) => (choice.to_string(), None),
        (None, Some(text), None) => ("--text".into(), Some(text)),
        (None, None, Some(answers)) => {
            let payload = serde_json::to_string(&swarm::question::QuestionBatchAnswer { answers })
                .map_err(|err| error(StatusCode::BAD_REQUEST, &err.to_string()))?;
            ("--answers".into(), Some(payload))
        }
        _ => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "give exactly one of choice, text, or answers",
            ));
        }
    };

    run_ok(
        app,
        call.args(&["answer", &agent, &body.prompt_id, &arg]),
        stdin,
    )
    .await
}

fn session_command(app: &App, args: &[&str]) -> CliCall {
    let mut call = home_call(app, args);
    call.default_adapter();
    call
}

async fn set_archived(app: &App, body: SessionAction, archive: bool) -> Result<Value, ApiError> {
    if body.ids.is_empty() {
        return Err(error(StatusCode::BAD_REQUEST, "session ids required"));
    }
    let folders = body
        .ids
        .iter()
        .map(|id| action_session(app, id).map(|call| call.cwd))
        .collect::<Result<_, _>>()?;
    let verb = if archive { "archive" } else { "unarchive" };
    let mut call = session_command(app, &["session", verb]);
    call.args.extend(body.ids.iter().cloned());
    let reply = run_ok(app, call, None).await?;
    if archive {
        drop_unnamed_chats(app, folders, body.ids).await;
    }
    Ok(reply)
}

async fn archived(app: &App) -> Result<Value, ApiError> {
    let call = session_command(app, &["sessions", "--json", "--archived"]);
    let output = run_cli(app, call, None).await?;
    let mut value: Value = serde_json::from_str(&output).map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "swarm returned invalid JSON",
        )
    })?;
    let sessions = value["sessions"].as_array_mut().ok_or_else(|| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "swarm returned invalid sessions",
        )
    })?;
    sessions.retain(|session| !session["archivedAt"].is_null());
    let app = app.clone();
    let titles = blocking(move || {
        let saved = choices_store::load(&app.root, false).map_err(choice_error)?;
        let mut snapshot = snapshot_value(&app)?;
        app.tree_cache.lock().unwrap().discovery.augment(
            &mut snapshot,
            &saved.owner,
            discovery::now(),
        );
        Ok::<_, ApiError>(archived_titles(&snapshot, &saved.owner))
    })
    .await??;
    for session in sessions {
        if let Some(title) = session["id"].as_str().and_then(|id| titles.get(id)) {
            session["title"] = json!(title);
        }
    }
    value["ok"] = json!(true);
    Ok(value)
}

fn archived_titles(snapshot: &Value, owner: &choices::OwnerChoices) -> BTreeMap<String, String> {
    let workspaces: BTreeSet<_> = snapshot["archived"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|session| session["workspace"].as_str())
        .collect();
    workspaces
        .into_iter()
        .flat_map(|workspace| tree::archived_chats(snapshot, workspace, owner))
        .map(|chat| (chat.id, chat.title))
        .collect()
}

/// Names a chat worktree's branch from the chat's first prompt, and its sidebar row with it
/// (ADR 0146). A failure only logs, and the next send tries again while the branch is unnamed.
async fn name_chat_worktree(app: App, cwd: PathBuf, prompt: String) {
    let root = app.root.clone();
    let named = tokio::task::spawn_blocking(move || {
        let Some(branch) = swarm::task::name_chat(&root, &cwd, &prompt)? else {
            return Ok(());
        };

        // The row is the worktree's, also for a chat in a subfolder. Only the placeholder name
        // goes; a name the owner gave the row stays.
        let path = lifecycle::check_git(&cwd.to_string_lossy(), &["rev-parse", "--show-toplevel"])
            .map_err(|err| format!("{branch} is named, but its worktree is unknown: {err}"))?;
        let placeholder = Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let name = swarm::task::task_name(&branch).to_owned();

        choices_store::update(&root, None, |owner, _| {
            if owner.names.get(&path) == placeholder.as_ref() {
                owner.names.insert(path.clone(), name.clone());
            }
            Ok(())
        })
        .map(|_| ())
        .map_err(|err| format!("{branch} is named, but its sidebar row kept its old name: {err}"))
    })
    .await;

    match named {
        Ok(Ok(())) => {}
        Ok(Err(err)) => eprintln!("swarm: chat worktree name: {err}"),
        Err(err) => eprintln!("swarm: chat worktree name task failed: {err}"),
    }
}

/// Removes the worktree of each archived chat that never got a prompt (ADR 0146), unless a chat
/// that is not archived still runs in it or below it, and ends the app's shells in it. A worktree
/// with changes or commits stays, and the refusal only logs.
async fn drop_unnamed_chats(app: &App, folders: Vec<PathBuf>, archived: Vec<String>) {
    let app = app.clone();
    let dropped = tokio::task::spawn_blocking(move || {
        let wt = swarm::task::wt_program();
        let connection = read_connection(&app.root).map_err(|err| err.to_string())?;
        for top in chat_tops(&folders) {
            let below = format!("{}/%", top.trim_end_matches('/'));

            // The ids of this call count as archived, so the check does not hang on how the CLI
            // writes the row.
            let mut statement = connection
                .prepare(
                    "SELECT id FROM session WHERE (cwd = ?1 OR cwd LIKE ?2) AND archived_at IS NULL",
                )
                .map_err(|err| err.to_string())?;
            let live = statement
                .query_map([top.as_str(), below.as_str()], |row| row.get::<_, String>(0))
                .map_err(|err| err.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| err.to_string())?;
            if live.iter().any(|id| !archived.contains(id)) {
                continue;
            }

            match swarm::task::drop_unnamed_chat(&app.root, &wt, Path::new(&top)) {
                Ok(Some(_)) => {
                    shells::close_all(&app, &top);
                    forget_folder(&app.root, &top);
                }
                Ok(None) => {}
                Err(err) => eprintln!("swarm: kept the chat worktree {top}: {err}"),
            }
        }
        Ok::<_, String>(())
    })
    .await;

    match dropped {
        Ok(Ok(())) => {}
        Ok(Err(err)) => eprintln!("swarm: archived chat worktrees were not checked: {err}"),
        Err(err) => eprintln!("swarm: archived chat worktree task failed: {err}"),
    }
}

/// The chat worktree top of each folder, once each (ADR 0146).
fn chat_tops(folders: &[PathBuf]) -> Vec<String> {
    let mut folders = folders.to_vec();
    folders.sort();
    folders.dedup();

    // Two subfolders of one worktree give the same top.
    let mut tops: Vec<String> = folders
        .iter()
        .filter_map(|folder| swarm::task::chat_top(folder))
        .collect();
    tops.sort();
    tops.dedup();
    tops
}

/// Clears the owner choices of a removed chat worktree, as the app's own Remove does.
pub(super) fn forget_folder(root: &Path, folder: &str) {
    let cleared = choices_store::update(root, None, |owner, state| {
        lifecycle::forget_workspace(owner, state, folder);
        Ok(())
    });
    if let Err(err) = cleared {
        eprintln!("swarm: the sidebar choices of {folder} stay: {err}");
    }
}

#[cfg(test)]
#[path = "action_execute/tests.rs"]
mod tests;
