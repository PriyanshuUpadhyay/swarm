//! PR identity checks from the Swift GitHubInspection boundary.
use super::{
    discovery::{DeadlineExpired, run_before},
    fields::valid_pr_number,
};
use serde_json::Value;
use std::{
    cell::RefCell,
    collections::BTreeSet,
    time::{Duration, Instant},
};

const GH: &str = "gh";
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
pub fn lookup(path: &str) -> Option<Value> {
    lookup_until(path, Instant::now() + LOOKUP_TIMEOUT)
}
pub fn lookup_until(path: &str, deadline: Instant) -> Option<Value> {
    let mut matches = lookup_open_until(path, deadline)?;
    (matches.len() <= 1).then(|| matches.pop().unwrap_or(Value::Null))
}

pub(super) fn lookup_open_until(path: &str, deadline: Instant) -> Option<Vec<Value>> {
    lookup_bounded(path, deadline, false, None).ok().flatten()
}

pub(super) fn lookup_for_chip(
    path: &str,
    branch: Option<&str>,
    deadline: Instant,
) -> Result<Option<Vec<Value>>, LookupError> {
    lookup_bounded(path, deadline, true, branch)
}

fn lookup_bounded(
    path: &str,
    deadline: Instant,
    include_merged: bool,
    expected_branch: Option<&str>,
) -> Result<Option<Vec<Value>>, LookupError> {
    let failure = RefCell::new(None);
    let command = |program: &str, args: &[&str], gh_head: Option<&str>| {
        if failure.borrow().is_some() {
            return None;
        }

        let output = run_before(program, args, deadline);
        match output {
            Err(cut) => *failure.borrow_mut() = Some(LookupError::Deadline(cut)),
            // Git can have no result, as for a detached HEAD. A failed gh read is not a no-PR result.
            Ok(None) => {
                *failure.borrow_mut() =
                    gh_head.map(|head| LookupError::CommandFailed { head: head.into() });
            }
            Ok(output) => return output,
        }
        None
    };

    let response = lookup_matching(path, include_merged, expected_branch, command);
    failure.into_inner().map_or(Ok(response), Err)
}

fn lookup_matching(
    path: &str,
    include_merged: bool,
    expected_branch: Option<&str>,
    command: impl Fn(&str, &[&str], Option<&str>) -> Option<Vec<u8>>,
) -> Option<Vec<Value>> {
    let git = |args: &[&str]| {
        let mut flags = vec!["-C", path];
        flags.extend(args);
        String::from_utf8(command("git", &flags, None)?)
            .ok()
            .map(|s| s.trim().to_owned())
    };

    let Some(branch) = git(&["symbolic-ref", "--quiet", "--short", "HEAD"]) else {
        let meta = super::pr_meta::read_pr_meta(std::path::Path::new(path))?;
        return lookup_detached_pr(&meta, include_merged, expected_branch, &git, &command);
    };
    if expected_branch.is_some_and(|expected| expected != branch) {
        return None;
    }
    let head = git(&["rev-parse", "HEAD"])?;
    let remotes: Vec<_> = git(&["remote"])?.lines().map(str::to_owned).collect();
    let push = [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".into(),
        format!("branch.{branch}.remote"),
    ]
    .iter()
    .find_map(|key| git(&["config", "--get", key]).filter(|v| v != "." && !v.is_empty()))
    .or_else(|| {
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
    let head_repository = head_repositories.first()?.clone();

    let mut targets = BTreeSet::from([head_repository.clone()]);
    for remote in remotes {
        if let Some(repo) =
            git(&["remote", "get-url", "--", &remote]).and_then(|url| repository(&url))
        {
            targets.insert(repo);
        }
    }
    let gh = |args: &[&str]| {
        command(GH, args, Some(&head)).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };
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
                &branch,
                "--state",
                state,
                "--limit",
                "100",
                "--json",
                "number,title,updatedAt,state,isDraft,baseRefName,baseRefOid,headRefName,headRefOid,headRepository,reviewDecision,statusCheckRollup,url",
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
                let url_repo = request["url"]
                    .as_str()?
                    .strip_prefix("https://github.com/")?
                    .strip_suffix(&format!("/pull/{number}"))?;
                if name(url_repo).as_ref() != Some(target) || !identities.insert((target, number)) {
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

    if git(&["symbolic-ref", "--quiet", "--short", "HEAD"])? != branch
        || git(&["rev-parse", "HEAD"])? != head
    {
        return None;
    }

    Some(matches.into_iter().map(|(_, _, request)| request).collect())
}

fn lookup_detached_pr(
    meta: &super::pr_meta::PrWorktreeMeta,
    include_merged: bool,
    expected_branch: Option<&str>,
    git: &impl Fn(&[&str]) -> Option<String>,
    command: &impl Fn(&str, &[&str], Option<&str>) -> Option<Vec<u8>>,
) -> Option<Vec<Value>> {
    if expected_branch.is_some_and(|expected| expected != meta.head_ref_name) {
        return None;
    }
    let head = git(&["rev-parse", "HEAD"])?;
    let origin_url = git(&["remote", "get-url", "--", "origin"])?;
    let origin_repo = repository(&origin_url)?;
    let number = meta.pr;
    if !valid_pr_number(number) {
        return None;
    }
    let request = command(
        GH,
        &[
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            &format!("github.com/{origin_repo}"),
            "--json",
            "number,title,updatedAt,state,isDraft,baseRefName,baseRefOid,headRefName,headRefOid,headRepository,reviewDecision,statusCheckRollup,url",
        ],
        Some(&head),
    )
    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())?;

    if request["number"].as_u64() != Some(number)
        || request["headRefName"].as_str() != Some(meta.head_ref_name.as_str())
        || request["baseRefOid"].as_str().is_none_or(str::is_empty)
        || request["headRefOid"].as_str().is_none_or(str::is_empty)
    {
        return None;
    }
    let url_repo = request["url"]
        .as_str()?
        .strip_prefix("https://github.com/")?
        .strip_suffix(&format!("/pull/{number}"))?;
    if name(url_repo).as_deref() != Some(origin_repo.as_str()) {
        return None;
    }
    let keep = match request["state"].as_str()? {
        "OPEN" => true,
        "MERGED" => include_merged && request["headRefOid"] == head,
        _ => false,
    };
    if git(&["symbolic-ref", "--quiet", "--short", "HEAD"]).is_some()
        || git(&["rev-parse", "HEAD"])? != head
    {
        return None;
    }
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
