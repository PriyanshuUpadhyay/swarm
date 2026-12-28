use crate::profiles::{AccountList, ReasonCode, ResetCredits, Usage, UsageMeter};
use crate::providers::Provider;
use serde_json::{Value, json};
use std::time::Instant;

pub const MAX_AGE_SECONDS: i64 = 300;
/// The version of the printed usage format (`docs/usage-format.md`).
pub const USAGE_SCHEMA: &str = "swarm.usage.v1";

mod agy;
mod openusage;
mod orca_reads;
mod twins;

pub use agy::AgyQuota;
pub(crate) use agy::group_label as agy_group_label;
pub use openusage::openusage;

pub fn now_seconds() -> i64 {
    crate::now() as i64
}

/// Every provider's usage as Orca last read it (`orca account list --json`, ADR 0191): Claude and
/// Codex per Orca account, then AGY. Swarm calls no provider and keeps no usage cache.
pub fn read(deadline: Instant) -> Result<Usage, String> {
    let snapshot = crate::orca::snapshot(deadline)?;
    Ok(from_orca(&snapshot, None))
}

/// Asks Orca to read `provider`'s usage again, or every provider's at once, and returns that usage
/// as Orca has it after the reads. Any refresh that fails makes the whole call fail, so a broken
/// Orca socket shows; the plain `read` still works then.
pub fn refresh(provider: Option<Provider>, deadline: Instant) -> Result<Usage, String> {
    let providers: Vec<_> = Provider::ALL
        .into_iter()
        .filter(|one| provider.map_or(one.has_usage(), |wanted| *one == wanted))
        .collect();

    let failed = std::thread::scope(|scope| {
        let reads: Vec<_> = providers
            .iter()
            .map(|provider| scope.spawn(move || crate::orca::refresh(*provider, deadline)))
            .collect();

        reads
            .into_iter()
            .map(|read| {
                read.join()
                    .unwrap_or_else(|_| Err("Orca usage refresh stopped".into()))
            })
            .find_map(Result::err)
    });
    if let Some(error) = failed {
        return Err(error);
    }

    // Each refresh replies with Orca's list after its own read; this one comes after all of them.
    let snapshot = crate::orca::current(deadline)?;
    Ok(from_orca(&snapshot, provider))
}

/// The meters of each of `provider`'s Orca accounts, for the account list and its pick.
pub(crate) fn orca_meters(provider: Provider, snapshot: &crate::orca::Snapshot) -> Vec<UsageMeter> {
    orca_reads::meters(provider, snapshot, now_seconds())
}

/// The meters for an automatic pick, read again through Orca first when an account's reading is
/// old or missing. A reading with no window stays so after a read, so it asks for none. None when no
/// read was needed or it failed; the pick then uses the meters it has.
pub fn refresh_if_old(
    provider: Provider,
    accounts: &AccountList,
    deadline: Instant,
) -> Option<Vec<UsageMeter>> {
    let old = |meter: &UsageMeter| {
        meter.state == "stale" || meter.reason_code == Some(ReasonCode::NoCachedUsage)
    };
    if !accounts.meters.iter().any(old) {
        return None;
    }
    let snapshot = crate::orca::refresh(provider, deadline).ok()?;
    Some(orca_meters(provider, &snapshot))
}

/// Claude, Codex and AGY usage from one Orca account list, or only `only`'s.
fn from_orca(snapshot: &crate::orca::Snapshot, only: Option<Provider>) -> Usage {
    let now = now_seconds();
    let wanted = |provider| only.is_none_or(|only| only == provider);
    let mut meters = Vec::new();
    for provider in [Provider::Codex, Provider::Claude] {
        if wanted(provider) {
            meters.extend(twins::shown_meters(provider, snapshot, now));
        }
    }
    if wanted(Provider::Agy) {
        meters.extend(crate::orca::agy_meters(snapshot, now));
    }
    Usage { meters }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openusage_export_keeps_only_known_windows_and_names_each_failed_account() {
        let meter = |provider: Provider,
                     account: Option<&str>,
                     window: &str,
                     minutes,
                     used,
                     state: &str| {
            let mut meter =
                UsageMeter::unread(provider, account.unwrap_or(provider.id()), None, false);
            meter.clear_reason();
            meter.window = Some(window.into());
            meter.window_minutes = Some(minutes);
            meter.used_pct = Some(used);
            meter.reset_time_seconds = Some(1_791_003_600);
            meter.state = state.into();
            meter.as_of_seconds = Some(1_791_000_000);

            if state == "stale" {
                meter.set_reason(ReasonCode::RefreshFailed, None);
                meter.as_of_seconds = Some(1_790_990_000);
            }
            meter
        };

        let mut weekly = meter(Provider::Claude, Some("system"), "7d", 10080, 10, "fresh");
        weekly.reset_time_seconds = Some(1_791_604_800);
        let mut fable = meter(Provider::Claude, Some("work"), "fb", 10080, 100, "stale");
        fable.reset_time_seconds = None;
        let mut codex = meter(
            Provider::Codex,
            Some("system"),
            "codex:primary",
            300,
            30,
            "fresh",
        );
        codex.as_of_seconds = Some(1_791_000_060);

        let status = |provider: Provider, account: Option<&str>, state: &str, code, text| {
            let mut meter = UsageMeter {
                window: None,
                window_minutes: None,
                used_pct: None,
                reset_time_seconds: None,
                as_of_seconds: None,
                ..meter(provider, account, "", 0, 0, state)
            };
            meter.set_reason(code, text);
            meter
        };

        let usage = Usage {
            meters: vec![
                meter(Provider::Claude, Some("system"), "5h", 300, 42, "fresh"),
                weekly,
                meter(Provider::Claude, Some("work"), "5h", 300, 20, "stale"),
                fable,
                status(
                    Provider::Claude,
                    Some("broken"),
                    "failed",
                    ReasonCode::ReadFailed,
                    Some("Claude usage read failed"),
                ),
                status(
                    Provider::Claude,
                    Some("spare"),
                    "missing",
                    ReasonCode::NoCachedUsage,
                    None,
                ),
                codex,
                meter(
                    Provider::Codex,
                    Some("system"),
                    "review:primary",
                    60,
                    80,
                    "fresh",
                ),
                status(Provider::Agy, None, "no_source", ReasonCode::NoSource, None),
            ],
        };

        let resource = |used: i64, reset: Option<&str>| {
            let mut value = json!({
                "kind": "consumption", "unit": "percent", "used": used, "limit": 100,
                "remaining": 100 - used, "utilization": used as f64 / 100.0,
            });
            if let Some(reset) = reset {
                value["resetsAt"] = reset.into();
            }
            value
        };
        let with_window = |mut value: Value, seconds: i64| {
            value["windowSeconds"] = seconds.into();
            value
        };
        let expected = json!({
            "schema": "openusage.limits.v1",
            "generatedAt": "2026-10-03T04:01:40.000Z",
            "providers": {
                "claude@system": {
                    "displayName": "Claude (system)",
                    "fetchedAt": "2026-10-03T04:00:00.000Z",
                    "expiresAt": "2026-10-03T04:05:00.000Z",
                    "stale": false,
                    "resources": {
                        "session": with_window(resource(42, Some("2026-10-03T05:00:00.000Z")), 18000),
                        "weekly": with_window(resource(10, Some("2026-10-10T04:00:00.000Z")), 604800),
                    },
                },
                "claude@work": {
                    "displayName": "Claude (work)",
                    "fetchedAt": "2026-10-03T01:13:20.000Z",
                    "expiresAt": "2026-10-03T01:18:20.000Z",
                    "stale": true,
                    "resources": {
                        "session": with_window(resource(20, Some("2026-10-03T05:00:00.000Z")), 18000),
                        "fable": with_window(resource(100, None), 604800),
                    },
                },
                "codex@system": {
                    "displayName": "Codex (system)",
                    "fetchedAt": "2026-10-03T04:01:00.000Z",
                    "expiresAt": "2026-10-03T04:06:00.000Z",
                    "stale": false,
                    "resources": {
                        "session": with_window(resource(30, Some("2026-10-03T05:00:00.000Z")), 18000),
                    },
                },
            },
            "errors": [{"providerId": "claude@broken", "message": "Claude usage read failed"}],
        });
        assert_eq!(
            serde_json::to_string(&openusage(&usage, 1_791_000_100)).unwrap(),
            serde_json::to_string(&expected).unwrap()
        );
    }
}
