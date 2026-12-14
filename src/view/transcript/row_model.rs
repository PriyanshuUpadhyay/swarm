#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{
    CommandChip, DiffPreview, RECORD, ShellRun, SubagentRun, TextPreview, TodoItem, UNMAPPED,
    find_wire, image_paths, markdown, patch_wire,
};
use crate::view::{FoldSummary, ToolActivity, is_false};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnMark {
    #[default]
    None,
    Starts,
    Ends,
    MidTurn,
}

macro_rules! bodies {
    ($($(#[$kind_attr:meta])* $variant:ident $({$($(#[$field_attr:meta])* $field:ident : $ty:ty),* $(,)?})?),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub enum RowKind { $($(#[$kind_attr])* $variant),* }

        #[derive(Clone, Debug, PartialEq, Serialize)]
        #[serde(tag = "kind", rename_all = "camelCase")]
        pub enum RowBody {
            $($(#[$kind_attr])* $variant $({$($(#[$field_attr])* $field: $ty),*})?),*
        }
        impl RowBody {
            pub fn kind(&self) -> RowKind {
                match self { $(Self::$variant { .. } => RowKind::$variant),* }
            }
        }
        impl From<RowKind> for RowBody {
            fn from(kind: RowKind) -> Self {
                match kind { $(RowKind::$variant => Self::$variant $({$($field: <$ty>::default()),*})?),* }
            }
        }
    }
}

bodies! {
    User { #[serde(skip_serializing_if = "is_false")] queued_prompt: bool },
    Assistant, Thought,
    ToolUse { #[serde(skip_serializing_if = "Option::is_none")] tool: Option<ToolActivity>,
              #[serde(skip)] group: String, #[serde(skip)] group_part: String },
    ToolResult { #[serde(skip_serializing_if = "Option::is_none")] output: Option<TextPreview>, status: String },
    Diff { #[serde(skip_serializing_if = "Option::is_none")] diff: Option<DiffPreview> },
    Question, Error, Notice,
    System { #[serde(skip_serializing_if = "Option::is_none")] system_kind: Option<SystemKind>,
             #[serde(skip_serializing_if = "Option::is_none")] output: Option<TextPreview>,
             #[serde(skip_serializing_if = "Option::is_none")] command: Option<CommandChip> },
    Result,
    Shell { #[serde(skip_serializing_if = "Option::is_none")] shell: Option<ShellRun> },
    Divider,
    #[serde(rename = "model_change")] ModelChange,
    Fold { #[serde(skip_serializing_if = "Option::is_none")] fold: Option<FoldSummary>,
           steps: Vec<Row>, #[serde(skip_serializing_if = "is_false")] default_open: bool },
    Queued,
    TodoList { todo: Vec<TodoItem> },
    ProposedPlan,
    Subagent { #[serde(skip_serializing_if = "Option::is_none")] subagent: Option<SubagentRun> },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SystemKind {
    Ring,
    Working,
    Compaction,
    CompactSummary,
    Record,
    Unmapped,
    Other(String),
}
impl SystemKind {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Ring => "swarm_ring",
            Self::Working => "working",
            Self::Compaction => "compaction",
            Self::CompactSummary => "compact_summary",
            Self::Record => RECORD,
            Self::Unmapped => UNMAPPED,
            Self::Other(kind) => kind,
        }
    }
}
impl From<&str> for SystemKind {
    fn from(kind: &str) -> Self {
        match kind {
            "swarm_ring" => Self::Ring,
            "working" => Self::Working,
            "compaction" => Self::Compaction,
            "compact_summary" => Self::CompactSummary,
            RECORD => Self::Record,
            UNMAPPED => Self::Unmapped,
            kind => Self::Other(kind.into()),
        }
    }
}
impl Serialize for SystemKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub id: String,
    pub order: [u64; 2],
    pub turn: TurnMark,
    pub body: RowBody,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub source_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_session: Option<String>,
    #[serde(skip)]
    pub anchor_source_id: String,
    /// Handoff-only projection. Never infer owner decisions from display text or row IDs.
    #[serde(skip)]
    pub(in crate::view) handoff_note: Option<Box<str>>,
    #[serde(skip_serializing_if = "is_false")]
    pub collapsed: bool,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    paint: Option<Box<RowPaint>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct RowPaint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<markdown::display::Display>,
    pub body_mode: markdown::display::BodyMode,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub patch: std::collections::BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub find: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl RowKind {
    /// A to-do list or a plan: drawn as its own row, never as a tool step.
    pub fn is_checklist(self) -> bool {
        matches!(self, RowKind::TodoList | RowKind::ProposedPlan)
    }
}
macro_rules! body_fields {
    ($($field:ident -> $ty:ty: $binding:pat => $found:expr, $absent:expr;)*) => {
        $(pub fn $field(&self) -> $ty {
            if let $binding = &self.body { $found } else { $absent }
        })*
    };
}

impl Row {
    pub fn new(body: impl Into<RowBody>, text: String, id: String) -> Self {
        Self {
            id,
            body: body.into(),
            text,
            order: [0, 0],
            turn: TurnMark::None,
            detail: None,
            source_ids: Vec::new(),
            source_session: None,
            anchor_source_id: String::new(),
            handoff_note: None,
            collapsed: false,
            paint: None,
        }
    }
    pub fn kind(&self) -> RowKind {
        self.body.kind()
    }
    pub fn starts_turn(&self) -> bool {
        self.turn == TurnMark::Starts
    }
    pub fn ends_turn(&self) -> bool {
        self.turn == TurnMark::Ends
    }
    pub fn arrives_mid_turn(&self) -> bool {
        self.turn == TurnMark::MidTurn
    }
    pub fn system_kind(&self) -> Option<&str> {
        if let RowBody::System { system_kind, .. } = &self.body {
            system_kind.as_ref().map(SystemKind::as_str)
        } else if matches!(
            self.body,
            RowBody::User {
                queued_prompt: true
            }
        ) {
            Some("queued_prompt")
        } else {
            None
        }
    }
    body_fields! {
        steps -> &[Row]: RowBody::Fold { steps, .. } => steps, &[];
        tool -> Option<&ToolActivity>: RowBody::ToolUse { tool, .. } => tool.as_ref(), None;
        shell -> Option<&ShellRun>: RowBody::Shell { shell } => shell.as_ref(), None;
        command -> Option<&CommandChip>: RowBody::System { command, .. } => command.as_ref(), None;
        diff -> Option<&DiffPreview>: RowBody::Diff { diff } => diff.as_ref(), None;
        output -> Option<&TextPreview>: RowBody::System { output, .. } | RowBody::ToolResult { output, .. } => output.as_ref(), None;
        subagent -> Option<&SubagentRun>: RowBody::Subagent { subagent } => subagent.as_ref(), None;
        todo -> &[TodoItem]: RowBody::TodoList { todo } => todo, &[];
        group -> &str: RowBody::ToolUse { group, .. } => group, "";
        group_part -> &str: RowBody::ToolUse { group_part, .. } => group_part, "";
        fold -> Option<&FoldSummary>: RowBody::Fold { fold, .. } => fold.as_ref(), None;
    }
    pub fn default_open(&self) -> bool {
        matches!(
            self.body,
            RowBody::Fold {
                default_open: true,
                ..
            }
        )
    }
    pub fn paint(&mut self) {
        let display = markdown::row_display(self);
        self.paint = Some(Box::new(RowPaint {
            body_mode: markdown::display::body_mode(display.as_ref()),
            display,
            patch: patch_wire::row_patch(self),
            find: find_wire::row_parts(self),
            images: image_paths::row_images(self),
        }));
        if let RowBody::Fold { steps, .. } = &mut self.body {
            for step in steps {
                step.paint();
            }
        }
    }
    pub fn scoped_id(session: &str, id: &str) -> String {
        format!("{session}:{id}")
    }

    fn scope_id(id: &mut String, session: &str) {
        if !id.is_empty() {
            *id = Self::scoped_id(session, id);
        }
    }

    pub fn scope_to(&mut self, session: &str) {
        self.source_session = Some(session.into());
        Self::scope_id(&mut self.id, session);

        let scope = |preview: &mut TextPreview| Self::scope_id(&mut preview.id, session);
        if let RowBody::Diff { diff: Some(diff) } = &mut self.body {
            Self::scope_id(&mut diff.id, session);
        } else if let RowBody::ToolUse {
            tool: Some(tool), ..
        } = &mut self.body
        {
            for diff in &mut tool.diffs {
                Self::scope_id(&mut diff.id, session);
            }
            for preview in [&mut tool.output, &mut tool.skill_body]
                .into_iter()
                .flatten()
            {
                scope(preview);
            }
        } else if let RowBody::Subagent {
            subagent: Some(run),
        } = &mut self.body
        {
            run.result.iter_mut().for_each(scope);
        } else if let RowBody::System {
            command, output, ..
        } = &mut self.body
        {
            output.iter_mut().for_each(scope);
            if let Some(command) = command {
                for preview in [&mut command.output, &mut command.skill_body]
                    .into_iter()
                    .flatten()
                {
                    scope(preview);
                }
            }
        } else if let RowBody::ToolResult { output, .. } = &mut self.body {
            output.iter_mut().for_each(scope);
        } else if let RowBody::Shell { shell: Some(shell) } = &mut self.body {
            scope(&mut shell.output);
        } else if let RowBody::Fold { steps, .. } = &mut self.body {
            for step in steps {
                step.scope_to(session);
            }
        }
    }
    pub fn opens_turn(&self) -> bool {
        !self.arrives_mid_turn() && (self.kind() == RowKind::User || self.starts_turn())
    }
    pub fn label(&self, chair: Option<&str>) -> String {
        match self.kind() {
            RowKind::User => "You".into(),
            RowKind::Assistant => chair
                .map(|name| {
                    let mut characters = name.chars();
                    characters
                        .next()
                        .map(|first| first.to_uppercase().collect::<String>() + characters.as_str())
                        .unwrap_or_default()
                })
                .unwrap_or_else(|| "Chair".into()),
            RowKind::Thought => "Thinking".into(),
            RowKind::ToolUse => "Tool".into(),
            RowKind::ToolResult => "Result".into(),
            RowKind::Diff => "Changes".into(),
            RowKind::Question => "Question".into(),
            RowKind::Error => "Error".into(),
            RowKind::Notice => "Notice".into(),
            RowKind::System => "System".into(),
            RowKind::Result => "Turn".into(),
            RowKind::Shell => "Shell".into(),
            RowKind::Divider => "Context cleared".into(),
            RowKind::ModelChange => "Model changed".into(),
            RowKind::Fold => "Steps".into(),
            RowKind::Queued => "Queued".into(),
            RowKind::TodoList => "To-do".into(),
            RowKind::ProposedPlan => "Plan".into(),
            RowKind::Subagent => "Subagent".into(),
        }
    }
}
