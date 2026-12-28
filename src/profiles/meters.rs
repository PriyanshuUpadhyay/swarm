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

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Usage {
    pub meters: Vec<UsageMeter>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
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
    /// Codex only: the account's usage limit resets, on each of its window meters.
    pub reset_credits: Option<ResetCredits>,
    /// Orca's plan for the account (`planType`), such as `max_20x` or `pro`.
    pub plan: Option<String>,
    /// The sign-in email Orca names for the account, shown in full.
    pub email: Option<String>,
    /// Orca starts the provider's next agent on this account.
    pub active: bool,
}

/// Usage limit resets that ChatGPT granted a Codex account (`docs/usage-format.md`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ResetCredits {
    pub available: i64,
    /// One entry per listed credit, soonest first, a credit that never expires (null) last. Null
    /// when the reply had no list; the list can be shorter than `available`.
    pub expiry_time_seconds: Option<Vec<Option<i64>>>,
}

impl UsageMeter {
    /// A meter of an Orca account with no window and no numbers, as an invalid reading leaves it.
    pub(crate) fn unread(
        provider: crate::providers::Provider,
        account: &str,
        email: Option<String>,
        active: bool,
    ) -> Self {
        let mut meter = Self {
            provider: provider.into(),
            account: Some(account.into()),
            label: account.into(),
            email,
            active,
            state: "failed".into(),
            source: Some(crate::orca::RATE_LIMIT_SOURCE.into()),

            window: None,
            window_minutes: None,
            used_pct: None,
            reset_time_seconds: None,
            as_of_seconds: None,
            reason: None,
            reason_code: None,
            reset_credits: None,
            plan: None,
        };

        meter.set_reason(
            ReasonCode::ReadFailed,
            Some("Orca's reading of this window is invalid"),
        );
        meter
    }

    /// `text` names the cause in more detail than the code's own text; only `read_failed` and
    /// `orca_rate_limit_error` take one.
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    /// This one, the next three and `NoSource` come from an older swarm; `v1` keeps its codes.
    TokenExpired,
    ReloginRequired,
    NoCredentials,
    RefreshFailed,
    NoCachedUsage,
    NoSource,
    ReadFailed,
    NoQuotaWindows,
    /// Orca's own usage read failed.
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
            ReasonCode::NoCachedUsage => "Not read yet",
            ReasonCode::NoSource => "No usage source",
            ReasonCode::ReadFailed => "Usage read failed",
            ReasonCode::NoQuotaWindows => "No quota windows",
            ReasonCode::OrcaRateLimitError => "Orca could not read usage",
        }
    }
}
