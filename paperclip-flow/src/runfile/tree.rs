//! The runs of one parent issue's tree, which flow-wrap's tree limit counts under the tree lock.

use super::*;

pub fn lock_tree(state: &Path, parent_id: &str) -> io::Result<fs::File> {
    let parent_id = path_id(parent_id)?;
    lock::exclusive(
        &dir(state).join(format!("{parent_id}.tree.lock")),
        Instant::now() + lock::STATE_LOCK_WAIT,
    )
}

pub fn tree_run_issues(state: &Path, parent_id: &str) -> io::Result<HashSet<String>> {
    let mut active_paths = HashSet::new();
    for path in scan(state, true)? {
        let path = path?;
        if is_settled(&path) {
            active_paths.insert(path.with_extension(""));
        } else {
            active_paths.insert(path);
        }
    }

    let mut issue_ids = HashSet::new();
    for active in active_paths {
        let record = tree_run_record(&active)?;
        if record[field::PARENT_ISSUE_ID] == parent_id && record[field::CMD_STARTED].is_u64() {
            let id = record[field::ISSUE_ID]
                .as_str()
                .ok_or_else(|| invalid(INVALID_RUN_FILE))?;
            issue_ids.insert(path_id(id)?.to_owned());
        }
    }
    Ok(issue_ids)
}

fn tree_run_record(active: &Path) -> io::Result<Value> {
    if let Some(record) = read_settled(active)? {
        return Ok(record);
    }
    if let Some(record) = read_record(active)? {
        return Ok(record);
    }
    // Settlement may have replaced the active file during the read.
    read_settled(active)?.ok_or_else(|| invalid(INVALID_RUN_FILE))
}
