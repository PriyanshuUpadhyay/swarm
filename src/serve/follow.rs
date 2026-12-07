//! Server follow.

use super::*;
use std::time::Instant;
use view::{source::Work, source_follow::NativeStream};

pub(super) async fn flush_transcript(
    app: &Weak<Server>,
    key: &str,
    generation: &str,
    batches: &mut Vec<(u64, Vec<Value>)>,
    source: &std::fs::File,
) -> std::io::Result<()> {
    if batches.is_empty() {
        return Ok(());
    }
    if let Some(app) = app.upgrade() {
        let pending = {
            let mut hub = app.hub.lock().unwrap();
            let Some(follower) = hub
                .followers
                .get_mut(key)
                .filter(|follower| follower.generation == generation)
            else {
                batches.clear();
                return Ok(());
            };
            // Keep the new tail unavailable until its rows frame is queued.
            follower.rendering_rows = follower.rows.is_some();
            if let Some(state) = &mut follower.rows {
                let mut start = follower.from;
                for (end, events) in batches.iter() {
                    view::source_follow::ingest_log_line(state, source, start, *end, events);
                    start = *end;
                }
            }
            if follower
                .rows
                .as_ref()
                .is_some_and(|state| state.rebuild && state.records.len() > ROW_RECORD_LIMIT)
            {
                follower.rendering_rows = true;
                follower.rows.take().map(Err)
            } else {
                follower.rows.as_mut().map(|rows| rows.delta()).map(Ok)
            }
        };
        let (row_frame, changed_rows, restored_rows) = if let Some(pending) = pending {
            if let Ok(delta) = pending {
                let changed = !delta.upsert.is_empty() || !delta.remove.is_empty();
                (Some(row_frame(key, delta)), changed, false)
            } else {
                let state = pending.err().unwrap();
                let render_key = key.to_owned();
                let (mut state, frame, changed) = tokio::task::spawn_blocking(move || {
                    let mut state = state;
                    let delta = state.delta();
                    let changed = !delta.upsert.is_empty() || !delta.remove.is_empty();
                    let frame = row_frame(&render_key, delta);
                    (state, frame, changed)
                })
                .await
                .map_err(std::io::Error::other)?;
                loop {
                    let incoming = {
                        let mut hub = app.hub.lock().unwrap();
                        let Some(follower) = hub
                            .followers
                            .get_mut(key)
                            .filter(|follower| follower.generation == generation)
                        else {
                            batches.clear();
                            return Ok(());
                        };
                        if let Some(incoming) = follower.rows.take() {
                            Some(incoming)
                        } else {
                            follower.rows = Some(state);
                            break;
                        }
                    };
                    if let Some(incoming) = incoming {
                        let merged = tokio::task::spawn_blocking(move || {
                            state.merge_incoming(incoming);
                            state
                        })
                        .await
                        .map_err(std::io::Error::other)?;
                        state = merged;
                    }
                }
                (Some(frame), changed, true)
            }
        } else {
            (None, false, false)
        };
        let mut hub = app.hub.lock().unwrap();
        if hub
            .followers
            .get(key)
            .is_none_or(|follower| follower.generation != generation)
        {
            batches.clear();
            return Ok(());
        }
        for client in hub.streams.values_mut() {
            let Some(cursor) = client.keys.get_mut(key) else {
                continue;
            };
            if let Some((end, _)) = batches.last()
                && *end > *cursor
            {
                *cursor = *end;
                client.push(
                    row_frame
                        .clone()
                        .unwrap_or_else(|| Frame::new("reset", json!({"key": key}), Some(key))),
                );
            }
        }
        if let Some(follower) = hub.followers.get_mut(key) {
            follower.rendering_rows = false;
            if changed_rows {
                follower.rows_version += 1;
                follower.rows_changed.send_replace(());
            }
            if restored_rows {
                follower.rows_version += 1;
                follower.rows_changed.send_replace(());
            }
            follower.from = batches.last().unwrap().0;
        }
    }
    batches.clear();
    Ok(())
}

pub(super) async fn follow(
    app: Weak<Server>,
    entry: SubscriptionKey,
    log: Log,
    generation: String,
    mut stop: watch::Receiver<bool>,
    done: watch::Sender<bool>,
) {
    let result = async {
        if *stop.borrow() {
            return Ok(());
        }
        tokio::spawn(watch_turn(
            app.clone(),
            entry.key.clone(),
            generation.clone(),
            stop.clone(),
        ));
        let from = entry.from;
        let (source, stream) = transcript_read(
            ReadDeadline(Instant::now() + TRANSCRIPT_BUDGET),
            move |_| {
                let (source, format) = open_transcript(&log)?;
                let clone = source.try_clone().map_err(|_| invalid_transcript())?;
                let from = from.min(source.metadata().map_err(|_| invalid_transcript())?.len());
                let stream = NativeStream::new(clone, from, format, &log.path.to_string_lossy());
                Ok((source, stream))
            },
        )
        .await
        .map_err(|_| std::io::Error::other("transcript follower ended"))?;
        native_follow(&app, &entry, &generation, &source, stream, &mut stop).await
    }
    .await;
    if let Err(err) = result {
        eprintln!("swarm serve: follower {}: {err}", entry.key);
        if let Some(app) = app.upgrade() {
            let mut hub = app.hub.lock().unwrap();
            if hub
                .followers
                .get(&entry.key)
                .is_some_and(|follower| follower.generation == generation)
            {
                hub.followers.remove(&entry.key);
                for client in hub
                    .streams
                    .values_mut()
                    .filter(|client| client.keys.contains_key(&entry.key))
                {
                    client.push(Frame::new(
                        "reset",
                        json!({"key": entry.key}),
                        Some(&entry.key),
                    ));
                }
            }
        }
    }
    let _ = done.send(true);
}

async fn native_follow(
    app: &Weak<Server>,
    entry: &SubscriptionKey,
    generation: &str,
    source: &std::fs::File,
    mut stream: NativeStream,
    stop: &mut watch::Receiver<bool>,
) -> std::io::Result<()> {
    let mut timer = tokio::time::interval(Duration::from_millis(16));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return Ok(()),
            _ = timer.tick() => {
                let (next, mut batches) = transcript_read(ReadDeadline(Instant::now() + TRANSCRIPT_BUDGET), move |work| {
                    let lines = stream.advance(work).map_err(|_| invalid_transcript())?;
                    let batches = lines.into_iter().map(|line| {
                        work.check().map_err(|_| invalid_transcript())?;
                        let events = line.row_inputs().ok_or_else(invalid_transcript)?;
                        Ok::<_, ApiError>((line.end_byte, events))
                    }).collect::<Result<Vec<_>, _>>()?;
                    Ok((stream, batches))
                }).await.map_err(|_| std::io::Error::other("transcript follower ended"))?;
                stream = next;
                flush_transcript(app, &entry.key, generation, &mut batches, source).await?;
            }
        }
    }
}

#[cfg(test)]
#[path = "follow/tests.rs"]
mod tests;
