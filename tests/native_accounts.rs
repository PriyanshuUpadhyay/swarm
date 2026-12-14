mod common;

use common::{
    Home,
    cli::{json, swarm_command, tool},
};
use std::path::Path;
use std::process::Command;

fn fixture(role: &str) -> Home {
    let home = Home::new(role);
    // No test reads the owner's real keychain; a test that needs logins writes its own.
    tool(&home, "security", "exit 44");
    home
}

fn accounts(home: &Path, provider: &str, extra: &[(&str, &Path)]) -> serde_json::Value {
    let output = swarm_command(home, &["accounts", "--provider", provider, "--json"])
        .envs(extra.iter().copied())
        .output()
        .unwrap();
    json(output)
}

#[test]
fn native_claude_discovery_keeps_default_and_deduplicates_active_home() {
    let home = fixture("work");
    let work = home.join(".claude/.profiles/work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(home.join(".claude/.profiles/personal")).unwrap();
    std::os::unix::fs::symlink(&work, home.join(".claude/.profiles/spare")).unwrap();
    tool(
        &home,
        "claude",
        r#"test "$*" = 'auth status' || exit 9
case "$CLAUDE_CONFIG_DIR" in
  */personal) echo '{"loggedIn":false}'; exit 1 ;;
  *) echo '{"loggedIn":true,"email":"owner@example.test"}' ;;
esac"#,
    );
    let list = accounts(
        &home,
        "claude",
        &[
            (
                "CLAUDE_CONFIG_DIR",
                &home.join(".claude/.profiles/personal"),
            ),
            (
                "CLAUDE_SECURESTORAGE_CONFIG_DIR",
                &home.join(".claude-work"),
            ),
        ],
    );
    assert_eq!(list["source"], "swarm");
    assert_eq!(list["state"], "ready");
    assert_eq!(list["auto"], "work");
    let rows = list["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["name"], "default");
    assert_eq!(rows[0]["env"], serde_json::json!({}));
    assert_eq!(rows[1]["auth_state"], "signed_out");
    assert_eq!(rows[2]["name"], "work");
    assert_eq!(rows[2]["env"]["AGENT_PROFILE_LABEL"], "work");
    assert!(rows[2]["env"].get("CLAUDE_CONFIG_DIR").is_none());
    assert_eq!(
        rows[2]["env"]["CLAUDE_SECURESTORAGE_CONFIG_DIR"],
        home.join(".claude-work").to_string_lossy().as_ref()
    );
    assert_eq!(rows[2]["usage_state"], "missing");
    assert_eq!(rows[2]["remaining_pct"], serde_json::Value::Null);
}

#[test]
fn an_unavailable_auth_read_is_not_signed_out() {
    let home = fixture("personal");
    tool(
        &home,
        "claude",
        "echo 'secret must not reach the result' >&2; exit 1",
    );
    let list = accounts(&home, "claude", &[]);
    assert_eq!(list["state"], "ready");
    assert_eq!(list["accounts"][0]["auth_state"], "unavailable");
    assert_eq!(list["auto"], serde_json::Value::Null);
    assert!(!list.to_string().contains("secret"));
}

/// Writes a ChatGPT login to `home/dir/auth.json` with an unsigned ID token of `payload`.
fn write_codex_login(home: &Path, dir: &str, payload: &str) {
    std::fs::create_dir_all(home.join(dir)).unwrap();
    let auth = serde_json::json!({"auth_mode":"chatgpt","tokens":{
        "id_token":format!("e30.{payload}.sig"),"account_id":"w1"}});
    std::fs::write(home.join(dir).join("auth.json"), auth.to_string()).unwrap();
}

#[test]
fn a_codex_sign_in_is_read_from_auth_json_without_starting_codex() {
    let home = fixture("codex-file");
    // The ID token's payload is URL-safe base64 of {"email":"file@example.test","sub":"x>?~"}.
    let payload = "eyJlbWFpbCI6ICJmaWxlQGV4YW1wbGUudGVzdCIsICJzdWIiOiAieD4_fiJ9";
    write_codex_login(&home, ".codex", payload);
    tool(&home, "codex", "exit 1");
    let list = accounts(&home, "codex", &[]);
    assert_eq!(list["accounts"][0]["auth_state"], "signed_in");
    assert_eq!(list["accounts"][0]["email"], "file@example.test");
}

#[test]
fn a_merged_login_keeps_the_free_plan_of_its_dropped_home() {
    // URL-safe base64 of {"email":"a@example.com","https://api.openai.com/auth":{...}} with
    // `{"chatgpt_plan_type":"free"}`, `{"chatgpt_plan_type":"pro"}`, and `{}` as the auth claim.
    let free = "eyJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJmcmVlIn19";
    let pro = "eyJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJwcm8ifX0";
    let none = "eyJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnt9fQ";

    // The default home merges into the named `work` home of the same login.
    for (tag, default_payload, work_payload, plan) in [
        ("free-none", free, none, "free"),
        ("free-pro", free, pro, "free"),
        ("pro-none", pro, none, "pro"),
    ] {
        let home = fixture(&format!("codex-plan-merge-{tag}"));
        write_codex_login(&home, ".codex", default_payload);
        write_codex_login(&home, ".codex-work", work_payload);
        tool(&home, "codex", "exit 1");

        let list = accounts(&home, "codex", &[]);
        let rows = list["accounts"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{tag}: {list}");
        assert_eq!(rows[0]["name"], "work", "{tag}");
        assert_eq!(rows[0]["plan"], plan, "{tag}");

        // The merged default home is still the CLI's own login, so `auto` refuses a free one.
        let pick = swarm_command(
            &home,
            &["accounts", "pick", "--provider", "codex", "--json"],
        )
        .output()
        .unwrap();
        let stderr = String::from_utf8_lossy(&pick.stderr);
        let refused = stderr.contains("own login: account default is on the free Codex plan");
        assert_eq!(refused, plan == "free", "{tag}: {stderr}");

        // Naming `work` points the re-login at the home whose token holds the free claim.
        if plan == "free" {
            let named = swarm_command(
                &home,
                &[
                    "accounts",
                    "pick",
                    "--provider",
                    "codex",
                    "--account",
                    "work",
                    "--json",
                ],
            )
            .output()
            .unwrap();
            let stderr = String::from_utf8_lossy(&named.stderr);
            let hint = format!("CODEX_HOME='{}' codex login", home.join(".codex").display());
            assert!(stderr.contains(&hint), "{tag}: {stderr}");
        }
    }
}

#[test]
fn agy_has_the_contract_no_source_shape() {
    let home = fixture("spare");
    let mut list = accounts(&home, "agy", &[]);
    list["revision"] = "opaque".into();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/accounts/spare-no-source.json")).unwrap();
    assert_eq!(list, expected);
}

#[test]
fn codex_identity_uses_the_protocol_and_active_named_home_without_yelo() {
    let home = fixture("codex-work");
    let work = home.join(".codex-work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(home.join(".codex-personal")).unwrap();
    tool(
        &home,
        "codex",
        include_str!("fixtures/accounts/work-app-server.sh"),
    );
    let list = accounts(&home, "codex", &[("CODEX_HOME", &work)]);
    assert_eq!(list["state"], "ready");
    assert_eq!(list["auto"], "work");
    assert_eq!(list["accounts"][0]["name"], "default");
    assert_eq!(list["accounts"][1]["auth_state"], "signed_out");
    assert_eq!(list["accounts"][2]["email"], "owner@example.test");
    let unchanged = accounts(&home, "codex", &[]);
    assert_eq!(unchanged["auto"], "default");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    use sha2::{Digest, Sha256};
    let identity = format!("{:x}", Sha256::digest("owner@example.test"));
    let cache = serde_json::json!({"accounts":[{"home":work,"identity":identity,"meters":[
        {"provider":"codex","account":"work","label":"work","used_pct":10,"state":"fresh","as_of_seconds":now},
        {"provider":"codex","account":"work","label":"work","used_pct":30,"state":"fresh","as_of_seconds":now}
    ]}]});
    std::fs::write(home.join(".swarm/codex-usage.json"), cache.to_string()).unwrap();
    let cached = accounts(&home, "codex", &[]);
    assert_eq!(cached["auto"], "work");
    assert_eq!(cached["accounts"][2]["remaining_pct"], 70);
    std::os::unix::fs::symlink(&work, home.join(".codex")).unwrap();
    let deduplicated = accounts(&home, "codex", &[("CODEX_HOME", &work)]);
    assert_eq!(deduplicated["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(deduplicated["accounts"][0]["name"], "default");
    assert_eq!(deduplicated["auto"], "default");
}

#[test]
fn cached_windows_choose_least_left_and_match_the_shared_account_fixture() {
    use swarm::profiles::{Account, AuthState, apply_usage, empty_accounts, pick_auto};
    let mut list = empty_accounts(swarm::providers::Provider::Codex);
    list.state = "ready".into();
    list.source = Some("swarm".into());
    list.revision = "opaque".into();
    list.accounts.push(Account {
        name: "work".into(),
        email: Some("owner@example.test".into()),
        home: "/tmp/demo/.codex-work".into(),
        env: std::collections::BTreeMap::from([(
            "CODEX_HOME".into(),
            "/tmp/demo/.codex-work".into(),
        )]),
        auth_state: AuthState::SignedIn,
        remaining_pct: None,
        usage_state: "missing".into(),
        usage_source: Some("codex_app_server".into()),
        summary: None,
        invalid_home: false,
        fable_spent: false,
        renewable: false,
        login: None,
        plan: None,
    });
    let mut meters: Vec<swarm::profiles::UsageMeter> = serde_json::from_value(serde_json::json!([
        {"provider":"codex","account":"work","label":"work","used_pct":10,"state":"fresh","as_of_seconds":700},
        {"provider":"codex","account":"work","label":"work","used_pct":30,"state":"fresh","as_of_seconds":700}
    ])).unwrap();
    apply_usage(&mut list, &meters);
    list.auto = pick_auto(&list.accounts, None, None, 5).unwrap();
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/accounts/work-list.json")).unwrap();
    assert_eq!(serde_json::to_value(&list).unwrap(), expected);
    for meter in &mut meters {
        meter.state = "stale".into();
    }
    apply_usage(&mut list, &meters);
    assert_eq!(list.accounts[0].usage_state, "stale");
    // A stale reading with room left is still the best guess.
    assert_eq!(
        pick_auto(&list.accounts, None, None, 5).unwrap().as_deref(),
        Some("work")
    );
    assert_eq!(
        pick_auto(&list.accounts, Some("/tmp/demo/.codex-work"), None, 5)
            .unwrap()
            .as_deref(),
        Some("work")
    );
    meters[0].state = "failed".into();
    meters[0].used_pct = None;
    apply_usage(&mut list, &meters);
    assert_eq!(list.accounts[0].usage_state, "failed");
    assert_eq!(list.accounts[0].remaining_pct, None);
}

#[test]
fn an_unavailable_row_keeps_other_native_accounts_visible() {
    let home = fixture("spare-partial-auth");
    std::fs::create_dir_all(home.join(".claude/.profiles/work")).unwrap();
    tool(
        &home,
        "claude",
        r#"test "$*" = 'auth status' || exit 9
case "$CLAUDE_CONFIG_DIR" in
  */work) echo '{"loggedIn":true}' ;;
  *) echo '{"loggedIn":false}'; exit 2 ;;
esac"#,
    );
    let list = accounts(&home, "claude", &[]);
    assert_eq!(list["state"], "ready");
    assert_eq!(list["accounts"][0]["auth_state"], "unavailable");
    assert_eq!(list["accounts"][1]["auth_state"], "signed_in");
    std::fs::remove_file(home.join("bin/claude")).unwrap();
    let unavailable = accounts(&home, "claude", &[]);
    assert_eq!(unavailable["state"], "unavailable");
}

#[test]
fn missing_cli_has_a_typed_native_read_error() {
    use swarm::profiles::native::{NativeReadError, read_json};
    let error = read_json(
        "/missing/provider-work",
        &["auth", "status"],
        &std::collections::BTreeMap::new(),
        swarm::profiles::native::deadline(2),
    )
    .unwrap_err();
    assert!(matches!(error, NativeReadError::CliUnavailable));
    assert_eq!(error.to_string(), "provider CLI is unavailable");
}

#[test]
fn invalid_discovered_homes_stay_visible_and_external_current_keeps_its_name() {
    let home = fixture("spare-reserved-discovery");
    for name in ["current", "auto", "default"] {
        std::fs::create_dir_all(home.join(format!(".codex-{name}"))).unwrap();
    }
    let external = home.join("external-work");
    std::fs::create_dir(&external).unwrap();
    tool(
        &home,
        "codex",
        include_str!("fixtures/accounts/work-app-server.sh"),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &home)
        .env("CODEX_HOME", &external)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .args(["accounts", "--provider", "codex", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = list["accounts"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    let current = rows.iter().find(|row| row["name"] == "current").unwrap();
    assert_eq!(current["home"], external.to_string_lossy().as_ref());
    let warnings = String::from_utf8_lossy(&output.stderr);
    for name in ["current", "auto", "default"] {
        let folder = home.join(format!(".codex-{name}"));
        let row = rows
            .iter()
            .find(|row| row["home"] == folder.to_string_lossy().as_ref())
            .unwrap();
        assert_eq!(row["auth_state"], "unavailable");
        assert!(row["summary"].as_str().unwrap().contains("reserved"));
        assert_eq!(warnings.matches(folder.to_str().unwrap()).count(), 1);
    }
}

#[test]
fn an_upper_case_claude_home_stays_visible_with_one_named_rule_warning() {
    let home = fixture("personal-invalid-name");
    let folder = home.join(".claude/.profiles/Personal");
    std::fs::create_dir_all(&folder).unwrap();
    tool(
        &home,
        "claude",
        "printf '%s\\n' \"$CLAUDE_CONFIG_DIR\" >> \"$HOME/identity-homes\"; echo '{\"loggedIn\":true}'",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &home)
        .env("CLAUDE_CONFIG_DIR", &folder)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .args(["accounts", "--provider", "claude", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let rows = list["accounts"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|row| row["home"] == folder.to_string_lossy().as_ref())
        .expect("the invalid folder must remain visible");
    assert_eq!(row["name"], "Personal");
    assert_eq!(row["auth_state"], "unavailable");
    assert_eq!(row["remaining_pct"], serde_json::Value::Null);
    assert_ne!(list["auto"], row["name"]);
    let reason = row["summary"].as_str().unwrap();
    assert!(reason.contains(folder.to_str().unwrap()), "{reason}");
    assert!(reason.contains("lowercase ASCII"), "{reason}");
    let warnings = String::from_utf8_lossy(&output.stderr);
    assert_eq!(warnings.matches(folder.to_str().unwrap()).count(), 1);
    assert!(
        !std::fs::read_to_string(home.join("identity-homes"))
            .unwrap()
            .contains("Personal")
    );
}

#[test]
fn empty_codex_home_name_uses_the_folder_path_and_rule_reason() {
    let home = fixture("spare-empty-name");
    let folder = home.join(".codex-");
    std::fs::create_dir(&folder).unwrap();
    tool(
        &home,
        "codex",
        include_str!("fixtures/accounts/work-app-server.sh"),
    );
    let list = accounts(&home, "codex", &[]);
    let row = list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["home"] == folder.to_string_lossy().as_ref())
        .unwrap();
    assert_eq!(row["name"], folder.to_string_lossy().as_ref());
    assert_eq!(row["usage_state"], "no_source");
    let reason = row["summary"].as_str().unwrap();
    assert!(reason.contains(folder.to_str().unwrap()), "{reason}");
    assert!(reason.contains("invalid account name"), "{reason}");
}

#[test]
fn invalid_codex_homes_are_not_read_during_usage_refresh() {
    let home = fixture("spare-invalid-refresh");
    let folder = home.join(".codex-Personal");
    std::fs::create_dir_all(&folder).unwrap();
    tool(
        &home,
        "codex",
        &format!(
            "printf '%s\\n' \"$CODEX_HOME\" >> \"$HOME/identity-homes\"\n{}",
            include_str!("fixtures/accounts/work-app-server.sh")
                .replace("\"type\":\"chatgpt\"", "\"type\":\"apiKey\"")
        ),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_swarm"))
        .env_clear()
        .env("HOME", &home)
        .env("SWARM_HOME", &home)
        .env("CODEX_HOME", &folder)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .args(["usage", "--refresh", "--provider", "codex", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let usage: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let meter = usage["meters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|meter| meter["account"] == "Personal")
        .unwrap();
    assert_eq!(meter["state"], "no_source");
    assert!(
        meter["reason"]
            .as_str()
            .unwrap()
            .contains(folder.to_str().unwrap())
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr)
            .matches(folder.to_str().unwrap())
            .count(),
        1
    );
    assert!(
        !std::fs::read_to_string(home.join("identity-homes"))
            .unwrap()
            .contains("Personal")
    );
}

#[path = "native_accounts/logins.rs"]
mod logins;
