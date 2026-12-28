// AGY usage: Orca's own reading of its AGY accounts (ADR 0191), and the quota groups a model draws
// from. Swarm runs no `agy` command for usage and keeps no AGY cache.
use super::*;

const GEMINI: &str = "Gemini";
const CLAUDE_GPT: &str = "Claude & GPT";

/// A profile probe reads Orca's AGY usage once and refreshes it through Orca at most once.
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

    /// The fullest current window of `model`'s quota group on the AGY account Orca uses next.
    /// With no current reading of that group, Orca reads the account again once.
    pub fn limiting_window(&mut self, model: &str, deadline: Instant) -> Option<&UsageMeter> {
        let group = Self::group(model)?;
        let meters = self
            .meters
            .get_or_insert_with(|| active(meters_of(crate::orca::snapshot(deadline))));

        let mut windows = meters
            .iter()
            .filter(|meter| meter.label == group)
            .peekable();
        if !self.refreshed
            && Instant::now() < deadline
            && (windows.peek().is_none() || windows.any(|meter| !current(meter)))
        {
            self.refreshed = true;
            let read = refresh_for_pick(
                Provider::Agy,
                || {
                    let snapshot = crate::orca::refresh(Provider::Agy, deadline).ok()?;
                    Some(active(crate::orca::agy_meters(&snapshot, now_seconds())))
                },
                |meters| {
                    !meters
                        .iter()
                        .any(|meter| meter.label == group && current(meter))
                },
            );
            take_current(meters, read.unwrap_or_default());
        }

        meters
            .iter()
            .filter(|meter| meter.label == group && current(meter))
            .max_by_key(|meter| meter.used_pct)
    }
}

fn meters_of(snapshot: Result<crate::orca::Snapshot, String>) -> Vec<UsageMeter> {
    snapshot.map_or_else(
        |_| Vec::new(),
        |snapshot| crate::orca::agy_meters(&snapshot, now_seconds()),
    )
}

/// A fresh reading of a window that has not reset since.
fn current(meter: &UsageMeter) -> bool {
    meter.state == "fresh"
        && meter
            .reset_time_seconds
            .is_none_or(|reset| reset > now_seconds())
}

/// Replaces `meters` with the active account's in `read` when one of those is current, so a failed
/// refresh of that account keeps the limits it already has.
fn take_current(meters: &mut Vec<UsageMeter>, read: Vec<UsageMeter>) {
    let read = active(read);
    if read.iter().any(current) {
        *meters = read;
    }
}

/// The meters of the AGY account Orca uses next, else every account's when Orca marks none.
fn active(meters: Vec<UsageMeter>) -> Vec<UsageMeter> {
    if meters.iter().any(|meter| meter.active) {
        meters.into_iter().filter(|meter| meter.active).collect()
    } else {
        meters
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_draws_from_its_quota_group_and_only_the_active_account_counts() {
        assert_eq!(AgyQuota::group("gemini-3-pro"), Some(GEMINI));
        assert_eq!(AgyQuota::group("claude-sonnet"), Some(CLAUDE_GPT));
        assert_eq!(AgyQuota::group("other"), None);

        let meter = |name: &str, active| UsageMeter::unread(Provider::Agy, name, None, active);
        let names: Vec<_> = active(vec![meter("idle", false), meter("next", true)])
            .into_iter()
            .map(|meter| meter.label)
            .collect();
        assert_eq!(names, ["next"]);
        assert_eq!(active(vec![meter("idle", false)]).len(), 1);
    }

    #[test]
    fn a_failed_refresh_of_the_active_account_keeps_its_limit_whatever_an_idle_one_reads() {
        let meter = |name: &str, active, used, state: &str| UsageMeter {
            used_pct: Some(used),
            state: state.into(),
            ..UsageMeter::unread(Provider::Agy, name, None, active)
        };
        let mut meters = vec![meter("next", true, 100, "fresh")];

        take_current(
            &mut meters,
            vec![
                meter("next", true, 100, "stale"),
                meter("idle", false, 5, "fresh"),
            ],
        );
        assert_eq!((meters.len(), meters[0].state.as_str()), (1, "fresh"));
    }
}
