// Usage meter types and reason codes.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub meters: Vec<UsageMeter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageMeter {
    pub provider: crate::providers::StoredProvider,
    pub account: Option<String>,
    pub label: String,
    pub window: Option<String>,
    pub window_minutes: Option<i64>,
    pub used_pct: Option<i64>,
    pub reset_time_seconds: Option<i64>,
    pub state: String,
    pub source: Option<String>,
    pub reason: Option<String>,
    /// Set exactly when `reason` is; a reader matches this, never the text.
    pub reason_code: Option<ReasonCode>,
    pub as_of_seconds: Option<i64>,
    /// Codex only: the account's usage limit resets, on each of its window meters. An older
    /// cache has no field, which reads as none.
    #[serde(default)]
    pub reset_credits: Option<ResetCredits>,
    /// The plan: Orca's (`planType`, such as `max_20x` or `pro`), else for Claude the one the
    /// sign-in names (`subscriptionType`), such as `max`.
    #[serde(default)]
    pub plan: Option<String>,
    /// The sign-in email Orca names for the account, shown in full. Set on each read, never cached.
    #[serde(default, skip_deserializing)]
    pub email: Option<String>,
    /// Orca starts the provider's next agent on this account. Set on each read, never cached.
    #[serde(default, skip_deserializing)]
    pub active: bool,
}

/// Usage limit resets that ChatGPT granted a Codex account (`docs/usage-format.md`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResetCredits {
    pub available: i64,
    /// One entry per listed credit, soonest first, a credit that never expires (null) last. Null
    /// when the reply had no list; the list can be shorter than `available`.
    pub expiry_time_seconds: Option<Vec<Option<i64>>>,
}

impl UsageMeter {
    /// `text` names the cause in more detail than the code's own text; only `no_source`,
    /// `read_failed` and `orca_rate_limit_error` take one.
    pub(crate) fn set_reason(&mut self, code: ReasonCode, text: Option<&str>) {
        self.reason = Some(text.unwrap_or(code.text()).into());
        self.reason_code = Some(code);
    }

    pub(crate) fn clear_reason(&mut self) {
        self.reason = None;
        self.reason_code = None;
    }
}

/// Why a meter has no current reading, with its text (`docs/usage-format.md`). New codes may
/// appear; a reader shows `reason` for one it does not know.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// The CLI renews the token when a chat starts, so Auto may still pick the account.
    TokenExpired,
    ReloginRequired,
    NoCredentials,
    RefreshFailed,
    NoCachedUsage,
    NoSource,
    ReadFailed,
    NoQuotaWindows,
    /// Orca's own AGY usage read failed.
    OrcaRateLimitError,
}

impl ReasonCode {
    pub const ALL: [ReasonCode; 9] = [
        ReasonCode::TokenExpired,
        ReasonCode::ReloginRequired,
        ReasonCode::NoCredentials,
        ReasonCode::RefreshFailed,
        ReasonCode::NoCachedUsage,
        ReasonCode::NoSource,
        ReasonCode::ReadFailed,
        ReasonCode::NoQuotaWindows,
        ReasonCode::OrcaRateLimitError,
    ];

    pub fn text(self) -> &'static str {
        match self {
            ReasonCode::TokenExpired => "Token expired",
            ReasonCode::ReloginRequired => "Sign in again",
            ReasonCode::NoCredentials => "Account is signed out",
            ReasonCode::RefreshFailed => "Usage refresh failed; old reading",
            ReasonCode::NoCachedUsage => "No cached usage",
            ReasonCode::NoSource => "No usage source",
            ReasonCode::ReadFailed => "Usage read failed",
            ReasonCode::NoQuotaWindows => "No Codex quota windows",
            ReasonCode::OrcaRateLimitError => "Orca could not read AGY usage",
        }
    }
}
