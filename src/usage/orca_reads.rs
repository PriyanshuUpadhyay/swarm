// Orca's own Claude and Codex readings (ADR 0190): each account's sign-in email and plan, and its
// numbers when Orca read it after swarm did. Orca refetches every idle Codex account on each
// `orca account list`, but reads only the active Claude account, so an idle Claude account keeps
// swarm's cached reading.
use super::*;
use crate::orca::{OrcaAccount, Snapshot};

/// Sets each meter's email from Orca, its plan from Orca's reading, and replaces an account's
/// meters with Orca's reading when that is newer than swarm's and every window in it is valid.
pub(crate) fn with_orca(
    provider: Provider,
    accounts: &[Account],
    meters: Vec<UsageMeter>,
    snapshot: &Snapshot,
    now: i64,
) -> Vec<UsageMeter> {
    let orca = crate::orca::accounts(snapshot, provider);
    let mut out: Vec<UsageMeter> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    for meter in &meters {
        let Some(name) = meter.account.clone() else {
            out.push(meter.clone());
            continue;
        };
        if done.contains(&name) {
            continue;
        }
        done.push(name.clone());
        let own: Vec<UsageMeter> = meters
            .iter()
            .filter(|meter| meter.account.as_deref() == Some(name.as_str()))
            .cloned()
            .collect();
        let found = orca.iter().find(|account| account.name == name);
        let reading = found.and_then(|orca| reading(snapshot.rate_limits(), provider, orca));
        let swarm_at = own
            .iter()
            .filter(|meter| meter.used_pct.is_some())
            .filter_map(|meter| meter.as_of_seconds)
            .max();
        let taken = match (
            reading,
            accounts.iter().find(|account| account.name == name),
        ) {
            (Some(reading), Some(account)) => {
                orca_meters(provider, account, reading, now).filter(|meters| {
                    let at = meters.iter().filter_map(|meter| meter.as_of_seconds).max();
                    at > swarm_at
                })
            }
            _ => None,
        };
        let plan = reading.and_then(|reading| plan(&reading["planType"]));
        let email = found.and_then(|orca| orca.email.clone());
        for mut meter in taken.unwrap_or(own) {
            meter.email = email.clone();
            if plan.is_some() {
                meter.plan = plan.clone();
            }
            out.push(meter);
        }
    }
    out
}

/// The account's reading in Orca's rate limits: the active account's at the top, each other
/// account's in `inactive<Provider>Accounts` under its Orca id, the CLI's own home as
/// `<provider>-system-default`. Only a reading Orca calls `ok`.
fn reading<'a>(limits: &'a Value, provider: Provider, account: &OrcaAccount) -> Option<&'a Value> {
    let (top, list) = match provider {
        Provider::Claude => ("claude", "inactiveClaudeAccounts"),
        Provider::Codex => ("codex", "inactiveCodexAccounts"),
        Provider::Agy | Provider::Pi => return None,
    };
    let id = if account.system {
        format!("{top}-system-default")
    } else {
        account.id.clone()
    };
    let idle = || {
        limits[list]
            .as_array()?
            .iter()
            .find(|entry| entry["accountId"].as_str() == Some(id.as_str()))
            .map(|entry| &entry["rateLimits"])
    };
    let found = if account.active {
        Some(&limits[top])
            .filter(|value| value.is_object())
            .or_else(idle)
    } else {
        idle()
    };
    found.filter(|reading| reading["status"] == "ok")
}

/// Orca's plan name, such as `max_20x` or `pro`: a short lowercase word, as swarm's own plan.
fn plan(value: &Value) -> Option<String> {
    value.as_str().map(str::to_ascii_lowercase).filter(|plan| {
        !plan.is_empty()
            && plan.len() <= 24
            && plan
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

/// One Orca window as seconds: its percent, length and reset. None when Orca gave none, or a
/// window that resets later than its own length after the reading (Orca names a free Codex
/// account's 30-day window `session`, with a 300-minute length).
fn window(value: &Value, at: i64) -> Option<(f64, i64, Option<i64>)> {
    let used = value["usedPercent"].as_f64()?;
    let minutes = value["windowMinutes"]
        .as_i64()
        .filter(|minutes| *minutes > 0)?;
    let reset = match &value["resetsAt"] {
        Value::Null => None,
        ms => Some(ms.as_i64()? / 1000),
    };
    if reset.is_some_and(|reset| reset > at + minutes * 60 + 60) {
        return None;
    }
    Some((used, minutes, reset))
}

/// Orca's reading as swarm meters, through swarm's own Claude and Codex parsers, so it passes the
/// same checks. None when Orca has no reading time, no window, or a window swarm would refuse.
fn orca_meters(
    provider: Provider,
    account: &Account,
    reading: &Value,
    now: i64,
) -> Option<Vec<UsageMeter>> {
    let at = reading["updatedAt"].as_i64()? / 1000;
    let meters = match provider {
        Provider::Claude => {
            let mut payload = json!({});
            for (key, name) in [
                ("five_hour", "session"),
                ("seven_day", "weekly"),
                ("seven_day_fable", "fableWeekly"),
            ] {
                if reading[name].is_null() {
                    continue;
                }
                let (used, _, reset) = window(&reading[name], at)?;
                payload[key] = json!({"utilization": used, "resets_at": reset});
            }
            super::claude::claude_windows(account, &payload, at).ok()?
        }
        Provider::Codex => {
            let windows: Vec<Value> = ["session", "weekly", "monthly"]
                .iter()
                .filter(|name| !reading[**name].is_null())
                .map(|name| {
                    let (used, minutes, reset) = window(&reading[*name], at)?;
                    Some(json!({"usedPercent": used.round() as i64, "windowDurationMins": minutes, "resetsAt": reset}))
                })
                .collect::<Option<_>>()?;
            if windows.is_empty() {
                return None;
            }
            let mut limits = json!({"limitId": "codex"});
            for (slot, value) in ["primary", "secondary"].iter().zip(windows) {
                limits[*slot] = value;
            }
            let credits = &reading["rateLimitResetCredits"];
            let reply = json!({
                "rateLimits": limits,
                "rateLimitResetCredits": {
                    "availableCount": credits["availableCount"],
                    "credits": credits["credits"].as_array().map(|list| list.iter().map(|credit| json!({
                        "status": credit["status"],
                        "expiresAt": credit["expiresAt"].as_i64().map(|ms| ms / 1000),
                    })).collect::<Vec<_>>()),
                },
            });
            super::codex::normalize_limits(account, &reply, at).ok()?
        }
        Provider::Agy | Provider::Pi => return None,
    };
    if meters.iter().any(|meter| meter.used_pct.is_none()) {
        return None;
    }
    Some(
        meters
            .into_iter()
            .map(|meter| {
                // The cache read sets the source from the provider, so Orca's is set after it.
                let mut meter = normalize_meter(&meter, now);
                meter.source = Some(crate::orca::RATE_LIMIT_SOURCE.into());
                meter
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNTS: &str = include_str!("../../tests/fixtures/orca/accounts.json");
    /// The reading time of every Orca reading below, in milliseconds; `NOW` is a minute later.
    const AT: i64 = 1_798_000_000_000;
    const NOW: i64 = AT / 1000 + 60;

    fn snapshot(limits: Value) -> Snapshot {
        let mut value: Value = serde_json::from_str(ACCOUNTS).unwrap();
        value["result"]["rateLimits"] = limits;
        Snapshot::from_value(value)
    }

    fn account(name: &str, active: bool) -> Account {
        Account {
            name: name.into(),
            email: None,
            home: format!("/orca/{name}"),
            env: BTreeMap::new(),
            auth_state: AuthState::SignedIn,
            remaining_pct: None,
            usage_state: "stale".into(),
            usage_source: None,
            summary: None,
            invalid_home: false,
            fable_spent: false,
            renewable: false,
            login: None,
            plan: None,
            active,
        }
    }

    /// Swarm's own cached reading of `name`: one weekly window, read at `at` seconds.
    fn cached(provider: Provider, name: &str, used: i64, at: i64) -> UsageMeter {
        UsageMeter {
            window: Some(
                if provider == Provider::Codex {
                    "codex:primary"
                } else {
                    "7d"
                }
                .into(),
            ),
            window_minutes: Some(10080),
            used_pct: Some(used),
            state: "stale".into(),
            as_of_seconds: Some(at),
            ..status_meter(
                provider,
                Some(&account(name, false)),
                "stale",
                ReasonCode::RefreshFailed,
                None,
            )
        }
    }

    fn week(used: i64) -> Value {
        json!({"usedPercent": used, "windowMinutes": 10080, "resetsAt": AT + 86_400_000})
    }

    fn by_name<'a>(meters: &'a [UsageMeter], name: &str) -> Vec<&'a UsageMeter> {
        meters
            .iter()
            .filter(|meter| meter.account.as_deref() == Some(name))
            .collect()
    }

    #[test]
    fn a_newer_orca_reading_of_an_idle_codex_account_replaces_the_cache_and_names_its_email() {
        let limits = json!({"inactiveCodexAccounts": [{"accountId": "x2bbbbbb-0000-4000-8000-000000000002",
            "rateLimits": {"status": "ok", "updatedAt": AT, "planType": "pro", "session": null, "weekly": week(80),
                "rateLimitResetCredits": {"availableCount": 1, "credits": [{"status": "available", "expiresAt": AT + 3_600_000}]}}}]});
        let names = names(Provider::Codex);
        let idle = names[2].as_str();
        let read = vec![cached(Provider::Codex, idle, 21, AT / 1000 - 3600)];
        let meters = with_orca(
            Provider::Codex,
            &[account(idle, false)],
            read,
            &snapshot(limits),
            NOW,
        );
        let meter = by_name(&meters, idle)[0];
        assert_eq!((meter.used_pct, meter.state.as_str()), (Some(80), "fresh"));
        assert_eq!(
            meter.source.as_deref(),
            Some(crate::orca::RATE_LIMIT_SOURCE)
        );
        assert_eq!(meter.email.as_deref(), Some("dev+work@example.com"));
        assert_eq!(meter.plan.as_deref(), Some("pro"));
        assert_eq!(
            meter
                .reset_credits
                .as_ref()
                .map(|credits| credits.available),
            Some(1)
        );
        assert_eq!(meter.reset_time_seconds, Some(AT / 1000 + 86_400));
    }

    #[test]
    fn an_older_failed_or_impossible_orca_reading_keeps_swarms_and_still_names_the_email() {
        let names = names(Provider::Codex);
        let idle = names[2].as_str();
        let id = "x2bbbbbb-0000-4000-8000-000000000002";
        // A 300-minute window that resets 24 days later is not that window.
        let odd = json!({"usedPercent": 0, "windowMinutes": 300, "resetsAt": AT + 24 * 86_400_000});
        for reading in [
            json!({"status": "ok", "updatedAt": AT - 7_200_000, "weekly": week(80)}),
            json!({"status": "error", "updatedAt": AT, "weekly": week(80)}),
            json!({"status": "ok", "updatedAt": AT, "session": odd, "planType": "free"}),
        ] {
            let limits =
                json!({"inactiveCodexAccounts": [{"accountId": id, "rateLimits": reading}]});
            let read = vec![cached(Provider::Codex, idle, 21, AT / 1000 - 3600)];
            let meters = with_orca(
                Provider::Codex,
                &[account(idle, false)],
                read,
                &snapshot(limits),
                NOW,
            );
            let meter = by_name(&meters, idle)[0];
            assert_eq!(meter.used_pct, Some(21), "{reading}");
            assert_eq!(meter.email.as_deref(), Some("dev+work@example.com"));
        }
    }

    #[test]
    fn the_active_claude_account_reads_orcas_top_reading_and_keeps_both_weekly_windows() {
        let limits = json!({"claude": {"status": "ok", "updatedAt": AT, "planType": "max_20x",
            "session": null, "weekly": week(19), "fableWeekly": week(7)}});
        let names = names(Provider::Claude);
        let active = names[2].as_str();
        let read = vec![cached(Provider::Claude, active, 4, AT / 1000 - 600)];
        let meters = with_orca(
            Provider::Claude,
            &[account(active, true)],
            read,
            &snapshot(limits),
            NOW,
        );
        let mine = by_name(&meters, active);
        let windows: Vec<_> = mine
            .iter()
            .map(|meter| (meter.window.as_deref(), meter.used_pct))
            .collect();
        assert_eq!(windows, [(Some("7d"), Some(19)), (Some("fb"), Some(7))]);
        assert!(
            mine.iter()
                .all(|meter| meter.active && meter.plan.as_deref() == Some("max_20x"))
        );
        assert_eq!(mine[0].email.as_deref(), Some("bo@example.com"));
    }

    fn names(provider: Provider) -> Vec<String> {
        crate::orca::accounts(&snapshot(json!({})), provider)
            .into_iter()
            .map(|account| account.name)
            .collect()
    }
}
