//! Flow snapshot and handled API.

use super::*;
use paperclip_flow::{
    needs::{self, HandledError},
    page::{self, Clock},
};

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let clock = flow_clock(&app)?;
        Ok(Json(page::snapshot(&app.root.join("flow"), clock)))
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
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|e| error(e.status(), &e.body_text()))?;
    tokio::task::spawn_blocking(move || {
        let state = app.root.join("flow");
        let clock = flow_clock(&app)?;
        needs::set_handled(&state, &body.id, body.handled, clock.now_unix_secs)
            .map_err(handled_error)?;
        Ok(Json(page::snapshot(&state, clock)))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not update Flow"))?
}

fn handled_error(failure: HandledError) -> ApiError {
    let (status, message) = match failure {
        HandledError::NotFound => (StatusCode::NOT_FOUND, "Needs-you entry not found"),
        HandledError::Superseded => (StatusCode::CONFLICT, "A newer run supersedes this entry"),
        HandledError::LockTimeout => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Needs-you is busy. Try again.",
        ),
        HandledError::Io(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read or write Needs-you entries",
        ),
    };
    error(status, message)
}

fn flow_clock(_app: &App) -> Result<Clock, ApiError> {
    #[cfg(test)]
    if let Some((now_unix_secs, day_start_unix_secs)) = _app.flow_clock {
        return Ok(Clock {
            now_unix_secs,
            day_start_unix_secs,
        });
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
