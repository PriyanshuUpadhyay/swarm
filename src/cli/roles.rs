//! CLI roles.

use super::*;

/// Whether each runner can start now (ADR 0032). Each provider's accounts are read at most once.
pub(crate) struct Probe {
    pub(crate) deadline: std::time::Instant,
    pub(crate) min_usage_left_pct: u8,
    /// `--account <name>`: only that account counts. None or `auto` counts every account.
    pub(crate) account: Option<String>,
    agy: std::cell::RefCell<swarm::usage::AgyQuota>,
    /// A resume opens the session owner's account, not the automatic pick.
    pub(crate) resuming: bool,
    pub(crate) accounts: std::cell::RefCell<
        std::collections::HashMap<Provider, Result<swarm::profiles::AccountList, String>>,
    >,
}

impl Probe {
    pub(crate) fn new(config: &swarm::config::Config, account: Option<&str>) -> Probe {
        // Account selection starts its budget after launch has checked the host and opened the store.
        Probe {
            deadline: account_pick_deadline(),
            min_usage_left_pct: config.min_usage_left_pct,
            account: account.filter(|name| *name != "auto").map(str::to_string),
            agy: Default::default(),
            resuming: false,
            accounts: Default::default(),
        }
    }

    pub(crate) fn check(
        &self,
        runner: &swarm::config::Runner,
    ) -> Option<(swarm::config::SkipCode, String)> {
        let provider = runner.provider;
        if !installed(provider.id()) {
            return Some((
                swarm::config::SkipCode::CliMissing,
                format!("{} CLI not found on PATH", provider.id()),
            ));
        }

        if provider == Provider::Agy {
            let mut quota = self.agy.borrow_mut();
            let window = quota.limiting_window(&runner.model, self.deadline)?;
            // AGY has a single CLI login, not a list of selectable accounts.
            let login = swarm::config::AccountState {
                signed_in: true,
                remaining_pct: Some((100 - window.used_pct?).max(0)),
            };

            // A zero reserve allows low balances, not a fully depleted bucket.
            let (code, reason) = swarm::config::account_skip(
                provider,
                Some(&[login]),
                self.min_usage_left_pct.max(1),
            )?;

            let period = swarm::usage::AgyQuota::period(window);
            return Some((
                code,
                format!("AGY {}{period} quota: {reason}", window.label),
            ));
        }

        let provider = provider.account_provider(&runner.model)?;
        let mut cache = self.accounts.borrow_mut();
        let accounts = cache
            .entry(provider)
            .or_insert_with(|| pick_accounts(provider, self.deadline, self.account.is_none()));
        // An explicit account bypasses the Fable guard; authentication and general limits still apply.
        let model = self.account.is_none().then_some(runner.model.as_str());
        let scoped = accounts.as_ref().ok().map(|list| list.for_model(model));

        if let Some(list) = &scoped
            && let Err(reason) = swarm::profiles::pick_auto(
                &list.accounts,
                list.current_home.as_deref(),
                model,
                self.min_usage_left_pct,
            )
        {
            return Some((swarm::config::SkipCode::FableSpent, reason));
        }
        // Launch refuses a named free account; routing must not move it to another runner first.
        if let (Some(name), Some(list)) = (&self.account, &scoped)
            && list
                .accounts
                .iter()
                .any(|account| &account.name == name && account.is_free_plan())
        {
            return None;
        }

        let accounts = scoped
            .as_ref()
            .and_then(|list| account_states(list, self.account.as_deref(), model));
        // After the read-failure check above: an unreadable list still counts as "can run".
        if self.account.is_none()
            && !self.resuming
            && accounts.is_some()
            && let Some(skip) = scoped
                .as_ref()
                .and_then(|list| free_own_login_skip(list, model, self.min_usage_left_pct))
        {
            return Some(skip);
        }
        // A named account belongs to one provider; another provider's runner cannot use it.
        if let (Some(name), Some([])) = (&self.account, accounts.as_deref()) {
            return Some((
                swarm::config::SkipCode::SignedOut,
                format!("no {} account named {name}", provider.id()),
            ));
        }
        swarm::config::account_skip(provider, accounts.as_deref(), self.min_usage_left_pct)
    }
}

/// Launch refuses `auto` when no account can be picked and the CLI's own login is free, so the
/// probe skips that runner and the next one takes the work.
pub(crate) fn free_own_login_skip(
    list: &swarm::profiles::AccountList,
    model: Option<&str>,
    min_usage_left_pct: u8,
) -> Option<(swarm::config::SkipCode, String)> {
    let pick = swarm::profiles::pick_auto(
        &list.accounts,
        list.current_home.as_deref(),
        model,
        min_usage_left_pct,
    );

    (list.own_login_is_free() && pick == Ok(None)).then(|| {
        (
            swarm::config::SkipCode::FreePlan,
            format!(
                "no {} account can be picked and its own login is on the free plan",
                list.provider.id()
            ),
        )
    })
}

/// Native authentication uncertainty remains a read failure for ADR 0032.
pub(crate) fn account_states(
    list: &swarm::profiles::AccountList,
    only: Option<&str>,
    model: Option<&str>,
) -> Option<Vec<swarm::config::AccountState>> {
    // The CLI's own login has no usage reading, and an automatic pick takes it only when no Orca
    // account is signed in. Counted beside one, its unknown usage would hide that they are all spent.
    let own = |account: &swarm::profiles::Account| account.name == swarm::orca::SYSTEM;
    let orca_signed_in = list.accounts.iter().any(|account| {
        !own(account)
            && account.auth_state == swarm::profiles::AuthState::SignedIn
            && !account.is_free_plan()
    });

    let rows: Vec<_> = list
        .accounts
        .iter()
        .filter(|account| only.is_some() || !orca_signed_in || !own(account))
        .filter(|account| !account.invalid_home())
        .filter(|account| only.is_none_or(|name| account.name == name))
        // A free account is never picked, so its usage left cannot keep this runner.
        .filter(|account| !account.is_free_plan())
        .filter(|account| !swarm::profiles::is_fable_model(model) || !account.fable_spent)
        .collect();
    if rows
        .iter()
        .any(|account| account.auth_state == swarm::profiles::AuthState::Unavailable)
    {
        return None;
    }
    Some(
        rows.into_iter()
            .map(|account| swarm::config::AccountState {
                signed_in: account.auth_state == swarm::profiles::AuthState::SignedIn,
                remaining_pct: (account.usage_state == "fresh")
                    .then_some(account.remaining_pct)
                    .flatten(),
            })
            .collect(),
    )
}

/// The runner `role` starts with, as `roles get` prints it. Each skipped runner is one stderr
/// line, and `running` adds the line that names the runner that starts.
pub(crate) fn resolve_role(
    role: &str,
    only: Option<Provider>,
    account: Option<&str>,
    running: bool,
    resuming: bool,
) -> Result<(swarm::config::Runner, serde_json::Value, Probe), String> {
    let (config, _) = swarm::config::load().map_err(|error| format!("swarm: {error}"))?;
    let profile = config
        .profile(role)
        .map_err(|error| format!("swarm: {error}"))?;

    if let Some(only) = only
        && !profile.runners.iter().any(|runner| runner.provider == only)
    {
        return Err(format!(
            "swarm: {role}: profile has no {} runner",
            only.id()
        ));
    }
    let probe = Probe {
        resuming,
        ..Probe::new(&config, account)
    };
    let selection = swarm::config::select(profile, only, |runner| probe.check(runner));
    let id = |index: usize| format!("{role}#{}", index + 1);
    let Some(index) = selection.pick else {
        let lines: Vec<String> = selection
            .skipped
            .iter()
            .map(|skip| {
                format!(
                    "  {} {}: {}",
                    skip.index + 1,
                    profile.runners[skip.index].label(),
                    skip.text
                )
            })
            .collect();
        return Err(format!(
            "swarm: {role}: no runner can run\n{}",
            lines.join("\n")
        ));
    };
    // The error above lists each skip once; these lines only go with a runner that starts.
    for skip in &selection.skipped {
        eprintln!(
            "swarm: {role}: skipped {}: {}",
            profile.runners[skip.index].label(),
            skip.text
        );
    }
    let runner = &profile.runners[index];
    if running {
        eprintln!("swarm: {role}: running {}", runner.label());
    }
    let mut value = serde_json::to_value(runner).map_err(|error| error.to_string())?;
    let fields = value
        .as_object_mut()
        .expect("a runner serializes to an object");
    fields.insert("role".into(), role.into());
    fields.insert("runnerId".into(), id(index).into());
    let fallbacks: Vec<String> = (0..profile.runners.len())
        .filter(|other| *other != index)
        .map(id)
        .collect();
    fields.insert("fallbackRunnerIds".into(), fallbacks.into());
    if let Some(first) = selection.skipped.first() {
        fields.insert("substitutedFor".into(), id(first.index).into());
    }
    fields.insert(
        "skipped".into(),
        serde_json::to_value(&selection.skipped).map_err(|error| error.to_string())?,
    );
    Ok((runner.clone(), value, probe))
}

/// A provider counts as installed when an executable file of its name is on PATH, because that
/// binary is what a pane runs.
pub(crate) fn installed(executable: &str) -> bool {
    swarm::paths::on_path(executable)
}

pub(crate) fn load_accounts(
    provider: Provider,
    deadline: std::time::Instant,
) -> Result<swarm::profiles::AccountList, Box<dyn std::error::Error>> {
    swarm::profiles::native::load(provider, deadline)
        .map_err(|error| format!("swarm: {error}").into())
}

/// The accounts for a pick. An automatic pick ranks accounts by usage left, so it first refreshes
/// usage through Orca when a reading is old or missing. A named pick asks for no refresh.
pub(crate) fn pick_accounts(
    provider: Provider,
    deadline: std::time::Instant,
    auto: bool,
) -> Result<swarm::profiles::AccountList, String> {
    let mut accounts = swarm::profiles::native::load(provider, deadline)?;
    if auto
        && let Some(meters) = swarm::usage::refresh_if_old(
            provider,
            &accounts,
            swarm::profiles::native::deadline(USAGE_PICK_REFRESH_TIMEOUT_SECONDS),
        )
    {
        swarm::profiles::apply_usage(&mut accounts, &meters);
    }
    Ok(accounts)
}
