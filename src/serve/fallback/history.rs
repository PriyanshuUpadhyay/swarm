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

        let text =
            std::str::from_utf8(&bytes).map_err(|_| conflict("Unreadable transcript encoding"))?;
        if background::unfinished_work(source.format, text) {
            return Err(conflict(
                "Background work is unfinished or failed. Verify its effects before resuming.",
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

#[tokio::test]
async fn a_background_launch_is_not_a_completed_action() {
    let fixture = crate::serve::test_support::Fixture::new();
    let cases = [
        (
            Provider::Claude,
            vec![
                json!({"type":"user","toolUseResult":{"backgroundTaskId":"b1"},
            "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"running"}]}}),
            ],
        ),
        (
            Provider::Codex,
            vec![
                json!({"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c","arguments":"{}"}}),
                json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c","output":"Process running with session ID 17\nOutput:\n"}}),
            ],
        ),
        (
            Provider::Pi,
            vec![
                json!({"type":"message","message":{"role":"toolResult","toolName":"process",
            "details":{"action":"start","process":{"id":"p","status":"running"}}}}),
            ],
        ),
    ];

    for (format, lines) in cases {
        let log = Log {
            format,
            path: fixture.log.clone(),
        };
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        std::fs::write(&log.path, text).unwrap();
        let mut remaining = crate::cli::HANDOFF_HISTORY_BYTES;
        let err = recovery_rows(&log, &mut remaining).await.unwrap_err();
        assert!(
            err.text().contains("Background work"),
            "{format:?}: {}",
            err.text()
        );
    }
}
