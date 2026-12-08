// Usage cache state, validation, retention, and refresh tests.
use super::*;

#[test]
fn cached_claude_usage_uses_native_cache_and_missing_sources_never_become_zero() {
    let home = fixture("spare");
    claude_cache(
        &home,
        serde_json::json!([claude_meter("7d", 12.into(), "fresh", 1)]),
    );
    let usage = json(run(&home, &["usage", "--json"]));
    let rows = usage["meters"].as_array().unwrap();
    let claude = rows.iter().find(|row| row["provider"] == "claude").unwrap();
    assert_eq!(claude["account"], "default");
    assert_eq!(claude["source"], "claude_api");
    assert_eq!(claude["state"], "stale");
    assert_eq!(claude["used_pct"], 12);
    assert_eq!(claude["window_minutes"], 10080);
    let agy = rows.iter().find(|row| row["provider"] == "agy").unwrap();
    assert_eq!(agy["state"], "no_source");
    assert_eq!(agy["reason"], "No Swarm usage source");
    assert_eq!(agy["reason_code"], "no_source");
    assert!(agy["used_pct"].is_null());
    assert!(
        rows.iter()
            .filter(|row| row["provider"] == "codex")
            .all(|row| row["used_pct"].is_null())
    );
}

#[test]
fn stale_missing_and_invalid_cache_have_distinct_states() {
    let home = fixture("work-cache");
    json(run(
        &home,
        &["usage", "--refresh", "--provider", "codex", "--json"],
    ));
    let path = home.join(".swarm/codex-usage.json");
    let mut cache: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let work = cache["accounts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["home"].as_str().unwrap().ends_with("/.codex-work"))
        .unwrap();
    work["meters"][0]["as_of_seconds"] = 0.into();
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
    let usage = json(run(&home, &["usage", "--json"]));
    let work = usage["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == "work")
        .unwrap();
    assert_eq!(work["state"], "stale");
    assert_eq!(work["used_pct"], 30);
    std::fs::write(&path, b"{invalid secret diagnostics").unwrap();
    let output = run(&home, &["usage", "--json"]);
    assert!(!String::from_utf8_lossy(&output.stdout).contains("secret diagnostics"));
    let usage = json(output);
    let work = usage["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == "work")
        .unwrap();
    assert_eq!(work["state"], "failed");
    assert!(work["used_pct"].is_null());
    std::fs::remove_file(&path).unwrap();
    let usage = json(run(&home, &["usage", "--json"]));
    let work = usage["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == "work")
        .unwrap();
    assert_eq!(work["state"], "missing");
    assert!(work["used_pct"].is_null());
}

#[test]
fn invalid_percentages_rpc_errors_and_empty_limits_are_unknown() {
    let home = fixture("personal-errors");
    for (response, expected) in [
        (
            r#"{"id":3,"result":{"rateLimits":{"primary":{"usedPercent":101}}}}"#,
            "failed",
        ),
        (
            r#"{"id":3,"error":{"message":"private token details"}}"#,
            "failed",
        ),
        (
            r#"{"id":3,"result":{"rateLimits":{"primary":null,"secondary":null}}}"#,
            "missing",
        ),
    ] {
        std::fs::write(home.join("limits.json"), response).unwrap();
        let output = run(
            &home,
            &["usage", "--refresh", "--provider", "codex", "--json"],
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("private token details"));
        let usage = json(output);
        let work = usage["meters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["account"] == "work")
            .unwrap();
        assert_eq!(work["state"], expected);
        assert!(work["used_pct"].is_null());
    }
}

#[test]
fn cache_home_inside_a_provider_home_is_rejected_before_a_write() {
    let home = fixture("work-outside");
    let provider_home = home.join(".codex-work");
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &provider_home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .args(["usage", "--refresh", "--provider", "codex", "--json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("outside provider homes"));
    assert!(!provider_home.join(".swarm").exists());
}

#[test]
fn account_and_usage_reads_share_validation_and_keep_failed_windows() {
    let home = fixture("work-validation");
    json(run(
        &home,
        &["usage", "--refresh", "--provider", "codex", "--json"],
    ));
    let path = home.join(".swarm/codex-usage.json");
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for (field, value) in [
        ("state", serde_json::json!("unknown-state")),
        ("used_pct", serde_json::json!(150)),
        ("window_minutes", serde_json::json!(0)),
        ("reset_time_seconds", serde_json::json!(-1)),
    ] {
        let mut cache = original.clone();
        let work = cache["accounts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|entry| entry["home"].as_str().unwrap().ends_with("/.codex-work"))
            .unwrap();
        work["meters"][0][field] = value;
        let mut ok = work["meters"][0].clone();
        ok["state"] = "fresh".into();
        ok["used_pct"] = 20.into();
        ok["window_minutes"] = 300.into();
        ok["reset_time_seconds"] = 1791540000i64.into();
        ok["window"] = "secondary".into();
        work["meters"].as_array_mut().unwrap().push(ok);
        std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();
        let list = json(run(&home, &["accounts", "--provider", "codex", "--json"]));
        let account = list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "work")
            .unwrap();
        assert_eq!(account["usage_state"], "failed", "field {field}");
        assert!(account["remaining_pct"].is_null(), "field {field}");
        assert_ne!(list["auto"], "work");
        let usage = json(run(&home, &["usage", "--json"]));
        let windows: Vec<_> = usage["meters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["provider"] == "codex" && row["account"] == "work")
            .collect();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["state"], "failed");
        assert_eq!(windows[1]["state"], "fresh");
    }
    std::fs::write(&path, "invalid cache").unwrap();
    let list = json(run(&home, &["accounts", "--provider", "codex", "--json"]));
    assert!(
        list["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "work" && row["usage_state"] == "failed")
    );
}

#[test]
fn claude_failed_window_and_missing_source_match_account_reads() {
    let home = fixture("personal-validation");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for bad in [
        claude_meter("7d", serde_json::Value::Null, "failed", now),
        claude_meter("7d", 20.into(), "unknown", now),
        claude_meter("7d", 150.into(), "fresh", now),
    ] {
        let input = serde_json::json!([bad, claude_meter("5h", 20.into(), "fresh", now)]);
        claude_cache(&home, input.clone());
        let list = json(run(&home, &["accounts", "--provider", "claude", "--json"]));
        assert_eq!(list["accounts"][0]["usage_state"], "failed", "{input}");
        assert!(list["accounts"][0]["remaining_pct"].is_null());
        let usage = json(run(&home, &["usage", "--json"]));
        let windows: Vec<_> = usage["meters"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["provider"] == "claude")
            .collect();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0]["state"], "failed");
        assert_eq!(windows[1]["state"], "fresh");
    }
    std::fs::write(home.join(".swarm/claude-usage.json"), "invalid cache").unwrap();
    let list = json(run(&home, &["accounts", "--provider", "claude", "--json"]));
    assert_eq!(list["accounts"][0]["usage_state"], "failed");
}

#[test]
fn failed_refresh_retains_good_samples_and_their_age_as_stale() {
    let home = fixture("spare-retained-cache");
    let first = json(run(
        &home,
        &["usage", "--refresh", "--provider", "codex", "--json"],
    ));
    let before = first["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == "work")
        .unwrap();

    std::fs::write(
        home.join("limits.json"),
        r#"{"id":3,"error":{"message":"secret error"}}"#,
    )
    .unwrap();
    let failed = json(run(
        &home,
        &["usage", "--refresh", "--provider", "codex", "--json"],
    ));
    let stale = failed["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["account"] == "work")
        .unwrap();

    assert_eq!(stale["state"], "stale");
    assert_eq!(stale["used_pct"], before["used_pct"]);
    assert_eq!(stale["as_of_seconds"], before["as_of_seconds"]);
    assert!(!stale.to_string().contains("secret error"));

    let cached = json(run(&home, &["usage", "--json"]));
    assert!(
        cached["meters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["account"] == "work"
                && row["state"] == "stale"
                && row["used_pct"] == 30)
    );

    // A failed window beside the retained good one stays failed, so the account reads as failed.
    let path = home.join(".swarm/codex-usage.json");
    let mut cache: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();

    let work = cache["accounts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["home"].as_str().unwrap().ends_with("/.codex-work"))
        .unwrap();

    let mut failed = work["meters"][0].clone();
    failed["state"] = "failed".into();
    failed["used_pct"] = serde_json::Value::Null;
    failed["window"] = "secondary".into();
    work["meters"].as_array_mut().unwrap().push(failed);
    std::fs::write(&path, serde_json::to_vec(&cache).unwrap()).unwrap();

    let refreshed = json(run(
        &home,
        &["usage", "--refresh", "--provider", "codex", "--json"],
    ));
    let rows: Vec<_> = refreshed["meters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["account"] == "work")
        .collect();

    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["state"], "stale");
    assert_eq!(rows[1]["state"], "failed");
    let list = json(run(&home, &["accounts", "--provider", "codex", "--json"]));
    let work = list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "work")
        .unwrap();

    assert_eq!(work["usage_state"], "failed");
    assert!(work["remaining_pct"].is_null());
}

#[test]
fn refused_usage_cache_keeps_native_accounts_with_failed_usage() {
    let home = fixture("spare-refused-cache");
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .args(["accounts", "--provider", "codex", "--json"])
        .output()
        .unwrap();
    let list = json(output);
    assert_eq!(list["state"], "ready");
    let work = list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "work")
        .unwrap();
    assert_eq!(work["auth_state"], "signed_in");
    assert_eq!(work["usage_state"], "failed");
    assert!(work["remaining_pct"].is_null());
    assert!(!home.join(".swarm/codex-usage.json").exists());
}

#[test]
fn auto_pick_refreshes_a_missing_or_old_usage_cache_once_per_window() {
    let home = fixture("auto-refresh");
    let reads = |home: &Path| {
        std::fs::read_to_string(home.join("requests"))
            .unwrap_or_default()
            .matches("rateLimits/read")
            .count()
    };
    let pick = |home: &Path, args: &[&str]| {
        let mut all = vec!["accounts", "pick", "--provider", "codex"];
        all.extend(args);
        all.push("--json");
        json(run(home, &all))
    };
    let age = |home: &Path| {
        std::fs::File::options()
            .write(true)
            .open(home.join(".swarm/codex-usage.json"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(400))
            .unwrap();
    };
    assert_eq!(pick(&home, &[])["name"], "work");
    assert_eq!(reads(&home), 1, "a missing cache is refreshed");
    assert_eq!(pick(&home, &[])["name"], "work");
    assert_eq!(
        reads(&home),
        1,
        "a cache inside the window is used as it is"
    );
    age(&home);
    assert_eq!(pick(&home, &["--account", "auto"])["name"], "work");
    assert_eq!(
        reads(&home),
        2,
        "a cache older than the window is refreshed"
    );
    age(&home);
    assert_eq!(pick(&home, &["--account", "work"])["name"], "work");
    assert_eq!(reads(&home), 2, "a named pick does not rank by usage");
}

#[test]
fn agy_refresh_caches_quota_groups_and_retains_stale_readings_on_failure() {
    let home = fixture("agy-cache");
    std::fs::write(
        home.join("agy-usage.json"),
        r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.96,"reset_time":"2026-12-08T13:34:49Z"},{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.99,"reset_time":"2026-12-15T08:34:49Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#,
    )
    .unwrap();
    tool(
        &home,
        "agy",
        r#"echo "$*" >> "$HOME/agy-calls"
cat "$HOME/agy-usage.json""#,
    );
    // Installed AGY with no cache yet reports missing (not no_source).
    let before = json(run(&home, &["usage", "--json"]));
    let agy_missing = before["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["provider"] == "agy")
        .unwrap();
    assert_eq!(agy_missing["state"], "missing");
    assert_eq!(agy_missing["reason_code"], "no_cached_usage");
    assert_eq!(agy_missing["source"], "agy_cli");

    let refreshed = json(run(
        &home,
        &["usage", "--refresh", "--provider", "agy", "--json"],
    ));
    let rows: Vec<_> = refreshed["meters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["provider"] == "agy")
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["label"], "Gemini");
    assert_eq!(rows[0]["used_pct"], 4);
    assert_eq!(rows[0]["window_minutes"], 300);
    assert_eq!(rows[2]["label"], "Claude & GPT");
    assert!(rows[2]["reset_time_seconds"].is_null());

    // Cached read does not call agy again.
    let cached = json(run(&home, &["usage", "--json"]));
    assert!(
        cached["meters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["provider"] == "agy"
                && row["label"] == "Gemini"
                && row["used_pct"] == 4)
    );
    assert_eq!(
        std::fs::read_to_string(home.join("agy-calls"))
            .unwrap()
            .lines()
            .count(),
        1
    );

    // Failed refresh retains the previous readings as stale without leaking errors.
    std::fs::write(
        home.join("agy-usage.json"),
        r#"{"status":"ERROR","error":"secret"}"#,
    )
    .unwrap();
    let failed = json(run(
        &home,
        &["usage", "--refresh", "--provider", "agy", "--json"],
    ));
    assert!(!failed.to_string().contains("secret"));
    let stale: Vec<_> = failed["meters"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["provider"] == "agy")
        .collect();
    assert_eq!(stale.len(), 3);
    assert!(stale.iter().all(|row| row["state"] == "stale"));
    assert_eq!(stale[0]["used_pct"], 4);
}
