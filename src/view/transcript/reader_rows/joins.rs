//! Link normalized records to their anchors in a turn.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use view::{chip, meta, string};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Tool,
    Command,
    Shell,
    Agent,
}
pub(super) type Key<'a> = (Kind, &'a str);

type Anchors<P> = HashMap<String, Vec<(P, String, bool)>>;

#[derive(Clone)]
pub(super) struct JoinIndex<P>(HashMap<(usize, Kind), Anchors<P>>);

impl<P: Copy + PartialEq> JoinIndex<P> {
    pub(super) fn new() -> Self {
        Self(HashMap::new())
    }
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }
    pub(super) fn insert(
        &mut self,
        scope: usize,
        (kind, id): Key<'_>,
        at: P,
        event: &Value,
    ) -> bool {
        let items = self
            .0
            .entry((scope, kind))
            .or_default()
            .entry(id.to_owned())
            .or_default();
        let already_present = !items.is_empty();
        if kind != Kind::Agent || !items.iter().any(|(position, _, _)| *position == at) {
            items.push((
                at,
                meta(event, "session_id").into(),
                string(event, "name") == "Skill",
            ));
        }
        already_present
    }
    pub(super) fn find(&self, scope: usize, (kind, id): Key<'_>, event: &Value) -> Option<P> {
        if id.is_empty() {
            return None;
        }
        let session = meta(event, "session_id");
        let needs_skill = kind == Kind::Tool
            && string(event, "type") == "system_message"
            && string(event, "kind") == "injected";
        let mut matches =
            self.0
                .get(&(scope, kind))?
                .get(id)?
                .iter()
                .filter(|(_, owner, skill)| {
                    (session.is_empty() || owner.is_empty() || session == owner)
                        && (!needs_skill || *skill)
                });
        let (first, _, _) = matches.next()?;
        matches.next().is_none().then_some(*first)
    }
}

pub(super) fn anchor(event: &Value) -> Option<Key<'_>> {
    match (string(event, "type"), string(event, "kind")) {
        ("tool_call", _) => Some((Kind::Tool, string(event, "tool_call_id"))),
        ("system_message", "shell_input") => Some((Kind::Shell, meta(event, "uuid"))),
        ("system_message", "command") if chip(string(event, "text")).is_some() => {
            Some((Kind::Command, meta(event, "uuid")))
        }
        _ => None,
    }
}

pub(super) fn references(event: &Value) -> impl Iterator<Item = Key<'_>> {
    let command = || (Kind::Command, meta(event, "parent_uuid"));
    let tool = || (Kind::Tool, meta(event, "source_tool_use_id"));
    let keys = match (string(event, "type"), string(event, "kind")) {
        ("tool_call_update" | "tool_diff" | "tool_group", _) => {
            [Some((Kind::Tool, string(event, "tool_call_id"))), None]
        }
        ("system_message", "shell_output") => {
            [Some((Kind::Shell, meta(event, "parent_uuid"))), None]
        }
        ("system_message", "command_output") => [Some(command()), None],
        ("system_message", "skill_body") => [Some(command()), Some(tool())],
        ("system_message", "injected")
            if !["<system-reminder>", "<local-command-caveat>"]
                .iter()
                .any(|prefix| string(event, "text").trim_start().starts_with(prefix)) =>
        {
            [Some(command()), Some(tool())]
        }
        _ => [None, None],
    };
    keys.into_iter().flatten().filter(|(_, id)| !id.is_empty())
}

pub(super) fn starts_scope(kind: &str, saw_tool: bool) -> bool {
    matches!(kind, "page" | "turn_started") || kind == "user_message_chunk" && saw_tool
}

pub(super) fn is_tool_event(kind: &str) -> bool {
    matches!(kind, "tool_call" | "tool_call_update" | "tool_diff")
}
