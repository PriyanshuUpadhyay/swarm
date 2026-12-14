//! Reuse a failed profile worker's row, never its provider session.

use super::staged::{StagedPane, commit_handoff, verify_worker_log};
use super::*;
use rusqlite::OptionalExtension;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};
use swarm::adapter::Adapter;
use swarm::config::{Profile, Runner};

/// The first message in a session has sequence 0. An empty inbox must not match it.
pub(crate) fn worker_message_seq(
    db: &rusqlite::Connection,
    session: &str,
    agent: &str,
) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT COALESCE(MAX(seq), -1) FROM message WHERE session_id = ?1 AND recipient_id = ?2",
        (session, agent),
        |row| row.get(0),
    )
}

/// The app can only request a provider/model/effort tuple, not choose between permission sets.
pub(crate) fn replacement_runner(
    profile: &Profile,
    provider: Provider,
    model: &str,
    effort: &str,
) -> CliResult<Runner> {
    let mut matching = profile.runners.iter().filter(|runner| {
        runner.provider == provider && runner.model == model && runner.effort == effort
    });

    let next = matching.next().ok_or("swarm: replacement not in profile")?;
    if matching.next().is_some() {
        return Err("swarm: ambiguous replacement runner permissions".into());
    }
    Ok(next.clone())
}

pub(crate) struct FailedTurn {
    pub(crate) pane: String,
    pub(crate) at: i64,
    pub(crate) seq: i64,
    pub(crate) log_sha256: String,
    pub(crate) detail_sha256: Option<String>,
}

pub(crate) struct FailedPane<'a> {
    root: &'a Path,
    session: &'a str,
    route: ProfileRoute,
    row: swarm::store::AgentRow,
    provider: Provider,
    live_limit: bool,
    seq: i64,
    log_sha256: String,
    // Only one replacement may prepare this seat's script and ACP files at a time.
    _lease: std::fs::File,
    // Keep terminal input out from the first composer check through retirement.
    _input: std::fs::File,
    pub(super) deadline: Instant,
    pub(crate) host: Option<String>,
    pub(crate) launch_id: String,
}

impl<'a> FailedPane<'a> {
    pub(crate) fn check(
        root: &'a Path,
        db: &rusqlite::Connection,
        session: &'a str,
        agent: &str,
        role: &str,
        cwd: &Path,
        turn: FailedTurn,
    ) -> CliResult<Self> {
        if in_agent_pane()
            || identity()?.1 != "orchestrator"
            || !swarm::store::is_lead(db, session, "orchestrator")
            || agent == "orchestrator"
            || role == "orchestrator"
            || turn.pane.trim().is_empty()
            || (turn.pane.starts_with("pty:") && !turn.pane.starts_with(&format!("pty:{session}:")))
        {
            return Err("swarm: only the app may replace a failed worker in this session".into());
        }

        let path = root.join(format!("runs/{session}/{agent}.profile.json"));
        let lease = std::fs::File::open(path)?;
        lease
            .try_lock()
            .map_err(|error| format!("swarm: cannot reserve worker: {error}"))?;
        let route: ProfileRoute = serde_json::from_reader(&lease)?;
        if route.pane != turn.pane || route.cwd != cwd {
            return Err("swarm: worker no longer matches its profile launch".into());
        }

        let row = swarm::store::agents(db, session)?
            .into_iter()
            .find(|row| row.id == agent)
            .ok_or("swarm: no worker to replace")?;
        if row.role != role || row.state_at != Some(turn.at) {
            return Err("swarm: the failed worker turn changed".into());
        }
        let provider = row
            .provider
            .as_ref()
            .and_then(|name| name.known())
            .ok_or("swarm: missing worker provider")?;

        let live_limit = match (&turn.detail_sha256, &row.state, row.state_source) {
            (
                Some(hash),
                Some(AgentState::Failed(Some(detail))),
                Some(Source::Host | Source::Hook),
            ) if *hash == failure_digest(detail) => false,

            (
                None,
                Some(AgentState::Done { .. } | AgentState::Failed(_) | AgentState::Working),
                _,
            ) if matches!(provider, Provider::Claude | Provider::Codex)
                && current_warning(&row, unix_now()?) =>
            {
                true
            }
            _ => return Err("swarm: the recorded worker failure changed".into()),
        };

        let mut adapter = swarm::adapter::load(root, &adapter_name())?;
        let deadline = Instant::now() + pty_host::SPAWN_ACP_TIMEOUT + pty_host::REQUEST_TIMEOUT;
        adapter.deadline = Some(deadline);

        let input = crate::cli::reserve_pane_input(root, session, agent, &route.pane)?;
        let mut failed = Self {
            root,
            session,
            route,
            row,
            provider,
            live_limit,
            seq: turn.seq,
            log_sha256: turn.log_sha256,

            _lease: lease,
            _input: input,
            deadline,
            host: None,
            launch_id: uuid::Uuid::now_v7().to_string(),
        };

        failed.verify_store(db, &adapter)?;
        failed.verify_pane(&adapter, None)?;
        if adapter.name == "tmux-swarm" && failed.route.pane.starts_with("pty:") {
            failed.host = Some(ensure_pty_host(session)?.to_string_lossy().into_owned());
        }
        Ok(failed)
    }

    pub(crate) fn check_next(&self, runner: &Runner) -> CliResult {
        let label = runner.label();
        if label == self.route.runner || self.route.tried.contains(&label) {
            return Err("swarm: expected an untried profile runner".into());
        }
        Ok(())
    }

    fn verify_store(&self, db: &rusqlite::Connection, adapter: &Adapter) -> CliResult {
        let sql = "SELECT s.archived_at IS NOT NULL,
                   (a.sent_at IS NOT NULL AND a.sent_at > ?6) OR EXISTS (
                       SELECT 1 FROM message WHERE session_id = ?1 AND recipient_id = ?2
                                                AND created_at > ?6),
                   a.pane_id IS ?3 AND a.role IS ?4 AND a.profile IS ?4
                   AND a.runner IS ?5 AND a.state_at IS ?6 AND s.adapter IS ?7
                   AND a.state IS ?8 AND a.state_source IS ?9 AND a.state_detail IS ?10
                   AND a.provider IS ?11 AND a.log IS ?12 AND a.sent_at IS ?13
               FROM agent a JOIN session s ON s.id = a.session_id
               WHERE s.id = ?1 AND a.id = ?2";
        let row = &self.row;

        let expected = (
            self.session,
            &row.id,
            &self.route.pane,
            &row.role,
            &self.route.runner,
            row.state_at,
            &adapter.name,
            row.state.as_ref().map(AgentState::as_sql),
            row.state_source.map(Source::as_str),
            row.state.as_ref().and_then(AgentState::detail),
            self.provider.id(),
            &row.log,
            row.sent_at,
        );

        let (archived, newer, current): (bool, bool, bool) = db
            .query_row(sql, expected, |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?
            .ok_or("swarm: worker no longer exists")?;

        if archived {
            return Err("swarm: cannot replace a worker in an archived session".into());
        }

        // State and send times have one-second precision. Also compare the sequence
        // observed by serve, including in the same transaction as the swap.
        if newer || worker_message_seq(db, self.session, &row.id)? != self.seq {
            return Err("swarm: worker received a newer message before replacement".into());
        }
        if swarm::store::answered(db, self.session, &row.id)? {
            return Err("swarm: worker already answered its latest assignment".into());
        }
        if !current {
            return Err("swarm: worker generation changed before replacement".into());
        }
        self.verify_ownership(db, adapter, &self.route.pane)
    }

    // Pane ids are local to an adapter. Only the failed generation may already own a pane.
    fn verify_ownership(
        &self,
        db: &rusqlite::Connection,
        adapter: &Adapter,
        pane: &str,
    ) -> CliResult {
        let occupied: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM agent a JOIN session s ON s.id = a.session_id
               WHERE s.adapter = ?1 AND a.pane_id = ?2
                 AND NOT (s.id = ?3 AND a.id = ?4 AND a.pane_id = ?5))",
            (
                &adapter.name,
                pane,
                self.session,
                &self.row.id,
                &self.route.pane,
            ),
            |row| row.get(0),
        )?;

        if occupied {
            return Err(
                "swarm: worker pane already belongs to another launch on this adapter".into(),
            );
        }
        Ok(())
    }

    fn verify_no_question(&self) -> CliResult {
        if swarm::question::active_by_agent(self.root, self.session)?.contains_key(&self.row.id) {
            return Err("swarm: worker has a pending question".into());
        }
        Ok(())
    }

    fn verify_pane(&self, adapter: &Adapter, staged: Option<&str>) -> CliResult {
        let (session, agent) = (self.session, &self.row.id);
        let path = self
            .root
            .join(format!("runs/{session}/{agent}.profile.json"));
        if serde_json::from_slice::<ProfileRoute>(&std::fs::read(path)?)? != self.route {
            return Err("swarm: worker profile launch changed".into());
        }

        let listing = adapter.run("list", &[])?;
        if !swarm::adapter::listing_has_pane(&listing, &self.route.pane)
            || staged.is_some_and(|pane| !swarm::adapter::listing_has_pane(&listing, pane))
        {
            return Err("swarm: a worker pane disappeared before replacement".into());
        }
        self.verify_no_question()?;

        let ((screen, prompt, queue), limit) = read_listing_screen(
            adapter,
            &self.route.pane,
            Some(self.provider),
            self.row.log.as_deref(),
            self.row.state.as_ref(),
        )
        .ok_or("swarm: cannot verify the failed pane")?;
        if self.live_limit && limit.is_none() {
            return Err("swarm: worker no longer shows a usage limit".into());
        }

        if !self.live_limit
            && matches!(screen, AgentState::Failed(_))
            && self.row.state.as_ref() != Some(&screen)
        {
            return Err("swarm: the pane now reports a different failure".into());
        }

        // Claude's warning has no end row, so writing() can report Working.
        // The live warning parser rejects a spinner, interrupt hint or later turn.
        let terminal_warning = self.live_limit
            && self.provider == Provider::Claude
            && screen == AgentState::Working
            && limit.is_some();

        if prompt.is_some() {
            return Err("swarm: worker is waiting for an answer".into());
        }
        if queue.is_some_and(|queue| !queue.is_empty()) {
            return Err("swarm: worker has queued messages".into());
        }
        if !(terminal_warning || matches!(screen, AgentState::Failed(_) | AgentState::Idle)) {
            return Err("swarm: the failed worker is no longer idle".into());
        }

        // ACP workers have no terminal composer. Never close a native pane on a draft.
        if pty_host::acp_status(&self.route.pane).is_none() {
            let rows = adapter
                .capture_within(&[("pane", &self.route.pane)], Duration::from_secs(2))
                .ok_or("swarm: cannot read the failed worker's input box")?;
            crate::cli::check_empty_input(self.provider, &rows)?;
        }
        Ok(())
    }

    fn install(
        &self,
        db: &rusqlite::Connection,
        adapter: &Adapter,
        staged: &StagedPane<'_>,
        launch: swarm::store::LaunchMetadata<'_>,
    ) -> CliResult {
        adapter.check_deadline()?;
        let pane = staged.pane;
        let (session, agent) = (self.session, &self.row.id);

        let pi_id = (launch.runner.provider == Provider::Pi).then_some(self.launch_id.as_str());
        let guard = staged.guard_install()?;

        // A busy writer must not extend the launch deadline.
        let wait_ms = db.query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        db.busy_timeout(Duration::from_millis(wait_ms).min(remaining))?;
        let tx =
            rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
        adapter.check_deadline()?;
        self.verify_store(&tx, adapter)?;
        self.verify_ownership(&tx, adapter, pane)?;

        // A question can be published under this writer before Waiting reaches the row.
        self.verify_no_question()?;
        adapter.check_deadline()?;

        tx.execute(
            "UPDATE agent SET pane_id = ?3, provider = ?4, log = NULL, sent_at = NULL, turn_at = NULL,
             state = NULL, state_source = NULL, state_detail = NULL, state_at = NULL, state_kind = NULL
             WHERE session_id = ?1 AND id = ?2",
            (self.session, &self.row.id, pane, launch.runner.provider.id()),
        )?;

        swarm::store::set_launch_metadata(&tx, self.session, &self.row.id, &self.row.role, launch)?;

        adapter.check_deadline()?;
        commit_handoff(self.root, session, agent, pane, pi_id, || {
            let log = worker_log_path(self.root, self.session, &self.row);
            verify_worker_log(log, &self.log_sha256)?;
            adapter.check_deadline()?;
            tx.commit()?;
            Ok(())
        })?;
        drop(guard);
        swarm::hud::signal_changed();
        Ok(())
    }

    fn start_and_install(
        &self,
        db: &rusqlite::Connection,
        adapter: &Adapter,
        staged: &StagedPane<'_>,
        launch: swarm::store::LaunchMetadata<'_>,
        command: Option<impl FnOnce() -> CliResult<String>>,
    ) -> CliResult {
        let Some(command) = command else {
            // ACP completes its handshake in spawn, without a shell command.
            return self.install(db, adapter, staged, launch);
        };

        // The shell can source the script after ring returns. Keep its stable path and
        // restore the old script (including its private mode) if startup or the swap fails.
        let dir = self.root.join("runs").join(self.session);
        let script = dir.join(format!("{}.sh", self.row.id));
        let backup = dir.join(format!(".{}.sh", self.launch_id));
        let saved = match fs::rename(&script, &backup) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };

        let installed = (|| {
            // Only the launch command goes here. Serve sends the handoff after readiness.
            ring_launch(adapter, staged.pane, &command()?)?;
            self.verify_pane(adapter, Some(staged.pane))?;
            self.install(db, adapter, staged, launch)
        })();

        if installed.is_err() {
            if saved {
                fs::rename(&backup, &script)?;
            } else if script.try_exists()? {
                fs::remove_file(&script)?;
            }
        } else if saved && let Err(error) = fs::remove_file(&backup) {
            eprintln!("swarm: could not remove the previous worker script: {error}");
        }
        installed
    }

    pub(super) fn replace(
        &self,
        db: &rusqlite::Connection,
        adapter: &Adapter,
        vars: &[(&str, &str)],
        launch: swarm::store::LaunchMetadata<'_>,
        command: Option<impl FnOnce() -> CliResult<String>>,
    ) -> CliResult<String> {
        // Spawn an empty shell or complete the ACP handshake without retiring the old worker.
        self.verify_store(db, adapter)?;
        let pane = adapter.run("spawn", vars)?;

        if pane.is_empty() || pane == self.route.pane {
            return Err("swarm: adapter did not create a new worker pane".into());
        }

        let (session, agent) = (self.session, &self.row.id);
        let prepared = (|| -> CliResult<_> {
            let staged = StagedPane::begin(self.root, session, agent, &pane)?;
            self.verify_pane(adapter, Some(&pane))?;
            self.verify_store(db, adapter)?;
            self.verify_ownership(db, adapter, &pane)?;
            self.start_and_install(db, adapter, &staged, launch, command)
        })();

        // The committed row determines which pane may still report or receive work.
        let retired = if prepared.is_ok() {
            &self.route.pane
        } else {
            &pane
        };

        // Expiry cancels installation, not cleanup of a known pane.
        let cleanup = Adapter {
            deadline: Some(Instant::now() + pty_host::REQUEST_TIMEOUT),
            ..adapter.clone()
        };
        let closed = self
            .verify_ownership(db, &cleanup, retired)
            .and_then(|()| cleanup.run("close", &[("pane", retired)]));
        if let Err(error) = prepared {
            if let Err(close_error) = closed {
                eprintln!("swarm: could not close staged pane {retired}: {close_error}");
            }
            return Err(error);
        }

        // The new pane owns the row. Keep its handoff on hold if retirement failed.
        clear_live_files(self.root, session, agent);
        closed.map_err(|error| {
            format!("swarm: could not close old pane {retired}; handoff stopped: {error}")
        })?;
        Ok(pane)
    }
}
