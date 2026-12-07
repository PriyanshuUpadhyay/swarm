//! Flow snapshot and owner actions.

use super::*;
use paperclip_flow::{
    killswitch::{self, StopRunError, TurnOnError},
    needs::{self, HandledError},
    page::{self, Clock},
    resolve::{self, Choice, ResolveError},
};
use std::io;

fn state_dir(app: &App) -> PathBuf {
    app.root.join("flow")
}

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let state = state_dir(&app);
        let clock = flow_clock(&app)?;
        let mut snapshot = page::snapshot(&state, clock);
        app.flow_paperclip.refresh(&state, &snapshot, clock);
        app.flow_paperclip.view(&state, &mut snapshot);
        Ok(Json(snapshot))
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
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;
    mutate(app, move |state, clock| {
        needs::set_handled(state, &body.id, body.handled, clock.now_unix_secs)
            .map_err(handled_error)?;
        Ok(None)
    })
    .await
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
    #[serde(deserialize_with = "deserialize_choice")]
    choice: Choice,
}

fn deserialize_choice<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Choice, D::Error> {
    let word = String::deserialize(input)?;
    Choice::from_wire(&word)
        .ok_or_else(|| serde::de::Error::unknown_variant(&word, Choice::WIRE_NAMES))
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

    mutate(app, |state, _| {
        let report = killswitch::stop(state).map_err(|cause| {
            if cause
                .get_ref()
                .is_some_and(|error| error.is::<paperclip_flow::runfile::InvalidConfig>())
            {
                return coded_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ControlCode::InvalidFlowConfiguration,
                    "Invalid flow configuration",
                );
            }

            state_error(cause)
        })?;

        Ok(Some(report.to_json()))
    })
    .await
}

pub(super) async fn turn_on(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    payload(body)?;
    mutate(app, |state, _| {
        let notice = killswitch::turn_on(state).map_err(|failure| match failure {
            TurnOnError::State(cause) => state_error(cause),
            TurnOnError::Resume => {
                ControlError::Reply(error(StatusCode::BAD_GATEWAY, &failure.to_string()))
            }
        })?;

        Ok(notice.map(|notice| json!({"notice": notice})))
    })
    .await
}

pub(super) async fn stop_run(
    State(app): State<App>,
    body: Result<Json<StopRunRequest>, JsonRejection>,
) -> Result<Json<Value>, ControlError> {
    let body = payload(body)?;

    mutate(app, move |state, _| {
        killswitch::stop_run(state, &body.run_id).map_err(stop_run_error)?;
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
    mutate(app, move |state, _| {
        resolve::request(state, &body.id, body.choice).map_err(resolve_error)?;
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
    action: impl FnOnce(&Path, Clock) -> Result<Option<Value>, ControlError> + Send + 'static,
) -> Result<Json<Value>, ControlError> {
    tokio::task::spawn_blocking(move || {
        let state = state_dir(&app);
        let clock = flow_clock(&app).map_err(ControlError::Reply)?;
        let report = action(&state, clock)?;

        let mut snapshot = page::snapshot(&state, clock);
        app.flow_paperclip.view(&state, &mut snapshot);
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
    LockTimeout(&'static str),
}

impl IntoResponse for ControlError {
    fn into_response(self) -> Response {
        match self {
            Self::Reply(reply) => reply.into_response(),
            Self::LockTimeout(message) => error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                message,
                Duration::from_secs(1),
            ),
        }
    }
}

macro_rules! control_codes {
    ($($variant:ident),+ $(,)?) => {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "snake_case")]
        enum ControlCode { $($variant),+ }

        #[cfg(test)]
        impl ControlCode {
            const ALL: &'static [Self] = &[$(Self::$variant),+];
        }
    };
}

control_codes! {
    InvalidFlowConfiguration,
    NoOpenSourceClosure,
    StopNotProved,
    StopClaimed,
    Superseded,
    WakeUnknown,
    PushRunning,
    AskNotPending,
    NotBlockedYet,
    RunLive,
}

fn coded_error(status: StatusCode, code: ControlCode, message: &'static str) -> ControlError {
    ControlError::Reply(ApiError {
        status,
        body: Json(json!({"error": message, "code": code})),
    })
}

fn resolve_error(failure: ResolveError) -> ControlError {
    match failure {
        ResolveError::NotFound => {
            ControlError::Reply(error(StatusCode::NOT_FOUND, &failure.to_string()))
        }
        ResolveError::ChoiceNotOffered
        | ResolveError::WakeChanged
        | ResolveError::RequestPending => {
            ControlError::Reply(error(StatusCode::CONFLICT, &failure.to_string()))
        }
        ResolveError::State(cause) => state_error(cause),
    }
}

fn state_error(cause: io::Error) -> ControlError {
    if cause.kind() == io::ErrorKind::TimedOut {
        return ControlError::LockTimeout("Flow is busy. Try again.");
    }
    write_error(cause, "Could not read or write Flow state")
}

fn write_error(cause: io::Error, message: &'static str) -> ControlError {
    eprintln!("swarm serve: {message} ({})", cause.kind());
    ControlError::Reply(error(StatusCode::INTERNAL_SERVER_ERROR, message))
}

fn handled_error(failure: HandledError) -> ControlError {
    let (code, message) = match failure {
        HandledError::Superseded => (ControlCode::Superseded, "A newer run supersedes this entry"),
        HandledError::WakeUnknown => (
            ControlCode::WakeUnknown,
            "Only Resolve closes an unknown wake",
        ),
        HandledError::StopClaimed => (
            ControlCode::StopClaimed,
            "A stop is already claimed for this run",
        ),

        HandledError::NotFound => {
            return ControlError::Reply(error(StatusCode::NOT_FOUND, "Needs-you entry not found"));
        }
        HandledError::LockTimeout => {
            return ControlError::LockTimeout("Needs-you is busy. Try again.");
        }
        HandledError::Io(cause) => {
            return write_error(cause, "Could not read or write Needs-you entries");
        }
    };

    coded_error(StatusCode::CONFLICT, code, message)
}

fn stop_run_error(failure: StopRunError) -> ControlError {
    let (code, message) = match failure {
        StopRunError::NoOpenSourceClosure => (
            ControlCode::NoOpenSourceClosure,
            "The run has no open source closure",
        ),
        StopRunError::NotProved => (
            ControlCode::StopNotProved,
            "Could not verify that the run group stopped",
        ),
        StopRunError::NotFound => {
            return ControlError::Reply(error(StatusCode::NOT_FOUND, "No such working run"));
        }
        StopRunError::State(cause) => return state_error(cause),
    };

    coded_error(StatusCode::CONFLICT, code, message)
}

fn flow_clock(
    #[cfg_attr(
        not(test),
        expect(
            unused_variables,
            reason = "Only tests read a fixed Flow clock from the app."
        )
    )]
    app: &App,
) -> Result<Clock, ApiError> {
    #[cfg(test)]
    if let Some(clock) = app.flow_clock {
        return clock.map_err(|()| flow_clock_error());
    }
    Clock::now().map_err(|_| flow_clock_error())
}

fn flow_clock_error() -> ApiError {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not read Flow clock",
    )
}

mod owner;
pub(super) use owner::{ask, push, setup_read, setup_write, start_again};

#[cfg(test)]
mod tests;
