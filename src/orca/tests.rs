use super::*;

const WORKTREES: &str = include_str!("../../tests/fixtures/orca/worktree-ps.json");

fn snapshot() -> Snapshot {
    Snapshot::from_value(serde_json::from_str(ACCOUNTS_FIXTURE).unwrap())
}

fn list(provider: Provider) -> Vec<OrcaAccount> {
    accounts_in(
        &snapshot(),
        provider,
        Path::new("/orca"),
        Path::new("/home/me"),
    )
}

fn names(accounts: &[OrcaAccount]) -> Vec<&str> {
    accounts
        .iter()
        .map(|account| account.name.as_str())
        .collect()
}

#[test]
fn claude_accounts_take_their_names_from_emails_and_a_clash_gets_the_id() {
    let claude = list(Provider::Claude);
    assert_eq!(
        names(&claude),
        [
            "system",
            "ana.example.com",
            "bo.example.com",
            "ana.example.com-c3cc"
        ]
    );
    assert_eq!(
        claude[1].home,
        PathBuf::from("/orca/claude-profiles/c1aaaaaa-0000-4000-8000-000000000001/home")
    );
    assert_eq!(claude[1].email.as_deref(), Some("Ana@Example.com"));
    // The system login is the CLI's own home; Orca's active account is not it.
    assert_eq!(claude[0].home, PathBuf::from("/home/me/.claude"));
    assert!(claude[0].system);
    let active: Vec<_> = claude.iter().filter(|account| account.active).collect();
    assert_eq!(
        names(&active.into_iter().cloned().collect::<Vec<_>>()),
        ["bo.example.com"]
    );
}

#[test]
fn codex_homes_sit_in_orca_data_and_the_system_login_needs_auth() {
    let codex = list(Provider::Codex);
    assert_eq!(
        names(&codex),
        ["system", "cara.example.com", "devwork.example.com"]
    );
    assert_eq!(codex[0].home, PathBuf::from("/home/me/.codex"));
    assert_eq!(
        codex[1].home,
        PathBuf::from("/orca/codex-accounts/x1aaaaaa-0000-4000-8000-000000000001/home")
    );
    assert_eq!(
        codex
            .iter()
            .map(|account| account.active)
            .collect::<Vec<_>>(),
        [false, true, false]
    );

    let mut value: Value = serde_json::from_str(ACCOUNTS_FIXTURE).unwrap();
    value["result"]["codex"]["systemDefault"]["hasAuth"] = json!(false);
    value["result"]["codex"]["activeAccountId"] = Value::Null;
    value["result"]["codex"]["accounts"][1]["id"] = json!("../escape");
    let codex = accounts_in(
        &Snapshot::from_value(value),
        Provider::Codex,
        Path::new("/orca"),
        Path::new("/home/me"),
    );
    // No system login, an id that is not one folder name is left out, and nothing is active.
    assert_eq!(names(&codex), ["cara.example.com"]);
    assert!(!codex[0].active);
}

#[test]
fn the_system_account_is_active_when_orca_names_no_account() {
    let mut value: Value = serde_json::from_str(ACCOUNTS_FIXTURE).unwrap();
    value["result"]["claude"]["activeAccountId"] = Value::Null;
    let claude = accounts_in(
        &Snapshot::from_value(value.clone()),
        Provider::Claude,
        Path::new("/orca"),
        Path::new("/home/me"),
    );
    assert_eq!(
        claude
            .iter()
            .map(|account| account.active)
            .collect::<Vec<_>>(),
        [true, false, false, false]
    );
    // A signed-out system home (no email) is not listed; its default path is the CLI's own home.
    value["result"]["claude"]["systemDefaultEmail"] = Value::Null;
    let claude = accounts_in(
        &Snapshot::from_value(value),
        Provider::Claude,
        Path::new("/orca"),
        Path::new("/home/me"),
    );
    assert!(claude.iter().all(|account| !account.system));
}

#[test]
fn a_name_is_always_valid_and_unused() {
    let mut taken = BTreeSet::from([SYSTEM.to_string()]);
    let long = format!("{}@example.com", "a".repeat(80));
    let cases = [
        (Some("Zed@Example.com"), "1111", "zed.example.com"),
        (Some("zed@example.com"), "2222aaaa", "zed.example.com-2222"),
        (
            Some("zed@example.com"),
            "2222bbbb",
            "zed.example.com-2222bbbb",
        ),
        (Some("@@@"), "abcd", ".."),
        (None, "ef01", "orca-ef01"),
        (Some("system"), "9999", "system-9999"),
        (Some(long.as_str()), "1234", "a"),
    ];
    for (email, id, expected) in cases {
        let name = account_name(email, id, &mut taken);
        assert!(crate::config::valid_account_name(&name), "{name}");
        if expected == ".." {
            assert_eq!(name, "orca-abcd");
        } else if expected == "a" {
            assert_eq!(name.len(), crate::config::MAX_ACCOUNT_NAME_LENGTH);
        } else {
            assert_eq!(name, expected);
        }
    }
    assert_eq!(taken.len(), 8);
}

#[test]
fn agy_meters_come_per_account_and_bucket_with_fresh_stale_and_failed() {
    let now = 1_797_844_700;
    let meters = agy_meters(&snapshot(), now);
    let row = |meter: &UsageMeter| {
        (
            meter.account.clone().unwrap(),
            meter.label.clone(),
            meter.window.clone(),
            meter.window_minutes,
            meter.used_pct,
            meter.reset_time_seconds,
            meter.state.clone(),
            meter.active,
        )
    };
    let gil = |label: &str, window: &str, minutes, used, reset| {
        (
            format!(
                "gil.example.com-{}",
                if label == "Gemini" {
                    "gemini"
                } else {
                    "claude-gpt"
                }
            ),
            label.to_string(),
            Some(window.to_string()),
            Some(minutes),
            Some(used),
            reset,
            "fresh".to_string(),
            true,
        )
    };
    assert_eq!(
        meters.iter().take(4).map(row).collect::<Vec<_>>(),
        [
            gil("Gemini", "gemini-weekly", 10080, 3, Some(1_798_434_397)),
            gil("Gemini", "gemini-5h", 300, 11, Some(1_797_847_597)),
            gil("Claude & GPT", "3p-weekly", 10080, 0, None),
            gil("Claude & GPT", "3p-5h", 300, 0, None),
        ]
    );
    // Orca read this account long ago, so its reading is old.
    assert_eq!(
        (
            meters[4].account.as_deref(),
            meters[4].state.as_str(),
            meters[4].active
        ),
        (Some("hal.example.com-gemini"), "stale", false)
    );
    // Orca's own read failed: one failed meter with Orca's error, no number.
    let ivy = &meters[5];
    assert_eq!(
        (
            ivy.state.as_str(),
            ivy.reason_code,
            ivy.reason.as_deref(),
            ivy.used_pct
        ),
        (
            "failed",
            Some(ReasonCode::OrcaRateLimitError),
            Some("token expired"),
            None
        )
    );
    assert_eq!(meters.len(), 6);
    assert!(
        meters
            .iter()
            .all(|meter| meter.source.as_deref() == Some(RATE_LIMIT_SOURCE))
    );
}

#[test]
fn a_bad_agy_bucket_fails_alone() {
    let mut value: Value = serde_json::from_str(ACCOUNTS_FIXTURE).unwrap();
    let buckets =
        &mut value["result"]["rateLimits"]["antigravityAccounts"][0]["rateLimits"]["buckets"];
    buckets[0]["usedPercent"] = json!(140);
    buckets[1]["resetsAt"] = json!("soon");
    let meters = agy_meters(&Snapshot::from_value(value), 1_797_844_700);
    assert_eq!(
        meters
            .iter()
            .take(4)
            .map(|meter| meter.state.as_str())
            .collect::<Vec<_>>(),
        ["failed", "failed", "fresh", "fresh"]
    );
    assert_eq!(meters[0].reason_code, Some(ReasonCode::ReadFailed));
}

#[test]
fn an_agy_error_with_buckets_keeps_their_numbers_stale() {
    let mut value: Value = serde_json::from_str(ACCOUNTS_FIXTURE).unwrap();
    let limits = &mut value["result"]["rateLimits"]["antigravityAccounts"][0]["rateLimits"];
    limits["status"] = json!("error");
    limits["error"] = json!("refresh failed");
    let meters = agy_meters(&Snapshot::from_value(value), 1_797_844_700);
    let first = &meters[0];
    assert_eq!(
        (
            first.state.as_str(),
            first.used_pct.is_some(),
            first.reason_code,
            first.reason.as_deref()
        ),
        (
            "stale",
            true,
            Some(ReasonCode::OrcaRateLimitError),
            Some("refresh failed")
        )
    );
}

#[test]
fn orca_not_running_fails_clean() {
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    let error = read_json(
        Path::new("/nonexistent/orca"),
        &["account", "list", "--json"],
        deadline,
    )
    .unwrap_err();
    assert!(error.contains("Orca did not answer"), "{error}");
    assert_eq!(working_snapshot(&Value::Null)["agents"], json!([]));
    assert_eq!(working_snapshot(&Value::Null)["working"], json!({}));
}

#[test]
fn working_keeps_working_and_needs_you_agents_of_every_kind() {
    let snapshot = working_snapshot(&serde_json::from_str(WORKTREES).unwrap());
    assert_eq!(snapshot["schema"], "swarm.working.v2");
    assert_eq!(
        snapshot["working"],
        json!({"claude": 1, "cursor": 1, "pi": 1})
    );
    assert_eq!(snapshot["blocked"], json!({"agy": 1, "codex": 1}));
    let agents: Vec<_> = snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| {
            format!(
                "{}/{}/{}/{}",
                agent["state"].as_str().unwrap(),
                agent["session"].as_str().unwrap(),
                agent["provider"].as_str().unwrap(),
                agent["id"].as_str().unwrap()
            )
        })
        .collect();
    // Blocked first, then by worktree and id; a missing session id falls back to the pane.
    assert_eq!(
        agents,
        [
            "blocked/wt-one/agy/p3",
            "blocked/wt-one/codex/s-codex-blocked",
            "working/wt-one/claude/s-claude-work",
            "working/wt-two/cursor/s-cursor",
            "working/wt-two/pi/s-pi-work",
        ]
    );
}

#[test]
fn a_failed_read_keeps_the_list_for_a_minute_and_a_failure_is_reused_for_ten_seconds() {
    let list = || Ok(Snapshot(json!({"result": 1})));
    let failed = || Err("no answer".to_string());
    let start = Instant::now();
    let at = |seconds: u64| start + std::time::Duration::from_secs(seconds);

    let mut last = None;
    assert!(answer_at(&mut last, at(0), list).is_ok());
    assert!(answer_at(&mut last, at(30), failed).is_ok());
    assert!(answer_at(&mut last, at(70), failed).is_err());
    assert!(answer_at(&mut last, at(75), list).is_err());
    assert!(answer_at(&mut last, at(90), list).is_ok());
}
