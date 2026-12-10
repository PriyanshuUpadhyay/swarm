//! Swarm's own walls: checks that `swarm guard` runs before the owner's rule list.

use super::*;

/// ADR 0124: a worker reads the board through `swarm board read`, which withholds the checker's
/// posts, so a worker's tool call that names the board's files is denied. Best effort: a path
/// that the call builds at run time passes.
pub fn board_wall(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
    let input = normalize(provider, event, &payload)["input"].to_string();
    input.contains(".swarm/boards").then(|| {
        Verdict::Deny(
            "swarm guard: board files are read with `swarm board read`, so the call is blocked"
                .into(),
        )
    })
}

/// The walls every caller meets, before the worker-only board wall and the owner's rules.
pub fn wall(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    native_question_tool(provider, event, payload)
        .or_else(|| native_subagent_model(provider, event, payload))
        .or_else(|| inbox_wait(provider, event, payload))
        .or_else(|| pair_diff(provider, event, payload))
        .or_else(|| super::main_wall(provider, event, payload))
}

/// Inside a Swarm session, block each CLI's built-in question tool when Swarm's unified
/// `ask_user_question` MCP server is attached (`QUESTION_MCP_ENV=1`). Standalone sessions,
/// pre-upgrade panes without the MCP server, and non-ACP AGY TUI panes keep their native tools.
fn native_question_tool(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    let in_swarm = std::env::var_os("SWARM_SESSION_ID").is_some_and(|id| !id.is_empty());
    let has_question_mcp = std::env::var_os(crate::question::QUESTION_MCP_ENV)
        .is_some_and(|v| v == crate::question::QUESTION_MCP_ENABLED);
    native_question_tool_in_session(provider, event, payload, in_swarm, has_question_mcp)
}

fn native_question_tool_in_session(
    provider: Provider,
    event: &str,
    payload: &str,
    in_swarm: bool,
    has_question_mcp: bool,
) -> Option<Verdict> {
    if !in_swarm || !has_question_mcp || event != "PreToolUse" {
        return None;
    }

    let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
    let call = normalize(provider, event, &payload);
    let tool = call["tool"].as_str()?;

    let blocked = match provider {
        Provider::Agy => tool.eq_ignore_ascii_case("ask_question"),
        Provider::Claude => tool.eq_ignore_ascii_case("AskUserQuestion"),
        Provider::Codex => {
            tool.eq_ignore_ascii_case("request_user_input")
                || tool.eq_ignore_ascii_case("request_user_input_async")
        }
        Provider::Pi => false,
    };

    blocked.then(|| {
        Verdict::Deny(format!(
            "swarm: built-in `{tool}` is disabled inside Swarm sessions. Use Swarm's \
             `{}` tool (from the `{}` MCP server) instead — it supports single-choice, \
             multi-select (MCQ), free-text, and multi-question batches with a typing option on \
             every question.",
            crate::question::TOOL_NAME,
            crate::question::MCP_SERVER_NAME,
        ))
    })
}

/// The spawn hook can check the model argument, not a runtime's later model selection.
fn native_subagent_model(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    let spawn_tool = match provider {
        Provider::Claude => "Agent",
        Provider::Codex => "spawn_agent",
        _ => return None,
    };
    if event != "PreToolUse" {
        return None;
    }
    let call: serde_json::Value = serde_json::from_str(payload).ok()?;
    let tool = call["tool_name"].as_str()?;
    let is_spawn = tool.eq_ignore_ascii_case(spawn_tool)
        || (provider == Provider::Claude && tool.eq_ignore_ascii_case("Task"));
    if !is_spawn {
        return None;
    }
    let model = call["tool_input"]["model"].as_str()?.rsplit('/').next()?;
    native_subagent_model_refusal(model).map(|reason| Verdict::Deny(reason.into()))
}

/// The native spawn policy shared by provider hooks and Swarm's own Pi launcher.
pub fn native_subagent_model_refusal(model: &str) -> Option<&'static str> {
    model
        .split(|c: char| !c.is_ascii_alphabetic())
        .any(|part| part.eq_ignore_ascii_case("fable") || part.eq_ignore_ascii_case("astra"))
        .then_some("Fable and Astra cannot run as native subagents. Use a visible pane with `swarm launch` for these models.")
}

/// A swarm agent learns of a message when the ring starts its next turn, and a ring that comes
/// during a tool call waits until the call ends. So a shell call that sleeps and then reads the
/// inbox, the agent list, or the board only holds the ring back, and it is denied.
pub fn inbox_wait(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
    let mut command = String::new();
    super::main_wall::strings(&normalize(provider, event, &payload)["input"], &mut command);
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || ";&|()`$".contains(c))
        .filter(|word| !word.is_empty())
        .collect();
    let sleeps = words.windows(2).any(|pair| {
        pair[0] == "sleep" && pair[1].starts_with(|c: char| c.is_ascii_digit() || c == '.')
    });
    let reads = words.windows(2).any(|pair| {
        pair[0].rsplit('/').next() == Some("swarm")
            && ["inbox", "agents", "board"].contains(&pair[1])
    });
    (sleeps && reads).then(|| Verdict::Deny(INBOX_WAIT.into()))
}

/// The whole call is blocked, so the reason tells the agent to run the rest again without the wait.
pub const INBOX_WAIT: &str = "swarm guard: this call did not run. If you are trying to do something, \
     do it again without sleeping. You cannot wait on the swarm inbox or agent state, because the \
     agents will ping you: each reply starts your next turn as the prompt `swarm: new message`.";
/// Pair programming shows a chunk with `cat <file>.diff`, and the app opens that output as a diff
/// card only when it is the whole command (`view::shows_diff`). Otherwise the diff stays in folded
/// output and the agent retypes it in the reply. So while a pair task is active, a shell call that
/// runs `cat <file>.diff` with anything else is denied.
pub fn pair_diff(provider: Provider, event: &str, payload: &str) -> Option<Verdict> {
    let payload: serde_json::Value = serde_json::from_str(payload).ok()?;
    let call = normalize(provider, event, &payload);
    // Codex can send `["bash", "-lc", <script>]`.
    let command = match &call["input"]["command"] {
        serde_json::Value::Array(words) => words.last()?.as_str()?,
        value => value.as_str()?,
    };
    let words: Vec<&str> = command
        .split(|c: char| c.is_whitespace() || ";&|()`".contains(c))
        .filter(|word| !word.is_empty())
        .collect();
    let cats_diff = words
        .windows(2)
        .any(|pair| pair[0] == "cat" && pair[1].trim_matches(['\'', '"']).ends_with(".diff"));
    if !cats_diff || crate::view::shows_diff(command) {
        return None;
    }
    pair_active(std::path::Path::new(call["cwd"].as_str()?))
        .then(|| Verdict::Deny(PAIR_DIFF.into()))
}

/// The pair-programming skill keeps its task file in `<repo-root>/tmp/pair/`, with the line
/// `Status: active` until the task is done.
fn pair_active(cwd: &std::path::Path) -> bool {
    cwd.ancestors().any(|dir| {
        let Ok(entries) = std::fs::read_dir(dir.join("tmp/pair")) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let path = entry.path();
            path.extension().is_some_and(|ext| ext == "md")
                && std::fs::read_to_string(&path)
                    .is_ok_and(|text| text.lines().any(|line| line.trim() == "Status: active"))
        })
    })
}

pub const PAIR_DIFF: &str = "swarm guard: this call did not run. In pair mode, the Swarm app shows \
     a chunk as a diff card only when `cat <file>.diff` is the whole command. Run `cat` with the \
     absolute path of the diff file as its own call, and run the other commands in a separate \
     call. Do not paste the diff in your reply.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chained_diff_cat_is_denied_only_while_a_pair_task_is_active() {
        let repo = std::env::temp_dir().join(format!("swarm-pair-diff-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("tmp/pair/c13")).unwrap();
        let task = repo.join("tmp/pair/2026-11-24-embed.md");
        std::fs::write(&task, "# Goal\nx\n\nStatus: active\n").unwrap();
        let diff = repo.join("tmp/pair/c13/c13.diff");
        let call = |command: &str| {
            let payload = serde_json::json!({"tool_name": "bash", "tool_input": {"command": command}, "cwd": repo});
            pair_diff(Provider::Pi, "PreToolUse", &payload.to_string())
        };
        // The chunk-13 command from a pi pair chat (2026-11-26): the owner saw no diff card.
        let chained = format!(
            "D={}; cat $D/tmp/pair/c13/c13.diff; printf '%s\\n' '- C13 proposed' >> {}",
            repo.display(),
            task.display()
        );
        assert!(matches!(call(&chained), Some(Verdict::Deny(_))));
        assert_eq!(call(&format!("cat {}", diff.display())), None);
        std::fs::write(&task, "# Goal\nx\n\nStatus: done\n").unwrap();
        assert_eq!(call(&chained), None);
        std::fs::remove_dir_all(&repo).unwrap();
    }

    #[test]
    fn a_sleep_before_an_inbox_read_is_denied_and_other_sleeps_pass() {
        let call = |command: &str| {
            let payload =
                serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}});
            inbox_wait(Provider::Claude, "PreToolUse", &payload.to_string())
        };
        // Commands that swarm chairs ran (pi logs, 2026-10-30 to 2026-11-02).
        for polls in [
            "sleep 60; swarm inbox 2>&1 | head -c 300",
            "swarm ack 10; sleep 270; swarm inbox | tail -n +2 | rg -v '^swarm:'",
            "sleep 5; swarm agents --json | jq -c '[.agents[] | {id,alive}]'",
            "swarm inbox; sleep 5; swarm agents --json",
            "while true; do /opt/homebrew/bin/swarm inbox && break; sleep 30; done",
            "sleep 2 && swarm board read",
        ] {
            assert!(matches!(call(polls), Some(Verdict::Deny(_))), "{polls}");
        }
        for passes in [
            "kill -TERM 70097; for i in 1 2 3; do kill -0 70097 || break; sleep 1; done",
            "swarm inbox | tail -n +2",
            "sleep 0.5 && tmux -L swarm send-keys -t %3 Enter",
            "rg -n sleep src; swarm inbox",
        ] {
            assert_eq!(call(passes), None, "{passes}");
        }
        // Codex sends the command as an argument list.
        let codex = r#"{"tool_name":"shell","tool_input":{"command":["bash","-lc","sleep 240; swarm inbox"]}}"#;
        assert!(matches!(
            inbox_wait(Provider::Codex, "PreToolUse", codex),
            Some(Verdict::Deny(_))
        ));
    }

    #[test]
    fn a_call_that_names_the_board_files_is_walled() {
        const LS: &str = r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#;
        let read =
            r#"{"tool_name":"Read","tool_input":{"file_path":"/Users/u/.swarm/boards/ab12/7.md"}}"#;
        let shell = r#"{"tool_name":"Bash","tool_input":{"command":"cat ~/.swarm/boards/*/7.md"}}"#;
        for payload in [read, shell] {
            assert!(matches!(
                board_wall(Provider::Claude, "PreToolUse", payload),
                Some(Verdict::Deny(_))
            ));
        }
        assert_eq!(board_wall(Provider::Claude, "PreToolUse", LS), None);
    }

    #[test]
    fn native_question_tools_are_blocked_only_inside_swarm_sessions() {
        let agy = r#"{"toolCall":{"name":"ask_question","args":{"questions":[]}}}"#;
        let claude = r#"{"tool_name":"AskUserQuestion","tool_input":{"questions":[]}}"#;
        let codex = r#"{"tool_name":"request_user_input","tool_input":{"questions":[]}}"#;
        let codex_async =
            r#"{"tool_name":"request_user_input_async","tool_input":{"questions":[]}}"#;
        let swarm_mcp = r#"{"toolCall":{"name":"ask_user_question","args":{"questions":[]}}}"#;

        for (provider, payload) in [
            (Provider::Agy, agy),
            (Provider::Claude, claude),
            (Provider::Codex, codex),
            (Provider::Codex, codex_async),
        ] {
            assert!(
                matches!(
                    native_question_tool_in_session(provider, "PreToolUse", payload, true, true),
                    Some(Verdict::Deny(_))
                ),
                "{provider:?}"
            );

            assert_eq!(
                native_question_tool_in_session(provider, "PreToolUse", payload, false, true),
                None
            );
        }

        // Panes launched without the swarm MCP marker (e.g. non-ACP AGY or pre-upgrade panes)
        // keep their native question tools.
        for (provider, payload) in [
            (Provider::Agy, agy),
            (Provider::Claude, claude),
            (Provider::Codex, codex),
        ] {
            assert_eq!(
                native_question_tool_in_session(provider, "PreToolUse", payload, true, false),
                None
            );
        }

        assert_eq!(
            native_question_tool_in_session(Provider::Agy, "PreToolUse", swarm_mcp, true, true),
            None
        );
    }
}
