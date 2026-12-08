//! The events of a claude or codex attempt that the account switch reads from the CLI's stdout:
//! a usage limit and, for codex, the thread that the attempt made (Decision 5). Only a top-level
//! event of the CLI counts; model text is inside a message and never matches.

use super::boundary::Agent;
use serde_json::Value;

/// codex's usage-limit text, as codex 0.169 prints it in an `error` and a `turn.failed` event
/// ("You’ve hit your usage limit. ..."). The part after the apostrophe, which is curly there.
const CODEX_LIMIT: &str = "hit your usage limit";

/// A usage limit that the CLI reported, and its reset when the CLI named one.
#[derive(Debug, PartialEq)]
pub(super) struct Limit {
    pub(super) reset_unix_secs: Option<u64>,
}

/// One stdout line of a CLI as a JSON object, or none.
fn event(line: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Value>(line)
        .ok()
        .filter(Value::is_object)
}

/// The usage limit that one stdout line of `agent` reports. claude: a `rate_limit_event` whose
/// `rate_limit_info.status` is `rejected`, with its `resetsAt`. codex: an `error` or
/// `turn.failed` event with the usage-limit text; it names its reset only as a local time.
pub(super) fn limit_signal(agent: Agent, line: &[u8]) -> Option<Limit> {
    let event = event(line)?;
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
    let event = event(line)?;
    if event["type"] != "thread.started" {
        return None;
    }
    let id = event["thread_id"].as_str()?;
    let uuid = id.len() == 36
        && id.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    uuid.then(|| id.to_owned())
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
            (Agent::Codex, codex[0], limit(None)),
            (Agent::Codex, codex[1], limit(None)),
            (Agent::Codex, agent_message, None),
            (Agent::Codex, claude[0], None),
            (Agent::Pi, codex[0], None),
            (Agent::Claude, "You've hit your limit", None),
        ];
        for (agent, line, expected) in cases {
            assert_eq!(limit_signal(agent, line.as_bytes()), expected, "{line}");
        }
    }

    #[test]
    fn a_codex_thread_is_a_uuid() {
        let thread = |id: &str| {
            let line = format!(r#"{{"type":"thread.started","thread_id":"{id}"}}"#);
            codex_thread(line.as_bytes())
        };
        let id = "01a254b7-0623-78e2-a8de-32979f483c05";
        assert_eq!(thread(id).as_deref(), Some(id));
        for refused in [
            "--last",
            "01a254b7-0623-78e2-a8de-32979f483c0",
            "x1a254b7-0623-78e2-a8de-32979f483c05",
        ] {
            assert_eq!(thread(refused), None, "{refused}");
        }
    }
}
