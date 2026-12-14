//! Server lifecycle routes.

use super::*;
pub(super) enum LifecycleAction {
    Options(ProjectPath),
    Impact(WorkspacePath),
    New(lifecycle::NewWorkspace),
    /// Never select the project's setup script for an automated checkout of PR contents.
    FlowPr(lifecycle::NewWorkspace, String),
    Archive(WorkspacePath),
    Restore(WorkspacePath),
    Delete(WorkspacePath),
    Prune(WorkspacePath),
    Create(lifecycle::CreateProject),
    Import(lifecycle::ImportProject),
    Remove(ProjectPath),
}
pub(super) fn lifecycle_error(err: lifecycle::Error) -> ApiError {
    let status = match err {
        lifecycle::Error::Forbidden => StatusCode::FORBIDDEN,
        lifecycle::Error::Invalid(_) => StatusCode::BAD_REQUEST,
        lifecycle::Error::Failed(_) | lifecycle::Error::Exists { .. } => StatusCode::CONFLICT,
        lifecycle::Error::Read(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error(status, &err.to_string())
}
pub(super) fn life_read<T: serde::de::DeserializeOwned + 'static>(
    make: fn(T) -> LifecycleAction,
) -> MethodRouter<App> {
    get(move |state, query| read_lifecycle(state, make, query))
}

pub(super) async fn read_lifecycle<T: serde::de::DeserializeOwned>(
    State(app): State<App>,
    make: fn(T) -> LifecycleAction,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let action = make(decode(json!(query))?);
    enqueue_action(&app, Action::Lifecycle(action))
        .await
        .map(Json)
}

pub(super) fn life_write<T: serde::de::DeserializeOwned + 'static>(
    make: fn(T) -> LifecycleAction,
) -> MethodRouter<App> {
    post_action(move |body| Action::Lifecycle(make(body)), false)
}

/// The tree from the store and the owner's choices. With `recheck_projects`, the git project
/// catalog is read again (about 7 git runs, 110 ms here), as a write or a chat start needs; a read
/// uses the catalog that `augment` renews every 10 s, when the folders change, and after a write.
pub(super) fn fresh_lifecycle_tree(
    app: &App,
    recheck_projects: bool,
) -> Result<(tree::Tree, choices_store::Saved), ApiError> {
    let saved = choices_store::load(&app.root, true).map_err(choice_error)?;
    let (snapshot, discovery) = discover_tree_snapshot(app, &saved.owner, recheck_projects)?;
    let tree = tree::build(&snapshot, &saved.owner);
    let mut cache = app.tree_cache.lock().unwrap();
    cache.discovery = discovery;
    cache.snapshot = snapshot;
    cache.saved = Some(saved.clone());
    Ok((tree, saved))
}
pub(super) async fn workspace_live_targets(
    app: &App,
    workspace: &tree::Workspace,
) -> Result<Vec<(String, String)>, ApiError> {
    let sessions: Vec<_> = workspace
        .chats
        .iter()
        .chain(&workspace.unlisted)
        .flat_map(|c| c.sessions.iter().cloned())
        .collect();
    if sessions.is_empty() {
        return Ok(Vec::new());
    }
    let call = CliCall {
        args: vec!["agents".into(), "--json".into(), "--all".into()],
        cwd: app.root.clone(),
        session: None,
        adapter: "tmux-swarm".into(),
    };
    let batch = run_cli(app, call, None)
        .await
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let mut listing = batch.as_ref().and_then(Value::as_object).map(|entries| {
        entries
            .iter()
            .filter_map(|(id, v)| v["agents"].as_array().map(|a| (id.clone(), json!(a))))
            .collect::<serde_json::Map<_, _>>()
    });
    let mut singles = HashMap::new();
    for session in &sessions {
        let id = session["id"].as_str().unwrap_or_default();
        if listing.as_ref().is_some_and(|l| l.contains_key(id))
            || session["adapter"]
                .as_str()
                .is_none_or(|a| a.trim().is_empty())
            || (listing.is_some() && session["agents"].as_u64() == Some(0))
        {
            continue;
        }
        let call = action_session(app, id)?.args(&["agents", "--json"]);
        let result = run_cli(app, call, None)
            .await
            .map_err(|e| e.body.0.to_string())
            .and_then(|s| {
                serde_json::from_str::<Value>(&s)
                    .map_err(|e| e.to_string())
                    .and_then(|v| {
                        v["agents"]
                            .as_array()
                            .cloned()
                            .ok_or_else(|| "invalid agents".into())
                    })
            });
        singles.insert(id.to_owned(), result);
    }
    let listing = listing.take().map(Value::Object);
    lifecycle::live_targets(&sessions, listing.as_ref(), |session| {
        singles
            .remove(session["id"].as_str().unwrap_or_default())
            .unwrap_or_else(|| Err("missing listing".into()))
    })
    .map_err(lifecycle_error)
}
pub(super) async fn execute_lifecycle(
    app: &App,
    action: LifecycleAction,
) -> Result<Value, ApiError> {
    let (mut result, setup) = apply_lifecycle_action(app, action, None).await?;
    if let Some(setup) = setup {
        let path = result["workspace"]
            .as_str()
            .expect("created workspace")
            .to_owned();
        result["setup"] = setup.run(app, &path).await;
    }
    Ok(result)
}

/// The most time a project's setup script gets.
pub(super) const SETUP_TIMEOUT: Duration = Duration::from_secs(600);

/// Chat starts already hold the project lock from the name pick. New workspace takes
/// the same lock here. Register setup before releasing it, then run outside the lock.
pub(super) async fn apply_lifecycle_action(
    app: &App,
    action: LifecycleAction,
    held: Option<tokio::sync::MutexGuard<'_, ()>>,
) -> Result<(Value, Option<WorkspaceSetup>), ApiError> {
    let cloned = app.clone();
    let (tree, saved) = blocking(move || fresh_lifecycle_tree(&cloned, true)).await??;
    let target = match &action {
        LifecycleAction::Impact(p) | LifecycleAction::Archive(p) | LifecycleAction::Delete(p) => {
            let (project, workspace) =
                lifecycle::workspace(&tree, &p.workspace).map_err(lifecycle_error)?;
            lifecycle::checked_path(
                &app.root,
                &p.workspace,
                !workspace.missing && !workspace.removed,
            )
            .map_err(lifecycle_error)?;
            if let Some(common) = lifecycle::common(project) {
                lifecycle::checked_path(&app.root, common, true).map_err(lifecycle_error)?;
            }
            if matches!(action, LifecycleAction::Delete(_)) {
                let allowed = lifecycle::can_delete(project, workspace);
                let path = p.workspace.clone();
                blocking(move || check_removal(&path, allowed)).await??;
            }
            Some(workspace.clone())
        }
        _ => None,
    };
    let targets = if let Some(workspace) = &target {
        workspace_live_targets(app, workspace).await?
    } else {
        Vec::new()
    };
    if matches!(
        action,
        LifecycleAction::Archive(_) | LifecycleAction::Delete(_)
    ) {
        for (session, agent) in &targets {
            let (call, agent) = action_target(app, session, agent)?;
            run_cli(app, call.args(&["close", "--now", &agent]), None).await?;
        }
    }

    let creation = match &action {
        LifecycleAction::New(request) | LifecycleAction::FlowPr(request, _) => {
            let project = lifecycle::project(&tree, &request.project).map_err(lifecycle_error)?;
            let pr = matches!(request.mode, lifecycle::Mode::Pr);
            Some((app.project_starts(&project.path), pr))
        }
        _ => None,
    };
    let held = match (&creation, held) {
        (Some((starts, _)), None) => Some(starts.creating.lock().await),
        (_, held) => held,
    };

    let script = if let LifecycleAction::New(request) = &action {
        lifecycle::setup_script(&saved.owner, &request.project).map(String::from)
    } else {
        None
    };
    let cloned = app.clone();
    let result =
        blocking(move || apply_lifecycle(&cloned, action, &tree, &saved, targets.len())).await??;
    let setup = creation
        .as_ref()
        .and_then(|(starts, pr)| starts.prepare(&result, script, *pr));
    drop(held);
    Ok((result, setup))
}
