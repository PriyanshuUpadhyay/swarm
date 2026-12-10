//! Map ACP `session/request_permission` requests to Swarm `Prompt` cards and JSON-RPC replies.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cognitive_complexity
)]

use super::acp_prompt::{PendingDialog, dialog_id};
use serde_json::{Value, json};
use swarm::screen::Prompt;

#[derive(Debug, Clone)]
pub(super) struct PendingPermission {
    rpc_id: Value,
    question: String,
    options: Vec<(String, String)>,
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

impl PendingPermission {
    pub(super) fn to_prompt(&self) -> Prompt {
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
            ..Default::default()
        }
    }

    pub(super) fn apply_answer(
        &self,
        choice: Option<usize>,
        text: Option<&str>,
    ) -> Result<Value, String> {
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

    pub(super) fn cancel_response(&self) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": self.rpc_id,
            "result": { "outcome": { "outcome": "cancelled" } },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
