//! CLI accounts.

use super::*;

/// `--account menu`: the accounts as a numbered list on `out`, then the choice read from `input`.
/// Enter alone is `auto`; a number or a name picks that account.
pub(crate) fn menu_choice(
    accounts: &swarm::profiles::AccountList,
    input: &mut impl std::io::BufRead,
    out: &mut impl std::io::Write,
) -> Result<String, String> {
    let names: Vec<&str> = accounts.accounts.iter().map(|a| a.name.as_str()).collect();
    if names.is_empty() {
        return Err(format!(
            "swarm: no {} accounts; add one in Orca",
            accounts.provider
        ));
    }
    let width = names.iter().map(|n| n.len()).max().unwrap_or(0);
    let write = |out: &mut dyn std::io::Write, text: String| {
        out.write_all(text.as_bytes()).map_err(|e| e.to_string())
    };
    for (index, account) in accounts.accounts.iter().enumerate() {
        let left = match (&account.auth_state, account.remaining_pct) {
            (swarm::profiles::AuthState::SignedIn, Some(pct)) => format!("{pct}% left"),
            (swarm::profiles::AuthState::SignedIn, None) => "usage unknown".into(),
            _ => "signed out".into(),
        };
        write(
            out,
            format!(
                "{:>2}) {:width$}  {:28}  {left}\n",
                index + 1,
                account.name,
                account.email.as_deref().unwrap_or("")
            ),
        )?;
    }
    write(out, format!("Account [1-{}, Enter = auto]: ", names.len()))?;
    out.flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    input.read_line(&mut line).map_err(|e| e.to_string())?;
    let line = line.trim();
    if line.is_empty() {
        return Ok("auto".into());
    }
    match line.parse::<usize>() {
        Ok(n) if (1..=names.len()).contains(&n) => Ok(names[n - 1].into()),
        _ if names.contains(&line) => Ok(line.into()),
        _ => Err(format!("swarm: no account {line:?} in the list")),
    }
}

/// Shows the menu on the terminal, not on stdout, so `accounts pick --json` output stays JSON.
pub(crate) fn ask_account(
    accounts: Result<&swarm::profiles::AccountList, String>,
    model: Option<&str>,
) -> Result<String, String> {
    let accounts = accounts
        .map_err(|error| format!("swarm: {error}"))?
        .for_model(model);
    let tty = std::fs::File::open("/dev/tty")
        .map_err(|_| "swarm: --account menu needs a terminal; name the account instead")?;
    menu_choice(
        &accounts,
        &mut std::io::BufReader::new(tty),
        &mut std::io::stderr(),
    )
}

pub(crate) fn select_account(
    provider: Provider,
    requested: &str,
    model: Option<&str>,
    min_usage_left_pct: u8,
    accounts: Result<&swarm::profiles::AccountList, String>,
) -> Result<Option<swarm::profiles::Account>, String> {
    let mut accounts = accounts.map(|accounts| accounts.for_model(model));
    if requested == "auto"
        && let Ok(accounts) = &mut accounts
    {
        accounts.auto = swarm::profiles::pick_auto(
            &accounts.accounts,
            accounts.current_home.as_deref(),
            model,
            min_usage_left_pct,
        )
        .map_err(|error| format!("swarm: {error}"))?;
    }

    // A signed-out account the owner names still opens the CLI, so its own login can sign it in.
    if requested != "auto"
        && let Ok(list) = &accounts
        && let Some(account) = list.accounts.iter().find(|account| {
            account.name == requested
                && account.auth_state == swarm::profiles::AuthState::SignedOut
                // A free account falls through to `resolve_account`, which refuses it.
                && !account.is_free_plan()
        })
    {
        eprintln!(
            "swarm: {} account {requested} is signed out; sign in from the CLI",
            provider.id()
        );
        return Ok(Some(account.clone()));
    }

    // With no paid pick, `auto` falls back to the CLI's own login, which may be a free account.
    let own_login_refusal = accounts
        .as_ref()
        .ok()
        .and_then(swarm::profiles::AccountList::own_login_refusal);

    match accounts
        .and_then(|accounts| swarm::profiles::resolve_account(&accounts, requested).cloned())
    {
        Ok(account) => Ok(Some(account)),
        Err(error)
            if requested == "auto"
                && let Some(refusal) = own_login_refusal =>
        {
            Err(format!(
                "swarm: {error}, and the {} CLI's own login: {refusal}",
                provider.id()
            ))
        }
        Err(error) if requested == "auto" => {
            eprintln!("swarm: {error}; {} uses its own login", provider.id());
            Ok(None)
        }
        Err(error) => Err(format!("swarm: {error}")),
    }
}

pub(crate) fn run_cli(provider: Provider, requested: &str, extra: &[String]) -> CliResult {
    use std::os::unix::process::CommandExt;
    let accounts = pick_accounts(
        provider,
        account_pick_deadline(),
        matches!(requested, "auto" | "menu"),
    );
    let chosen;
    let requested = if requested == "menu" {
        chosen = ask_account(
            accounts.as_ref().map_err(Clone::clone),
            swarm::bus::command_model(extra),
        )?;
        chosen.as_str()
    } else {
        requested
    };
    let account = select_account(
        provider,
        requested,
        swarm::bus::command_model(extra),
        swarm::config::min_usage_left_pct(),
        accounts.as_ref().map_err(Clone::clone),
    )?;
    let mut command = std::process::Command::new(provider.id());
    command.args(extra);
    for key in provider.account_env_keys() {
        command.env_remove(key);
    }
    if let Some(account) = account {
        eprintln!("account {}", account.name);
        command.envs(account.env);
    }
    Err(format!("swarm: cannot run {}: {}", provider.id(), command.exec()).into())
}

/// The account `swarm run` would use, for a shell wrapper such as `pi` that starts the CLI itself.
/// `clear` names the account variables to unset first; `name` is null when the CLI keeps its own
/// login. `keychain_service` names a claude account's Keychain login item, null for codex.
/// `--session ID` or `--last [--all]` picks the Codex account that holds that session.
pub(crate) fn account_pick(args: AccountPickArgs) -> CliResult {
    use swarm::profiles::native::CodexSession;
    let provider = args.provider;
    let session = if args.last {
        Some(CodexSession::Last(
            (!args.all).then(env::current_dir).transpose()?,
        ))
    } else {
        args.session.map(CodexSession::Id)
    };
    if session.is_some() && provider != Provider::Codex {
        return Err("swarm: --session and --last pick only codex accounts".into());
    }

    let mut requested = args.account.unwrap_or_else(|| "auto".into());
    let accounts = pick_accounts(
        provider,
        account_pick_deadline(),
        matches!(requested.as_str(), "auto" | "menu") && session.is_none(),
    )
    .map(|list| list.without(&args.skip));
    if requested == "menu" {
        requested = ask_account(
            accounts.as_ref().map_err(Clone::clone),
            args.model.as_deref(),
        )?;
    }

    if let Some(session) = &session {
        let list = accounts
            .as_ref()
            .map_err(|error| format!("swarm: {error}"))?;
        requested = swarm::profiles::native::codex_session_owner(&list.accounts, session)
            .ok_or(match session {
                CodexSession::Id(id) => format!("swarm: session {id} is not in any codex account"),
                CodexSession::Last(Some(cwd)) => {
                    format!("swarm: no codex session in {}", cwd.display())
                }
                CodexSession::Last(None) => "swarm: no codex session in any account".into(),
            })?
            .name
            .clone();
    }

    let account = select_account(
        provider,
        &requested,
        args.model.as_deref(),
        swarm::config::min_usage_left_pct(),
        accounts.as_ref().map_err(Clone::clone),
    )?;

    print_json(&serde_json::json!({
        "schema": "swarm.account-pick.v1",
        "name": account.as_ref().map(|a| &a.name),
        "home": account.as_ref().map(|a| &a.home),
        "env": account.as_ref().map(|a| a.env.clone()).unwrap_or_default(),
        "clear": provider.account_env_keys(),
        "keychain_service": (provider == Provider::Claude).then(|| {
            swarm::providers::claude_keychain_service(
                account
                    .as_ref()
                    .and_then(|a| a.env.get(swarm::providers::CLAUDE_STORAGE_ENV))
                    .map(String::as_str),
            )
        }),
    }))
}

pub(crate) fn account_login(args: AccountLogin) -> CliResult {
    if swarm::host::is_worker(|name| env::var(name).ok()) {
        return Err("swarm: only the owner or orchestrator can open a login pane".into());
    }
    let (provider, name, expected) = (
        args.provider,
        args.name.as_str(),
        args.revision.revision.as_str(),
    );
    let cwd = args.cwd.map_or_else(env::current_dir, Ok)?;
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err("swarm: --cwd must be an existing absolute directory".into());
    }
    let cwd = std::fs::canonicalize(cwd).map_err(|_| "swarm: --cwd is unavailable")?;
    let deadline = login_adapter_deadline();
    let (entry, revision) = swarm::accounts::register(provider, name, expected)?;
    let root = swarm::paths::root_dir()?;
    let adapter = swarm::adapter::Adapter {
        deadline: Some(deadline),
        ..swarm::adapter::load(&root, &adapter_name())
            .map_err(|_| "swarm: account registered; login pane adapter is unavailable")?
    };
    env::set_current_dir(cwd)?;
    // Eight label characters and a UUID suffix keep the unique attempt ID below 40 bytes.
    let label: String = name
        .chars()
        .take(8)
        .map(|ch| if matches!(ch, '.' | '_') { '-' } else { ch })
        .collect();
    let attempt = uuid::Uuid::now_v7().simple().to_string();
    let pane_name = format!("login-{}-{label}-{}", provider.id(), &attempt[16..]);
    let session = env::var("SWARM_SESSION_ID").unwrap_or_default();

    let home = swarm::paths::home()?;
    let pane = adapter
        .run(
            "spawn",
            &[
                ("agent_id", &pane_name),
                ("session_id", &session),
                ("home", &home),
                ("adapter", &adapter.name),
            ],
        )
        .map_err(|_| "swarm: account registered; cannot open login pane")?;
    if pane.is_empty() || pane.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return Err("swarm: account registered; login pane has no valid ID".into());
    }
    let native_env = provider.identity_env(name, &entry.home.to_string_lossy());
    let mut command = vec!["env".to_string()];
    for key in provider.account_env_keys() {
        command.extend(["-u".into(), key.to_string()]);
    }
    command.push("--".into());
    command.extend(
        native_env
            .iter()
            .map(|(key, value)| format!("{key}={value}")),
    );
    command.extend(
        provider
            .login_argv()
            .ok_or("swarm: native login is unavailable")?
            .iter()
            .map(|arg| arg.to_string()),
    );
    // Keep a failed login and its error text visible; a successful login closes the shell.
    // The leading space keeps the line out of the shell's history, as the spawn line does.
    let text = format!(" {} && exit", swarm::adapter::shell_line(&command));
    if adapter
        .run("ring", &[("pane", &pane), ("text", &text)])
        .is_err()
    {
        // Cleanup also runs after ring exhausts its budget, within the Swift process limit.
        let closer = swarm::adapter::Adapter {
            deadline: Some(swarm::profiles::native::deadline(
                LOGIN_PANE_CLOSE_TIMEOUT_SECONDS,
            )),
            ..adapter
        };
        if closer.run("close", &[("pane", &pane)]).is_err() {
            return Err(format!(
                "swarm: account registered; cannot start native login; pane {pane} stayed open because close failed"
            )
            .into());
        }
        return Err("swarm: account registered; cannot start native login in pane".into());
    }
    print_json(
        &serde_json::json!({"provider":provider.id(), "account":entry.name, "pane":pane, "state":"opened", "revision":revision}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use swarm::profiles::{Account, AccountList, AuthState};

    /// A fresh account `name` with `remaining` percent of its usage left.
    fn account(name: &str, remaining: Option<i64>, auth_state: AuthState) -> Account {
        Account {
            name: name.into(),
            email: Some(format!("{name}@example.com")),
            home: format!("/accounts/{name}"),
            env: Default::default(),
            auth_state,
            usage_state: "fresh".into(),
            usage_source: None,
            remaining_pct: remaining,
            summary: None,
            invalid_home: false,
            fable_spent: false,
            login: None,
            plan: None,
            active: false,
        }
    }

    #[test]
    fn the_account_menu_lists_each_account_and_reads_a_number_a_name_or_enter() {
        let mut list = swarm::profiles::empty_accounts(Provider::Claude);
        list.accounts = vec![
            account("work", Some(87), AuthState::SignedIn),
            account("personal", None, AuthState::SignedOut),
        ];
        let pick = |list: &AccountList, typed: &str| {
            let mut out = Vec::new();
            let choice = menu_choice(list, &mut typed.as_bytes(), &mut out);
            (choice, String::from_utf8(out).unwrap())
        };

        let (choice, shown) = pick(&list, "2\n");
        assert_eq!(choice.unwrap(), "personal");
        assert!(shown.contains(" 1) work      work@example.com"), "{shown}");
        assert!(
            shown.contains("87% left") && shown.contains("signed out"),
            "{shown}"
        );
        assert_eq!(pick(&list, "work\n").0.unwrap(), "work");
        assert_eq!(pick(&list, "\n").0.unwrap(), "auto");
        assert!(pick(&list, "3\n").0.is_err());
        list.accounts.clear();
        assert!(pick(&list, "1\n").0.unwrap_err().contains("in Orca"));
    }

    #[test]
    fn skip_leaves_an_account_out_of_the_automatic_pick() {
        let mut list = swarm::profiles::empty_accounts(Provider::Claude);
        for (name, pct) in [("work", 80), ("spare", 40)] {
            list.accounts
                .push(account(name, Some(pct), AuthState::SignedIn));
            // select_account reads the usage from the meters, as a loaded list holds them.
            list.meters.push(swarm::profiles::UsageMeter {
                provider: Provider::Claude.into(),
                account: Some(name.into()),
                label: name.into(),
                window: Some("5h".into()),
                window_minutes: None,
                used_pct: Some(100 - pct),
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
            });
        }

        let auto = |skip: &[&str]| {
            let skip: Vec<String> = skip.iter().map(|name| name.to_string()).collect();
            let list = list.clone().without(&skip);
            select_account(Provider::Claude, "auto", None, 10, Ok(&list))
                .unwrap()
                .map(|account| account.name)
        };

        // A spent account can still show usage left, so only the skip keeps it out.
        for (skip, picked) in [
            (&[][..], Some("work")),
            (&["work"][..], Some("spare")),
            (&["work", "spare"][..], None),
        ] {
            assert_eq!(auto(skip).as_deref(), picked, "{skip:?}");
        }
    }

    #[test]
    fn naming_a_free_plan_account_is_refused_before_a_pane_opens() {
        let mut list = swarm::profiles::empty_accounts(Provider::Codex);
        list.accounts = vec![account("merlin-in", Some(100), AuthState::SignedIn)];
        list.accounts[0].plan = Some("free".into());
        let named = |list: &AccountList| {
            select_account(Provider::Codex, "merlin-in", None, 10, Ok(list))
                .map(|account| account.map(|account| account.name))
        };
        let refusal = "swarm: account merlin-in is on the free Codex plan; Swarm does not use free accounts. If you upgraded it, run `CODEX_HOME='/accounts/merlin-in' codex login` once to refresh the plan";
        assert_eq!(named(&list), Err(refusal.into()));
        list.accounts[0].auth_state = AuthState::SignedOut;
        assert_eq!(named(&list), Err(refusal.into()));
        list.accounts[0].plan = None;
        assert_eq!(named(&list), Ok(Some("merlin-in".into())));
    }

    #[test]
    fn routing_ignores_the_unknown_usage_of_the_own_login_beside_an_orca_account() {
        let left = |list: &AccountList, only: Option<&str>| {
            super::super::roles::account_states(list, only, None)
                .unwrap()
                .iter()
                .map(|state| state.remaining_pct)
                .collect::<Vec<_>>()
        };
        let mut list = swarm::profiles::empty_accounts(Provider::Claude);
        list.accounts = vec![
            account("system", None, AuthState::SignedIn),
            account("work", Some(1), AuthState::SignedIn),
        ];

        assert_eq!(left(&list, None), [Some(1)]);
        assert_eq!(left(&list, Some("system")), [None]);
        list.accounts.pop();
        assert_eq!(left(&list, None), [None]);
    }

    #[test]
    fn auto_refuses_a_free_own_login_and_routing_ignores_free_usage() {
        let mut list = swarm::profiles::empty_accounts(Provider::Codex);
        list.accounts = vec![account("merlin-in", Some(100), AuthState::SignedIn)];
        list.accounts[0].plan = Some("free".into());
        // The own login's plan holds even when a skip or a merge hides the default home's row.
        list.default_plan = Some("free".into());
        list.free_claim_homes
            .insert("system".into(), "/home/.codex".into());
        list.current_home = Some("/accounts/merlin-in".into());

        let error = select_account(Provider::Codex, "auto", None, 10, Ok(&list)).unwrap_err();
        assert!(
            error.contains("own login: account system is on the free Codex plan"),
            "{error}"
        );
        assert_eq!(
            super::super::roles::account_states(&list, None, None).map(|rows| rows.len()),
            Some(0)
        );
        assert!(super::super::roles::free_own_login_skip(&list, None, 10).is_some());

        list.accounts[0].plan = None;
        assert_eq!(
            super::super::roles::free_own_login_skip(&list, None, 10),
            None
        );
        list.default_plan = None;
        assert_eq!(
            select_account(Provider::Codex, "auto", None, 10, Ok(&list))
                .map(|account| account.map(|account| account.name)),
            Ok(Some("merlin-in".into()))
        );
    }
}
