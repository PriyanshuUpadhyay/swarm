//! Native Codex question payloads retain source order until a reader knows the call order.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::native_json::{
    Fields, object, parse_elicitation_answers, parse_question_item, question_values,
};
use super::{Answer, Question};
use serde_json::Value;

#[derive(Debug)]
pub(super) enum QuestionOutput {
    None,
    Accepted,
    Answers(Vec<Answer>),
    SwarmAnswers(Vec<Answer>),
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
    let Some(obj) = object(raw) else {
        return (Vec::new(), vec![String::new()]);
    };

    let items = question_values(obj);

    let mut questions = Vec::new();
    let mut ids = Vec::new();
    for raw in items {
        let Some(item) = object(raw) else {
            ids.push(String::new());
            continue;
        };
        let question = parse_question_item(item);
        ids.push(question.id.clone());
        questions.push(question);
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

fn unwrap_mcp_text_content(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if !trimmed.starts_with('[') {
        return None;
    }

    let items: Value = serde_json::from_str(trimmed).ok()?;
    let list = items.as_array()?;
    let mut joined = String::new();
    for item in list {
        if let Some(obj) = object(item)
            && obj.text("type") == "text"
        {
            joined.push_str(&obj.text("text"));
        }
    }

    (!joined.is_empty()).then_some(joined)
}

pub(super) fn output(text: &str) -> QuestionOutput {
    if text == "{\"accepted\":true}" {
        return QuestionOutput::Accepted;
    }

    if let Some(unwrapped) = unwrap_mcp_text_content(text)
        && let Some(answers) = parse_elicitation_answers(&unwrapped)
    {
        return QuestionOutput::SwarmAnswers(answers);
    }

    if !text.starts_with("{\"answers\":") {
        return QuestionOutput::None;
    }
    if let Some(answers) = parse_elicitation_answers(text) {
        return QuestionOutput::SwarmAnswers(answers);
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
