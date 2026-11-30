//! Stage 0 flow primitives.
//!
//! - `group`: process identity, bounded waits and verified shutdown.
//! - `lock::exclusive`: exclusive file lock held until the returned file is dropped.
//! - `paperclip::Client`: loopback JSON requests, issue lookup, settlement and requeue.
//! - `runfile::RunFile`: atomic run records; `unix_secs` supplies wall-clock timestamps.
//! - `needs::{append, list}`: locked needs-you state.

pub mod group;
pub mod lock;
pub mod needs;
pub mod paperclip;
pub mod runfile;
