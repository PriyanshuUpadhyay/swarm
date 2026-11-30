use std::{fs::File, io, path::Path, time::Instant};

pub fn exclusive(_path: &Path, _deadline: Option<Instant>) -> io::Result<File> {
    Err(io::Error::other("not implemented"))
}
