use super::{AgentState, Duration, StoreCtx};

pub(in crate::cli::pty_host) fn store_host_state(ctx: &StoreCtx, report: &AgentState) {
    crate::cli::hooks::store_host_state_at(
        &ctx.root,
        &ctx.session,
        &ctx.agent,
        Some(&ctx.pane),
        report,
    );
}

pub(super) fn clear_exited_pane(ctx: &StoreCtx) {
    if ctx.session.is_empty() || ctx.agent.is_empty() {
        return;
    }
    if let Err(err) = crate::cli::record_staged_exit(&ctx.root, &ctx.session, &ctx.agent, &ctx.pane)
    {
        eprintln!("swarm: cannot record staged ACP exit: {err}");
    }

    let db = ctx.root.join("swarm.db");
    if !db.is_file() {
        return;
    }
    if let Ok(mut connection) = swarm::store::open(&db) {
        let _ = connection.busy_timeout(Duration::from_secs(1));
        if let Err(err) = report_exit(ctx, &mut connection) {
            eprintln!("swarm: cannot report ACP exit: {err}");
        }
    }
}

fn report_exit(ctx: &StoreCtx, db: &mut rusqlite::Connection) -> crate::CliResult {
    if ctx.agent == "orchestrator" {
        swarm::store::clear_pane_at(db, &ctx.session, &ctx.agent, &ctx.pane, false)?;
        return Ok(());
    }

    // ACP has no shell exit hook. Use the same verified, pane-bound report as a sweep.
    let adapter = swarm::store::adapter_of(db, &ctx.session)?.unwrap_or_default();
    let mut bus = crate::cli::Bus::named(db, &ctx.root, &adapter, &ctx.session);
    bus.report_dead_at(&ctx.agent, &ctx.pane, false, || {
        Ok(format!(
            "agent {} exited without a summary (AGY ACP)",
            ctx.agent
        ))
    })?;
    Ok(())
}
