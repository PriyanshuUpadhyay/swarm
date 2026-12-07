//! Physical framing and the single held-file boundary for transcript readers.

use super::source::{
    EndPolicy, LineEvents, NativeFormat, SnapshotError, SnapshotReader, SourceMeta, check_deadline,
};
use std::{fs::File, time::Instant};

mod file;
mod legacy;
mod native;
pub use legacy::ingest_log_line;
pub use native::NativeStream;

pub fn read_window(
    source: &File,
    path: &str,
    format: NativeFormat,
    start: u64,
    end: u64,
    deadline: Option<Instant>,
) -> Result<Vec<LineEvents>, SourceError> {
    if start > end
        || end > file::length(source)?
        || !file::boundary(source, start)?
        || !file::boundary(source, end)?
    {
        return Err(SourceError::InvalidRange);
    }
    let mut reader = SnapshotReader::with_open_path(
        SourceMeta {
            source_id: String::new(),
        },
        start,
        EndPolicy::CompleteLines,
        format,
        path,
    );
    file::read_chunks(source, start, end, deadline, |chunk| {
        Ok(reader.push(chunk, deadline)?)
    })?;
    Ok(reader.finish_native(deadline)?.lines)
}

#[derive(Debug)]
pub enum SourceError {
    InvalidRange,
    Io,
    InputChanged,
    Work(SnapshotError),
}

impl From<SnapshotError> for SourceError {
    fn from(error: SnapshotError) -> Self {
        Self::Work(error)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PhysicalLine<'a> {
    pub start_byte: u64,
    pub end_byte: u64,
    pub terminated: bool,
    bytes: &'a [u8],
}

impl PhysicalLine<'_> {
    pub fn content_from(&self, start_byte: u64) -> &[u8] {
        let skip = usize::try_from(start_byte - self.start_byte).unwrap_or(usize::MAX);
        let bytes = self.bytes.get(skip..).unwrap_or_default();
        let length = bytes
            .iter()
            .rposition(|byte| *byte != b'\r')
            .map_or(0, |i| i + 1);
        &bytes[..length]
    }
}

#[derive(Debug)]
pub(crate) struct PhysicalFramer {
    read_end_byte: u64,
    complete_end_byte: u64,
    pending: Vec<u8>,
}

impl PhysicalFramer {
    pub fn new(start_byte: u64) -> Self {
        Self {
            read_end_byte: start_byte,
            complete_end_byte: start_byte,
            pending: Vec::new(),
        }
    }

    pub fn read_end_byte(&self) -> u64 {
        self.read_end_byte
    }
    pub fn complete_end_byte(&self) -> u64 {
        self.complete_end_byte
    }

    pub fn push<E: From<SnapshotError>>(
        &mut self,
        bytes: &[u8],
        deadline: Option<Instant>,
        mut emit: impl FnMut(PhysicalLine<'_>) -> Result<(), E>,
    ) -> Result<(), E> {
        let count = u64::try_from(bytes.len()).map_err(|_| SnapshotError::OffsetOverflow)?;
        let read_end = self
            .read_end_byte
            .checked_add(count)
            .ok_or(SnapshotError::OffsetOverflow)?;
        let mut rest = bytes;
        while let Some(index) = rest.iter().position(|byte| *byte == b'\n') {
            check_deadline(deadline)?;
            self.pending.extend_from_slice(&rest[..index]);
            let count =
                u64::try_from(self.pending.len()).map_err(|_| SnapshotError::OffsetOverflow)?;
            let end = self
                .complete_end_byte
                .checked_add(count)
                .and_then(|end| end.checked_add(1))
                .ok_or(SnapshotError::OffsetOverflow)?;
            emit(PhysicalLine {
                start_byte: self.complete_end_byte,
                end_byte: end,
                terminated: true,
                bytes: &self.pending,
            })?;
            self.pending.clear();
            self.complete_end_byte = end;
            rest = &rest[index + 1..];
        }
        self.pending.extend_from_slice(rest);
        self.read_end_byte = read_end;
        Ok(())
    }

    pub fn eof(
        &self,
        deadline: Option<Instant>,
        emit: impl FnOnce(PhysicalLine<'_>) -> Result<(), SnapshotError>,
    ) -> Result<(), SnapshotError> {
        if !self.pending.is_empty() {
            check_deadline(deadline)?;
            emit(PhysicalLine {
                start_byte: self.complete_end_byte,
                end_byte: self.read_end_byte,
                terminated: false,
                bytes: &self.pending,
            })?;
        }
        Ok(())
    }
}
