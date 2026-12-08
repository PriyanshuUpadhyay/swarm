//! Server panels.

use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectPath {
    pub(super) project: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkspacePath {
    pub(super) workspace: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PanelQuery {
    pub(super) workspace: String,
    #[serde(default)]
    pub(super) mode: changes::Mode,
    pub(super) base: Option<String>,
    pub(super) path: Option<String>,
    pub(super) layer: Option<String>,
    pub(super) full: Option<String>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panel {
    Changes,
    Diff,
    File,
    Pr,
    Issues,
    Todo,
}

pub(super) fn panel(route: Panel) -> MethodRouter<App> {
    get(move |state, query| panel_read(state, route, query))
}

pub(super) async fn panel_read(
    State(app): State<App>,
    panel: Panel,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let (tree, _) = fresh_lifecycle_tree(&app, false)?;
        if panel == Panel::Issues {
            let query: ProjectPath = decode(json!(query))?;
            let project = lifecycle::project(&tree, &query.project).map_err(lifecycle_error)?;
            lifecycle::checked_path(&app.root, &query.project, true).map_err(lifecycle_error)?;
            let common = lifecycle::common(project)
                .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Issues need a Git project"))?;
            lifecycle::checked_path(&app.root, common, true).map_err(lifecycle_error)?;
            return workspace_panel::issues(common)
                .map(Json)
                .map_err(lifecycle_error);
        }
        let query: PanelQuery = decode(json!(query))?;
        lifecycle::workspace(&tree, &query.workspace).map_err(lifecycle_error)?;
        lifecycle::checked_path(&app.root, &query.workspace, true).map_err(lifecycle_error)?;
        let path = || {
            query
                .path
                .as_deref()
                .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Select a file path"))
        };

        if let Some(full) = query.full.as_deref() {
            if full != "1" || panel != Panel::Diff {
                return Err(error(
                    StatusCode::BAD_REQUEST,
                    "Use full=1 on a Changes diff",
                ));
            }
            return changes::full_patch(
                &query.workspace,
                path()?,
                &query.mode,
                query.base.as_deref(),
                query.layer.as_deref(),
            )
            .map_err(lifecycle_error)?
            .map(Json)
            .ok_or_else(|| {
                let lines = changes::FULL_LINES;
                error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    &format!(
                        "The complete diff exceeds {} MiB or {},{:03} lines. The preview stays open.",
                        changes::FULL_BYTES / (1024 * 1024),
                        lines / 1_000,
                        lines % 1_000,
                    ),
                )
            });
        }

        let result = match panel {
            Panel::Changes => changes::list(&query.workspace, &query.mode, query.base.as_deref()),
            Panel::Diff => changes::patch(
                &query.workspace,
                path()?,
                &query.mode,
                query.base.as_deref(),
                query.layer.as_deref(),
            ),
            Panel::File => changes::file(&query.workspace, path()?),
            Panel::Pr => workspace_panel::pr(&query.workspace),
            // Read-only: `swarm todo` is the only writer (ADR 0181).
            Panel::Todo => swarm::todo::read(Path::new(&query.workspace))
                .map(|items| json!({ "items": items }))
                .map_err(lifecycle::Error::Read),
            Panel::Issues => unreachable!("issues uses a project path"),
        };

        result.map(Json).map_err(lifecycle_error)
    })
    .await?
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub(super) enum CommentOperation {
    Range {
        patch: String,
        from: usize,
        to: usize,
    },
    Message {
        comments: Vec<view::display_comments::Comment>,
    },
}

pub(super) async fn comment_range(
    body: Result<Json<CommentOperation>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    use view::display_comments;
    let Json(operation) = body.map_err(|e| error(StatusCode::BAD_REQUEST, &e.body_text()))?;
    Ok(Json(match operation {
        CommentOperation::Range { patch, from, to } => {
            display_comments::range_value(&patch, from, to)
        }
        CommentOperation::Message { comments } => {
            json!({"message": display_comments::comment_message(&comments)})
        }
    }))
}

/// `POST /api/workspace/fetch`: `git fetch --prune origin` in the project, so New Workspace lists
/// the branches that origin has now. It runs off the action queue, because a fetch can take a minute.
pub(super) async fn workspace_fetch(
    State(app): State<App>,
    body: Result<Json<ProjectPath>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(query) = body.map_err(|e| error(StatusCode::BAD_REQUEST, &e.body_text()))?;
    blocking(move || {
        let (tree, _) = fresh_lifecycle_tree(&app, false)?;
        let project = lifecycle::project(&tree, &query.project).map_err(lifecycle_error)?;
        lifecycle::checked_path(&app.root, &query.project, true).map_err(lifecycle_error)?;
        let common = lifecycle::common(project)
            .ok_or_else(|| error(StatusCode::BAD_REQUEST, "Fetch needs a Git project"))?;
        lifecycle::checked_path(&app.root, common, true).map_err(lifecycle_error)?;
        lifecycle::check_git(common, &["fetch", "--prune", "origin"]).map_err(lifecycle_error)?;
        Ok(Json(json!({"ok": true})))
    })
    .await?
}
