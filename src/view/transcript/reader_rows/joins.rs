//! Link normalized records to their anchors in a turn.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use view::chip;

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
        event: &NormalizedEvent,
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
                event.session_id().into(),
                matches!(&event.event, Event::ToolCall(call) if call.name == "Skill"),
            ));
        }
        already_present
    }
    pub(super) fn find(
        &self,
        scope: usize,
        (kind, id): Key<'_>,
        event: &NormalizedEvent,
    ) -> Option<P> {
        if id.is_empty() {
            return None;
        }
        let session = event.session_id();
        let needs_skill = kind == Kind::Tool && event.event.system_kind() == "injected";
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

pub(super) fn anchor(event: &NormalizedEvent) -> Option<Key<'_>> {
    if let Event::ToolCall(call) = &event.event {
        return Some((Kind::Tool, &call.tool_call_id));
    }
    match event.event.system_kind() {
        "shell_input" => Some((Kind::Shell, event.uuid())),
        "command" if chip(event.event.text()).is_some() => Some((Kind::Command, event.uuid())),
        _ => None,
    }
}

pub(super) fn references(event: &NormalizedEvent) -> impl Iterator<Item = Key<'_>> {
    let parent = event.parent_uuid();
    let command = (Kind::Command, parent);
    let tool = (Kind::Tool, event.source_tool_use_id());
    let call_id = if let Event::ToolCallUpdate(update) = &event.event {
        Some(update.tool_call_id.as_str())
    } else if let Event::ToolDiff(diff) = &event.event {
        Some(diff.tool_call_id.as_str())
    } else if let Event::ToolGroup { tool_call_id, .. } = &event.event {
        Some(tool_call_id.as_str())
    } else {
        None
    };
    let keys = if let Some(id) = call_id {
        [Some((Kind::Tool, id)), None]
    } else {
        match event.event.system_kind() {
            "shell_output" => [Some((Kind::Shell, parent)), None],
            "command_output" => [Some(command), None],
            "skill_body" => [Some(command), Some(tool)],
            "injected"
                if !["<system-reminder>", "<local-command-caveat>"]
                    .iter()
                    .any(|prefix| event.event.text().trim_start().starts_with(prefix)) =>
            {
                [Some(command), Some(tool)]
            }
            _ => [None, None],
        }
    };
    keys.into_iter().flatten().filter(|(_, id)| !id.is_empty())
}

pub(super) fn starts_scope(event: &Event, saw_tool: bool) -> bool {
    matches!(event, Event::Page | Event::TurnStarted)
        || saw_tool && matches!(event, Event::UserMessageChunk { .. })
}

pub(super) fn is_tool_event(event: &Event) -> bool {
    matches!(
        event,
        Event::ToolCall(_) | Event::ToolCallUpdate(_) | Event::ToolDiff(_)
    )
}
