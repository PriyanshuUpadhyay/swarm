// Usage refresh: provider reads under one deadline, then an atomic cache write.
use super::*;

/// Refresh Codex only and atomically replace its nonsecret cache outside provider homes.
/// Every identity and quota request uses the supplied total deadline.
pub fn refresh_codex(deadline: Instant) -> Result<Usage, String> {
    refresh(Provider::Codex, deadline)
}

pub fn refresh_claude(deadline: Instant) -> Result<Usage, String> {
    refresh(Provider::Claude, deadline)
}

/// Refreshes usage for an automatic pick if the cache is missing or older than MAX_AGE_SECONDS,
/// or a signed-in account with a usage source has no reading, such as one with an expired token.
/// None means no refresh was needed or it failed; the pick then uses the cache.
pub fn refresh_if_old(
    provider: Provider,
    accounts: &AccountList,
    deadline: Instant,
) -> Option<Vec<UsageMeter>> {
    let age = std::fs::metadata(cache_path(provider).ok()?)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok());
    if age.is_some_and(|age| age.as_secs() <= MAX_AGE_SECONDS as u64)
        && !accounts.accounts.iter().any(|account| {
            account.auth_state == AuthState::SignedIn
                && !account.invalid_home()
                && account.usage_state != "no_source"
                && !matches!(account.usage_state.as_str(), "fresh" | "stale")
        })
    {
        return None;
    }
    refresh_accounts(provider, accounts.accounts.clone(), deadline)
        .ok()
        .map(|usage| usage.meters)
}

fn refresh(provider: Provider, deadline: Instant) -> Result<Usage, String> {
    // The path check comes before the account read, which creates the swarm home.
    cache_path(provider)?;
    let accounts = crate::profiles::native::identities(provider, deadline)?.accounts;
    // Folded for display only; an automatic pick (refresh_if_old) needs every account's meters.
    let twins = emails(&accounts);
    let mut read = refresh_accounts(provider, accounts.clone(), deadline)?.meters;

    // Emails and plans come from Orca; a fresh provider read is newer than Orca's, so it stays.
    if let Ok(snapshot) = crate::orca::snapshot(deadline) {
        read = super::super::orca_reads::with_orca(
            provider,
            &accounts,
            read,
            &snapshot,
            now_seconds(),
        );
    }

    Ok(Usage {
        meters: fold_twins(&twins, read),
    })
}

fn refresh_accounts(
    provider: Provider,
    accounts: Vec<Account>,
    deadline: Instant,
) -> Result<Usage, String> {
    let path = cache_path(provider)?;
    let previous = cached_accounts(provider, &accounts, now_seconds());
    let resolved_cache = resolved_parent(&path);
    if accounts.iter().any(|account| {
        resolved_cache.starts_with(resolved_parent(std::path::Path::new(&account.home)))
    }) {
        return Err("Swarm usage cache must be outside provider homes".into());
    }
    // Each read starts the CLI or a request, so the accounts are read at once under the deadline.
    let reads: Vec<_> = std::thread::scope(|scope| {
        let reads: Vec<_> = accounts
            .iter()
            .map(|account| {
                scope.spawn(move || match account.auth_state {
                    AuthState::SignedOut => None,
                    _ if provider == Provider::Codex => Some(fresh_codex(account, deadline)),
                    _ => Some(fresh_claude(account, deadline).and_then(|meters| {
                        if meters
                            .iter()
                            .any(|meter| meter.reason_code == Some(ReasonCode::TokenExpired))
                        {
                            let renewed = claude::renew_claude(account, deadline);
                            match fresh_claude(account, deadline) {
                                // A failed renewal can leave no time to read the token again.
                                Err(_) if !renewed => Ok(meters),
                                read => read,
                            }
                        } else {
                            Ok(meters)
                        }
                    })),
                })
            })
            .collect();
        reads
            .into_iter()
            .map(|read| read.join().expect("a usage read panicked"))
            .collect()
    });
    let mut cache = Cache::default();
    let mut meters = Vec::new();
    for (account, read) in accounts.into_iter().zip(reads) {
        let mut account_meters = match read {
            None => vec![status_meter(
                provider,
                Some(&account),
                "missing",
                ReasonCode::NoCredentials,
                None,
            )],
            Some(read) => match read {
                Ok(meters) => meters,
                Err(_) => {
                    let retained: Vec<_> = previous
                        .iter()
                        .filter(|meter| {
                            meter.account.as_deref() == Some(&account.name)
                                && matches!(meter.state.as_str(), "fresh" | "stale" | "failed")
                        })
                        .map(|meter| {
                            let mut meter = meter.clone();
                            if meter.state != "failed" {
                                meter.state = "stale".into();
                                meter.set_reason(ReasonCode::RefreshFailed, None);
                            }
                            meter
                        })
                        .collect();
                    if retained.is_empty() {
                        vec![status_meter(
                            provider,
                            Some(&account),
                            "failed",
                            ReasonCode::ReadFailed,
                            Some(if provider == Provider::Codex {
                                "Codex usage read failed"
                            } else {
                                "Claude usage read failed"
                            }),
                        )]
                    } else {
                        retained
                    }
                }
            },
        };
        for meter in &mut account_meters {
            meter.active = account.active;
        }
        cache.accounts.push(CachedAccount {
            identity: login_digest(&account),
            home: account.home,
            meters: account_meters.clone(),
        });
        meters.extend(account_meters);
    }
    write_cache(&path, &cache)?;
    Ok(Usage { meters })
}
