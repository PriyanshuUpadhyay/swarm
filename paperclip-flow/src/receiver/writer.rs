use super::{
    Action, Event, EventResult, Filter, Handle, Instant, Trigger, close, fs, io, is_stopped,
    journal::{Binding, Journal},
    oneshot, resolve,
    trigger::clear_waking,
};
use crate::needs;
use std::{collections::HashSet, ffi::OsString, path::Path};

pub(super) fn process_record(
    state: &Path,
    journal: &mut Journal,
    mut event: Event,
    trigger: Option<&Trigger>,
    runtime: &Handle,
    deadline: Instant,
) -> Result<(), RecordError> {
    if journal.has_delivery(&event) {
        event.duplicate = true;
        event.result = EventResult::Duplicate;
    } else if event.verified && is_stopped(state) {
        event.filter = None;
        event.result = EventResult::IgnoredStopped;
    } else if event.in_scope {
        apply_binding(state, journal, &mut event, trigger, runtime, deadline)?;
    }

    journal.append(&event).map_err(RecordError::Journal)?;
    journal
        .flush_needs(deadline.into_std())
        .map_err(RecordError::Needs)
}

fn apply_binding(
    state: &Path,
    journal: &mut Journal,
    event: &mut Event,
    trigger: Option<&Trigger>,
    runtime: &Handle,
    deadline: Instant,
) -> Result<(), RecordError> {
    match journal.binding(event) {
        Some(Binding::Run { routine, issue }) => {
            close::note(state, &issue, event, deadline).map_err(RecordError::Needs)?;
            event.filter = Some(Filter::Pass);
            event.result = EventResult::AddedToRun;
            event.routine_run_id = Some(routine);
            event.issue_id = Some(issue);
        }

        Some(Binding::Uncertain(_)) => {
            event.filter = Some(Filter::Pass);
            event.result = EventResult::WakeUnknown;
            event.error = Some("previous wake outcome is unknown for this item".into());
        }

        None if event.filter == Some(Filter::Pass)
            && matches!(event.action, Some(Action::Created | Action::LabelAdded)) =>
        {
            if let Some(trigger) = trigger {
                event.result = EventResult::Waking;
                trigger.mark_waking(event);
                journal.append(event).map_err(RecordError::Journal)?;
                clear_waking(event);

                if is_stopped(state) {
                    event.result = EventResult::IgnoredStopped;
                } else {
                    runtime.block_on(trigger.fire(event, deadline));
                }
            } else {
                event.result = EventResult::WakeFailed;
                event.error = Some("Paperclip routine credential missing".into());
            }
        }
        None => (),
    }

    Ok(())
}

pub(super) enum RecordError {
    Journal(io::Error),
    Needs(io::Error),
}

pub(super) fn drain_resolutions(
    state: &Path,
    journal: &mut Journal,
    deadline: std::time::Instant,
    deferred_rejections: &mut HashSet<OsString>,
) -> Result<(), RecordError> {
    journal.flush_needs(deadline).map_err(RecordError::Needs)?;
    let requests = resolve::requests(state, deferred_rejections).map_err(RecordError::Needs)?;
    if requests.is_empty() {
        return Ok(());
    }

    let entries = needs::read_entries(state).map_err(RecordError::Needs)?;
    let wakes: HashSet<_> = entries
        .iter()
        .filter(|entry| entry.is_wake_unknown())
        .map(|entry| entry.id.as_str())
        .collect();

    let mut closed = HashSet::new();
    for request in &requests {
        let id = request.delivery.entry_id();
        // A replay can encounter a handled entry before it removes the request file.
        if wakes.contains(id.as_str()) && journal.resolve(request).map_err(RecordError::Journal)? {
            closed.insert(id);
        }
    }

    needs::complete_wakes(state, &closed, deadline).map_err(RecordError::Needs)?;
    for request in requests {
        match fs::remove_file(&request.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(RecordError::Needs(error));
            }
            _ => (),
        }
    }
    Ok(())
}

pub(super) type Record = (Event, Instant, oneshot::Sender<io::Result<()>>);
