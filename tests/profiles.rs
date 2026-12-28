mod common;

use common::{
    Home,
    cli::{json, swarm_command, tool},
};
use std::path::{Path, PathBuf};
use std::process::Output;

const PROFILES: &str = r#"{
  "version": 1,
  "profiles": [
    {"name": "chat", "runners": [{"provider": "claude", "model": "opus", "effort": "high"}]},
    {"name": "code", "runners": [
      {"provider": "codex", "model": "gpt-sol", "effort": "high"},
      {"provider": "claude", "model": "opus", "effort": "medium"}
    ]}
  ]
}"#;

fn write_profiles(home: &Path, text: &str) {
    std::fs::write(profiles_file(home), text).unwrap();
}

/// A bin dir with an executable stand-in for each named CLI.
fn clis(home: &Path, names: &[&str]) -> PathBuf {
    for name in names {
        tool(home, name, "");
    }
    home.join("bin")
}

fn swarm(home: &Path, env: &[(&str, &Path)], args: &[&str]) -> Output {
    swarm_command(home, args)
        .env_remove("PATH")
        .envs(env.iter().copied())
        .output()
        .unwrap()
}

fn profiles_file(home: &Path) -> PathBuf {
    home.join(".swarm/profiles.json")
}

#[test]
fn profile_actions_dispatch_with_revisions_and_store_the_returned_revision() {
    let home = Home::marked("actions");
    let initial = json(swarm(&home, &[], &["roles", "--json"]));
    let mut revision = initial["revision"].as_str().unwrap().to_owned();
    for arguments in [
        vec!["new", "custom"],
        vec!["rename", "custom", "renamed"],
        vec!["copy", "renamed", "copied"],
        vec!["delete", "renamed"],
        vec!["set-min-usage", "41"],
        vec!["reset"],
    ] {
        let mut command = vec!["roles"];
        command.extend(arguments);
        command.extend(["--revision", revision.as_str()]);
        let saved = json(swarm(&home, &[], &command));
        let listing = json(swarm(&home, &[], &["roles", "--json"]));
        assert_eq!(saved["revision"], listing["revision"]);
        assert_ne!(saved["revision"], revision);
        revision = saved["revision"].as_str().unwrap().to_owned();
    }
    let reset = json(swarm(&home, &[], &["roles", "--json"]));
    assert_eq!(reset["profiles"], initial["profiles"]);
    assert_eq!(reset["min_usage_left_pct"], 41);
    let stale = swarm(
        &home,
        &[],
        &[
            "roles",
            "new",
            "stale",
            "--revision",
            initial["revision"].as_str().unwrap(),
        ],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("reload and try again"));
    for pct in ["-1", "101", "not-a-number"] {
        let refused = swarm(
            &home,
            &[],
            &["roles", "set-min-usage", pct, "--revision", &revision],
        );
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("0 to 100"));
    }
    let missing_revision = swarm(&home, &[], &["roles", "new", "unsaved"]);
    assert!(!missing_revision.status.success());
    assert_eq!(json(swarm(&home, &[], &["roles", "--json"])), reset);
}

/// A Mac that ran an older swarm has `~/.swarm` with its db and runs but no `profiles.json`.
#[test]
fn a_home_from_an_older_swarm_gets_its_profiles_and_keeps_its_data() {
    let home = Home::marked("older-home");
    assert!(swarm(&home, &[], &["init"]).status.success());
    let db = home.join(".swarm/swarm.db");
    let before = std::fs::read(&db).unwrap();

    let listing = json(swarm(&home, &[], &["roles", "--json"]));

    assert_eq!(listing["profiles"][0]["name"], "chat");
    assert!(!profiles_file(&home).exists());
    assert_eq!(std::fs::read(&db).unwrap(), before);
    assert!(home.join(".swarm/runs").is_dir());
}

#[test]
fn roles_get_keeps_the_keys_that_orchestrators_read() {
    let home = Home::marked("get");
    write_profiles(&home, PROFILES);
    let bin = clis(&home, &["claude", "codex"]);

    let resolved = json(swarm(
        &home,
        &[("PATH", &bin)],
        &["roles", "get", "code", "--provider", "claude"],
    ));

    assert_eq!(resolved["role"], "code");
    assert_eq!(resolved["runnerId"], "code#2");
    assert_eq!(resolved["provider"], "claude");
    assert_eq!(resolved["model"], "opus");
    assert_eq!(resolved["fallbackRunnerIds"], serde_json::json!(["code#1"]));
    assert!(resolved.get("substitutedFor").is_none());

    // A provider the profile has no runner of is refused, not swapped for another provider.
    let absent = swarm(
        &home,
        &[("PATH", &bin)],
        &["roles", "get", "code", "--provider", "agy"],
    );
    assert!(!absent.status.success());
    assert!(
        String::from_utf8_lossy(&absent.stderr).contains("no agy runner"),
        "{}",
        String::from_utf8_lossy(&absent.stderr)
    );
}

#[test]
fn a_runner_whose_cli_is_not_on_path_is_skipped_and_named() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::marked("skip");
    write_profiles(
        &home,
        r#"{"version":1,"profiles":[
          {"name":"chat","runners":[{"provider":"claude","model":"opus","effort":"high"}]},
          {"name":"review.gate","runners":[
            {"provider":"claude","model":"opus","effort":"xhigh"},
            {"provider":"codex","model":"gpt-sol","effort":"xhigh"}
          ]}
        ]}"#,
    );
    let bin = clis(&home, &["codex"]);
    // A claude file that cannot run is not an installed CLI.
    std::fs::write(bin.join("claude"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o644)).unwrap();

    let output = swarm(&home, &[("PATH", &bin)], &["roles", "get", "review.gate"]);

    let resolved = json(&output);
    assert_eq!(resolved["runnerId"], "review.gate#2");
    assert_eq!(resolved["substitutedFor"], "review.gate#1");
    assert_eq!(resolved["skipped"][0]["code"], "cli_missing");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(
            "swarm: review.gate: skipped claude/opus/xhigh: claude CLI not found on PATH"
        )
    );

    let none = swarm(
        &home,
        &[("PATH", &home.join("empty"))],
        &["roles", "get", "review.gate"],
    );
    assert!(!none.status.success());
    let stderr = String::from_utf8_lossy(&none.stderr);
    assert!(
        stderr.contains("swarm: review.gate: no runner can run"),
        "{stderr}"
    );
    assert!(stderr.contains("codex/gpt-sol/xhigh"), "{stderr}");
}

#[test]
fn roles_get_skips_exhausted_agy_gemini_without_blocking_claude() {
    let home = Home::marked("agy-quota");
    write_profiles(
        &home,
        r#"{"version":1,"profiles":[
          {"name":"chat","runners":[
            {"provider":"agy","model":"gemini-3-pro","effort":"high"},
            {"provider":"agy","model":"claude-sonnet-4-5","effort":"high"}
          ]}
        ]}"#,
    );

    let bin = clis(&home, &["agy"]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // Orca's AGY reading (`orca account list --json`); Orca has no socket here, so a refresh fails.
    let buckets: Vec<_> = [
        ("Gemini Models", "gemini-5h", 300, 25),
        ("Gemini Models", "gemini-weekly", 10080, 100),
        ("Claude and GPT models", "3p-5h", 300, 0),
    ]
    .into_iter()
    .map(|(group, window, minutes, used)| {
        serde_json::json!({
            "id": window, "group": group, "windowMinutes": minutes, "usedPercent": used,
            "resetsAt": if window == "gemini-5h" { Some((now - 1) * 1000) } else { None },
        })
    })
    .collect();

    let reply = serde_json::json!({"ok": true, "result": {"rateLimits": {"antigravityAccounts": [
        {"accountId": "a1", "email": "gil@example.com", "active": true,
         "rateLimits": {"status": "ok", "updatedAt": now * 1000, "buckets": buckets}}]}}});
    // `printf` is the shell's own: this PATH holds only the stand-in CLIs.
    tool(&home, "orca", &format!("printf '%s\\n' '{reply}'"));

    let output = swarm(&home, &[("PATH", &bin)], &["roles", "get", "chat"]);

    // A failed refresh of the expired 5h window must not invalidate the weekly limit.
    let again = swarm(&home, &[("PATH", &bin)], &["roles", "get", "chat"]);
    assert_eq!(json(&again)["runnerId"], "chat#2");

    let resolved = json(&output);
    assert_eq!(resolved["runnerId"], "chat#2");
    assert_eq!(resolved["provider"], "agy");
    assert_eq!(resolved["model"], "claude-sonnet-4-5");
    assert_eq!(resolved["substitutedFor"], "chat#1");
    assert_eq!(resolved["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(resolved["skipped"][0]["code"], "low_usage");
    assert!(!resolved["skipped"][0]["text"].as_str().unwrap().is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("skipped agy/gemini-3-pro/high"));
}

#[test]
fn save_writes_through_a_link_keeps_a_backup_and_refuses_a_stale_revision() {
    let home = Home::marked("save");
    // The previous importer added this metadata to an otherwise valid profiles file.
    let with_history = PROFILES.replacen(
        "\"version\": 1,",
        r#""version": 1, "imported": {"from": "/old/roles.json", "unmapped": []},"#,
        1,
    );
    write_profiles(&home, &with_history);
    // The owner links profiles.json into dotfiles (ADR 0031).
    let real = home.join("dotfiles-profiles.json");
    std::fs::rename(profiles_file(&home), &real).unwrap();
    std::os::unix::fs::symlink(&real, profiles_file(&home)).unwrap();
    let before = json(swarm(&home, &[], &["roles", "--json"]));
    let revision = before["revision"].as_str().unwrap();
    let edited = r#"{"name": "code", "runners": [
        {"provider": "claude", "model": "opus", "effort": "high", "permission": "auto"},
        {"provider": "codex", "model": "gpt-sol", "effort": "high"}]}"#;

    let saved = json(swarm(
        &home,
        &[],
        &["roles", "save", "--revision", revision, edited],
    ));

    assert_ne!(saved["revision"], revision);
    assert!(
        std::fs::symlink_metadata(profiles_file(&home))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&real).unwrap()).unwrap();
    assert_eq!(on_disk["profiles"][1]["runners"][0]["provider"], "claude");
    assert!(on_disk.get("imported").is_none());
    let backups = std::fs::read_dir(home.join(".swarm"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".bak")
        })
        .count();
    assert_eq!(backups, 1);

    let stale = swarm(
        &home,
        &[],
        &["roles", "save", "--revision", revision, edited],
    );
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("profiles changed on disk"));

    let current = saved["revision"].as_str().unwrap();
    let bad = r#"{"name": "code", "runners": [{"provider": "claude", "model": "--x", "effort": "high"}]}"#;
    let refused = swarm(&home, &[], &["roles", "save", "--revision", current, bad]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("invalid model '--x'"));
}

#[test]
fn with_no_file_the_built_in_profiles_show_and_nothing_is_written() {
    let home = Home::marked("default");

    let listing = json(swarm(&home, &[], &["roles", "--json"]));

    assert_eq!(listing["profiles"][0]["name"], "chat");
    assert!(listing.get("imported").is_none());
    assert!(!profiles_file(&home).exists());

    let profiles = listing["profiles"].as_array().unwrap();
    for profile in profiles {
        for runner in profile["runners"].as_array().unwrap() {
            assert_ne!(runner["provider"], "agy", "{}", profile["name"]);
            assert_ne!(runner["model"], "gpt-6-luna", "{}", profile["name"]);
            assert!(
                !runner["model"].as_str().unwrap().contains("gemini"),
                "{runner}"
            );
        }
    }

    let bin = clis(&home, &["codex", "claude", "agy"]);
    for (role, model, effort) in [
        ("search.web", "gpt-6.1-terra", "medium"),
        ("code.small", "gpt-6.2-sol", "high"),
        ("council.gemini", "gpt-6.1-sol", "high"),
    ] {
        let profile = profiles.iter().find(|p| p["name"] == role).unwrap();
        assert_eq!(profile["runners"][0]["provider"], "codex", "{role}");
        assert_eq!(profile["runners"][0]["model"], model, "{role}");
        assert_eq!(profile["runners"][0]["effort"], effort, "{role}");
        assert_eq!(profile["runners"][0]["sandbox"], "workspace-write");
        assert_eq!(profile["runners"][0]["approval"], "never");

        for _ in 0..2 {
            let selected = json(swarm(&home, &[("PATH", &bin)], &["roles", "get", role]));
            assert_eq!(selected["provider"], "codex", "{role}");
            assert_eq!(selected["model"], model, "{role}");
            assert_eq!(selected["effort"], effort, "{role}");
        }
    }

    // The first save writes the defaults plus the change.
    let revision = listing["revision"].as_str().unwrap();
    let chat = r#"{"name": "chat", "runners": [{"provider": "codex", "model": "gpt-6.1-sol", "effort": "xhigh"}]}"#;
    json(swarm(
        &home,
        &[],
        &["roles", "save", "--revision", revision, chat],
    ));
    let on_disk: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(profiles_file(&home)).unwrap()).unwrap();
    assert_eq!(on_disk["profiles"][0]["runners"][0]["effort"], "xhigh");
    assert_eq!(
        on_disk["profiles"].as_array().unwrap().len(),
        listing["profiles"].as_array().unwrap().len()
    );
}

#[test]
fn a_broken_link_is_an_error_not_the_default() {
    let home = Home::marked("dangling");
    std::os::unix::fs::symlink(home.join("gone.json"), profiles_file(&home)).unwrap();

    let output = swarm(&home, &[], &["roles", "--json"]);

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot read"));
}
