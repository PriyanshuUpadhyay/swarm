// AGY usage reads, cache handling, and quota-group window parsing.
use super::*;

const AGY_CACHE_HOME: &str = "agy";
const GEMINI: &str = "Gemini";
const CLAUDE_GPT: &str = "Claude & GPT";

/// A profile probe shares one AGY login and at most one refresh across all runners.
#[derive(Default)]
pub struct AgyQuota {
    meters: Option<Vec<UsageMeter>>,
    refreshed: bool,
}

impl AgyQuota {
    const FIVE_HOURS: i64 = 5 * 60;
    const WEEK: i64 = 7 * 24 * 60;

    pub fn period(meter: &UsageMeter) -> &'static str {
        match meter.window_minutes {
            Some(Self::FIVE_HOURS) => " 5h",
            Some(Self::WEEK) => " weekly",
            _ => "",
        }
    }

    pub fn group(model: &str) -> Option<&'static str> {
        match model.split('-').next()? {
            "gemini" => Some(GEMINI),
            "claude" | "gpt" => Some(CLAUDE_GPT),
            _ => None,
        }
    }

    pub fn limiting_window(&mut self, model: &str, deadline: Instant) -> Option<&UsageMeter> {
        let group = Self::group(model)?;
        let meters = self.meters.get_or_insert_with(|| read_agy(now_seconds()));
        let current = |meter: &UsageMeter| {
            meter.state == "fresh"
                && meter
                    .reset_time_seconds
                    .is_none_or(|reset| reset > now_seconds())
        };

        let mut windows = meters
            .iter()
            .filter(|meter| meter.label == group)
            .peekable();
        if !self.refreshed
            && Instant::now() < deadline
            && (windows.peek().is_none() || windows.any(|meter| !current(meter)))
        {
            self.refreshed = true;
            if let Ok(usage) = refresh(deadline, true)
                && usage.meters.iter().any(|meter| meter.state == "fresh")
            {
                *meters = usage.meters;
            }
        }

        meters
            .iter()
            .filter(|meter| meter.label == group && current(meter))
            .max_by_key(|meter| meter.used_pct)
    }
}

fn agy_installed() -> bool {
    std::env::var_os("SWARM_AGY_CMD").is_some_and(|cmd| !cmd.is_empty())
        || crate::paths::on_path("agy")
}

pub(super) fn read_agy(now: i64) -> Vec<UsageMeter> {
    let stored = match cache::cache_path(Provider::Agy) {
        Err(_) => Err("refused cache"),
        Ok(path) => match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Cache>(&bytes)
                .map(Some)
                .map_err(|_| "invalid cache"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("unavailable cache"),
        },
    };
    match stored {
        Err(_) => vec![status_meter(
            Provider::Agy,
            None,
            "failed",
            ReasonCode::ReadFailed,
            Some("Usage cache is unavailable"),
        )],
        Ok(Some(cache)) => {
            let meters: Vec<_> = cache
                .accounts
                .iter()
                .filter(|entry| entry.home == AGY_CACHE_HOME)
                .flat_map(|entry| entry.meters.iter())
                .map(|meter| {
                    let mut meter = meter.clone();
                    meter.provider = Provider::Agy.into();
                    meter.account = None;
                    normalize_meter(&meter, now)
                })
                .collect();
            if meters.is_empty() {
                agy_empty_meter()
            } else {
                meters
            }
        }
        Ok(None) => agy_empty_meter(),
    }
}

fn agy_empty_meter() -> Vec<UsageMeter> {
    if agy_installed() {
        vec![status_meter(
            Provider::Agy,
            None,
            "missing",
            ReasonCode::NoCachedUsage,
            None,
        )]
    } else {
        vec![status_meter(
            Provider::Agy,
            None,
            "no_source",
            ReasonCode::NoSource,
            Some("No Swarm usage source"),
        )]
    }
}

/// AGY usage is Orca's own reading (`orca account list`, ADR 0190); swarm keeps no AGY cache for it.
pub fn refresh_agy(deadline: Instant) -> Result<Usage, String> {
    let snapshot = crate::orca::snapshot(deadline);
    Ok(Usage {
        meters: crate::orca::agy_usage(snapshot.as_ref(), now_seconds()),
    })
}

fn refresh(deadline: Instant, probing: bool) -> Result<Usage, String> {
    let path = cache::cache_path(Provider::Agy)?;
    let previous = read_agy(now_seconds());
    let meters = match fresh_agy(deadline) {
        Ok(mut meters) => {
            // A partial reply must not erase a still-current weekly limit from the cache.
            for old in previous {
                if old.state != "fresh"
                    || old.used_pct.is_none()
                    || old
                        .reset_time_seconds
                        .is_some_and(|reset| reset <= now_seconds())
                {
                    continue;
                }

                let matches = |m: &UsageMeter| m.label == old.label && m.window == old.window;
                if !meters
                    .iter()
                    .any(|m| matches(m) && m.state == "fresh" && m.used_pct.is_some())
                {
                    meters.retain(|m| !matches(m));
                    meters.push(old);
                }
            }
            meters
        }

        // A failed selection probe must not mark other, still-current windows stale.
        Err(err) if probing => return Err(err),
        Err(_) => {
            let retained: Vec<_> = if previous.iter().any(|meter| meter.used_pct.is_some()) {
                previous
                    .into_iter()
                    .filter(|meter| matches!(meter.state.as_str(), "fresh" | "stale" | "failed"))
                    .map(|mut meter| {
                        if meter.state != "failed" {
                            meter.state = "stale".into();
                            meter.set_reason(ReasonCode::RefreshFailed, None);
                        }
                        meter
                    })
                    .collect()
            } else {
                Vec::new()
            };
            if retained.is_empty() {
                vec![status_meter(
                    Provider::Agy,
                    None,
                    "failed",
                    ReasonCode::ReadFailed,
                    Some("AGY usage read failed"),
                )]
            } else {
                retained
            }
        }
    };

    let cache = Cache {
        accounts: vec![CachedAccount {
            home: AGY_CACHE_HOME.into(),
            identity: None,
            meters: meters.clone(),
        }],
    };
    cache::write_cache(&path, &cache)?;
    Ok(Usage { meters })
}

fn fresh_agy(deadline: Instant) -> Result<Vec<UsageMeter>, String> {
    let executable = std::env::var("SWARM_AGY_CMD").unwrap_or_else(|_| "agy".into());
    let payload = read_json(
        &executable,
        &["usage", "--json"],
        &BTreeMap::new(),
        deadline,
    )
    .map_err(|_| "AGY usage read failed")?;
    agy_windows(&payload, now_seconds())
}

/// The HUD's name for an AGY quota group.
pub(crate) fn group_label(name: &str) -> String {
    if name.eq_ignore_ascii_case("Gemini Models") {
        GEMINI.into()
    } else if name.eq_ignore_ascii_case("Claude and GPT models") {
        CLAUDE_GPT.into()
    } else {
        name.into()
    }
}

/// Maps `agy usage --json` quota groups and buckets into `swarm.usage.v1` meters:
/// - `remaining_fraction` (`0.0..=1.0` remaining) -> `used_pct` (`0..=100` used, rounded).
/// - `reset_time` of Unix epoch `0` (`1970-01-01T00:00:00Z`, Go's zero time for an untouched
///   bucket) -> `reset_time_seconds: None`.
/// - `window` `"5h"` -> `300` minutes; `"weekly"` / `"7d"` -> `10080` minutes.
fn agy_windows(payload: &Value, now: i64) -> Result<Vec<UsageMeter>, String> {
    if payload["status"].as_str() != Some("SUCCESS") {
        return Err("AGY usage response failed".into());
    }
    let groups = payload
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or("AGY usage response has no groups")?;
    let mut meters = Vec::new();
    for group in groups {
        let Some(name) = group["name"]
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            continue;
        };
        let label = group_label(name);
        let Some(buckets) = group["buckets"].as_array() else {
            continue;
        };
        for bucket in buckets {
            let window = bucket["id"]
                .as_str()
                .or_else(|| bucket["window"].as_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string);
            let window_minutes = match bucket["window"].as_str() {
                Some("5h") => Some(AgyQuota::FIVE_HOURS),
                Some("weekly" | "7d") => Some(AgyQuota::WEEK),
                _ => None,
            };
            let used_pct = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|fraction| fraction.is_finite() && (0.0..=1.0).contains(fraction))
                .map(|fraction| ((1.0 - fraction) * 100.0).round() as i64);
            let reset_time = match bucket.get("reset_time") {
                None | Some(Value::Null) => Some(None),
                Some(value) => claude::claude_reset_seconds(value)
                    .map(|seconds| (seconds > 0).then_some(seconds)),
            };
            let mut meter = status_meter(
                Provider::Agy,
                None,
                "failed",
                ReasonCode::ReadFailed,
                Some("AGY usage window is invalid"),
            );
            meter.label = label.clone();
            meter.window = window;
            meter.window_minutes = window_minutes;
            if let (Some(used_pct), Some(reset_time)) = (used_pct, reset_time) {
                meter.used_pct = Some(used_pct.clamp(0, 100));
                meter.reset_time_seconds = reset_time;
                meter.as_of_seconds = Some(now);
                meter.state = "fresh".into();
                meter.clear_reason();
            }
            meters.push(meter);
        }
    }
    if meters.is_empty() {
        return Err("AGY usage response has no usage window".into());
    }
    Ok(meters)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agy_windows_map_groups_epoch_zero_and_fail_closed_on_bad_buckets() {
        let payload = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.9899, "reset_time": "2026-12-15T08:34:49Z"},
                                {"id": "gemini-5h", "window": "5h", "remaining_fraction": 0.9597, "reset_time": "2026-12-08T13:34:49Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "1970-01-01T00:00:00Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.5, "reset_time": "1970-01-01T00:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        });
        let meters = agy_windows(&payload, 1000).unwrap();
        assert_eq!(meters.len(), 4);
        assert_eq!(
            (
                meters[0].label.as_str(),
                meters[0].account.as_deref(),
                meters[0].window.as_deref(),
                meters[0].window_minutes,
                meters[0].used_pct,
                meters[0].reset_time_seconds,
                meters[0].source.as_deref(),
                meters[0].state.as_str(),
            ),
            (
                "Gemini",
                None,
                Some("gemini-weekly"),
                Some(10080),
                Some(1),
                Some(1_797_323_689),
                Some("agy_cli"),
                "fresh",
            )
        );
        assert_eq!(
            (
                meters[1].window.as_deref(),
                meters[1].window_minutes,
                meters[1].used_pct
            ),
            (Some("gemini-5h"), Some(300), Some(4))
        );
        // Untouched bucket with Go epoch-0 reset_time maps to None, never 0.
        assert_eq!(
            (
                meters[2].label.as_str(),
                meters[2].used_pct,
                meters[2].reset_time_seconds,
                meters[2].state.as_str(),
            ),
            ("Claude & GPT", Some(0), None, "fresh")
        );
        // Out-of-range fraction fails closed with no reading.
        assert_eq!(
            (
                meters[3].state.as_str(),
                meters[3].used_pct,
                meters[3].reason_code,
            ),
            ("failed", None, Some(ReasonCode::ReadFailed))
        );
        assert!(agy_windows(&json!({"status": "ERROR"}), 1000).is_err());
        assert!(
            agy_windows(
                &json!({"status": "SUCCESS", "command": {"data": {"groups": []}}}),
                1000
            )
            .is_err()
        );
    }
}
