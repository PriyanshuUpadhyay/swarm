//! The scratch Paperclip runs outside loopback.sb, so each check proves that it left the owner's
//! real `~/.paperclip` alone. The listing holds paths, sizes and mtimes only; no file is read.

use crate::{Result, check, env_path};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const LIVE_ENV: &str = "STAGE0_LIVE_PAPERCLIP";
const SHOWN_PATHS: usize = 5;

pub(super) struct Listing {
    root: PathBuf,
    entries: BTreeMap<PathBuf, String>,
}

impl Listing {
    pub(super) fn take() -> Result<Self> {
        Ok(Self::of(env_path(LIVE_ENV)?))
    }

    fn of(root: PathBuf) -> Self {
        let mut entries = BTreeMap::new();
        list(&root, &mut entries);
        Self { root, entries }
    }

    /// Fail when a path under the folder was added, removed or changed since `self` was taken.
    pub(super) fn unchanged(&self) -> Result<()> {
        let after = Self::of(self.root.clone());
        // Each path once, also one that is in both listings with another value.
        let changed: BTreeSet<_> = self
            .entries
            .keys()
            .chain(after.entries.keys())
            .filter(|path| self.entries.get(*path) != after.entries.get(*path))
            .collect();

        let shown: Vec<_> = changed
            .iter()
            .take(SHOWN_PATHS)
            .map(|path| path.display().to_string())
            .collect();

        check(
            changed.is_empty(),
            &format!(
                "{} changed during the check; stop a live Paperclip before stage-0 checks \
                 ({} changed: {})",
                self.root.display(),
                changed.len(),
                shown.join(", ")
            ),
        )
    }
}

/// Record `path` and everything below it. A path that cannot be read, also a missing one, is
/// recorded with its error, so it cannot pass as unchanged when it appears.
fn list(path: &Path, entries: &mut BTreeMap<PathBuf, String>) {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            entries.insert(path.to_owned(), error.to_string());
            return;
        }
    };

    entries.insert(
        path.to_owned(),
        format!(
            "{} {} {}.{}",
            meta.mode(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        ),
    );
    if !meta.is_dir() {
        return;
    }

    let children = match fs::read_dir(path) {
        Ok(children) => children,
        Err(error) => {
            entries.insert(path.join("<unreadable>"), error.to_string());
            return;
        }
    };
    for child in children {
        match child {
            Ok(child) => list(&child.path(), entries),
            Err(error) => drop(entries.insert(path.join("<unreadable entry>"), error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch_nonce;
    use std::env;

    #[test]
    fn reports_a_change_under_the_folder_and_accepts_a_missing_folder() -> Result<()> {
        let nonce = scratch_nonce().unwrap();
        let base = env::temp_dir().join(format!("stage0-live-test-{}-{nonce}", std::process::id()));
        let live = base.join(".paperclip");

        Listing::of(live.clone()).unchanged()?;

        fs::create_dir_all(live.join("instances"))?;
        let before = Listing::of(live.clone());
        before.unchanged()?;
        fs::write(live.join("instances/new.log"), "x")?;
        let added = before.unchanged().unwrap_err().to_string();

        // A path in both listings with another value counts once.
        let before = Listing::of(live.clone());
        fs::write(live.join("instances/new.log"), "xyz")?;
        let changed = before.unchanged().unwrap_err().to_string();
        fs::remove_dir_all(base)?;

        assert!(added.contains("instances/new.log"), "{added}");
        assert!(changed.contains("stop a live Paperclip"), "{changed}");
        assert!(changed.contains("(1 changed: "), "{changed}");
        assert_eq!(changed.matches("new.log").count(), 1, "{changed}");
        Ok(())
    }
}
