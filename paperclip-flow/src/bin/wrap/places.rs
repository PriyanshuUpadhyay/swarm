//! The real places that the agent and publish profiles name, and the checks on them.

use super::{
    boundary::{SANDBOX_EXEC, Start},
    commands::Refusal,
    start_env::{HOME, MISE_DATA_DIR, RUSTUP_HOME, SSH_AUTH_SOCK, XDG_DATA_HOME, setting},
};
use paperclip_flow::{needs::NO_BOUNDARY, runfile};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// ssh stops at a deeper chain of `Include` lines.
const MAX_SSH_FILES: usize = 16;
const NOT_A_CLONE: &str = "work folder is not a full git clone; make one with `git clone`";

/// The real places that the profiles name.
pub(super) struct Places {
    pub(super) owner: PathBuf,
    /// Paperclip's work folder: the trusted clone, which the agent never gets.
    pub(super) work: PathBuf,
    pub(super) run: PathBuf,
    pub(super) rustup: PathBuf,
    pub(super) mise: PathBuf,
    /// The real paths of the files that ssh reads for the push, which only the publish step reads.
    pub(super) ssh_files: Vec<PathBuf>,
    /// The owner's ssh-agent socket, which only the publish step reaches.
    pub(super) ssh_auth: Option<PathBuf>,
}

impl Places {
    pub(super) fn home(&self) -> PathBuf {
        runfile::agent_home(&self.run)
    }

    pub(super) fn tmp(&self) -> PathBuf {
        runfile::agent_tmp(&self.run)
    }

    /// The agent's own copy of the trusted clone, its work folder.
    pub(super) fn copy(&self) -> PathBuf {
        runfile::home_copy(&self.run)
    }

    /// The file by which flow-wrap finds the processes of the agent's box.
    pub(super) fn marker(&self) -> PathBuf {
        runfile::box_marker(&self.run)
    }

    /// The bundle of the agent's work, which git inside the agent profile writes.
    pub(super) fn bundle(&self) -> PathBuf {
        self.run.join("out.bundle")
    }

    /// Where the bundle step writes its errors, which a failed run reports.
    pub(super) fn bundle_errors(&self) -> PathBuf {
        self.run.join("bundle.err")
    }

    /// The publish step's own temp folder, which the agent profile does not reach.
    pub(super) fn publish_tmp(&self) -> PathBuf {
        self.run.join("publish")
    }
}

/// The real paths of the files that ssh reads: `~/.ssh/config`, each file that an `Include` line
/// names there and in the files it includes, and `~/.ssh/known_hosts`. A pattern with a wildcard
/// is not followed, and no file that looks like a key is added; the ssh-agent socket signs.
fn ssh_files(owner: &Path) -> Vec<PathBuf> {
    let ssh = owner.join(".ssh");
    let mut files: Vec<PathBuf> = Vec::new();
    let mut next = vec![ssh.join("config"), ssh.join("known_hosts")];

    while let Some(file) = next.pop() {
        let Ok(file) = fs::canonicalize(&file) else {
            continue;
        };
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        let key = name.starts_with("id_") || name.ends_with(".pem") || name.ends_with(".key");
        if key || files.contains(&file) || files.len() >= MAX_SSH_FILES || !file.is_file() {
            continue;
        }

        let text = fs::read_to_string(&file).unwrap_or_default();
        files.push(file);
        for line in text.lines() {
            let mut words = line.split_whitespace();
            if !words
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case("include"))
            {
                continue;
            }

            for target in words.map(|word| word.trim_matches('"')) {
                if target.contains(['*', '?', '[']) {
                    continue;
                }
                next.push(match target.strip_prefix("~/") {
                    Some(rest) => owner.join(rest),
                    None => ssh.join(target),
                });
            }
        }
    }
    files
}

/// Whether one of two folders holds the other.
fn overlap(one: &Path, other: &Path) -> bool {
    one.starts_with(other) || other.starts_with(one)
}

/// Whether `work` is a folder below the owner home that may hold a trusted clone: not a system or
/// tool folder outside it, such as `/opt/homebrew`, and not in `Library` or a dot folder, which
/// hold settings, logins or programs that the owner's own tools start. The publish step writes
/// it, with the agent's commits.
fn owner_work_folder(owner: &Path, work: &Path) -> Result<(), &'static str> {
    let first = work
        .strip_prefix(owner)
        .ok()
        .and_then(|inside| inside.components().next())
        .ok_or("work folder is not inside the owner home")?
        .as_os_str();
    if first == "Library" || first.as_encoded_bytes().starts_with(b".") {
        return Err("work folder is in the owner's Library or a dot folder of the owner home");
    }
    Ok(())
}

/// The owner's rustup and mise folders, as rustup and mise read them.
pub(super) fn tool_folders(owner: &Path) -> (PathBuf, PathBuf) {
    let rustup = setting(RUSTUP_HOME).unwrap_or_else(|| owner.join(".rustup"));
    let mise = setting(MISE_DATA_DIR)
        .or_else(|| setting(XDG_DATA_HOME).map(|data| data.join("mise")))
        .unwrap_or_else(|| owner.join(".local/share/mise"));
    let [rustup, mise] = [rustup, mise].map(|tool| fs::canonicalize(&tool).unwrap_or(tool));
    (rustup, mise)
}

/// The real owner home, from `HOME`, and the real state folder.
pub(super) fn owner_and_state(state: &Path) -> Result<(PathBuf, PathBuf), &'static str> {
    let owner = setting(HOME)
        .and_then(|home| fs::canonicalize(home).ok())
        .ok_or("owner home is unknown")?;
    let state = fs::canonicalize(state).map_err(|_| "state folder is unavailable")?;
    Ok((owner, state))
}

pub(super) fn places(start: &Start) -> Result<Places, Refusal> {
    let refuse = |cause: &'static str| -> Refusal { (NO_BOUNDARY, cause.into()) };
    if !Path::new(SANDBOX_EXEC).is_file() {
        return Err(refuse("sandbox-exec is missing"));
    }

    let (owner, state) = owner_and_state(start.state).map_err(refuse)?;
    let work = fs::canonicalize(start.work).map_err(|_| refuse("work folder is unavailable"))?;

    // The publish step writes the trusted clone, with the agent's commits, so it must not hold
    // Flow's state, nor lie in a folder whose files the owner's tools read or run.
    owner_work_folder(&owner, &work).map_err(refuse)?;
    if overlap(&state, &work) {
        return Err(refuse("work folder holds the Flow state or lies in it"));
    }

    // A linked worktree keeps its git folder outside the work folder, where the agent cannot
    // reach it, so git cannot run in the box (owner decision: full clones only).
    if !work.join(".git").is_dir() {
        return Err(refuse(NOT_A_CLONE));
    }

    // The owner's settings name the tool folders, as rustup and mise read them (owner decision:
    // the owner's folders, read-only). The profile lets the agent read all of each one, so none may
    // hold the owner home or overlap the state; and none may lie in the work folder, where the agent
    // could plant a program that the owner's rustup or mise runs later.
    let (rustup, mise) = tool_folders(&owner);

    if [&rustup, &mise]
        .iter()
        .any(|tool| owner.starts_with(tool) || overlap(tool, &state) || tool.starts_with(&work))
    {
        return Err(refuse(
            "RUSTUP_HOME or MISE_DATA_DIR holds the owner home, overlaps the Flow state, or lies in the work folder",
        ));
    }

    let ssh_files = ssh_files(&owner);
    let ssh_auth = start
        .publish_env
        .iter()
        .find(|(name, _)| name == SSH_AUTH_SOCK)
        .map(|(_, socket)| PathBuf::from(socket))
        .filter(|socket| socket.is_absolute())
        .and_then(|socket| fs::canonicalize(socket).ok());

    let run = runfile::home(&state, start.run_id).map_err(|_| refuse("run ID is invalid"))?;
    Ok(Places {
        rustup,
        mise,
        ssh_files,
        ssh_auth,
        owner,
        work,
        run,
    })
}
