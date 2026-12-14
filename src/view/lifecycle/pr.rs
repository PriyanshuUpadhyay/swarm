//! PR placement uses the requested GitHub repository, not the branch's configured push remote.
use super::*;
use crate::view::{
    github,
    pr_meta::{self, PrWorktreeMeta},
    tree::WorkspaceFact,
};

const PLACEMENT_TIMEOUT: Duration = Duration::from_secs(90);
const PR_LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
const PR_LOOKUP_MAX_BYTES: usize = 64 * 1024;
const MAX_DETACHED: usize = 64;
const MAX_FOLDER_SUFFIX: usize = 99;

pub(super) fn pr_details(
    path: &str,
    repo: &str,
    number: u64,
    deadline: Instant,
) -> Result<(PrWorktreeMeta, String)> {
    const FIELDS: [&str; 5] = [
        "number",
        "headRefName",
        "isCrossRepository",
        "headRefOid",
        "url",
    ];

    let mut command = Command::new("gh");
    command
        .current_dir(path)
        .args([
            "pr",
            "view",
            &number.to_string(),
            "--repo",
            &format!("github.com/{repo}"),
            "--json",
            &FIELDS.join(","),
        ])
        .env("GH_PROMPT_DISABLED", "1");

    let deadline = deadline.min(Instant::now() + PR_LOOKUP_TIMEOUT);
    let (result, overflow) =
        discovery::command_output(&mut command, deadline, Some(PR_LOOKUP_MAX_BYTES))?;
    if overflow {
        return Err(Error::Failed("GitHub returned too much PR data".into()));
    }

    let pr: Value =
        serde_json::from_str(&output(result)?).map_err(|e| Error::Failed(e.to_string()))?;
    let [id, branch, cross_repo, commit, url] = FIELDS;
    if pr[id].as_u64() != Some(number)
        || github::pr_repository(&pr[url], number).as_deref() != Some(repo)
    {
        return Err(Error::Invalid(
            "GitHub returned a different pull request".into(),
        ));
    }

    let head_ref = pr[branch]
        .as_str()
        .filter(|name| pr_meta::valid_git_ref_name(name))
        .ok_or_else(|| Error::Invalid("GitHub returned an invalid pull request branch".into()))?;
    let is_cross_repository = pr[cross_repo]
        .as_bool()
        .ok_or_else(|| Error::Invalid("GitHub did not identify the PR source".into()))?;
    let oid = pr[commit]
        .as_str()
        .filter(|s| pr_meta::valid_oid(s))
        .ok_or_else(|| Error::Invalid("GitHub returned an invalid PR commit".into()))?;

    let meta = PrWorktreeMeta {
        repo: repo.to_owned(),
        pr: number,
        detached_oid: None,
        head_ref_name: head_ref.to_owned(),
        is_cross_repository,
        is_default_branch: false,
    };
    Ok((meta, oid.to_owned()))
}

struct Placement<'a> {
    root: &'a Path,
    common: &'a str,
    deadline: Instant,
    automated: bool,
}

impl Placement<'_> {
    fn git(&self, args: &[&str]) -> Result<String> {
        // Before trust is granted, even a post-checkout hook could run code from the PR.
        output(git_with_hooks(
            self.common,
            args,
            self.deadline,
            !self.automated,
        )?)
    }

    fn origin(&self, path: &str, expected_repo: Option<&str>) -> Result<String> {
        let repo = github_origin_until(path, self.deadline)?;
        if expected_repo.is_some_and(|expected| !repo.eq_ignore_ascii_case(expected)) {
            return Err(Error::Invalid(
                "The requested PR repository does not match the GitHub origin.".into(),
            ));
        }
        Ok(repo)
    }

    fn default_branch(&self, bare: bool) -> Result<String> {
        if let Some(default) = discovery::local_default_branch(self.common, bare, self.deadline)? {
            return Ok(default);
        }

        // With no local origin/HEAD, an ordinary checkout's HEAD could be any topic branch.
        self.git(&["ls-remote", "--symref", "origin", "HEAD"])?
            .lines()
            .find_map(|line| {
                line.strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")
            })
            .filter(|branch| pr_meta::valid_git_ref_name(branch))
            .map(str::to_owned)
            .ok_or_else(|| Error::Failed("Could not identify origin's default branch".into()))
    }

    /// Never move an active branch to match the remote tip. A freshly created checkout and a
    /// detached review, on the other hand, must have the exact requested commit.
    fn checkout_matches(
        &self,
        path: &str,
        branch: Option<&str>,
        oid: Option<&str>,
    ) -> Result<bool> {
        if !checked_path(self.root, path, true).is_ok_and(|p| p == Path::new(path)) {
            return Ok(false);
        }

        let result = git_until(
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
            self.deadline,
        )?;

        let Ok(info) = output(result) else {
            return Ok(false);
        };

        let mut parts = info.rsplitn(3, '\n');
        let paths = format!("{path}\n{}", self.common);
        let reference = branch.map_or_else(|| "HEAD".into(), |name| format!("refs/heads/{name}"));
        Ok(parts.next() == Some(reference.as_str())
            && parts
                .next()
                .is_some_and(|id| oid.is_none_or(|want| want == id))
            && parts.next() == Some(paths.as_str()))
    }

    fn bind(&self, path: &str, meta: &PrWorktreeMeta) -> Result<()> {
        self.origin(path, Some(&meta.repo))?;
        pr_meta::write_pr_meta(Path::new(path), meta)
            .map_err(|err| Error::Failed(format!("Could not record PR at {path}: {err}")))
    }

    fn reusable(
        &self,
        worktrees: &[WorkspaceFact],
        owner: &OwnerChoices,
        meta: &PrWorktreeMeta,
        prefer_branch: bool,
    ) -> Result<Option<String>> {
        let active =
            |wt: &WorkspaceFact| !wt.bare && !wt.missing && !owner.archived.contains(&wt.path);

        let head = meta.head_ref_name.as_str();
        if prefer_branch
            && let Some(wt) = worktrees
                .iter()
                .find(|w| active(w) && w.branch.as_deref() == Some(head))
            && self.checkout_matches(&wt.path, Some(head), None)?
        {
            let mut named = meta.clone();
            named.detached_oid = None;
            self.bind(&wt.path, &named)?;
            return Ok(Some(wt.path.clone()));
        }

        let detached = worktrees.iter().filter(|wt| active(wt) && wt.detached);
        for (index, wt) in detached.enumerate() {
            if index >= MAX_DETACHED || Instant::now() >= self.deadline {
                return Err(Error::Failed(format!(
                    "Could not check all detached worktrees for PR #{}. Archive unused worktrees and retry.",
                    meta.pr
                )));
            }

            if checked_path(self.root, &wt.path, true).is_ok_and(|p| p == Path::new(&wt.path))
                && let Some(saved) = pr_meta::read_pr_meta(Path::new(&wt.path))
                && saved.same_checkout(meta)
                && self.checkout_matches(&wt.path, None, meta.detached_oid.as_deref())?
            {
                if saved.is_default_branch != meta.is_default_branch {
                    self.bind(&wt.path, meta)?;
                } else {
                    self.origin(&wt.path, Some(&meta.repo))?;
                }
                return Ok(Some(wt.path.clone()));
            }
        }

        Ok(None)
    }

    fn add(&self, parent: &Path, path: &str, meta: &PrWorktreeMeta, oid: &str) -> Result<()> {
        self.origin(self.common, Some(&meta.repo))?;
        self.git(&["fetch", "origin", &format!("refs/pull/{}/head", meta.pr)])?;
        let fetched = self.git(&["rev-parse", "--verify", "FETCH_HEAD^{commit}"])?;
        if fetched != oid {
            return Err(Error::Failed(format!(
                "PR #{} changed during the fetch. Try again.",
                meta.pr
            )));
        }

        std::fs::create_dir_all(parent)?;
        let branch = meta.local_branch();
        if let Some(head) = branch {
            self.git(&["worktree", "add", "-b", head, "--", path, &fetched])?;
        } else {
            self.git(&["worktree", "add", "--detach", "--", path, &fetched])?;
        }

        if !self.checkout_matches(path, branch, Some(&fetched))? {
            return Err(Error::Failed(format!(
                "Git did not check out the expected PR #{} at {path}",
                meta.pr
            )));
        }
        self.bind(path, meta)
    }
}

/// After setup (including waiting for another start), verify the original checkout, not just
/// the path. A setup script may have switched branches or replaced the worktree entirely.
pub fn verify_pr_checkout(
    root: &Path,
    path: &str,
    common: &str,
    meta: &PrWorktreeMeta,
) -> Result<()> {
    let common = checked_path(root, common, true)?;
    let placement = Placement {
        root,
        common: common.to_str().ok_or(Error::Forbidden)?,
        deadline: Instant::now() + GIT_TIMEOUT,
        automated: false,
    };

    if !placement.checkout_matches(path, meta.local_branch(), meta.detached_oid.as_deref())?
        || pr_meta::read_pr_meta(Path::new(path)).is_none_or(|saved| !saved.same_checkout(meta))
    {
        return Err(Error::Failed(format!(
            "The checkout for PR #{} changed at {path}. Try again.",
            meta.pr
        )));
    }
    placement.origin(path, Some(&meta.repo))?;
    Ok(())
}

fn pick_pr_folder(
    parent: &Path,
    request: &NewWorkspace,
    meta: &PrWorktreeMeta,
    prefer_branch: bool,
    worktrees: &[WorkspaceFact],
    owner: &OwnerChoices,
) -> Result<PathBuf> {
    let number = meta.pr;
    let mut candidates = Vec::new();
    if !request.name.trim().is_empty() {
        candidates.push(slug(&request.name));
    } else {
        if prefer_branch {
            candidates.push(slug(&meta.head_ref_name));
        }
        candidates.push(format!("pr-{number}"));
        for suffix in 2..=MAX_FOLDER_SUFFIX {
            candidates.push(format!("pr-{number}-{suffix}"));
        }
    }

    for name in candidates {
        let candidate = parent.join(name);
        let path = candidate.to_str().ok_or(Error::Forbidden)?;
        if owner.archived.contains(path) || worktrees.iter().any(|wt| wt.path == path) {
            continue;
        }
        match std::fs::symlink_metadata(&candidate) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(err) => return Err(err.into()),
            Ok(_) => continue,
        }
    }

    Err(Error::Invalid(format!(
        "No free worktree folder for PR #{number} in {}",
        parent.display()
    )))
}

pub(super) fn create(
    root: &Path,
    project: &Project,
    owner: &OwnerChoices,
    request: &NewWorkspace,
    common: &str,
    expected_repo: Option<&str>,
) -> Result<(String, Value, bool)> {
    let placement = Placement {
        root,
        common,
        deadline: Instant::now() + PLACEMENT_TIMEOUT,
        automated: expected_repo.is_some(),
    };
    let number = request
        .pr
        .filter(|n| crate::view::fields::valid_pr_number(*n))
        .ok_or_else(|| Error::Invalid("Enter a positive pull request number".into()))?;

    let listing = placement.git(&["worktree", "list", "--porcelain", "-z"])?;
    let worktrees = discovery::parse_worktrees(listing.as_bytes());
    let local = placement.git(&["for-each-ref", "--format=%(refname:strip=2)", "refs/heads"])?;
    if local.is_empty() && !worktrees.iter().any(|w| w.detached) {
        return Err(Error::Invalid(
            "The first workspace must start a new branch".into(),
        ));
    }

    let repo = placement.origin(common, expected_repo)?;
    let (mut meta, oid) = pr_details(common, &repo, number, placement.deadline)?;
    let head = meta.head_ref_name.as_str();
    let bare = worktrees.iter().any(|wt| wt.bare);
    meta.is_default_branch = !meta.is_cross_repository && head == placement.default_branch(bare)?;
    let prefer_branch = !meta.is_cross_repository && !meta.is_default_branch;

    // A local ref also blocks creation of its parent or child, but not a sibling.
    let held = worktrees.iter().filter_map(|w| w.branch.as_deref());
    let create_branch = prefer_branch
        && !local
            .lines()
            .chain(held)
            .any(|name| Path::new(name).starts_with(head) || Path::new(head).starts_with(name));
    if !create_branch {
        meta.detached_oid = Some(oid.clone());
        if let Some(path) = placement.reusable(&worktrees, owner, &meta, prefer_branch)? {
            return Ok((path, json!({}), false));
        }
    }

    let (folder, _, seed) = defaults(project, owner);
    let folder_setting = request.folder.as_deref().unwrap_or(&folder).trim();
    let parent = worktree_parent(root, project, folder_setting)?;
    let target = pick_pr_folder(&parent, request, &meta, prefer_branch, &worktrees, owner)?;
    let path = target.to_str().ok_or(Error::Forbidden)?;
    placement.add(&parent, path, &meta, &oid)?;

    let settings = json!({
        "worktreeFolder": (folder_setting != seed).then_some(folder_setting),
    });
    Ok((path.to_owned(), settings, true))
}
