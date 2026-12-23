// Usage cache reads, normalization, and refresh.
use super::*;

pub fn now_seconds() -> i64 {
    crate::now() as i64
}

fn resolved_parent(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(path) = std::fs::canonicalize(path) {
        return path;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolved_parent(parent).join(name),
        _ => path.to_path_buf(),
    }
}

pub(super) fn cache_path(provider: Provider) -> Result<std::path::PathBuf, String> {
    let root = std::path::PathBuf::from(crate::paths::home().map_err(|error| error.to_string())?)
        .join(".swarm");
    let resolved_root = resolved_parent(&root);
    let home = std::path::PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?);
    // Every account home is the CLI's own, one a variable names, or one inside Orca's data folder;
    // a refresh also checks each account's home (`refresh_accounts`).
    let homes = [
        home.join(".codex"),
        home.join(".claude"),
        crate::orca::user_data(),
    ]
    .into_iter()
    .chain(
        ["CODEX_HOME", "CLAUDE_CONFIG_DIR"]
            .into_iter()
            .filter_map(std::env::var_os)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from),
    );
    for path in homes {
        if resolved_root.starts_with(resolved_parent(&path)) {
            return Err("Swarm usage cache must be outside provider homes".into());
        }
    }
    crate::paths::root_dir()
        .map(|root| root.join(format!("{provider}-usage.json")))
        .map_err(|error| error.to_string())
}

fn source_for(provider: Provider, state: &str) -> Option<String> {
    match (provider, state) {
        (_, "no_source") => None,
        (Provider::Codex, _) => Some("codex_app_server".into()),
        (Provider::Claude, _) => Some("claude_api".into()),
        (Provider::Agy, _) => Some("agy_cli".into()),
        (Provider::Pi, _) => None,
    }
}

pub(super) fn status_meter(
    provider: Provider,
    account: Option<&Account>,
    state: &str,
    code: ReasonCode,
    text: Option<&str>,
) -> UsageMeter {
    let mut meter = UsageMeter {
        provider: provider.into(),
        account: account.map(|account| account.name.clone()),
        label: account
            .map(|account| account.name.clone())
            .unwrap_or_else(|| provider.to_string()),
        window: None,
        window_minutes: None,
        used_pct: None,
        reset_time_seconds: None,
        state: state.into(),
        source: source_for(provider, state),
        reason: None,
        reason_code: None,
        as_of_seconds: None,
        reset_credits: None,
        plan: None,
        email: None,
        active: account.is_some_and(|account| account.active),
    };
    meter.set_reason(code, text);
    meter
}

/// Read cached quota values; native identity calls share this deadline. AGY usage is Orca's own
/// reading, from the same Orca account list.
pub fn read(deadline: Instant) -> Result<Usage, String> {
    let now = now_seconds();
    let codex = crate::profiles::native::identities(Provider::Codex, deadline)?;
    let claude = crate::profiles::native::identities(Provider::Claude, deadline)?;
    // The identity read above already took Orca's account list, so this is the same reply.
    let snapshot = crate::orca::snapshot(deadline);
    let mut meters = Vec::new();
    for list in [&codex, &claude] {
        let mut read = for_accounts(list, now)?;
        if let Ok(snapshot) = &snapshot {
            read = super::orca_reads::with_orca(list.provider, &list.accounts, read, snapshot, now);
        }
        meters.extend(fold_twins(&emails(&list.accounts), read));
    }
    meters.extend(crate::orca::agy_usage(snapshot.as_ref(), now));
    Ok(Usage { meters })
}

/// Each account's sign-in email, lowercased, for the accounts that have one.
fn emails(accounts: &[Account]) -> Vec<(String, String)> {
    accounts
        .iter()
        .filter_map(|account| Some((account.name.clone(), normalized_email(account)?)))
        .collect()
}

fn normalized_email(account: &Account) -> Option<String> {
    let email = account.email.as_deref()?.trim();
    (!email.is_empty()).then(|| email.to_lowercase())
}

/// Two accounts of one provider that sign in with one email are one account, so the meters show it
/// once: the account Orca uses next wins, so its dot stays on its own usage, then one with a fresh
/// reading, then one with any reading, then the one not named `system` (an Orca account), then the
/// first.
pub(super) fn fold_twins(emails: &[(String, String)], meters: Vec<UsageMeter>) -> Vec<UsageMeter> {
    let reads = |name: &str, fresh: bool| {
        meters.iter().any(|meter| {
            meter.account.as_deref() == Some(name)
                && meter.used_pct.is_some()
                && (!fresh || meter.state == "fresh")
        })
    };
    let active = |name: &str| {
        meters
            .iter()
            .any(|meter| meter.account.as_deref() == Some(name) && meter.active)
    };
    let mut dropped = Vec::new();
    for (name, email) in emails {
        let twins: Vec<&str> = emails
            .iter()
            .filter(|(_, other)| other == email)
            .map(|(name, _)| name.as_str())
            .collect();
        let keep = twins
            .iter()
            .find(|twin| active(twin))
            .or_else(|| twins.iter().find(|twin| reads(twin, true)))
            .or_else(|| twins.iter().find(|twin| reads(twin, false)))
            .or_else(|| twins.iter().find(|twin| **twin != crate::orca::SYSTEM))
            .unwrap_or(&twins[0]);
        if name != keep {
            dropped.push(name.clone());
        }
    }
    meters
        .into_iter()
        .filter(|meter| {
            meter
                .account
                .as_ref()
                .is_none_or(|name| !dropped.contains(name))
        })
        .collect()
}

pub(crate) fn for_accounts(list: &AccountList, now: i64) -> Result<Vec<UsageMeter>, String> {
    Ok(cached_accounts(list.provider, &list.accounts, now))
}

fn login_digest(account: &Account) -> Option<String> {
    use sha2::{Digest, Sha256};
    if account.auth_state != AuthState::SignedIn {
        return None;
    }
    // A Claude home whose shared config names another account has no email; its keychain login
    // still names who signed in.
    normalized_email(account)
        .or_else(|| account.login.clone())
        .map(|key| format!("{:x}", Sha256::digest(key)))
}

fn cached_accounts(provider: Provider, accounts: &[Account], now: i64) -> Vec<UsageMeter> {
    let stored = match cache_path(provider) {
        Err(_) => Err("refused cache"),
        Ok(path) => match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<Cache>(&bytes)
                .map(Some)
                .map_err(|_| "invalid cache"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err("unavailable cache"),
        },
    };
    meters_from_cache(provider, accounts, now, stored)
}

fn meters_from_cache(
    provider: Provider,
    accounts: &[Account],
    now: i64,
    stored: Result<Option<Cache>, &str>,
) -> Vec<UsageMeter> {
    let mut meters = Vec::new();
    for account in accounts {
        if account.usage_state == "no_source" {
            meters.push(status_meter(
                provider,
                Some(account),
                "no_source",
                ReasonCode::NoSource,
                if account.invalid_home() {
                    account.summary.as_deref()
                } else {
                    Some("API-key mode has no plan-quota source")
                },
            ));
            continue;
        }
        let Ok(cache) = &stored else {
            meters.push(status_meter(
                provider,
                Some(account),
                "failed",
                ReasonCode::ReadFailed,
                Some("Usage cache is unavailable"),
            ));
            continue;
        };
        if account.auth_state == AuthState::SignedOut {
            meters.push(status_meter(
                provider,
                Some(account),
                "missing",
                ReasonCode::NoCredentials,
                None,
            ));
            continue;
        }
        if provider == Provider::Codex
            && account.auth_state == AuthState::Unavailable
            && cache.as_ref().is_some_and(|cache| {
                cache.accounts.iter().any(|entry| {
                    entry.home == account.home
                        && entry.identity.is_none()
                        && matches!(
                            entry.meters.as_slice(),
                            [meter] if meter.state == "no_source"
                                && meter.reason_code == Some(ReasonCode::NoSource)
                                && meter.used_pct.is_none()
                        )
                })
            })
        {
            meters.push(status_meter(
                provider,
                Some(account),
                "no_source",
                ReasonCode::NoSource,
                Some("API-key mode has no plan-quota source"),
            ));
            continue;
        }

        let identity = login_digest(account);
        let entry = identity.as_ref().and_then(|identity| {
            cache.as_ref()?.accounts.iter().find(|entry| {
                entry.home == account.home
                    && entry.identity.as_ref() == Some(identity)
                    && !entry.meters.is_empty()
            })
        });

        if let Some(entry) = entry {
            meters.extend(entry.meters.iter().map(|meter| {
                let mut meter = meter.clone();
                meter.provider = provider.into();
                meter.account = Some(account.name.clone());
                meter.label = account.name.clone();
                meter.active = account.active;

                normalize_meter(&meter, now)
            }));
        } else {
            meters.push(status_meter(
                provider,
                Some(account),
                "missing",
                ReasonCode::NoCachedUsage,
                identity
                    .is_none()
                    .then_some("Usage unknown: sign-in identity unavailable"),
            ));
        }
    }
    meters
}

pub(crate) fn normalize_meter(stored: &UsageMeter, now: i64) -> UsageMeter {
    let mut meter = stored.clone();
    meter.source = meter
        .provider
        .known()
        .and_then(|provider| source_for(provider, &meter.state));
    let invalid_value = stored
        .used_pct
        .is_some_and(|percent| !(0..=100).contains(&percent))
        || stored.window_minutes.is_some_and(|minutes| minutes <= 0)
        || stored
            .reset_time_seconds
            .is_some_and(|time| !(0..=MAX_RESET_SECONDS).contains(&time));
    if !matches!(stored.state.as_str(), "fresh" | "stale")
        || stored.used_pct.is_none()
        || invalid_value
    {
        meter.state = match stored.state.as_str() {
            "missing" | "no_source" if !invalid_value => stored.state.clone(),
            _ => "failed".into(),
        };
        meter.used_pct = None;
        meter.window_minutes = meter.window_minutes.filter(|minutes| *minutes > 0);
        meter.reset_time_seconds = None;
        meter.as_of_seconds = None;
        meter.reset_credits = None;
        // The app acts on these codes, so a cached read must keep them.
        let code = match (meter.state.as_str(), stored.reason_code) {
            ("missing", Some(code @ (ReasonCode::NoCredentials | ReasonCode::NoQuotaWindows))) => {
                code
            }
            ("missing", _) => ReasonCode::NoCachedUsage,
            ("no_source", _) => ReasonCode::NoSource,
            (_, Some(code @ (ReasonCode::ReloginRequired | ReasonCode::TokenExpired))) => code,
            _ => ReasonCode::ReadFailed,
        };
        meter.set_reason(code, None);
        return meter;
    }
    // A credit that expired since the read is gone, and the count drops with it.
    if let Some(credits) = &mut meter.reset_credits
        && let Some(list) = &mut credits.expiry_time_seconds
    {
        let before = list.len();
        list.retain(|at| at.is_none_or(|at| at > now));
        credits.available = (credits.available - (before - list.len()) as i64).max(0);
    }
    // Either half of the pair means a failed refresh kept this reading, so the pair stays whole.
    if stored.reason.is_some() || stored.reason_code.is_some() {
        meter.set_reason(ReasonCode::RefreshFailed, None);
    }
    if meter
        .as_of_seconds
        .is_none_or(|time| time < 0 || time > now || now - time > MAX_AGE_SECONDS)
    {
        meter.state = "stale".into();
        meter.as_of_seconds = meter
            .as_of_seconds
            .filter(|time| *time >= 0 && *time <= now);
    }
    meter
}

pub(super) fn write_cache(path: &std::path::Path, cache: &Cache) -> Result<(), String> {
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::now_v7()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|_| "Cannot write usage cache")?;
    let written = serde_json::to_writer(&mut file, cache)
        .map_err(|_| "Cannot encode usage cache")
        .and_then(|_| file.flush().map_err(|_| "Cannot flush usage cache"))
        .and_then(|_| file.sync_all().map_err(|_| "Cannot sync usage cache"))
        .and_then(|_| std::fs::rename(&temporary, path).map_err(|_| "Cannot replace usage cache"));
    if written.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    written.map_err(String::from)
}

mod refresh;
pub use refresh::{refresh_claude, refresh_codex, refresh_if_old};

#[cfg(test)]
mod tests;
