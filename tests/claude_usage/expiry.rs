// Claude token expiry: a refresh renews an expired token; a live token that the API refuses asks for a new sign-in.

use super::*;

fn security_with_expiry(home: &Path, expires_at_millis: i64) {
    tool(
        home,
        "security",
        &format!(
            "echo '{{\"claudeAiOauth\":{{\"accessToken\":\"{TOKEN}\",\"expiresAt\":{expires_at_millis}}}}}'"
        ),
    );
}

#[test]
fn refresh_renews_an_expired_token_and_reads_usage_again() {
    let home = fixture("renewed");
    tool(
        &home,
        "claude",
        r#"if [ "$*" = '-p /usage' ]; then
    test . -ef "$HOME" && touch "$HOME/renewed"
else
    echo '{"loggedIn":true,"email":"a@b"}'
fi"#,
    );
    tool(
        &home,
        "security",
        &format!(
            r#"if [ -f "$HOME/renewed" ]; then expires=4102444800000; else expires=1; fi
printf '{{"claudeAiOauth":{{"accessToken":"{TOKEN}","expiresAt":%s}}}}\n' "$expires""#,
        ),
    );
    tool(
        &home,
        "curl",
        "cat >/dev/null; echo '{\"five_hour\":{\"utilization\":5}}'; printf '\\n200'",
    );
    let value = usage(
        &command(
            &home,
            "http://127.0.0.1:9/unused",
            &["usage", "--refresh", "--provider", "claude", "--json"],
        )
        .env("SWARM_TEST_NATIVE_READ_MS", "1000")
        .output()
        .unwrap(),
    );
    assert_eq!(value["meters"][0]["state"], "fresh");
    assert_eq!(value["meters"][0]["used_pct"], 5);
    assert!(home.join("renewed").is_file());
}

#[test]
fn an_expired_token_makes_no_request_and_keeps_its_reason_in_a_cached_read() {
    let home = fixture("expired");
    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    security_with_expiry(&home, now_millis - 60_000);
    let value = usage(&run(
        &home,
        "http://127.0.0.1:9/unused",
        &["usage", "--refresh", "--provider", "claude", "--json"],
    ));
    assert_eq!(value["meters"].as_array().unwrap().len(), 1);
    assert_eq!(value["meters"][0]["state"], "failed");
    assert_eq!(value["meters"][0]["reason"], "Token expired");
    assert_eq!(value["meters"][0]["reason_code"], "token_expired");
    assert!(!home.join("curl-args").exists());
    let cached = usage(&run(
        &home,
        "http://127.0.0.1:9/unused",
        &["usage", "--json"],
    ));
    assert!(
        cached["meters"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["provider"] == "claude"
                && row["reason"] == "Token expired"
                && row["reason_code"] == "token_expired")
    );
}

#[test]
fn a_rejected_live_token_still_asks_to_sign_in_again() {
    let home = fixture("live-401");
    let now_millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    security_with_expiry(&home, now_millis + 3_600_000);
    let (url, request) = server("401 Unauthorized", "", "");
    let value = usage(&run(
        &home,
        &url,
        &["usage", "--refresh", "--provider", "claude", "--json"],
    ));
    request.join().unwrap();
    assert_eq!(value["meters"][0]["reason"], "Sign in again");
}
