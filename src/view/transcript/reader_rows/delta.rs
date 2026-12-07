//! Row changes and full reindexing without transport types.

use super::*;

#[derive(Clone, Debug)]
pub struct RowDelta {
    pub upsert: Vec<Row>,
    pub remove: Vec<String>,
    pub end_offset: u64,
    pub usage: Option<Option<view::ChatUsage>>,
}

impl ReaderRows {
    pub fn delta(&mut self) -> RowDelta {
        let mut upsert = Vec::new();
        let mut remove = Vec::new();
        if !self.initialized
            || self.rebuild
            || (self.start == 0 && self.records.len() < 30 && !self.dirty.is_empty())
        {
            let rows = self.rows_full();
            let old: Vec<_> = if self.initialized {
                self.chunks
                    .values()
                    .flat_map(|chunk| chunk.rows.iter())
                    .chain(self.last_queued.iter())
                    .collect()
            } else {
                self.last_rows.iter().collect()
            };
            let previous: HashMap<_, _> = old.iter().map(|row| (&row.id, *row)).collect();
            upsert.extend(
                rows.iter()
                    .filter(|row| previous.get(&row.id).is_none_or(|old| *old != *row))
                    .cloned(),
            );
            let ids: HashSet<_> = rows.iter().map(|row| &row.id).collect();
            remove.extend(
                old.iter()
                    .filter(|row| !ids.contains(&row.id))
                    .map(|row| row.id.clone()),
            );
            self.remember_shown(&rows);
            self.prepare(rows);
            self.last_rows.clear();
        } else {
            let mut dirty: Vec<_> = self.dirty.drain().collect();
            dirty.sort_unstable();
            for id in dirty {
                let chunk = &self.chunks[&id];
                let mut positions = chunk.records.clone();
                positions.sort_unstable();
                let records: Vec<_> = positions
                    .iter()
                    .filter_map(|key| self.records.get(key).cloned())
                    .collect();
                let rows = self.display_rows(&records, true, Some(chunk.context));
                upsert.extend(rows.iter().filter(|row| !chunk.rows.contains(row)).cloned());
                remove.extend(
                    chunk
                        .rows
                        .iter()
                        .filter(|row| !rows.iter().any(|new| new.id == row.id))
                        .map(|row| row.id.clone()),
                );
                self.remember_shown(&rows);
                if let Some(chunk) = self.chunks.get_mut(&id) {
                    chunk.rows = rows;
                }
            }
            if self.queue_dirty {
                let rows: Vec<_> = self.queued_rows().collect();
                upsert.extend(
                    rows.iter()
                        .filter(|row| !self.last_queued.contains(row))
                        .cloned(),
                );
                remove.extend(
                    self.last_queued
                        .iter()
                        .filter(|row| !rows.iter().any(|new| new.id == row.id))
                        .map(|row| row.id.clone()),
                );
                self.remember_shown(&rows);
                self.last_queued = rows;
                self.queue_dirty = false;
            }
        }
        let usage = self.usage.value();
        let changed_usage = (usage != self.last_usage).then(|| usage.clone());
        self.last_usage = usage;
        self.compact();
        RowDelta {
            upsert,
            remove,
            end_offset: self.end,
            usage: changed_usage,
        }
    }
    pub fn reindex(&mut self) {
        let initial = self
            .records
            .first_key_value()
            .and_then(|(key, _)| self.contexts.get(key))
            .copied();
        let usage = self.usage.clone();
        let queue_lost = self.pending_queue.iter().any(|record| {
            !self
                .records
                .values()
                .any(|cached| cached.source_id == record.source_id)
        });
        let pending_queue = std::mem::take(&mut self.pending_queue);
        let queue_cursor = self.queue_cursor;
        let records = std::mem::take(&mut self.records);
        let mut fresh = Self::empty(self.start, self.is_codex);
        if let Some(context) = initial {
            fresh.context = context;
        }
        fresh.end = self.end;
        fresh.shown = std::mem::take(&mut self.shown);
        fresh.last_usage = self.last_usage.take();
        fresh.clear_row = self.clear_row.take();
        if queue_lost {
            fresh.pending_queue = pending_queue;
            fresh.queue_cursor = queue_cursor;
        }
        for (key, record) in records {
            fresh.insert_record(key, record);
        }
        if usage.has_report() {
            fresh.usage = usage;
        }
        *self = fresh;
    }
    pub fn rows_full(&self) -> Vec<Row> {
        let records = self.records.values().cloned().collect::<Vec<_>>();
        let first_compacted = self
            .records
            .first_key_value()
            .filter(|(key, _)| key.0 > self.start);
        let compacted = first_compacted.is_some();
        let context = first_compacted.map(|(key, _)| self.contexts[key]);
        let mut rows = self.display_rows(&records, self.start > 0 || compacted, context);
        rows.extend(self.queued_rows());
        if compacted && let Some(divider) = &self.clear_row {
            rows.insert(0, divider.clone());
        }
        rows
    }
}
