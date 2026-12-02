use super::{fixture_path, relative_work};
use crate::{Result, append_log, check, fixture::Process, wait};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const TRANSCRIPT_ROOT: &str = "STAGE0_BOARD_TRANSCRIPT_ROOT";
pub(crate) const CLI_LOG: &str = "queue-cli.out";
const CLI_WAIT: u64 = 10;

pub(crate) fn transcript_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, TRANSCRIPT_ROOT)
}

fn transcript_dir(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(transcript_root(root)?.join(relative_work(root, scratch)?))
}

pub(crate) fn transcript_path(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(transcript_dir(root, scratch)?.join(CLI_LOG))
}

pub(super) fn invoke(
    root: &Path,
    scratch: &Path,
    label: &str,
    command: &mut Command,
) -> Result<String> {
    let transcripts = transcript_dir(root, scratch)?;
    fs::create_dir_all(&transcripts)?;
    let path = transcripts.join(CLI_LOG);
    let stdout = transcripts.join("last-cli-stdout");
    let mut log = append_log(&path)?;
    writeln!(log, "\n{label} stderr:")?;
    let mut child = Process::spawn(
        command
            .stdout(fs::File::create(&stdout)?)
            .stderr(log.try_clone()?),
    )?;
    let status = wait(CLI_WAIT, label, || child.try_wait());
    drop(child);

    let output = fs::read(&stdout)?;
    writeln!(log, "\n{label} stdout:")?;
    log.write_all(&output)?;
    fs::remove_file(stdout)?;
    let status = status?;
    check(
        status.success(),
        &format!("{label} failed ({status}); see {}", path.display()),
    )?;
    String::from_utf8(output).map_err(io::Error::other)
}
