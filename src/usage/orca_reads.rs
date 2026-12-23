// Orca's own Claude and Codex readings (ADR 0191): each account's sign-in email and plan, and its
// numbers when Orca read it after swarm did. Orca refetches idle Codex accounts when its account
// list is asked for (at most once a minute), but reads only the active Claude account, so an idle
// Claude account keeps swarm's cached reading.
use super::*;
use crate::orca::{OrcaAccount, Snapshot};

/// Sets each meter's email from Orca and its plan from Orca's reading (else the one swarm had), and
/// replaces an account's meters with Orca's reading when `orca_wins`.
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
        let taken = match (
            reading,
            accounts.iter().find(|account| account.name == name),
        ) {
            (Some(reading), Some(account)) => orca_meters(provider, account, reading, now)
                .filter(|theirs| orca_wins(&own, theirs)),
            _ => None,
        };

        let plan = reading
            .and_then(|reading| super::claude::plan_word(&reading["planType"]))
            .or_else(|| own.iter().find_map(|meter| meter.plan.clone()));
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

/// Orca's meters replace swarm's when they are newer and have every window swarm has (Orca can
/// leave a Fable week out). An account whose sign-in needs the owner (expired token, sign in
/// again, signed out) keeps swarm's meters, so its reason and Renew stay.
fn orca_wins(own: &[UsageMeter], theirs: &[UsageMeter]) -> bool {
    let needs_owner = own.iter().any(|meter| {
        matches!(
            meter.reason_code,
            Some(
                ReasonCode::TokenExpired | ReasonCode::ReloginRequired | ReasonCode::NoCredentials
            )
        )
    });
    let read = |meters: &[UsageMeter]| {
        meters
            .iter()
            .filter(|meter| meter.used_pct.is_some())
            .map(|meter| (meter.window.clone(), meter.as_of_seconds))
            .collect::<Vec<_>>()
    };
    let (own, theirs) = (read(own), read(theirs));

    let newer = theirs.iter().map(|(_, at)| *at).max() > own.iter().map(|(_, at)| *at).max();
    let every_window = own
        .iter()
        .all(|(window, _)| theirs.iter().any(|(theirs, _)| theirs == window));
    !needs_owner && newer && every_window
}

/// The account's reading in Orca's rate limits: the active account's at the top when Orca names it
/// as the account it read (`usageMetadata.readingAccount`, a null id for the CLI's own home), each other account's in
/// `inactive<Provider>Accounts` under its Orca id, the CLI's own home as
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
        // Right after a switch the top reading can still be the account read before it. Orca names
        // the CLI's own home's reading with a null id.
        let read_for = (!account.system).then_some(id.as_str());
        Some(&limits[top])
            .filter(|value| {
                let reader = &value["usageMetadata"]["readingAccount"];
                reader.is_object() && reader["accountId"].as_str() == read_for
            })
            .or_else(idle)
    } else {
        idle()
    };
    found.filter(|reading| reading["status"] == "ok")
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
        Provider::Claude => claude_meters(account, reading, at)?,
        Provider::Codex => codex_meters(account, reading, at)?,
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

/// Orca's Claude reading as swarm's Claude reply, through swarm's own parser.
fn claude_meters(account: &Account, reading: &Value, at: i64) -> Option<Vec<UsageMeter>> {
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
    super::claude::claude_windows(account, &payload, at).ok()
}

/// Orca's Codex reading as a Codex app-server reply, through swarm's own parser.
fn codex_meters(account: &Account, reading: &Value, at: i64) -> Option<Vec<UsageMeter>> {
    let windows: Vec<Value> = ["session", "weekly", "monthly"]
        .iter()
        .filter(|name| !reading[**name].is_null())
        .map(|name| {
            let (used, minutes, reset) = window(&reading[*name], at)?;
            Some(json!({"usedPercent": used.round() as i64, "windowDurationMins": minutes, "resetsAt": reset}))
        })
        .collect::<Option<_>>()?;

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
    super::codex::normalize_limits(account, &reply, at).ok()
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
            home: format!("/orca/{name}"),
            active,
            ..crate::usage::tests::work()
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

    /// Orca's top Claude reading, read for the Orca account `id`.
    fn top(id: &str, plan: Value, fable: Value) -> Value {
        json!({"claude": {"status": "ok", "updatedAt": AT, "planType": plan, "session": null,
            "weekly": week(19), "fableWeekly": fable,
            "usageMetadata": {"readingAccount": {"accountId": id}}}})
    }

    const ACTIVE_CLAUDE: &str = "c2bbbbbb-0000-4000-8000-000000000002";

    /// `with_orca` on the active Claude account, whose cached meters name the plan `max`.
    fn active_claude(limits: Value, mut read: Vec<UsageMeter>) -> Vec<UsageMeter> {
        let names = names(Provider::Claude);
        read.iter_mut()
            .for_each(|meter| meter.plan = Some("max".into()));
        with_orca(
            Provider::Claude,
            &[account(&names[2], true)],
            read,
            &snapshot(limits),
            NOW,
        )
    }

    /// Swarm's week (4%) and Fable week (3%) of the active Claude account, ten minutes old.
    fn both_weeks() -> Vec<UsageMeter> {
        let names = names(Provider::Claude);
        let mut fable = cached(Provider::Claude, &names[2], 3, AT / 1000 - 600);
        fable.window = Some("fb".into());
        vec![
            cached(Provider::Claude, &names[2], 4, AT / 1000 - 600),
            fable,
        ]
    }

    fn used(meters: &[UsageMeter]) -> Vec<Option<i64>> {
        meters.iter().map(|meter| meter.used_pct).collect()
    }

    #[test]
    fn a_top_reading_orca_took_for_another_account_keeps_swarms() {
        let other = top(
            "c1aaaaaa-0000-4000-8000-000000000001",
            json!("max_20x"),
            week(7),
        );
        assert_eq!(
            used(&active_claude(other, both_weeks())),
            [Some(4), Some(3)]
        );
    }

    #[test]
    fn a_reading_with_no_fable_week_keeps_swarms_both_weeks() {
        let no_fable = top(ACTIVE_CLAUDE, json!("max_20x"), Value::Null);
        assert_eq!(
            used(&active_claude(no_fable, both_weeks())),
            [Some(4), Some(3)]
        );
    }

    #[test]
    fn an_expired_token_keeps_its_reason_so_the_hud_still_offers_renew() {
        let names = names(Provider::Claude);
        let expired = status_meter(
            Provider::Claude,
            Some(&account(&names[2], true)),
            "failed",
            ReasonCode::TokenExpired,
            None,
        );

        let meters = active_claude(top(ACTIVE_CLAUDE, json!("max_20x"), week(7)), vec![expired]);
        assert_eq!(meters[0].reason_code, Some(ReasonCode::TokenExpired));
        assert_eq!(meters[0].used_pct, None);
    }

    #[test]
    fn a_newer_reading_with_no_plan_keeps_the_plan_the_sign_in_named() {
        let meters = active_claude(top(ACTIVE_CLAUDE, Value::Null, week(7)), both_weeks());
        assert_eq!(meters[0].used_pct, Some(19));
        assert!(
            meters
                .iter()
                .all(|meter| meter.plan.as_deref() == Some("max"))
        );
    }

    #[test]
    fn the_active_claude_account_reads_orcas_top_reading_and_keeps_both_weekly_windows() {
        let limits = top(ACTIVE_CLAUDE, json!("max_20x"), week(7));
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

    #[test]
    fn the_clis_own_home_takes_the_top_reading_orca_names_with_a_null_account_id() {
        let mut value: Value = serde_json::from_str(ACCOUNTS).unwrap();
        value["result"]["rateLimits"] = top(ACTIVE_CLAUDE, json!("pro"), week(7));
        value["result"]["rateLimits"]["claude"]["usageMetadata"]["readingAccount"]["accountId"] =
            Value::Null;
        value["result"]["claude"]["activeAccountId"] = Value::Null;
        let read = vec![cached(
            Provider::Claude,
            crate::orca::SYSTEM,
            4,
            AT / 1000 - 600,
        )];

        let meters = with_orca(
            Provider::Claude,
            &[account(crate::orca::SYSTEM, true)],
            read,
            &Snapshot::from_value(value),
            NOW,
        );
        assert_eq!(meters[0].used_pct, Some(19));
        assert_eq!(meters[0].email.as_deref(), Some("me@example.com"));
    }

    fn names(provider: Provider) -> Vec<String> {
        crate::orca::accounts(&snapshot(json!({})), provider)
            .into_iter()
            .map(|account| account.name)
            .collect()
    }
}
