use super::*;

#[test]
fn slack_backoff_caps_at_five_minutes() {
    let limit = (0..u64::BITS).fold(BASE_BACKOFF_MS, |backoff, _| next_backoff(backoff));
    assert_eq!(Duration::from_millis(limit), Duration::from_secs(5 * 60));
}
