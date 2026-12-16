//! CLI ring.

use swarm::agent_state::AgentState;
use swarm::message::Delivery;
use swarm::providers::Provider;

#[cfg(test)]
use super::*;
use super::{Bus, CliResult};

pub(crate) const RERING_UNSEEN_AFTER_SECS: i64 = 60;

/// The ring is typed into the recipient's prompt, so it names the next step. An agent that did
/// not load the swarm skill otherwise takes the bare ring as the whole task and waits. The ack comes
/// after the work: an acked message leaves the inbox, so an agent whose context is compacted
/// mid-task can find the task again only while it is unacked. The re-ring keys on `seen_at`, so a
/// late ack never rings twice.
pub(crate) fn ring_text(root: &std::path::Path) -> String {
    format!(
        "swarm: new message. Run swarm inbox and read each body at {}/<body_path>. Run swarm ack <seq> only after you finish that message.",
        root.display()
    )
}

/// How long a ring waits for a starting CLI to draw its input box.
pub(crate) const RING_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// How many more times a ring presses Enter while the input box still holds it.
pub(crate) const RING_ENTER_RETRIES: usize = 3;
/// How long one ring may take in all, its proof wait included, so a hung adapter verb or a lost
/// ring cannot hold the caller for ever.
pub(crate) const RING_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 5 } else { 30 });
#[cfg(test)]
thread_local! {
    /// The deadline of a test's waiting ring. A short sh fake can take over a second to run under
    /// load, so a test whose ring must reach its proof sets the production 30 s (`patient_rings`);
    /// a test that waits out the deadline sets a short one (`short_rings`). The default is
    /// `RING_TIMEOUT`.
    pub(crate) static RING_DEADLINE: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(RING_TIMEOUT) };
}
/// How long one read of a pane (capture, screen, or status) may take. A short sh fake can take
/// over a second to run under load, so tests allow longer.
pub(crate) const PANE_READ_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 10 } else { 1 });
/// How often a ring reads the pane and the store for its proof.
pub(crate) const RING_POLL: std::time::Duration = std::time::Duration::from_millis(500);
/// Now in unix seconds, the unit of `rung_at` and `state_at`.
pub(crate) fn unix_now() -> Result<i64, std::time::SystemTimeError> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs() as i64)
}

/// A question holds the ring without typing or recording delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingResult {
    Delivered(Delivery),
    Held,
}

/// Whether a ring waits for its proof (ADR 0041). The app kills `agents --json` at 20 s, so the
/// listing types its rings and returns, and `settle_rings` in a later pass finds their proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Proof {
    Wait,
    Later,
}

/// Type the ring into `agent`'s `pane` and, with `Proof::Wait`, wait for proof that it started a
/// turn. A CLI that is still starting loses a ring typed before its input box is drawn, or reads
/// the text and its Enter as one paste, so the Enter becomes a newline and the ring sits unsent in
/// the box. So a waiting ring to a CLI whose box swarm can read waits for the box, and presses
/// Enter again while the box still holds the ring. With `Proof::Later` it skips both waits and
/// returns None once the ring is typed; a ring that a starting CLI loses is rung again after 60 s,
/// like any unseen message. A waiting ring also returns None when a store error hides its proof.
impl Bus<'_> {
    pub(crate) fn ring_pane(
        &self,
        agent: &str,
        pane: &str,
        proof: Proof,
    ) -> CliResult<Option<RingResult>> {
        let (connection, session_id, root) = (&*self.conn, self.session, self.root);
        let adapter = self.adapter()?;
        let text = ring_text(root);
        let provider = swarm::store::provider_of(connection, session_id, agent)?;

        // The ring's own deadline replaces a batch deadline, so a ring that starts within the batch
        // still gets the time to send its text and Enter, and to see its proof.
        #[cfg(not(test))]
        let deadline = std::time::Instant::now() + RING_TIMEOUT;
        #[cfg(test)]
        let deadline = std::time::Instant::now() + RING_DEADLINE.get();
        let adapter = swarm::adapter::Adapter {
            deadline: Some(deadline),
            ..adapter.clone()
        };

        let acp = super::pty_host::acp_status(pane).is_some();
        let stored = stored_wait_and_log(self.conn, self.session, agent).unwrap_or_default();
        if waits_on_question(stored, &adapter, provider, pane, proof, || {
            capture_rows(&adapter, pane)
        }) {
            return Ok(Some(RingResult::Held));
        }

        if !acp
            && proof == Proof::Wait
            && let Some(provider) = provider.filter(|p| swarm::screen::reads_composer(*p))
        {
            let (input, _) = wait_for_input_box(provider, &adapter, pane);
            if matches!(input, InputBox::HookReview | InputBox::Question)
                || (provider == Provider::Codex && input == InputBox::TimedOut)
            {
                return Ok(Some(RingResult::Held));
            }
        }

        let rung_at = unix_now()?;
        adapter.run("ring", &[("pane", pane), ("text", &text)])?;
        if proof == Proof::Later {
            return Ok(None);
        }

        let mut enters = 0;
        loop {
            std::thread::sleep(RING_POLL);
            match self.settle_one(&adapter, agent, Some(pane), provider, rung_at, Proof::Wait) {
                Ok(RingStep::Held) => {
                    if !acp && enters < RING_ENTER_RETRIES && adapter.key.is_some() {
                        ring_enter(&adapter, pane)?;
                        enters += 1;
                    }
                }
                Ok(RingStep::Read(Some(delivery))) => {
                    return Ok(Some(RingResult::Delivered(delivery)));
                }
                Ok(RingStep::Read(None)) => {}
                // Store errors prove nothing; let a later pass settle the ring.
                Err(error) => {
                    eprintln!("swarm: ring proof not read: {error}");
                    return Ok(None);
                }
            }
            if std::time::Instant::now() + RING_POLL >= deadline {
                return Ok(Some(RingResult::Delivered(Delivery::Unconfirmed)));
            }
        }
    }

    pub(crate) fn settle_one(
        &self,
        adapter: &swarm::adapter::Adapter,
        agent: &str,
        pane: Option<&str>,
        provider: Option<Provider>,
        rung_at: i64,
        proof: Proof,
    ) -> CliResult<RingStep> {
        if let Some((state, _)) = pane.and_then(super::pty_host::acp_status) {
            if swarm::store::turn_started(self.conn, self.session, agent, rung_at)? {
                return Ok(RingStep::Read(Some(Delivery::Hook)));
            }
            if state.busy() {
                return Ok(RingStep::Read(Some(Delivery::Screen)));
            }
            return Ok(RingStep::Read(
                swarm::store::seen_since(self.conn, self.session, agent, rung_at)?
                    .then_some(Delivery::Seen),
            ));
        }
        let (rows, screen) = if let Some(pane) = pane {
            let vars = [("pane", pane)];
            let rows = adapter.capture_within(&vars, PANE_READ_TIMEOUT);
            if rows.is_none() && proof == Proof::Later {
                (String::new(), None)
            } else {
                let rows = rows.unwrap_or_default();
                let screen = screen_of(adapter, &vars, &rows);
                (rows, screen)
            }
        } else {
            (String::new(), Some(String::new()))
        };
        let text = ring_text(self.root);
        if provider.is_some_and(|p| swarm::screen::holds(p, &rows, &text)) {
            if provider == Some(Provider::Codex) && !codex_retry_safe(screen.as_deref(), &text) {
                return Ok(RingStep::Read(None));
            }
            return Ok(RingStep::Held);
        }
        self.ring_proof(agent, provider, &rows, screen.as_deref(), rung_at)
            .map(RingStep::Read)
    }

    /// What the store and the pane prove now about a ring typed at `rung_at`, if anything. The
    /// caller checks first that the input box no longer holds the ring. A `screen` of None, a failed
    /// read, proves nothing, so the pane is not taken as one with no reader. A store error is
    /// returned, not read as no proof, so a late ring is not stored as unconfirmed because of it.
    fn ring_proof(
        &self,
        agent_id: &str,
        provider: Option<Provider>,
        rows: &str,
        screen: Option<&str>,
        rung_at: i64,
    ) -> CliResult<Option<Delivery>> {
        let (connection, session_id) = (&*self.conn, self.session);
        if provider.is_none() && screen.is_some() {
            return Ok(Some(Delivery::Unchecked));
        }
        if swarm::store::turn_started(connection, session_id, agent_id, rung_at)? {
            return Ok(Some(Delivery::Hook));
        }
        if swarm::screen::read_pane(provider, screen.unwrap_or(rows))
            .as_ref()
            .is_some_and(AgentState::busy)
        {
            return Ok(Some(Delivery::Screen));
        }
        Ok(
            swarm::store::seen_since(connection, session_id, agent_id, rung_at)?
                .then_some(Delivery::Seen),
        )
    }

    /// Ring and store its proof, if any. Only the caller that writes a result reports it.
    /// `Later`, a proof read error, or a lost write race leaves reporting to another pass.
    pub(crate) fn ring_and_record(
        &self,
        agent: &str,
        pane: &str,
        seqs: &[i64],
        rung_at: i64,
        proof: Proof,
    ) -> Option<Delivery> {
        let (connection, session_id) = (&*self.conn, self.session);
        let delivery = self.ring_pane(agent, pane, proof).unwrap_or_else(|error| {
            eprintln!("swarm: ring failed: {error}");
            (proof == Proof::Wait).then_some(RingResult::Delivered(Delivery::Unconfirmed))
        })?;
        let delivery = match delivery {
            RingResult::Delivered(delivery) => delivery,
            RingResult::Held => {
                if let Err(error) = swarm::store::hold_ring(connection, session_id, seqs, rung_at) {
                    eprintln!("swarm: held ring not stored: {error}");
                }
                return None;
            }
        };
        if delivery == Delivery::Unconfirmed {
            eprintln!(
                "swarm: {agent} started no turn within {} s; ring unconfirmed",
                RING_TIMEOUT.as_secs()
            );
        }
        match swarm::store::set_delivery(connection, session_id, seqs, rung_at, delivery) {
            Ok(stored) => stored.then_some(delivery),
            Err(error) => {
                eprintln!("swarm: ring result not stored: {error}");
                None
            }
        }
    }
}

pub(crate) enum RingStep {
    Held,
    Read(Option<Delivery>),
}

pub(crate) fn ring_enter(adapter: &swarm::adapter::Adapter, pane: &str) -> CliResult {
    if adapter.key.is_some() {
        adapter.run("key", &[("pane", pane), ("key", "Enter")])?;
    }
    Ok(())
}

fn stored_wait_and_log(
    connection: &rusqlite::Connection,
    session_id: &str,
    agent_id: &str,
) -> rusqlite::Result<(bool, Option<String>)> {
    let (state, log): (Option<String>, Option<String>) = connection.query_row(
        "SELECT state, log FROM agent WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id),
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let waiting = matches!(
        state
            .as_deref()
            .and_then(|state| AgentState::from_sql(state, None, None)),
        Some(AgentState::Waiting { .. })
    );
    Ok((waiting, log))
}

/// Hold for a stored or visible question, or for a nonwaiting Codex ring with no readable pane.
/// A dialog takes the ring's Enter as its answer, so a ring now would choose the first
/// choice for the owner. A failed store read only skips the stored state, and a pane whose CLI is
/// unknown has no question that swarm can read, so its screen is not read.
fn waits_on_question(
    stored: (bool, Option<String>),
    adapter: &swarm::adapter::Adapter,
    provider: Option<Provider>,
    pane: &str,
    proof: Proof,
    read: impl FnOnce() -> String,
) -> bool {
    let (waiting, log) = stored;
    if waiting {
        return true;
    }
    if let Some((state, prompt)) = super::pty_host::acp_status(pane) {
        return prompt.is_some() || matches!(state, AgentState::Waiting { .. });
    }
    if provider.is_none() {
        return false;
    }

    let rows = read();
    let screen = screen_of(adapter, &[("pane", pane)], &rows).unwrap_or_else(|| rows.clone());

    // A dialog can appear after capture. Its visible rows can prove a wait even when
    // the older history cannot supply the missing top of the question.
    let blocked = if provider == Some(Provider::Codex) {
        (proof == Proof::Later && rows.trim().is_empty() && screen.trim().is_empty())
            || codex_question(&rows, &screen).is_some()
    } else {
        pane_waiting(provider, &screen)
    };

    blocked
        || swarm::screen::question_open(
            provider,
            &screen,
            || Some(rows.clone()),
            log.as_deref().map(std::path::Path::new),
        )
}

fn pane_waiting(provider: Option<Provider>, rows: &str) -> bool {
    matches!(
        swarm::screen::read_pane(provider, rows),
        Some(AgentState::Waiting { .. })
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputBox {
    Ready,
    Delayed,
    TimedOut,
    HookReview,
    Question,
}

/// Either read can show a question too incomplete for an answer card but able to take Enter.
fn codex_question(rows: &str, screen: &str) -> Option<InputBox> {
    if swarm::screen::codex_hook_review_open(screen)
        || (rows != screen && swarm::screen::codex_hook_review_open(rows))
    {
        return Some(InputBox::HookReview);
    }

    // A free-text question can be Waiting without any selectable choices.
    let question = |frame: &str| {
        swarm::screen::codex_question_open(frame) || pane_waiting(Some(Provider::Codex), frame)
    };
    (question(screen) || (rows != screen && question(rows))).then_some(InputBox::Question)
}

/// A dialog can replace the held text between capture and screen. For adapters without
/// a screen verb, screen_of supplies the capture instead.
fn codex_retry_safe(screen: Option<&str>, text: &str) -> bool {
    screen.is_some_and(|rows| swarm::screen::codex_holds_draft(rows, text))
}

fn capture_rows(adapter: &swarm::adapter::Adapter, pane: &str) -> String {
    adapter
        .capture_within(&[("pane", pane)], PANE_READ_TIMEOUT)
        .unwrap_or_default()
}

fn startup_input(
    provider: Provider,
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    ready: InputBox,
    rows: &mut String,
) -> Option<InputBox> {
    if provider == Provider::Codex {
        let screen = adapter
            .screen(&[("pane", pane)], PANE_READ_TIMEOUT)
            .unwrap_or_default();
        if let Some(question) = codex_question(rows, &screen) {
            return Some(question);
        }

        if rows.trim().is_empty() {
            *rows = screen;
        }
    } else if swarm::screen::prompt(rows).is_some() {
        return Some(ready);
    }
    swarm::screen::composer(provider, rows).map(|_| ready)
}

/// A question also ends the startup wait. Codex marks both its composer and its hook
/// choices with `›`, so inspect the prompt on the same read before treating it as ready.
fn wait_for_input_box(
    provider: Provider,
    adapter: &swarm::adapter::Adapter,
    pane: &str,
) -> (InputBox, String) {
    let ready = std::time::Instant::now() + RING_READY_TIMEOUT;
    let ready = adapter.deadline.map_or(ready, |end| end.min(ready));
    let adapter = swarm::adapter::Adapter {
        deadline: Some(ready),
        ..adapter.clone()
    };

    let mut rows = String::new();
    let mut state = InputBox::Ready;
    while std::time::Instant::now() < ready {
        rows = capture_rows(&adapter, pane);
        if let Some(input) = startup_input(provider, &adapter, pane, state, &mut rows) {
            return (input, rows);
        }
        state = InputBox::Delayed;
        let left = ready.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(left.min(std::time::Duration::from_millis(200)));
    }
    (InputBox::TimedOut, rows)
}

/// The pane's screen for `ring_proof`: the `screen` verb's output, or the capture `rows` when the
/// adapter has no `screen` verb. None when the `screen` verb failed.
pub(crate) fn screen_of(
    adapter: &swarm::adapter::Adapter,
    vars: &[(&str, &str)],
    rows: &str,
) -> Option<String> {
    match adapter.screen {
        Some(_) => adapter.screen(vars, PANE_READ_TIMEOUT),
        None => Some(rows.to_string()),
    }
}

#[path = "ring/typing.rs"]
mod typing;
pub(crate) use typing::*;

#[cfg(test)]
#[path = "ring/tests_held.rs"]
mod tests_held;

#[cfg(test)]
#[path = "ring/tests_1.rs"]
mod tests_1;

#[cfg(test)]
#[path = "ring/tests_2.rs"]
mod tests_2;

#[cfg(test)]
#[path = "ring/tests_type.rs"]
mod tests_type;
