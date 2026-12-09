//! Map ACP `elicitation/create` and `session/request_permission` requests to Swarm `Prompt` cards
//! and JSON-RPC responses (ADR 0184).

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cognitive_complexity
)]

use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use swarm::agent_state::WaitKind;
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

#[derive(Debug, Clone)]
pub(super) struct PendingPermission {
    rpc_id: Value,
    question: String,
    options: Vec<(String, String)>,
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

    pub(super) fn cancel_response(&self) -> Value {
        match self {
            Self::Elicitation(elicit) => json!({
                "jsonrpc": "2.0",
                "id": elicit.rpc_id,
                "result": { "action": "cancel" },
            }),
            Self::Permission(perm) => json!({
                "jsonrpc": "2.0",
                "id": perm.rpc_id,
                "result": { "outcome": { "outcome": "cancelled" } },
            }),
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

pub(super) fn parse_permission(rpc_id: Value, params: &Value) -> Option<PendingDialog> {
    let options: Vec<(String, String)> = params["options"]
        .as_array()?
        .iter()
        .filter_map(|opt| {
            let id = opt.get("optionId")?.as_str()?.to_owned();
            let name = opt
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_owned();
            Some((id, name))
        })
        .collect();
    if options.is_empty() {
        return None;
    }
    let question = format_permission_question(&params["toolCall"]);
    Some(PendingDialog::Permission(PendingPermission {
        rpc_id,
        question,
        options,
    }))
}

fn format_permission_question(tool_call: &Value) -> String {
    let name = tool_call["name"].as_str().unwrap_or("");
    let args = tool_call
        .get("rawInput")
        .filter(|v| v.is_object())
        .unwrap_or(&tool_call["args"]);
    if name == "run_command"
        && let Some(cmd) = args["CommandLine"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
    {
        // Matches `permissionCommand` in `web/src/react/prompt-card.tsx` for a framed command box.
        let mut out = String::from("Bash command");
        for line in cmd.lines() {
            out.push_str("\n│ ");
            out.push_str(line);
        }
        return out;
    }
    let title = tool_call["title"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!name.is_empty()).then_some(name))
        .unwrap_or("Approve tool call");
    if let Some(path) = args
        .get("Path")
        .or_else(|| args.get("TargetFile"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return format!("Approve {title}?\n{path}");
    }
    format!("Approve {title}?")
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
}

impl PendingPermission {
    fn to_prompt(&self) -> Prompt {
        let choices: Vec<String> = self.options.iter().map(|(_, name)| name.clone()).collect();
        let id = dialog_id(&self.rpc_id, 0, &self.question, &choices);
        Prompt {
            question: self.question.clone(),
            choices,
            details: Vec::new(),
            numbered: true,
            cursor: 0,
            id,
            cut: false,
            reply: None,
            input: false,
            screen: false,
            multi_select: false,
        }
    }

    fn apply_answer(&self, choice: Option<usize>, text: Option<&str>) -> Result<Value, String> {
        if text.is_some() {
            return Err("swarm: this permission prompt takes a choice, not text".into());
        }
        let choice = choice.ok_or_else(|| "swarm: permission prompt needs a choice".to_owned())?;
        let (option_id, _) = self
            .options
            .get(choice)
            .ok_or_else(|| format!("swarm: the question has no choice {choice}"))?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": self.rpc_id,
            "result": {
                "outcome": {
                    "outcome": "selected",
                    "optionId": option_id,
                },
            },
        }))
    }
}

fn dialog_id(rpc_id: &Value, index: usize, question: &str, choices: &[String]) -> String {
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
mod tests {
    use super::*;

    #[test]
    fn single_and_write_in_elicitation_builds_prompt_and_reply() {
        let params = json!({
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q1": {
                        "type": "string",
                        "title": "Have you authorized the link?",
                        "oneOf": [
                            {"const": "1", "title": "(Recommended) Done"},
                            {"const": "2", "title": "Skip"}
                        ]
                    },
                    "q1_other": {
                        "type": "string",
                        "title": "Other"
                    }
                }
            }
        });
        let mut dialog = parse_elicitation(json!("1"), &params).unwrap();
        let prompt = dialog.to_prompt();
        assert_eq!(prompt.question, "Have you authorized the link?");
        assert_eq!(prompt.choices, ["(Recommended) Done", "Skip"]);
        assert!(prompt.input);
        assert!(!prompt.screen);

        // Stale id is refused without mutating state.
        assert!(dialog.apply_answer("deadbeef", Some(0), None).is_err());

        // Write-in answer maps to q1_other cleanly.
        let reply = dialog
            .apply_answer(&prompt.id, None, Some("Authorized in browser"))
            .unwrap()
            .unwrap();
        assert_eq!(
            reply["result"]["content"],
            json!({"q1_other": "Authorized in browser"})
        );
    }

    #[test]
    fn multi_select_and_multi_question_step_through_in_order() {
        let params = json!({
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "q2": {
                        "type": "string",
                        "title": "Size?",
                        "oneOf": [
                            {"const": "1", "title": "Small"},
                            {"const": "2", "title": "Large"}
                        ]
                    },
                    "q1": {
                        "type": "array",
                        "title": "Pick fruits",
                        "items": {
                            "anyOf": [
                                {"const": "1", "title": "Apple"},
                                {"const": "2", "title": "Banana"},
                                {"const": "3", "title": "Cherry"}
                            ]
                        }
                    },
                    "q1_other": {"type": "string", "title": "Other"}
                }
            }
        });
        let mut dialog = parse_elicitation(json!("7"), &params).unwrap();
        let p1 = dialog.to_prompt();
        assert_eq!(p1.question, "Question 1/2: Pick fruits");
        assert_eq!(
            p1.choices,
            ["[ ] Apple", "[ ] Banana", "[ ] Cherry", "Submit"]
        );
        assert!(p1.multi_select);

        // Toggle Apple and Cherry, then Submit.
        assert!(
            dialog
                .apply_answer(&p1.id, Some(0), None)
                .unwrap()
                .is_none()
        );
        let p1b = dialog.to_prompt();
        assert_eq!(p1b.choices[0], "[x] Apple");
        assert!(
            dialog
                .apply_answer(&p1b.id, Some(2), None)
                .unwrap()
                .is_none()
        );
        let p1c = dialog.to_prompt();
        assert!(
            dialog
                .apply_answer(&p1c.id, Some(3), None)
                .unwrap()
                .is_none()
        );

        // Moves to question 2.
        let p2 = dialog.to_prompt();
        assert_eq!(p2.question, "Question 2/2: Size?");
        assert!(!p2.input);
        let reply = dialog.apply_answer(&p2.id, Some(1), None).unwrap().unwrap();
        assert_eq!(
            reply["result"]["content"],
            json!({"q1": ["1", "3"], "q2": "2"})
        );
    }

    #[test]
    fn permission_request_formats_bash_command_and_selects_option() {
        let params = json!({
            "toolCall": {
                "name": "run_command",
                "title": "echo ok",
                "rawInput": {"CommandLine": "echo ok\nls -la"}
            },
            "options": [
                {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
            ]
        });
        let mut dialog = parse_permission(json!("9"), &params).unwrap();
        let prompt = dialog.to_prompt();
        assert_eq!(prompt.question, "Bash command\n│ echo ok\n│ ls -la");
        assert_eq!(prompt.choices, ["Allow", "Deny"]);
        assert!(!prompt.input);
        let reply = dialog
            .apply_answer(&prompt.id, Some(0), None)
            .unwrap()
            .unwrap();
        assert_eq!(
            reply["result"]["outcome"],
            json!({"outcome": "selected", "optionId": "allow"})
        );
    }
}
