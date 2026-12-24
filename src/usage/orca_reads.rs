// Claude and Codex usage from Orca's own reads only (ADR 0191): each account Orca manages, with
// its sign-in email, plan and windows. Swarm reads no provider for usage and keeps no usage cache;
// the CLI's own home (`system`) has no row, since only Orca's accounts are used.
use super::*;
use crate::orca::{OrcaAccount, Snapshot};

/// A window's reset may come this long after the window's own length from the reading, for
/// rounding in Orca's times.
const RESET_SLACK_SECONDS: i64 = 60;
/// A free Codex account's one limit lasts 30 days.
const CODEX_MONTH_MINUTES: i64 = 30 * 24 * 60;

/// The meters of every Orca account of `provider`, in Orca's order: a meter per window Orca read,
/// else one meter that says why there is none. Two accounts with one email show once.
pub(crate) fn meters(provider: Provider, snapshot: &Snapshot, now: i64) -> Vec<UsageMeter> {
    let accounts: Vec<OrcaAccount> = crate::orca::accounts(snapshot, provider)
        .into_iter()
        .filter(|account| !account.system)
        .collect();
    let meters = accounts
        .iter()
        .flat_map(|account| {
            let reading = reading(snapshot.rate_limits(), provider, account);
            account_meters(provider, account, reading, now)
        })
        .collect();
    fold_twins(&accounts, meters)
}

/// The account's reading in Orca's rate limits: the active account's at the top when Orca names
/// it as the account it read (`usageMetadata.readingAccount`), else the one in
/// `inactive<Provider>Accounts` under its Orca id. Right after a switch the top reading can still
/// be the account read before it.
fn reading<'a>(limits: &'a Value, provider: Provider, account: &OrcaAccount) -> Option<&'a Value> {
    let (top, list) = match provider {
        Provider::Claude => ("claude", "inactiveClaudeAccounts"),
        Provider::Codex => ("codex", "inactiveCodexAccounts"),
        Provider::Agy | Provider::Pi => return None,
    };
    let read_for = |value: &Value| {
        value["usageMetadata"]["readingAccount"]["accountId"].as_str() == Some(account.id.as_str())
    };
    let idle = || {
        limits[list]
            .as_array()?
            .iter()
            .find(|entry| entry["accountId"].as_str() == Some(account.id.as_str()))
            .map(|entry| &entry["rateLimits"])
    };

    Some(&limits[top])
        .filter(|value| account.active && read_for(value))
        .or_else(idle)
}

/// One account's meters from its reading: a meter per window, `fresh` for `MAX_AGE_SECONDS` after
/// Orca took it. No reading, an Orca error, or a reading with no window gives one meter that says so.
fn account_meters(
    provider: Provider,
    account: &OrcaAccount,
    reading: Option<&Value>,
    now: i64,
) -> Vec<UsageMeter> {
    let Some(reading) = reading else {
        let text = "Orca has not read this account yet";
        return vec![status(
            provider,
            account,
            "missing",
            ReasonCode::NoCachedUsage,
            text,
        )];
    };
    if reading["status"] != "ok" {
        let error = crate::orca::text(&reading["error"]);
        let text = error
            .as_deref()
            .unwrap_or("Orca could not read this account");
        return vec![status(
            provider,
            account,
            "failed",
            ReasonCode::OrcaRateLimitError,
            text,
        )];
    }

    let at = reading["updatedAt"].as_i64().map(|ms| (ms / 1000).min(now));
    let plan = plan_word(&reading["planType"]);
    let credits = (provider == Provider::Codex)
        .then(|| reset_credits(&reading["rateLimitResetCredits"]))
        .flatten();
    let mut meters = Vec::new();
    for (window, minutes, value) in windows(provider, reading, plan.as_deref()) {
        let mut meter = status(
            provider,
            account,
            "failed",
            ReasonCode::ReadFailed,
            "Orca's reading of this window is invalid",
        );
        meter.window = Some(window);
        meter.window_minutes = Some(minutes);
        meter.plan = plan.clone();
        let read = at.and_then(|at| Some((at, window_reading(value, minutes, at)?)));
        if let Some((at, (used, reset))) = read {
            meter.used_pct = Some(used);
            meter.reset_time_seconds = reset;
            meter.as_of_seconds = Some(at);
            meter.state = if now - at <= MAX_AGE_SECONDS {
                "fresh"
            } else {
                "stale"
            }
            .into();
            meter.reset_credits = credits.clone();
            meter.clear_reason();
        }
        meters.push(meter);
    }

    if meters.is_empty() {
        let mut meter = status(
            provider,
            account,
            "missing",
            ReasonCode::NoQuotaWindows,
            "Orca's reading has no usage window",
        );
        meter.plan = plan;
        meters.push(meter);
    }
    meters
}

/// The windows Orca read, as swarm's window ids and lengths: Claude's `5h`, `7d` and `fb`, Codex's
/// `codex:primary` then `codex:secondary` in Orca's order. Orca names a free Codex account's 30-day
/// window `session`, with a 300-minute length, so that one is the month.
fn windows<'a>(
    provider: Provider,
    reading: &'a Value,
    plan: Option<&str>,
) -> Vec<(String, i64, &'a Value)> {
    let present = |name: &str| Some(&reading[name]).filter(|value| value.is_object());
    match provider {
        Provider::Claude => [
            ("5h", 300, "session"),
            ("7d", 10080, "weekly"),
            ("fb", 10080, "fableWeekly"),
        ]
        .into_iter()
        .filter_map(|(window, minutes, name)| Some((window.to_string(), minutes, present(name)?)))
        .collect(),
        Provider::Codex => ["session", "weekly", "monthly"]
            .into_iter()
            .filter_map(|name| {
                let value = present(name)?;
                let month = plan == Some("free") && name == "session";
                let minutes = if month {
                    CODEX_MONTH_MINUTES
                } else {
                    value["windowMinutes"]
                        .as_i64()
                        .filter(|minutes| *minutes > 0)?
                };
                Some((minutes, value))
            })
            .zip(["codex:primary", "codex:secondary"])
            .map(|((minutes, value), window)| (window.to_string(), minutes, value))
            .collect(),
        Provider::Agy | Provider::Pi => Vec::new(),
    }
}

/// A window's percent used and its reset in seconds (None when Orca has no reset time), or None
/// when either is out of range or the reset is later than the window's length after the reading.
fn window_reading(value: &Value, minutes: i64, at: i64) -> Option<(i64, Option<i64>)> {
    let used = value["usedPercent"]
        .as_f64()
        .filter(|used| used.is_finite() && (0.0..=100.0).contains(used))?;
    let reset = match &value["resetsAt"] {
        Value::Null => None,
        ms => Some(
            ms.as_i64()
                .map(|ms| ms / 1000)
                .filter(|reset| (1..=MAX_RESET_SECONDS).contains(reset))?,
        ),
    };
    if reset.is_some_and(|reset| reset > at + minutes * 60 + RESET_SLACK_SECONDS) {
        return None;
    }
    Some((used.round() as i64, reset))
}

/// A plan name, such as `max`, `max_20x` or `pro`. It is shown as a tag, so only a short
/// lowercase word passes.
fn plan_word(value: &Value) -> Option<String> {
    value.as_str().map(str::to_ascii_lowercase).filter(|plan| {
        !plan.is_empty()
            && plan.len() <= 24
            && plan
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

/// `rateLimitResetCredits` of a Codex reading: the count, and the expiry of each listed credit
/// that is still available (Orca gives times in milliseconds). None when there is no count.
fn reset_credits(value: &Value) -> Option<ResetCredits> {
    let available = value["availableCount"].as_i64()?.max(0);
    let expiry_time_seconds = value["credits"].as_array().map(|list| {
        let mut expiries: Vec<Option<i64>> = list
            .iter()
            .filter(|credit| credit["status"] == "available")
            .filter_map(|credit| match &credit["expiresAt"] {
                Value::Null => Some(None),
                at => at
                    .as_i64()
                    .map(|ms| ms / 1000)
                    .filter(|at| (0..=MAX_RESET_SECONDS).contains(at))
                    .map(Some),
            })
            .collect();
        expiries.sort_by_key(|at| at.unwrap_or(i64::MAX));
        expiries
    });
    Some(ResetCredits {
        available,
        expiry_time_seconds,
    })
}

/// A meter of `account` with no window: `state`, with `code` and `text` as its reason.
fn status(
    provider: Provider,
    account: &OrcaAccount,
    state: &str,
    code: ReasonCode,
    text: &str,
) -> UsageMeter {
    let mut meter = UsageMeter {
        provider: provider.into(),
        account: Some(account.name.clone()),
        label: account.name.clone(),
        window: None,
        window_minutes: None,
        used_pct: None,
        reset_time_seconds: None,
        state: state.into(),
        source: Some(crate::orca::RATE_LIMIT_SOURCE.into()),
        reason: None,
        reason_code: None,
        as_of_seconds: None,
        reset_credits: None,
        plan: None,
        email: account.email.clone(),
        active: account.active,
    };
    meter.set_reason(code, Some(text));
    meter
}

/// Two Orca accounts with one sign-in email are one account, so the meters show it once: the one
/// Orca uses next, so its square stays on its own usage, then one with a fresh reading, then one
/// with any reading, then the first.
fn fold_twins(accounts: &[OrcaAccount], meters: Vec<UsageMeter>) -> Vec<UsageMeter> {
    let email = |account: &OrcaAccount| account.email.as_deref().map(str::to_lowercase);
    let reads = |name: &str, fresh: bool| {
        meters.iter().any(|meter| {
            meter.account.as_deref() == Some(name)
                && meter.used_pct.is_some()
                && (!fresh || meter.state == "fresh")
        })
    };
    let mut dropped = Vec::new();
    for account in accounts {
        let Some(own) = email(account) else {
            continue;
        };
        let twins: Vec<&OrcaAccount> = accounts
            .iter()
            .filter(|other| email(other).as_ref() == Some(&own))
            .collect();
        let keep = twins
            .iter()
            .find(|twin| twin.active)
            .or_else(|| twins.iter().find(|twin| reads(&twin.name, true)))
            .or_else(|| twins.iter().find(|twin| reads(&twin.name, false)))
            .unwrap_or(&twins[0]);
        if keep.name != account.name {
            dropped.push(account.name.clone());
        }
    }

    meters
        .into_iter()
        .filter(|meter| {
            meter
                .account
                .as_ref()
                .is_none_or(|name| !dropped.contains(name))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNTS: &str = include_str!("../../tests/fixtures/orca/accounts.json");
    /// The reading time of every Orca reading below, in milliseconds; `NOW` is a minute later.
    const AT: i64 = 1_798_000_000_000;
    const NOW: i64 = AT / 1000 + 60;
    const ACTIVE_CLAUDE: &str = "c2bbbbbb-0000-4000-8000-000000000002";
    const IDLE_CODEX: &str = "x2bbbbbb-0000-4000-8000-000000000002";

    fn snapshot(limits: Value) -> Snapshot {
        let mut value: Value = serde_json::from_str(ACCOUNTS).unwrap();
        value["result"]["rateLimits"] = limits;
        Snapshot::from_value(value)
    }

    fn week(used: i64) -> Value {
        json!({"usedPercent": used, "windowMinutes": 10080, "resetsAt": AT + 86_400_000})
    }

    /// Orca's top Claude reading, read for the Orca account `id`.
    fn top(id: &str, fable: Value) -> Value {
        json!({"claude": {"status": "ok", "updatedAt": AT, "planType": "max_20x", "session": null,
            "weekly": week(19), "fableWeekly": fable,
            "usageMetadata": {"readingAccount": {"accountId": id}}}})
    }

    fn of<'a>(meters: &'a [UsageMeter], name: &str) -> Vec<&'a UsageMeter> {
        meters
            .iter()
            .filter(|meter| meter.account.as_deref() == Some(name))
            .collect()
    }

    #[test]
    fn the_active_claude_account_takes_orcas_top_reading_and_the_cli_home_has_no_row() {
        let meters = meters(
            Provider::Claude,
            &snapshot(top(ACTIVE_CLAUDE, week(7))),
            NOW,
        );

        let mine = of(&meters, "bo.example.com");
        let windows: Vec<_> = mine
            .iter()
            .map(|meter| {
                (
                    meter.window.as_deref(),
                    meter.used_pct,
                    meter.state.as_str(),
                )
            })
            .collect();
        assert_eq!(
            windows,
            [
                (Some("7d"), Some(19), "fresh"),
                (Some("fb"), Some(7), "fresh")
            ]
        );
        assert!(mine.iter().all(|meter| meter.active
            && meter.plan.as_deref() == Some("max_20x")
            && meter.email.as_deref() == Some("bo@example.com")
            && meter.source.as_deref() == Some(crate::orca::RATE_LIMIT_SOURCE)));
        assert!(of(&meters, crate::orca::SYSTEM).is_empty());
    }

    #[test]
    fn an_account_orca_has_not_read_or_could_not_read_says_why() {
        // The top reading is another account's, and Orca has no idle reading of this one.
        let other = top("c1aaaaaa-0000-4000-8000-000000000001", week(7));
        let meters = meters(Provider::Claude, &snapshot(other), NOW);
        let mine = of(&meters, "bo.example.com");
        assert_eq!(
            (mine.len(), mine[0].state.as_str(), mine[0].reason_code),
            (1, "missing", Some(ReasonCode::NoCachedUsage))
        );

        let error = json!({"inactiveCodexAccounts": [{"accountId": IDLE_CODEX,
            "rateLimits": {"status": "error", "error": "Sign in again to use this account."}}]});
        let meters = super::meters(Provider::Codex, &snapshot(error), NOW);
        let mine = of(&meters, "devwork.example.com");
        assert_eq!(
            (mine[0].state.as_str(), mine[0].reason.as_deref()),
            ("failed", Some("Sign in again to use this account."))
        );
    }

    #[test]
    fn an_idle_codex_reading_gives_its_windows_credits_and_age() {
        let reading = json!({"status": "ok", "updatedAt": AT - 600_000, "planType": "pro",
            "weekly": week(80),
            "rateLimitResetCredits": {"availableCount": 1,
                "credits": [{"status": "available", "expiresAt": AT + 1000}]}});
        let limits =
            json!({"inactiveCodexAccounts": [{"accountId": IDLE_CODEX, "rateLimits": reading}]});

        let meters = meters(Provider::Codex, &snapshot(limits), NOW);
        let meter = of(&meters, "devwork.example.com")[0];
        assert_eq!(
            (
                meter.window.as_deref(),
                meter.used_pct,
                meter.state.as_str()
            ),
            (Some("codex:primary"), Some(80), "stale")
        );
        assert_eq!(meter.reset_time_seconds, Some(AT / 1000 + 86_400));
        let credits = meter.reset_credits.as_ref().unwrap();
        assert_eq!(
            credits.expiry_time_seconds,
            Some(vec![Some((AT + 1000) / 1000)])
        );
    }

    #[test]
    fn a_free_codex_accounts_session_is_its_month_even_in_its_last_five_hours() {
        // Two hours before the reset, so the 300-minute length alone would let it pass.
        let session = json!({"usedPercent": 64, "windowMinutes": 300, "resetsAt": AT + 7_200_000});
        let reading =
            json!({"status": "ok", "updatedAt": AT, "planType": "free", "session": session});
        let limits =
            json!({"inactiveCodexAccounts": [{"accountId": IDLE_CODEX, "rateLimits": reading}]});

        let meters = meters(Provider::Codex, &snapshot(limits), NOW);
        let meter = of(&meters, "devwork.example.com")[0];
        assert_eq!(
            (meter.window_minutes, meter.used_pct),
            (Some(CODEX_MONTH_MINUTES), Some(64))
        );
    }

    #[test]
    fn a_window_that_resets_past_its_length_or_out_of_range_is_invalid() {
        let late =
            json!({"usedPercent": 1, "windowMinutes": 300, "resetsAt": AT + 24 * 86_400_000});
        let high = json!({"usedPercent": 140, "windowMinutes": 10080, "resetsAt": AT});
        let reading = json!({"status": "ok", "updatedAt": AT, "session": late, "weekly": high});
        let limits =
            json!({"inactiveCodexAccounts": [{"accountId": IDLE_CODEX, "rateLimits": reading}]});

        let meters = meters(Provider::Codex, &snapshot(limits), NOW);
        let states: Vec<_> = of(&meters, "devwork.example.com")
            .iter()
            .map(|meter| (meter.used_pct, meter.state.as_str()))
            .collect();
        assert_eq!(states, [(None, "failed"), (None, "failed")]);
    }

    #[test]
    fn two_orca_accounts_with_one_email_show_once_the_one_with_a_reading() {
        let fresh = json!({"status": "ok", "updatedAt": AT, "weekly": week(3)});
        let limits = json!({"inactiveClaudeAccounts": [
            {"accountId": "c3cccccc-0000-4000-8000-000000000003", "rateLimits": fresh}]});

        let meters = meters(Provider::Claude, &snapshot(limits), NOW);
        assert!(of(&meters, "ana.example.com").is_empty());
        assert_eq!(of(&meters, "ana.example.com-c3cc")[0].used_pct, Some(3));
    }
}
