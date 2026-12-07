//! Agent turn state shared by hook reports, screen reads, and stored rows.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentState {
    Working,
    Waiting {
        kind: Option<WaitKind>,
        detail: Option<String>,
    },
    Done {
        reply: Option<String>,
        by_owner: bool,
    },
    Failed(Option<String>),
    /// The screen shows an idle prompt. A stored idle observation reads as `done`.
    Idle,
}

impl AgentState {
    pub const DONE: Self = Self::Done {
        reply: None,
        by_owner: false,
    };

    pub fn waiting(kind: Option<WaitKind>) -> Self {
        Self::Waiting { kind, detail: None }
    }

    /// SQL and the listing wire keep the Program Status Protocol's state words.
    pub fn as_sql(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting { .. } => "blocked",
            Self::Done { .. } | Self::Idle => "done",
            Self::Failed(_) => "error",
        }
    }

    pub fn from_sql(state: &str, kind: Option<WaitKind>, detail: Option<String>) -> Option<Self> {
        match state {
            "working" => Some(Self::Working),
            "blocked" => Some(Self::Waiting { kind, detail }),
            "done" => Some(Self::DONE),
            "error" => Some(Self::Failed(detail)),
            _ => None,
        }
    }

    pub fn from_wire(value: &serde_json::Value) -> Option<Self> {
        Self::from_sql(value.as_str()?, None, None)
    }

    pub fn kind(&self) -> Option<WaitKind> {
        match self {
            Self::Waiting { kind, .. } => *kind,
            Self::Working | Self::Done { .. } | Self::Failed(_) | Self::Idle => None,
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Waiting { detail, .. } | Self::Failed(detail) => detail.as_deref(),
            Self::Working | Self::Done { .. } | Self::Idle => None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self, Self::Working | Self::Waiting { .. })
    }

    pub fn same_report(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
            || matches!(
                (self, other),
                (Self::Done { .. }, Self::Idle) | (Self::Idle, Self::Done { .. })
            )
    }
}

impl Serialize for AgentState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_sql())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WaitKind {
    Permission,
    Question,
    Auth,
}

impl WaitKind {
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
        }
    }

    pub fn from_sql(kind: &str) -> Option<Self> {
        match kind {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "auth" => Some(Self::Auth),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Hook,
    Host,
    Screen,
}

impl Source {
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Hook => "hook",
            Self::Host => "host",
            Self::Screen => "screen",
        }
    }

    pub fn from_sql(source: &str) -> Option<Self> {
        match source {
            "hook" => Some(Self::Hook),
            "host" => Some(Self::Host),
            "screen" => Some(Self::Screen),
            _ => None,
        }
    }
}
