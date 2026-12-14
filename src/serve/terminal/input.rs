//! Serialize terminal attachment and automatic handoff across serve and the CLI.

use super::*;
use std::fs::File;

pub(super) fn lock(root: &Path, target: &Target) -> Result<Option<Arc<File>>, ApiError> {
    let Target::Attach {
        session,
        agent,
        adapter,
        pane,
    } = target
    else {
        return Ok(None);
    };

    let file = crate::cli::pane_input_file(root, session, agent, pane)?;
    file.try_lock_shared().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => {
            error(StatusCode::CONFLICT, "pane handoff in progress")
        }
        std::fs::TryLockError::Error(err) => err.into(),
    })?;

    // A ticket issued before replacement can be redeemed after the old lock is released.
    let db = read_connection(root)?;
    if swarm::store::pane_of(&db, session, agent)?.as_ref() != Some(pane)
        || swarm::store::adapter_of(&db, session)?.as_ref() != Some(adapter)
    {
        return Err(error(StatusCode::CONFLICT, "terminal pane changed"));
    }
    Ok(Some(Arc::new(file)))
}

// Keep a lock reference until the last queued write, even if the socket task is cancelled.
pub(super) fn forward(
    mut writer: File,
    mut queue: mpsc::Receiver<Vec<u8>>,
    guard: Option<Arc<File>>,
) {
    let mut record = guard.as_ref();
    while let Some(bytes) = queue.blocking_recv() {
        if bytes.is_empty() {
            continue;
        }
        if let Some(file) = record.take()
            && let Err(err) = file.set_len(1)
        {
            eprintln!("swarm: cannot record terminal input: {err}");
            break;
        }

        if writer
            .write_all(&bytes)
            .and_then(|()| writer.flush())
            .is_err()
        {
            break;
        }
    }
}
