//! Flow snapshot and handled API.

use super::*;
use paperclip_flow::page::{self, Clock};

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let clock = flow_clock(&app)?;
        Ok(Json(page::snapshot(&app.root.join("flow"), clock)))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read Flow"))?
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
