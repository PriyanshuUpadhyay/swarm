use super::{Config, Event, EventResult};
use crate::{invalid, paperclip::path_id};
use reqwest::{Client, StatusCode, Url};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::time::{Instant, timeout_at};

#[cfg(test)]
mod tests;

const CALL_LIMIT: Duration = Duration::from_secs(2);
const MAX_RESPONSE: usize = 64 * 1024;

pub(super) struct Trigger {
    client: Client,
    url: Url,
    bearer: String,
}

impl Trigger {
    pub(super) fn new(config: &Config, bearer: &str) -> io::Result<Self> {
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
            client: http_client()?,
            url,
            bearer: bearer.into(),
        })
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
            .map_err(|_| Failure::Unknown)?;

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
            Some("failed") => return Err(Failure::Refused),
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

enum Failure {
    Refused,
    Unknown,
}

pub(super) fn http_client() -> io::Result<Client> {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| invalid("could not set up receiver HTTP client"))
}

pub(super) async fn response_json(response: &mut reqwest::Response) -> io::Result<Value> {
    let error = || invalid("receiver received an invalid peer response");
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| error())? {
        if chunk.len() > MAX_RESPONSE - body.len() {
            return Err(error());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| error())
}
