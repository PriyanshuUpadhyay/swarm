//! Native Codex question payloads retain source order until a reader knows the call order.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::native_json::{Fields, object};
use super::{Answer, Question, QuestionOption};
use serde_json::Value;

#[derive(Debug)]
pub(super) enum QuestionOutput {
    None,
    Accepted,
    Answers(Vec<Answer>),
}

pub(super) fn media_type(part: &Value) -> String {
    let media = part.text("media_type");
    if !media.is_empty() {
        return media;
    }
    let url = part.text("image_url");
    let Some(rest) = url.strip_prefix("data:") else {
        return String::new();
    };
    rest.find([';', ','])
        .map(|end| rest[..end].to_owned())
        .unwrap_or_default()
}

pub(super) fn questions(raw: &Value) -> (Vec<Question>, Vec<String>) {
    let items = object(raw)
        .and_then(|obj| obj.array("questions"))
        .unwrap_or_default();
    let mut questions = Vec::new();
    let mut ids = Vec::new();
    for raw in items {
        let Some(item) = object(raw) else {
            ids.push(String::new());
            continue;
        };
        ids.push(item.text("id"));
        let mut options = Vec::new();
        for raw in item.array("options").unwrap_or_default() {
            if let Some(label) = raw.as_str() {
                options.push(QuestionOption {
                    label: label.into(),
                    description: String::new(),
                });
            } else if let Some(option) = object(raw) {
                options.push(QuestionOption {
                    label: option.text("label"),
                    description: option.text("description"),
                });
            }
        }
        let text = item.text("question");
        questions.push(Question {
            question: if text.is_empty() {
                item.text("title")
            } else {
                text
            },
            header: item.text("header"),
            multi_select: item
                .boolean("multi_select")
                .or_else(|| item.boolean("multiSelect"))
                .unwrap_or(false),
            options,
        });
    }
    // OLD stores newline-joined IDs, including an empty entry for an empty list.
    let ids = ids.join("\n").split('\n').map(str::to_owned).collect();
    (questions, ids)
}

pub(super) fn reply(text: &str) -> Option<(String, Vec<Answer>)> {
    let text = text.trim_end_matches([' ', '\t', '\r', '\n']);
    let body = text
        .strip_prefix("<send_user_message_question_reply>")
        .and_then(|text| text.strip_suffix("</send_user_message_question_reply>"))?;
    let Ok(raw) = serde_json::from_str::<Value>(body) else {
        return None;
    };
    let items = if raw.is_object() {
        std::slice::from_ref(&raw)
    } else {
        raw.as_array()?
    };
    if items.is_empty() {
        return None;
    }
    let mut call_id = String::new();
    let mut answers = Vec::new();
    for raw in items {
        let item = object(raw)?;
        let encoded_id = item.text("questionItemId");
        let Ok(id) = serde_json::from_str::<Value>(&encoded_id) else {
            return None;
        };
        let id = id[1].as_str()?;
        if call_id.is_empty() {
            call_id = id.into();
        }
        answers.push(Answer {
            question: item.text("question"),
            answer: item.text("answer"),
        });
    }
    Some((call_id, answers))
}

pub(super) fn output(text: &str) -> QuestionOutput {
    if text == "{\"accepted\":true}" {
        return QuestionOutput::Accepted;
    }
    if !text.starts_with("{\"answers\":") {
        return QuestionOutput::None;
    }
    if let Some(pairs) = crate::question::parse_answers_json(text) {
        return QuestionOutput::Answers(
            pairs
                .into_iter()
                .map(|(question, answer)| Answer { question, answer })
                .collect(),
        );
    }
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return QuestionOutput::None;
    };
    let Some(record) = object(&raw) else {
        return QuestionOutput::None;
    };
    if record.fields().count() != 1 {
        return QuestionOutput::None;
    }
    let Some(answers) = record.object("answers") else {
        return QuestionOutput::None;
    };
    let mut result = Vec::new();
    for (id, raw) in answers.fields() {
        let Some(picked) = object(raw).and_then(|obj| obj.array("answers")) else {
            return QuestionOutput::None;
        };
        let mut parts = Vec::new();
        for raw in picked {
            let Some(text) = raw.as_str() else {
                return QuestionOutput::None;
            };
            parts.push(text);
        }
        result.push(Answer {
            question: id.to_owned(),
            answer: parts.join("\n"),
        });
    }
    QuestionOutput::Answers(result)
}
