//! The run folder `homes/<run_id>`, held and then removed by flow-wrap.

use super::*;
use std::fs::File;

/// `homes/<run_id>`: the run's home and temp folder, held from when flow-wrap makes it.
/// Dropping it removes the folder, so a settled run, and a start refused after the folder was
/// made, leave none (owner decision); a removal that fails is logged, and flow-watchdog tries
/// again. Keep it until the run has settled; flow-watchdog removes the folder of a run that
/// flow-wrap could not settle.
pub(crate) struct RunFolder {
    path: PathBuf,
    _held: File,
    /// Whether the agent user may pass through it, so its removal starts with the agent pass.
    agent: bool,
}

impl RunFolder {
    /// Make a new, empty folder, hold it, and let the agent user pass through it. An existing
    /// folder is another start's: it is not taken, and it is not removed.
    pub(crate) fn make(path: &Path) -> Result<Self, Refusal> {
        let mut folder = Self::make_held(path, true)?;

        // The agent user passes through the run folder to its home, tmp and work, and may not
        // change the run folder itself.
        if let Err(error) = agent_user::grant(&folder.path, Rights::Search) {
            // No box can have started in it, so the owner removes it alone.
            folder.agent = false;
            return Err(grant_refused(error));
        }
        Ok(folder)
    }

    /// A folder of the owner's alone, such as the scratch folder of a push that the owner
    /// approved: the agent user gets no right on it, and its removal has no agent pass.
    pub(crate) fn make_owner(path: &Path) -> Result<Self, Refusal> {
        Self::make_held(path, false)
    }

    fn make_held(path: &Path, agent: bool) -> Result<Self, Refusal> {
        let marker = agent_user::box_marker_text(agent);
        let held = runfile::make_home(path, marker).map_err(|error| {
            let cause = if error.kind() == io::ErrorKind::AlreadyExists {
                "run folder exists already"
            } else {
                "run folder could not be made"
            };
            refusal(NO_BOUNDARY, cause)
        })?;

        let path = fs::canonicalize(path)
            .map_err(|_| refusal(NO_BOUNDARY, "run folder is unavailable"))?;
        Ok(Self {
            path,
            _held: held,
            agent,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// No box started in it, as sudo or the agent side refused the start, so the owner removes it
    /// alone.
    pub(crate) fn no_box_started(&mut self) {
        self.agent = false;
    }
}

impl Drop for RunFolder {
    fn drop(&mut self) {
        let removed = if self.agent {
            agent_user::remove_run_folder("flow-wrap", &self.path)
        } else {
            runfile::remove_home(&self.path)
        };
        if let Err(error) = removed {
            eprintln!(
                "flow-wrap: could not remove the run folder {} ({})",
                self.path.display(),
                error.kind()
            );
        }
    }
}
