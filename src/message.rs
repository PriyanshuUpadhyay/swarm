//! Stored message, routing, and notice vocabulary. Unknown message and notice kinds are open to callers.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::str_enum;
use serde::Serialize;
use std::fmt::{self, Display};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Ask,
    Note,
    Summary,
    WrapUp,
    Board(String),
    Relay { to: String },
    Unconfirmed(i64),
    Stall { what: StallKind, seq: i64 },
    Other(String),
}

impl Kind {
    pub fn parse(name: &str) -> Self {
        match name {
            "ask" => return Self::Ask,
            "note" => return Self::Note,
            "summary" => return Self::Summary,
            "wrap-up" => return Self::WrapUp,
            _ => {}
        }
        let Some((tag, payload)) = name.split_once(':') else {
            return Self::Other(name.to_owned());
        };
        match tag {
            "board" => Self::Board(payload.to_owned()),
            "relay" => Self::Relay {
                to: payload.to_owned(),
            },
            "unconfirmed" => {
                sequence(payload).map_or_else(|| Self::Other(name.to_owned()), Self::Unconfirmed)
            }
            "stall" => {
                if let Some((what, seq)) = payload.split_once(':')
                    && let (Some(what), Some(seq)) = (StallKind::parse(what), sequence(seq))
                {
                    return Self::Stall { what, seq };
                }
                Self::Other(name.to_owned())
            }
            _ => Self::Other(name.to_owned()),
        }
    }
}

/// A non-canonical spelling (such as a leading zero) remains Other, not a rewritten seq.
fn sequence(text: &str) -> Option<i64> {
    let seq = text.parse::<i64>().ok()?;
    (seq.to_string() == text).then_some(seq)
}

impl std::str::FromStr for Kind {
    type Err = std::convert::Infallible;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Ok(Self::parse(name))
    }
}

impl Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ask => f.write_str("ask"),
            Self::Note => f.write_str("note"),
            Self::Summary => f.write_str("summary"),
            Self::WrapUp => f.write_str("wrap-up"),
            Self::Board(event) => write!(f, "board:{event}"),
            Self::Relay { to } => write!(f, "relay:{to}"),
            Self::Unconfirmed(seq) => write!(f, "unconfirmed:{seq}"),
            Self::Stall { what, seq } => write!(f, "stall:{what}:{seq}"),
            Self::Other(name) => f.write_str(name),
        }
    }
}

impl Serialize for Kind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

str_enum::str_enum!(
    /// What stalled a child (ADR 0041).
    pub enum StallKind {
        Unacked = "unacked",
        Silent = "silent",
        Error = "error",
    }
);

str_enum::str_enum!(
    #[derive(clap::ValueEnum)]
    pub enum TalkMode {
        Open = "open",
        Lane = "lane",
        Relay = "relay",
    }
);

str_enum::str_enum!(
    /// What the last ring proved (ADR 0041).
    pub enum Delivery {
        Hook = "hook",
        Screen = "screen",
        Seen = "seen",
        Unconfirmed = "unconfirmed",
        Unchecked = "unchecked",
    }
);

/// The owner HUD uses the same text as the notice store (ADR 0147).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    Done,
    /// A reply or a board decision that waits for the owner.
    Asks,
    Failed,
    Waiting,
    /// The Settings test notice, which checks macOS delivery.
    Test,
    Other(String),
}

impl NoticeKind {
    pub fn parse(name: String) -> Self {
        [
            Self::Done,
            Self::Asks,
            Self::Failed,
            Self::Waiting,
            Self::Test,
        ]
        .into_iter()
        .find(|kind| kind.as_sql() == name)
        .unwrap_or(Self::Other(name))
    }

    pub fn as_sql(&self) -> &str {
        match self {
            Self::Done => "done",
            Self::Asks => "asks",
            Self::Failed => "failed",
            Self::Waiting => "waiting",
            Self::Test => "test",
            Self::Other(name) => name,
        }
    }
}

impl Serialize for NoticeKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_sql())
    }
}
