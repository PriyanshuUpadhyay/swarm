//! CLI answer.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

fn capture_matches_screen(rows: &str, screen: &str) -> bool {
    rows.trim_end_matches('\n')
        .strip_suffix(screen.trim_end_matches('\n'))
        .is_some_and(|above| above.is_empty() || above.ends_with('\n'))
}

pub(crate) fn answer(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    agent_id: &str,
    prompt_id: &str,
    choice: Option<usize>,
    use_text: bool,
    use_answers: bool,
) -> CliResult {
    // Only the owner answers, from the app, so a model cannot answer a question by mistake.
    if in_agent_pane() {
        return Err(
            "swarm: only the owner answers an agent's question; the Swarm app sends it".into(),
        );
    }

    let session = session_id()?;

    // `--answers` carries a JSON `QuestionBatchAnswer` on stdin for multi-question / MCQ cards.
    let answers_json = if use_answers {
        let raw = std::io::read_to_string(std::io::stdin())?;
        if raw.trim().is_empty() {
            return Err("swarm: give a JSON answers payload on stdin".into());
        }
        Some(raw)
    } else {
        None
    };

    // `--text` answers a question that takes typed text; the text comes on stdin.
    let text = if use_text {
        let text = std::io::read_to_string(std::io::stdin())?;
        let text = text.trim();
        // Pi's input row is one line, and a newline in it would submit the text early.
        if text.is_empty()
            || (!prompt_id.starts_with(swarm::question::PROMPT_ID_PREFIX)
                && text.chars().any(char::is_control))
        {
            return Err("swarm: give one nonempty line of text on stdin".into());
        }
        Some(text.to_string())
    } else {
        None
    };

    // Swarm's unified question tool (`ask_user_question`) answers directly through its file handoff
    // without touching the agent's pane or terminal screen.
    if let Some(req_id) = prompt_id.strip_prefix(swarm::question::PROMPT_ID_PREFIX) {
        if let Some(raw) = &answers_json {
            let batch: swarm::question::QuestionBatchAnswer = serde_json::from_str(raw)
                .map_err(|error| format!("swarm: invalid answers JSON: {error}"))?;
            return swarm::question::answer_request(
                connection, root, &session, agent_id, req_id, &batch,
            );
        }

        if let Some(text) = &text {
            return swarm::question::answer_single_text(
                connection, root, &session, agent_id, req_id, text,
            );
        }
        let choice = choice.ok_or("swarm: give a choice, --text, or --answers")?;
        return swarm::question::answer_single_choice(
            connection, root, &session, agent_id, req_id, choice,
        );
    }

    if answers_json.is_some() {
        return Err("swarm: this prompt does not accept --answers batch payloads".into());
    }

    let choice = choice.unwrap_or_default();
    let pane = swarm::store::require_pane(connection, &session, agent_id)?;
    let agent = swarm::store::agents(connection, &session)?
        .into_iter()
        .find(|agent| agent.id == *agent_id)
        .ok_or("swarm: unknown agent")?;
    let provider = swarm::store::provider_of(connection, &session, agent_id)?;
    let adapter = swarm::adapter::load(root, &adapter_name())?;
    // One answer per pane at a time, so the chair's card and the column's card cannot mix
    // their keys. The lock ends with this process.
    let lock = std::fs::File::create(root.join(format!("answer-{}.lock", pane.replace('/', "_"))))?;
    lock.try_lock()
        .map_err(|_| format!("swarm: an answer to {agent_id} is still being sent"))?;

    if super::pty_host::acp_answer(
        &pane,
        prompt_id,
        text.is_none().then_some(choice),
        text.as_deref(),
    )? {
        return Ok(());
    }

    let read = || {
        let pane = [("pane", pane.as_str())];
        let screen = adapter.screen(&pane, std::time::Duration::from_secs(1))?;

        let captured = std::cell::OnceCell::new();
        let capture = || adapter.capture_within(&pane, std::time::Duration::from_secs(1));
        let prompt = super::read_screen::owner_prompt(
            provider,
            agent.state.as_ref(),
            &screen,
            || captured.get_or_init(capture).clone(),
            agent.log.as_deref(),
        )?;
        Some((prompt, screen, captured.into_inner().flatten()))
    };

    let (mut prompt, screen, captured) =
        read().ok_or(format!("swarm: {agent_id} shows no question now"))?;

    let request = if provider == Some(Provider::Claude) && !prompt.screen {
        swarm::permission::permission_for_prompt(
            root,
            &session,
            agent_id,
            &prompt,
            permission_now_ms()?,
        )?
    } else {
        None
    };

    // Reuse a visible card only if the later capture still shows those exact rows.
    if request.is_none()
        && prompt_id.starts_with(super::read_screen::VISIBLE_ID_PREFIX)
        && prompt.id != prompt_id
        && captured.is_some_and(|rows| capture_matches_screen(&rows, &screen))
        && let Some(visible) = super::read_screen::owner_prompt(
            provider,
            agent.state.as_ref(),
            &screen,
            || None,
            agent.log.as_deref(),
        )
        && visible.screen
    {
        prompt = visible;
    }

    let current_id = match &request {
        Some(request) => format!("{}.{}", prompt.id, request.id),
        None => prompt.id.clone(),
    };
    if current_id != *prompt_id {
        return Err(if prompt_id.contains('.') {
            "swarm: this permission request expired or was already answered; read it again"
        } else {
            "swarm: the question changed; read it again"
        }
        .into());
    }

    // A screen card takes a key or typed text, which goes with Enter as the pane would take it.
    if prompt.screen
        && let Some(text) = &text
    {
        adapter.run("ring", &[("pane", &pane), ("text", text)])?;
        return Ok(());
    }
    if !prompt.screen && prompt.input != text.is_some() {
        return Err(if prompt.input {
            "swarm: the question takes typed text; send it with --text"
        } else {
            "swarm: the question takes a choice, not text"
        }
        .into());
    }
    if let Some(text) = text {
        let box_text = || {
            adapter
                .capture_within(
                    &[("pane", pane.as_str())],
                    std::time::Duration::from_secs(1),
                )
                .and_then(|screen| swarm::screen::pi_input_text(&screen))
        };
        // Text typed in the pane would join the answer, so the box is cleared first: the
        // cursor goes to the end, then Pi deletes to the line start.
        if box_text().is_some_and(|typed| !typed.is_empty()) {
            for key in ["C-e", "C-u"] {
                adapter.run("key", &[("pane", &pane), ("key", key)])?;
            }
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while box_text().as_deref() != Some("") {
            if std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
                continue;
            }
            return Err(format!(
                "swarm: {agent_id}'s answer box could not be cleared; send the answer again"
            )
            .into());
        }
        adapter.run("ring", &[("pane", &pane), ("text", &text)])?;
        return Ok(());
    }
    if prompt.reply.is_some() {
        let answer = prompt
            .choices
            .get(choice)
            .ok_or(format!("swarm: the question has no choice {choice}"))?;
        // The capture includes the rows above the visible screen.
        let screen = adapter
            .capture_within(
                &[("pane", pane.as_str())],
                std::time::Duration::from_secs(1),
            )
            .ok_or(format!("swarm: cannot read {agent_id}'s screen"))?;
        if !swarm::screen::codex_input_ready(&screen) {
            return Err(format!(
                "swarm: {agent_id}'s input box is not on screen, so the reply would go \
                 nowhere; close its open dialog in the chat first"
            )
            .into());
        }
        let text = swarm::screen::codex_reply(&prompt, answer)
            .ok_or("swarm: the question has no reply id")?;
        super::ring::type_codex_reply(&adapter, root, &pane, &text)?;
        return Ok(());
    }
    let keys = prompt
        .keys(choice)
        .ok_or(format!("swarm: the question has no choice {choice}"))?;
    if let Some(request) = request {
        let decision = swarm::permission::decision(&request.payload, &prompt.choices[choice]);
        swarm::permission::answer_permission_request(
            root,
            &session,
            agent_id,
            &request.id,
            decision.as_ref(),
            permission_now_ms()?,
        )?;
        if decision.is_some() {
            return Ok(());
        }
    }
    // Each key after the first goes only once the same question shows the cursor where the
    // keys before it put it.
    let settled = |cursor: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        loop {
            if read().is_some_and(|(now, ..)| now.id == prompt.id && now.cursor == cursor) {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    };
    let mut cursor = prompt.cursor;
    for (step, key) in keys.iter().enumerate() {
        if step > 0 && !settled(cursor) {
            return Err(format!(
                "swarm: {agent_id}'s question changed while the answer was sent; read it again"
            )
            .into());
        }
        adapter.run("key", &[("pane", &pane), ("key", key)])?;
        cursor = match key.as_str() {
            "Down" => cursor + 1,
            "Up" => cursor.saturating_sub(1),
            "Enter" | "Space" => cursor,
            _ => choice,
        };
    }
    Ok(())
}
