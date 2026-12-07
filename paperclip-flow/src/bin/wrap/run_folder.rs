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
}

impl RunFolder {
    /// Make a new, empty folder, hold it, and let the agent user pass through it. An existing folder is another start's: it is not
    /// taken, and it is not removed.
    pub(crate) fn make(path: &Path) -> Result<Self, Refusal> {
        let held = runfile::make_home(path).map_err(|error| {
            let cause = if error.kind() == io::ErrorKind::AlreadyExists {
                "run folder exists already"
            } else {
                "run folder could not be made"
            };
            (NO_BOUNDARY, cause)
        })?;
        let path = fs::canonicalize(path).map_err(|_| (NO_BOUNDARY, "run folder is unavailable"));
        let folder = Self {
            path: path?,
            _held: held,
        };
        // The agent user passes through the run folder to its home, tmp and work, and may not
        // change the run folder itself.
        agent_user::grant(&folder.path, Rights::Search)
            .map_err(|_| (NO_BOUNDARY, AGENT_USER_MISSING))?;
        Ok(folder)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunFolder {
    /// Two passes: the agent side empties what the agent user made, which the owner cannot, and
    /// then the owner removes the rest.
    fn drop(&mut self) {
        if let Err(error) = agent_user::remove(&self.path) {
            eprintln!(
                "flow-wrap: the agent side could not empty the run folder {} ({})",
                self.path.display(),
                error.kind()
            );
        }
        if let Err(error) = runfile::remove_home(&self.path) {
            eprintln!(
                "flow-wrap: could not remove the run folder {} ({})",
                self.path.display(),
                error.kind()
            );
        }
    }
}
