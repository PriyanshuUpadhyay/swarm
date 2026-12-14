//! Automatic recovery requires a complete, bounded snapshot, not a display preview.
use super::*;

pub(in crate::serve) async fn recovery_rows(
    log: &Log,
    remaining: &mut u64,
) -> Result<(Vec<Row>, String), ApiError> {
    let before = tokio::fs::metadata(&log.path)
        .await
        .map_err(|_| conflict("Cannot read the current transcript"))?;
    let len = before.len();
    *remaining = remaining
        .checked_sub(len)
        .ok_or_else(|| conflict("History exceeds 16 MiB; resume manually with the full log"))?;

    let source = log.clone();
    let digest = blocking(move || {
        use std::io::Read;
        let (file, _) = open_transcript(&source)?;
        let mut bytes = Vec::new();
        file.take(len + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| conflict("Cannot read the current transcript"))?;

        if bytes.len() as u64 != len || (!bytes.is_empty() && !bytes.ends_with(b"\n")) {
            return Err(conflict(
                "The transcript is incomplete or changing. Check it before resuming.",
            ));
        }
        Ok(crate::cli::failure_digest(&bytes))
    })
    .await??;

    let state = read_row_window(log, 0, len, false).await?;
    let after = tokio::fs::metadata(&log.path)
        .await
        .map_err(|_| conflict("Cannot verify the current transcript"))?;
    if after.len() != len || before.modified().ok() != after.modified().ok() {
        return Err(conflict("The transcript changed during recovery"));
    }
    let rows = state.recovery_rows().map_err(conflict)?;
    Ok((rows, digest))
}
