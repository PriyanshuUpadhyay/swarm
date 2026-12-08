#[cfg(feature = "receiver")]
use crate::paperclip;
use crate::{invalid, paperclip::path_id, read_object};
#[cfg(feature = "receiver")]
use serde::Deserialize;
use serde_json::{Map, Value};
#[cfg(feature = "receiver")]
use std::net::SocketAddr;
use std::{io, path::Path};

pub(crate) struct TriggerSettings {
    pub(crate) routine_trigger_id: String,
    pub(crate) routine_id: Option<String>,
    pub(crate) paperclip_api_url: String,
}

impl TriggerSettings {
    pub(crate) fn load(state: &Path) -> io::Result<Option<Self>> {
        let Some(mut fields) = read_fields(state)? else {
            return Ok(None);
        };
        Self::take(&mut fields).map(Some)
    }

    pub(crate) fn take(fields: &mut Map<String, Value>) -> io::Result<Self> {
        let string = |value: Option<Value>| match value {
            Some(Value::String(value)) => Ok(value),
            _ => Err(invalid("invalid receiver configuration")),
        };
        let routine_id = match fields.remove("routine_id") {
            None | Some(Value::Null) => None,
            value => Some(string(value)?),
        };

        Ok(Self {
            routine_trigger_id: string(fields.remove("routine_trigger_id"))?,
            routine_id,
            paperclip_api_url: string(fields.remove("paperclip_api_url"))?,
        })
    }
}

/// The source `key` of `receiver.json`; a missing key and `null` both mean no source.
pub(crate) fn source<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    fields.get(key).filter(|value| !value.is_null())
}

/// The receiver's rule for the `slack` value: path-safe IDs and at least one channel. The setup
/// panel's writer checks a value with it before it saves one.
pub(crate) fn slack_valid(slack: &Value) -> bool {
    let channels = slack["channel_ids"].as_array();
    id(&slack["workspace_id"]) && channels.is_some_and(|ids| !ids.is_empty() && ids.iter().all(id))
}

/// The receiver's rule for the `linear` value: path-safe IDs, and no state that is both closed
/// and canceled. `public_host` is the setup panel's own field; its writer checks it.
pub(crate) fn linear_valid(linear: &Value) -> bool {
    let ids = |key: &str| linear[key].as_array().filter(|ids| ids.iter().all(id));
    let (Some(closed), Some(canceled)) = (ids("closed_state_ids"), ids("canceled_state_ids"))
    else {
        return false;
    };

    id(&linear["organization_id"])
        && id(&linear["team_id"])
        && id(&linear["trigger_label_id"])
        && !closed.iter().any(|state| canceled.contains(state))
}

fn id(value: &Value) -> bool {
    value.as_str().is_some_and(|id| path_id(id).is_ok())
}

fn read_fields(state: &Path) -> io::Result<Option<Map<String, Value>>> {
    read_object(&state.join("receiver.json"), || {
        invalid("invalid receiver configuration")
    })
}

#[cfg(feature = "receiver")]
pub(crate) struct Config {
    pub(crate) trigger: TriggerSettings,
    pub(crate) listen: SocketAddr,
    pub(crate) linear: Option<LinearConfig>,
    pub(crate) slack: Option<SlackConfig>,
}

#[cfg(feature = "receiver")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sources {
    #[serde(default = "default_listen")]
    listen: SocketAddr,
    linear: Option<LinearConfig>,
    slack: Option<SlackConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(feature = "receiver")]
pub(crate) struct LinearConfig {
    pub(crate) organization_id: String,
    pub(crate) team_id: String,
    pub(crate) trigger_label_id: String,
    pub(crate) closed_state_ids: Vec<String>,
    pub(crate) canceled_state_ids: Vec<String>,
    /// The tunnel's public host name; only the setup panel's edge check reads it.
    #[serde(default, rename = "public_host")]
    _public_host: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(feature = "receiver")]
pub(crate) struct SlackConfig {
    pub(crate) workspace_id: String,
    pub(crate) channel_ids: Vec<String>,
}

#[cfg(feature = "receiver")]
fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 39010))
}

#[cfg(feature = "receiver")]
impl Default for Config {
    fn default() -> Self {
        Self {
            trigger: TriggerSettings {
                routine_trigger_id: String::new(),
                routine_id: None,
                paperclip_api_url: String::new(),
            },
            listen: default_listen(),
            linear: None,
            slack: None,
        }
    }
}

#[cfg(feature = "receiver")]
impl Config {
    pub(crate) fn load(state: &Path) -> io::Result<Option<Self>> {
        let Some(mut fields) = read_fields(state)? else {
            return Ok(None);
        };
        let trigger = TriggerSettings::take(&mut fields)?;
        if !source(&fields, "slack").is_none_or(slack_valid)
            || !source(&fields, "linear").is_none_or(linear_valid)
        {
            return Err(invalid("invalid receiver configuration"));
        }

        let Sources {
            listen,
            linear,
            slack,
        } = serde_json::from_value(Value::Object(fields))
            .map_err(|_| invalid("invalid receiver configuration"))?;
        let config = Self {
            trigger,
            listen,
            linear,
            slack,
        };

        if !config.listen.ip().is_loopback()
            || config.listen.port() == 0
            || path_id(&config.trigger.routine_trigger_id).is_err()
            || paperclip::Client::new(&config.trigger.paperclip_api_url, None, None).is_err()
        {
            return Err(invalid("invalid receiver configuration"));
        }

        Ok(Some(config))
    }
}

#[cfg(all(test, feature = "receiver"))]
mod tests {
    use crate::test_support::TempDir;

    #[test]
    fn a_null_source_means_no_source() {
        let dir = TempDir::new();
        let receiver = serde_json::json!({
            "routine_trigger_id": "t1", "paperclip_api_url": "http://127.0.0.1:3100",
            "slack": {"workspace_id": "W1", "channel_ids": ["C1"]}, "linear": null,
        });
        std::fs::write(dir.path().join("receiver.json"), receiver.to_string()).unwrap();

        let config = super::Config::load(dir.path()).unwrap().unwrap();
        assert!(config.slack.is_some() && config.linear.is_none());
    }
}
