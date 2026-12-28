//! Reads from Orca, the agent host (ADR 0190): its accounts and their homes, every provider's usage
//! from Orca's own rate-limit reads (ADR 0191), and its agents for `swarm working`. Orca is read
//! through its CLI; only a usage refresh, which the CLI cannot ask for, goes to its socket, with the
//! read of the list that ends it (`refresh`).

use crate::profiles::{ReasonCode, UsageMeter};
use crate::providers::Provider;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

/// The `source` of a meter read from Orca's rate limits (`docs/usage-format.md`).
pub const RATE_LIMIT_SOURCE: &str = "orca_rate_limits";
/// The name of a provider CLI's own home, which Orca calls the system default.
pub const SYSTEM: &str = "system";
/// The last second of year 9999, as for every other reset time.
pub(crate) const MAX_RESET_SECONDS: i64 = 253_402_300_799;

/// The Orca CLI: `SWARM_ORCA_CMD` (tests), the one Orca names for its own terminals, `orca` on
/// PATH, else the copy inside the app.
pub fn orca_bin() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(command) = set("SWARM_ORCA_CMD").or_else(|| set("ORCA_CLI_COMMAND")) {
        return PathBuf::from(command);
    }
    if let Some(bin) = set("ORCA_CLI_BIN_DIR").map(|dir| PathBuf::from(dir).join("orca"))
        && bin.is_file()
    {
        return bin;
    }
    if crate::paths::on_path("orca") {
        return PathBuf::from("orca");
    }
    PathBuf::from("/Applications/Orca.app/Contents/Resources/bin/orca")
}

/// Orca's data folder, which holds the managed Codex homes.
pub fn user_data() -> PathBuf {
    match std::env::var_os("ORCA_USER_DATA_PATH").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join("Library/Application Support/orca"),
    }
}

fn read_json(bin: &Path, args: &[&str], deadline: Instant) -> Result<Value, String> {
    let mut command = std::process::Command::new(bin);
    command.args(args);
    let text = crate::process::run(&mut command, crate::process::Limit::until(deadline))
        .ok()
        .and_then(crate::process::Outcome::success_text)
        .ok_or("Orca did not answer; is the Orca app running?")?;
    let value: Value = serde_json::from_str(&text).map_err(|_| "Orca's reply is not JSON")?;
    if value["ok"] == false || !value["result"].is_object() {
        return Err("Orca's reply has no result".into());
    }
    Ok(value)
}

/// One `orca account list --json` reply, shared by every provider's account list and by AGY usage.
#[derive(Debug, Clone)]
pub struct Snapshot(Value);

impl Snapshot {
    pub fn from_value(value: Value) -> Self {
        Self(value)
    }

    fn result(&self) -> &Value {
        &self.0["result"]
    }

    /// Orca's own usage reads (`rateLimits`): the active account of each provider, the idle ones,
    /// and AGY.
    pub fn rate_limits(&self) -> &Value {
        &self.result()["rateLimits"]
    }
}

/// Orca's account list as tests here and in `usage` read it.
#[cfg(test)]
pub(crate) const ACCOUNTS_FIXTURE: &str = include_str!("../tests/fixtures/orca/accounts.json");

/// How long one answer of Orca serves a process: one command reads it several times, and `swarm
/// serve` runs for days.
const SNAPSHOT_SECONDS: u64 = 10;

/// How old an answer may be when a newer read fails, so one command keeps the list it started with.
const KEPT_SECONDS: u64 = 60;

type Answer = (Instant, Result<Snapshot, String>);

/// The account list, read again when the last answer, or the last failure, is over
/// `SNAPSHOT_SECONDS` old. Orca can take seconds to answer while its app starts.
pub fn snapshot(deadline: Instant) -> Result<Snapshot, String> {
    static LAST: Mutex<Option<Answer>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    answer_at(&mut last, Instant::now(), || {
        read_json(&orca_bin(), &["account", "list", "--json"], deadline).map(Snapshot)
    })
}

fn answer_at(
    last: &mut Option<Answer>,
    now: Instant,
    read: impl FnOnce() -> Result<Snapshot, String>,
) -> Result<Snapshot, String> {
    let age = |at: &Instant| now.saturating_duration_since(*at).as_secs();
    if let Some((at, answer)) = last
        && age(at) < SNAPSHOT_SECONDS
    {
        return answer.clone();
    }

    let started = Instant::now();
    let answer = read();
    if answer.is_err()
        && let Some((at, Ok(kept))) = last
        && age(at) < KEPT_SECONDS
    {
        return Ok(kept.clone());
    }
    *last = Some((now + started.elapsed(), answer.clone()));
    answer
}

/// One Claude or Codex account Orca manages, or the CLI's own home (`system`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrcaAccount {
    pub provider: Provider,
    pub id: String,
    pub name: String,
    pub email: Option<String>,
    /// The Claude organization or the ChatGPT workspace: with the email, it names one login.
    pub organization: Option<String>,
    pub home: PathBuf,
    /// Orca starts this provider's next agent on this account.
    pub active: bool,
    pub system: bool,
}

/// The accounts of `provider` in Orca's order, the CLI's own home first when it is signed in.
pub fn accounts(snapshot: &Snapshot, provider: Provider) -> Vec<OrcaAccount> {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    accounts_in(snapshot, provider, &user_data(), &home)
}

pub(crate) fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn accounts_in(
    snapshot: &Snapshot,
    provider: Provider,
    user_data: &Path,
    home: &Path,
) -> Vec<OrcaAccount> {
    let (section, system) = match provider {
        Provider::Claude => {
            let section = &snapshot.result()["claude"];
            // Orca names the system login's email only while that home is signed in.
            let system = text(&section["systemDefaultEmail"]).map(|email| {
                let path = text(&section["systemDefaultHome"])
                    .map_or_else(|| home.join(".claude"), PathBuf::from);
                (
                    Some(email),
                    text(&section["systemDefaultOrganizationUuid"]),
                    path,
                )
            });
            (section, system)
        }
        Provider::Codex => {
            let section = &snapshot.result()["codex"];
            let default = &section["systemDefault"];
            let system = (default["hasAuth"] == true).then(|| {
                let workspace = text(&default["providerAccountId"]);
                (text(&default["email"]), workspace, home.join(".codex"))
            });
            (section, system)
        }
        Provider::Agy | Provider::Pi => return Vec::new(),
    };

    let active = text(&section["activeAccountId"]);
    let mut taken = BTreeSet::from([SYSTEM.to_string()]);
    let mut list = Vec::new();
    if let Some((email, organization, path)) = system {
        list.push(OrcaAccount {
            provider,
            id: SYSTEM.into(),
            name: SYSTEM.into(),
            email,
            organization,
            home: path,
            active: active.is_none(),
            system: true,
        });
    }

    for entry in section["accounts"].as_array().into_iter().flatten() {
        let Some(id) = text(&entry["id"]) else {
            continue;
        };
        let path = match provider {
            Provider::Claude => text(&entry["home"]).map(PathBuf::from),
            // The id becomes one folder name, so it must be one plain path component.
            _ if crate::config::valid_account_name(&id.to_ascii_lowercase()) => {
                Some(user_data.join("codex-accounts").join(&id).join("home"))
            }
            _ => None,
        };
        let Some(path) = path else {
            continue;
        };

        let email = text(&entry["email"]);
        list.push(OrcaAccount {
            provider,
            name: account_name(email.as_deref(), &id, &mut taken),
            active: active.as_deref() == Some(id.as_str()),
            id,
            email,
            organization: text(&entry["organizationUuid"])
                .or_else(|| text(&entry["providerAccountId"])),
            home: path,
            system: false,
        });
    }
    list
}

/// A swarm account name from an Orca account's email: lowercase, `@` becomes `.`, and only
/// `[a-z0-9._-]` stays. A clash, or an email that leaves no valid name, gets the id's first
/// characters; the name is always valid and unused.
fn account_name(email: Option<&str>, id: &str, taken: &mut BTreeSet<String>) -> String {
    let max = crate::config::MAX_ACCOUNT_NAME_LENGTH;
    let base: String = email
        .unwrap_or_default()
        .trim()
        .to_lowercase()
        .replace('@', ".")
        .bytes()
        .filter(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(byte))
        .map(char::from)
        .take(max)
        .collect();
    let short: String = id
        .to_ascii_lowercase()
        .bytes()
        .filter(u8::is_ascii_alphanumeric)
        .map(char::from)
        .collect();
    let usable = |name: &str, taken: &BTreeSet<String>| {
        crate::config::valid_account_name(name) && !taken.contains(name)
    };
    let suffixed = |head: &str, length: usize| {
        let head: String = head.chars().take(max.saturating_sub(length + 1)).collect();
        let tail: String = short.chars().take(length.min(max - 5)).collect();
        if head.is_empty() {
            format!("orca-{tail}")
        } else {
            format!("{head}-{tail}")
        }
    };
    let name = std::iter::once(base.clone())
        .chain([4, 8, short.len()].map(|length| suffixed(&base, length)))
        .chain([4, 8, short.len()].map(|length| suffixed("orca", length)))
        .find(|name| usable(name, taken))
        .unwrap_or_else(|| format!("orca-{}", taken.len()));
    taken.insert(name.clone());
    name
}

/// When Orca took a reading (`updatedAt`), in seconds. A time ahead of this clock counts as now.
pub(crate) fn read_at(limits: &Value, now: i64) -> Option<i64> {
    limits["updatedAt"].as_i64().map(|ms| (ms / 1000).min(now))
}

/// A window's percent used and its reset in seconds (None when Orca has no reset time), or None
/// when either is out of range.
pub(crate) fn window_reading(value: &Value) -> Option<(i64, Option<i64>)> {
    let used = value["usedPercent"]
        .as_f64()
        .filter(|used| (0.0..=100.0).contains(used))?;
    let reset = match &value["resetsAt"] {
        Value::Null => None,
        ms => Some(
            ms.as_i64()
                .map(|ms| ms / 1000)
                .filter(|reset| (1..=MAX_RESET_SECONDS).contains(reset))?,
        ),
    };
    Some((used.round() as i64, reset))
}

/// Puts a window's numbers, read `at`, on its meter: `fresh` for `MAX_AGE_SECONDS` after Orca took
/// them, else `stale`. When Orca's last read failed with `error`, it kept these from the read
/// before, so they are `stale` with that error.
pub(crate) fn set_reading(
    meter: &mut UsageMeter,
    (used, reset): (i64, Option<i64>),
    at: Option<i64>,
    now: i64,
    error: Option<&str>,
) {
    let fresh = at.is_some_and(|at| now - at <= crate::usage::MAX_AGE_SECONDS) && error.is_none();
    meter.used_pct = Some(used);
    meter.reset_time_seconds = reset;
    meter.as_of_seconds = at;
    meter.state = if fresh { "fresh" } else { "stale" }.into();

    meter.clear_reason();
    if let Some(error) = error {
        meter.set_reason(ReasonCode::OrcaRateLimitError, Some(error));
    }
}

/// AGY usage, one meter per Orca AGY account and limit (`rateLimits.antigravityAccounts`). A
/// reading is `fresh` for `MAX_AGE_SECONDS` after Orca took it. An account Orca could not read
/// gets one `failed` meter with Orca's error.
pub fn agy_meters(snapshot: &Snapshot, now: i64) -> Vec<UsageMeter> {
    let mut taken = BTreeSet::new();
    let mut meters = Vec::new();
    let entries = snapshot.rate_limits()["antigravityAccounts"].as_array();
    for entry in entries.into_iter().flatten() {
        let id = text(&entry["accountId"]).unwrap_or_default();
        let email = text(&entry["email"]);
        let name = account_name(email.as_deref(), &id, &mut taken);
        let active = entry["active"] == true;
        let limits = &entry["rateLimits"];
        let buckets = limits["buckets"]
            .as_array()
            .filter(|buckets| !buckets.is_empty());

        let failure = text(&limits["error"])
            .or_else(|| (limits["status"] != "ok").then(|| "Orca could not read AGY usage".into()))
            .or_else(|| {
                buckets
                    .is_none()
                    .then(|| "Orca has no AGY usage window".into())
            });
        // With no buckets the account gets one failed meter; with buckets, Orca's error marks
        // their numbers stale.
        if let (Some(error), None) = (&failure, buckets) {
            let mut meter = UsageMeter::unread(Provider::Agy, &name, email.clone(), active);
            meter.set_reason(ReasonCode::OrcaRateLimitError, Some(error));
            meters.push(meter);
            continue;
        }

        let at = read_at(limits, now);
        for bucket in buckets.into_iter().flatten() {
            let label = crate::usage::agy_group_label(&text(&bucket["group"]).unwrap_or_default());
            // One row per account and quota group, so the HUD and the OpenUsage export keep the
            // Gemini and the Claude & GPT limits apart.
            let group: String = match label.as_str() {
                "Gemini" => "gemini".into(),
                "Claude & GPT" => "claude-gpt".into(),
                other => other
                    .to_ascii_lowercase()
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .collect(),
            };

            let account = format!("{name}-{group}");
            let mut meter = UsageMeter::unread(Provider::Agy, &account, email.clone(), active);
            meter.label = label;
            meter.window = text(&bucket["id"]);
            meter.window_minutes = bucket["windowMinutes"]
                .as_i64()
                .filter(|minutes| *minutes > 0);
            if let (Some(reading), Some(_)) = (window_reading(bucket), &meter.window) {
                set_reading(&mut meter, reading, at, now, failure.as_deref());
            }
            meters.push(meter);
        }
    }

    meters
}

/// `swarm working --json` (`swarm.working.v2`) from `orca worktree ps --json`; an empty snapshot
/// when Orca does not answer.
pub fn agents(deadline: Instant) -> Value {
    let ps = read_json(&orca_bin(), &["worktree", "ps", "--json"], deadline).unwrap_or_default();
    working_snapshot(&ps)
}

/// Orca's agents that work or wait for a person. Orca reports `blocked` or `waiting` for an agent
/// that needs a person, depending on the agent (`orca agent-context --json`, Orca 1.4.316), so both are blocked;
/// `done` and any other state are left out.
fn working_snapshot(ps: &Value) -> Value {
    let mut agents = Vec::new();
    for worktree in ps["result"]["worktrees"].as_array().into_iter().flatten() {
        let session = text(&worktree["worktreeId"]);
        for agent in worktree["agents"].as_array().into_iter().flatten() {
            let state = match agent["state"].as_str() {
                Some("working") => "working",
                Some("blocked" | "waiting") => "blocked",
                _ => continue,
            };
            let (Some(kind), Some(id)) = (
                text(&agent["agentType"]),
                text(&agent["orcaSessionId"]).or_else(|| text(&agent["paneKey"])),
            ) else {
                continue;
            };
            let provider = if kind == "antigravity" {
                "agy".into()
            } else {
                kind
            };
            agents.push((state, session.clone(), id, provider));
        }
    }
    agents.sort_by(|left, right| {
        (left.0 != "blocked", &left.1, &left.2).cmp(&(right.0 != "blocked", &right.1, &right.2))
    });
    let count = |wanted: &str| {
        let mut counts = BTreeMap::<&str, i64>::new();
        for (state, _, _, provider) in &agents {
            if *state == wanted {
                *counts.entry(provider.as_str()).or_default() += 1;
            }
        }
        json!(counts)
    };
    json!({
        "schema": "swarm.working.v2",
        "working": count("working"),
        "blocked": count("blocked"),
        "agents": agents.iter().map(|(state, session, id, provider)| json!({
            "id": id, "session": session, "provider": provider,
            "model": null, "account": null, "state": state,
        })).collect::<Vec<_>>(),
    })
}

mod refresh;
pub use refresh::{current, refresh};

#[cfg(test)]
mod tests;
