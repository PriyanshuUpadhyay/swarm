use super::*;

fn account(name: &str, state: AuthState, usage: &str, remaining: Option<i64>) -> Account {
    Account {
        name: name.into(),
        email: None,
        home: format!("/profiles/{name}"),
        env: BTreeMap::new(),
        auth_state: state,
        usage_state: usage.into(),
        usage_source: None,
        remaining_pct: remaining,
        summary: None,
        invalid_home: false,
        fable_spent: false,
        renewable: false,
        login: None,
        plan: None,
        active: false,
    }
}

#[test]
fn auto_uses_fresh_most_left_then_stale_and_keeps_current_without_quota() {
    let mut rows = vec![
        account("work", AuthState::SignedIn, "fresh", Some(70)),
        account("personal", AuthState::SignedIn, "fresh", Some(25)),
        account("spare", AuthState::SignedOut, "fresh", Some(100)),
    ];
    assert_eq!(
        pick_auto(&rows, Some("/profiles/personal"), None, 5)
            .unwrap()
            .as_deref(),
        Some("work")
    );
    rows[1].remaining_pct = Some(70);
    assert_eq!(
        pick_auto(&rows, None, None, 5).unwrap().as_deref(),
        Some("personal")
    );
    rows[0].usage_state = "stale".into();
    rows[0].remaining_pct = Some(100);
    assert_eq!(
        pick_auto(&rows, None, None, 5).unwrap().as_deref(),
        Some("personal")
    );
    rows[1].usage_state = "missing".into();
    rows[1].remaining_pct = None;
    assert_eq!(
        pick_auto(&rows, Some("/profiles/work"), None, 5)
            .unwrap()
            .as_deref(),
        Some("work")
    );
    assert_eq!(
        pick_auto(&rows, None, None, 5).unwrap().as_deref(),
        Some("work")
    );
    rows[0].remaining_pct = Some(2);
    assert_eq!(pick_auto(&rows, None, None, 5).unwrap(), None);
    rows[0].auth_state = AuthState::Unavailable;
    assert_eq!(
        pick_auto(&rows, Some("/profiles/work"), None, 5).unwrap(),
        None
    );
}

// Live 2026-10-25: the read of the account in use failed, so it went stale at 100% left, and
// the pick fell back to the fresh account with 0% left.
#[test]
fn auto_takes_a_stale_account_with_room_over_a_spent_fresh_one() {
    let mut rows = vec![
        account("spent", AuthState::SignedIn, "fresh", Some(0)),
        account("roomy", AuthState::SignedIn, "stale", Some(100)),
        account("low", AuthState::SignedIn, "stale", Some(3)),
    ];
    assert_eq!(
        pick_auto(&rows, None, None, 5).unwrap().as_deref(),
        Some("roomy")
    );
    rows[1].remaining_pct = Some(2);
    assert_eq!(
        pick_auto(&rows, None, None, 5).unwrap().as_deref(),
        Some("spent")
    );
}

fn meter(name: &str, state: &str, used: Option<i64>, code: Option<ReasonCode>) -> UsageMeter {
    UsageMeter {
        provider: Provider::Claude.into(),
        account: Some(name.into()),
        label: name.into(),
        window: used.map(|_| "5h".into()),
        window_minutes: None,
        used_pct: used,
        reset_time_seconds: None,
        state: state.into(),
        source: None,
        reason: code.map(|code| code.text().into()),
        reason_code: code,
        as_of_seconds: None,
        reset_credits: None,
        plan: None,
        email: None,
        active: false,
    }
}

fn claude_list(meters: &[UsageMeter]) -> AccountList {
    let mut list = empty_accounts(Provider::Claude);
    for name in ["alpha", "bravo", "charlie"] {
        list.accounts
            .push(account(name, AuthState::SignedIn, "missing", None));
    }
    apply_usage(&mut list, meters);
    list
}

#[test]
fn auto_takes_a_renewable_account_only_below_the_threshold_and_never_a_signed_out_one() {
    let expired = |name| meter(name, "failed", None, Some(ReasonCode::TokenExpired));
    let pick = |list: &AccountList| pick_auto(&list.accounts, None, None, 5).unwrap();
    let list = claude_list(&[meter("alpha", "fresh", Some(60), None), expired("bravo")]);
    assert!(list.accounts[1].renewable);
    assert_eq!(pick(&list).as_deref(), Some("alpha"));
    let list = claude_list(&[meter("alpha", "fresh", Some(97), None), expired("bravo")]);
    assert_eq!(pick(&list).as_deref(), Some("bravo"));
    let list = claude_list(&[expired("charlie"), expired("bravo")]);
    assert_eq!(pick(&list).as_deref(), Some("bravo"));
    let mut list = claude_list(&[expired("bravo")]);
    list.accounts[1].auth_state = AuthState::SignedOut;
    assert_eq!(pick(&list), None);
    apply_usage(&mut list, &[expired("bravo")]);
    assert!(!list.accounts[1].renewable);
    let list = claude_list(&[meter(
        "bravo",
        "failed",
        None,
        Some(ReasonCode::ReloginRequired),
    )]);
    assert!(!list.accounts[1].renewable);
    assert_eq!(pick(&list), None);
    let fable = claude_list(&[expired("bravo")]).for_model(Some("fable"));
    assert!(!fable.accounts[1].fable_spent);
    assert_eq!(
        pick_auto(&fable.accounts, None, Some("fable"), 5),
        Ok(Some("bravo".into()))
    );
}

#[test]
fn the_spec_lists_each_reason_code_with_its_text_and_no_other() {
    let spec = include_str!("../../docs/usage-format.md");
    let section = spec.split("## Reason codes").nth(1).unwrap();
    let section = section.split("\n## ").next().unwrap();
    let rows: Vec<_> = section
        .lines()
        .filter(|line| line.starts_with("| `"))
        .collect();
    let expected: Vec<_> = ReasonCode::ALL
        .iter()
        .map(|code| {
            let name = serde_json::to_value(code).unwrap();
            format!("| `{}` | {} |", name.as_str().unwrap(), code.text())
        })
        .collect();
    assert_eq!(rows.len(), expected.len(), "{rows:#?}");
    for (row, expected) in rows.iter().zip(&expected) {
        assert!(
            row.starts_with(expected.as_str()),
            "{row} is not {expected}"
        );
    }
}

#[test]
fn named_resolution_rejects_known_signed_out_and_unavailable_authentication() {
    let mut list = empty_accounts(Provider::Codex);
    list.accounts
        .push(account("work", AuthState::SignedOut, "missing", None));
    assert!(
        resolve_account(&list, "work")
            .unwrap_err()
            .contains("signed out")
    );
    list.accounts[0].auth_state = AuthState::Unavailable;
    assert!(
        resolve_account(&list, "work")
            .unwrap_err()
            .contains("unavailable")
    );
}

fn model_list(provider: Provider, fb: Option<i64>, state: &str, reset: Option<i64>) -> AccountList {
    let mut list = empty_accounts(provider);
    list.accounts
        .push(account("work", AuthState::SignedIn, "missing", None));
    list.current_home = Some("/profiles/work".into());
    let general = UsageMeter {
        provider: provider.into(),
        account: Some("work".into()),
        label: "work".into(),
        window: Some("5h".into()),
        window_minutes: Some(300),
        used_pct: Some(10),
        reset_time_seconds: None,
        state: "fresh".into(),
        source: None,
        reason: None,
        reason_code: None,
        as_of_seconds: None,
        reset_credits: None,
        plan: None,
        email: None,
        active: false,
    };
    let fable = UsageMeter {
        window: Some("fb".into()),
        used_pct: fb,
        state: state.into(),
        reset_time_seconds: reset,
        ..general.clone()
    };
    apply_usage(&mut list, &[general, fable]);
    list
}

#[test]
fn fable_auto_refuses_the_only_signed_in_account_with_a_valid_spent_sample() {
    for state in ["fresh", "stale"] {
        let list = model_list(Provider::Claude, Some(100), state, None).for_model(Some("best"));
        assert_eq!(
            pick_auto(
                &list.accounts,
                list.current_home.as_deref(),
                Some("best"),
                5
            ),
            Err("every signed-in Claude account has used its Fable limit".into())
        );
        assert!(resolve_account(&list, "work").is_ok());
    }
}

#[test]
fn fable_auto_keeps_unknown_and_reset_samples_usable() {
    let now = crate::usage::now_seconds();
    for (used, state, reset) in [
        (None, "missing", None),
        (None, "failed", None),
        (Some(100), "failed", None),
        (Some(100), "fresh", Some(now - 1)),
        (Some(100), "fresh", Some(now)),
    ] {
        let list = model_list(Provider::Claude, used, state, reset).for_model(Some("fable"));
        assert!(!list.accounts[0].fable_spent);
        assert_eq!(
            pick_auto(
                &list.accounts,
                list.current_home.as_deref(),
                Some("fable"),
                5
            ),
            Ok(Some("work".into()))
        );
    }
}

#[test]
fn fable_auto_with_no_signed_in_account_has_no_pick() {
    assert_eq!(pick_auto(&[], None, Some("fable"), 5), Ok(None));
    let mut list = model_list(Provider::Claude, Some(100), "fresh", None).for_model(Some("fable"));
    list.accounts[0].auth_state = AuthState::SignedOut;
    assert_eq!(pick_auto(&list.accounts, None, Some("fable"), 5), Ok(None));
}

#[test]
fn fable_windows_affect_only_claude_fable_models_and_stay_out_of_json() {
    let list = model_list(Provider::Claude, Some(80), "fresh", None);
    for model in ["FABLE", "claude-fable-5-1", "best", "BEST"] {
        let scoped = list.for_model(Some(model));
        assert_eq!(scoped.accounts[0].remaining_pct, Some(20));
    }
    for model in [None, Some("sonnet"), Some("opus")] {
        assert_eq!(list.for_model(model).accounts[0].remaining_pct, Some(90));
    }
    let failed = model_list(Provider::Claude, None, "failed", None);
    assert_eq!(failed.accounts[0].usage_state, "fresh");
    let codex = model_list(Provider::Codex, Some(100), "fresh", None).for_model(Some("fable"));
    assert_eq!(codex.accounts[0].remaining_pct, Some(0));
    assert_eq!(
        pick_auto(&codex.accounts, None, Some("fable"), 5),
        Ok(Some("work".into()))
    );
    let json = serde_json::to_value(&list).unwrap();
    assert!(json.get("meters").is_none());
    assert!(json.get("current_home").is_none());
    assert!(json["accounts"][0].get("fable_spent").is_none());
}

#[test]
fn auto_never_picks_a_free_plan_account() {
    let mut rows = vec![
        account("merlin-in", AuthState::SignedIn, "fresh", Some(100)),
        account("work", AuthState::SignedIn, "fresh", Some(40)),
    ];
    rows[0].plan = Some("free".into());
    assert_eq!(pick_auto(&rows, None, None, 5), Ok(Some("work".into())));

    // A free account with room left does not beat a paid account that is spent.
    rows[0].usage_state = "stale".into();
    rows[1].remaining_pct = Some(0);
    assert_eq!(pick_auto(&rows, None, None, 5), Ok(Some("work".into())));

    // With every account free, neither renewal nor the current home gives a pick.
    rows[0].renewable = true;
    rows[1].plan = Some("free".into());
    assert_eq!(
        pick_auto(&rows, Some("/profiles/merlin-in"), None, 5),
        Ok(None)
    );
}
