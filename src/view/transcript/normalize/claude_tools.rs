//! Claude tool payloads and saved structured patches, with the provider's validation.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::claude_meta::{event, unknown};
use super::native_json::{Fields, object};
use super::{
    Answer, Event, Meta, NormalizedEvent, Question, QuestionOption, SnapshotError, ToolCall,
    ToolCallUpdate, Work,
};
use serde_json::Value;

fn add_unknown(
    line: &[u8],
    meta: &Option<Meta>,
    events: &mut Vec<NormalizedEvent>,
    has_unknown: &mut bool,
) {
    if !*has_unknown {
        events.push(unknown(line, meta));
        *has_unknown = true;
    }
}

pub(super) fn call(
    block: &Value,
    meta: &Option<Meta>,
    events: &mut Vec<NormalizedEvent>,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let name = block.text("name");
    let id = block.text("id");
    if name == "AskUserQuestion" {
        events.push(event(
            meta,
            Event::Elicitation {
                tool_call_id: id,
                questions: questions(block.get("input"), work)?,
            },
        ));
    } else {
        let input = block.get("input").cloned().unwrap_or_default();
        let group_part = super::groups::claude_part(&name, object(&input));
        events.push(event(
            meta,
            Event::ToolCall(ToolCall {
                tool_call_id: id,
                name,
                input,
                status: "pending".into(),
                group: group_part.map(|_| super::groups::READ_SEARCH.into()),
                group_part: group_part.map(str::to_owned),
            }),
        ));
    }
    Ok(())
}

fn questions(input: Option<&Value>, work: &mut dyn Work) -> Result<Vec<Question>, SnapshotError> {
    let Some(items) = input
        .and_then(object)
        .and_then(|obj| obj.array("questions"))
    else {
        return Ok(Vec::new());
    };
    let mut questions = Vec::new();
    for item in items {
        work.check()?;
        let Some(item) = object(item) else {
            continue;
        };
        let mut options = Vec::new();
        if let Some(items) = item.array("options") {
            for option in items {
                work.check()?;
                if let Some(option) = object(option) {
                    options.push(QuestionOption {
                        label: option.text("label"),
                        description: option.text("description"),
                    });
                }
            }
        }
        questions.push(Question {
            question: item.text("question"),
            header: item.text("header"),
            multi_select: item.boolean("multiSelect").unwrap_or(false),
            options,
        });
    }
    Ok(questions)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keep provider block context explicit at the tool-result boundary."
)]
pub(super) fn result(
    block: &Value,
    rec: &Value,
    meta: &Option<Meta>,
    line: &[u8],
    result_count: usize,
    events: &mut Vec<NormalizedEvent>,
    has_unknown: &mut bool,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let result = rec.object("toolUseResult");
    if let Some(answers) = result.as_ref().and_then(|result| result.object("answers")) {
        let mut values = Vec::new();
        for (question, raw) in answers.fields() {
            work.check()?;
            if let Some(answer) = raw.as_str() {
                values.push(Answer {
                    question: question.into(),
                    answer: answer.into(),
                });
            }
        }
        events.push(event(
            meta,
            Event::ElicitationResult {
                tool_call_id: block.text("tool_use_id"),
                answers: values,
            },
        ));
        return Ok(());
    }
    let mut text = block.optional_text("content").unwrap_or_default();
    if let Some(parts) = block.array("content") {
        for part in parts {
            work.check()?;
            if let Some(part) = object(part)
                && part.text("type") == "text"
            {
                text.push_str(&part.text("text"));
            }
        }
    }
    let failed = block.boolean("is_error") == Some(true);
    let id = block.text("tool_use_id");
    let task_id = result
        .as_ref()
        .and_then(|result| result.object("task"))
        .and_then(|task| task.optional_text("id"));
    events.push(event(
        meta,
        Event::ToolCallUpdate(ToolCallUpdate {
            tool_call_id: id.clone(),
            status: (if failed { "failed" } else { "completed" }).into(),
            content: text,
            task_id,
            ..ToolCallUpdate::default()
        }),
    ));
    if !failed && let Some(result) = result {
        match patch(result, &id, result_count, work)? {
            Ok(Some((path, hunks))) => events.push(event(
                meta,
                Event::ToolDiff(crate::view::Diff {
                    tool_call_id: id,
                    path,
                    hunks,
                    old_path: None,
                }),
            )),
            Err(()) => add_unknown(line, meta, events, has_unknown),
            Ok(None) => (),
        }
    }
    Ok(())
}

type Patch = Result<Option<(String, Vec<crate::view::DiffHunk>)>, ()>;

// This reads the saved patch. It never computes a diff or changes the Rust diff/view owners.
fn patch(
    result: &Value,
    id: &str,
    result_count: usize,
    work: &mut dyn Work,
) -> Result<Patch, SnapshotError> {
    let Some(raw) = result
        .get("structuredPatch")
        .filter(|value| !value.is_null())
    else {
        return Ok(Ok(None));
    };
    let Some(items) = raw.as_array() else {
        return Ok(Err(()));
    };
    if items.is_empty() {
        return Ok(Ok(None));
    }
    let path = result.text("filePath");
    if result_count != 1 || id.is_empty() || path.is_empty() {
        return Ok(Err(()));
    }
    let mut hunks = Vec::new();
    for raw in items {
        work.check()?;
        let Some(obj) = object(raw) else {
            return Ok(Err(()));
        };
        let Some(lines) = obj.array("lines") else {
            return Ok(Err(()));
        };
        let mut text = Vec::new();
        let mut old_count = 0i64;
        let mut new_count = 0i64;
        for line in lines {
            work.check()?;
            let Some(line) = line.as_str() else {
                return Ok(Err(()));
            };
            if line.is_empty() || line.contains(['\r', '\n']) {
                return Ok(Err(()));
            }
            match line.as_bytes()[0] {
                b' ' => {
                    old_count += 1;
                    new_count += 1;
                }
                b'-' => old_count += 1,
                b'+' => new_count += 1,
                b'\\' if line == "\\ No newline at end of file" => (),
                _ => return Ok(Err(())),
            }
            text.push(line.into());
        }
        let (Some(old_start), Some(old_lines), Some(new_start), Some(new_lines)) = (
            obj.token("oldStart"),
            obj.token("oldLines"),
            obj.token("newStart"),
            obj.token("newLines"),
        ) else {
            return Ok(Err(()));
        };
        if old_count != old_lines || new_count != new_lines {
            return Ok(Err(()));
        }
        hunks.push(crate::view::DiffHunk {
            old_start,
            old_lines,
            new_start,
            new_lines,
            lines: text,
        });
    }
    Ok(Ok(Some((path, hunks))))
}
