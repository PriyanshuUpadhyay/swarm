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
    /// Make a new, empty folder and hold it. An existing folder is another start's: it is not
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
        Ok(Self {
            path: path?,
            _held: held,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunFolder {
    fn drop(&mut self) {
        if let Err(error) = runfile::remove_home(&self.path) {
            eprintln!(
                "flow-wrap: could not remove the run folder {} ({})",
                self.path.display(),
                error.kind()
            );
        }
    }
}
