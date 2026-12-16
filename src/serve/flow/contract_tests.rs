use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use std::collections::BTreeSet;
use swarm::agent_state::AgentState;

#[tokio::test]
async fn flow_cross_layer_contracts_stay_in_sync() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // 1. Install every runtime module, its SQLite schema and its routing defaults.
    let assets_dir = manifest_dir.join("src/serve/flow/assets");
    let listed: BTreeSet<&str> = super::setup::BRIDGE_FILES
        .iter()
        .map(|(n, _, _)| *n)
        .collect();

    for entry in std::fs::read_dir(&assets_dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        if (name.ends_with(".py") && !name.starts_with("test_"))
            || name == "schema.sql"
            || name == "rule_defaults.json"
        {
            assert!(listed.contains(name), "BRIDGE_FILES missing {name}");
        }
    }

    // 2. Python wire agent-state words match Rust AgentState::as_sql.
    let clients_py = std::fs::read_to_string(assets_dir.join("flow_clients.py")).unwrap();
    for state in [
        AgentState::Working,
        AgentState::waiting(None),
        AgentState::DONE,
        AgentState::Failed(None),
    ] {
        let word = state.as_sql();
        assert!(
            clients_py.contains(&format!("\"{word}\"")),
            "flow_clients.py missing AgentState::as_sql word {word}"
        );
    }

    // 3. SetupPrefill keys and step IDs match web/src/core/flow.ts and flow-setup-dialog.tsx.
    let fixture = Fixture::new();
    let setup_json = super::setup_read(State(fixture.app.clone()))
        .await
        .unwrap()
        .0;
    let flow_ts = std::fs::read_to_string(manifest_dir.join("web/src/core/flow.ts")).unwrap();
    for key in setup_json["prefill"].as_object().unwrap().keys() {
        assert!(
            flow_ts.contains(&format!("  {key}:")),
            "web/src/core/flow.ts SetupPrefill missing key {key}"
        );
    }

    let dialog_tsx =
        std::fs::read_to_string(manifest_dir.join("web/src/react/flow-setup-dialog.tsx")).unwrap();
    for row in setup_json["rows"].as_array().unwrap() {
        let step = row["action"]["step"].as_str().unwrap();
        assert!(
            dialog_tsx.contains(&format!("\"{step}\"")),
            "flow-setup-dialog.tsx missing step {step}"
        );
    }

    let delivery_py = std::fs::read_to_string(assets_dir.join("flow_delivery.py")).unwrap();
    let store_py = std::fs::read_to_string(assets_dir.join("flow_store.py")).unwrap();
    let queue_py = std::fs::read_to_string(assets_dir.join("flow_queue.py")).unwrap();
    let py_statuses = format!("{delivery_py}\n{store_py}\n{queue_py}");

    let item_statuses = [
        "starting",
        "open",
        "waiting",
        "replied",
        "done",
        "skipped",
        "start_failed",
        "delivery_failed",
        "send_unconfirmed",
        "missing",
        "ended_empty",
    ];

    for status in item_statuses {
        assert!(
            py_statuses.contains(status),
            "Python bridge missing status {status}"
        );

        assert!(
            flow_ts.contains(&format!("\"{status}\"")),
            "flow.ts FlowItemStatus missing {status}"
        );
    }

    let db_rs = std::fs::read_to_string(manifest_dir.join("src/serve/flow/db.rs")).unwrap();
    let db_actions_rs =
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/db_actions.rs")).unwrap();
    let flow_rs = std::fs::read_to_string(manifest_dir.join("src/serve/flow.rs")).unwrap();
    let probe_rs =
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/setup/probe.rs")).unwrap();
    let bridge_py = std::fs::read_to_string(assets_dir.join("bridge.py")).unwrap();
    let rules_py = std::fs::read_to_string(assets_dir.join("flow_rules.py")).unwrap();
    let intake_py = std::fs::read_to_string(assets_dir.join("flow_intake.py")).unwrap();
    let github_py = std::fs::read_to_string(assets_dir.join("flow_github.py")).unwrap();
    let py_queue = format!("{store_py}\n{rules_py}\n{queue_py}");
    let py_dispositions = format!("{py_queue}\n{intake_py}\n{github_py}");

    for status in ["debouncing", "queued", "dispatching", "uncertain"] {
        assert!(
            py_queue.contains(&format!("'{status}'"))
                || py_queue.contains(&format!("\"{status}\"")),
            "Python dispatch queue missing status {status}"
        );
        assert!(
            db_actions_rs.contains(&format!("\"{status}\"")),
            "db_actions.rs missing dispatch queue status {status}"
        );
        assert!(
            flow_ts.contains(&format!("\"{status}\"")),
            "flow.ts pendingStatusMeta missing status {status}"
        );
    }

    for disposition in [
        "rule_spawned",
        "rule_followup",
        "rule_superseded",
        "dispatch_failed",
        "ignored_paused",
        "seeded",
        "intake_failed",
    ] {
        assert!(
            py_dispositions.contains(&format!("\"{disposition}\""))
                || py_dispositions.contains(&format!("'{disposition}'")),
            "Python emitters missing disposition {disposition}"
        );

        assert!(
            flow_ts.contains(&format!("\"{disposition}\"")),
            "flow.ts eventStatusMeta missing disposition {disposition}"
        );
    }

    assert!(
        db_actions_rs.contains("'dismissed'") && flow_ts.contains("\"dismissed\""),
        "dismissed disposition must stay synced between db_actions.rs and flow.ts"
    );

    assert!(
        rules_py.contains("\"rule_skipped:") && flow_ts.contains("\"rule_skipped:\""),
        "rule_skipped: prefix must stay synced between flow_rules.py and flow.ts"
    );

    // Pin snapshot keys across Rust and TS.
    for key in [
        "items_total",
        "pending_total",
        "events_total",
        "events_capped",
        "pending_events",
    ] {
        assert!(
            flow_rs.contains(&format!("\"{key}\"")),
            "flow.rs missing {key}"
        );

        assert!(
            flow_ts.contains(&format!("{key}:")),
            "flow.ts FlowSnapshot missing {key}"
        );
    }

    for field in [
        "ready_after_unix_secs",
        "delivery_pending",
        "holding_worker_ids",
        "can_resend",
    ] {
        assert!(
            db_rs.contains(&format!("\"{field}\"")),
            "db.rs missing {field}"
        );

        assert!(flow_ts.contains(field), "flow.ts missing {field}");
    }

    let machine_rows_ts =
        std::fs::read_to_string(manifest_dir.join("web/src/core/flow-machine-rows.ts")).unwrap();
    let monitor_source = "\"slack_monitor\"";
    assert!(
        clients_py.contains(&format!("SOURCE_SLACK_MONITOR = {monitor_source}"))
            && flow_ts.contains(monitor_source)
            && machine_rows_ts.contains(monitor_source),
        "SOURCE_SLACK_MONITOR must match the source label in flow.ts and flow-machine-rows.ts"
    );

    let machine_types_ts =
        std::fs::read_to_string(manifest_dir.join("web/src/core/flow-machine-types.ts")).unwrap();
    for disp in ["rule_spawned", "rule_followup"] {
        assert!(
            machine_types_ts.contains(&format!("{disp}:")),
            "flow-machine-types.ts missing rule decision {disp}"
        );
    }

    assert!(
        store_py.contains("'seeded'") && db_rs.contains("\"seeded\""),
        "seeded session sentinel must stay synced between flow_store.py and db.rs"
    );

    assert!(
        flow_rs.contains("AgentState::Working.as_sql()")
            && flow_rs.contains("AgentState::waiting(None).as_sql()"),
        "flow.rs must derive delivery-hold states from AgentState::as_sql"
    );

    for status in ["open", "waiting"] {
        assert!(
            store_py.contains(&format!("'{status}'")),
            "flow_store.py missing active {status}"
        );

        assert!(
            db_rs.contains(&format!("\"{status}\"")),
            "db.rs missing delivery_pending status {status}"
        );
    }

    // Pin local /pump nudge token file, route path, and Bearer header between Rust and bridge.py.
    assert!(
        flow_rs.contains("\"pump-token\"") && bridge_py.contains("\"pump-token\""),
        "pump-token filename must stay synced between flow.rs and bridge.py"
    );
    assert!(
        probe_rs.contains("\"/pump\"")
            && bridge_py.contains("\"/pump\"")
            && probe_rs.contains("\"/resend-pr\"")
            && bridge_py.contains("\"/resend-pr\"")
            && probe_rs.contains("Authorization: Bearer ")
            && bridge_py.contains("Bearer {")
            && probe_rs.contains("\"pr_number\"")
            && bridge_py.contains("body.get(\"pr_number\")")
            && probe_rs.contains("\"item_key\"")
            && bridge_py.contains("body.get(\"item_key\")")
            && probe_rs.contains("\"event_key\"")
            && bridge_py.contains("body.get(\"event_key\")")
            && probe_rs.contains("err_msg == \"not found\"")
            && bridge_py.contains("{\"error\": \"not found\"}"),
        "/pump and /resend-pr routes, JSON keys, 404 sentinel, and Authorization: Bearer format must stay synced between probe.rs and bridge.py"
    );

    let policy_rs = include_str!("resend_policy.rs");
    let queue_resend_py = std::fs::read_to_string(assets_dir.join("flow_queue_resend.py")).unwrap();
    for val in super::resend_policy::RESENDABLE_THREAD_STATUSES
        .iter()
        .chain(super::resend_policy::RESENDABLE_EXIT_DISPOSITIONS)
    {
        assert!(
            queue_resend_py.contains(&format!("\"{val}\"")),
            "flow_queue_resend.py missing resendable value {val}"
        );
    }

    let queue_py = std::fs::read_to_string(assets_dir.join("flow_queue.py")).unwrap();
    assert!(
        queue_py.contains(&format!(
            "f\"{}{{",
            super::resend_policy::START_CONFIRMATION_PREFIX
        )) && queue_py.contains("'{}'"),
        "start_confirmation prefix and empty payload sentinel must stay synced between resend_policy.rs and flow_queue.py"
    );

    assert!(
        bridge_py.contains("project_cwd=self.project_cwd()")
            && bridge_py.contains("repository=self.repo()")
            && policy_rs.contains("\"project_cwd\"")
            && policy_rs.contains("\"repository\""),
        "archived payload workspace keys must stay synced between bridge.py and resend_policy.rs"
    );

    let links_py = std::fs::read_to_string(assets_dir.join("flow_links.py")).unwrap();
    assert!(
        links_py.contains("f\"{cwd}\\0{repo}\"")
            && store_py.contains("'verified_workspace'")
            && policy_rs.contains("'verified_workspace'")
            && super::resend_policy::workspace_id("/tmp/ws", "acme/demo")
                == "cb824a7517861c324788861e83b0a032113fb0b29438cb1aa328ed7e82ad720c",
        "workspace_id formula and verified_workspace meta key must stay synced between Python and resend_policy.rs"
    );

    let db_actions_rs = include_str!("db_actions.rs");
    assert!(
        db_actions_rs.contains("payload_json = ''")
            && queue_py.contains("payload_json != ''")
            && queue_resend_py.contains("payload_json = ''")
            && policy_rs.contains("ORDER BY (status = 'uncertain') DESC LIMIT 1")
            && queue_resend_py.contains("ORDER BY (status = 'uncertain') DESC LIMIT 1")
            && policy_rs.contains("resume_item_key = ")
            && queue_resend_py.contains("resume_item_key = ?"),
        "uncertain-hold tombstone marker and in-flight query shape must stay synced between Rust and Python"
    );

    // Pin resend timeout chain: gh fetch < bridge deadline < Rust bridge wait < web client abort.
    let gh_timeout: u64 = github_py
        .lines()
        .find_map(|l| l.strip_prefix("RESEND_GH_TIMEOUT_SECS = "))
        .and_then(|s| s.trim().parse().ok())
        .expect("RESEND_GH_TIMEOUT_SECS in flow_github.py");
    let bridge_deadline: u64 = github_py
        .lines()
        .find_map(|l| l.strip_prefix("RESEND_DEADLINE_SECS = "))
        .and_then(|s| s.trim().parse().ok())
        .expect("RESEND_DEADLINE_SECS in flow_github.py");
    let feed_ts = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("web/src/core/flow-feed.ts"),
    )
    .unwrap();

    let web_timeout_ms: u64 = feed_ts
        .lines()
        .find_map(|l| l.strip_prefix("const RESEND_TIMEOUT_MS = "))
        .and_then(|s| s.trim().trim_end_matches(';').replace('_', "").parse().ok())
        .expect("RESEND_TIMEOUT_MS in web/src/core/flow-feed.ts");
    assert!(
        gh_timeout < bridge_deadline
            && bridge_deadline < super::setup::RESEND_PR_TIMEOUT_SECS
            && super::setup::RESEND_PR_TIMEOUT_SECS * 1000 < web_timeout_ms,
        "resend timeouts must stay ordered: gh({gh_timeout}s) < deadline({bridge_deadline}s) < server({}s) < web({web_timeout_ms}ms)",
        super::setup::RESEND_PR_TIMEOUT_SECS
    );

    assert!(
        github_py.contains("f\"{item_key}:{head_oid[:12]}\"")
            && super::resend_policy::github_pr_item_key_from_event_key("github_pr:42:abcdef012345")
                .as_deref()
                == Some("github_pr:42")
            && super::resend_policy::github_pr_item_key_from_event_key(
                "github_pr:42@ws:abcdef012345"
            )
            .as_deref()
                == Some("github_pr:42@ws"),
        "GitHub PR event_key format must stay synced between flow_github.py and resend_policy.rs"
    );

    // 4. FlowConfig JSON contains every key read by bridge.py and flow_rules.py.
    let env = super::setup::FlowEnv::for_app(&fixture.app);
    let cfg_json = serde_json::to_value(super::setup::FlowConfig::default_for(&env)).unwrap();

    for key in [
        "listen_host",
        "listen_port",
        "pause_file",
        "prompts_dir",
        "composio_bin",
        "gh_bin",
        "webhook_secret_keychain_service",
        "linear_poll_interval_secs",
        "github_poll_interval_secs",
        "monitor_poll_interval_secs",
        "watcher_interval_secs",
        "monitor",
    ] {
        assert!(cfg_json.get(key).is_some(), "FlowConfig missing key {key}");
    }

    let monitor_py = std::fs::read_to_string(assets_dir.join("flow_monitor.py")).unwrap();
    assert!(monitor_py.contains(r#"MONITOR_CHANNEL_RE = re.compile(r"^C[A-Z0-9]{1,31}$")"#));
    assert!(
        clients_py
            .contains(r#"draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "").strip()"#)
    );
    assert!(clients_py.contains(r#"return draft_dm if draft_dm.startswith("D") else None"#));

    // Exercise the setup route against both bridge rules, including the channel length bounds.
    let longest = format!("C{}", "A".repeat(31));
    let too_long = format!("{longest}A");
    let cases = [
        (" C1 ", true, false),
        (&longest, true, false),
        (&too_long, false, false),
        ("C", false, false),
        ("Ca", false, false),
        ("G1", false, false),
        ("U1", false, false),
        (" D1 ", false, true),
    ];

    for (id, channel, dm) in cases {
        let monitor = json!({ "step": "monitor", "enabled": true, "channel_ids": [id] });
        let slack = json!({
            "step": "slack", "enabled": true, "team_id": "T1", "user_id": "U1",
            "draft_dm_channel_id": id
        });

        for (request, valid) in [(monitor, channel), (slack, dm)] {
            let step = request["step"].clone();
            let result = post_route(&fixture.app, "/api/flow/setup", request).await;
            assert_eq!(
                result.err().map(|e| e.status),
                (!valid).then_some(StatusCode::BAD_REQUEST),
                "{step} id={id:?}"
            );
        }
    }

    assert!(
        monitor_py.contains(&format!(
            "MAX_MONITOR_CHANNELS = {}",
            super::setup::MAX_MONITOR_CHANNELS
        )),
        "flow_monitor.py MAX_MONITOR_CHANNELS must match Rust setup::config::MAX_MONITOR_CHANNELS"
    );

    for key in [
        "api_url",
        "token_path",
        "project_cwd",
        "start_timeout_secs",
        "max_concurrent_chats",
        "roles",
    ] {
        assert!(
            cfg_json["swarm"].get(key).is_some(),
            "FlowConfig.swarm missing key {key}"
        );
    }

    let defaults: serde_json::Value =
        serde_json::from_str(include_str!("assets/rule_defaults.json")).unwrap();
    for (key, expected) in defaults.as_object().unwrap() {
        let section = if key == "max_concurrent_chats" {
            "swarm"
        } else {
            "github"
        };
        assert_eq!(&cfg_json[section][key], expected, "default mismatch: {key}");
    }

    for key in [
        "ignore_drafts",
        "ignore_release_prs",
        "ignore_head_branches",
        "ignore_title_patterns",
        "debounce_secs",
        "debounce_max_secs",
    ] {
        assert!(
            cfg_json["github"].get(key).is_some(),
            "FlowConfig.github missing key {key}"
        );
    }

    // 5. Python TEMPLATE_VAR_RE matches Rust template_placeholders, every bundled prompt
    // placeholder is emitted by its Python producer, and every template has a safe {headline} fallback.
    assert!(
        clients_py
            .contains(r#"TEMPLATE_VAR_RE = re.compile(r"(?<![${])\{([a-zA-Z0-9_]+)\}(?!\})")"#),
        "flow_clients.py TEMPLATE_VAR_RE must stay synced with install::template_placeholders"
    );

    assert_eq!(
        super::setup::template_placeholders("${repo} {{pr_number}} {pr_number}} {pr_number}"),
        BTreeSet::from(["pr_number".to_owned()]),
        "template_placeholders must skip shell/double-brace forms and keep plain keys"
    );

    assert!(
        rules_py.contains("prompt_vars[\"related_chats\"]"),
        "flow_rules.py must populate related_chats"
    );

    for (name, content) in super::setup::PROMPT_FILES {
        let (emitter, fallback_key) = match name {
            "pr-review.md" => (&github_py, "pr_number"),
            "slack-monitor.md" => (&monitor_py, "channel_name"),
            "slack-mention.md" => (&intake_py, "channel_name"),
            "linear-task.md" => (&intake_py, "linear_key"),
            other => panic!("unmapped bundled prompt template {other}"),
        };

        assert!(
            clients_py.contains(&format!("\"{name}\": (\"{fallback_key}\","))
                && emitter.contains(&format!("\"{fallback_key}\":")),
            "flow_clients.py _HEADLINE_FALLBACKS key {fallback_key} for {name} must stay synced with its producer"
        );

        for key in super::setup::template_placeholders(content) {
            assert!(
                key == "related_chats" || emitter.contains(&format!("\"{key}\":")),
                "bundled prompt {name} references {{{key}}} not emitted by its Python producer"
            );
        }
    }
}
