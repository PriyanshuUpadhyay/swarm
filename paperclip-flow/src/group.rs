use std::{io, time::Instant};

pub fn process_start(_pid: i32) -> io::Result<Option<u64>> {
    Err(io::Error::other("not implemented"))
}

pub fn stop(_pgid: i32, _leader_start: u64) -> io::Result<()> {
    Err(io::Error::other("not implemented"))
}

pub fn wait(_pid: i32, _deadline: Instant) -> io::Result<Option<std::process::ExitStatus>> {
    Err(io::Error::other("not implemented"))
}
