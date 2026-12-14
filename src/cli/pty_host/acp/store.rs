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
    if let Ok(connection) = swarm::store::open(&db) {
        let _ = connection.busy_timeout(Duration::from_secs(1));
        let _ =
            swarm::store::clear_pane_at(&connection, &ctx.session, &ctx.agent, &ctx.pane, false);
    }
}
