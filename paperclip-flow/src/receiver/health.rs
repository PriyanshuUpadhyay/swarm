use super::Source;
use crate::{invalid, read_json, write_json};
use serde_json::{Value, json};
use std::{io, path::PathBuf};

pub(super) const NOT_SET_UP: &str = "not_set_up";
pub(super) const LISTENING: &str = "listening";
pub(super) const DOWN: &str = "down";
pub(super) const TOKEN_REFUSED: &str = "token_refused";

pub(super) struct Health {
    path: PathBuf,
    records: Value,
    stopping: bool,
}

impl Health {
    pub(super) fn open(path: PathBuf, now: u64) -> io::Result<Self> {
        let mut records = match read_json(&path) {
            Ok(records) => records,
            Err(error) if error.kind() == io::ErrorKind::NotFound => json!({}),
            Err(error) => return Err(error),
        };

        let map = records
            .as_object_mut()
            .ok_or_else(|| invalid("invalid receiver source state"))?;
        for source in [Source::Linear, Source::Slack] {
            let value = map.entry(source.name()).or_insert_with(|| {
                json!({"state":NOT_SET_UP,"since_unix_secs":now,"last_event_unix_secs":null,"last_error":null})
            });

            if value["state"].as_str().is_none()
                || value["since_unix_secs"].as_u64().is_none()
                || !value
                    .get("last_event_unix_secs")
                    .is_some_and(|time| time.is_null() || time.is_u64())
                || !value
                    .get("last_error")
                    .is_some_and(|error| error.is_null() || error.is_string())
            {
                return Err(invalid("invalid receiver source record"));
            }
        }

        write_json(&path, &records)?;
        Ok(Self {
            path,
            records,
            stopping: false,
        })
    }

    pub(super) fn transition(
        &mut self,
        source: Source,
        state: &'static str,
        error: Option<&'static str>,
        now: u64,
    ) -> io::Result<()> {
        if self.stopping && state == LISTENING {
            return Ok(());
        }
        self.update(source, |value| {
            if value["state"].as_str() != Some(state) {
                value["state"] = json!(state);
                value["since_unix_secs"] = json!(now);
            }
            value["last_error"] = json!(error);
        })
    }

    pub(super) fn stop_listeners(&mut self, now: u64) -> io::Result<()> {
        self.stopping = true;
        for source in [Source::Linear, Source::Slack] {
            if self.records[source.name()]["state"].as_str() == Some(LISTENING) {
                self.transition(source, DOWN, Some("Receiver stopped"), now)?;
            }
        }
        Ok(())
    }

    pub(super) fn disconnected_on_restart(&mut self, source: Source, now: u64) -> io::Result<()> {
        if self.records[source.name()]["state"].as_str() == Some(LISTENING) {
            self.transition(source, DOWN, Some("Socket Mode connection closed"), now)?;
        }
        Ok(())
    }

    pub(super) fn verified(&mut self, source: Source, now: u64) -> io::Result<()> {
        self.update(source, |value| {
            if value["last_event_unix_secs"]
                .as_u64()
                .is_none_or(|prev| now > prev)
            {
                value["last_event_unix_secs"] = json!(now);
            }
        })
    }

    fn update(&mut self, source: Source, edit: impl FnOnce(&mut Value)) -> io::Result<()> {
        let mut records = self.records.clone();
        edit(&mut records[source.name()]);
        if records != self.records {
            write_json(&self.path, &records)?;
            self.records = records;
        }
        Ok(())
    }
}
