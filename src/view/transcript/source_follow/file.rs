//! Range reads use a held file descriptor.

use super::*;
use std::io;
use std::os::unix::fs::FileExt;

const CHUNK_BYTES: usize = 65_536;

pub(super) fn length(file: &File) -> Result<u64, SourceError> {
    file.metadata()
        .map(|meta| meta.len())
        .map_err(|_| SourceError::Io)
}

pub(super) fn read_chunks(
    file: &File,
    start: u64,
    end: u64,
    deadline: Option<Instant>,
    mut consume: impl FnMut(&[u8]) -> Result<(), SourceError>,
) -> Result<(), SourceError> {
    let mut remaining = end.saturating_sub(start);
    let mut offset = start;
    let mut chunk = [0; CHUNK_BYTES];
    while remaining != 0 {
        // A log without a newline must still stop reading at the file budget.
        check_deadline(deadline)?;
        let count = usize::try_from(remaining.min(chunk.len() as u64))
            .map_err(|_| SnapshotError::OffsetOverflow)?;
        file.read_exact_at(&mut chunk[..count], offset)
            .map_err(read_error)?;
        consume(&chunk[..count])?;
        remaining -= count as u64;
        offset = offset
            .checked_add(count as u64)
            .ok_or(SnapshotError::OffsetOverflow)?;
    }
    Ok(())
}

fn read_error(error: io::Error) -> SourceError {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        SourceError::InputChanged
    } else {
        SourceError::Io
    }
}

pub(super) fn boundary(file: &File, offset: u64) -> Result<bool, SourceError> {
    if offset == 0 {
        return Ok(true);
    }
    let mut byte = [0];
    file.read_exact_at(&mut byte, offset - 1)
        .map_err(read_error)?;
    Ok(byte[0] == b'\n')
}

pub(super) fn physical_start(file: &File, offset: u64) -> Result<u64, SourceError> {
    if boundary(file, offset)? {
        return Ok(offset);
    }
    let mut cursor = offset;
    let mut buffer = [0; CHUNK_BYTES];
    while cursor != 0 {
        let count = usize::try_from(cursor.min(buffer.len() as u64))
            .map_err(|_| SnapshotError::OffsetOverflow)?;
        cursor -= count as u64;
        file.read_exact_at(&mut buffer[..count], cursor)
            .map_err(read_error)?;
        if let Some(index) = buffer[..count].iter().rposition(|byte| *byte == b'\n') {
            return cursor
                .checked_add(index as u64)
                .and_then(|start| start.checked_add(1))
                .ok_or(SnapshotError::OffsetOverflow.into());
        }
    }
    Ok(0)
}
