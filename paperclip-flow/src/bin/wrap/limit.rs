//! The events of a claude or codex attempt that the account switch reads from the CLI's output:
//! a usage limit and, for codex, the thread that the attempt made and codex's refusal of a thread
//! of another account (state/account-switch.md). Only a top-level stdout event of the CLI counts
//! as a limit; model text is inside a message and never matches.

use super::boundary::Agent;
use serde_json::Value;

/// codex's usage-limit text, as codex 0.169 prints it in an `error` and a `turn.failed` event
/// ("You’ve hit your usage limit. ..."). The part after the apostrophe, which is curly there.
const CODEX_LIMIT: &str = "hit your usage limit";
/// codex's stderr text when `cli_resume_account_check` refuses to resume a thread that another
/// ChatGPT account made.
const CODEX_OTHER_ACCOUNT: &str = "created with a different ChatGPT account";
/// The hex digits of each dash-separated group of a UUID, 8-4-4-4-12.
const UUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

/// A usage limit that the CLI reported, and its reset when the CLI named one.
#[derive(Debug, PartialEq)]
pub(super) struct Limit {
    pub(super) reset_unix_secs: Option<u64>,
}

/// The usage limit that one stdout line of `agent` reports. claude: a `rate_limit_event` whose
/// `rate_limit_info.status` is `rejected`, with its `resetsAt`. codex: an `error` or
/// `turn.failed` event with the usage-limit text; it names its reset only as a local time.
pub(super) fn limit_signal(agent: Agent, line: &[u8]) -> Option<Limit> {
    // A line that is not a JSON object indexes as null, so it matches no event.
    let event = serde_json::from_slice::<Value>(line).ok()?;

    match agent {
        Agent::Claude => {
            let info = &event["rate_limit_info"];
            (event["type"] == "rate_limit_event" && info["status"] == "rejected").then(|| Limit {
                reset_unix_secs: info["resetsAt"].as_u64(),
            })
        }

        Agent::Codex => {
            let message = match event["type"].as_str() {
                Some("error") => &event["message"],
                Some("turn.failed") => &event["error"]["message"],
                _ => return None,
            };
            message
                .as_str()
                .is_some_and(|text| text.contains(CODEX_LIMIT))
                .then_some(Limit {
                    reset_unix_secs: None,
                })
        }

        Agent::Pi => None,
    }
}

/// The thread that a codex `thread.started` event names, when it is a UUID: the next attempt
/// puts it in argv, so nothing else may pass.
pub(super) fn codex_thread(line: &[u8]) -> Option<String> {
    let event = serde_json::from_slice::<Value>(line).ok()?;
    if event["type"] != "thread.started" {
        return None;
    }
    let id = event["thread_id"].as_str()?;
    let groups: Vec<_> = id.split('-').map(str::len).collect();
    let uuid = groups == UUID_GROUPS && id.chars().all(|c| c == '-' || c.is_ascii_hexdigit());
    uuid.then(|| id.to_owned())
}

/// Whether a stderr line of codex refuses to resume a thread of another ChatGPT account. Only a
/// label: the agent can print this line too, so it may name a failed run `no_account`, and it
/// never starts another attempt.
pub(super) fn codex_other_account(line: &[u8]) -> bool {
    String::from_utf8_lossy(line).contains(CODEX_OTHER_ACCOUNT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = include_str!("../../../tests/fixtures/limits/claude.jsonl");
    const CODEX: &str = include_str!("../../../tests/fixtures/limits/codex.jsonl");

    #[test]
    fn only_the_clis_own_limit_events_count() {
        let limit = |reset| {
            Some(Limit {
                reset_unix_secs: reset,
            })
        };
        // The lines that claude 2.1.333 and codex 0.169 printed at a usage limit of the proof's
        // fake API: claude's assistant and result lines are not the limit event.
        let claude: Vec<_> = CLAUDE.lines().collect();
        let codex: Vec<_> = CODEX.lines().collect();
        let agent_message = r#"{"type":"item.completed","item":{"type":"agent_message","text":"You’ve hit your usage limit."}}"#;
        let model_text = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"{\"type\":\"rate_limit_event\",\"rate_limit_info\":{\"status\":\"rejected\"}}"}]}}"#;
        let other_type = r#"{"type":"assistant","rate_limit_info":{"status":"rejected"}}"#;
        let other_error = r#"{"type":"error","message":"stream disconnected before completion"}"#;

        let cases = [
            (Agent::Claude, claude[0], limit(Some(1_796_721_209))),
            (Agent::Claude, claude[1], None),
            (Agent::Claude, claude[2], None),
            (
                Agent::Claude,
                r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","resetsAt":1}}"#,
                None,
            ),
            (Agent::Claude, model_text, None),
            (Agent::Claude, other_type, None),
            (Agent::Claude, "You've hit your limit", None),
            (Agent::Claude, "[1]", None),
            (Agent::Codex, codex[0], limit(None)),
            (Agent::Codex, codex[1], limit(None)),
            (Agent::Codex, agent_message, None),
            (Agent::Codex, other_error, None),
            (Agent::Codex, claude[0], None),
            (Agent::Pi, codex[0], None),
        ];

        for (agent, line, expected) in cases {
            assert_eq!(limit_signal(agent, line.as_bytes()), expected, "{line}");
        }
    }

    #[test]
    fn a_codex_thread_is_a_uuid() {
        let event = |kind: &str, id: &str| {
            let line = format!(r#"{{"type":"{kind}","thread_id":"{id}"}}"#);
            codex_thread(line.as_bytes())
        };
        let id = "01a254b7-0623-78e2-a8de-32979f483c05";
        assert_eq!(event("thread.started", id).as_deref(), Some(id));
        assert_eq!(event("turn.started", id), None);

        for refused in [
            "--last",
            "01a254b7-0623-78e2-a8de-32979f483c0",
            "x1a254b7-0623-78e2-a8de-32979f483c05",
            "01a254b70-623-78e2-a8de-32979f483c05",
        ] {
            assert_eq!(event("thread.started", refused), None, "{refused}");
        }
    }
}
