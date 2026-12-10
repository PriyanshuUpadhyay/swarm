//! Map ACP `elicitation/create` and `session/request_permission` requests to Swarm `Prompt` cards
//! and JSON-RPC responses (ADR 0184).

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cognitive_complexity
)]

pub(super) use super::acp_permission::{PendingPermission, parse_permission};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use swarm::agent_state::WaitKind;
use swarm::question::{QuestionBatchAnswer, QuestionItem, QuestionOption};
use swarm::screen::Prompt;

#[derive(Debug, Clone)]
pub(super) enum PendingDialog {
    Elicitation(PendingElicitation),
    Permission(PendingPermission),
}

#[derive(Debug, Clone)]
pub(super) struct PendingElicitation {
    rpc_id: Value,
    questions: Vec<ElicitationQuestion>,
    index: usize,
    selected: BTreeSet<usize>,
    answers: Map<String, Value>,
}

#[derive(Debug, Clone)]
struct ElicitationQuestion {
    key: String,
    other_key: Option<String>,
    question: String,
    options: Vec<(String, String)>,
    multi_select: bool,
}

impl PendingDialog {
    pub(super) fn wait_kind(&self) -> WaitKind {
        match self {
            Self::Elicitation(_) => WaitKind::Question,
            Self::Permission(_) => WaitKind::Permission,
        }
    }

    pub(super) fn to_prompt(&self) -> Prompt {
        match self {
            Self::Elicitation(elicit) => elicit.to_prompt(),
            Self::Permission(perm) => perm.to_prompt(),
        }
    }

    /// Apply one owner answer. Returns `Ok(Some(json_rpc_reply))` when the whole dialog is ready
    /// to answer back to `agy acp`, or `Ok(None)` when a multi-select toggle or multi-question
    /// step keeps the dialog open for the next input.
    pub(super) fn apply_answer(
        &mut self,
        prompt_id: &str,
        choice: Option<usize>,
        text: Option<&str>,
    ) -> Result<Option<Value>, String> {
        if self.to_prompt().id != prompt_id {
            return Err("swarm: the question changed; read it again".into());
        }
        match self {
            Self::Permission(perm) => perm.apply_answer(choice, text).map(Some),
            Self::Elicitation(elicit) => elicit.apply_answer(choice, text),
        }
    }

    pub(super) fn apply_batch_answer(
        &mut self,
        prompt_id: &str,
        batch: &QuestionBatchAnswer,
    ) -> Result<Option<Value>, String> {
        if self.to_prompt().id != prompt_id {
            return Err("swarm: the question changed; read it again".into());
        }
        match self {
            Self::Permission(_) => {
                Err("swarm: permission prompt does not take batch answers".into())
            }
            Self::Elicitation(elicit) => elicit.apply_batch_answer(batch).map(Some),
        }
    }

    pub(super) fn cancel_response(&self) -> Value {
        match self {
            Self::Elicitation(elicit) => json!({
                "jsonrpc": "2.0",
                "id": elicit.rpc_id,
                "result": { "action": "cancel" },
            }),
            Self::Permission(perm) => perm.cancel_response(),
        }
    }
}

pub(super) fn parse_elicitation(rpc_id: Value, params: &Value) -> Option<PendingDialog> {
    let props = params["requestedSchema"]["properties"].as_object()?;
    let mut keys: Vec<&String> = props
        .keys()
        .filter(|key| {
            !key.strip_suffix("_other")
                .is_some_and(|base| props.contains_key(base))
        })
        .collect();
    keys.sort_by_key(|key| question_sort_key(key));

    let mut questions = Vec::new();
    for key in keys {
        let Some(schema) = props.get(key).and_then(Value::as_object) else {
            continue;
        };
        let multi_select = schema.get("type").and_then(Value::as_str) == Some("array");
        let options = if multi_select {
            schema.get("items").map(schema_options).unwrap_or_default()
        } else {
            schema_options(&Value::Object(schema.clone()))
        };
        let question = schema
            .get("title")
            .or_else(|| schema.get("description"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(key.as_str())
            .to_owned();
        let other_name = format!("{key}_other");
        let other_key = props.contains_key(&other_name).then_some(other_name);
        questions.push(ElicitationQuestion {
            key: key.clone(),
            other_key,
            question,
            options,
            multi_select,
        });
    }
    if questions.is_empty() {
        return None;
    }
    Some(PendingDialog::Elicitation(PendingElicitation {
        rpc_id,
        questions,
        index: 0,
        selected: BTreeSet::new(),
        answers: Map::new(),
    }))
}

fn question_sort_key(key: &str) -> (u8, usize, &str) {
    if let Some(num) = key
        .strip_prefix('q')
        .and_then(|rest| rest.parse::<usize>().ok())
    {
        (0, num, key)
    } else {
        (1, 0, key)
    }
}

fn schema_options(schema: &Value) -> Vec<(String, String)> {
    for variant in ["oneOf", "anyOf"] {
        if let Some(items) = schema.get(variant).and_then(Value::as_array) {
            let options: Vec<(String, String)> = items
                .iter()
                .filter_map(|item| {
                    let value = item.get("const")?.as_str()?.to_owned();
                    let label = item
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&value)
                        .to_owned();
                    Some((value, label))
                })
                .collect();
            if !options.is_empty() {
                return options;
            }
        }
    }
    if let Some(items) = schema.get("enum").and_then(Value::as_array) {
        return items
            .iter()
            .filter_map(Value::as_str)
            .map(|s| (s.to_owned(), s.to_owned()))
            .collect();
    }
    Vec::new()
}

impl PendingElicitation {
    fn to_prompt(&self) -> Prompt {
        let current = &self.questions[self.index];
        let question = if self.questions.len() > 1 {
            format!(
                "Question {}/{}: {}",
                self.index + 1,
                self.questions.len(),
                current.question
            )
        } else {
            current.question.clone()
        };
        let mut choices: Vec<String> = current
            .options
            .iter()
            .enumerate()
            .map(|(i, (_, label))| {
                if current.multi_select {
                    let mark = if self.selected.contains(&i) { "x" } else { " " };
                    format!("[{mark}] {label}")
                } else {
                    label.clone()
                }
            })
            .collect();
        if current.multi_select {
            choices.push("Submit".into());
        }
        let questions = self
            .questions
            .iter()
            .map(|q| QuestionItem {
                question: q.question.clone(),
                header: String::new(),
                options: q
                    .options
                    .iter()
                    .map(|(_, label)| QuestionOption {
                        label: label.clone(),
                        description: String::new(),
                    })
                    .collect(),
                multi_select: q.multi_select,
            })
            .collect();
        let id = dialog_id(&self.rpc_id, self.index, &question, &choices);
        Prompt {
            question,
            choices,
            details: Vec::new(),
            numbered: !current.multi_select && !current.options.is_empty(),
            cursor: 0,
            id,
            cut: false,
            reply: None,
            input: current.other_key.is_some() || current.options.is_empty(),
            screen: false,
            multi_select: current.multi_select,
            questions,
        }
    }

    fn apply_answer(
        &mut self,
        choice: Option<usize>,
        text: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let current = &self.questions[self.index];
        if let Some(text) = text {
            let target = current
                .other_key
                .as_deref()
                .or_else(|| current.options.is_empty().then_some(current.key.as_str()))
                .ok_or_else(|| "swarm: this question takes a choice, not text".to_owned())?;
            self.answers
                .insert(target.to_owned(), Value::String(text.to_owned()));
            self.selected.clear();
            self.index += 1;
        } else {
            let choice = choice.ok_or_else(|| "swarm: give choice or text".to_owned())?;
            if current.multi_select {
                if choice == current.options.len() {
                    let values: Vec<Value> = self
                        .selected
                        .iter()
                        .filter_map(|&idx| current.options.get(idx))
                        .map(|(val, _)| Value::String(val.clone()))
                        .collect();
                    self.answers
                        .insert(current.key.clone(), Value::Array(values));
                    self.selected.clear();
                    self.index += 1;
                } else if choice < current.options.len() {
                    if !self.selected.remove(&choice) {
                        self.selected.insert(choice);
                    }
                    return Ok(None);
                } else {
                    return Err(format!("swarm: the question has no choice {choice}"));
                }
            } else {
                let (val, _) = current
                    .options
                    .get(choice)
                    .ok_or_else(|| format!("swarm: the question has no choice {choice}"))?;
                self.answers
                    .insert(current.key.clone(), Value::String(val.clone()));
                self.index += 1;
            }
        }
        if self.index >= self.questions.len() {
            return Ok(Some(json!({
                "jsonrpc": "2.0",
                "id": self.rpc_id,
                "result": {
                    "action": "accept",
                    "content": Value::Object(self.answers.clone()),
                },
            })));
        }
        Ok(None)
    }

    fn apply_batch_answer(&mut self, batch: &QuestionBatchAnswer) -> Result<Value, String> {
        if batch.answers.len() != self.questions.len() {
            return Err(format!(
                "swarm: expected {} answers, got {}",
                self.questions.len(),
                batch.answers.len()
            ));
        }
        let mut content = Map::new();
        for (idx, (q, ans)) in self.questions.iter().zip(&batch.answers).enumerate() {
            let text = ans.text.trim();
            if ans.selected.is_empty() && text.is_empty() {
                return Err(format!("swarm: question {} has no answer", idx + 1));
            }
            if !ans.selected.is_empty() {
                if q.multi_select {
                    let mut values = Vec::new();
                    for picked in &ans.selected {
                        let (val, _) = q
                            .options
                            .iter()
                            .find(|(_, label)| label == picked)
                            .ok_or_else(|| {
                                format!("swarm: question {} has no option {picked:?}", idx + 1)
                            })?;
                        values.push(Value::String(val.clone()));
                    }
                    content.insert(q.key.clone(), Value::Array(values));
                } else {
                    let picked = &ans.selected[0];
                    let (val, _) = q
                        .options
                        .iter()
                        .find(|(_, label)| label == picked)
                        .ok_or_else(|| {
                            format!("swarm: question {} has no option {picked:?}", idx + 1)
                        })?;
                    content.insert(q.key.clone(), Value::String(val.clone()));
                }
            }
            if !text.is_empty() {
                let target = q
                    .other_key
                    .as_deref()
                    .or_else(|| q.options.is_empty().then_some(q.key.as_str()))
                    .or_else(|| ans.selected.is_empty().then_some(q.key.as_str()))
                    .ok_or_else(|| format!("swarm: question {} does not accept text", idx + 1))?;
                content.insert(target.to_owned(), Value::String(text.to_owned()));
            }
        }
        Ok(json!({
            "jsonrpc": "2.0",
            "id": self.rpc_id,
            "result": {
                "action": "accept",
                "content": Value::Object(content),
            },
        }))
    }
}

pub(super) fn dialog_id(
    rpc_id: &Value,
    index: usize,
    question: &str,
    choices: &[String],
) -> String {
    let rpc = rpc_id.to_string();
    let idx = index.to_string();
    let hash = [rpc.as_str(), idx.as_str(), question]
        .into_iter()
        .chain(choices.iter().map(String::as_str))
        .flat_map(|part| part.bytes().chain([0]))
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("{hash:016x}")
}

#[cfg(test)]
#[path = "acp_prompt_tests.rs"]
mod tests;
