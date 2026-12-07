//! A run's settlement: its record, its Paperclip status and comment, and its Needs-you entries.

use super::*;

impl Run {
    pub(super) fn write_paperclip(
        &self,
        state: &Path,
        result: &Settlement,
    ) -> Option<&'static str> {
        let (status, patch) = if result.outcome == Outcome::Done {
            (
                issue::DONE,
                self.api.set_status(&self.issue_id, issue::DONE),
            )
        } else {
            (
                issue::BLOCKED,
                self.api
                    .block(&self.issue_id, &self.agent_id, &result.cause),
            )
        };

        let patched = patch.is_ok();
        let commented = self.api.comment(&self.issue_id, &result.cause).is_ok();

        let failure = match (patched, commented) {
            (false, false) => "Paperclip status and comment requests failed",
            (false, true) => "Paperclip status request failed",
            (true, false) => "Paperclip comment request failed",
            (true, true) => return Some(status),
        };

        write_need(state, &self.info, "api_failed", failure, result);
        None
    }

    pub(super) fn report_store_failure(&self, state: &Path, result: Settlement) {
        self.write_paperclip(state, &result);
        write_need(state, &self.info, "failed", &result.cause, &result);
    }

    pub(super) fn finish(
        &self,
        state: &Path,
        guard: LockedRun,
        mut record: Value,
        result: Settlement,
        cleaned: bool,
        entry_kind: Option<&str>,
    ) -> io::Result<bool> {
        record[field::SETTLED] = result.to_json();
        let stored = if cleaned {
            guard.move_to_settled(&record)
        } else {
            guard.write_active(&record)
        };
        drop(guard);

        let status = if stored.is_ok() {
            self.write_paperclip(state, &result)
        } else {
            let mut failure = Settlement::new(Outcome::Blocked, STORE_FAILED);
            failure.command_result.clone_from(&result.command_result);
            failure.exit_code = result.exit_code;
            self.report_store_failure(state, failure);
            None
        };

        if !cleaned {
            write_need(
                state,
                &self.info,
                needs::PROCESSES_MAY_REMAIN,
                GROUP_NOT_STOPPED,
                &result,
            );
        }
        stored?;

        let kind = entry_kind.or(match result.outcome {
            Outcome::Blocked => Some("failed"),
            Outcome::Stopped | Outcome::NotStarted => Some(result.outcome.as_str()),
            Outcome::Done => None,
        });
        if let Some(kind) = kind {
            write_need(state, &self.info, kind, &result.cause, &result);
        }

        if let Some(status) = status {
            let guard = LockedRun::acquire(runfile::path(state, &self.info.run_id)?)?;
            if let Some(mut settled) = guard.settled()? {
                settled[field::SETTLED][field::PAPERCLIP_STATUS] = json!(status);
                guard.write_settled(&settled)?;
            } else if let Some(mut active) = guard.active()? {
                active[field::SETTLED][field::PAPERCLIP_STATUS] = json!(status);
                guard.write_active(&active)?;
            }
        }

        Ok(cleaned && status.is_some() && result.outcome == Outcome::Done)
    }
}

pub(super) fn write_need(
    state: &Path,
    info: &RunInfo,
    kind: &str,
    cause: &str,
    result: &Settlement,
) {
    let entry = needs::settlement_entry(
        (
            info.issue_id.as_deref().unwrap_or_default(),
            &info.run_id,
            info.issue_key.as_deref(),
        ),
        kind,
        cause,
        result,
    );
    let _ = needs::append_or_report(PROGRAM, state, entry);
}

pub(super) fn record_exists(guard: &LockedRun) -> io::Result<bool> {
    Ok(guard.settled()?.is_some() || guard.active()?.is_some())
}

pub(super) fn refuse(
    state: &Path,
    info: &RunInfo,
    kind: &str,
    cause: &str,
) -> io::Result<Option<Run>> {
    let locked = fs::create_dir_all(runfile::dir(state))
        .and_then(|()| LockedRun::acquire(runfile::path(state, &info.run_id)?));
    record_refusal(state, info, kind, cause, locked).map(|()| None)
}

pub(super) fn record_refusal(
    state: &Path,
    info: &RunInfo,
    kind: &str,
    cause: &str,
    locked: io::Result<LockedRun>,
) -> io::Result<()> {
    let result = Settlement::new(Outcome::NotStarted, cause);
    let stored = locked.and_then(|locked| {
        if record_exists(&locked)? {
            return Ok(false);
        }

        let mut record = info.record(None);
        record[field::SETTLED] = result.to_json();
        locked.write_settled(&record)?;
        Ok(true)
    });

    if matches!(stored, Ok(false)) {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }
    write_need(state, info, kind, cause, &result);
    eprintln!("flow-wrap: {cause}");
    stored.map(|_| ())
}
