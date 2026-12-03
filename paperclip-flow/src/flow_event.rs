use crate::invalid;
#[cfg(feature = "receiver")]
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Read};

pub(crate) const EVENTS_FILE: &str = "events.jsonl";
const MAX_LINE: u64 = 64 * 1024;

macro_rules! sources {
    ($($variant:ident: $word:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
        #[cfg_attr(feature = "receiver", derive(Deserialize, Serialize))]
        #[cfg_attr(
            feature = "receiver",
            serde(try_from = "String", into = "&'static str")
        )]
        pub(crate) enum Source {
            $($variant),+
        }

        impl Source {
            pub(crate) const ALL: [Self; [$($word),+].len()] = [$(Self::$variant),+];

            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $word),+
                }
            }
        }
    };
}

sources! {
    Linear: "linear",
    Slack: "slack",
}

impl TryFrom<String> for Source {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::try_from(name.as_str())
    }
}

impl TryFrom<&str> for Source {
    type Error = &'static str;

    fn try_from(name: &str) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|source| source.name() == name)
            .ok_or("unknown event source")
    }
}

impl From<Source> for &'static str {
    fn from(source: Source) -> Self {
        source.name()
    }
}

macro_rules! event_results {
    ($($variant:ident: $word:literal),+ $(,)?) => {
        #[derive(Clone, PartialEq)]
        #[cfg_attr(feature = "receiver", derive(Deserialize, Serialize))]
        pub(crate) enum EventResult {
            $(
                #[cfg_attr(feature = "receiver", serde(rename = $word))]
                $variant,
            )+
        }

        impl EventResult {
            pub(crate) fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

event_results! {
    RunStarted: "run_started",
    AddedToRun: "added_to_run",
    Filtered: "filtered",
    Duplicate: "duplicate",
    IgnoredStopped: "ignored_stopped",
    BadSignature: "bad_signature",
    Waking: "waking",
    WakeFailed: "wake_failed",
    WakeUnknown: "wake_unknown",
}

pub(crate) enum Line {
    End,
    Partial,
    Complete,
}

pub(crate) fn read_line(reader: &mut impl BufRead, line: &mut Vec<u8>) -> io::Result<Line> {
    line.clear();
    let count = reader.by_ref().take(MAX_LINE).read_until(b'\n', line)?;
    if count == 0 {
        return Ok(Line::End);
    }
    if line.last() == Some(&b'\n') {
        return Ok(Line::Complete);
    }
    if reader.fill_buf()?.is_empty() {
        return Ok(Line::Partial);
    }
    Err(invalid("event journal line exceeds its limit"))
}
