use crate::providers::Provider;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The version of the printed account format (`docs/usage-format.md`).
pub const ACCOUNTS_SCHEMA: &str = "swarm.accounts.v1";

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AccountList {
    pub provider: Provider,
    pub source: Option<String>,
    pub state: String,
    pub revision: String,
    pub modified: bool,
    pub accounts: Vec<Account>,
    pub auto: Option<String>,
    #[serde(skip)]
    pub current_home: Option<String>,
    #[serde(skip)]
    pub meters: Vec<UsageMeter>,
    /// Codex only: the plan of the CLI's own home, which a launch with no pick opens. Read before
    /// skips and same-login merges, so neither can hide a free own login.
    #[serde(skip)]
    pub default_plan: Option<String>,
    /// Codex only: for each account name, the home whose saved token holds its free claim. After
    /// a same-login merge that can be another account's home.
    #[serde(skip)]
    pub free_claim_homes: BTreeMap<String, String>,
    /// Each account left out because it is the same login as one that stays, and that one's name.
    #[serde(skip)]
    pub twins: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Account {
    pub name: String,
    pub email: Option<String>,
    pub home: String,
    pub env: BTreeMap<String, String>,
    pub auth_state: AuthState,
    pub usage_state: String,
    pub usage_source: Option<String>,
    pub remaining_pct: Option<i64>,
    pub summary: Option<String>,
    #[serde(skip)]
    pub invalid_home: bool,
    #[serde(skip)]
    pub fable_spent: bool,
    /// The keychain login's account and organization ids, for a native Claude home.
    #[serde(skip)]
    pub login: Option<String>,
    /// Codex only: the ChatGPT plan in the login's ID token (`chatgpt_plan_type`), such as
    /// `pro` or `free`. None when the login names no plan.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Orca starts the provider's next agent on this account (`orca account list`).
    pub active: bool,
}

impl AccountList {
    pub fn for_model(&self, model: Option<&str>) -> Self {
        let mut list = self.clone();
        apply_usage_for_model(&mut list, &self.meters, model);
        list
    }

    /// The list without the accounts that `skip` names, so the automatic pick never sees them.
    pub fn without(mut self, skip: &[String]) -> Self {
        self.accounts
            .retain(|account| !skip.contains(&account.name));
        self
    }

    /// The CLI's own login, which a launch with no pick opens, is on the free plan.
    pub fn own_login_is_free(&self) -> bool {
        is_free(self.default_plan.as_deref())
    }

    /// Why `auto` refuses the CLI's own login, when that login is free.
    pub fn own_login_refusal(&self) -> Option<String> {
        let home = self.free_claim_homes.get(crate::orca::SYSTEM)?;
        self.own_login_is_free()
            .then(|| self.free_plan_refusal(crate::orca::SYSTEM, home))
    }

    /// Why Swarm refuses the free-plan account `name`, naming the home whose token holds the
    /// claim. `codex login` with `CODEX_HOME` set skips the shell wrapper's account pick, which
    /// would refuse the old token, and mints a new one.
    pub fn free_plan_refusal(&self, name: &str, home: &str) -> String {
        let home = self.free_claim_homes.get(name).map_or(home, String::as_str);
        format!(
            "account {name} is on the free Codex plan; Swarm does not use free accounts. If you upgraded it, run `CODEX_HOME={} codex login` once to refresh the plan",
            crate::adapter::shell_line(&[home.to_string()])
        )
    }
}

/// `best` is the Claude CLI alias for its most capable model, which is Fable, so a chat on `best`
/// spends the Fable limit and the pick must count it.
pub fn is_fable_model(model: Option<&str>) -> bool {
    model.is_some_and(|model| {
        let model = model.to_ascii_lowercase();
        model.contains("fable") || model == "best"
    })
}

impl Account {
    pub fn invalid_home(&self) -> bool {
        self.invalid_home
    }

    /// A free ChatGPT plan lacks the Sol and Astra models, so Swarm does not use the account.
    pub fn is_free_plan(&self) -> bool {
        is_free(self.plan.as_deref())
    }
}

pub(crate) fn is_free(plan: Option<&str>) -> bool {
    plan == Some("free")
}

pub mod native;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthState {
    SignedIn,
    SignedOut,
    Unavailable,
}

pub fn empty_accounts(provider: Provider) -> AccountList {
    AccountList {
        provider,
        source: None,
        state: "no_source".into(),
        revision: crate::config::revision(crate::accounts::BUNDLED.as_bytes()),
        modified: false,
        accounts: Vec::new(),
        auto: None,
        current_home: None,
        meters: Vec::new(),
        default_plan: None,
        free_claim_homes: BTreeMap::new(),
        twins: BTreeMap::new(),
    }
}

/// The fresh account with the most left when it has at least `min_usage_left_pct`, else the stale
/// one, else the fresh account with the most left, else
/// the current home. A signed-out or free-plan account is never picked. A stale reading is over
/// 5 minutes old or kept after a failed read, but room left in it still beats a spent fresh one.
pub fn pick_auto(
    accounts: &[Account],
    current_home: Option<&str>,
    model: Option<&str>,
    min_usage_left_pct: u8,
) -> Result<Option<String>, String> {
    let fable = is_fable_model(model);
    let usable =
        |account: &&Account| account.auth_state == AuthState::SignedIn && !account.is_free_plan();
    let signed_in: Vec<_> = accounts
        .iter()
        .filter(|account| account.auth_state == AuthState::SignedIn)
        .collect();
    if fable && !signed_in.is_empty() && signed_in.iter().all(|account| account.fable_spent) {
        return Err("every signed-in Claude account has used its Fable limit".into());
    }
    let signed_in = || {
        accounts
            .iter()
            .filter(usable)
            .filter(|account| !fable || !account.fable_spent)
    };
    let most_left = |state: &str| {
        signed_in()
            .filter(|account| account.usage_state == state && account.remaining_pct.is_some())
            .min_by(|left, right| {
                right
                    .remaining_pct
                    .cmp(&left.remaining_pct)
                    .then(left.name.cmp(&right.name))
            })
    };
    let enough = |account: &&Account| account.remaining_pct >= Some(i64::from(min_usage_left_pct));
    let fresh = most_left("fresh");
    Ok(fresh
        .filter(enough)
        .or_else(|| most_left("stale").filter(enough))
        .or(fresh)
        .or_else(|| signed_in().find(|account| Some(account.home.as_str()) == current_home))
        .map(|account| account.name.clone()))
}

pub fn apply_usage(list: &mut AccountList, meters: &[UsageMeter]) {
    list.meters = meters.to_vec();
    apply_usage_for_model(list, meters, None);
}

fn apply_usage_for_model(list: &mut AccountList, meters: &[UsageMeter], model: Option<&str>) {
    let fable = list.provider == Provider::Claude && is_fable_model(model);
    let now = crate::usage::now_seconds();
    for account in &mut list.accounts {
        if account.usage_state == "no_source" {
            continue;
        }

        let rows_of = |name: &str| -> Vec<&UsageMeter> {
            meters
                .iter()
                .filter(|meter| {
                    meter.provider.known() == Some(list.provider)
                        && meter.account.as_deref() == Some(name)
                })
                .collect()
        };
        let read = |rows: &Vec<&UsageMeter>| rows.iter().any(|meter| meter.used_pct.is_some());

        // One login has one usage, so with no reading of its own the account takes its twin's.
        let own = rows_of(&account.name);
        let rows = if read(&own) {
            own
        } else {
            list.twins
                .iter()
                .filter(|(_, kept)| **kept == account.name)
                .map(|(twin, _)| rows_of(twin))
                .find(read)
                .unwrap_or(own)
        };

        account.fable_spent = list.provider == Provider::Claude
            && rows.iter().any(|meter| {
                meter.window.as_deref() == Some("fb")
                    && matches!(meter.state.as_str(), "fresh" | "stale")
                    && meter.used_pct == Some(100)
                    && meter.reset_time_seconds.is_none_or(|reset| reset > now)
            });
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|meter| {
                list.provider != Provider::Claude
                    || meter.window.as_deref() != Some("fb")
                    || (fable && meter.reset_time_seconds.is_none_or(|reset| reset > now))
            })
            .collect();
        account.remaining_pct = None;
        account.summary = None;
        account.usage_state = if rows.iter().any(|meter| meter.state == "failed") {
            "failed"
        } else if rows.iter().any(|meter| meter.state == "missing") || rows.is_empty() {
            "missing"
        } else if rows.iter().any(|meter| meter.state == "no_source") {
            "no_source"
        } else if rows.iter().any(|meter| meter.state == "stale") {
            "stale"
        } else {
            "fresh"
        }
        .into();
        if matches!(account.usage_state.as_str(), "fresh" | "stale") {
            account.remaining_pct = rows
                .iter()
                .filter_map(|meter| meter.used_pct.map(|used| 100 - used))
                .min();
            account.summary = account
                .remaining_pct
                .map(|remaining| format!("{remaining}% left"));
        }
    }
}

mod meters;
pub use meters::{ReasonCode, ResetCredits, Usage, UsageMeter};

pub fn resolve_account<'a>(
    accounts: &'a AccountList,
    requested: &str,
) -> Result<&'a Account, String> {
    let name = if requested == "auto" {
        accounts
            .auto
            .as_deref()
            .ok_or_else(|| format!("no automatic account for {}", accounts.provider))?
    } else {
        requested
    };
    let account = accounts
        .accounts
        .iter()
        .find(|account| account.name == name)
        .ok_or_else(|| format!("unknown {} account {name}", accounts.provider))?;

    if account.is_free_plan() {
        return Err(accounts.free_plan_refusal(name, &account.home));
    }

    match account.auth_state {
        AuthState::SignedIn => Ok(account),
        AuthState::SignedOut => Err(format!(
            "{} account {name} is signed out",
            accounts.provider
        )),
        AuthState::Unavailable => Err(format!(
            "{} account {name} authentication is unavailable",
            accounts.provider
        )),
    }
}

#[cfg(test)]
mod tests;
