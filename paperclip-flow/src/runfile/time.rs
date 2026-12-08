//! The clock and Paperclip's time stamps as Unix seconds.

use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// The Unix time of an RFC 3339 time such as Paperclip's `2026-12-08T10:00:00.000Z`, also with a
/// `+05:30` offset; `None` for any other text or a date that does not exist.
pub(crate) fn iso_unix_secs(text: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| {
        let part = text.get(range)?;
        part.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| part.parse::<i64>().ok())?
    };
    let bytes = text.as_bytes();
    let marks = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if bytes.len() < 20 || marks.iter().any(|&(at, mark)| bytes[at] != mark) {
        return None;
    }

    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);

    const MONTH_DAYS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month =
        MONTH_DAYS.get(usize::try_from(month - 1).ok()?)? + i64::from(month == 2 && leap);
    if !(1..=days_in_month).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    // An optional fraction of at least one digit, then `Z` or an offset `+HH:MM` that is added
    // to UTC.
    let rest = &text[19..];
    let rest = match rest.strip_prefix('.') {
        Some(fraction) => {
            let after = fraction.trim_start_matches(|c: char| c.is_ascii_digit());
            (after.len() < fraction.len()).then_some(after)?
        }
        None => rest,
    };

    let offset = match rest {
        "Z" => 0,
        _ if rest.len() == 6 && rest.as_bytes()[3] == b':' => {
            let start = text.len() - 6;
            let (hours, minutes) = (number(start + 1..start + 3)?, number(start + 4..start + 6)?);

            let sign = match rest.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };

            if hours > 23 || minutes > 59 {
                return None;
            }
            sign * (hours * 3600 + minutes * 60)
        }
        _ => return None,
    };

    // Days from the civil date (H. Hinnant's days_from_civil).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second - offset).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_time_reads_as_unix_seconds() {
        let read = super::iso_unix_secs;
        assert_eq!(read("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(read("2026-12-08T10:00:05Z"), Some(1_796_724_005));
        assert_eq!(read("2026-12-08T15:30:05.123+05:30"), Some(1_796_724_005));
        assert_eq!(read("2028-02-29T00:00:00Z"), Some(1_835_395_200));
        for text in [
            "2026-12-08 10:00:05Z",
            "2026-12-08T-1:00:00Z",
            "2026-02-30T10:00:00Z",
            "2026-12-08T10:00:00+24:00",
            "2026-12-08T10:00:00+23:60",
            "2026-12-08T10:00:00.Z",
        ] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
