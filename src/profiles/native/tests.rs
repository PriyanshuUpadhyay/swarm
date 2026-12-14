use super::*;

/// A home whose `auth.json` holds a ChatGPT login with an unsigned ID token made of `claims`.
fn codex_home(tag: &str, claims: Value) -> PathBuf {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = claims.to_string().into_bytes();
    let payload: String = bytes
        .chunks(3)
        .flat_map(|chunk| {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, byte)| n | u32::from(*byte) << (16 - 8 * i));
            (0..=chunk.len()).map(move |i| ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char)
        })
        .collect();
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
    for (tag, auth_claim, plan) in [
        ("free", json!({"chatgpt_plan_type": "free"}), Some("free")),
        ("none", json!({}), None),
    ] {
        let claims = json!({"email": "a@example.com", "https://api.openai.com/auth": auth_claim});
        let home = codex_home(tag, claims);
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
