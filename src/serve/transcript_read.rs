//! In-process reads of physical transcript lines.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Instant;
use view::source::{NativeFormat, SnapshotError, Work};

pub(super) const TRANSCRIPT_BUDGET: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(super) struct ReadDeadline(pub(super) Instant);

impl Work for ReadDeadline {
    fn check(&mut self) -> Result<(), SnapshotError> {
        if Instant::now() >= self.0 {
            return Err(SnapshotError::Deadline);
        }
        Ok(())
    }
}

pub(super) async fn transcript_read<T: Send + 'static>(
    mut deadline: ReadDeadline,
    job: impl FnOnce(&mut ReadDeadline) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let timeout = || error(StatusCode::GATEWAY_TIMEOUT, "transcript read timed out");
    tokio::time::timeout(
        deadline.0.saturating_duration_since(Instant::now()),
        tokio::task::spawn_blocking(move || {
            deadline.check().map_err(|_| timeout())?;
            let result = job(&mut deadline);
            deadline.check().map_err(|_| timeout())?;
            result
        }),
    )
    .await
    .map_err(|_| timeout())?
    .map_err(|_| invalid_transcript())?
}

pub(super) fn invalid_transcript() -> ApiError {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "invalid transcript output",
    )
}

pub(super) fn open_transcript(log: &Log) -> Result<(File, NativeFormat), ApiError> {
    let unavailable = || {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "transcript tool unavailable",
        )
    };
    let format = NativeFormat::from_name(log.format.id()).ok_or_else(unavailable)?;
    if !log.path.is_absolute() || !log.path.is_file() {
        return Err(unavailable());
    }
    // A regular file ignores O_NONBLOCK. A FIFO that replaced it must not stall open.
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&log.path)
        .map_err(|_| unavailable())?;
    if !file.metadata().map_err(|_| unavailable())?.is_file() {
        return Err(unavailable());
    }
    Ok((file, format))
}

pub(super) async fn read_row_window(
    log: &Log,
    start: u64,
    end: u64,
    seed_model: bool,
) -> Result<ReaderRows, ApiError> {
    let deadline = ReadDeadline(Instant::now() + TRANSCRIPT_BUDGET);
    let log = log.clone();
    let (lines, file, log, format) = transcript_read(deadline, move |work| {
        let (file, format) = open_transcript(&log)?;
        let lines = view::source_follow::read_window(
            &file,
            &log.path.to_string_lossy(),
            format,
            start,
            end,
            work,
        )
        .map_err(|_| invalid_transcript())?;
        let lines = lines
            .into_iter()
            .map(|line| {
                work.check().map_err(|_| invalid_transcript())?;
                let events = line.row_inputs().ok_or_else(invalid_transcript)?;
                Ok::<_, ApiError>((line.start_byte, line.end_byte, events))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok((lines, file, log, format))
    })
    .await?;
    let model = if seed_model
        && start > 0
        && lines
            .iter()
            .flat_map(|(_, _, events)| events)
            .any(|event| view::model_fact(event).is_some())
    {
        transcript_read(deadline, move |work| {
            Ok(model_before(&file, &log.path, format, start, work))
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    };
    tokio::task::spawn_blocking(move || {
        let mut state = ReaderRows::empty(start, format == NativeFormat::Codex);
        if let Some(model) = model {
            state.seed_model(model);
        }
        for (start, end, events) in lines {
            state.ingest(start, end, &events);
        }
        state
    })
    .await
    .map_err(|_| invalid_transcript())
}

/// An older model fact is optional evidence. Stop at an unread range or at the read budget.
fn model_before(
    file: &File,
    path: &Path,
    format: NativeFormat,
    boundary: u64,
    work: &mut ReadDeadline,
) -> Option<String> {
    let mut end = boundary;
    while end > 0 && work.check().is_ok() {
        let (start, read_end) = row_offsets(path, 200, Some(end)).ok()?;
        if read_end != end || start >= end || boundary - start > ROWS_FIND_LIMIT as u64 {
            return None;
        }
        let lines = view::source_follow::read_window(
            file,
            &path.to_string_lossy(),
            format,
            start,
            end,
            work,
        )
        .ok()?;
        for line in lines.iter().rev() {
            if let Some(model) = line.row_inputs()?.iter().rev().find_map(view::model_fact) {
                return Some(model.to_owned());
            }
        }
        end = start;
    }
    None
}
