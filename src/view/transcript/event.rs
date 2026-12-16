#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{ChildState, PI_CHILD_SLOTS};
use crate::view::Diff;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub session_id: String,
    pub uuid: String,
    pub timestamp: String,
    pub parent_uuid: Option<String>,
    pub source_tool_use_id: Option<String>,
}

/// Native evidence that cannot be recovered from a display preview.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Handoff {
    OwnerCommand(Box<str>),
    Incomplete(&'static str),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NormalizedEvent {
    #[serde(flatten)]
    pub event: Event,
    pub meta: Option<Meta>,
    #[serde(default, skip_serializing_if = "crate::view::is_false")]
    pub codex_mirror: bool,
    #[serde(skip)]
    pub(super) handoff: Option<Handoff>,
}

impl From<Event> for NormalizedEvent {
    fn from(event: Event) -> Self {
        Self {
            event,
            meta: None,
            codex_mirror: false,
            handoff: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolCall {
    pub tool_call_id: String,
    pub name: String,
    pub status: String,
    pub input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_part: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolCallUpdate {
    pub tool_call_id: String,
    pub status: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    pub source: String,
    pub kind: String,
    pub context_tokens: Option<i64>,
    pub context_capacity_tokens: Option<i64>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub session_input_tokens: Option<i64>,
    pub session_output_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub cost_completeness: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub question: String,
    pub answer: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Question {
    /// Native Codex results use the question ID, not its text, as the answer key.
    #[serde(skip)]
    pub id: String,
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    UserMessageChunk {
        text: String,
    },
    AgentMessageChunk {
        text: String,
    },
    AgentThoughtChunk {
        text: String,
    },
    AgentThoughtPart {
        text: String,
    },
    ProposedPlan {
        text: String,
    },
    SystemMessage {
        kind: String,
        #[serde(default)]
        text: String,
    },
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCallUpdate),
    ToolDiff(Diff),
    ToolGroup {
        tool_call_id: String,
        group: String,
    },
    SubagentActivity {
        agent_thread_id: String,
        agent_path: String,
        kind: String,
    },
    PiChildResults {
        tool_call_id: String,
        states: [Option<ChildState>; PI_CHILD_SLOTS],
    },
    Elicitation {
        tool_call_id: String,
        questions: Vec<Question>,
    },
    ElicitationResult {
        tool_call_id: String,
        answers: Vec<Answer>,
    },
    HookResult {
        kind: String,
        #[serde(default)]
        hook_event: String,
        hook_name: String,
        #[serde(default)]
        tool_call_id: String,
        exit_code: Option<i64>,
    },
    PermissionDecision {
        hook_event: String,
        tool_call_id: String,
        decision: String,
    },
    Image {
        #[serde(default)]
        role: String,
        #[serde(default)]
        media_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    SessionInfo {
        kind: String,
        value: String,
    },
    TurnStarted,
    TurnEnded {
        duration_ms: Option<i64>,
        reason: String,
    },
    ThreadRolledBack {
        num_turns: i64,
    },
    Usage(Usage),
    QueueOperation {
        operation: String,
        content: Option<String>,
        reason: Option<String>,
    },
    Error {
        message: String,
    },
    Ignored {
        kind: String,
        #[serde(default)]
        raw: String,
    },
    Unknown {
        raw: String,
    },
    Page,
}

impl NormalizedEvent {
    pub fn uuid(&self) -> &str {
        self.meta.as_ref().map_or("", |meta| &meta.uuid)
    }

    pub fn session_id(&self) -> &str {
        self.meta.as_ref().map_or("", |meta| &meta.session_id)
    }

    pub fn timestamp(&self) -> &str {
        self.meta.as_ref().map_or("", |meta| &meta.timestamp)
    }

    pub fn parent_uuid(&self) -> &str {
        self.meta
            .as_ref()
            .and_then(|meta| meta.parent_uuid.as_deref())
            .unwrap_or("")
    }

    pub fn source_tool_use_id(&self) -> &str {
        self.meta
            .as_ref()
            .and_then(|meta| meta.source_tool_use_id.as_deref())
            .unwrap_or("")
    }
}

impl Event {
    pub(super) fn text(&self) -> &str {
        if let Self::UserMessageChunk { text }
        | Self::AgentMessageChunk { text }
        | Self::AgentThoughtChunk { text }
        | Self::AgentThoughtPart { text }
        | Self::SystemMessage { text, .. }
        | Self::ProposedPlan { text }
        | Self::Image {
            text: Some(text), ..
        } = self
        {
            text
        } else {
            ""
        }
    }

    pub(super) fn system_kind(&self) -> &str {
        if let Self::SystemMessage { kind, .. } = self {
            kind
        } else {
            ""
        }
    }

    pub(crate) fn queue_op(&self) -> Option<(&str, Option<&str>)> {
        let Self::QueueOperation {
            operation, content, ..
        } = self
        else {
            return None;
        };
        Some((operation, content.as_deref()))
    }

    pub(super) fn record_label(&self) -> Option<(&str, &str)> {
        let result = if let Self::Ignored { kind, .. } = self {
            ("ignored", kind.as_str())
        } else if let Self::Unknown { .. } = self {
            ("unknown", "")
        } else if let Self::Usage(usage) = self {
            ("usage", usage.kind.as_str())
        } else if let Self::QueueOperation { operation, .. } = self {
            ("queue_operation", operation.as_str())
        } else if let Self::TurnStarted = self {
            ("turn_started", "")
        } else if let Self::ThreadRolledBack { .. } = self {
            ("thread_rolled_back", "")
        } else if let Self::SessionInfo { kind, .. } = self
            && kind == "agent_name"
        {
            ("session_info", kind.as_str())
        } else {
            return None;
        };
        Some(result)
    }
}
