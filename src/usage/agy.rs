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
        let meters = self.meters.get_or_insert_with(|| {
            active(
                crate::orca::snapshot(deadline)
                    .map(|snapshot| crate::orca::agy_meters(&snapshot, now_seconds())),
            )
        });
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
            let read = crate::orca::refresh(Provider::Agy, deadline)
                .map(|snapshot| crate::orca::agy_meters(&snapshot, now_seconds()));
            if read.as_ref().is_ok_and(|read| read.iter().any(current)) {
                *meters = active(read);
            }
        }

        meters
            .iter()
            .filter(|meter| meter.label == group && current(meter))
            .max_by_key(|meter| meter.used_pct)
    }
}

/// The meters of the AGY account Orca uses next, else every account's when Orca marks none.
fn active(read: Result<Vec<UsageMeter>, String>) -> Vec<UsageMeter> {
    let meters = read.unwrap_or_default();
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

        let meter = |name: &str, active: bool| UsageMeter {
            account: Some(name.into()),
            active,
            ..crate::orca::agy_usage(Err(&String::new()), 0).remove(0)
        };
        let both = vec![meter("a", false), meter("b", true)];
        let names: Vec<_> = active(Ok(both))
            .into_iter()
            .map(|meter| meter.account)
            .collect();
        assert_eq!(names, [Some("b".into())]);
        assert_eq!(active(Ok(vec![meter("a", false)])).len(), 1);
    }
}
