use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use std::collections::BTreeSet;
use swarm::agent_state::AgentState;

#[tokio::test]
async fn flow_cross_layer_contracts_stay_in_sync() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // 1. BRIDGE_FILES includes every Python asset (except tests) and schema.sql.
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
        if (name.ends_with(".py") && !name.starts_with("test_")) || name == "schema.sql" {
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
    let py_statuses = format!("{delivery_py}\n{store_py}");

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

    let db_rs = format!(
        "{}\n{}\n{}",
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/db.rs")).unwrap(),
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/db_decisions.rs")).unwrap(),
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/db_sent.rs")).unwrap()
    );
    let schema_sql = std::fs::read_to_string(assets_dir.join("schema.sql")).unwrap();
    let flow_rs = std::fs::read_to_string(manifest_dir.join("src/serve/flow.rs")).unwrap();
    let probe_rs =
        std::fs::read_to_string(manifest_dir.join("src/serve/flow/setup/probe.rs")).unwrap();
    let bridge_py = std::fs::read_to_string(assets_dir.join("bridge.py")).unwrap();
    let lead_py = std::fs::read_to_string(assets_dir.join("flow_lead.py")).unwrap();
    let ctl_py = std::fs::read_to_string(assets_dir.join("flow_ctl.py")).unwrap();
    let intake_py = std::fs::read_to_string(assets_dir.join("flow_intake.py")).unwrap();
    let github_py = std::fs::read_to_string(assets_dir.join("flow_github.py")).unwrap();
    let py_queue = format!("{store_py}\n{lead_py}");
    let py_dispositions = format!("{ctl_py}\n{intake_py}\n{github_py}\n{lead_py}");

    for status in ["pending", "starting"] {
        assert!(
            py_queue.contains(&format!("'{status}'"))
                || py_queue.contains(&format!("\"{status}\"")),
            "Python lead queue missing live status {status}"
        );

        assert!(
            db_rs.contains(&format!("'{status}'")),
            "db.rs missing live queue status {status}"
        );
        assert!(
            flow_ts.contains(&format!("\"{status}\"")),
            "flow.ts pendingStatusMeta missing live queue status {status}"
        );
    }

    for (queue_status, disposition) in [
        ("delivered", "sent_to_lead"),
        ("failed", "lead_failed"),
        ("send_unconfirmed", "lead_unconfirmed"),
    ] {
        assert!(
            lead_py.contains(&format!("\"{queue_status}\"")),
            "flow_lead.py missing terminal queue status {queue_status}"
        );

        assert!(
            db_rs.contains(&format!("WHEN '{queue_status}' THEN '{disposition}'")),
            "db.rs missing projection {queue_status} -> {disposition}"
        );
        assert!(
            flow_ts.contains(&format!("\"{disposition}\"")),
            "flow.ts eventStatusMeta missing projected disposition {disposition}"
        );
    }

    assert!(
        db_rs.contains("WHEN 'dismissed' THEN 'dismissed'") && flow_ts.contains("\"dismissed\""),
        "dismissed queue status projection must stay synced between db.rs and flow.ts"
    );

    // Pin Lead decisions across Python, Rust, flow.ts, and flow-machine-types.ts from one shared list.
    const LEAD_DECISIONS: [&str; 3] = ["lead_spawned", "lead_followup", "lead_notified_dm"];

    for disposition in
        LEAD_DECISIONS
            .into_iter()
            .chain(["ignored_paused", "seeded", "intake_failed"])
    {
        assert!(
            py_dispositions.contains(&format!("\"{disposition}\"")),
            "Python emitters missing disposition {disposition}"
        );

        assert!(
            flow_ts.contains(&format!("\"{disposition}\"")),
            "flow.ts eventStatusMeta missing disposition {disposition}"
        );
    }

    // Pin event_key prefixes & `@` separator between Python writer and Rust parser.
    assert!(
        ctl_py.contains("@{ns + offset}"),
        "flow_ctl.py missing @ns suffix"
    );
    assert!(
        db_rs.contains("rsplit_once('@')"),
        "db.rs missing @ suffix parser"
    );

    for prefix in [
        "lead_spawn:",
        "lead_skip:",
        "lead_notify_dm:",
        "lead_followup:",
    ] {
        assert!(ctl_py.contains(prefix), "flow_ctl.py missing {prefix}");
        assert!(
            db_rs.contains(&format!("\"{prefix}\"")),
            "db.rs missing {prefix}"
        );
    }

    // Pin snapshot & event keys across Rust and TS.
    for key in [
        "items_total",
        "pending_total",
        "sent_total",
        "sent_stale_total",
        "sent_capped",
        "events_total",
        "events_capped",
        "sent_events",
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
        "trigger_key",
        "matched_intake_key",
        "matched_intake_keys",
        "unresolved",
        "delivered_unix_secs",
        "stale",
        "delivery_pending",
        "holding_worker_ids",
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

    for disp in LEAD_DECISIONS.into_iter().chain(["review_chat_starting"]) {
        assert!(
            db_rs.contains(&format!("\"{disp}\"")),
            "db.rs missing Lead decision {disp}"
        );

        assert!(
            schema_sql.contains(&format!("'{disp}'")),
            "schema.sql idx_events_lead_decisions missing Lead decision {disp}"
        );

        assert!(
            machine_types_ts.contains(&format!("\"{disp}\""))
                || machine_types_ts.contains(&format!("{disp}:")),
            "flow-machine-types.ts missing Lead decision {disp}"
        );
    }

    assert!(
        schema_sql.contains(&format!(
            "IN ({})",
            super::db_decisions::lead_decision_in_clause()
        )) && schema_sql.contains("'lead_skipped:'")
            && schema_sql.contains("'lead_skipped;'"),
        "schema.sql idx_events_lead_decisions must match db_decisions.rs exact IN order and lead_skipped range bounds"
    );

    assert!(
        py_dispositions.contains("\"queued_for_lead\"")
            && machine_types_ts.contains("\"queued_for_lead\""),
        "queued_for_lead intake disposition must stay synced between Python and flow-machine-types.ts"
    );

    assert!(
        db_rs.contains("\"lead_skipped:\"")
            && flow_ts.contains("\"lead_skipped:\"")
            && machine_types_ts.contains("SKIP_PREFIX"),
        "lead_skipped: prefix must stay synced across db.rs, flow.ts, and flow-machine-types.ts"
    );

    assert!(
        store_py.contains("'seeded'") && db_rs.contains("\"seeded\""),
        "seeded session sentinel must stay synced between flow_store.py and db.rs"
    );

    for cmd in ["spawn", "followup", "notify-dm", "skip"] {
        assert!(
            ctl_py.contains(&format!("\"{cmd}\"")),
            "flow_ctl.py missing {cmd}"
        );

        assert!(
            machine_types_ts.contains(&format!("\"{cmd}\"")),
            "flow-machine-types.ts missing {cmd}"
        );
    }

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
        probe_rs.contains("POST /pump ")
            && bridge_py.contains("\"/pump\"")
            && probe_rs.contains("Authorization: Bearer ")
            && bridge_py.contains("Bearer {"),
        "/pump route and Authorization: Bearer format must stay synced between probe.rs and bridge.py"
    );

    // 4. FlowConfig JSON contains every key read by bridge.py.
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
        "roles",
    ] {
        assert!(
            cfg_json["swarm"].get(key).is_some(),
            "FlowConfig.swarm missing key {key}"
        );
    }
}
