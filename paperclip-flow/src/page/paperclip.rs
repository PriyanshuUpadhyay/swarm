use super::{Clock, tree};

#[cfg(test)]
mod tests;
use crate::{
    invalid,
    needs::TREE_DEPTH_CAUSE,
    paperclip::{
        Client, HttpStatus, KeychainReadError, LEAD_RESULT_KEY, READ_KEY, SetupError, child_id,
        children_path, parent_id, path_id,
    },
    runfile::{Config, MAX_TREE_TASK_LIMIT},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::Path,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_PARENTS: usize = 20;
const MAX_CHILDREN: usize = 200;
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const READ_BUDGET: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct PaperclipCache {
    refresh: Mutex<()>,
    saved: Mutex<Saved>,
}

type Scope = (String, String);

#[derive(Default)]
struct Saved {
    scope: Option<Scope>,
    checked: Option<Instant>,
    last_good: Option<u64>,
    error: Option<Failure>,
    trees: HashMap<String, Value>,
    unavailable: HashSet<String>,
    fresh: HashSet<String>,
}

impl PaperclipCache {
    pub fn refresh(&self, state: &Path, snapshot: &Value, clock: Clock) {
        self.refresh_at(state, snapshot, clock, Instant::now());
    }

    fn refresh_at(&self, state: &Path, snapshot: &Value, clock: Clock, now: Instant) {
        let _refresh = self.refresh.lock().unwrap_or_else(|e| e.into_inner());
        let scope = settings(state).ok().flatten();

        {
            let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
            if scope != saved.scope {
                *saved = Saved {
                    scope: scope.clone(),
                    ..Saved::default()
                };
            }

            if saved
                .checked
                .is_some_and(|at| now.saturating_duration_since(at) < REFRESH_INTERVAL)
            {
                return;
            }
        }
        let Some((url, project)) = scope else { return };

        let deadline = Instant::now() + READ_BUDGET;
        let parents = parent_ids(snapshot, &project);
        let read = read_board(&url, &project, &parents, clock, deadline);

        let mut saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        saved.checked = Some(Instant::now().max(now));

        saved.fresh.clear();
        let (trees, incomplete) = match read {
            Ok(result) => result,
            Err(error) => {
                saved.error = Some(error);
                return;
            }
        };

        saved.error = incomplete;
        if incomplete.is_none() || trees.iter().any(|(_, tree)| tree.is_some()) {
            saved.last_good = Some(clock.now_unix_secs);
        }
        saved
            .trees
            .retain(|parent, _| parents.contains(&parent.as_str()));
        saved
            .unavailable
            .retain(|parent| parents.contains(&parent.as_str()));

        for (parent, tree) in trees {
            if let Some(tree) = tree {
                saved.unavailable.remove(&parent);
                saved.fresh.insert(parent.clone());
                saved.trees.insert(parent, tree);
            } else {
                saved.unavailable.insert(parent);
            }
        }
    }

    pub fn view(&self, state: &Path, snapshot: &mut Value) {
        let scope = settings(state);
        let saved = self.saved.lock().unwrap_or_else(|e| e.into_inner());
        let visible = saved.scope.as_ref().and_then(|cached| match &scope {
            Ok(Some(scope)) if cached == scope => Some((&*saved, cached.1.as_str())),
            _ => None,
        });

        let error = visible.and_then(|(saved, _)| saved.error);
        let last_good = visible.and_then(|(saved, _)| saved.last_good);

        let (status, last_error) = match (scope, error, last_good) {
            (Ok(None), _, _) => ("not_set_up", None),
            (Err(error), _, _) | (_, Some(error), _) => error.view(),
            (_, _, Some(_)) => ("ok", None),
            _ => ("no_data", None),
        };
        snapshot["paperclip"] = json!({
            "state": status, "last_good_read_unix_secs": last_good, "last_error": last_error,
        });

        snapshot["trees"] = json!(visible.map_or_else(Vec::new, |(saved, project)| {
            let parents = parent_ids(snapshot, project);
            tree::views(
                parents.into_iter().filter_map(|id| {
                    let mut tree = saved.trees.get(id)?.clone();
                    tree["stale"] = json!(!saved.fresh.contains(id));
                    Some(tree)
                }),
                snapshot,
                project,
            )
        }));

        let unavailable = snapshot["unavailable"].as_array_mut();
        if let Some(unavailable) = unavailable {
            if last_error.is_some() {
                unavailable.push(json!("paperclip"));
            }
            if let Some((saved, _)) = visible {
                let mut parents = saved.unavailable.iter().collect::<Vec<_>>();
                parents.sort_unstable();
                unavailable.extend(parents.into_iter().map(|id| json!(format!("tree:{id}"))));
            }
        }
    }
}

fn settings(state: &Path) -> Result<Option<Scope>, Failure> {
    match Config::read(state) {
        Ok(config) => Ok(config.paperclip_api_url.map(|url| (url, config.project_id))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Failure::Misconfigured("Check the Flow config.json file.")),
    }
}

fn parent_ids<'a>(snapshot: &'a Value, project: &str) -> Vec<&'a str> {
    let mut seen = HashSet::new();

    snapshot["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|run| run["project_id"] == project)
        .filter(|run| {
            !(run["state"] == "not_started" && run["settled"]["cause"] == TREE_DEPTH_CAUSE)
        })
        .filter_map(|run| {
            run["parent_issue_id"]
                .as_str()
                .or_else(|| run["issue_id"].as_str())
        })
        .filter(|id| path_id(id).is_ok() && seen.insert(*id))
        .take(MAX_PARENTS)
        .collect()
}

#[derive(Clone, Copy)]
enum Failure {
    Down,
    Refused,
    Misconfigured(&'static str),
}

impl Failure {
    fn view(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Down => ("down", Some("Paperclip does not answer")),
            Self::Refused => ("refused", Some("Paperclip refused the read")),
            Self::Misconfigured(reason) => ("misconfigured", Some(reason)),
        }
    }
}

type TreeReads = Vec<(String, Option<Value>)>;

fn read_board(
    url: &str,
    project: &str,
    parents: &[&str],
    clock: Clock,
    deadline: Instant,
) -> Result<(TreeReads, Option<Failure>), Failure> {
    let client = Client::for_mode(url, READ_KEY, deadline)
        .map_err(|error| health_failure(&error))?
        .ok_or(Failure::Misconfigured(
            "Set the Paperclip read key in Keychain.",
        ))?;

    let mut trees = Vec::with_capacity(parents.len());
    for &parent in parents {
        let tree = match read_tree(&client, project, parent, clock, deadline) {
            Ok(tree) => Some(tree),
            Err(error) if refused(&error) => return Err(Failure::Refused),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                return Ok((trees, Some(Failure::Down)));
            }
            Err(error) if unanswered(&error) => return Err(Failure::Down),
            Err(_) => None,
        };
        trees.push((parent.to_owned(), tree));
    }

    Ok((trees, None))
}

fn health_failure(error: &io::Error) -> Failure {
    if refused(error) {
        return Failure::Refused;
    }
    let source = error.get_ref();
    if source
        .is_some_and(|cause| matches!(cause.downcast_ref::<SetupError>(), Some(SetupError::Origin)))
    {
        Failure::Misconfigured("Set a loopback HTTP URL for Paperclip.")
    } else if source.is_some_and(|cause| cause.is::<KeychainReadError>()) {
        Failure::Misconfigured("Could not read the Paperclip key from Keychain.")
    } else if source.is_some_and(|cause| {
        matches!(
            cause.downcast_ref::<SetupError>(),
            Some(SetupError::Mode | SetupError::Credential)
        )
    }) {
        Failure::Misconfigured("Check the Paperclip deployment mode and read settings.")
    } else {
        Failure::Down
    }
}

fn refused(error: &io::Error) -> bool {
    error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<HttpStatus>())
        .is_some_and(|status| matches!(status.0, 401 | 403))
}

fn unanswered(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::BrokenPipe
    )
}

fn read_tree(
    client: &Client,
    project: &str,
    parent: &str,
    clock: Clock,
    deadline: Instant,
) -> io::Result<Value> {
    let issue = client.read_issue_until(parent, deadline)?;
    if issue["projectId"] != project || parent_id(&issue)?.is_some() {
        return Err(invalid("Paperclip tree parent did not match"));
    }
    let company = paperclip_id(&issue["companyId"])?;
    let mut children = Vec::new();
    let mut seen = HashSet::new();

    let truncated = 'pages: loop {
        let path = format!(
            "{}&includeBlockedBy=true&offset={}",
            children_path(company, parent, MAX_TREE_TASK_LIMIT),
            children.len()
        );
        let batch = client
            .request_until("GET", &path, None, &[], deadline)?
            .require_success()?;
        let batch = batch
            .as_array()
            .ok_or_else(|| invalid("invalid Paperclip child list"))?;

        if batch.is_empty() {
            break false;
        }

        for item in batch {
            if children.len() == MAX_CHILDREN {
                break 'pages true;
            }
            let id = child_id(item, parent)?;
            if !seen.insert(id.to_owned()) {
                return Err(invalid("invalid Paperclip child list"));
            }
            children.push(child_view(item, id)?);
        }
    };

    let reason = read_lead_reason(client, parent, deadline)?;
    Ok(json!({
        "parent_issue_id": parent, "issue_key": title_field(&issue, "identifier")?,
        "title": title_field(&issue, "title")?, "children": children,
        "read_unix_secs": clock.now_unix_secs, "truncated": truncated, "reason": reason,
    }))
}

fn read_lead_reason(
    client: &Client,
    parent: &str,
    deadline: Instant,
) -> io::Result<Option<String>> {
    let path = format!("/api/issues/{parent}/documents/{LEAD_RESULT_KEY}");
    let reply = client.request_until("GET", &path, None, &[], deadline)?;
    if reply.status == 404 {
        return Ok(None);
    }

    let document = reply.require_success()?;
    if document["key"] != LEAD_RESULT_KEY || document["issueId"] != parent {
        return Err(invalid("invalid Paperclip lead result"));
    }

    let body = title_field(&document, "body")?;
    Ok(body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            line.chars()
                .filter(|c| !c.is_control())
                .take(240)
                .collect::<String>()
        }))
}

fn paperclip_id(value: &Value) -> io::Result<&str> {
    path_id(value.as_str().unwrap_or_default())
}

fn title_field<'a>(value: &'a Value, key: &str) -> io::Result<&'a str> {
    value[key]
        .as_str()
        .ok_or_else(|| invalid("invalid Paperclip display field"))
}

fn child_view(item: &Value, id: &str) -> io::Result<Value> {
    let blockers = item["blockedBy"]
        .as_array()
        .ok_or_else(|| invalid("invalid Paperclip blockers"))?;

    let blocked_by = blockers
        .iter()
        .map(|blocker| {
            Ok(json!({
                "issue_id": paperclip_id(&blocker["id"])?,
                "issue_key": title_field(blocker, "identifier")?,
                "status": title_field(blocker, "status")?,
            }))
        })
        .collect::<io::Result<Vec<_>>>()?;

    Ok(json!({
        "issue_id": id, "issue_key": title_field(item, "identifier")?,
        "title": title_field(item, "title")?, "status": title_field(item, "status")?,
        "blocked_by": blocked_by,
    }))
}
