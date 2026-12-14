//! CLI delivery.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

use rusqlite::Connection;
use std::{borrow::Cow, path::Path};
use swarm::adapter::Adapter;

pub(crate) type CliResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(crate) struct Bus<'a> {
    pub(crate) conn: &'a mut Connection,
    pub(crate) root: &'a Path,
    pub(crate) session: &'a str,
    adapter: CliResult<Cow<'a, Adapter>>,
}

/// Read or acknowledge only while this pane still owns its inbox.
pub(crate) fn worker_mail<'a>(
    db: &'a rusqlite::Connection,
    session: &str,
    agent: &str,
) -> CliResult<rusqlite::Transaction<'a>> {
    let origin = (agent != "orchestrator")
        .then(super::hooks::report_pane)
        .flatten();
    if agent != "orchestrator" && origin.is_none() && in_agent_pane() {
        return Err("swarm: cannot verify the worker pane".into());
    }
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if let Some(pane) = origin
        && !swarm::store::pane_matches(&tx, session, agent, Some(&pane), true)?
    {
        return Err("swarm: this pane no longer owns the worker inbox".into());
    }
    Ok(tx)
}

impl<'a> Bus<'a> {
    pub(crate) fn new(
        conn: &'a mut Connection,
        root: &'a Path,
        adapter: &'a Adapter,
        session: &'a str,
    ) -> Self {
        Self {
            conn,
            root,
            session,
            adapter: Ok(Cow::Borrowed(adapter)),
        }
    }

    pub(crate) fn named(
        conn: &'a mut Connection,
        root: &'a Path,
        name: &str,
        session: &'a str,
    ) -> Self {
        Self {
            conn,
            root,
            session,
            adapter: swarm::adapter::load(root, name).map(Cow::Owned),
        }
    }

    pub(crate) fn adapter(&self) -> CliResult<&Adapter> {
        self.adapter.as_deref().map_err(|e| e.to_string().into())
    }

    /// Store before ringing. An adapter failure is a warning, not a failed send (R9).
    pub(crate) fn deliver(
        &mut self,
        sender: &str,
        recipient: &str,
        kind: &Kind,
        body: &str,
        proof: Proof,
    ) -> CliResult<i64> {
        let Self {
            conn: connection,
            root,
            session: session_id,
            ..
        } = self;
        let agents = swarm::store::agents(connection, session_id)?;
        let agent = |id: &str| {
            agents
                .iter()
                .find(|agent| agent.id == id)
                .ok_or_else(|| format!("swarm: {id} is not an agent in session {session_id}"))
        };
        agent(sender)?;
        let (recipient, kind) =
            swarm::store::route(connection, session_id, sender, recipient, kind)?;
        let recipient_row = agent(&recipient)?;
        let pane = recipient_row
            .pane
            .clone()
            .ok_or_else(|| format!("swarm: {recipient} has no pane; nothing would ring it"))?;
        // Sweeps also deliver notices on behalf of other agents, not from their panes.
        let tx = if std::env::var("SWARM_AGENT_ID").as_deref() == Ok(sender) {
            worker_mail(connection, session_id, sender)?
        } else {
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
        };
        let seq =
            swarm::store::insert_message(&tx, root, session_id, sender, &recipient, &kind, body)?;
        tx.commit()?;
        self.ring_stored(&recipient, &pane, seq, proof);
        Ok(seq)
    }

    /// Ring a stored message unless the recipient already has a rung unread one.
    pub(crate) fn ring_stored(&self, recipient: &str, pane: &str, seq: i64, proof: Proof) {
        let (connection, session_id) = (&*self.conn, self.session);
        if handoff_held(self.root, session_id, recipient, pane) {
            return;
        }
        // The message is stored now, so a failed ring mark only warns: the row stays unrung, a later
        // re-ring rings it, and a caller such as `report` does not send it a second time.
        let mark = || -> CliResult<Option<i64>> {
            if swarm::store::has_rung_unread(connection, session_id, recipient)? {
                return Ok(None);
            }
            let rung_at = unix_now()?;
            connection.execute(
                "UPDATE message SET rung_at = ?3, rings = 1 WHERE session_id = ?1 AND seq = ?2",
                (session_id, seq, rung_at),
            )?;
            Ok(Some(rung_at))
        };
        match mark() {
            Ok(Some(rung_at)) => {
                self.ring_and_record(recipient, pane, &[seq], rung_at, proof);
            }
            Ok(None) => {}
            Err(error) => eprintln!("swarm: message {seq} stored but not rung: {error}"),
        }
    }

    pub(crate) fn ack(&self, agent_id: &str, seq: i64) -> CliResult {
        let (connection, session_id) = (&*self.conn, self.session);
        let tx = worker_mail(connection, session_id, agent_id)?;
        swarm::store::ack(&tx, session_id, seq, agent_id)?;
        tx.commit()?;
        if let Some(pane) = swarm::store::pane_of(connection, session_id, agent_id)?
            && !handoff_held(self.root, session_id, agent_id, &pane)
            && swarm::store::has_unrung_unread(connection, session_id, agent_id)?
        {
            let rung_at = unix_now()?;
            let seqs: Vec<i64> = connection
                .prepare(
                    "UPDATE message SET rung_at = ?3, rings = 1
                 WHERE session_id = ?1 AND recipient_id = ?2 AND rings = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM read_mark
                       WHERE read_mark.session_id = message.session_id
                         AND message_seq = message.seq AND agent_id = ?2
                   )
                 RETURNING seq",
                )?
                .query_map((session_id, agent_id, rung_at), |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            self.ring_and_record(agent_id, &pane, &seqs, rung_at, Proof::Wait);
        }
        Ok(())
    }

    /// Settle each ring that no caller waited for: the listing's, and one whose caller ended in its
    /// wait. Its proof is a hook, the screen, or a read now; with none, it is unconfirmed once its deadline has
    /// passed (ADR 0041). Adds a line for the chair's own lost message to `lines` at once, so the line
    /// stays when a later ring fails. With `Proof::Later`, the listing's pass, the chair's own last ring
    /// stays for the sweep.
    pub(crate) fn settle_rings(&self, proof: Proof, lines: &mut Vec<String>) -> CliResult {
        let (connection, session_id, adapter) = (&*self.conn, self.session, self.adapter()?);
        let chair = swarm::store::orchestrator_of(connection, session_id)?;
        let now = unix_now()?;
        for swarm::store::Ring {
            recipient: agent,
            at: rung_at,
            seqs,
            lost,
        } in swarm::store::unsettled_rings(connection, session_id)?
        {
            // The app drops the listing's stderr, so the chair's own last ring is left to `swarm
            // sweep`, whose line can name it (ADR 0041).
            if proof == Proof::Later && agent == chair && lost.is_some() {
                continue;
            }
            let pane = swarm::store::pane_of(connection, session_id, &agent)?;
            let provider = swarm::store::provider_of(connection, session_id, &agent)?;
            let proven = match self.settle_one(
                adapter,
                &agent,
                pane.as_deref(),
                provider,
                rung_at,
                Proof::Later,
            )? {
                RingStep::Held => {
                    if let Some(pane) = &pane
                        && let Err(error) = ring_enter(adapter, pane)
                    {
                        eprintln!("swarm: ring Enter failed: {error}");
                    }
                    None
                }
                RingStep::Read(delivery) => delivery,
            };
            // A read that the batch deadline stopped is no evidence, so only the store's proof
            // settles the ring in this pass, and a pass with time to read applies the deadline.
            let late =
                adapter.check_deadline().is_ok() && now - rung_at > RING_TIMEOUT.as_secs() as i64;
            let Some(delivery) = proven.or(late.then_some(Delivery::Unconfirmed)) else {
                continue;
            };
            let stored =
                swarm::store::set_delivery(connection, session_id, &seqs, rung_at, delivery)?;
            if let (true, Delivery::Unconfirmed, Some(seq), true) =
                (stored, delivery, lost, agent == chair)
            {
                lines.push(chair_lost(&agent, seq));
            }
        }
        Ok(())
    }

    /// Send the chair `unconfirmed:<seq>` for each message whose last ring proved nothing and that no
    /// report names yet (ADR 0041), and return a line for each one sent.
    pub(crate) fn report_lost(&mut self, proof: Proof) -> CliResult<Vec<String>> {
        let (connection, session_id) = (&*self.conn, self.session);
        let chair = swarm::store::orchestrator_of(connection, session_id)?;
        let mut lines = Vec::new();
        for (agent, seq) in swarm::store::unreported_lost(connection, session_id, &chair)? {
            if self.report(
                &agent,
                &Kind::Unconfirmed(seq),
                &lost_body(&agent, seq),
                proof,
            ) {
                lines.push(format!("unconfirmed {agent} {seq}"));
            }
        }
        Ok(lines)
    }

    /// Send the chair one message for each stall of a child that no report names yet (ADR 0041),
    /// and return a line for each one sent.
    pub(crate) fn report_stalls(&mut self, proof: Proof) -> CliResult<Vec<String>> {
        let session_id = self.session;
        let mut lines = Vec::new();
        for swarm::store::Stall { agent, what, seq } in swarm::store::stalls(self.conn, session_id)?
        {
            let body = match what {
                swarm::store::StallKind::Unacked => {
                    format!("{agent} is done but has not acked message {seq}")
                }
                swarm::store::StallKind::Silent => {
                    format!("{agent} finished its turn after message {seq} and sent nothing back")
                }
                swarm::store::StallKind::Error => {
                    let detail = swarm::store::agents(self.conn, session_id)?
                        .into_iter()
                        .find(|row| row.id == agent)
                        .and_then(|row| row.state)
                        .and_then(|state| state.detail().map(|detail| format!(": {detail}")))
                        .unwrap_or_default();
                    format!(
                        "{agent} stopped with an error after message {seq} and does no more work{detail}"
                    )
                }
            };
            let kind = Kind::Stall { what, seq };
            if self.report(&agent, &kind, &body, proof) {
                lines.push(format!("stall {agent} {what} {seq}"));
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
#[path = "delivery/tests.rs"]
mod tests;
