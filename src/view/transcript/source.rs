//! Pure, independent provider snapshots with physical source positions.

pub use super::event::NormalizedEvent;
use super::source_follow::{PhysicalFramer, PhysicalLine};
use super::{Row, reader_rows::ReaderRows};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Serialize)]
pub struct SourceMeta {
    pub source_id: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndPolicy {
    SnapshotEof,
    CompleteLines,
}

#[derive(Clone, Debug, Serialize)]
pub struct LineEvents {
    pub start_byte: u64,
    pub end_byte: u64,
    pub terminated: bool,
    pub events: Vec<NormalizedEvent>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub source_id: String,
    pub read_end_byte: u64,
    pub complete_end_byte: u64,
    pub lines: Vec<LineEvents>,
    pub rows: Vec<Row>,
}

#[derive(Debug, Serialize)]
pub struct NativeSnapshot {
    pub source_id: String,
    pub read_end_byte: u64,
    pub complete_end_byte: u64,
    pub lines: Vec<LineEvents>,
}

#[derive(Debug)]
pub enum SnapshotError {
    OffsetOverflow,
    Deadline,
    NativeTokenOverflow,
}

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::OffsetOverflow => "snapshot byte offset overflow",
            Self::Deadline => "snapshot work deadline reached",
            Self::NativeTokenOverflow => "native token count overflow",
        })
    }
}

impl std::error::Error for SnapshotError {}

pub fn check_deadline(deadline: Option<Instant>) -> Result<(), SnapshotError> {
    if deadline.is_some_and(|end| Instant::now() >= end) {
        return Err(SnapshotError::Deadline);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeFormat {
    #[default]
    Claude,
    Codex,
    Agy,
    Pi,
}

impl NativeFormat {
    pub const ALL: [Self; 4] = [Self::Claude, Self::Codex, Self::Agy, Self::Pi];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Pi => "pi",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.name() == name)
    }

    pub(crate) fn session_id_from_path(self, path: &str) -> String {
        match self {
            Self::Agy => super::normalize::agy::session_id_from_path(path),
            Self::Pi => super::normalize::pi::session_id_from_path(path),
            Self::Claude | Self::Codex => String::new(),
        }
    }

    pub(crate) fn is_codex(self) -> bool {
        self == Self::Codex
    }
}

#[derive(Debug)]
pub(crate) enum NativeContext {
    Claude(super::normalize::claude::ReaderContext),
    Codex(super::normalize::codex::ReaderContext),
    Agy(super::normalize::agy::ReaderContext),
    Pi(String),
}

impl NativeContext {
    pub(crate) fn new(format: NativeFormat, session_id: &str) -> Self {
        match format {
            NativeFormat::Claude => {
                Self::Claude(super::normalize::claude::ReaderContext::default())
            }
            NativeFormat::Codex => Self::Codex(super::normalize::codex::ReaderContext::default()),
            NativeFormat::Agy => Self::Agy(super::normalize::agy::ReaderContext::new(session_id)),
            NativeFormat::Pi => Self::Pi(session_id.to_owned()),
        }
    }

    pub(crate) fn format(&self) -> NativeFormat {
        match self {
            Self::Claude(_) => NativeFormat::Claude,
            Self::Codex(_) => NativeFormat::Codex,
            Self::Agy(_) => NativeFormat::Agy,
            Self::Pi(_) => NativeFormat::Pi,
        }
    }

    fn normalize(&mut self, line: &[u8]) -> Result<Vec<NormalizedEvent>, SnapshotError> {
        match self {
            Self::Claude(context) => Ok(context.line(line)),
            Self::Codex(context) => Ok(context.project(super::normalize::codex::parse_fact(line))),
            Self::Agy(context) => context.project(super::normalize::agy::parse_fact(line)),
            Self::Pi(session_id) => super::normalize::pi::parse_fact(line).project(session_id),
        }
    }
}

#[derive(Debug)]
pub struct SnapshotReader {
    meta: SourceMeta,
    start_byte: u64,
    framer: PhysicalFramer,
    end: EndPolicy,
    lines: Vec<LineEvents>,
    context: NativeContext,
}

impl SnapshotReader {
    pub fn with_open_path(
        meta: SourceMeta,
        start_byte: u64,
        end: EndPolicy,
        format: NativeFormat,
        original_open_path: &str,
    ) -> Self {
        Self::with_session_id(
            meta,
            start_byte,
            end,
            format,
            &format.session_id_from_path(original_open_path),
        )
    }

    pub fn new(meta: SourceMeta, start_byte: u64, end: EndPolicy) -> Self {
        Self::with_format(meta, start_byte, end, NativeFormat::Claude)
    }

    pub(crate) fn with_format(
        meta: SourceMeta,
        start_byte: u64,
        end: EndPolicy,
        format: NativeFormat,
    ) -> Self {
        Self::with_session_id(meta, start_byte, end, format, "")
    }

    pub(crate) fn with_session_id(
        meta: SourceMeta,
        start_byte: u64,
        end: EndPolicy,
        format: NativeFormat,
        session_id: &str,
    ) -> Self {
        Self {
            meta,
            start_byte,
            framer: PhysicalFramer::new(start_byte),
            end,
            lines: Vec::new(),
            context: NativeContext::new(format, session_id),
        }
    }

    pub fn push(&mut self, bytes: &[u8], deadline: Option<Instant>) -> Result<(), SnapshotError> {
        self.framer.push(bytes, deadline, |line| {
            self.lines.push(normalize_line(line, &mut self.context)?);
            Ok(())
        })
    }

    fn finish_eof(&mut self, deadline: Option<Instant>) -> Result<(), SnapshotError> {
        if matches!(self.end, EndPolicy::SnapshotEof) {
            self.framer.eof(deadline, |line| {
                self.lines.push(normalize_line(line, &mut self.context)?);
                Ok(())
            })?;
        }
        Ok(())
    }

    pub fn finish_native(
        mut self,
        deadline: Option<Instant>,
    ) -> Result<NativeSnapshot, SnapshotError> {
        self.finish_eof(deadline)?;
        Ok(NativeSnapshot {
            source_id: self.meta.source_id,
            read_end_byte: self.framer.read_end_byte(),
            complete_end_byte: self.framer.complete_end_byte(),
            lines: self.lines,
        })
    }

    pub fn finish(mut self, deadline: Option<Instant>) -> Result<Snapshot, SnapshotError> {
        self.finish_eof(deadline)?;
        let mut state = ReaderRows::empty(self.start_byte, self.context.format().is_codex());
        for line in &self.lines {
            state.ingest(line.start_byte, line.end_byte, &line.events);
        }
        let rows = state.rows();
        Ok(Snapshot {
            source_id: self.meta.source_id,
            read_end_byte: self.framer.read_end_byte(),
            complete_end_byte: self.framer.complete_end_byte(),
            lines: self.lines,
            rows,
        })
    }
}

pub(crate) fn normalize_line(
    line: PhysicalLine<'_>,
    context: &mut NativeContext,
) -> Result<LineEvents, SnapshotError> {
    Ok(LineEvents {
        start_byte: line.start_byte,
        end_byte: line.end_byte,
        terminated: line.terminated,
        events: context.normalize(line.content_from(line.start_byte))?,
    })
}
