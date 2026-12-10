//! Session and question state belongs to each reader of a log.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::codex_facts::{Action, Fact};
use super::codex_questions::QuestionOutput;
use super::{Event, NormalizedEvent};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(crate) struct ReaderContext {
    session_id: String,
    questions: HashMap<String, Vec<String>>,
    non_question_calls: HashSet<String>,
    output_was_mirror: HashMap<String, bool>,
    spawn_calls: HashSet<String>,
}

impl ReaderContext {
    pub(crate) fn project(&mut self, mut fact: Fact<'_>) -> Vec<NormalizedEvent> {
        if let Some(meta) = &mut fact.meta {
            if !meta.session_id.is_empty() {
                self.session_id.clone_from(&meta.session_id);
            }
            meta.session_id.clone_from(&self.session_id);
        }
        let mut events = Vec::new();
        for action in std::mem::take(&mut fact.actions) {
            match action {
                Action::Event(event) => {
                    if matches!(event.event, Event::TurnStarted) {
                        self.output_was_mirror.clear();
                        self.spawn_calls.clear();
                    }
                    if let Event::ToolCall(call) = &event.event {
                        if !call.tool_call_id.is_empty() {
                            self.non_question_calls.insert(call.tool_call_id.clone());
                        }
                        if call.name == "spawn_agent" {
                            self.spawn_calls.insert(call.tool_call_id.clone());
                        }
                    }

                    events.push(event);
                }
                Action::Open {
                    call_id,
                    ids,
                    event,
                } => {
                    self.questions.insert(call_id, ids);
                    events.push(event);
                }
                Action::Output {
                    call_id,
                    question,
                    mut event,
                    tail,
                } => {
                    let mirrored = event.codex_mirror;
                    if self
                        .output_was_mirror
                        .get(&call_id)
                        .is_some_and(|previous| *previous || mirrored)
                    {
                        events.push(fact.ignored(&fact.source_kind));
                        continue;
                    }

                    let ids = self.questions.remove(&call_id);
                    let known_non_question = self.non_question_calls.remove(&call_id);
                    self.output_was_mirror.insert(call_id.clone(), mirrored);

                    match question {
                        QuestionOutput::Accepted if ids.is_some() => {
                            events.push(fact.ignored("question_accepted"));
                        }
                        QuestionOutput::SwarmAnswers(answers) if !known_non_question => {
                            events.push(
                                Event::ElicitationResult {
                                    tool_call_id: call_id,
                                    answers,
                                }
                                .into(),
                            );
                        }
                        QuestionOutput::Answers(mut answers) => {
                            if let Some(ids) = ids {
                                answers.sort_by_key(|answer| {
                                    ids.iter()
                                        .position(|id| *id == answer.question)
                                        .unwrap_or(ids.len())
                                });
                            }
                            events.push(
                                Event::ElicitationResult {
                                    tool_call_id: call_id,
                                    answers,
                                }
                                .into(),
                            );
                        }
                        QuestionOutput::None
                        | QuestionOutput::Accepted
                        | QuestionOutput::SwarmAnswers(_) => {
                            if self.spawn_calls.remove(&call_id)
                                && let Event::ToolCallUpdate(update) = &mut event.event
                                && let Ok(output) = serde_json::from_str::<Value>(&update.content)
                            {
                                update.agent_thread_id =
                                    output["agent_id"].as_str().map(str::to_owned);
                            }
                            events.push(event);
                            events.extend(tail);
                        }
                    }
                }
            }
        }
        for event in &mut events {
            event.meta.clone_from(&fact.meta);
        }
        events
    }
}
