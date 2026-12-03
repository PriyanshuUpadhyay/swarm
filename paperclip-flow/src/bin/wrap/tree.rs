use super::{RUN_ALREADY_RECORDED, Run, record_exists, record_refusal};
use paperclip_flow::{
    needs,
    paperclip::path_id,
    runfile::{self, LockedRun, Outcome, Settlement},
};
use serde_json::Value;
use std::{fs, io, path::Path};

type Refusal = (&'static str, &'static str);

pub(super) fn parent_id(issue: &Value) -> Result<Option<&str>, ()> {
    match issue.get("parentId") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => path_id(id).map(Some).map_err(|_| ()),
        _ => Err(()),
    }
}

pub(super) struct Admitted {
    pub(super) run_lock: LockedRun,
    pub(super) tree_lock: Option<fs::File>,
}

pub(super) fn admit(
    run: &Run,
    state: &Path,
    path: &Path,
    run_lock: LockedRun,
    report_lock_failure: impl FnOnce(&io::Error),
) -> io::Result<Option<Admitted>> {
    let Some(parent) = &run.info.parent_issue_id else {
        return Ok(Some(Admitted {
            run_lock,
            tree_lock: None,
        }));
    };

    // Do not hold either lock across an HTTP call. Recheck for a winner on reacquire.
    drop(run_lock);
    let children = read_children(run, parent);
    let run_lock = LockedRun::acquire(path.to_path_buf()).inspect_err(report_lock_failure)?;
    if record_exists(&run_lock)? {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }

    let (kind, cause) = match children.and_then(|children| reserve(state, run, parent, &children)) {
        Ok(tree_lock) => {
            return Ok(Some(Admitted {
                run_lock,
                tree_lock: Some(tree_lock),
            }));
        }
        Err(refusal) => refusal,
    };

    if kind == needs::TREE_LIMIT {
        eprintln!("flow-wrap: {cause}");
        run.finish(
            state,
            run_lock,
            run.info.record(None),
            Settlement::new(Outcome::NotStarted, cause),
            true,
            Some(kind),
        )?;
    } else {
        record_refusal(state, &run.info, kind, cause, Ok(run_lock))?;
    }
    Ok(None)
}

fn read_children(run: &Run, parent: &str) -> Result<Vec<Value>, Refusal> {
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
    run.api
        .list_children_until(company, parent, run.tree_task_limit, deadline)
        .map_err(|_| ("api_failed", "Paperclip child list lookup failed"))
}

fn reserve(state: &Path, run: &Run, parent: &str, children: &[Value]) -> Result<fs::File, Refusal> {
    // Keep the lock until the wrapper records the start, so another child sees this slot.
    let tree_lock = runfile::lock_tree(state, parent)
        .map_err(|_| ("failed", "could not lock the task tree"))?;
    let mut selected = runfile::tree_run_issues(state, parent)
        .map_err(|_| ("failed", "could not read task tree run history"))?;

    let limit = run.tree_task_limit as usize;
    for id in children.iter().filter_map(|child| child["id"].as_str()) {
        if selected.len() >= limit {
            break;
        }
        selected.insert(id.to_owned());
    }

    if selected.len() <= limit
        && selected.contains(&run.issue_id)
        && children.iter().any(|child| child["id"] == run.issue_id)
    {
        Ok(tree_lock)
    } else {
        Err((needs::TREE_LIMIT, "task is outside the tree task limit"))
    }
}
