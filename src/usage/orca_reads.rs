// Claude and Codex usage from Orca's own reads only (ADR 0191): each account Orca manages, with
// its sign-in email, plan and windows. Swarm reads no provider for usage and keeps no usage cache;
// the CLI's own home (`system`) has no row, since only Orca's accounts are used.
use super::*;
use crate::orca::OrcaAccount;

/// A window's reset may come this long after the window's own length from the reading, for
/// rounding in Orca's times.
const RESET_SLACK_SECONDS: i64 = 60;
/// A free Codex account's one limit lasts 30 days.
const CODEX_MONTH_MINUTES: i64 = 30 * 24 * 60;

/// The account's newest reading in Orca's rate limits: the one at the top when Orca names this
/// account in it, or the one in `inactive<Provider>Accounts` under its Orca id. Orca names the
/// account of its last good read (`readingAccount`), else the one it tried and could not read
/// (`attemptedAccount`). An account Orca is reading for the first time has a null one.
pub(super) fn reading<'a>(
    limits: &'a Value,
    provider: Provider,
    account: &OrcaAccount,
) -> Option<&'a Value> {
    let (top, list) = match provider {
        Provider::Claude => ("claude", "inactiveClaudeAccounts"),
        Provider::Codex => ("codex", "inactiveCodexAccounts"),
        Provider::Agy | Provider::Pi => return None,
    };

    let read_for = |value: &Value| {
        let named = &value["usageMetadata"];
        let read = Some(&named["readingAccount"]).filter(|read| read.is_object());
        read.unwrap_or(&named["attemptedAccount"])["accountId"].as_str()
            == Some(account.id.as_str())
    };
    let idle = limits[list]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["accountId"].as_str() == Some(account.id.as_str()))
        .map(|entry| &entry["rateLimits"]);

    let top = Some(&limits[top]).filter(|value| read_for(value));
    [idle, top]
        .into_iter()
        .flatten()
        .max_by_key(|value| value["updatedAt"].as_i64())
}

/// One account's meters from its reading: a meter per window. When Orca's last read failed, the
/// windows it kept stay as `stale` with Orca's error; Orca keeps none for a signed-out account. No
/// reading, an error with no window, or a reading with no window gives one meter that says so.
pub(super) fn account_meters(
    provider: Provider,
    account: &OrcaAccount,
    reading: Option<&Value>,
    now: i64,
) -> Vec<UsageMeter> {
    let unread = || {
        UsageMeter::unread(
            provider,
            &account.name,
            account.email.clone(),
            account.active,
        )
    };
    let missing = |code: ReasonCode| {
        let mut meter = unread();
        meter.state = "missing".into();
        meter.set_reason(code, None);
        meter
    };

    let Some(reading) = reading else {
        return vec![missing(ReasonCode::NoCachedUsage)];
    };

    let failed = matches!(reading["status"].as_str(), Some("error" | "unavailable"));
    let error = failed.then(|| {
        crate::orca::text(&reading["error"])
            .unwrap_or_else(|| ReasonCode::OrcaRateLimitError.text().into())
    });
    let plan = plan_word(&reading["planType"]);
    let windows = windows(provider, reading, plan.as_deref());

    if windows.is_empty() {
        // Any other status is a read that has not ended yet.
        let read = reading["status"] == "ok";
        let mut meter = missing(if read {
            ReasonCode::NoQuotaWindows
        } else {
            ReasonCode::NoCachedUsage
        });
        if let Some(error) = &error {
            meter.state = "failed".into();
            meter.set_reason(ReasonCode::OrcaRateLimitError, Some(error));
        }
        meter.plan = plan;
        return vec![meter];
    }

    let at = crate::orca::read_at(reading, now);
    let credits = (provider == Provider::Codex)
        .then(|| reset_credits(&reading["rateLimitResetCredits"], now))
        .flatten();
    windows
        .into_iter()
        .map(|(window, minutes, value)| {
            let mut meter = unread();
            meter.window = Some(window);
            meter.window_minutes = Some(minutes);
            meter.plan = plan.clone();

            let read = crate::orca::window_reading(value)
                .filter(|(_, reset)| at.is_some_and(|at| resets_in_time(*reset, minutes, at)));
            if let Some(read) = read {
                crate::orca::set_reading(&mut meter, read, at, now, error.as_deref());
                meter.reset_credits = credits.clone();
            }
            meter
        })
        .collect()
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

        // Orca gives each Codex window a length, and `monthly` only when it has neither other one.
        Provider::Codex => ["session", "weekly", "monthly"]
            .into_iter()
            .filter_map(|name| {
                let value = present(name)?;

                let month = crate::profiles::is_free(plan) && name == "session";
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

/// A window cannot reset later than its own length after the reading; one that says so has a wrong
/// length or time.
fn resets_in_time(reset: Option<i64>, minutes: i64, at: i64) -> bool {
    reset.is_none_or(|reset| reset <= at + minutes * 60 + RESET_SLACK_SECONDS)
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
/// that is still available (Orca gives times in milliseconds). A credit that expired since the
/// reading is gone, and the count drops with it. None when there is no count.
fn reset_credits(value: &Value, now: i64) -> Option<ResetCredits> {
    let count = value["availableCount"].as_i64()?;
    let Some(list) = value["credits"].as_array() else {
        return Some(ResetCredits {
            available: count.max(0),
            expiry_time_seconds: None,
        });
    };

    let mut expiries: Vec<Option<i64>> = list
        .iter()
        .filter(|credit| credit["status"] == "available")
        .filter_map(|credit| match &credit["expiresAt"] {
            Value::Null => Some(None),
            at => at
                .as_i64()
                .map(|ms| ms / 1000)
                .filter(|at| (0..=crate::orca::MAX_RESET_SECONDS).contains(at))
                .map(Some),
        })
        .collect();
    let listed = expiries.len();
    expiries.retain(|at| at.is_none_or(|at| at > now));
    let expired = (listed - expiries.len()) as i64;

    expiries.sort_by_key(|at| at.unwrap_or(i64::MAX));
    Some(ResetCredits {
        available: (count - expired).max(0),
        expiry_time_seconds: Some(expiries),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::twins::meters;
    use super::*;
    use crate::orca::Snapshot;

    /// The reading time of every Orca reading below, in milliseconds; `NOW` is a minute later.
    pub(crate) const AT: i64 = 1_798_000_000_000;
    pub(crate) const NOW: i64 = AT / 1000 + 60;
    const ACTIVE_CLAUDE: &str = "c2bbbbbb-0000-4000-8000-000000000002";
    const IDLE_CODEX: &str = "x2bbbbbb-0000-4000-8000-000000000002";

    /// Orca's reply in the fixture, with these rate limits.
    pub(crate) fn reply(limits: Value) -> Value {
        let mut value: Value = serde_json::from_str(crate::orca::ACCOUNTS_FIXTURE).unwrap();
        value["result"]["rateLimits"] = limits;
        value
    }

    fn snapshot(limits: Value) -> Snapshot {
        Snapshot::from_value(reply(limits))
    }

    pub(crate) fn week(used: i64) -> Value {
        json!({"usedPercent": used, "windowMinutes": 10080, "resetsAt": AT + 86_400_000})
    }

    /// Orca's top Claude reading, read for the Orca account `id`.
    fn top(id: &str, fable: Value) -> Value {
        json!({"claude": {"status": "ok", "updatedAt": AT, "planType": "max_20x", "session": null,
            "weekly": week(19), "fableWeekly": fable,
            "usageMetadata": {"readingAccount": {"accountId": id}}}})
    }

    pub(crate) fn of<'a>(meters: &'a [UsageMeter], name: &str) -> Vec<&'a UsageMeter> {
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
        let unread = meters(Provider::Claude, &snapshot(other), NOW);
        let mine = of(&unread, "bo.example.com");
        assert_eq!(
            (
                mine.len(),
                mine[0].state.as_str(),
                mine[0].reason.as_deref()
            ),
            (1, "missing", Some("Not read yet"))
        );

        // Orca lists an idle account it is reading for the first time with a null reading.
        let first = json!({"inactiveCodexAccounts": [
            {"accountId": IDLE_CODEX, "rateLimits": null, "isFetching": true}]});
        let unread = meters(Provider::Codex, &snapshot(first), NOW);
        let state = |meters: &[UsageMeter]| of(meters, "devwork.example.com")[0].reason_code;
        assert_eq!(state(&unread), Some(ReasonCode::NoCachedUsage));

        // A read that runs for the first time can also have its own status and no windows yet.
        let running = json!({"inactiveCodexAccounts": [
            {"accountId": IDLE_CODEX, "rateLimits": {"status": "fetching", "updatedAt": 0}}]});
        let unread = meters(Provider::Codex, &snapshot(running), NOW);
        assert_eq!(state(&unread), Some(ReasonCode::NoCachedUsage));

        // Orca names an active account it could not read only as the one it tried.
        let error = json!({"claude": {"status": "error", "error": "Sign in again to use this account.",
            "session": null, "weekly": null, "updatedAt": AT,
            "usageMetadata": {"attemptedAccount": {"accountId": ACTIVE_CLAUDE}}}});
        let failed = meters(Provider::Claude, &snapshot(error), NOW);
        let mine = of(&failed, "bo.example.com");
        assert_eq!(
            (mine[0].state.as_str(), mine[0].reason.as_deref()),
            ("failed", Some("Sign in again to use this account."))
        );
    }

    #[test]
    fn a_failed_read_keeps_the_windows_orca_kept_as_stale_with_its_error() {
        let mut limits = top(ACTIVE_CLAUDE, week(7));
        limits["claude"]["status"] = json!("error");
        limits["claude"]["error"] = json!("Claude usage is rate limited.");

        let meters = meters(Provider::Claude, &snapshot(limits), NOW);
        let week = of(&meters, "bo.example.com")[0];
        assert_eq!((week.used_pct, week.state.as_str()), (Some(19), "stale"));
        assert_eq!(
            week.reason.as_deref(),
            Some("Claude usage is rate limited.")
        );
    }

    #[test]
    fn an_idle_codex_reading_gives_its_windows_age_and_the_credits_that_have_not_expired() {
        let credit =
            |seconds: i64| json!({"status": "available", "expiresAt": (NOW + seconds) * 1000});
        let reading = json!({"status": "ok", "updatedAt": AT - 600_000, "planType": "pro",
            "weekly": week(80),
            "rateLimitResetCredits": {"availableCount": 2, "credits": [credit(3600), credit(-1)]}});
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
            (credits.available, credits.expiry_time_seconds.as_deref()),
            (1, Some(&[Some(NOW + 3600)][..]))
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
}
