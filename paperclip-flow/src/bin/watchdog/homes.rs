//! flow-watchdog's sweep of the run folders whose run has settled or was never recorded.

use super::PROGRAM;
use paperclip_flow::{
    agent_user, needs,
    runfile::{self, LockedRun, unix_secs},
};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

/// A start lock that another process holds is not waited for.
const START_TRY: Duration = Duration::from_millis(50);

/// Remove `homes/<run_id>` of each run with no active record: it settled, or it was never
/// recorded. A start of flow-wrap holds the run's start lock while it makes the folder, and then
/// holds the folder until it has removed it, so a folder whose start lock or folder lock is held
/// is skipped; the sweep holds the start lock itself while it removes a folder. Any process of
/// the run's box that is still alive is stopped first. This covers a wrapper that died without
/// its own cleanup, also before a restart of the Mac. A folder that it cannot remove it tries
/// once and reports once, and it tries again only after a restart, so a stuck folder adds no
/// line at each tick; the owner removes it by hand. A folder whose sweep or removal sudo or the
/// agent side did not take, or did not finish in its limit, is kept with its box marker: it is reported on the first try, tried
/// at each tick FAST_TRIES times, then gets one Needs-you entry and is tried once per SLOW_RETRY,
/// until sudo works again.
pub(super) fn sweep_homes(state: &Path, kept: &mut Kept) -> io::Result<()> {
    let entries = match fs::read_dir(runfile::homes(state)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };

    for entry in entries {
        let name = entry?.file_name();
        // A name that is no run ID, such as Finder's `.DS_Store`, is not a run folder.
        let Some((run_id, home)) = name
            .to_str()
            .and_then(|id| Some((id, runfile::home(state, id).ok()?)))
        else {
            continue;
        };

        if kept.given_up.contains(run_id) || !kept.due(run_id, Instant::now()) {
            continue;
        }
        let start = match runfile::start_lock(state, run_id, Instant::now() + START_TRY) {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            start => start,
        };
        if runfile::home_is_held(&home) {
            continue;
        }

        let removed = start.and_then(|_start| {
            let guard = LockedRun::acquire(runfile::path(state, run_id)?)?;
            if guard.active()?.is_some() {
                return Ok(());
            }
            agent_user::remove_run_folder(PROGRAM, &home)
        });

        match removed {
            Ok(()) => {
                kept.not_taken.remove(run_id);
            }

            Err(error) if agent_user::not_taken(&error) => report_kept(
                state,
                run_id,
                &error,
                kept.count_not_taken(run_id, Instant::now()),
            ),

            Err(error) => {
                eprintln!(
                    "{PROGRAM}: could not remove the run folder of {run_id} ({}); no further try \
                     until flow-watchdog restarts",
                    error.kind()
                );
                kept.given_up.insert(run_id.to_owned());
            }
        }
    }

    Ok(())
}

/// The run folders that sweep_homes keeps: the ones it gave up until a restart, and the ones
/// that sudo or the agent side did not take, which it tries again.
#[derive(Default)]
pub(super) struct Kept {
    given_up: HashSet<String>,
    not_taken: HashMap<String, Retry>,
}

/// The tries of a run folder that sudo or the agent side did not take, and when it is due again.
struct Retry {
    tries: u32,
    due: Instant,
}

/// What to report after a try that sudo or the agent side did not take.
#[derive(Debug, PartialEq)]
enum KeptReport {
    /// The first try: one line on stderr.
    First,
    /// The last try at each tick: one Needs-you entry, and tries slow down.
    Slow,
}

/// A folder that sudo or the agent side did not take is tried at each tick this often, and then
/// once per SLOW_RETRY, so a lasting cause, such as a missing rule, does not run sudo at each tick.
const FAST_TRIES: u32 = 20;
const SLOW_RETRY: Duration = Duration::from_secs(60 * 60);

impl Kept {
    fn due(&self, run_id: &str, now: Instant) -> bool {
        self.not_taken
            .get(run_id)
            .is_none_or(|retry| retry.due <= now)
    }

    /// Count one more try of a folder that sudo or the agent side did not take.
    fn count_not_taken(&mut self, run_id: &str, now: Instant) -> Option<KeptReport> {
        let retry = self
            .not_taken
            .entry(run_id.to_owned())
            .or_insert(Retry { tries: 0, due: now });
        retry.tries = retry.tries.saturating_add(1);
        if retry.tries >= FAST_TRIES {
            retry.due = now + SLOW_RETRY;
        }

        match retry.tries {
            1 => Some(KeptReport::First),
            FAST_TRIES => Some(KeptReport::Slow),
            _ => None,
        }
    }
}

/// Report a run folder that stays because sudo or the agent side did not take a step: its box
/// may still hold processes of the agent user, which a later sweep stops once sudo works.
fn report_kept(state: &Path, run_id: &str, error: &io::Error, report: Option<KeptReport>) {
    let cause = format!(
        "{error}; the run folder and its box marker stay, as its box may still hold processes of \
         the agent user; run agent-user.sh check"
    );
    match report {
        Some(KeptReport::First) => eprintln!("{PROGRAM}: {run_id}: {cause}"),
        Some(KeptReport::Slow) => {
            eprintln!("{PROGRAM}: {run_id}: {cause}; it is now tried once an hour");
            let entry = needs::Entry::new("", run_id, needs::RUN_FOLDER_KEPT, &cause, unix_secs());
            let _ = needs::append_or_report(PROGRAM, state, entry);
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_sudo_does_not_take_is_reported_twice_and_then_tried_hourly() {
        let mut kept = Kept::default();
        let now = Instant::now();
        let reports: Vec<_> = (0..FAST_TRIES + 1)
            .map(|_| kept.count_not_taken("run", now))
            .collect();

        let first = reports.iter().position(|report| report.is_some());
        let slow = reports.iter().rposition(|report| report.is_some());
        assert_eq!(reports.iter().flatten().count(), 2);
        assert_eq!(first, Some(0));
        assert_eq!(slow, Some(FAST_TRIES as usize - 1));
        assert_eq!(reports[FAST_TRIES as usize - 1], Some(KeptReport::Slow));
        assert!(!kept.due("run", now + SLOW_RETRY / 2));
        assert!(kept.due("run", now + SLOW_RETRY));
        assert!(kept.due("other", now));
    }
}
