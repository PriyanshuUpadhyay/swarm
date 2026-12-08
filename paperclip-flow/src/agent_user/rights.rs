//! The rights that the agent user gets on what the owner makes, set with ACL entries.

use super::*;

const CHMOD: &str = "/bin/chmod";
const LS: &str = "/bin/ls";
const ACL_LIMIT: Duration = Duration::from_secs(10);
/// `ls -led` of a run folder: its line and its few ACL entries.
const LS_OUTPUT: u64 = 16 * 1024;

/// The rights that the agent user gets on a folder or file that the owner makes (Decision 6).
#[derive(Clone, Copy)]
pub enum Rights {
    /// Pass through a folder, such as the run folder.
    Search,
    /// Change everything in a folder, but not move or remove the folder itself, so the agent
    /// cannot rename its `home` (it has no `delete_child` on the run folder).
    Full,
    /// Read one file, such as the codex or pi login copy, and nothing it inherited.
    ReadOnly,
}

impl Rights {
    fn entries(self) -> &'static [&'static str] {
        match self {
            Rights::Search => &["search"],
            Rights::Full => &[
                "list,add_file,search,add_subdirectory,delete_child,readattr,writeattr,readextattr,writeextattr,readsecurity",
                "read,write,execute,delete,append,delete_child,readattr,writeattr,readextattr,writeextattr,readsecurity,file_inherit,directory_inherit,only_inherit",
            ],
            Rights::ReadOnly => &["read,readattr,readextattr,readsecurity"],
        }
    }
}

/// Give the agent user `rights` on `path` with ACL entries; the owner cannot give a file to
/// another user. A no-op when the feature runs the agent side as the owner. A missing agent user
/// is a `NotFound` error, so the caller can name the fix.
pub fn grant(path: &Path, rights: Rights) -> io::Result<()> {
    if cfg!(feature = "same-user-agent") {
        return Ok(());
    }
    if agent_uid().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the agent user does not exist",
        ));
    }

    if matches!(rights, Rights::ReadOnly) {
        chmod(&[OsStr::new("-N"), path.as_os_str()])?;
    }
    for entry in rights.entries() {
        let entry = format!("user:{AGENT_USER} allow {entry}");
        chmod(&[OsStr::new("+a"), OsStr::new(&entry), path.as_os_str()])?;
    }
    Ok(())
}

/// Whether `path` lets the agent user pass through it by the ACL entry that `grant` adds for
/// `Search`, read as `agent-user.sh` reads it; a link is not followed.
pub(super) fn grants_search(path: &Path) -> io::Result<bool> {
    let mut command = Command::new(LS);
    command.arg("-led").arg(path).env_clear();
    let (status, output) =
        group::output_until(&mut command, Instant::now() + ACL_LIMIT, LS_OUTPUT)?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "ls could not read the folder's ACL ({status})"
        )));
    }

    // Each entry is a line such as ` 0: user:_flowagent allow search`.
    let entry = format!("user:{AGENT_USER} allow search");
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .any(|line| line.split_once(": ").is_some_and(|(_, rest)| rest == entry)))
}

fn chmod(args: &[&OsStr]) -> io::Result<()> {
    let mut command = Command::new(CHMOD);
    command.args(args).env_clear();
    let (status, _) = group::output_until(&mut command, Instant::now() + ACL_LIMIT, MAX_OUTPUT)?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "chmod could not set the agent user's rights ({status})"
        )))
    }
}
