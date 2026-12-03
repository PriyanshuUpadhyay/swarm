use super::paperclip_link;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) fn views<'a>(
    trees: impl Iterator<Item = &'a Value>,
    snapshot: &Value,
    project: &str,
) -> Vec<Value> {
    let runs = latest_runs(snapshot, project);
    let config = &snapshot["config"];
    let base = config["paperclip_web_url"].as_str();
    let limit = config["tree_task_limit"].as_u64().unwrap_or_default();
    trees
        .map(|tree| view(tree.clone(), &runs, base, limit))
        .collect()
}

fn view(mut tree: Value, runs: &HashMap<&str, &Value>, base: Option<&str>, limit: u64) -> Value {
    let root = tree["parent_issue_id"].as_str().unwrap_or_default();
    let lead = runs
        .get(root)
        .filter(|run| run["parent_issue_id"].is_null());
    let tasks = tree["children"].as_array().map_or(0, Vec::len);
    let reason = tree
        .as_object_mut()
        .and_then(|fields| fields.remove("reason"));
    let kind = lead_kind(lead.copied(), tasks, limit);

    tree["paperclip_url"] = json!(issue_url(&tree, base));
    tree["lead_run_id"] = lead.map_or(Value::Null, |run| run["run_id"].clone());
    tree["lead_result"] = json!({"kind": kind, "tasks": tasks, "limit": limit, "reason": reason});

    if let Some(children) = tree["children"].as_array_mut() {
        for child in children {
            let run = child["issue_id"].as_str().and_then(|id| runs.get(id));
            child["run_id"] = run.map_or(Value::Null, |run| run["run_id"].clone());
            child["paperclip_url"] = json!(issue_url(child, base));
        }
    }
    tree
}

fn latest_runs<'a>(snapshot: &'a Value, project: &str) -> HashMap<&'a str, &'a Value> {
    let mut runs = HashMap::new();
    for run in snapshot["runs"].as_array().into_iter().flatten() {
        if run["project_id"] == project
            && let Some(issue) = run["issue_id"].as_str()
        {
            runs.entry(issue).or_insert(run);
        }
    }
    runs
}

fn lead_kind(lead: Option<&Value>, tasks: usize, limit: u64) -> &'static str {
    let state = lead.and_then(|run| run["state"].as_str());
    match state {
        Some("working") => "working",
        Some("blocked" | "stopped" | "not_started") => "incomplete",
        _ if tasks as u64 >= limit && limit != 0 => "limit_reached",
        _ if tasks != 0 => "made",
        _ => "no_task",
    }
}

fn issue_url(issue: &Value, base: Option<&str>) -> Option<String> {
    paperclip_link(base?, issue["issue_key"].as_str()?)
}
