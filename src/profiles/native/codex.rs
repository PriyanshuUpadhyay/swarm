//! The identity of one native Codex home.

use super::*;

/// The sign-in that Codex's `account/read` reports, read from the home's `auth.json` in well under
/// a millisecond instead of a Codex start of about a second. `account/read` with
/// `refreshToken: false` names the same type, email and plan as the file's ID token claims.
/// None when the file is missing, as with a keychain login, or has another shape; the caller then
/// asks Codex, so a file read never yields a signed-out answer of its own.
pub(super) fn codex_file_identity(home: &Path) -> Option<Identity> {
    let auth: Value = serde_json::from_slice(&std::fs::read(home.join("auth.json")).ok()?).ok()?;
    let tokens = &auth["tokens"];

    match auth["auth_mode"].as_str() {
        Some("chatgpt") => {
            let payload = tokens["id_token"].as_str()?.split('.').nth(1)?;
            let claims: Value = serde_json::from_str(&crate::host::base64_text(payload)?).ok()?;
            let email = claims["email"]
                .as_str()
                .or(claims["https://api.openai.com/profile"]["email"].as_str())?;

            Some(Identity {
                auth_state: AuthState::SignedIn,
                email: Some(email.into()),
                api_key: false,
                login: tokens["account_id"].as_str().map(str::to_string),
                // A missing claim leaves the plan unknown; the account stays usable.
                plan: claims["https://api.openai.com/auth"]["chatgpt_plan_type"]
                    .as_str()
                    .map(str::to_string),
            })
        }

        Some("apikey") if auth["OPENAI_API_KEY"].is_string() => Some(Identity {
            auth_state: AuthState::SignedIn,
            email: None,
            api_key: true,
            login: None,
            plan: None,
        }),
        _ => None,
    }
}

/// `account/read`'s state, email, API-key mode, and ChatGPT `planType`. It names no workspace,
/// so `login` stays None for the caller to fill.
pub(super) fn codex_identity(result: &Value) -> Result<Identity, String> {
    let account = &result["account"];
    let text = |key: &str| account.get(key).and_then(Value::as_str).map(str::to_string);

    match account {
        Value::Null if result.get("account").is_some() => Ok(Identity {
            auth_state: AuthState::SignedOut,
            email: None,
            api_key: false,
            login: None,
            plan: None,
        }),
        Value::Object(_) if matches!(text("type").as_deref(), Some("chatgpt" | "apiKey")) => {
            Ok(Identity {
                auth_state: AuthState::SignedIn,
                email: text("email"),
                api_key: text("type").as_deref() == Some("apiKey"),
                login: None,
                plan: text("planType"),
            })
        }
        _ => Err("Codex identity is unavailable".into()),
    }
}
