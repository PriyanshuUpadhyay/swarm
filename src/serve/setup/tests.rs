//! Tests for server setup.

use super::*;

#[test]
fn one_notices_fix_runs_at_a_time() {
    let first = NoticesFix::start().unwrap();
    assert!(NoticesFix::start().is_err());
    drop(first);
    assert!(NoticesFix::start().is_ok());
}
