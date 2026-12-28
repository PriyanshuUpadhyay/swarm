pub mod accounts;
pub mod adapter;
pub mod agent_state;
pub mod bounded;
pub mod bus;
pub mod commands;
pub mod config;
pub mod diff;
pub mod guard;
pub(crate) mod handoff;
pub mod host;
pub mod hud;
pub mod keys;
pub mod managed;
pub mod message;
pub mod orca;
pub mod paths;
pub mod permission;
pub mod plugin;
pub mod process;
pub mod profiles;
pub mod providers;
pub mod question;
pub mod screen;
pub mod store;
mod str_enum;
pub mod task;
pub mod todo;
pub mod usage;
pub mod view;

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn short_hash(digest: &[u8; 32], bytes: usize) -> String {
    digest
        .iter()
        .take(bytes)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
