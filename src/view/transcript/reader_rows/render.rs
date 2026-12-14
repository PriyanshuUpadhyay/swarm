//! Chunk rendering and soft retention for retained transcript rows.

use super::*;

impl ReaderRows {
    /// Handoff text uses the joined rows before display folds and byte anchors.
    pub fn unfolded_rows(&self) -> Vec<Row> {
        let records = self.records.values().cloned().collect::<Vec<_>>();
        let mut rows = project::project(&records, self.start > 0, self.is_codex, None);

        let questions: HashMap<_, _> = records
            .iter()
            .filter_map(|record| {
                let Event::Elicitation { questions, .. } = &record.event.event else {
                    return None;
                };
                let choices = questions
                    .iter()
                    .flat_map(|q| {
                        q.options
                            .iter()
                            .filter(|o| !o.description.is_empty())
                            .map(|o| format!("{} — {}: {}", q.question, o.label, o.description))
                    })
                    .collect::<Vec<_>>();
                (!choices.is_empty()).then(|| (record.source_id.as_str(), choices.join("\n")))
            })
            .collect();

        for row in rows
            .iter_mut()
            .filter(|row| row.kind() == view::RowKind::Question)
        {
            row.detail = questions.get(row.anchor_source_id.as_str()).cloned();
        }

        // Projection joins the approval result into the plan, without a separate result row.
        let decisions: HashMap<_, _> = records
            .iter()
            .filter_map(|record| {
                let Event::ToolCallUpdate(update) = &record.event.event else {
                    return None;
                };
                let decision = if record.text_preview.as_ref().is_some_and(|p| p.is_truncated) {
                    "Incomplete decision. Check the original transcript with the owner before acting."
                } else {
                    update.content.as_str()
                };
                Some((record.source_id.as_str(), decision))
            })
            .collect();

        for plan in rows
            .iter_mut()
            .filter(|row| row.kind() == view::RowKind::ProposedPlan)
        {
            plan.detail = plan
                .source_ids
                .iter()
                .rev()
                .find_map(|id| decisions.get(id.as_str()).map(|text| (*text).to_owned()));
        }
        rows
    }

    pub(super) fn display_rows(
        &self,
        records: &[Record],
        has_older: bool,
        context: Option<(bool, bool)>,
    ) -> Vec<Row> {
        let mut tracked = std::borrow::Cow::Borrowed(records);
        let mut model = None;
        for (index, record) in records.iter().enumerate() {
            if let Some(edit) = view::state::model_edit(record, &mut model) {
                tracked.to_mut()[index].prior_model = edit;
            }
        }
        let mut rows = project::project(&tracked, has_older, self.is_codex, context);
        view::clear_boundary(records, &mut rows, !has_older && context.is_none());
        rows.iter_mut().for_each(anchor_id);
        view::fold_rows(rows, &self.shown)
    }

    pub(super) fn queued_rows(&self) -> impl Iterator<Item = Row> {
        self.pending_queue
            .iter()
            .filter_map(view::state::queued_row)
            .map(|mut row| {
                anchor_id(&mut row);
                row
            })
    }

    pub fn rows(&self) -> Vec<Row> {
        if !self.initialized || self.rebuild {
            return self.rows_full();
        }
        self.chunks
            .values()
            .flat_map(|chunk| chunk.rows.clone())
            .chain(self.last_queued.clone())
            .collect()
    }
    /// Copies the visible tail without rendering or cloning the rest of the page.
    pub fn tail(&self, count: usize) -> Option<Vec<Row>> {
        if !self.initialized || self.rebuild {
            return None;
        }
        let mut rows: Vec<_> = self
            .last_queued
            .iter()
            .rev()
            .chain(
                self.chunks
                    .values()
                    .rev()
                    .flat_map(|chunk| chunk.rows.iter().rev()),
            )
            .take(count)
            .cloned()
            .collect();
        rows.reverse();
        Some(rows)
    }
    pub fn remember_shown(&mut self, rows: &[Row]) {
        for row in rows {
            if row.kind() != view::RowKind::Fold {
                self.shown.insert(row.id.clone());
            } else if row.default_open() {
                self.shown
                    .extend(row.steps().iter().map(|row| row.id.clone()));
            }
        }
    }
    pub fn prepare(&mut self, rows: Vec<Row>) {
        self.clear_row = rows
            .iter()
            .find(|row| row.kind() == view::RowKind::Divider)
            .cloned();
        self.chunks.clear();
        self.record_chunks.clear();
        self.dirty.clear();
        self.next_chunk = 0;
        for queued in &self.last_queued {
            if !rows.iter().any(|row| row.id == queued.id) {
                self.shown.remove(&queued.id);
            }
        }
        self.last_queued = rows
            .iter()
            .filter(|row| row.kind() == view::RowKind::Queued)
            .cloned()
            .collect();
        for row in rows
            .into_iter()
            .filter(|row| row.kind() != view::RowKind::Queued)
        {
            let step = crate::view::is_step(&row);
            let can_append = step
                && row.kind() != view::RowKind::Fold
                && self.chunks.last_key_value().is_some_and(|(_, chunk)| {
                    chunk.rows.iter().all(crate::view::is_step)
                        && chunk
                            .rows
                            .iter()
                            .map(|row| {
                                if row.kind() == view::RowKind::Fold {
                                    row.steps().len()
                                } else {
                                    1
                                }
                            })
                            .sum::<usize>()
                            < crate::view::FOLD_STEP_LIMIT
                });
            let id = if can_append {
                self.next_chunk - 1
            } else {
                let id = self.next_chunk;
                self.next_chunk += 1;
                self.chunks.insert(
                    id,
                    ReaderChunk {
                        records: Vec::new(),
                        rows: Vec::new(),
                        context: (self.start == 0, self.start > 0),
                    },
                );
                id
            };
            let mut records: Vec<_> = row
                .source_ids
                .iter()
                .filter_map(|source| {
                    let mut pieces = source.strip_prefix("raw-")?.split('-');
                    Some((pieces.next()?.parse().ok()?, pieces.next()?.parse().ok()?))
                })
                .collect();
            if let (Some(&first), Some(&last)) = (records.iter().min(), records.iter().max()) {
                records.extend(
                    self.records
                        .range(first..=last)
                        .filter(|(_, record)| {
                            matches!(
                                record.event.event,
                                Event::Page | Event::TurnStarted | Event::TurnEnded { .. }
                            )
                        })
                        .map(|(key, _)| *key),
                );
                records.sort_unstable();
                records.dedup();
            }
            for key in &records {
                self.record_chunks.insert(*key, id);
            }
            let Some(chunk) = self.chunks.get_mut(&id) else {
                unreachable!("a row requires the chunk just selected for it");
            };
            if chunk.records.is_empty() {
                chunk.context = records
                    .first()
                    .and_then(|key| self.contexts.get(key))
                    .copied()
                    .unwrap_or((self.start == 0, self.start > 0));
            }
            chunk.records.extend(records);
            chunk.rows.push(row);
        }
        self.tail_steps = self.chunks.last_key_value().map_or(0, |(_, chunk)| {
            if chunk
                .rows
                .iter()
                .all(|row| row.kind() == view::RowKind::Fold || crate::view::is_step(row))
            {
                chunk
                    .rows
                    .iter()
                    .map(|row| {
                        if row.kind() == view::RowKind::Fold {
                            row.steps().len()
                        } else {
                            1
                        }
                    })
                    .sum()
            } else {
                0
            }
        });
        self.last_prose = self
            .records
            .values()
            .rev()
            .find_map(view::row)
            .and_then(|row| {
                matches!(
                    row.kind(),
                    view::RowKind::User | view::RowKind::Assistant | view::RowKind::Thought
                )
                .then_some((row.kind(), row.id))
            });
        self.initialized = true;
        self.rebuild = false;
        self.queue_dirty = false;
    }
    pub fn compact(&mut self) {
        // shortcut: one open turn can exceed 2000 records; spill it only if its memory becomes a problem.
        while self.records.len() > ROW_RECORD_LIMIT {
            let Some((&key, _)) = self.records.first_key_value() else {
                break;
            };
            if key >= self.scope_start {
                break;
            }
            if let Some(id) = self.record_chunks.get(&key).copied() {
                let chunk = &self.chunks[&id];
                if chunk.records.iter().any(|key| *key >= self.scope_start) {
                    break;
                }
                let Some(chunk) = self.chunks.remove(&id) else {
                    unreachable!("record references a missing chunk");
                };
                for row in &chunk.rows {
                    self.shown.remove(&row.id);
                    for step in row.steps() {
                        self.shown.remove(&step.id);
                    }
                }
                for key in chunk.records {
                    self.records.remove(&key);
                    self.contexts.remove(&key);
                    self.record_chunks.remove(&key);
                }
            } else {
                self.records.remove(&key);
                self.contexts.remove(&key);
            }
        }
    }
}

fn anchor_id(row: &mut Row) {
    let source = if row.anchor_source_id.is_empty() {
        row.source_ids.first()
    } else {
        Some(&row.anchor_source_id)
    };
    if let Some(source) = source {
        row.id = format!("{}@{source}", row.id.split('#').next().unwrap_or(&row.id));
        let mut pieces = source.trim_start_matches("raw-").split('-');
        row.order = std::array::from_fn(|_| {
            pieces
                .next()
                .and_then(|part| part.parse().ok())
                .unwrap_or(0)
        });
    }
}
