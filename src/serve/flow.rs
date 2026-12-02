//! Flow snapshot and handled API.

use super::*;
use paperclip_flow::{
    needs::{self, HandledError},
    page::{self, Clock},
};

fn state_dir(app: &App) -> PathBuf {
    app.root.join("flow")
}

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let clock = flow_clock(&app)?;
        Ok(Json(page::snapshot(&state_dir(&app), clock)))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read Flow"))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HandledRequest {
    id: String,
    handled: bool,
}

pub(super) async fn write_handled(
    State(app): State<App>,
    body: Result<Json<HandledRequest>, JsonRejection>,
) -> Result<Json<Value>, Response> {
    let Json(body) = body.map_err(|e| error(e.status(), &e.body_text()).into_response())?;
    let clock = flow_clock(&app).map_err(IntoResponse::into_response)?;
    tokio::task::spawn_blocking(move || {
        let state = state_dir(&app);
        needs::set_handled(&state, &body.id, body.handled, clock.now_unix_secs)?;
        Ok(Json(page::snapshot(&state, clock)))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not update Flow").into_response())?
    .map_err(handled_error)
}

fn handled_error(failure: HandledError) -> Response {
    let (status, message) = match failure {
        HandledError::NotFound => (StatusCode::NOT_FOUND, "Needs-you entry not found"),
        HandledError::Superseded => (StatusCode::CONFLICT, "A newer run supersedes this entry"),
        HandledError::WakeUnknown => (StatusCode::CONFLICT, "Only Resolve closes an unknown wake"),
        HandledError::LockTimeout => {
            return error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                "Needs-you is busy. Try again.",
                Duration::from_secs(1),
            );
        }

        HandledError::Io(cause) => {
            eprintln!("swarm serve: could not read or write Needs-you entries: {cause}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not read or write Needs-you entries",
            )
        }
    };
    error(status, message).into_response()
}

fn flow_clock(
    #[cfg_attr(not(test), allow(unused_variables))] app: &App,
) -> Result<Clock, ApiError> {
    #[cfg(test)]
    if let Some(clock) = app.flow_clock {
        return Ok(clock);
    }
    Clock::now().map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read Flow clock",
        )
    })
}

#[cfg(test)]
mod tests;
