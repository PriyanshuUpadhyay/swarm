//! The manual file can show incomplete history. Automatic recovery must not act on it.
use super::*;
use crate::view::ToolState;
use view::RowKind;
use view::event::{Answer, Handoff, Question};

impl ReaderRows {
    /// Joined rows before display folds and byte anchors.
    pub fn unfolded_rows(&self) -> Vec<Row> {
        self.handoff_rows(false).0
    }

    pub fn recovery_rows(&self) -> Result<Vec<Row>, &'static str> {
        if let Some(reason) = self.recovery_issue() {
            return Err(reason);
        }

        let (mut rows, issue) = self.handoff_rows(true);
        if let Some(reason) = issue {
            return Err(reason);
        }
        for row in &mut rows {
            record_progress(row)?;
        }
        Ok(rows)
    }

    fn recovery_issue(&self) -> Option<&'static str> {
        if !self.pending_queue.is_empty() {
            return Some("The transcript has queued input. Check it before resuming.");
        }

        let mut undelivered = HashMap::new();
        for record in self.records.values() {
            let event = &record.event.event;
            if let Some(Handoff::Incomplete(reason)) = &record.event.handoff {
                return Some(reason);
            }

            if matches!(event, Event::Unknown { .. }) {
                return Some("The transcript has an unreadable record. Check it before resuming.");
            }
            if matches!(event, Event::Image { .. }) {
                return Some(
                    "The history includes images. Resume manually with the original attachments.",
                );
            }

            // Dequeue and remove only record that input left Claude's queue. Require a
            // matching user message or human attachment, unless the owner pulled it back.
            let session = record.event.session_id();
            let received = match event.queue_op() {
                Some(("enqueue", Some(text))) if !text.trim().is_empty() => {
                    if view::queue::is_owner(text) {
                        *undelivered.entry((session, text)).or_insert(0usize) += 1;
                    }
                    continue;
                }
                Some(("enqueue", _)) => {
                    return Some(
                        "A queued message has no readable content. Check the original transcript.",
                    );
                }

                Some(("popAll", Some(text))) => text,
                _ if matches!(event, Event::UserMessageChunk { .. })
                    || matches!(event.system_kind(), "queued_prompt" | "swarm_ring") =>
                {
                    event.text()
                }
                _ => continue,
            };

            let key = (session, received);
            if let Some(count) = undelivered.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    undelivered.remove(&key);
                }
            }
        }
        (!undelivered.is_empty()).then_some(
            "A queued owner message has no matching delivery. Check the original transcript.",
        )
    }

    fn handoff_rows(&self, automatic: bool) -> (Vec<Row>, Option<&'static str>) {
        let records = self.records.values().cloned().collect::<Vec<_>>();
        let mut rows = if automatic {
            match project::recovery(&records, self.start > 0, self.is_codex) {
                Ok(rows) => rows,
                Err(reason) => return (Vec::new(), Some(reason)),
            }
        } else {
            project::project(&records, self.start > 0, self.is_codex, None)
        };
        let sources: HashMap<_, _> = records.iter().map(|r| (r.source_id.as_str(), r)).collect();
        let mut open = HashMap::new();
        let mut issue = None;

        for row in &mut rows {
            let source = sources[row.anchor_source_id.as_str()];
            let session = source.event.session_id();

            if let Some(Handoff::OwnerCommand(command)) = &source.event.handoff
                && automatic
            {
                row.body = RowKind::User.into();
                row.text = command.to_string();
                continue;
            }

            if let Event::Elicitation {
                tool_call_id,
                questions,
            } = &source.event.event
            {
                row.handoff_note = Some(question_text(questions).into());
                if open
                    .insert((session, tool_call_id), questions.as_slice())
                    .is_some()
                {
                    issue =
                        Some("Two owner questions share a call ID. Check the original transcript.");
                }
            }

            if let Event::ElicitationResult {
                tool_call_id,
                answers,
            } = &source.event.event
                && source.event.handoff.is_none()
            {
                let questions = open.remove(&(session, tool_call_id)).unwrap_or_default();
                let (text, complete) = answer_text(questions, answers);
                row.handoff_note = Some(text.into());
                if !complete {
                    issue = Some(
                        "Cannot match all owner answers to their questions. Check the original transcript.",
                    );
                }
            }

            if row.kind() == RowKind::User
                && (row.text.trim().is_empty()
                    || row
                        .source_ids
                        .iter()
                        .any(|id| truncated(sources[id.as_str()])))
            {
                issue =
                    Some("A delivered owner message is incomplete. Check the original transcript.");
            }

            if let Event::ToolCall(call) = &source.event.event
                && (row.kind() == RowKind::ProposedPlan
                    || automatic && row.kind() == RowKind::TodoList)
            {
                issue = checklist_result(row, &sources, &call.name).or(issue);
            }
        }

        if !open.is_empty() {
            issue = Some("A question has no recorded owner answer. Check it before resuming.");
        }
        (rows, issue)
    }
}

// The projector joins plan decisions and checklist updates by source ID without a result row.
fn checklist_result(
    row: &mut Row,
    sources: &HashMap<&str, &Record>,
    name: &str,
) -> Option<&'static str> {
    let decision = row.source_ids.iter().rev().find_map(|id| {
        let record = sources.get(id.as_str())?;
        let Event::ToolCallUpdate(update) = &record.event.event else {
            return None;
        };
        Some((record, update))
    });

    if row.kind() == RowKind::TodoList {
        if decision.is_none_or(|(_, update)| update.status != "completed") {
            return Some("A checklist update did not report completion. Check it before resuming.");
        }
        row.handoff_note = Some(progress(name));
        return None;
    }

    let Some((record, update)) = decision else {
        return Some("A plan is awaiting the owner's decision.");
    };

    if truncated(record) {
        row.detail = Some(
            "Incomplete decision. Check the original transcript with the owner before acting."
                .into(),
        );
        return Some("A plan decision was cut short. Check the original transcript.");
    }

    row.detail = Some(update.content.clone());
    (update.status != "completed" || update.content.trim().is_empty())
        .then_some("The plan decision could not be verified. Check it with the owner.")
}

fn truncated(record: &Record) -> bool {
    record.text_preview.as_ref().is_some_and(|p| p.is_truncated)
}

fn question_text(questions: &[Question]) -> String {
    let mut lines = Vec::new();
    for q in questions {
        if !q.header.is_empty() {
            lines.push(format!("Header: {}", q.header));
        }
        lines.push(if q.id.is_empty() {
            format!("Question: {}", q.question)
        } else {
            format!("Question [{}]: {}", q.id, q.question)
        });

        if !q.options.is_empty() {
            lines.push(if q.multi_select {
                "Options (multiple allowed, not selections):".into()
            } else {
                "Options (not selections):".into()
            });
        }

        for option in &q.options {
            lines.push(if option.description.is_empty() {
                option.label.clone()
            } else {
                format!("{}: {}", option.label, option.description)
            });
        }
    }
    lines.join("\n")
}

fn answer_text(questions: &[Question], answers: &[Answer]) -> (String, bool) {
    let mut keys = HashMap::new();
    for q in questions {
        let key = if q.id.is_empty() { &q.question } else { &q.id };
        keys.insert(key.as_str(), q.question.as_str());
    }

    let mut complete = !questions.is_empty() && questions.len() == answers.len();
    let mut lines = Vec::new();
    for answer in answers {
        // Legacy Pi and AGY single-choice replies have no key. Never guess a batch order.
        let key = if answer.question.is_empty() && questions.len() == 1 {
            keys.keys().next().copied().unwrap_or_default()
        } else {
            &answer.question
        };
        let question = keys.remove(key);
        complete &=
            question.is_some_and(|q| !q.trim().is_empty()) && !answer.answer.trim().is_empty();

        if let Some(text) = question.filter(|text| *text != key) {
            lines.push(format!("Question [{key}]: {text}"));
        } else if !key.is_empty() {
            lines.push(format!("Question: {key}"));
        }
        lines.push(format!("Owner answer: {}", answer.answer));
    }
    (lines.join("\n"), complete)
}

// Arguments and output can contain private data and untrusted instructions.
fn progress(name: &str) -> Box<str> {
    format!("Progress: {name} reported completion. Do not repeat this action. Verify its effects or ask the owner if unclear.").into()
}

fn record_progress(row: &mut Row) -> Result<(), &'static str> {
    if let Some(tool) = row.tool() {
        match tool.state {
            ToolState::Waiting => return Err("A tool may still be running. Check its status."),
            ToolState::Unreported => return Err("A tool result is missing. Check the transcript."),

            ToolState::Failed => return Err("A tool failed. Check for partial changes."),
            ToolState::Interrupted => return Err("A tool was interrupted. Check its effects."),
            ToolState::Finished => {}
        }

        if tool.name.is_empty()
            || !tool
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err("Cannot identify a completed tool. Check the transcript before resuming.");
        }

        row.handoff_note = Some(progress(&tool.name));
    } else if matches!(row.kind(), RowKind::ToolResult | RowKind::Diff) {
        return Err("A tool result has no matching call. Check the transcript before resuming.");
    } else if row.kind() == RowKind::Subagent {
        return Err("Check delegated work before resuming. A subagent may have taken action.");
    } else if row.kind() == RowKind::Shell {
        return Err("Check the shell command and its effects before resuming.");
    }
    Ok(())
}
