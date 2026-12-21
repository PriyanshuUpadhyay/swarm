use super::{Account, AccountList, AuthState};
use crate::providers::Provider;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum NativeReadError {
    CliUnavailable,
    Failed(String),
}

impl std::fmt::Display for NativeReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CliUnavailable => formatter.write_str("provider CLI is unavailable"),
            Self::Failed(message) => formatter.write_str(message),
        }
    }
}

impl From<&str> for NativeReadError {
    fn from(message: &str) -> Self {
        Self::Failed(message.into())
    }
}

impl From<String> for NativeReadError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

impl From<NativeReadError> for String {
    fn from(error: NativeReadError) -> Self {
        error.to_string()
    }
}

fn resolved(path: PathBuf) -> PathBuf {
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// A Codex session that a pick follows: one id, or the newest session started in a folder (None:
/// in any folder).
pub enum CodexSession {
    Id(String),
    Last(Option<PathBuf>),
}

/// The account whose home holds the session. Codex keeps each session inside one home, so
/// `resume`, `fork` and the other session commands work only with that account. A rollout is
/// `rollout-<YYYY-MM-DDThh-mm-ss>-<uuid>.jsonl` under `sessions/<y>/<m>/<d>/`; an id also matches
/// one that Codex moved to `archived_sessions/`.
pub fn codex_session_owner<'a>(
    accounts: &'a [Account],
    session: &CodexSession,
) -> Option<&'a Account> {
    match session {
        CodexSession::Id(wanted) => codex_rollout(accounts, wanted).map(|(account, _)| account),
        CodexSession::Last(cwd) => {
            let mut rollouts = rollouts(accounts, false);
            rollouts.sort_by(|left, right| right.0.cmp(&left.0));
            let cwd = cwd.clone().map(resolved);
            rollouts
                .into_iter()
                .find(|(_, _, path, _)| {
                    cwd.as_ref().is_none_or(|cwd| {
                        rollout_cwd(path).is_some_and(|dir| resolved(dir) == *cwd)
                    })
                })
                .map(|(.., account)| account)
        }
    }
}

/// The rollout of session `id` and the account whose home holds it. A chat moved to another
/// account leaves a copy in each home it ran in, so the copy written last is the chat.
pub fn codex_rollout<'a>(accounts: &'a [Account], id: &str) -> Option<(&'a Account, PathBuf)> {
    let modified = |path: &Path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    };
    rollouts(accounts, true)
        .into_iter()
        .filter(|(_, found, _, _)| *found == id.to_ascii_lowercase())
        .max_by_key(|(_, _, path, _)| modified(path))
        .map(|(_, _, path, account)| (account, path))
}

/// Each rollout in the accounts' homes: its start time, its id, its path, and its account.
fn rollouts(accounts: &[Account], archived: bool) -> Vec<(String, String, PathBuf, &Account)> {
    let entries = |dir: PathBuf| -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect()
    };
    let mut rollouts = Vec::new();
    for account in accounts {
        let home = Path::new(&account.home);
        let mut files: Vec<_> = entries(home.join("sessions"))
            .into_iter()
            .flat_map(entries)
            .flat_map(entries)
            .flat_map(entries)
            .collect();
        if archived {
            files.extend(entries(home.join("archived_sessions")));
        }
        rollouts.extend(files.into_iter().filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            let rest = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
            let (started, id) = rest.split_at_checked(19)?;
            let id = id.strip_prefix('-').filter(|id| id.len() == 36)?;
            uuid::Uuid::parse_str(id).ok()?;
            Some((started.to_string(), id.to_ascii_lowercase(), path, account))
        }));
    }
    rollouts
}

/// A rollout's first line, the `session_meta` record.
pub fn rollout_meta(path: &Path) -> Option<Value> {
    let mut line = String::new();
    BufReader::new(std::fs::File::open(path).ok()?)
        .read_line(&mut line)
        .ok()?;
    serde_json::from_str(&line).ok()
}

/// The folder a rollout's session started in, from its first line, the `session_meta` record.
fn rollout_cwd(path: &Path) -> Option<PathBuf> {
    let meta = rollout_meta(path)?;
    (meta["type"] == "session_meta")
        .then(|| meta["payload"]["cwd"].as_str().map(PathBuf::from))
        .flatten()
}

pub struct Discovery {
    pub homes: Vec<(String, PathBuf)>,
    pub current: PathBuf,
    pub skipped: Vec<(String, PathBuf)>,
}

pub fn discover(provider: Provider, home: &Path, active: Option<PathBuf>) -> Discovery {
    let default = home.join(match provider {
        Provider::Codex => ".codex",
        _ => ".claude",
    });
    let current = resolved(active.clone().unwrap_or_else(|| default.clone()));
    let mut candidates = vec![("default".to_string(), default)];
    let mut skipped = Vec::new();
    let directory = match provider {
        Provider::Codex => home.to_path_buf(),
        _ => home.join(".claude/.profiles"),
    };
    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let name = match provider {
                Provider::Codex => name.strip_prefix(".codex-").map(str::to_string),
                _ => (!name.starts_with('.')).then_some(name),
            };
            if let Some(name) = name {
                if crate::config::valid_account_name(&name) {
                    candidates.push((name, entry.path()));
                } else {
                    skipped.push((name, entry.path()));
                }
            }
        }
    }
    candidates.sort_by_key(|(name, path)| {
        (
            name != "default",
            resolved(path.clone()) != *path,
            name.clone(),
        )
    });
    // A named native home keeps its name when it is also the active home.
    if let Some(active) = active
        && !candidates
            .iter()
            .chain(&skipped)
            .any(|(_, path)| resolved(path.clone()) == current)
    {
        candidates.push(("current".into(), active));
    }
    let mut seen = BTreeSet::new();
    let homes = candidates
        .into_iter()
        .filter_map(|(name, path)| {
            let path = resolved(path);
            seen.insert(path.clone()).then_some((name, path))
        })
        .collect();
    Discovery {
        homes,
        current,
        skipped,
    }
}

/// The account variables a chat launched on account `name` got, from Orca's account list.
pub fn launch_env(provider: Provider, name: &str) -> Result<BTreeMap<String, String>, String> {
    let snapshot = crate::orca::snapshot(deadline(10))?;
    crate::orca::accounts(&snapshot, provider)
        .into_iter()
        .find(|account| account.name == name)
        .map(|account| provider.launch_env(&account.name, &account.home.to_string_lossy()))
        .ok_or_else(|| format!("unknown {} account {name}", provider.id()))
}

pub fn load(provider: Provider, deadline: Instant) -> Result<AccountList, String> {
    load_inner(provider, deadline, true)
}

pub(crate) fn identities(provider: Provider, deadline: Instant) -> Result<AccountList, String> {
    load_inner(provider, deadline, false)
}

fn load_inner(
    provider: Provider,
    deadline: Instant,
    include_usage: bool,
) -> Result<AccountList, String> {
    let mut list = super::empty_accounts(provider);
    if !provider.has_accounts() {
        return Ok(list);
    }
    // `accounts login` and `accounts reset` check this revision of swarm's own registry.
    list.revision = crate::accounts::revision()?;
    list.source = Some("orca".into());
    // The accounts are the ones Orca manages (ADR 0190). With no answer from Orca the read fails:
    // a refresh then writes no cache, and the HUD keeps its last good rows with the error.
    let orca = crate::orca::accounts(&crate::orca::snapshot(deadline)?, provider);
    list.state = "ready".into();
    list.current_home = orca
        .iter()
        .find(|account| account.active)
        .map(|account| account.home.to_string_lossy().into_owned());
    // Each read starts the CLI, which takes about a second, so the homes are read at once: in a row,
    // every home after the first few would pass the shared deadline.
    let homes: Vec<_> = orca
        .iter()
        .map(|account| {
            (
                account.name.clone(),
                account.home.to_string_lossy().into_owned(),
            )
        })
        .collect();
    // An Orca Codex home with no `auth.json` is signed out; Codex is not started to learn it.
    let signed_out: Vec<bool> = orca
        .iter()
        .map(|account| {
            provider == Provider::Codex
                && !account.system
                && !account.home.join("auth.json").is_file()
        })
        .collect();
    let identities: Vec<_> = std::thread::scope(|scope| {
        let reads: Vec<_> = homes
            .iter()
            .zip(&signed_out)
            .map(|((name, path), signed_out)| {
                let identity_env = provider.identity_env(name, path);
                scope.spawn(move || match provider {
                    Provider::Codex if *signed_out => Ok(Identity {
                        auth_state: AuthState::SignedOut,
                        email: None,
                        api_key: false,
                        login: None,
                        plan: None,
                    }),
                    Provider::Codex => match codex_file_identity(Path::new(path)) {
                        Some(identity) => Ok(identity),
                        None => AppServer::start(&identity_env, deadline)
                            .and_then(|mut server| {
                                server.request(2, "account/read", json!({"refreshToken":false}))
                            })
                            .and_then(|result| {
                                // account/read names no workspace, so the login's workspace id comes
                                // from the home's auth.json. A login kept in the keychain has none
                                // and is never taken as a copy.
                                let login = std::fs::read(Path::new(path).join("auth.json"))
                                    .ok()
                                    .and_then(|auth| serde_json::from_slice::<Value>(&auth).ok())
                                    .and_then(|auth| {
                                        auth["tokens"]["account_id"].as_str().map(str::to_string)
                                    });
                                codex_identity(&result)
                                    .map(|identity| Identity { login, ..identity })
                                    .map_err(NativeReadError::from)
                            }),
                    },
                    _ => claude_identity(name, path, &identity_env, deadline).map(
                        |(auth_state, email, login)| Identity {
                            auth_state,
                            email,
                            api_key: false,
                            login,
                            plan: None,
                        },
                    ),
                })
            })
            .collect();
        reads
            .into_iter()
            .map(|read| read.join().expect("an account read panicked"))
            .collect()
    });
    // One login signed in from two homes is one account. The CLI's own home, `system`, gives way to
    // an Orca account; else the first name stays.
    let login = |identity: &Result<Identity, NativeReadError>| match identity {
        Ok(Identity {
            auth_state: AuthState::SignedIn,
            email: Some(email),
            login: Some(login),
            ..
        }) => Some((email.clone(), login.clone())),
        _ => None,
    };
    let alias = |name: &str| name == crate::orca::SYSTEM;
    let keep: Vec<bool> = (0..homes.len())
        .map(|i| {
            let Some(own) = login(&identities[i]) else {
                return true;
            };
            !(0..homes.len()).any(|j| {
                j != i
                    && login(&identities[j]).as_ref() == Some(&own)
                    && (alias(&homes[j].0), j) < (alias(&homes[i].0), i)
            })
        })
        .collect();

    // Homes of one login share one plan. A known free claim wins over an older pro claim, so a
    // merge never makes a free login usable; else the home's own claim, else another home's.
    let plan_of = |identity: &Result<Identity, NativeReadError>| {
        identity
            .as_ref()
            .ok()
            .and_then(|identity| identity.plan.clone())
    };
    let free_at = |j: usize| super::is_free(plan_of(&identities[j]).as_deref());

    let plans: Vec<Option<String>> = (0..homes.len())
        .map(|i| {
            let same: Vec<usize> = match login(&identities[i]) {
                Some(own) => (0..homes.len())
                    .filter(|&j| login(&identities[j]).as_ref() == Some(&own))
                    .collect(),
                None => vec![i],
            };

            // The refusal names the home that holds the free claim, so its re-login clears it.
            if let Some(j) = std::iter::once(i)
                .chain(same.iter().copied())
                .find(|&j| free_at(j))
            {
                list.free_claim_homes
                    .insert(homes[i].0.clone(), homes[j].1.clone());
                return plan_of(&identities[j]);
            }
            plan_of(&identities[i]).or_else(|| same.iter().find_map(|&j| plan_of(&identities[j])))
        })
        .collect();

    list.default_plan = homes
        .iter()
        .position(|(name, _)| name == crate::orca::SYSTEM)
        .and_then(|i| plans[i].clone());

    // A dropped twin hands its active mark to the account that stays.
    let active: Vec<bool> = (0..homes.len())
        .map(|i| {
            orca[i].active
                || login(&identities[i]).is_some_and(|own| {
                    (0..homes.len()).any(|j| {
                        !keep[j] && orca[j].active && login(&identities[j]).as_ref() == Some(&own)
                    })
                })
        })
        .collect();
    let orca_emails: Vec<_> = orca.into_iter().map(|account| account.email).collect();

    for ((((((name, path), identity), keep), merged_plan), active), orca_email) in homes
        .into_iter()
        .zip(identities)
        .zip(keep)
        .zip(plans)
        .zip(active)
        .zip(orca_emails)
    {
        if !keep {
            continue;
        }
        let env = provider.launch_env(&name, &path);
        if matches!(identity, Err(NativeReadError::CliUnavailable)) {
            list.state = "unavailable".into();
        }
        let Identity {
            auth_state,
            email,
            api_key,
            login,
            ..
        } = identity.unwrap_or(Identity {
            auth_state: AuthState::Unavailable,
            email: None,
            api_key: false,
            login: None,
            plan: None,
        });

        list.accounts.push(Account {
            name,
            email: email.or(orca_email),
            home: path,
            env,
            auth_state,
            remaining_pct: None,
            usage_state: if api_key { "no_source" } else { "missing" }.into(),
            usage_source: (!api_key).then_some(
                match provider {
                    Provider::Codex => "codex_app_server",
                    _ => "claude_api",
                }
                .into(),
            ),
            summary: None,
            invalid_home: false,
            fable_spent: false,
            renewable: false,
            login,
            plan: merged_plan,
            active,
        });
    }
    if include_usage {
        let meters = crate::usage::for_accounts(&list, crate::usage::now_seconds())?;
        super::apply_usage(&mut list, &meters);
    }
    list.accounts
        .sort_by(|left, right| left.name.cmp(&right.name));
    // Only a caller of `load` uses `auto`. A usage read must not read the roles config, which can
    // write its one-time import and warn on each read.
    if include_usage {
        list.auto = super::pick_auto(
            &list.accounts,
            list.current_home.as_deref(),
            None,
            crate::config::min_usage_left_pct(),
        )?;
    }
    Ok(list)
}

/// The sign-in an account read yields: its state, email, whether it is an API key, its workspace
/// login id, and the Codex ChatGPT plan.
struct Identity {
    auth_state: AuthState,
    email: Option<String>,
    api_key: bool,
    login: Option<String>,
    plan: Option<String>,
}

mod claude;
mod codex;
#[cfg(test)]
mod tests;
mod transport;
use claude::claude_identity;
use codex::{codex_file_identity, codex_identity};
pub use transport::{AppServer, read_json};

pub fn deadline(seconds: u64) -> Instant {
    Instant::now() + Duration::from_secs(seconds)
}
