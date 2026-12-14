// Workspace defaults, options, and creation.
use super::*;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewWorkspace {
    pub project: String,
    #[serde(default)]
    pub name: String,
    pub folder: Option<String>,
    pub prefix: Option<String>,
    pub mode: Mode,
    pub base: Option<String>,
    pub branch: Option<String>,
    pub pr: Option<u64>,
    pub issue: Option<u64>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    NewBranch,
    ExistingBranch,
    Pr,
    Issue,
}
pub fn defaults(project: &Project, owner: &OwnerChoices) -> (String, String, String) {
    let seed = if common(project)
        .is_some_and(|c| Path::new(c).file_name().is_some_and(|n| n == ".bare"))
    {
        "wt/".into()
    } else {
        format!("../{}-worktrees", project.name)
    };
    let settings = owner
        .project_defaults
        .get(&project.path)
        .unwrap_or(&Value::Null);
    let folder = settings["worktreeFolder"]
        .as_str()
        .unwrap_or(&seed)
        .trim()
        .to_owned();
    let prefix = settings["branchPrefix"]
        .as_str()
        .unwrap_or("swarm/")
        .trim()
        .to_owned();
    (folder, prefix, seed)
}
pub fn options(project: &Project, owner: &OwnerChoices) -> Result<Value> {
    let common = common(project)
        .ok_or_else(|| Error::Invalid("New Workspace needs a Git project".into()))?;
    let mut value =
        serde_json::to_value(references(common)?).map_err(|e| Error::Failed(e.to_string()))?;
    let (folder, prefix, seed) = defaults(project, owner);
    value["folder"] = folder.into();
    value["prefix"] = prefix.into();
    value["seedFolder"] = seed.into();
    value["seedPrefix"] = "swarm/".into();
    value["setup_script"] = setup_script(owner, &project.path).map_or(Value::Null, Into::into);
    Ok(value)
}

/// The project's saved setup script, which runs in each new worktree; None when it has none.
pub fn setup_script<'a>(owner: &'a OwnerChoices, project: &str) -> Option<&'a str> {
    owner
        .project_defaults
        .get(project)
        .and_then(|s| s["setup_script"].as_str())
}

/// The folder that holds a project's new worktrees, from the worktree folder setting: `~/` is
/// the home folder, and any other relative path starts at the project's folder, so the default
/// `../<name>-worktrees` sits beside it.
fn worktree_folder(project: &Project, setting: &str) -> Result<PathBuf> {
    let setting = setting.trim();
    if setting.is_empty() {
        return Err(Error::Invalid("Enter a worktree folder".into()));
    }
    Ok(if let Some(suffix) = setting.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME").ok_or(Error::Forbidden)?).join(suffix)
    } else {
        Path::new(&project.path).join(setting)
    })
}

/// The checked folder that holds a project's new worktrees; each one is `slug(name)` in it.
pub fn worktree_parent(root: &Path, project: &Project, setting: &str) -> Result<PathBuf> {
    let folder = worktree_folder(project, setting)?;
    checked_path(root, &folder.to_string_lossy(), false)
}

/// Picks a free folder under `parent` for an auto-named PR worktree, trying `head_ref` first
/// (when not conflicting with a fork/default branch) and falling back to `pr-<number>[-N]`.
fn pick_pr_folder(
    parent: &Path,
    number: u64,
    head_ref: &str,
    prefer_head_slug: bool,
) -> Result<PathBuf> {
    let mut candidates = Vec::new();
    if prefer_head_slug {
        candidates.push(slug(head_ref));
    }
    candidates.push(format!("pr-{number}"));
    for suffix in 2..=99 {
        candidates.push(format!("pr-{number}-{suffix}"));
    }
    for name in candidates {
        let candidate = parent.join(&name);
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(Error::Invalid(format!(
        "No free worktree folder for PR #{number} in {}",
        parent.display()
    )))
}

/// Creates a PR worktree correlated to the PR's `headRefName` without colliding with local
/// branches:
/// - Reuses an active checked-out worktree on `headRefName` for same-repo, non-default PRs.
/// - Reuses an active detached PR worktree already tracking this PR number.
/// - Checks out a new local `headRefName` branch when absent locally for same-repo, non-default PRs.
/// - Falls back to a detached `FETCH_HEAD` worktree with `swarm-pr.json` metadata when a fork PR,
///   default branch, or existing local branch would collide.
fn create_pr_workspace(
    root: &Path,
    project: &Project,
    owner: &OwnerChoices,
    request: &NewWorkspace,
    common: &str,
    folder: &str,
    seed: &str,
) -> Result<(String, Value, bool)> {
    let number = request
        .pr
        .filter(|n| *n > 0 && *n <= i64::MAX as u64)
        .ok_or_else(|| Error::Invalid("Enter a positive pull request number".into()))?;
    let refs = references(common)?;
    if refs.default_branch.is_none() {
        return Err(Error::Invalid(
            "The first workspace must start a new branch".into(),
        ));
    }
    let mut command = Command::new("gh");
    command
        .current_dir(common)
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--json",
            "number,headRefName,isCrossRepository",
        ])
        .env("GH_PROMPT_DISABLED", "1");
    let pr = output(discovery::run_command(&mut command, 20).map_err(Error::Failed)?)?;
    let pr: Value = serde_json::from_str(&pr).map_err(|e| Error::Failed(e.to_string()))?;
    if pr["number"].as_u64() != Some(number) {
        return Err(Error::Invalid(
            "GitHub returned a different pull request".into(),
        ));
    }
    let head_ref = pr["headRefName"]
        .as_str()
        .map(str::trim)
        .filter(|name| crate::view::pr_meta::valid_git_ref_name(name))
        .ok_or_else(|| Error::Invalid("GitHub returned an invalid pull request branch".into()))?;
    let is_cross_repo = pr["isCrossRepository"].as_bool().unwrap_or(false);
    let default_local = refs
        .default_branch
        .as_deref()
        .map(|b| b.strip_prefix("origin/").unwrap_or(b));
    let is_default_branch = default_local == Some(head_ref);
    let state = crate::task::branch_state(Path::new(common), head_ref);

    if !is_cross_repo
        && !is_default_branch
        && let crate::task::BranchState::Checkout(existing) = &state
        && existing.is_dir()
    {
        let existing = existing.to_string_lossy().into_owned();
        if !owner.archived.contains(&existing) {
            return Ok((existing, json!({}), false));
        }
    }

    let existing_list = git(common, &["worktree", "list", "--porcelain", "-z"])?;
    if existing_list.status.success() {
        for wt in discovery::parse_worktrees(&existing_list.stdout) {
            if !wt.bare
                && wt.detached
                && !wt.missing
                && Path::new(&wt.path).is_dir()
                && !owner.archived.contains(&wt.path)
                && crate::view::pr_meta::read_pr_meta(Path::new(&wt.path))
                    .is_some_and(|meta| meta.pr == number)
            {
                return Ok((wt.path, json!({}), false));
            }
        }
    }

    let folder_setting = request.folder.as_deref().unwrap_or(folder).trim();
    let parent = worktree_parent(root, project, folder_setting)?;
    let target = if !request.name.trim().is_empty() {
        let candidate = parent.join(slug(&request.name));
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return Err(Error::Invalid(format!(
                "A folder already exists at {}",
                candidate.display()
            )));
        }
        candidate
    } else {
        pick_pr_folder(
            &parent,
            number,
            head_ref,
            !is_cross_repo && !is_default_branch,
        )?
    };
    let path = target.to_str().ok_or(Error::Forbidden)?;

    let can_checkout_branch =
        !is_cross_repo && !is_default_branch && state == crate::task::BranchState::Absent;
    check_git(
        common,
        &["fetch", "origin", &format!("refs/pull/{number}/head")],
    )?;
    std::fs::create_dir_all(&parent)?;
    if can_checkout_branch {
        check_git(
            common,
            &["worktree", "add", "-b", head_ref, "--", path, "FETCH_HEAD"],
        )?;
    } else {
        check_git(
            common,
            &["worktree", "add", "--detach", "--", path, "FETCH_HEAD"],
        )?;
    }

    let listing = git(common, &["worktree", "list", "--porcelain", "-z"])?;
    if !listing.status.success() {
        output(listing)?;
        unreachable!();
    }
    let created = discovery::parse_worktrees(&listing.stdout)
        .into_iter()
        .find(|w| {
            w.path == path
                && if can_checkout_branch {
                    w.branch.as_deref() == Some(head_ref)
                } else {
                    w.detached
                }
        })
        .ok_or_else(|| {
            Error::Failed(format!(
                "Git created PR #{number} worktree, but did not list it"
            ))
        })?;

    if !can_checkout_branch {
        let meta = crate::view::pr_meta::PrWorktreeMeta {
            pr: number,
            head_ref_name: head_ref.to_owned(),
            is_cross_repository: is_cross_repo,
        };
        crate::view::pr_meta::write_pr_meta(Path::new(&created.path), &meta)
            .map_err(Error::Failed)?;
    }
    let settings = json!({
        "worktreeFolder": (folder_setting != seed).then_some(folder_setting),
    });
    Ok((created.path, settings, true))
}

/// Creates a workspace, or opens the worktree that already has the picked existing branch.
/// Returns its path, the project settings it changes, and whether git made a new worktree. A new
/// branch whose name is taken is `Error::Exists`, so the dialog can offer to open or reopen it.
pub fn create_workspace(
    root: &Path,
    project: &Project,
    owner: &OwnerChoices,
    request: &NewWorkspace,
) -> Result<(String, Value, bool)> {
    let common = common(project)
        .ok_or_else(|| Error::Invalid("New Workspace needs a Git project".into()))?;
    checked_path(root, &project.path, true)?;
    checked_path(root, common, true)?;
    let (folder, prefix, seed) = defaults(project, owner);
    if matches!(request.mode, Mode::Pr) {
        return create_pr_workspace(root, project, owner, request, common, &folder, &seed);
    }
    let prefix = request.prefix.as_deref().unwrap_or(&prefix).trim();
    let branch = branch_name(&request.name, prefix).ok_or_else(|| {
        Error::Invalid("Enter a name and prefix that make a valid Git branch".into())
    })?;
    let state = |name: &str| crate::task::branch_state(Path::new(common), name);
    match request.mode {
        Mode::ExistingBranch => {
            let existing = request.branch.as_deref().unwrap_or("");
            let name = existing.strip_prefix("origin/").unwrap_or(existing);
            if let crate::task::BranchState::Checkout(path) = state(name)
                && references(common)?.checkouts.contains_key(name)
            {
                return Ok((path.to_string_lossy().into_owned(), json!({}), false));
            }
        }
        Mode::NewBranch | Mode::Issue => match state(&branch) {
            crate::task::BranchState::Absent => {}
            crate::task::BranchState::Free => {
                return Err(Error::Exists { branch, path: None });
            }
            crate::task::BranchState::Checkout(path) => {
                return Err(Error::Exists {
                    branch,
                    path: Some(path.to_string_lossy().into_owned()),
                });
            }
        },
        Mode::Pr => unreachable!(),
    }
    let folder_setting = request.folder.as_deref().unwrap_or(&folder).trim();
    let parent = worktree_parent(root, project, folder_setting)?;
    let target = parent.join(slug(&request.name));
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(Error::Invalid(format!(
            "A folder already exists at {}",
            target.display()
        )));
    }
    let path = target.to_str().ok_or(Error::Forbidden)?;
    let refs = references(common)?;
    let mut args = vec!["worktree", "add"];
    let expected;
    match request.mode {
        Mode::NewBranch | Mode::Issue => {
            let base = request
                .base
                .as_deref()
                .unwrap_or_else(|| refs.bases.first().map(String::as_str).unwrap_or(""));
            if refs.default_branch.is_none() {
                if !base.is_empty() {
                    return Err(Error::Invalid(
                        "The first workspace starts without a base".into(),
                    ));
                }
                args.extend(["--orphan", "-b", &branch, "--", path]);
            } else {
                if !refs.bases.iter().any(|b| b == base) {
                    return Err(Error::Invalid("Select a known base branch".into()));
                }
                // A remote base is fetched first, so the branch starts from origin as it is now.
                // No upstream, so a plain push cannot go to the base branch.
                if let Some(name) = base.strip_prefix("origin/") {
                    check_git(common, &["fetch", "--quiet", "origin", name]).map_err(|e| {
                        Error::Failed(format!(
                            "Swarm could not fetch {base}, so it made no workspace. Try again. {e}"
                        ))
                    })?;
                    args.push("--no-track");
                }
                args.extend(["-b", &branch, "--", path, base]);
            }
            expected = branch.clone();
        }
        Mode::ExistingBranch => {
            let existing = request.branch.as_deref().unwrap_or("");
            if refs.default_branch.is_none() || !refs.branches.iter().any(|b| b == existing) {
                return Err(Error::Invalid("Select a free existing branch".into()));
            }
            expected = existing
                .strip_prefix("origin/")
                .unwrap_or(existing)
                .to_owned();
            if expected != existing {
                args.extend(["--track", "-b", &expected, "--", path, existing]);
            } else {
                args.extend(["--", path, existing]);
            }
        }
        Mode::Pr => unreachable!(),
    }
    std::fs::create_dir_all(&parent)?;
    check_git(common, &args)?;
    let listing = git(common, &["worktree", "list", "--porcelain", "-z"])?;
    if !listing.status.success() {
        output(listing)?;
        unreachable!();
    }
    let created = discovery::parse_worktrees(&listing.stdout)
        .into_iter()
        .find(|w| w.path == path && w.branch.as_deref() == Some(&expected))
        .ok_or_else(|| {
            Error::Failed(format!(
                "Git created {expected}, but did not list its worktree"
            ))
        })?;
    let settings = json!({
        "worktreeFolder": (folder_setting != seed).then_some(folder_setting),
        "branchPrefix": (prefix != "swarm/").then_some(prefix),
    });
    Ok((created.path, settings, true))
}
