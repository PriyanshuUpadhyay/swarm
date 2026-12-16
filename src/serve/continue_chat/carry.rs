//! Context carried to a linked chat.

use super::*;

pub(super) async fn current_log_stamp(
    app: &App,
    old: &str,
) -> Result<(PathBuf, u64, std::time::SystemTime), ApiError> {
    let log = resolve_log(&app.root, old, "chair")?;
    let info = tokio::fs::metadata(&log.path)
        .await
        .map_err(|_| unreadable_handoff_log())?;
    Ok((
        log.path,
        info.len(),
        info.modified().map_err(|_| unreadable_handoff_log())?,
    ))
}

pub(super) async fn prepare_carry(
    app: &App,
    body: &mut ContinueChat,
    call: &CliCall,
    summary_wait: Duration,
    poll: Duration,
) -> Result<Option<String>, ApiError> {
    let old = &body.old_session;
    let chair = switch_chair(app, call).await?;
    let alive = chair["alive"] == true;

    if let Some(failure) = &body.recovery {
        failure.check_chair(app, &chair)?;
    } else if alive {
        require_idle(app, old, &chair).await?;
    }

    // The chair may have stopped since the browser chose Summary.
    if body.carry == Carry::Summary && alive && chair_stopped(&chair) {
        body.carry = Carry::File;
    }
    continue_phase(app, body, "preparing")?;
    match body.carry {
        Carry::Clean => Ok(None),
        Carry::File => {
            let read_chain = if body.recovery.is_some() {
                swarm::store::recovery_logs
            } else {
                swarm::store::continuation_logs
            };
            let chain = read_connection(&app.root)
                .and_then(|db| read_chain(&db, old))
                .map_err(actions::history_read_error)?;

            let mut remaining = crate::cli::HANDOFF_HISTORY_BYTES;
            let mut text = Vec::new();
            for row in chain {
                let required = body.recovery.is_some() && row.id == *old;

                let log = match resolve_link_log(&row) {
                    Ok(log) => log,
                    Err(err)
                        if err.status == StatusCode::NOT_FOUND
                            && !required
                            && stored_link_path(&row).is_none() =>
                    {
                        continue;
                    }
                    Err(err) if err.status == StatusCode::NOT_FOUND => {
                        return Err(err.with_status(StatusCode::CONFLICT));
                    }
                    Err(err) => return Err(err),
                };

                let rows = if body.recovery.is_some() {
                    fallback::recovery_rows(&log, &mut remaining).await?.0
                } else {
                    read_handoff_log(&log).await?
                };

                if required
                    && !rows
                        .iter()
                        .any(|row| row.kind() == view::RowKind::User && !row.text.trim().is_empty())
                {
                    return Err(error(
                        StatusCode::CONFLICT,
                        "Cannot recover without the current chat request",
                    ));
                }
                if let Some(part) = handoff::chat_text(&rows) {
                    text.push(part);
                }
            }

            if text.is_empty() {
                return Err(error(
                    StatusCode::CONFLICT,
                    "The current chat has no messages to carry forward",
                ));
            }

            let path = chat_file(app, old, text.join("\n\n")).await?;
            Ok(Some(match &body.recovery {
                Some(failure) => failure.prompt(&path),
                None => handoff::file_message(&path.to_string_lossy()),
            }))
        }
        Carry::Summary => {
            if !alive {
                return Err(error(
                    StatusCode::CONFLICT,
                    "The old agent is not running to write a summary",
                ));
            }

            let baseline = handoff_rows(app, old).await?.len();
            continue_phase(app, body, "summarizing")?;
            let deadline = tokio::time::Instant::now() + summary_wait;
            let context = tokio::time::timeout_at(deadline, async {
                run_cli(
                    app,
                    call.args(&["type", "orchestrator"]),
                    Some(handoff::REQUEST.into()),
                )
                .await?;

                loop {
                    tokio::time::sleep(poll).await;

                    if let Ok(rows) = handoff_rows(app, old).await
                        && let Some(summary) = handoff::summary_turn(&rows, baseline)
                    {
                        return summary.ok_or_else(|| {
                            error(
                                StatusCode::CONFLICT,
                                "The old agent did not write a summary",
                            )
                        });
                    }
                }
            })
            .await
            .map_err(|_| {
                error(
                    StatusCode::GATEWAY_TIMEOUT,
                    "Timed out waiting for a chat summary",
                )
            })??;

            Ok(Some(handoff::summary_message(&context)))
        }
        Carry::Resume => unreachable!("native resume does not carry chat context"),
    }
}
