use super::{
    Event, EventResult,
    http::{client, response_json},
};
use crate::{invalid, paperclip::path_id, receiver_config::TriggerSettings, resolve};
use reqwest::{Client, StatusCode, Url};
use serde_json::json;
use std::{error::Error, io, time::Duration};
use tokio::time::{Instant, timeout_at};

#[cfg(test)]
mod tests;

const CALL_LIMIT: Duration = Duration::from_secs(2);

pub(super) struct Trigger {
    client: Client,
    url: Url,
    bearer: String,
    origin: String,
    public_id: String,
}

impl Trigger {
    pub(super) fn new(config: &TriggerSettings, bearer: &str) -> io::Result<Self> {
        let mut url = Url::parse(&config.paperclip_api_url)
            .map_err(|_| invalid("invalid Paperclip loopback origin"))?;
        if url.host_str() == Some("localhost") {
            url.set_host(Some("127.0.0.1"))
                .map_err(|_| invalid("invalid Paperclip loopback origin"))?;
        }
        url.set_path(&format!(
            "/api/routine-triggers/public/{}/fire",
            path_id(&config.routine_trigger_id)?
        ));

        Ok(Self {
            client: client()?,
            url,
            bearer: bearer.into(),
            origin: config.paperclip_api_url.clone(),
            public_id: config.routine_trigger_id.clone(),
        })
    }

    pub(super) fn mark_waking(&self, event: &mut Event) {
        event
            .extra
            .insert(resolve::WAKE_ORIGIN.into(), json!(self.origin));
        event
            .extra
            .insert(resolve::WAKE_TRIGGER.into(), json!(self.public_id));
    }

    pub(super) async fn fire(&self, event: &mut Event, deadline: Instant) {
        let call_deadline = Instant::now() + CALL_LIMIT;
        if deadline < call_deadline {
            event.result = EventResult::WakeFailed;
            event.error = Some("not enough time left for a Paperclip wake".into());
            return;
        }

        match timeout_at(call_deadline, self.dispatch(event)).await {
            Ok(Ok((routine, issue))) => {
                event.result = EventResult::RunStarted;
                event.routine_run_id = Some(routine);
                event.issue_id = Some(issue);
            }

            Ok(Err(Failure::ConnectionRefused)) => {
                event.result = EventResult::WakeFailed;
                event.error = Some("Paperclip loopback connection refused".into());
            }
            Ok(Err(Failure::Refused)) => {
                event.result = EventResult::WakeFailed;
                event.error = Some("Paperclip refused the routine wake".into());
            }

            _ => {
                event.result = EventResult::WakeUnknown;
                event.error = Some("Paperclip wake outcome unknown".into());
            }
        }
    }

    async fn dispatch(&self, event: &Event) -> Result<(String, String), Failure> {
        let mut response = self
            .client
            .post(self.url.clone())
            .bearer_auth(&self.bearer)
            .header(
                "Idempotency-Key",
                event.delivery_id.as_deref().ok_or(Failure::Unknown)?,
            )
            .json(&json!({
                "source": event.source,
                "item_key": event.item_key,
                "action": event.action,
            }))
            .send()
            .await
            .map_err(send_failure)?;

        match response.status() {
            StatusCode::ACCEPTED => (),
            StatusCode::BAD_REQUEST
            | StatusCode::UNAUTHORIZED
            | StatusCode::FORBIDDEN
            | StatusCode::NOT_FOUND
            | StatusCode::CONFLICT
            | StatusCode::UNSUPPORTED_MEDIA_TYPE => return Err(Failure::Refused),
            _ => return Err(Failure::Unknown),
        }

        let body = response_json(&mut response)
            .await
            .map_err(|_| Failure::Unknown)?;
        match body["status"].as_str() {
            Some("issue_created") => (),
            Some("failed" | "test_received" | "skipped") => return Err(Failure::Refused),
            _ => return Err(Failure::Unknown),
        }

        let id = |field: &str| {
            body[field]
                .as_str()
                .and_then(|id| path_id(id).ok())
                .map(str::to_owned)
                .ok_or(Failure::Unknown)
        };
        Ok((id("id")?, id("linkedIssueId")?))
    }
}

fn send_failure(error: reqwest::Error) -> Failure {
    if error.is_connect() {
        let mut source = error.source();
        while let Some(cause) = source {
            if cause
                .downcast_ref::<io::Error>()
                .is_some_and(|cause| cause.kind() == io::ErrorKind::ConnectionRefused)
            {
                return Failure::ConnectionRefused;
            }
            source = cause.source();
        }
    }
    Failure::Unknown
}

pub(super) fn clear_waking(event: &mut Event) {
    event.extra.remove(resolve::WAKE_ORIGIN);
    event.extra.remove(resolve::WAKE_TRIGGER);
}

enum Failure {
    ConnectionRefused,
    Refused,
    Unknown,
}
