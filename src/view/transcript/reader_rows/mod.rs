//! Retained transcript rows shared by source readers and server adapters.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{self as view, Record, Row, RowBody, TurnMark};
use joins::{JoinIndex, Kind};
use std::collections::{BTreeMap, HashMap, HashSet};
use view::event::{Event, NormalizedEvent};
use view::normalize::codex::rows as codex;

mod delta;
mod handoff;
#[cfg(test)]
mod handoff_tests;
mod joins;
mod pages;
mod project;
mod render;
pub use delta::RowDelta;
pub use pages::RowPage;
pub use project::is_collapsed;

pub type Position = (u64, usize);
pub const ROW_RECORD_LIMIT: usize = 2000;

#[derive(Clone, Debug)]
pub struct ReaderChunk {
    pub records: Vec<Position>,
    pub rows: Vec<Row>,
    context: (bool, bool),
}
#[derive(Clone)]
pub struct ReaderRows {
    pub records: BTreeMap<Position, Record>,
    pub start: u64,
    pub end: u64,
    pub is_codex: bool,
    pub shown: HashSet<String>,
    pub last_rows: Vec<Row>,
    pub last_usage: Option<view::ChatUsage>,
    pub usage: view::UsageState,
    model: Option<String>,
    pub chunks: BTreeMap<usize, ReaderChunk>,
    record_chunks: HashMap<Position, usize>,
    pub dirty: HashSet<usize>,
    pub rebuild: bool,
    pub initialized: bool,
    context: (bool, bool),
    contexts: HashMap<Position, (bool, bool)>,
    scope_start: Position,
    saw_tool: bool,
    anchors: JoinIndex<Position>,
    unmatched: HashSet<(Kind, String)>,
    shell_outputs: HashSet<Position>,
    pub(super) next_chunk: usize,
    pub(super) tail_steps: usize,
    pub(super) last_prose: Option<(view::RowKind, String)>,
    clear_row: Option<Row>,
    pending_queue: Vec<Record>,
    queue_cursor: Option<Position>,
    last_queued: Vec<Row>,
    queue_dirty: bool,
}
impl std::fmt::Debug for ReaderRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReaderRows")
            .field("start", &self.start)
            .field("end", &self.end)
            .field("is_codex", &self.is_codex)
            .field("records", &self.records.len())
            .finish_non_exhaustive()
    }
}
impl ReaderRows {
    pub fn empty(from: u64, is_codex: bool) -> Self {
        Self {
            records: BTreeMap::new(),
            start: from,
            end: from,
            is_codex,
            shown: HashSet::new(),
            last_rows: Vec::new(),
            last_usage: None,
            usage: view::UsageState::default(),
            model: None,
            chunks: BTreeMap::new(),
            record_chunks: HashMap::new(),
            dirty: HashSet::new(),
            rebuild: false,
            initialized: false,
            context: (from == 0, from > 0),
            contexts: HashMap::new(),
            scope_start: (from, 0),
            saw_tool: false,
            anchors: JoinIndex::new(),
            unmatched: HashSet::new(),
            shell_outputs: HashSet::new(),
            next_chunk: 0,
            tail_steps: 0,
            last_prose: None,
            clear_row: None,
            pending_queue: Vec::new(),
            queue_cursor: None,
            last_queued: Vec::new(),
            queue_dirty: false,
        }
    }
    pub fn from_records(
        records: impl IntoIterator<Item = Record>,
        has_older: bool,
        is_codex: bool,
    ) -> Self {
        let start = u64::from(has_older);
        let mut state = Self::empty(start, is_codex);
        for (index, record) in records.into_iter().enumerate() {
            state.insert_record((start, index), record);
        }
        state
    }
    pub fn ingest(&mut self, start: u64, end: u64, events: &[NormalizedEvent]) {
        self.start = self.start.min(start);
        self.end = self.end.max(end);
        for (index, event) in events.iter().enumerate() {
            let position = (start, index);
            if self.records.contains_key(&position) {
                continue;
            }
            let record = Record::new(event.clone(), format!("raw-{start}-{index}"), self.is_codex);
            self.insert_record(position, record);
        }
    }
    fn insert_record(&mut self, position: Position, record: Record) {
        self.usage.ingest(&record.event);
        self.contexts.insert(position, self.context);
        self.records.insert(position, record);
        self.update_queue(position);
        self.append(position);
    }
    fn update_queue(&mut self, key: Position) {
        let record = &self.records[&key];
        let Some((operation, content)) = record.event.event.queue_op() else {
            return;
        };
        if self.queue_cursor.is_some_and(|cursor| key <= cursor) {
            return;
        }
        self.queue_cursor = Some(key);
        self.queue_dirty = true;
        match operation {
            "enqueue" if content.is_some() => self.pending_queue.push(record.clone()),
            "dequeue" if !self.pending_queue.is_empty() => {
                self.pending_queue.remove(0);
            }
            "remove" | "popAll" => {
                if let Some(index) = self.pending_queue.iter().position(|record| {
                    record.event.event.queue_op().and_then(|(_, text)| text) == content
                }) {
                    self.pending_queue.remove(index);
                }
            }
            _ => (),
        }
    }
    /// Seed an empty tail window with the nearest proven model before its first row.
    pub fn seed_model(&mut self, model: String) {
        self.model = Some(model);
    }
    pub fn first_model(&self) -> Option<String> {
        let ((start, _), _) = self.records.first_key_value()?;
        if *start != 0 {
            return None;
        }
        self.records
            .values()
            .find_map(|record| view::state::model_fact(&record.event))
            .map(str::to_owned)
    }
    fn append(&mut self, position: Position) {
        let Some(record) = self.records.get_mut(&position) else {
            unreachable!("append requires an ingested record");
        };
        view::state::track_model(record, &mut self.model);
        let event = &self.records[&position].event;
        let kind = &event.event;
        // Rebuild only a batch with a join participant, including a later canonical copy.
        self.rebuild |= (self.is_codex && codex::needs_join(&self.records[&position]))
            || matches!(kind, Event::PiChildResults { .. });

        if joins::starts_scope(kind, self.saw_tool) {
            self.scope_start = position;
            self.saw_tool = false;
            self.anchors.clear();
            self.unmatched.clear();
            self.shell_outputs.clear();
        }
        if matches!(kind, Event::TurnStarted | Event::TurnEnded { .. }) {
            self.context.0 = true;
        }
        let mut row = view::row(&self.records[&position]);
        if let Some(row) = &mut row {
            if self.is_codex
                && (row.kind() == view::RowKind::User || row.system_kind() == Some("swarm_ring"))
            {
                if row.kind() == view::RowKind::User && !self.context.0 {
                    row.turn = TurnMark::MidTurn;
                }
                self.context.0 = false;
            }
            if row.system_kind() == Some("swarm_ring") && !self.context.1 {
                row.turn = TurnMark::Starts;
            }
            if row.opens_turn() {
                self.context.1 = true;
            }
            if row.ends_turn() {
                self.context.1 = false;
            }
            row.collapsed = view::is_collapsed(row);
        }
        let shell_output = kind.system_kind() == "shell_output";
        let target = joins::references(event)
            .find_map(|key| self.anchors.find(0, key, event))
            .filter(|key| !shell_output || !self.shell_outputs.contains(key));
        if let Some(target) = target {
            if shell_output {
                self.shell_outputs.insert(target);
            }
        } else {
            self.unmatched
                .extend(joins::references(event).map(|(kind, id)| (kind, id.to_owned())));
        }
        if let Some(key) = joins::anchor(event) {
            self.rebuild |= self.unmatched.contains(&(key.0, key.1.to_owned()));
            self.rebuild |= self.anchors.insert(0, key, position, event);
        }
        if joins::is_tool_event(kind) {
            self.saw_tool = true;
        }
        if matches!(kind, Event::TurnEnded { .. }) {
            self.rebuild = true;
            self.scope_start = position;
            self.saw_tool = false;
            self.anchors.clear();
            self.unmatched.clear();
            self.shell_outputs.clear();
        }
        if matches!(kind.system_kind(), "skill_body" | "injected")
            && target.is_some_and(|key| {
                matches!(self.records[&key].event.event, Event::SystemMessage { .. })
            })
        {
            self.context.1 = true;
        }
        // A checklist hides the older ones and replays task changes over every record, and a
        // task's id arrives with its call's result, so each of them needs a full build to make the
        // live rows equal to the stored rows.
        let is_todo_list = |row: &Row| row.kind() == view::RowKind::TodoList;
        if row.as_ref().is_some_and(is_todo_list)
            || target
                .and_then(|key| view::row(&self.records[&key]))
                .as_ref()
                .is_some_and(is_todo_list)
        {
            self.rebuild = true;
        }

        if !self.initialized {
            return;
        }
        if let Some(target) = target.and_then(|key| self.record_chunks.get(&key).copied()) {
            self.add_to_chunk(target, position);
            self.last_prose = None;
            return;
        }
        let Some(row) = row else {
            if matches!(kind, Event::TurnStarted | Event::Page)
                && let Some((&id, _)) = self.chunks.last_key_value()
            {
                self.add_to_chunk(id, position);
            }
            return;
        };
        let step = crate::view::is_step(&row)
            || (matches!(kind, Event::ToolCall(_)) && !row.kind().is_checklist());
        let prose = matches!(
            row.kind(),
            view::RowKind::User | view::RowKind::Assistant | view::RowKind::Thought
        )
        .then(|| (row.kind(), row.id.clone()));
        let merges = prose.is_some() && self.last_prose == prose;
        let new_chunk = self.chunks.is_empty()
            || (!merges
                && (!step
                    || self.tail_steps == 0
                    || self.tail_steps == crate::view::FOLD_STEP_LIMIT));
        if new_chunk {
            let id = self.next_chunk;
            self.next_chunk += 1;
            self.chunks.insert(
                id,
                ReaderChunk {
                    records: Vec::new(),
                    rows: Vec::new(),
                    context: self.contexts[&position],
                },
            );
            self.tail_steps = 0;
        }
        let Some((&id, _)) = self.chunks.last_key_value() else {
            unreachable!("a live row requires a chunk");
        };
        self.add_to_chunk(id, position);
        if step {
            if !merges {
                self.tail_steps += 1;
            }
        } else {
            self.tail_steps = 0;
        }
        self.last_prose = prose;
    }
    fn add_to_chunk(&mut self, id: usize, position: Position) {
        let Some(chunk) = self.chunks.get_mut(&id) else {
            unreachable!("live record references a missing chunk");
        };
        chunk.records.push(position);
        self.record_chunks.insert(position, id);
        self.dirty.insert(id);
    }
}
