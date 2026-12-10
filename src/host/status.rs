// Provider hook states and terminal program-status reports.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::agent_state::{AgentState, WaitKind};
use crate::providers::Provider;

/// The agent state one provider hook event reports, or None when the event reports no state.
/// AGY passes the event; Claude and Codex send `hook_event_name`.
pub fn hook_state(
    provider: Provider,
    event: &str,
    payload: &serde_json::Value,
) -> Option<AgentState> {
    let text = |name: &str| payload.get(name).and_then(serde_json::Value::as_str);
    let error = text("error").filter(|error| !error.is_empty());
    let tool = text("tool_name");
    let done = |by_owner| AgentState::Done {
        reply: text("last_assistant_message")
            .filter(|reply| !reply.trim().is_empty())
            .map(str::to_owned),
        by_owner,
    };
    Some(match (provider, event) {
        // An in-process Claude subagent's events are not the pane's state.
        (Provider::Claude, _) if text("agent_id").is_some_and(|id| !id.is_empty()) => return None,
        // Codex polls for an answer after the asynchronous question tool. A sleep keeps the wait.
        (Provider::Codex, "PreToolUse" | "PostToolUse")
            if tool == Some("request_user_input_async") =>
        {
            AgentState::waiting(Some(WaitKind::Question))
        }
        (Provider::Codex, "PreToolUse" | "PostToolUse")
            if matches!(tool, Some("sleep" | "clocksleep")) =>
        {
            return None;
        }
        // Some approvals go to the auto-reviewer, so only the approval box proves the wait.
        (Provider::Codex, "PermissionRequest") => return None,
        (Provider::Claude | Provider::Codex, "UserPromptSubmit" | "PreToolUse" | "PostToolUse") => {
            AgentState::Working
        }
        (Provider::Claude, "PermissionRequest") => AgentState::waiting(Some(WaitKind::Permission)),
        (Provider::Claude, "Elicitation") => AgentState::waiting(Some(WaitKind::Question)),
        (Provider::Claude | Provider::Codex, "Stop") => done(false),
        (Provider::Codex, "Interrupt") => done(true),
        (Provider::Claude, "StopFailure")
            if matches!(
                error,
                Some("authentication_failed" | "oauth_org_not_allowed" | "cloud_credential_error")
            ) =>
        {
            AgentState::Waiting {
                kind: Some(WaitKind::Auth),
                detail: error.map(str::to_owned),
            }
        }
        (Provider::Claude, "StopFailure") => AgentState::Failed(error.map(str::to_owned)),
        (Provider::Claude, "Notification") => match text("notification_type")? {
            "permission_prompt" => AgentState::waiting(Some(WaitKind::Permission)),
            "elicitation_dialog" => AgentState::waiting(Some(WaitKind::Question)),
            "agent_needs_input" => AgentState::waiting(None),
            "idle_prompt" => done(false),
            _ => return None,
        },
        (Provider::Agy, "PreInvocation" | "PostToolUse") => AgentState::Working,
        (Provider::Agy, "Stop") => match error {
            Some(error) => AgentState::Failed(Some(error.to_owned())),
            None => done(false),
        },
        (Provider::Claude | Provider::Codex | Provider::Agy | Provider::Pi, _) => return None,
    })
}

/// The state in one OSC 7501 report body, the Program Status Protocol 0.4
/// (<https://www.superlogical.com/rex/docs/build/program-status>). Only the root record is the
/// agent's own state. `seen_work` keeps the `idle` an agent reports at start from reading as a
/// finished turn; after work, `idle` means the owner cancelled it.
pub fn program_status(body: &str, seen_work: bool) -> Option<AgentState> {
    let mut pairs = std::collections::HashMap::new();
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let value_ok = value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b));
        if !key.is_empty() && key.bytes().all(|b| b.is_ascii_lowercase()) && value_ok {
            pairs.insert(key, value);
        }
    }

    if pairs.get("id").is_some_and(|id| !id.is_empty()) {
        return None;
    }

    // The spec discards a whole report whose message is bad base64 or holds a control character.
    let message = match pairs.get("msg") {
        Some(msg) => Some(base64_text(msg).filter(|text| !text.chars().any(char::is_control))?),
        None => None,
    };

    Some(match *pairs.get("state")? {
        "working" => AgentState::Working,
        "blocked" => {
            let kind = pairs.get("kind").and_then(|kind| WaitKind::parse(kind));
            // AGY reports auth while it signs itself in. Do not show an owner's question.
            if kind == Some(WaitKind::Auth) {
                return None;
            }
            AgentState::waiting(kind)
        }
        "done" => AgentState::DONE,
        "idle" if seen_work => AgentState::Done {
            reply: None,
            by_owner: true,
        },
        "error" => AgentState::Failed(message),
        _ => return None,
    })
}

/// Standard or URL-safe base64 with optional padding, decoded as UTF-8.
pub(crate) fn base64_text(text: &str) -> Option<String> {
    let text = text.trim_end_matches('=');
    if text.len() % 4 == 1 {
        return None;
    }

    let mut bytes = Vec::new();
    let (mut bits, mut count) = (0u32, 0);
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };

        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }

    String::from_utf8(bytes).ok()
}

/// Finds OSC 7501 report bodies in a pane's raw output. A report can arrive split across reads.
#[derive(Default)]
pub struct StatusScanner {
    pending: Vec<u8>,
}

impl StatusScanner {
    const START: &[u8] = b"\x1b]7501;";
    /// The spec's cap on one whole sequence.
    const MAX: usize = 4096;

    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut bodies = Vec::new();
        loop {
            let Some(start) = find(&self.pending, Self::START) else {
                // Keep a tail that may hold the start of a split sequence.
                let keep = self.pending.len().min(Self::START.len() - 1);
                self.pending.drain(..self.pending.len() - keep);
                return bodies;
            };
            let body = start + Self::START.len();
            let end = self.pending[body..]
                .iter()
                .enumerate()
                .find_map(|(i, &b)| match b {
                    0x07 => Some((i, 1)),
                    0x1b if self.pending.get(body + i + 1) == Some(&b'\\') => Some((i, 2)),
                    _ => None,
                });
            match end {
                Some((len, terminator)) => {
                    if body + len + terminator - start <= Self::MAX
                        && let Ok(text) = std::str::from_utf8(&self.pending[body..body + len])
                    {
                        bodies.push(text.to_string());
                    }
                    self.pending.drain(..body + len + terminator);
                }
                None if self.pending.len() - start > Self::MAX => {
                    self.pending.drain(..body);
                }
                None => {
                    self.pending.drain(..start);
                    return bodies;
                }
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
