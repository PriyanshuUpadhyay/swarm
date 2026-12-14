// Workspace defaults, options, and creation.
use super::*;
use crate::view::pr_meta::{self, PrWorktreeMeta};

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

fn lookup_pr(common: &str, number: u64) -> Result<(PrWorktreeMeta, String)> {
    let repo = github_origin(common)?;
    let mut command = Command::new("gh");
    command
        .current_dir(common)
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            &format!("github.com/{repo}"),
            "--json",
            "number,headRefName,isCrossRepository,headRefOid",
        ])
        .env("GH_PROMPT_DISABLED", "1");

    let (result, overflow) =
        discovery::run_command_capped(&mut command, 20, 64 * 1024).map_err(Error::Failed)?;
    if overflow {
        return Err(Error::Failed("GitHub returned too much PR data".into()));
    }
    let pr: Value =
        serde_json::from_str(&output(result)?).map_err(|e| Error::Failed(e.to_string()))?;
    if pr["number"].as_u64() != Some(number) {
        return Err(Error::Invalid(
            "GitHub returned a different pull request".into(),
        ));
    }

    let head_ref = pr["headRefName"]
        .as_str()
        .filter(|name| pr_meta::valid_git_ref_name(name))
        .ok_or_else(|| Error::Invalid("GitHub returned an invalid pull request branch".into()))?;
    let is_cross_repository = pr["isCrossRepository"]
        .as_bool()
        .ok_or_else(|| Error::Invalid("GitHub did not identify the PR source".into()))?;
    let oid = pr["headRefOid"]
        .as_str()
        .filter(|s| matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(|| Error::Invalid("GitHub returned an invalid PR commit".into()))?;

    let meta = PrWorktreeMeta {
        pr: number,
        head_ref_name: head_ref.to_owned(),
        is_cross_repository,
    };
    Ok((meta, oid.to_owned()))
}

/// A worktree record can outlive its checkout. Check the actual root, repository and HEAD
/// together. Existing named branches may have local commits; detached reviews must match exactly.
fn checkout_matches(
    path: &str,
    common: &str,
    branch: Option<&str>,
    oid: Option<&str>,
) -> Result<bool> {
    let result = git(
        path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "HEAD",
            "--symbolic-full-name",
            "HEAD",
        ],
    )?;
    let Ok(info) = output(result) else {
        return Ok(false);
    };

    let mut parts = info.rsplitn(3, '\n');
    let paths = format!("{path}\n{common}");
    let reference = branch.map_or_else(|| "HEAD".into(), |name| format!("refs/heads/{name}"));
    Ok(parts.next() == Some(reference.as_str())
        && parts
            .next()
            .is_some_and(|id| oid.is_none_or(|want| want == id))
        && parts.next() == Some(paths.as_str()))
}

fn reusable_pr_checkout(
    root: &Path,
    common: &str,
    owner: &OwnerChoices,
    meta: &PrWorktreeMeta,
    oid: &str,
    prefer_branch: bool,
) -> Result<Option<String>> {
    let list = check_git(common, &["worktree", "list", "--porcelain", "-z"])?;
    let worktrees = discovery::parse_worktrees(list.as_bytes());
    let active = |wt: &crate::view::tree::WorkspaceFact| {
        !wt.bare && !wt.missing && !owner.archived.contains(&wt.path)
    };
    let allowed = |path: &str| {
        checked_path(root, path, true).is_ok_and(|resolved| resolved == Path::new(path))
    };

    let head = meta.head_ref_name.as_str();
    if prefer_branch
        && let Some(wt) = worktrees
            .iter()
            .find(|w| active(w) && w.branch.as_deref() == Some(head))
        && allowed(&wt.path)
        && checkout_matches(&wt.path, common, Some(head), None)?
    {
        return Ok(Some(wt.path.clone()));
    }

    // Bound sidecar reads even when a project has many unrelated detached worktrees.
    const MAX_DETACHED: usize = 64;
    for wt in worktrees
        .into_iter()
        .filter(|w| active(w) && w.detached)
        .take(MAX_DETACHED)
    {
        if allowed(&wt.path)
            && pr_meta::read_pr_meta(Path::new(&wt.path)).as_ref() == Some(meta)
            && checkout_matches(&wt.path, common, None, Some(oid))?
        {
            return Ok(Some(wt.path));
        }
    }

    Ok(None)
}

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
        .filter(|n| crate::view::fields::valid_pr_number(*n))
        .ok_or_else(|| Error::Invalid("Enter a positive pull request number".into()))?;
    let refs = references(common)?;
    let fallback = refs
        .default_branch
        .as_deref()
        .ok_or_else(|| Error::Invalid("The first workspace must start a new branch".into()))?;

    let (meta, oid) = lookup_pr(common, number)?;
    let head = meta.head_ref_name.as_str();
    let default = crate::task::default_branch(Path::new(common));
    let default = default
        .as_deref()
        .unwrap_or_else(|| fallback.strip_prefix("origin/").unwrap_or(fallback));
    let prefer_branch = !meta.is_cross_repository && head != default;

    // A local ref also blocks creation of its parent or child, but not a sibling.
    let create_branch = prefer_branch
        && !refs
            .local
            .iter()
            .chain(&refs.held)
            .any(|name| Path::new(name).starts_with(head) || Path::new(head).starts_with(name));
    if !create_branch
        && let Some(path) = reusable_pr_checkout(root, common, owner, &meta, &oid, prefer_branch)?
    {
        return Ok((path, json!({}), false));
    }

    let folder_setting = request.folder.as_deref().unwrap_or(folder).trim();
    let parent = worktree_parent(root, project, folder_setting)?;
    let target = if request.name.trim().is_empty() {
        pick_pr_folder(&parent, number, head, prefer_branch)?
    } else {
        let candidate = parent.join(slug(&request.name));
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return Err(Error::Invalid(format!(
                "A folder already exists at {}",
                candidate.display()
            )));
        }
        candidate
    };
    let path = target.to_str().ok_or(Error::Forbidden)?;

    check_git(
        common,
        &["fetch", "origin", &format!("refs/pull/{number}/head")],
    )?;
    let fetched = check_git(common, &["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
    if fetched != oid {
        return Err(Error::Failed(format!(
            "PR #{number} changed during the fetch. Try again."
        )));
    }

    std::fs::create_dir_all(&parent)?;
    if create_branch {
        check_git(
            common,
            &["worktree", "add", "-b", head, "--", path, &fetched],
        )?;
    } else {
        check_git(
            common,
            &["worktree", "add", "--detach", "--", path, &fetched],
        )?;
    }

    if !checkout_matches(path, common, create_branch.then_some(head), Some(&fetched))? {
        return Err(Error::Failed(format!(
            "Git did not check out the expected PR #{number} at {path}"
        )));
    }
    if !create_branch {
        pr_meta::write_pr_meta(&target, &meta).map_err(|err| {
            Error::Failed(format!("Created the PR worktree at {path}, but {err}"))
        })?;
    }

    let settings = json!({
        "worktreeFolder": (folder_setting != seed).then_some(folder_setting),
    });
    Ok((path.to_owned(), settings, true))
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
    let resolved_common = checked_path(root, common, true)?;
    let (folder, prefix, seed) = defaults(project, owner);
    if matches!(request.mode, Mode::Pr) {
        let common = resolved_common.to_str().ok_or(Error::Forbidden)?;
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
