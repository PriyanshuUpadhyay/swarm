//! Flow snapshot and owner actions.

use super::*;
use paperclip_flow::{
    killswitch::{self, StopRunError, TurnOnError},
    needs::{self, HandledError},
    page::{self, Clock},
    resolve::{self, ResolveError},
};
use std::io;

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StopRunRequest {
    run_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResolveRequest {
    id: String,
    choice: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResolveQuery {
    id: String,
}

pub(super) async fn stop(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    payload(body)?;
    mutate(app, |state| {
        let report = killswitch::stop(state).map_err(state_error)?;
        Ok(Some(report.to_json()))
    })
    .await
}

pub(super) async fn turn_on(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    payload(body)?;
    mutate(app, |state| {
        killswitch::turn_on(state).map_err(|failure| match failure {
            TurnOnError::State(cause) => state_error(cause),
            TurnOnError::Resume => {
                ControlError::Reply(error(StatusCode::BAD_GATEWAY, &failure.to_string()))
            }
        })?;
        Ok(None)
    })
    .await
}

pub(super) async fn stop_run(
    State(app): State<App>,
    body: Result<Json<StopRunRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;
    mutate(app, move |state| {
        killswitch::stop_run(state, &body.run_id).map_err(|failure| match failure {
            StopRunError::NotFound => {
                ControlError::Reply(error(StatusCode::NOT_FOUND, "No such working run"))
            }
            StopRunError::NoOpenSourceClosure => ControlError::Reply(error(
                StatusCode::CONFLICT,
                "The run has no open source closure",
            )),
            StopRunError::NotProved => ControlError::Reply(error(
                StatusCode::CONFLICT,
                "Could not verify that the run group stopped",
            )),
            StopRunError::State(cause) => state_error(cause),
        })?;
        Ok(None)
    })
    .await
}

pub(super) async fn read_resolve(
    State(app): State<App>,
    Query(query): Query<ResolveQuery>,
) -> Result<Json<Value>, ControlError> {
    tokio::task::spawn_blocking(move || {
        resolve::offer(&state_dir(&app), &query.id)
            .map(|offer| Json(offer.to_json()))
            .map_err(resolve_error)
    })
    .await
    .map_err(|_| {
        ControlError::Reply(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not check the wake",
        ))
    })?
}

pub(super) async fn write_resolve(
    State(app): State<App>,
    body: Result<Json<ResolveRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;
    let choice = resolve::Choice::parse(&body.choice)
        .ok_or_else(|| resolve_error(ResolveError::Conflict))?;
    mutate(app, move |state| {
        resolve::request(state, &body.id, choice).map_err(resolve_error)?;
        Ok(None)
    })
    .await
}

fn payload<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ControlError> {
    body.map(|Json(body)| body)
        .map_err(|e| ControlError::Reply(error(e.status(), &e.body_text())))
}

async fn mutate(
    app: App,
    action: impl FnOnce(&Path) -> Result<Option<Value>, ControlError> + Send + 'static,
) -> Result<Json<Value>, ControlError> {
    tokio::task::spawn_blocking(move || {
        let state = state_dir(&app);
        let report = action(&state)?;
        let clock = flow_clock(&app).map_err(ControlError::Reply)?;
        let mut snapshot = page::snapshot(&state, clock);
        if let Some(report) = report {
            snapshot["report"] = report;
        }
        Ok(Json(snapshot))
    })
    .await
    .map_err(|_| {
        ControlError::Reply(error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not update Flow",
        ))
    })?
}

pub(super) enum ControlError {
    Reply(ApiError),
    LockTimeout,
}

impl IntoResponse for ControlError {
    fn into_response(self) -> Response {
        match self {
            Self::Reply(reply) => reply.into_response(),
            Self::LockTimeout => error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                "Flow is busy. Try again.",
                Duration::from_secs(1),
            ),
        }
    }
}

fn resolve_error(failure: ResolveError) -> ControlError {
    match failure {
        ResolveError::NotFound => {
            ControlError::Reply(error(StatusCode::NOT_FOUND, &failure.to_string()))
        }
        ResolveError::Conflict => {
            ControlError::Reply(error(StatusCode::CONFLICT, &failure.to_string()))
        }
        ResolveError::State(cause) => state_error(cause),
    }
}

fn state_error(cause: io::Error) -> ControlError {
    if cause.kind() == io::ErrorKind::TimedOut {
        return ControlError::LockTimeout;
    }
    eprintln!(
        "swarm serve: could not read or write Flow state ({})",
        cause.kind()
    );
    ControlError::Reply(error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not read or write Flow state",
    ))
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
