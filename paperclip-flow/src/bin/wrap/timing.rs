//! A run's time limit: the command's own deadline, and the end of the publish steps after it.

use crate::commands::PUBLISH_LIMIT;
use paperclip_flow::runfile::unix_secs;
use std::{
    io,
    time::{Duration, Instant},
};

pub(super) struct Timing {
    pub(super) deadline_unix_secs: u64,
    pub(super) deadline: Instant,
}

impl Timing {
    pub(super) fn new(limit: u64) -> io::Result<Self> {
        let too_large = || io::Error::other("time limit is too large");
        let start_unix_secs = unix_secs();
        // The run settles after the publish steps, which have their own limit after the command's.
        let deadline_unix_secs = start_unix_secs
            .checked_add(limit)
            .and_then(|secs| secs.checked_add(PUBLISH_LIMIT.as_secs()))
            .ok_or_else(too_large)?;
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(limit))
            .ok_or_else(too_large)?;
        Ok(Self {
            deadline_unix_secs,
            deadline,
        })
    }
}
