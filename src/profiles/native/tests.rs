use super::*;

/// A home whose `auth.json` holds a ChatGPT login with an unsigned ID token of `payload`.
fn codex_home(tag: &str, payload: &str) -> PathBuf {
    let home =
        std::env::temp_dir().join(format!("swarm-codex-plan-{tag}-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&home).unwrap();

    let auth = json!({
        "auth_mode": "chatgpt",
        "tokens": {"id_token": format!("e30.{payload}.sig"), "account_id": "workspace-1"},
    });
    std::fs::write(home.join("auth.json"), auth.to_string()).unwrap();
    home
}

#[test]
fn codex_file_identity_reads_the_chatgpt_plan_claim() {
    // URL-safe base64 of {"email":"a@example.com","https://api.openai.com/auth":{...}}, with
    // `{"chatgpt_plan_type":"free"}` and with `{}` as the auth claim.
    for (tag, payload, plan) in [
        (
            "free",
            "eyJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJmcmVlIn19",
            Some("free"),
        ),
        (
            "none",
            "eyJlbWFpbCI6ImFAZXhhbXBsZS5jb20iLCJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnt9fQ",
            None,
        ),
    ] {
        let home = codex_home(tag, payload);
        let identity = codex_file_identity(&home).expect("a ChatGPT login is read from the file");
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(identity.auth_state, AuthState::SignedIn, "{tag}");
        assert_eq!(identity.plan.as_deref(), plan, "{tag}");
    }

    // A keychain login has no file, so Codex's `account/read` names the plan instead.
    let read =
        json!({"account": {"type": "chatgpt", "email": "a@example.com", "planType": "free"}});
    assert_eq!(codex_identity(&read).unwrap().2.as_deref(), Some("free"));
}
