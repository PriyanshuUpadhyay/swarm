//! Read a quota warning from the current CLI pane.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::providers::Provider;

#[derive(Clone, Debug, serde::Serialize)]
pub struct UsageLimit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_label: Option<String>,
}

pub fn usage_limit(provider: Provider, rows: &str) -> Option<UsageLimit> {
    match provider {
        Provider::Claude => {
            let lines: Vec<_> = rows.trim_end().lines().rev().take(super::ROWS).collect();
            if super::classify::claude_working_status(&lines) {
                return None;
            }

            let top = lines.windows(2).position(|pair| {
                pair[0].trim_start().starts_with('❯') && pair[1].trim_start().starts_with('─')
            })? + 1;

            // Claude 2.1.19 can put this one command error between the limit and the input box.
            let mut history = lines[top + 1..].iter().map(|line| line.trim());
            let mut warning = history.find(|line| !line.is_empty())?;
            if warning == "❯ Unknown skill: rate-limit-options" {
                warning = history.find(|line| !line.is_empty())?;
            }
            let reset = warning
                .trim()
                .strip_prefix('⎿')?
                .trim_start()
                .strip_prefix("You've hit your limit · resets ")?;
            Some(UsageLimit {
                reset_label: claude_label(reset),
            })
        }

        Provider::Codex => codex_limit(rows),
        Provider::Agy | Provider::Pi => None,
    }
}

fn claude_label(reset: &str) -> Option<String> {
    let Some((clock, zone)) = reset.split_once(" (") else {
        return clock_label(reset);
    };
    let zone = zone.strip_suffix(')')?;
    if zone.is_empty()
        || zone.len() > 64
        || !zone
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_+-".contains(&b))
    {
        return None;
    }
    Some(format!("{} ({zone})", clock_label(clock)?))
}

fn clock_label(clock: &str) -> Option<String> {
    let (clock, period) = clock.split_at_checked(clock.len().checked_sub(2)?)?;
    let pm = match period {
        "am" | "AM" => false,
        "pm" | "PM" => true,
        _ => return None,
    };

    let clock = clock.trim_end();
    let (hours, minutes) = clock.split_once(':').unwrap_or((clock, "00"));
    if !(1..=2).contains(&hours.len())
        || minutes.len() != 2
        || !hours
            .bytes()
            .chain(minutes.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }

    let (hours, minutes): (u8, u8) = (hours.parse().ok()?, minutes.parse().ok()?);
    ((1..=12).contains(&hours) && minutes < 60)
        .then(|| format!("{:02}:{minutes:02}", hours % 12 + if pm { 12 } else { 0 }))
}

fn codex_limit(rows: &str) -> Option<UsageLimit> {
    // Keep the existing current-failure boundary. Codex pre-wraps the plain error cell
    // for scrollback with no new prefix on the continuation rows.
    super::failure_detail(Provider::Codex, rows)?;

    let lines: Vec<_> = rows.trim_end().lines().rev().take(super::ROWS).collect();
    let composer = lines
        .iter()
        .position(|line| line.trim_start().starts_with('›'))?;
    let error = lines
        .iter()
        .position(|line| line.trim_start().starts_with("■ "))?;
    let first = lines[error].trim().strip_prefix("■ ")?;

    let mut detail = first.to_string();
    for line in lines.get(composer + 1..error)?.iter().rev() {
        if line.trim().is_empty() {
            break;
        }
        detail.push(' ');
        detail.push_str(line.trim());
    }

    let suffix = detail.strip_prefix("You’ve hit your usage limit")?;
    let ending = if let Some(rest) = suffix.strip_prefix(" for ") {
        let (name, ending) = rest.split_once(". Switch to another model now,")?;
        if name.trim().is_empty() {
            return None;
        }
        ending
    } else {
        suffix.strip_prefix('.')?
    };

    let reset_label = if ending == " Try again later." || ending.ends_with(" or try again later.") {
        None
    } else {
        let reset = ending
            .rsplit_once(" or try again at ")
            .map(|(_, reset)| reset)
            .or_else(|| ending.strip_prefix(" Try again at "))?
            .strip_suffix('.')?;
        codex_label(reset)
    };
    Some(UsageLimit { reset_label })
}

fn codex_label(reset: &str) -> Option<String> {
    if let Some(clock) = clock_label(reset) {
        return Some(clock);
    }

    let (date, clock) = reset.rsplit_once(' ')?;
    let (date, time) = date.rsplit_once(' ')?;
    let clock = clock_label(&format!("{time} {clock}"))?;

    let [month, day, year] = date.split(' ').collect::<Vec<_>>().try_into().ok()?;
    let day = day.strip_suffix(',')?;
    let day_number = day
        .strip_suffix("st")
        .or_else(|| day.strip_suffix("nd"))
        .or_else(|| day.strip_suffix("rd"))
        .or_else(|| day.strip_suffix("th"))?
        .parse::<u8>()
        .ok()?;

    ([
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .contains(&month)
        && (1..=31).contains(&day_number)
        && year.len() == 4
        && year.bytes().all(|b| b.is_ascii_digit()))
    .then(|| format!("{date} {clock}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_current_quota_warning() {
        let claude = include_str!("../../tests/fixtures/screens/claude-usage-limit.txt");
        let quoted = claude.replace("Run the tests", "What does Esc to interrupt mean?");
        let retry = format!("{quoted}\n  Esc to interrupt");
        assert!(usage_limit(Provider::Claude, &retry).is_none());

        let wrapped = include_str!("../../tests/fixtures/screens/codex-usage-limit.txt");
        let plain =
            "■ You’ve hit your usage limit. Try again at 4:00 PM.\n\n› Ask Codex to do anything";
        let no_reset = "■ You’ve hit your usage limit for example model. Switch to another model now, or try again later.\n\n› Ask Codex to do anything";

        for (provider, screen, reset) in [
            (Provider::Claude, claude, Some("18:00 (Asia/Bangkok)")),
            (Provider::Claude, &quoted, Some("18:00 (Asia/Bangkok)")),
            (Provider::Codex, plain, Some("16:00")),
            (Provider::Codex, wrapped, Some("16:00")),
            (Provider::Codex, no_reset, None),
        ] {
            assert_eq!(
                usage_limit(provider, screen)
                    .as_ref()
                    .map(|limit| limit.reset_label.as_deref()),
                Some(reset),
                "{provider}"
            );
        }

        let newer_turn = claude.replace(
            "❯ Unknown skill: rate-limit-options",
            "❯ Show another report",
        );
        assert!(usage_limit(Provider::Claude, &newer_turn).is_none());
        let generic = include_str!("../../tests/fixtures/screens/codex-failed.txt");
        assert!(usage_limit(Provider::Codex, generic).is_none());
    }
}
