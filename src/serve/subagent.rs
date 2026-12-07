//! A subagent's own log, opened as a read-only chat (ADR 0140).
//!
//! The page names a child chat `<agent>~sub~<tool call id>`. The parent's log tells where the
//! child's log is: Claude writes `<session>/subagents/agent-<id>.jsonl` with a `.meta.json` that
//! holds `toolUseId`; Codex writes the child as its own rollout file, named by the id in the
//! `spawn_agent` output; AGY finds its child log from the `conversationId` in the result of the
//! `invoke_subagent` call. Pi children each save a session in a numbered slot under the parent.

use super::*;
use std::io::{BufRead, BufReader};
use swarm::providers::Provider;

/// Between the parent's agent id and the tool call id in a child chat's agent id.
pub(super) const MARK: &str = "~sub~";

/// No CLI writes a tool call id longer than this; a longer one is not a call id.
const CALL_ID_MAX: usize = 128;
/// How a Claude subagent's files are named: `agent-<id>` plus one of these.
const CLAUDE_PREFIX: &str = "agent-";
const CLAUDE_META: &str = ".meta.json";
const CLAUDE_LOG: &str = ".jsonl";
/// The line before the JSON object that names a new AGY subagent.
const AGY_CREATED: &str = "Created the following subagent:";
/// Where a child's full log sits under its folder in the AGY brain.
const AGY_CHILD_LOG: &str = ".system_generated/logs/transcript_full.jsonl";
/// Codex keeps rollouts in `sessions/<year>/<month>/<day>/`, so a file sits this far below it.
const CODEX_DEPTH: u8 = 4;

/// A tool call id as any of the CLIs writes it; it never holds a path part.
fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= CALL_ID_MAX
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// The nearest folder above `path` with this name.
fn ancestor_named<'a>(path: &'a Path, name: &str) -> Option<&'a Path> {
    path.ancestors()
        .find(|dir| dir.file_name().is_some_and(|found| found == name))
}

/// The real path of the file `log` when it is a file that stays inside `root` (a canonical folder).
/// A link out of the folder is not this session's subagent log.
fn file_inside(root: &Path, log: &Path) -> Option<PathBuf> {
    let log = log.canonicalize().ok()?;
    (log.starts_with(root) && log.is_file()).then_some(log)
}

/// Most `~sub~` marks an agent id may hold; `resolve_log` recurses once per mark.
const MARKS_MAX: usize = 4;

/// Refuses an agent id with too many marks before any lookup, with the not-found answer.
pub(super) fn check_depth(agent: &str) -> Result<(), ApiError> {
    if agent.matches(MARK).count() > MARKS_MAX {
        return Err(error(StatusCode::NOT_FOUND, "no subagent log"));
    }
    Ok(())
}

/// The parent agent and the call id of a child chat's agent id.
pub(super) fn split(agent: &str) -> Option<(&str, &str)> {
    agent.rsplit_once(MARK)
}

pub(super) fn child_log(parent: &Log, call_id: &str) -> Result<Log, ApiError> {
    // Pi's call IDs can contain a pipe; slots after the first add a dot and slot number.
    if parent.format != Provider::Pi && !plain_id(call_id) {
        return Err(error(StatusCode::BAD_REQUEST, "bad subagent call id"));
    }

    let path = match parent.format {
        Provider::Claude => claude_child(&parent.path, call_id),
        Provider::Codex => codex_child(&parent.path, call_id),
        Provider::Agy => agy_child(&parent.path, call_id),
        Provider::Pi => pi_child(&parent.path, call_id),
    };

    Ok(Log {
        path: path.ok_or_else(|| error(StatusCode::NOT_FOUND, "no subagent log"))?,
        format: parent.format,
    })
}

fn pi_child(parent: &Path, call_id: &str) -> Option<PathBuf> {
    let parent = parent.canonicalize().ok()?;
    let (call, slot) = call_id.rsplit_once('.').unwrap_or((call_id, "1"));
    let dir = swarm::bus::pi_child_dir(&parent, call, slot)?;
    // A slot must be the real directory constructed beside the canonical parent.
    // Never take a log path from model content or follow a link out of that slot.
    if dir.canonicalize().ok()? != dir {
        return None;
    }
    let mut logs = std::fs::read_dir(&dir).ok()?.flatten().filter_map(|entry| {
        let path = entry.path();
        if path.extension()? != "jsonl" {
            return None;
        }
        file_inside(&dir, &path)
    });
    let log = logs.next()?;
    logs.next().is_none().then_some(log)
}

fn claude_child(parent: &Path, call_id: &str) -> Option<PathBuf> {
    let folder = parent.with_extension("").join("subagents");
    let root = folder.canonicalize().ok()?;

    for entry in std::fs::read_dir(&folder).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(stem) = name
            .strip_prefix(CLAUDE_PREFIX)
            .and_then(|rest| rest.strip_suffix(CLAUDE_META))
        else {
            continue;
        };

        // A file that cannot be read yet, such as one Claude is still writing, is skipped; the
        // page reads again.
        let Some(meta) = std::fs::read(entry.path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            continue;
        };
        if meta["toolUseId"] != call_id {
            continue;
        }

        return file_inside(
            &root,
            &folder.join(format!("{CLAUDE_PREFIX}{stem}{CLAUDE_LOG}")),
        );
    }
    None
}

/// The Codex child's id is the first UUID in the output of the `spawn_agent` call.
fn codex_child(parent: &Path, call_id: &str) -> Option<PathBuf> {
    let id = spawn_output_id(parent, call_id)?;
    let sessions = ancestor_named(parent, "sessions")?;
    // ponytail: each read walks the day folders; keep the found path if a long history lags.
    let log = find_rollout(sessions, &format!("-{id}.jsonl"), CODEX_DEPTH)?;

    // Only the first line, the `session_meta`, says whose child this is.
    let meta = swarm::profiles::native::rollout_meta(&log)?;
    if !meta["payload"]["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string() {
        return None;
    }

    file_inside(&sessions.canonicalize().ok()?, &log)
}

/// AGY keeps each conversation in `brain/<conversation id>/`. The result step of an
/// `invoke_subagent` call names the child's id in the JSON that follows "Created the following
/// subagent:"; `logAbsoluteUri` is not used as a path.
fn agy_child(parent: &Path, call_id: &str) -> Option<PathBuf> {
    let brain = ancestor_named(parent, "brain")?;
    let step: u64 = call_id.parse().ok()?;

    let lines = BufReader::new(std::fs::File::open(parent).ok()?).lines();
    let id = lines.map_while(Result::ok).find_map(|line| {
        let record: Value = serde_json::from_str(&line).ok()?;
        let content = record["content"].as_str()?;
        let (_, after) = content.split_once(AGY_CREATED)?;
        if record["step_index"] != step {
            return None;
        }
        let created: Value = serde_json::Deserializer::from_str(after)
            .into_iter::<Value>()
            .next()?
            .ok()?;
        uuid::Uuid::parse_str(created["conversationId"].as_str()?).ok()
    })?;

    file_inside(
        &brain.canonicalize().ok()?,
        &brain.join(id.to_string()).join(AGY_CHILD_LOG),
    )
}

/// The child id in the output of the call, reading the parent rollout only up to that line.
fn spawn_output_id(parent: &Path, call_id: &str) -> Option<String> {
    let lines = BufReader::new(std::fs::File::open(parent).ok()?).lines();
    lines.map_while(Result::ok).find_map(|line| {
        let record: Value = serde_json::from_str(&line).ok()?;
        let payload = &record["payload"];
        (payload["type"] == "function_call_output" && payload["call_id"] == call_id)
            .then(|| first_uuid(payload["output"].as_str()?))
            .flatten()
    })
}

fn find_rollout(dir: &Path, suffix: &str, depth: u8) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();

        if path.is_dir() && depth > 0 {
            if let Some(found) = find_rollout(&path, suffix, depth - 1) {
                return Some(found);
            }
        } else if name.starts_with("rollout-") && name.ends_with(suffix) {
            return Some(path);
        }
    }
    None
}

/// The first UUID in the text.
fn first_uuid(text: &str) -> Option<String> {
    let len = uuid::fmt::Hyphenated::LENGTH;
    (0..=text.len().checked_sub(len)?).find_map(|start| {
        let window = text.get(start..start + len)?;
        uuid::Uuid::parse_str(window).ok().map(|id| id.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("swarm-sub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_claude_call_finds_its_child_log_by_tool_use_id() {
        let dir = scratch("claude");
        let session = dir.join("s1");
        let subagents = session.join("subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        std::fs::write(dir.join("s1.jsonl"), "{}\n").unwrap();

        // A meta file that Claude is still writing must not hide the others.
        std::fs::write(subagents.join("agent-a0.meta.json"), "{").unwrap();
        for (id, call) in [("a1", "toolu_one"), ("a2", "toolu_two")] {
            std::fs::write(subagents.join(format!("agent-{id}.jsonl")), "{}\n").unwrap();
            std::fs::write(
                subagents.join(format!("agent-{id}.meta.json")),
                format!(r#"{{"agentType":"Explore","description":"d","toolUseId":"{call}"}}"#),
            )
            .unwrap();
        }

        let parent = Log {
            path: dir.join("s1.jsonl"),
            format: swarm::providers::Provider::Claude,
        };
        let child = child_log(&parent, "toolu_two").unwrap();
        assert!(child.path.ends_with("subagents/agent-a2.jsonl"));
        assert_eq!(child.format, swarm::providers::Provider::Claude);

        assert!(child_log(&parent, "toolu_none").is_err());
        assert!(child_log(&parent, "../x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_pi_child_chat_uses_its_slot_and_refuses_a_log_outside_it() {
        let dir = scratch("pi");
        let parent = dir.join("parent.jsonl");
        std::fs::write(&parent, "{}\n").unwrap();
        let slot = swarm::bus::pi_child_dir(&parent, "call|id", "2").unwrap();
        std::fs::create_dir_all(&slot).unwrap();
        let path = slot.join("child.jsonl");
        std::fs::write(&path, "{}\n").unwrap();
        let log = Log {
            path: parent.clone(),
            format: swarm::providers::Provider::Pi,
        };
        let child = child_log(&log, "call|id.2").unwrap();
        assert_eq!(child.path, path.canonicalize().unwrap());
        assert_eq!(child.format, swarm::providers::Provider::Pi);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&parent, &path).unwrap();
        assert!(child_log(&log, "call|id.2").is_err());
        assert!(child_log(&log, "../parent").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_agent_id_with_more_than_four_marks_is_refused() {
        assert!(check_depth("chair~sub~a~sub~b~sub~c~sub~d").is_ok());
        assert!(check_depth("chair~sub~a~sub~b~sub~c~sub~d~sub~e").is_err());
    }

    #[test]
    fn an_agy_call_finds_the_child_conversation_in_the_same_brain_folder() {
        let dir = scratch("agy");
        let brain = dir.join("brain");
        let parent_id = "11111111-2222-3333-4444-555555555555";
        let child_id = "b79eceff-9bd5-489a-9d69-b8dff0280aa0";
        let logs = |id: &str| brain.join(id).join(".system_generated/logs");
        std::fs::create_dir_all(logs(parent_id)).unwrap();
        std::fs::create_dir_all(logs(child_id)).unwrap();
        std::fs::write(logs(child_id).join("transcript_full.jsonl"), "{}\n").unwrap();

        let call = r#"{"step_index":25,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"invoke_subagent","args":{"Prompt":"Say hello and stop.","TypeName":"self"}}]}"#;
        let content = format!(
            "Created At: 2026-10-23T10:14:31+05:30\nCreated the following subagent:\n{}\nThe subagent will send you a message when it has completed its work.",
            serde_json::to_string_pretty(&json!({"conversationId": child_id, "logAbsoluteUri": "file:///elsewhere/transcript.jsonl", "workspaceUris": ["file:///private/tmp/ws"]})).unwrap()
        );
        let result = json!({"step_index":26,"source":"MODEL","type":"GENERIC","status":"DONE","content":content});
        let parent = logs(parent_id).join("transcript.jsonl");
        std::fs::write(&parent, format!("{call}\n{result}\n")).unwrap();

        let log = Log {
            path: parent,
            format: swarm::providers::Provider::Agy,
        };
        let child = child_log(&log, "26").unwrap();
        assert!(child.path.ends_with(format!(
            "{child_id}/.system_generated/logs/transcript_full.jsonl"
        )));
        assert_eq!(child.format, swarm::providers::Provider::Agy);
        assert!(child_log(&log, "27").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_codex_call_finds_the_rollout_of_the_agent_it_spawned() {
        let dir = scratch("codex");
        let day = dir.join("sessions/2026/11/11");
        std::fs::create_dir_all(&day).unwrap();

        let child_id = "0199aaaa-bbbb-cccc-dddd-eeeeffff0001";
        let parent =
            day.join("rollout-2026-11-11T10-00-00-0199aaaa-bbbb-cccc-dddd-eeeeffff0000.jsonl");
        let output = format!(r#"{{"agent_id":"{child_id}","nickname":"Ada"}}"#);
        std::fs::write(
            &parent,
            format!(
                "{}\n",
                json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call_1","output":output}})
            ),
        )
        .unwrap();

        std::fs::write(
            day.join(format!("rollout-2026-11-11T10-01-00-{child_id}.jsonl")),
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{"id":child_id,"source":{"subagent":{"thread_spawn":{"parent_thread_id":"0199aaaa-bbbb-cccc-dddd-eeeeffff0000","depth":1}}}}})
            ),
        )
        .unwrap();

        let log = Log {
            path: parent,
            format: swarm::providers::Provider::Codex,
        };
        assert!(
            child_log(&log, "call_1")
                .unwrap()
                .path
                .to_string_lossy()
                .ends_with(&format!("{child_id}.jsonl"))
        );
        assert!(child_log(&log, "call_2").is_err());

        let agy = Log {
            path: log.path.clone(),
            format: swarm::providers::Provider::Agy,
        };
        assert!(child_log(&agy, "call_1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
