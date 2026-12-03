use crate::{
    Result, board, check,
    fixture::Fixture,
    lifecycle::{AgentMode, checkout},
    log, request, send, text, wait,
};
use paperclip_flow::{
    needs,
    paperclip::{Client, LEAD_RESULT_KEY, issue, path_id},
    runfile::Config,
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

const CHILDREN: [&str; 3] = ["Make the change", "Test the change", "Document the change"];
const READ_BUDGET: Duration = Duration::from_secs(2);
const REASON: &str = "The scratch lead found three tasks.";

pub(super) fn run(f: &Fixture) -> Result<()> {
    check(f.queue.is_none(), "run the tree check without STAGE0_BOARD")?;
    let config = Config::read(&f.scratch)?;
    let project = config.project_id;
    let limit = config.tree_task_limit as usize;
    check(
        limit + 1 == CHILDREN.len(),
        "the scratch tree needs one child past the configured limit",
    )?;

    let lead_agent = f.agent("script lead", AgentMode::TreeLead, 30, "")?;
    let routine = send(
        &f.board,
        "POST",
        &format!("{}/routines", f.scope()),
        json!({
            "title": "Stage 2 tree check", "projectId": project,
            "assigneeAgentId": lead_agent, "concurrencyPolicy": "always_enqueue",
        }),
    )?;

    let run = send(
        &f.board,
        "POST",
        &format!("/api/routines/{}/run", text(&routine, "id")?),
        json!({}),
    )?;
    let parent = text(&run, "linkedIssueId")?;
    check(
        f.state(&parent, true)?["projectId"] == project,
        "routine lead is outside the Flow project",
    )?;

    let first_run = settled(f, &parent, "")?;
    check(
        first_run["settled"]["outcome"] == "blocked",
        "first lead did not settle blocked",
    )?;

    let before = children(&f.board, f.company_id(), &parent)?;
    check(
        before.len() == limit,
        "interrupted lead did not leave the expected number of children",
    )?;

    patch(f, &parent, json!({"status": issue::TODO}))?;
    let next_run = settled(f, &parent, &text(&first_run, "run_id")?)?;
    check(
        next_run["settled"]["outcome"] == "done",
        "restarted lead did not finish",
    )?;

    let after = children(&f.board, f.company_id(), &parent)?;
    check(
        after.len() == CHILDREN.len()
            && before
                .iter()
                .zip(&after)
                .all(|(old, new)| old["id"] == new["id"]),
        "lead restart did not preserve the existing children and add only the missing child",
    )?;
    check(
        after.iter().all(|child| child["projectId"] == project),
        "child did not inherit the Flow project",
    )?;

    log(format!(
        "restart kept the first {limit} child IDs and added one child"
    ))?;

    let document = crate::get(
        &f.board,
        &format!("/api/issues/{parent}/documents/{LEAD_RESULT_KEY}"),
        true,
    )?;
    check(
        document["body"] == REASON,
        "wrapper settlement replaced the lead document",
    )?;

    let holder = f.agent("hold a checkout", AgentMode::HeldExit0, 30, "")?;
    let runner = f.agent("check wrapper admission", AgentMode::Exit0, 30, "")?;
    let first = text(&after[0], "id")?;
    let waiting = text(&after[1], "id")?;
    let excess = text(&after[limit], "id")?;

    let early = request(
        &f.board,
        "PATCH",
        &format!("/api/issues/{waiting}"),
        Some(&json!({"status": "in_progress", "assigneeAgentId": runner})),
        &[],
        true,
    )?;
    check(
        early.status == 422 && early.body["error"] == "Issue is blocked by unresolved blockers",
        "early move did not get the Paperclip blocker error",
    )?;

    assign(f, &first, &holder)?;
    let held = f.active(&first)?;
    check(
        checkout(&f.board, &first, &runner)?.status == 409,
        "second checkout did not get a conflict",
    )?;
    fs::File::create(board::finish_path(&f.scratch, &held.run_id))?;
    check(
        settled(f, &first, "")?["settled"]["outcome"] == "done",
        "first task did not run",
    )?;

    assign(f, &waiting, &runner)?;
    check(
        settled(f, &waiting, "")?["settled"]["outcome"] == "done",
        "second task did not run after its blocker cleared",
    )?;

    check_refusal(f, &excess, &runner, "task is outside the tree task limit")?;
    let grandchild = add_child(&f.board, f.company_id(), &first, "Too deep", None)?;
    check_refusal(
        f,
        &text(&grandchild, "id")?,
        &runner,
        needs::TREE_DEPTH_CAUSE,
    )
}

pub(super) fn lead(client: &Client, scratch: &Path, parent: &str) -> Result<()> {
    let root = client.read_issue_until(parent, Instant::now() + READ_BUDGET)?;
    let company = text(&root, "companyId")?;
    let config = Config::read(scratch)?;
    let project = config.project_id;
    let prior = children(client, &company, parent)?;
    log(format!(
        "script lead listed {} existing children before making any",
        prior.len()
    ))?;

    if prior.is_empty() {
        let mut blocker = None;
        for &title in CHILDREN.iter().take(config.tree_task_limit as usize) {
            let child = add_child(client, &company, parent, title, blocker.as_deref())?;
            check(
                child["projectId"] == project,
                "child did not inherit the project from parentId",
            )?;
            blocker = Some(text(&child, "id")?);
        }

        return Err(io::Error::other(
            "scratch interruption before the last child",
        ));
    }

    for title in CHILDREN {
        if !prior.iter().any(|child| child["title"] == title) {
            let child = add_child(client, &company, parent, title, None)?;
            check(
                child["projectId"] == project,
                "new child did not inherit the project",
            )?;
        }
    }

    send(
        client,
        "PUT",
        &format!("/api/issues/{parent}/documents/{LEAD_RESULT_KEY}"),
        json!({"title":"Flow lead result", "format":"markdown", "body": REASON}),
    )?;
    Ok(())
}

fn children(client: &Client, company: &str, parent: &str) -> Result<Vec<Value>> {
    client.list_children_until(
        company,
        parent,
        CHILDREN.len() as u64 + 1,
        Instant::now() + READ_BUDGET,
    )
}

fn add_child(
    client: &Client,
    company: &str,
    parent: &str,
    title: &str,
    blocker: Option<&str>,
) -> Result<Value> {
    let mut body = json!({"title": title, "parentId": parent});
    if let Some(id) = blocker {
        body["blockedByIssueIds"] = json!([id]);
    }
    send(
        client,
        "POST",
        &format!("/api/companies/{}/issues", path_id(company)?),
        body,
    )
}

fn patch(f: &Fixture, issue: &str, body: Value) -> Result<()> {
    send(
        &f.board,
        "PATCH",
        &format!("/api/issues/{}", path_id(issue)?),
        body,
    )
    .map(|_| ())
}

fn assign(f: &Fixture, issue: &str, agent: &str) -> Result<()> {
    patch(
        f,
        issue,
        json!({"assigneeAgentId": agent, "status": issue::TODO}),
    )
}

fn settled(f: &Fixture, issue: &str, previous: &str) -> Result<Value> {
    wait(35, "scratch wrapper settlement", || {
        for row in f.runs(issue, false)? {
            let run = text(&row, "id")?;
            if run != previous
                && !crate::run_is_live(&row)
                && let Some(record) = f.settled(&run)?
            {
                log(format!(
                    "settled issue {issue}: run {run} outcome {}",
                    record["settled"]["outcome"]
                ))?;
                return Ok(Some(record));
            }
        }

        Ok(None)
    })
}

fn check_refusal(f: &Fixture, child: &str, agent: &str, cause: &str) -> Result<()> {
    assign(f, child, agent)?;
    let record = settled(f, child, "")?;
    let run = text(&record, "run_id")?;

    check(
        record["settled"]["outcome"] == "not_started"
            && record["settled"]["cause"] == cause
            && record["cmd_started_unix_secs"].is_null()
            && f.starts(&run)? == 0
            && f.needs(child, &run, Some(needs::TREE_LIMIT))?,
        "wrapper did not refuse the task before CMD",
    )?;

    let comments = f.comments(child, true)?;
    check(
        f.state(child, true)?["status"] == issue::BLOCKED
            && crate::array(&comments)?.iter().any(|comment| {
                comment["body"]
                    .as_str()
                    .is_some_and(|body| body.contains(cause))
            }),
        "wrapper did not block and comment on the refused task",
    )
}
