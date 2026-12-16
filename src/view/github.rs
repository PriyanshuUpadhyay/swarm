//! PR identity checks from the Swift GitHubInspection boundary.
use super::{
    discovery::{self, DeadlineExpired, run_before},
    fields::valid_pr_number,
    pr_meta::PrWorktreeMeta,
    tree::Checkout,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    time::{Duration, Instant},
};

const GH: &str = "gh";
const PR_FIELDS: &str = "number,title,updatedAt,state,isDraft,baseRefName,baseRefOid,headRefName,headRefOid,headRepository,reviewDecision,statusCheckRollup,url";
pub(super) const LOOKUP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub enum LookupError {
    Deadline(DeadlineExpired),
    CommandFailed { head: String },
}

pub fn repository(remote: &str) -> Option<String> {
    let path = remote
        .strip_prefix("git@github.com:")
        .or_else(|| remote.strip_prefix("https://github.com/"))
        .or_else(|| remote.strip_prefix("ssh://git@github.com/"))?;
    if path.contains(['?', '#']) {
        return None;
    }
    name(path.strip_suffix(".git").unwrap_or(path))
}
pub fn name(path: &str) -> Option<String> {
    let parts: Vec<_> = path.split('/').collect();
    (parts.len() == 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && *p != "."
                && *p != ".."
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        }))
    .then(|| path.to_ascii_lowercase())
}

pub(super) fn pr_repository(url: &Value, number: u64) -> Option<String> {
    let path = url
        .as_str()?
        .strip_prefix("https://github.com/")?
        .strip_suffix(&format!("/pull/{number}"))?;
    name(path)
}

pub fn lookup(path: &str) -> Option<Value> {
    lookup_until(path, Instant::now() + LOOKUP_TIMEOUT)
}
pub fn lookup_until(path: &str, deadline: Instant) -> Option<Value> {
    let mut matches = lookup_open_until(path, deadline)?.requests;
    (matches.len() <= 1).then(|| matches.pop().unwrap_or(Value::Null))
}

pub(super) struct Lookup {
    pub checkout: Checkout,
    pub requests: Vec<Value>,
}

pub(super) fn lookup_open_until(path: &str, deadline: Instant) -> Option<Lookup> {
    lookup_bounded(path, deadline, false, None).ok().flatten()
}

pub(super) fn lookup_for_chip(
    path: &str,
    checkout: Option<&Checkout>,
    deadline: Instant,
) -> Result<Option<Vec<Value>>, LookupError> {
    let Some(checkout) = checkout else {
        return Ok(None);
    };
    Ok(lookup_bounded(path, deadline, true, Some(checkout))?.map(|lookup| lookup.requests))
}

fn lookup_bounded(
    path: &str,
    deadline: Instant,
    include_merged: bool,
    expected: Option<&Checkout>,
) -> Result<Option<Lookup>, LookupError> {
    let failure = RefCell::new(None);
    let command = |program: &str, args: &[&str], gh_head: Option<&str>| {
        if failure.borrow().is_some() {
            return None;
        }

        let output = run_before(program, args, deadline);
        match output {
            Err(cut) => *failure.borrow_mut() = Some(LookupError::Deadline(cut)),
            // Git can have no result, as for an unset config key. A failed gh read is not a no-PR result.
            Ok(None) => {
                *failure.borrow_mut() =
                    gh_head.map(|head| LookupError::CommandFailed { head: head.into() });
            }
            Ok(output) => return output,
        }
        None
    };

    let response = lookup_matching(path, include_merged, expected, command);
    failure.into_inner().map_or(Ok(response), Err)
}

fn lookup_matching(
    path: &str,
    include_merged: bool,
    expected: Option<&Checkout>,
    command: impl Fn(&str, &[&str], Option<&str>) -> Option<Vec<u8>>,
) -> Option<Lookup> {
    let git = |args: &[&str]| {
        let mut flags = vec!["-C", path];
        flags.extend(args);
        String::from_utf8(command("git", &flags, None)?)
            .ok()
            .map(|s| s.trim().to_owned())
    };

    let current = || {
        let checkout = discovery::checkout(path, &git(&["branch", "--show-current"])?)?;
        if let Some(repo) = checkout.bound_repo()
            && repository(&git(&["remote", "get-url", "--", "origin"])?)? != repo
        {
            return None;
        }
        Some(checkout)
    };

    let checkout = current()?;
    if expected.is_some_and(|expected| *expected != checkout) {
        return None;
    }
    let head = git(&["rev-parse", "HEAD"])?;
    let gh = |args: &[&str]| {
        command(GH, args, Some(&head)).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };

    let requests = match &checkout {
        Checkout::Branch(branch) | Checkout::ReviewBranch { branch, .. } => {
            let (repo, targets) = branch_repositories(branch, checkout.bound_repo(), &git, &gh)?;
            lookup_branch(branch, &repo, targets, &head, include_merged, &gh)?
        }
        Checkout::Pr(meta) => lookup_pr(meta, &head, include_merged, &gh)?,
    };

    if current()? != checkout || git(&["rev-parse", "HEAD"])? != head {
        return None;
    }
    Some(Lookup { checkout, requests })
}

fn push_repository(
    branch: &str,
    remotes: &[String],
    git: &impl Fn(&[&str]) -> Option<String>,
) -> Option<String> {
    let configured = [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".into(),
        format!("branch.{branch}.remote"),
    ]
    .iter()
    .find_map(|key| git(&["config", "--get", key]).filter(|v| v != "." && !v.is_empty()));

    let push = configured.or_else(|| {
        if remotes.iter().any(|r| r == "origin") {
            Some("origin".into())
        } else if remotes.len() == 1 {
            Some(remotes[0].clone())
        } else {
            None
        }
    })?;

    if !remotes.contains(&push) {
        return None;
    }
    let urls = git(&["remote", "get-url", "--push", "--all", "--", &push])?;
    let head_repositories: Option<BTreeSet<_>> = urls.lines().map(repository).collect();
    let head_repositories = head_repositories?;
    if head_repositories.len() != 1 {
        return None;
    }
    head_repositories.into_iter().next()
}

fn branch_repositories(
    branch: &str,
    bound_repo: Option<&str>,
    git: &impl Fn(&[&str]) -> Option<String>,
    gh: &impl Fn(&[&str]) -> Option<Value>,
) -> Option<(String, BTreeSet<String>)> {
    let remotes: Vec<_> = git(&["remote"])?.lines().map(str::to_owned).collect();
    let head_repository = match bound_repo {
        Some(repo) => repo.to_owned(),
        None => push_repository(branch, &remotes, git)?,
    };

    let mut targets = BTreeSet::from([head_repository.clone()]);
    for remote in remotes {
        // A named review already verified origin as its head, not its only possible base.
        if bound_repo.is_some() && remote == "origin" {
            continue;
        }
        if let Some(repo) =
            git(&["remote", "get-url", "--", &remote]).and_then(|url| repository(&url))
        {
            targets.insert(repo);
        }
    }

    let info = gh(&[
        "repo",
        "view",
        &format!("github.com/{head_repository}"),
        "--json",
        "nameWithOwner,parent",
    ])?;
    if info["nameWithOwner"].as_str().and_then(name).as_deref() != Some(&head_repository) {
        return None;
    }

    if !info["parent"].is_null() {
        targets.insert(name(&format!(
            "{}/{}",
            info["parent"]["owner"]["login"].as_str()?,
            info["parent"]["name"].as_str()?
        ))?);
    }

    Some((head_repository, targets))
}

fn lookup_branch(
    branch: &str,
    head_repository: &str,
    targets: BTreeSet<String>,
    head: &str,
    include_merged: bool,
    gh: &impl Fn(&[&str]) -> Option<Value>,
) -> Option<Vec<Value>> {
    let matching = |state: &str| {
        let mut matches = Vec::new();
        let mut identities = BTreeSet::new();

        for target in &targets {
            let requests = gh(&[
                "pr",
                "list",
                "--repo",
                &format!("github.com/{target}"),
                "--head",
                branch,
                "--state",
                state,
                "--limit",
                "100",
                "--json",
                PR_FIELDS,
            ])?;

            let requests = requests.as_array()?;
            if requests.len() >= 100 {
                return None;
            }
            for request in requests.iter().filter(|r| r["headRefName"] == branch) {
                let repo = request["headRepository"]["nameWithOwner"]
                    .as_str()
                    .and_then(name)?;
                if repo != head_repository {
                    continue;
                }

                let number = request["number"].as_u64()?;
                if !valid_pr_number(number)
                    || request["state"] != state.to_ascii_uppercase()
                    || request["baseRefOid"].as_str()?.is_empty()
                    || request["headRefOid"].as_str()?.is_empty()
                {
                    return None;
                }

                if pr_repository(&request["url"], number)?.as_str() != target
                    || !identities.insert((target, number))
                {
                    return None;
                }
                matches.push((target, number, request.clone()));
            }
        }
        Some(matches)
    };

    let mut matches = matching("open")?;

    if matches.is_empty() && include_merged {
        matches = matching("merged")?;
        if matches.len() > 1 {
            return None;
        }
        matches.retain(|(_, _, request)| request["headRefOid"] == head);
    } else if matches.len() > 1 {
        if matches.iter().any(|(_, _, pr)| {
            updated_at(pr).is_none() || pr["title"].as_str().is_none_or(|s| s.trim().is_empty())
        }) {
            return None;
        }

        matches.sort_by(|(repo_a, n_a, a), (repo_b, n_b, b)| {
            updated_at(b)
                .cmp(&updated_at(a))
                .then_with(|| repo_a.cmp(repo_b))
                .then_with(|| n_a.cmp(n_b))
        });
    }

    Some(matches.into_iter().map(|(_, _, request)| request).collect())
}

fn lookup_pr(
    meta: &PrWorktreeMeta,
    head: &str,
    include_merged: bool,
    gh: &impl Fn(&[&str]) -> Option<Value>,
) -> Option<Vec<Value>> {
    if meta.detached_oid.as_deref() != Some(head) {
        return None;
    }
    let number = meta.pr;

    let request = gh(&[
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        &format!("github.com/{}", meta.repo),
        "--json",
        PR_FIELDS,
    ])?;

    if request["number"].as_u64() != Some(number)
        || request["headRefName"].as_str() != Some(meta.head_ref_name.as_str())
        || request["baseRefOid"].as_str().is_none_or(str::is_empty)
        || request["headRefOid"].as_str().is_none_or(str::is_empty)
    {
        return None;
    }

    if pr_repository(&request["url"], number)? != meta.repo {
        return None;
    }

    let keep = match request["state"].as_str()? {
        "OPEN" => true,
        "MERGED" => include_merged && request["headRefOid"] == head,
        _ => false,
    };
    Some(if keep { vec![request] } else { Vec::new() })
}

/// GitHub prints UTC RFC 3339. The fixed-width part and an optional decimal fraction sort separately.
fn updated_at(pr: &Value) -> Option<(&str, &str)> {
    let time = pr["updatedAt"].as_str()?.strip_suffix('Z')?;
    let (seconds, fraction) = time.split_once('.').unwrap_or((time, ""));
    if time.ends_with('.') || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    if seconds.len() != 19
        || seconds.get(4..5) != Some("-")
        || seconds.get(7..8) != Some("-")
        || seconds.get(10..11) != Some("T")
        || seconds.get(13..14) != Some(":")
        || seconds.get(16..17) != Some(":")
    {
        return None;
    }

    let digits = |range: std::ops::Range<usize>| {
        let part = seconds.get(range)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse::<u32>().ok()
    };

    let year = digits(0..4)?;
    let days = match digits(5..7)? {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => return None,
    };

    (year > 0
        && (1..=days).contains(&digits(8..10)?)
        && digits(11..13)? < 24
        && digits(14..16)? < 60
        && digits(17..19)? <= 60)
        .then_some((seconds, fraction.trim_end_matches('0')))
}
