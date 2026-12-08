//! The wait for the agent's command and the publish steps, and the run's settlement after them.

use super::{
    Run,
    args::Args,
    boundary,
    commands::{
        active_record, apply_stop_claim, describe_exit, run_commands, stop_and_reap, stop_box,
    },
    publish::PublishStep,
    switch::Attempt,
};
use paperclip_flow::runfile::{LockedRun, Outcome, RunFile, Settlement};
use std::{io, path::PathBuf};

pub(super) fn supervise(
    run: &Run,
    args: &Args,
    publish: &boundary::Publish,
    path: PathBuf,
    mut identity: RunFile,
    mut attempt: Attempt,
) -> io::Result<bool> {
    let state = &args.state;
    let mut result = Settlement::new(Outcome::Done, "command and push completed");
    let mut publisher = PublishStep {
        plan: publish,
        running: None,
    };
    let mut reported_stop_claim_error = false;

    let mut kind = None;
    if let Err(failure) = run_commands(
        args,
        &path,
        &mut identity,
        &mut publisher,
        &mut result,
        &mut reported_stop_claim_error,
        &mut attempt,
    ) {
        result.outcome = Outcome::Blocked;
        result.cause = failure.cause;
        kind = failure.kind;
    }

    let guard = LockedRun::acquire(path.clone());
    let stop_during_publish = publisher
        .running
        .as_ref()
        .is_some_and(|publish| publish.stop_during_publish());
    let running = publisher.running.take();
    drop(publisher);

    // A process of the agent's box that left its group outlives no run: also one that fails or
    // stops before the publish steps, and also when a group stop failed.
    let reaped = stop_and_reap(attempt.child, running, &publish.run);
    let swept = stop_box(publish);
    let reaped = swept.and(reaped);
    // The copy of the agent's output lets the consumer take its rest when `attempt` drops, after
    // the settlement, so the run lock is not held for that wait.
    let guard = guard?;
    let Some(record) = active_record(&guard)? else {
        return Ok(false);
    };

    if let Ok((command, publish)) = &reaped {
        result.command_result = describe_exit(*command);
        result.exit_code = command.code();
        if let Some(status) = publish {
            result.publish_result = Some(describe_exit(*status));
        }
    }

    apply_stop_claim(
        &guard,
        state,
        &run.info.run_id,
        stop_during_publish,
        &mut result,
        &mut reported_stop_claim_error,
    );

    run.finish(state, guard, record, result, reaped.is_ok(), kind)
}
