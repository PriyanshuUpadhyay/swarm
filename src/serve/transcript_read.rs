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
use view::source::{NativeFormat, check_deadline};

pub(super) const TRANSCRIPT_BUDGET: Duration = Duration::from_secs(10);

pub(super) async fn transcript_read<T: Send + 'static>(
    deadline: Instant,
    job: impl FnOnce(Instant) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let timeout = || error(StatusCode::GATEWAY_TIMEOUT, "transcript read timed out");
    tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        tokio::task::spawn_blocking(move || {
            check_deadline(Some(deadline)).map_err(|_| timeout())?;
            let result = job(deadline);
            check_deadline(Some(deadline)).map_err(|_| timeout())?;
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
    let deadline = Instant::now() + TRANSCRIPT_BUDGET;
    let log = log.clone();
    let (lines, file, log, format) = transcript_read(deadline, move |deadline| {
        let (file, format) = open_transcript(&log)?;
        let lines = view::source_follow::read_window(
            &file,
            &log.path.to_string_lossy(),
            format,
            start,
            end,
            Some(deadline),
        )
        .map_err(|_| invalid_transcript())?;
        Ok((lines, file, log, format))
    })
    .await?;
    let model = if seed_model
        && start > 0
        && lines
            .iter()
            .flat_map(|line| &line.events)
            .any(|event| view::model_fact(event).is_some())
    {
        transcript_read(deadline, move |deadline| {
            Ok(model_before(&file, &log.path, format, start, deadline))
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
        for line in lines {
            state.ingest(line.start_byte, line.end_byte, &line.events);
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
    deadline: Instant,
) -> Option<String> {
    let mut end = boundary;
    while end > 0 && Instant::now() < deadline {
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
            Some(deadline),
        )
        .ok()?;
        for line in lines.iter().rev() {
            if let Some(model) = line.events.iter().rev().find_map(view::model_fact) {
                return Some(model.to_owned());
            }
        }
        end = start;
    }
    None
}
