//! A chat's background tasks, read from each live agent's log by the reader that `reader()` names
//! for its provider (ADR 0104): Claude, Codex, AGY, and Pi.
//!
//! Claude Code runs them inside its own process, so nothing outside can stop them or type into
//! them. Its log names each one: a tool result with `toolUseResult.backgroundTaskId` (a shell) or
//! `toolUseResult.isAsync` (a subagent), and later a `<task-notification>` with the end state.

use super::*;
use swarm::providers::Provider;

/// A task title keeps its first line, cut to this many characters.
const TITLE_CHARS: usize = 200;
/// How every Claude task output file name ends.
pub(super) const OUTPUT_SUFFIX: &str = ".output";

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum TaskKind {
    Shell,
    Agent,
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub(super) struct Task {
    pub(super) id: String,
    pub(super) agent: String,
    pub(super) kind: TaskKind,
    pub(super) title: String,
    /// The notification's status (`completed`, `failed`, `killed`, ...), `running`, or `unknown`.
    pub(super) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) summary: Option<String>,
    /// The log record's own timestamp for the launch, for the chat's running timer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) started_at: Option<String>,
    #[serde(skip)]
    pub(super) output: Option<PathBuf>,
    /// The process group a Pi task leads, so a task whose end the log never records is checked live.
    #[serde(skip)]
    pub(super) pid: Option<i32>,
}

impl Task {
    /// A task that has just started, so `running`; the Claude reader sets its end state after it
    /// has read the whole log.
    fn new(
        agent: &str,
        id: &str,
        kind: TaskKind,
        title: &str,
        started_at: Option<&str>,
        output: Option<PathBuf>,
    ) -> Task {
        Task {
            id: id.into(),
            agent: agent.into(),
            kind,
            title: title_of(title),
            status: "running".into(),
            summary: None,
            started_at: started_at.map(str::to_string),
            output,
            pid: None,
        }
    }
}

/// The task status for a command's exit code.
fn exit_status(code: &str) -> String {
    if code == "0" { "completed" } else { "failed" }.into()
}

/// Every background task one live agent's Claude log names, oldest first. A task with no end
/// record shows `running` only while its output file is still there, since a restart or a cleanup
/// can drop the notification.
pub(super) fn tasks(agent: &str, log: &str) -> Vec<Task> {
    let mut titles: HashMap<String, String> = HashMap::new();
    let mut found: Vec<Task> = Vec::new();
    let mut ends: HashMap<String, (String, Option<String>)> = HashMap::new();
    for line in log.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if line.contains("<task-notification>")
            && let Some(text) = notice(&record)
            && let Some(id) = view::tagged(text, "task-id").map(str::trim)
        {
            let status = view::tagged(text, "status").unwrap_or("").trim();
            let summary = view::tagged(text, "summary").map(|s| s.trim().to_string());
            if !status.is_empty() {
                ends.insert(id.into(), (status.into(), summary));
            }
        }
        let content = record.pointer("/message/content").and_then(Value::as_array);
        if record["type"] == "assistant" {
            for block in content.into_iter().flatten() {
                if block["type"] == "tool_use"
                    && let Some(id) = block["id"].as_str()
                {
                    let input = &block["input"];
                    let title = input["description"]
                        .as_str()
                        .or_else(|| input["command"].as_str())
                        .unwrap_or("");
                    titles.insert(id.into(), title.into());
                }
            }
            continue;
        }
        let result = &record["toolUseResult"];
        let (id, kind) = if let Some(id) = result["backgroundTaskId"].as_str() {
            (id, TaskKind::Shell)
        } else if result["isAsync"] == true
            && let Some(id) = result["agentId"].as_str()
        {
            (id, TaskKind::Agent)
        } else {
            continue;
        };
        // The panel and the ticket name a shell by its id, so a task with none cannot be shown.
        if id.is_empty() {
            continue;
        }
        let block = content.and_then(|blocks| blocks.first());
        let call = block.and_then(|b| b["tool_use_id"].as_str()).unwrap_or("");
        let mut texts = Vec::new();
        if let Some(block) = block {
            strings(&block["content"], &mut texts);
        }
        let title = result["description"]
            .as_str()
            .map(str::to_string)
            .or_else(|| titles.get(call).cloned())
            .unwrap_or_default();
        found.retain(|task| task.id != id);
        found.push(Task::new(
            agent,
            id,
            kind,
            &title,
            record["timestamp"].as_str(),
            texts.iter().find_map(|text| output_path(text)),
        ));
    }
    for task in &mut found {
        (task.status, task.summary) = match ends.remove(&task.id) {
            Some(end) => end,
            None if task.output.as_ref().is_some_and(|path| path.is_file()) => {
                ("running".into(), None)
            }
            None => ("unknown".into(), None),
        };
    }
    found
}

/// Every background terminal one live Codex agent's log names, oldest first. Codex unified exec
/// answers a command that outlives its wait with `Process running with session ID <n>`; the
/// session is running until a later `write_stdin` poll answers `Process exited with code <c>`.
/// Only the header, the text before `Output:`, is read: the command's own output may print either
/// phrase.
pub(super) fn codex_tasks(agent: &str, log: &str) -> Vec<Task> {
    // The command and the log time of the call, which is the launch; its answer comes after the wait.
    let mut commands: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut polls: HashMap<String, String> = HashMap::new();
    let mut found: Vec<Task> = Vec::new();

    for line in log.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let payload = &record["payload"];
        let call = payload["call_id"].as_str().unwrap_or("");

        match payload["type"].as_str() {
            Some("function_call") => {
                let args: Value = payload["arguments"]
                    .as_str()
                    .and_then(|text| serde_json::from_str(text).ok())
                    .unwrap_or_default();
                match payload["name"].as_str() {
                    Some("exec_command") => {
                        let cmd = args["cmd"].as_str().unwrap_or("");
                        let at = record["timestamp"].as_str().map(str::to_string);
                        commands.insert(call.into(), (cmd.into(), at));
                    }
                    Some("write_stdin") => {
                        if let Some(id) = args["session_id"].as_i64() {
                            polls.insert(call.into(), id.to_string());
                        }
                    }
                    _ => {}
                }
            }
            Some("function_call_output") => {
                let Some(text) = payload["output"].as_str() else {
                    continue;
                };
                let header = text.split_once("Output:").map_or(text, |(head, _)| head);

                if let Some(id) = number_after(header, "Process running with session ID ") {
                    if let Some((cmd, started_at)) = commands.get(call)
                        && !found.iter().any(|task| task.id == id)
                    {
                        found.push(Task::new(
                            agent,
                            &id,
                            TaskKind::Shell,
                            cmd,
                            started_at.as_deref(),
                            None,
                        ));
                    }
                } else if let Some(id) = polls.get(call)
                    && let Some(code) = number_after(header, "Process exited with code ")
                    && let Some(task) = found.iter_mut().find(|task| task.id == *id)
                {
                    task.status = exit_status(&code);
                }
            }
            _ => {}
        }
    }

    found
}

/// Every background task one live AGY agent's log names, oldest first. A `GENERIC` step with status
/// `RUNNING` says `Tool is running as a background task with task id: <conv>/task-<n>` and holds a
/// `Task Description:` line; a later `SYSTEM_MESSAGE` step with `sender=<that id>` ends it. The
/// task's log file lies outside the folder that the panel's read-only view opens (ADR 0104), so the
/// row has no log.
pub(super) fn agy_tasks(agent: &str, log: &str) -> Vec<Task> {
    const START: &str = "Tool is running as a background task with task id: ";
    let mut found: Vec<Task> = Vec::new();

    for line in log.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(text) = record["content"].as_str() else {
            continue;
        };

        if record["type"] == "GENERIC" && record["status"] == "RUNNING" {
            let Some(id) = text
                .split_once(START)
                .and_then(|(_, rest)| rest.lines().next())
                .map(str::trim)
                .filter(|id| !id.is_empty() && !found.iter().any(|task| task.id == *id))
            else {
                continue;
            };

            let described = text
                .split_once("Task Description: ")
                .map_or("", |(_, rest)| rest);

            found.push(Task::new(
                agent,
                id,
                TaskKind::Shell,
                described,
                record["created_at"].as_str(),
                None,
            ));
        } else if record["type"] == "SYSTEM_MESSAGE"
            && let Some((_, rest)) = text.split_once("sender=")
            && let Some(sender) = rest.split_whitespace().next()
            && let Some(task) = found.iter_mut().find(|task| task.id == sender)
        {
            // A timer (`schedule`) ends with its prompt and no exit code.
            task.status = number_after(text, "Command exited with code ")
                .map_or("completed".into(), |code| exit_status(&code));
        }
    }

    found
}

/// Every background process one live Pi agent's log names, oldest first. The `@aliou/pi-processes`
/// tool result of `process start` holds the process record; a later `process list` result or an
/// `ad-process:notification` message gives its end state. A success with `onSuccess: "ignore"`
/// writes no notice, so such a process shows `running` until the agent lists it. The output file
/// lies outside the folder that the panel's read-only view opens (ADR 0104), so the row has no log.
pub(super) fn pi_tasks(agent: &str, log: &str) -> Vec<Task> {
    let mut found: Vec<Task> = Vec::new();

    for line in log.lines() {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let message = &record["message"];
        let details = if record["type"] == "custom_message" {
            &record["details"]
        } else {
            &message["details"]
        };

        if record["customType"] == "ad-process:notification" {
            let status = match details["kind"].as_str() {
                Some("success") => "completed",
                Some("failure" | "crash") => "failed",
                Some("killed") => "killed",
                // A log match is no end.
                _ => continue,
            };
            if let Some(task) = found
                .iter_mut()
                .find(|task| details["processId"] == task.id.as_str())
            {
                task.status = status.into();
            }
            continue;
        }

        if message["role"] != "toolResult" || message["toolName"] != "process" {
            continue;
        }
        match details["action"].as_str() {
            Some("start") => {
                let process = &details["process"];
                let Some(id) = process["id"].as_str().filter(|id| !id.is_empty()) else {
                    continue;
                };
                let title = process["name"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .or_else(|| process["command"].as_str())
                    .unwrap_or("");
                found.retain(|task| task.id != id);
                let mut task = Task::new(
                    agent,
                    id,
                    TaskKind::Shell,
                    title,
                    record["timestamp"].as_str(),
                    None,
                );
                task.pid = process["pid"]
                    .as_i64()
                    .and_then(|pid| i32::try_from(pid).ok())
                    .filter(|pid| *pid > 1);
                // A process that ends before `start` answers is reported in this record only.
                if let Some(status) = pi_end(process) {
                    task.status = status;
                }
                found.push(task);
            }
            Some("list") => {
                for process in details["processes"].as_array().into_iter().flatten() {
                    if let Some(task) = found
                        .iter_mut()
                        .find(|task| process["id"] == task.id.as_str())
                        && let Some(status) = pi_end(process)
                    {
                        task.status = status;
                    }
                }
            }
            _ => {}
        }
    }

    found
}

/// The end state of a pi-processes record, or `None` while it still runs or stops.
fn pi_end(process: &Value) -> Option<String> {
    match process["status"].as_str()? {
        "exited" if process["success"] == true => Some("completed".into()),
        "exited" => Some("failed".into()),
        "killed" => Some("killed".into()),
        _ => None,
    }
}

/// The number in the word after `label`. AGY ends its exit code with a period (`code 1.`).
fn number_after(text: &str, label: &str) -> Option<String> {
    let word = text[text.find(label)? + label.len()..]
        .split_whitespace()
        .next()?;
    word.trim_end_matches('.')
        .parse::<i64>()
        .ok()
        .map(|n| n.to_string())
}

/// A task title keeps its first line, cut to `TITLE_CHARS` characters.
fn title_of(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(TITLE_CHARS)
        .collect()
}

/// The text of a record that Claude Code writes for a task notification: the queued notice, the
/// prompt it becomes, or its attachment. A tool result or a prompt snapshot that quotes the tag is
/// not one.
fn notice(record: &Value) -> Option<&str> {
    let text = match record["type"].as_str()? {
        "queue-operation" => record["content"].as_str(),
        "user" => record.pointer("/message/content")?.as_str(),
        "attachment" if record["attachment"]["type"] == "queued_command" => {
            record.pointer("/attachment/prompt")?.as_str()
        }
        _ => None,
    }?;
    text.trim_start()
        .starts_with("<task-notification>")
        .then_some(text)
}

/// The output file a launch result names: `Output is being written to: <path>.output.` for a
/// shell, `output_file: <path>` for a subagent.
fn output_path(text: &str) -> Option<PathBuf> {
    let start = ["Output is being written to: ", "output_file: "]
        .iter()
        .find_map(|label| text.find(label).map(|at| at + label.len()))?;
    let rest = &text[start..];
    let end = rest.find(OUTPUT_SUFFIX)? + OUTPUT_SUFFIX.len();
    Some(PathBuf::from(&rest[..end]))
}

fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|item| strings(item, out)),
        Value::Object(map) => map.values().for_each(|item| strings(item, out)),
        _ => {}
    }
}

#[derive(Deserialize)]
pub(super) struct BackgroundQuery {
    pub(super) session: String,
}

/// The live agents in a session's hub list.
pub(super) fn live_agents(agents: &Value) -> impl Iterator<Item = &Value> {
    agents
        .as_array()
        .into_iter()
        .flatten()
        .filter(|agent| agent["alive"] == true)
}

/// A reader of one provider's log: the agent id and the log text give its background tasks.
type Reader = fn(&str, &str) -> Vec<Task>;

/// The background reader of a provider. The match is exhaustive, so a new provider shows here.
fn reader(provider: Provider) -> Reader {
    match provider {
        Provider::Claude => tasks,
        Provider::Codex => codex_tasks,
        Provider::Agy => agy_tasks,
        Provider::Pi => pi_tasks,
    }
}

/// A tool reply may confirm only that a job started, not that the work finished.
pub(super) fn unfinished_work(provider: Provider, log: &str) -> bool {
    reader(provider)("handoff", log)
        .iter()
        .any(|task| task.status != "completed")
}

/// The live agents of a session with a known provider and a log, as (agent id, reader, log path).
fn agent_logs(app: &Server, session: &str) -> Vec<(String, Reader, PathBuf)> {
    let hub = app.hub.lock().unwrap();

    live_agents(&hub.agents[session])
        .filter_map(|agent| {
            let read = reader(Provider::parse(agent["provider"].as_str()?)?);
            let log = agent["log"].as_str().filter(|log| !log.is_empty())?;

            Some((agent["id"].as_str()?.to_string(), read, PathBuf::from(log)))
        })
        .collect()
}

/// Every background task of the session's live agents.
pub(super) fn session_tasks(app: &Server, session: &str) -> Vec<Task> {
    agent_logs(app, session)
        .into_iter()
        .flat_map(|(agent, read, log)| {
            // ponytail: reads each whole log per call; keep an offset per log if a long chat lags.
            let text = std::fs::read_to_string(log).unwrap_or_default();
            read(&agent, &text)
        })
        .collect()
}

pub(super) async fn background(
    State(app): State<App>,
    Query(query): Query<BackgroundQuery>,
) -> Result<Json<Value>, ApiError> {
    let tasks = blocking(move || {
        let tasks = session_tasks(&app, &query.session);
        tasks
            .iter()
            .map(|task| {
                let mut value = json!(task);
                if task.status == "running" && !still_running(task) {
                    value["status"] = json!("unknown");
                }
                value["output"] = json!(task.kind == TaskKind::Shell && task.output.is_some());
                value
            })
            .collect::<Vec<_>>()
    })
    .await?;
    Ok(Json(json!({"tasks": tasks})))
}

#[path = "background/running.rs"]
mod running;
pub(super) use running::RunningTasks;
use running::still_running;

#[cfg(test)]
#[path = "background/tests.rs"]
mod tests;
