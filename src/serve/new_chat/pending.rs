//! Own the destination from session creation until delivery or linking.
use super::*;

pub(in crate::serve) struct Pending {
    app: App,
    cwd: String,
    session: Option<String>,
    pub(in crate::serve) source: Option<PathBuf>,
}

impl Pending {
    pub(in crate::serve) fn keep(&mut self) {
        self.session = None;
    }

    fn cleanup(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let id = self.session.take()?;
        // Type retires this marker immediately before Enter. Never close a possibly
        // dispatched session, including on ambiguous IO errors or a link failure.
        if let Some(source) = &self.source
            && !source.try_exists().unwrap_or(false)
        {
            return None;
        }

        let guard = match reserve_cleanup(&self.app, &id) {
            Ok(guard) => guard,
            Err(err) => {
                eprintln!("swarm: preserved handoff destination {id}: {err}");
                return None;
            }
        };
        let app = self.app.clone();
        let call = chat_call(&self.cwd, Some(&id));
        Some(tokio::spawn(async move {
            discard_handoff(&app, &call, &id).await;
            drop(guard);
        }))
    }

    pub(in crate::serve) async fn discard(&mut self) {
        if let Some(task) = self.cleanup()
            && let Err(err) = task.await
        {
            eprintln!("swarm: handoff cleanup failed: {err}");
        }
    }
}

// A destination can become visible before delivery. Never discard an attached
// terminal or owner input left behind after detaching.
fn reserve_cleanup(app: &App, id: &str) -> crate::CliResult<Option<std::fs::File>> {
    let db = read_connection(&app.root)?;
    let pane = db
        .query_row(
            "SELECT pane_id FROM agent WHERE session_id = ?1 AND id = 'orchestrator'",
            [id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    let Some(pane) = pane else {
        return Ok(None);
    };

    let guard = crate::cli::reserve_pane_input(&app.root, id, "orchestrator", &pane)?;
    if guard.metadata()?.len() != 0 {
        return Err("owner entered terminal input".into());
    }
    Ok(Some(guard))
}

impl Drop for Pending {
    fn drop(&mut self) {
        // A cancelled recovery must not cancel the cleanup itself or issue it twice.
        drop(self.cleanup());
    }
}

/// Starts a handoff in the same folder. Keep the new id so a failed launch can be discarded.
pub(in crate::serve) async fn new_chat_now(
    app: &App,
    body: NewChat,
) -> Result<(Value, Pending), ApiError> {
    let (_, launch) = checked_start(app, body).await?;
    let cwd = &launch.body.cwd;
    let session = open_session(app, cwd).await?;

    let mut pending = Pending {
        app: app.clone(),
        cwd: cwd.clone(),
        session: Some(session.clone()),
        source: None,
    };
    if let Err(err) = launch_chair(
        app,
        &launch.body,
        &launch.role,
        launch.account.as_deref(),
        cwd,
        &session,
        launch.body.model.is_none(),
    )
    .await
    {
        pending.discard().await;
        return Err(err);
    }
    Ok((
        json!({"ok": true, "session": session, "workspace": cwd}),
        pending,
    ))
}
