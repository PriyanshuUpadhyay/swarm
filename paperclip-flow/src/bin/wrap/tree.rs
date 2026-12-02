use super::Run;
use paperclip_flow::{needs, paperclip::path_id};
use serde_json::Value;

pub(super) fn parent_id(issue: &Value) -> Result<Option<&str>, ()> {
    match issue.get("parentId") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => path_id(id).map(Some).map_err(|_| ()),
        _ => Err(()),
    }
}

pub(super) fn check(run: &Run, parent: &str) -> Result<(), (&'static str, &'static str)> {
    let deadline = run.admission_deadline;
    let parent_issue = run
        .api
        .read_issue_until(parent, deadline)
        .map_err(|_| ("api_failed", "Paperclip parent issue lookup failed"))?;
    match parent_id(&parent_issue) {
        Ok(Some(_)) => return Err((needs::TREE_LIMIT, "task is a child of a child")),
        Err(()) => {
            return Err((
                "api_failed",
                "Paperclip parent issue has an invalid parentId",
            ));
        }
        Ok(None) => {}
    }

    let company = parent_issue["companyId"]
        .as_str()
        .ok_or(("api_failed", "Paperclip parent issue has no company ID"))?;
    let limit = run
        .info
        .config
        .as_ref()
        .expect("admitted run has a configuration")
        .tree_task_limit;
    let children = run
        .api
        .list_children_until(company, parent, limit, deadline)
        .map_err(|_| ("api_failed", "Paperclip child list lookup failed"))?;
    if children.iter().any(|child| child["id"] == run.issue_id) {
        Ok(())
    } else {
        Err((needs::TREE_LIMIT, "task is outside the tree task limit"))
    }
}
