#[cfg(feature = "receiver")]
use crate::paperclip;
use crate::{invalid, read_json};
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

fn read_fields(state: &Path) -> io::Result<Option<Map<String, Value>>> {
    match read_json(&state.join("receiver.json")) {
        Ok(Value::Object(fields)) => Ok(Some(fields)),
        Ok(_) => Err(invalid("invalid receiver configuration")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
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

        let is_id = |id: &str| paperclip::path_id(id).is_ok();
        let invalid_linear = config.linear.as_ref().is_some_and(|linear| {
            !is_id(&linear.organization_id)
                || !is_id(&linear.team_id)
                || !is_id(&linear.trigger_label_id)
                || linear
                    .closed_state_ids
                    .iter()
                    .any(|id| !is_id(id) || linear.canceled_state_ids.contains(id))
                || linear.canceled_state_ids.iter().any(|id| !is_id(id))
        });

        let invalid_slack = config.slack.as_ref().is_some_and(|slack| {
            !is_id(&slack.workspace_id)
                || slack.channel_ids.is_empty()
                || slack.channel_ids.iter().any(|id| !is_id(id))
        });

        if !config.listen.ip().is_loopback()
            || config.listen.port() == 0
            || !is_id(&config.trigger.routine_trigger_id)
            || paperclip::Client::new(&config.trigger.paperclip_api_url, None, None).is_err()
            || invalid_linear
            || invalid_slack
        {
            return Err(invalid("invalid receiver configuration"));
        }

        Ok(Some(config))
    }
}
