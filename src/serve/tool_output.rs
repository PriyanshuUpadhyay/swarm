//! Server tool output.

use super::*;
use std::time::Instant;
use view::source::{EndPolicy, SnapshotReader, SourceMeta};

#[derive(Deserialize)]
pub(super) struct ToolOutputQuery {
    pub(super) session: String,
    pub(super) agent: String,
    pub(super) row: String,
    /// Asks for the Unified and Split layout of an output that `shows_diff` marks.
    #[serde(default)]
    pub(super) diff: bool,
}
pub(super) fn output_locator(rows: &[Row], id: &str) -> Option<String> {
    for row in rows {
        if row.id == id {
            return row
                .tool
                .as_ref()
                .and_then(|tool| tool.output.as_ref())
                .map(|output| output.id.clone())
                .or_else(|| row.diff.as_ref().map(|diff| diff.id.clone()))
                .or_else(|| {
                    row.tool
                        .as_ref()
                        .and_then(|tool| tool.diffs.first())
                        .map(|diff| diff.id.clone())
                })
                .or_else(|| row.shell.as_ref().map(|shell| shell.output.id.clone()))
                .or_else(|| {
                    row.command
                        .as_ref()
                        .and_then(|command| command.output.as_ref())
                        .map(|output| output.id.clone())
                })
                .or_else(|| row.output.as_ref().map(|output| output.id.clone()));
        }
        if let Some(id) = output_locator(&row.steps, id) {
            return Some(id);
        }
    }
    None
}

pub(super) async fn tool_output(
    State(app): State<App>,
    Query(mut query): Query<ToolOutputQuery>,
) -> Result<Json<Value>, ApiError> {
    {
        let key = format!("{}:{}", query.session, query.agent);
        let hub = app.hub.lock().unwrap();
        let state = hub
            .followers
            .get(&key)
            .and_then(|follower| follower.rows.as_ref())
            .or_else(|| {
                hub.row_cache
                    .iter()
                    .find(|(cached, _)| cached == &key)
                    .map(|(_, state)| state)
            });
        if let Some(state) = state
            && let Some(locator) = state
                .chunks
                .values()
                .find_map(|chunk| output_locator(&chunk.rows, &query.row))
                .or_else(|| output_locator(&state.last_rows, &query.row))
        {
            query.row = locator;
        }
    }
    if let Some((_, source)) = query.row.rsplit_once('@') {
        let offset = source
            .strip_prefix("raw-")
            .and_then(|source| source.split('-').next())
            .and_then(|offset| offset.parse::<u64>().ok())
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
        let log = resolve_log(&app.root, &query.session, &query.agent)?;
        let path = log.path.clone();
        let end = tokio::task::spawn_blocking(move || {
            use std::io::{BufRead, Seek, SeekFrom};
            let mut file = std::fs::File::open(path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut reader = std::io::BufReader::new(file);
            let mut line = String::new();
            let mut end = offset;
            for _ in 0..ROW_RECORD_LIMIT {
                line.clear();
                let bytes = reader.read_line(&mut line)?;
                if bytes == 0 {
                    break;
                }
                end += bytes as u64;
            }
            Ok::<_, std::io::Error>(end)
        })
        .await
        .map_err(|_| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "tool locator task failed",
            )
        })?
        .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
        let mut window = read_row_window(&log, offset, end, false).await?;
        if output_locator(&window.rows(), &query.row).is_none() {
            let full_end = std::fs::metadata(&log.path)
                .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?
                .len();
            if end < full_end {
                window = read_row_window(&log, offset, full_end, false).await?;
            }
        }
        query.row = output_locator(&window.rows(), &query.row)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
    }
    let (source, component) = query
        .row
        .rsplit_once(':')
        .filter(|(_, component)| matches!(*component, "output" | "diff"))
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
    let mut pieces = source
        .strip_prefix("raw-")
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?
        .split('-');
    let offset: u64 = pieces
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
    let index: usize = pieces
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
    if pieces.next().is_some() {
        return Err(error(StatusCode::NOT_FOUND, "unknown tool output"));
    }
    let component = component.to_owned();
    let log = resolve_log(&app.root, &query.session, &query.agent)?;
    let events = transcript_read(
        ReadDeadline(Instant::now() + TRANSCRIPT_BUDGET),
        move |work| {
            use std::io::{BufRead, Seek, SeekFrom};
            let (mut file, format) = open_transcript(&log)?;
            if offset > 0 {
                file.seek(SeekFrom::Start(offset - 1))
                    .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
                let mut newline = [0];
                file.read_exact(&mut newline)
                    .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
                if newline != *b"\n" {
                    return Err(error(StatusCode::NOT_FOUND, "unknown tool output"));
                }
            }
            let mut reader = std::io::BufReader::new(file);
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
            if line.is_empty() {
                return Err(error(StatusCode::NOT_FOUND, "unknown tool output"));
            }
            let mut snapshot = SnapshotReader::with_open_path(
                SourceMeta {
                    source_id: String::new(),
                },
                offset,
                EndPolicy::SnapshotEof,
                format,
                &log.path.to_string_lossy(),
            );
            snapshot
                .push(line.as_bytes(), work)
                .map_err(|_| invalid_transcript())?;
            snapshot
                .finish_native(work)
                .map_err(|_| invalid_transcript())?
                .lines
                .first()
                .and_then(view::source::LineEvents::row_inputs)
                .ok_or_else(invalid_transcript)
        },
    )
    .await?;
    let text = tokio::task::spawn_blocking(move || {
        let event = events
            .get(index)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown tool output"))?;
        let text = match (view::string(event, "type"), component.as_str()) {
            ("tool_call_update", "output") => view::strip_terminal(view::string(event, "content")),
            ("tool_diff", "diff") => {
                swarm::view::diff_patch(
                    &serde_json::from_value::<swarm::view::Diff>(event.clone())
                        .map_err(|_| error(StatusCode::NOT_FOUND, "unknown tool output"))?,
                    true,
                )
                .0
            }
            ("system_message", "output") => match view::string(event, "kind") {
                "shell_output" => view::shell_output_text(view::string(event, "text")),
                "command_output" => view::command_output_text(view::string(event, "text")),
                _ => view::string(event, "text").to_owned(),
            },
            // A record row: an ignored, unknown or bookkeeping event.
            (_, "output") => view::record_text(event),
            _ => return Err(error(StatusCode::NOT_FOUND, "unknown tool output")),
        };
        let patch = view::patch_wire::text_patch(&text, component == "diff" || query.diff);
        let mut body = json!({"text": text});
        if let Some(patch) = patch {
            body["patch"] = patch;
        }
        Ok(Json(body))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "tool output task failed"))??;
    Ok(text)
}

#[cfg(test)]
#[path = "tool_output/tests.rs"]
mod tests;
