//! Reuse a failed profile worker's row, never its provider session.

use super::*;
use std::path::Path;

pub(crate) fn pi_worker_id(root: &Path, session: &str, agent: &str) -> String {
    if valid_session_id(session).is_ok()
        && swarm::bus::valid_agent_id(agent)
        && let Ok(id) = std::fs::read_to_string(root.join(format!("runs/{session}/{agent}.pi-id")))
        && let Ok(id) = valid_session_id(&id)
    {
        return id;
    }
    format!("{session}-{agent}")
}

pub(crate) struct FailedPane<'a> {
    root: &'a Path,
    session: &'a str,
    agent: &'a str,
    role: &'a str,
    cwd: &'a Path,
    pub(super) pane: String,
    pub(crate) pi_id: String,
    failed_at: i64,
    detail: Option<String>,
    runner: String,
}

impl<'a> FailedPane<'a> {
    pub(crate) fn check(
        root: &'a Path,
        connection: &rusqlite::Connection,
        session: &'a str,
        agent: &'a str,
        role: &'a str,
        cwd: &'a Path,
        pane: String,
    ) -> CliResult<Self> {
        if in_agent_pane()
            || identity()?.1 != "orchestrator"
            || !swarm::store::is_lead(connection, session, "orchestrator")
            || agent == "orchestrator"
            || role == "orchestrator"
            || pane.trim().is_empty()
            || (pane.starts_with("pty:") && !pane.starts_with(&format!("pty:{session}:")))
        {
            return Err("swarm: only the app may replace a failed worker in this session".into());
        }
        let row = swarm::store::agents(connection, session)?
            .into_iter()
            .find(|row| row.id == agent)
            .ok_or("swarm: no worker to replace")?;
        let failed = Self {
            root,
            session,
            agent,
            role,
            cwd,
            pane,
            pi_id: uuid::Uuid::now_v7().to_string(),
            failed_at: row.state_at.ok_or("swarm: no recorded worker failure")?,
            detail: row
                .state
                .as_ref()
                .and_then(AgentState::detail)
                .map(str::to_owned),
            runner: row.runner.ok_or("swarm: no recorded worker runner")?,
        };
        let mut adapter = swarm::adapter::load(root, &adapter_name())?;
        adapter.deadline = Some(account_pick_deadline());
        failed.verify(connection, &adapter)?;
        Ok(failed)
    }

    pub(crate) fn runner(
        &self,
        profile: &swarm::config::Profile,
        provider: Provider,
        model: &str,
        effort: Option<&str>,
    ) -> CliResult<swarm::config::Runner> {
        let mut matching = profile.runners.iter().filter(|runner| {
            runner.provider == provider
                && runner.model == model
                && Some(runner.effort.as_str()) == effort
        });
        let next = matching.next().ok_or("swarm: replacement not in profile")?;
        if matching.next().is_some() || next.label() == self.runner {
            return Err("swarm: expected a different, unambiguous profile runner".into());
        }
        Ok(next.clone())
    }

    fn verify(&self, db: &rusqlite::Connection, adapter: &swarm::adapter::Adapter) -> CliResult {
        let (session, agent) = (self.session, self.agent);
        let path = self
            .root
            .join(format!("runs/{session}/{agent}.profile.json"));
        let marker: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
        if marker["pane"] != self.pane
            || marker["runner"] != self.runner
            || marker["cwd"].as_str().map(Path::new) != Some(self.cwd)
        {
            return Err("swarm: worker no longer matches its profile launch".into());
        }
        let current: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM agent a JOIN session s ON s.id = a.session_id
             WHERE s.id = ?1 AND a.id = ?2 AND a.pane_id = ?3 AND a.role = ?4 AND a.profile = ?4
               AND a.runner = ?5 AND a.state = 'error' AND a.state_at = ?6
               AND a.state_source IN ('hook', 'host') AND a.state_detail IS ?8
               AND (a.sent_at IS NULL OR a.sent_at <= a.state_at)
               AND s.adapter = ?7 AND s.archived_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM message WHERE session_id = ?1 AND recipient_id = ?2
                               AND created_at > ?6)
               AND NOT EXISTS (SELECT 1 FROM agent WHERE pane_id = ?3
                               AND (session_id != ?1 OR id != ?2)))",
            (
                session,
                agent,
                &self.pane,
                self.role,
                &self.runner,
                self.failed_at,
                &adapter.name,
                &self.detail,
            ),
            |row| row.get(0),
        )?;
        if !current
            || !adapter.has_pane(&self.pane)?
            || swarm::question::active_by_agent(self.root, session)?.contains_key(agent)
        {
            return Err("swarm: worker changed or has a pending question".into());
        }
        let row = swarm::store::agents(db, session)?
            .into_iter()
            .find(|row| row.id == agent)
            .ok_or("swarm: missing worker")?;
        let provider = row.provider.and_then(|name| name.known());
        let (screen, prompt, queue) = read_screen(
            adapter,
            &self.pane,
            provider,
            row.log.as_deref(),
            row.state.as_ref(),
        )
        .ok_or("swarm: cannot verify the failed pane")?;
        if prompt.is_some()
            || queue.is_some_and(|queue| !queue.is_empty())
            || !matches!(screen, AgentState::Failed(_) | AgentState::Idle)
        {
            return Err("swarm: the failed worker is no longer idle".into());
        }
        Ok(())
    }

    pub(super) fn retire(
        &self,
        db: &rusqlite::Connection,
        adapter: &swarm::adapter::Adapter,
        provider: Provider,
        line: impl FnOnce() -> CliResult<Option<String>>,
    ) -> CliResult<Option<String>> {
        // Repeat the check after account and trust preparation, with other sends excluded.
        // Bound adapter work while we hold the write lock.
        let mut adapter = adapter.clone();
        adapter.deadline = Some(account_pick_deadline());
        let tx =
            rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        self.verify(&tx, &adapter)?;
        let text = line()?;
        adapter.run("close", &[("pane", &self.pane)])?;
        let (session, agent) = (self.session, self.agent);
        swarm::store::clear_pane(&tx, session, agent)?;
        tx.execute(
            "UPDATE agent SET sent_at = NULL, turn_at = NULL, log = NULL, provider = ?3
             WHERE session_id = ?1 AND id = ?2",
            (session, agent, provider.id()),
        )?;
        tx.commit()?;
        clear_live_files(self.root, session, agent);
        if provider == Provider::Pi {
            let path = self.root.join(format!("runs/{session}/{agent}.pi-id"));
            swarm::paths::write_atomic(&path, &self.pi_id)?;
        }
        Ok(text)
    }
}
