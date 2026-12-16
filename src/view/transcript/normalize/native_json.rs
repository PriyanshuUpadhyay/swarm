//! Shared access to the provider log fields. Only normalized events cross this boundary.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use serde_json::Value;

pub(super) fn object(value: &Value) -> Option<&Value> {
    value.is_object().then_some(value)
}

pub(super) trait Fields {
    fn text(&self, key: &str) -> String;
    fn optional_text(&self, key: &str) -> Option<String>;
    fn strings(&self, key: &str) -> Option<Vec<String>>;
    fn command(&self, key: &str) -> Option<String>;
    fn object(&self, key: &str) -> Option<&Value>;
    fn array(&self, key: &str) -> Option<&[Value]>;
    fn integer(&self, key: &str) -> Option<i64>;
    fn token(&self, key: &str) -> Option<i64>;
    fn boolean(&self, key: &str) -> Option<bool>;
    fn fields(&self) -> impl Iterator<Item = (&str, &Value)>;
}

impl Fields for Value {
    fn text(&self, key: &str) -> String {
        self.optional_text(key).unwrap_or_default()
    }
    fn optional_text(&self, key: &str) -> Option<String> {
        self[key].as_str().map(str::to_owned)
    }
    fn strings(&self, key: &str) -> Option<Vec<String>> {
        self.array(key)?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect()
    }
    fn command(&self, key: &str) -> Option<String> {
        self.optional_text(key)
            .or_else(|| self.strings(key).map(|parts| parts.join(" ")))
    }
    fn object(&self, key: &str) -> Option<&Value> {
        object(&self[key])
    }
    fn array(&self, key: &str) -> Option<&[Value]> {
        self[key].as_array().map(Vec::as_slice)
    }
    fn integer(&self, key: &str) -> Option<i64> {
        self[key].as_i64()
    }
    fn token(&self, key: &str) -> Option<i64> {
        self.integer(key).filter(|value| *value >= 0)
    }
    fn boolean(&self, key: &str) -> Option<bool> {
        self[key].as_bool()
    }
    fn fields(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.as_object()
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.as_str(), value))
    }
}

pub(super) fn question_option(raw: &Value) -> Option<super::QuestionOption> {
    if let Some(label) = raw.as_str() {
        return Some(super::QuestionOption {
            label: label.into(),
            description: String::new(),
        });
    }

    let opt = object(raw)?;
    Some(super::QuestionOption {
        label: opt.text("label"),
        description: opt.text("description"),
    })
}

pub(super) fn parse_question_item(item: &Value) -> super::Question {
    let options = crate::question::raw_options(item)
        .unwrap_or_default()
        .iter()
        .filter_map(question_option)
        .collect();

    let text = item.text("question");
    super::Question {
        id: item.text("id"),
        question: if text.is_empty() {
            item.text("title")
        } else {
            text
        },
        header: item.text("header"),
        multi_select: crate::question::raw_multi_select(item),
        options,
    }
}

/// Extract raw question entries from `{ questions: [...] }` or single-question shorthand.
pub(super) fn question_values(obj: &Value) -> Vec<&Value> {
    if let Some(items) = obj.array("questions") {
        return items.iter().collect();
    }

    if obj.optional_text("question").is_some() || obj.optional_text("title").is_some() {
        return vec![obj];
    }

    Vec::new()
}

/// Parse `{ questions: [...] }` or single-question shorthand `{ question: "...", ... }`.
pub(super) fn parse_question_items(input: Option<&Value>) -> Vec<super::Question> {
    let Some(obj) = input.and_then(object) else {
        return Vec::new();
    };

    question_values(obj)
        .into_iter()
        .filter_map(object)
        .map(parse_question_item)
        .collect()
}

pub(super) fn parse_elicitation_answers(text: &str) -> Option<Vec<super::Answer>> {
    let pairs = crate::question::parse_answers_json(text)?;
    Some(
        pairs
            .into_iter()
            .map(|(question, answer)| super::Answer { question, answer })
            .collect(),
    )
}

/// Parse Swarm's structured answers JSON, or wrap `fallback` (or `text`) as one unlabelled `Answer`.
pub(super) fn parse_elicitation_answers_or_text(
    text: String,
    fallback: Option<String>,
) -> Vec<super::Answer> {
    parse_elicitation_answers(&text).unwrap_or_else(|| {
        vec![super::Answer {
            question: String::new(),
            answer: fallback.unwrap_or(text),
        }]
    })
}
