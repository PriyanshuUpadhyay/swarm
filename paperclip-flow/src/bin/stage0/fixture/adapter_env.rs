use crate::{API_PORT_ENV, LOG_ENV, Result, Settings, board, env_path, log_path};
use paperclip_flow::paperclip::adapter_env as paperclip_env;
use serde_json::{Value, json};
use std::{io, path::Path};

type Binding = (&'static str, fn(&Path, Settings) -> Result<Value>);

const COMMON: &[Binding] = &[
    (LOG_ENV, |_, _| Ok(json!(log_path()?))),
    (API_PORT_ENV, |_, settings| {
        Ok(json!(settings.api_port.to_string()))
    }),
];
const WITH_BOARD: &[Binding] = &[
    (board::BOARD_PORT, |_, settings| {
        let port = settings
            .board_port
            .ok_or_else(|| io::Error::other("missing OpenBoard port"))?;
        Ok(json!(port.to_string()))
    }),
    (board::TRANSCRIPT_ROOT, |root, _| {
        Ok(json!(board::transcript_root(root)?))
    }),
    (board::FIXTURE_URL, |_, _| Ok(json!(board::board_url()?))),
    (board::FIXTURE_ROOT, |root, _| Ok(json!(root))),
];

pub(super) fn build(root: &Path, settings: Settings) -> Result<Value> {
    let mut env = json!({});
    for (name, value) in COMMON {
        env[*name] = value(root, settings)?;
    }

    if settings.board_port.is_some() {
        for (name, value) in WITH_BOARD {
            env[*name] = value(root, settings)?;
        }
        env[board::AUTH_ROOT] = json!(board::auth_root(root)?);
        env[board::NODE_HOME] = json!(env_path(board::NODE_HOME)?);
    }
    Ok(env)
}

pub(crate) fn payload_env_names() -> impl Iterator<Item = &'static str> {
    [
        paperclip_env::API_KEY,
        paperclip_env::API_URL,
        paperclip_env::RUN_ID,
        paperclip_env::AGENT_ID,
    ]
    .into_iter()
    .chain(COMMON.iter().chain(WITH_BOARD).map(|&(name, _)| name))
}
