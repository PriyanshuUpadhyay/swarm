use super::*;

#[test]
fn codex_identity_reads_the_plan_type_of_account_read() {
    // A keychain login has no auth.json, so Codex's `account/read` names the plan instead. The file
    // claim is covered by `a_merged_login_keeps_the_free_plan_of_its_dropped_home`.
    let read =
        json!({"account": {"type": "chatgpt", "email": "a@example.com", "planType": "free"}});
    assert_eq!(codex_identity(&read).unwrap().plan.as_deref(), Some("free"));
}
