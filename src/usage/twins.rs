// Two Orca accounts of one login have one usage and one name (ADR 0191). The account list, the usage
// output and the automatic pick all take both from here.
use super::orca_reads::{account_meters, reading};
use super::*;
use crate::orca::{OrcaAccount, Snapshot};
use std::cmp::Reverse;

/// For each account, the index of the one its login goes by: itself, or the first account with the
/// same email and organization that Orca could sign in to. The CLI's own home (`system`) gives way
/// to any other. Only Orca's own data decides, since `swarm usage` reads no home's sign-in.
pub(crate) fn kept(
    provider: Provider,
    snapshot: &Snapshot,
    accounts: &[OrcaAccount],
) -> Vec<usize> {
    let limits = snapshot.rate_limits();
    let login = |account: &OrcaAccount| {
        let email = account.email.as_deref()?.to_lowercase();
        Some((email, account.organization.clone()?))
    };

    accounts
        .iter()
        .enumerate()
        .map(|(i, account)| {
            let own = login(account);
            (0..accounts.len())
                .filter(|&j| j == i || (own.is_some() && login(&accounts[j]) == own))
                .min_by_key(|&j| {
                    let twin = &accounts[j];
                    (twin.system, !signed_in(provider, limits, twin), j)
                })
                .unwrap_or(i)
        })
        .collect()
}

/// Orca has read the account: its last read worked, or kept the windows of the one before. Orca keeps
/// none for a signed-out account. An Orca Codex home with no `auth.json` is signed out too.
fn signed_in(provider: Provider, limits: &Value, account: &OrcaAccount) -> bool {
    let read = reading(limits, provider, account).is_some_and(|read| {
        read["status"] == "ok" || !(read["session"].is_null() && read["weekly"].is_null())
    });
    read && (provider != Provider::Codex || account.home.join("auth.json").is_file())
}

/// The meters of every Orca account of `provider`, in Orca's order, each with the best reading of
/// its login. The account list and its pick read these.
pub(crate) fn meters(provider: Provider, snapshot: &Snapshot, now: i64) -> Vec<UsageMeter> {
    of_accounts(provider, snapshot, now, false)
}

/// `meters` to show a person: each login once, `active` when Orca uses any account of it next.
pub(crate) fn shown_meters(provider: Provider, snapshot: &Snapshot, now: i64) -> Vec<UsageMeter> {
    of_accounts(provider, snapshot, now, true)
}

fn of_accounts(provider: Provider, snapshot: &Snapshot, now: i64, once: bool) -> Vec<UsageMeter> {
    let limits = snapshot.rate_limits();
    let accounts = crate::orca::accounts(snapshot, provider);
    let kept = kept(provider, snapshot, &accounts);

    let mut shown = Vec::new();
    for (i, account) in accounts.iter().enumerate() {
        if account.system || (once && kept[i] != i) {
            continue;
        }

        let twins = || (0..accounts.len()).filter(|&j| kept[j] == kept[i]);
        // A signed-out account does not stand for the CLI's own login, which still works.
        let stands = |j: usize| !accounts[j].system || signed_in(provider, limits, account);
        let active = twins().any(|j| accounts[j].active && stands(j));

        let best = twins()
            .filter(|&j| !accounts[j].system)
            .map(|j| {
                account_meters(
                    provider,
                    account,
                    reading(limits, provider, &accounts[j]),
                    now,
                )
            })
            .min_by_key(|rows| {
                let fresh = rows.iter().any(|meter| meter.state == "fresh");
                let read = rows.iter().any(|meter| meter.used_pct.is_some());
                let at = rows.iter().filter_map(|meter| meter.as_of_seconds).max();
                (!fresh, !read, Reverse(at))
            });
        shown.extend(
            best.unwrap_or_default()
                .into_iter()
                .map(|meter| UsageMeter { active, ..meter }),
        );
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::super::orca_reads::tests::{AT, NOW, of, reply, week};
    use super::*;

    const FIRST: &str = "c1aaaaaa-0000-4000-8000-000000000001";
    const THIRD: &str = "c3cccccc-0000-4000-8000-000000000003";

    /// Orca's reply with the fixture's first and third Claude accounts as one login, the third one
    /// next, and an idle reading of each.
    fn twins(first: Value, third: Value) -> Value {
        let mut value = reply(json!({"inactiveClaudeAccounts": [
            {"accountId": FIRST, "rateLimits": first},
            {"accountId": THIRD, "rateLimits": third}]}));
        let claude = &mut value["result"]["claude"];
        claude["activeAccountId"] = json!(THIRD);
        for i in [0, 2] {
            claude["accounts"][i]["organizationUuid"] = json!("o1");
        }
        value
    }

    fn read(used: i64, at: i64) -> Value {
        json!({"status": "ok", "updatedAt": at, "weekly": week(used)})
    }

    #[test]
    fn one_login_has_one_name_and_its_best_reading_in_the_list_and_the_pick() {
        let snapshot = Snapshot::from_value(twins(read(40, AT - 3_600_000), read(100, AT)));

        let shown = shown_meters(Provider::Claude, &snapshot, NOW);
        let ana = of(&shown, "ana.example.com");
        assert_eq!((ana[0].used_pct, ana[0].active), (Some(100), true));
        assert!(of(&shown, "ana.example.com-c3cc").is_empty());

        let every = meters(Provider::Claude, &snapshot, NOW);
        for name in ["ana.example.com", "ana.example.com-c3cc"] {
            assert_eq!(of(&every, name)[0].used_pct, Some(100), "{name}");
        }
    }

    #[test]
    fn a_login_goes_by_its_first_account_that_is_signed_in() {
        let gone = json!({"status": "error", "updatedAt": AT, "session": null, "weekly": null});
        for first in [gone, Value::Null] {
            let snapshot = Snapshot::from_value(twins(first, read(3, AT)));
            let shown = shown_meters(Provider::Claude, &snapshot, NOW);
            assert!(of(&shown, "ana.example.com").is_empty());
            let third = of(&shown, "ana.example.com-c3cc");
            assert_eq!((third[0].used_pct, third[0].active), (Some(3), true));
        }
    }

    #[test]
    fn one_email_in_two_or_unknown_organizations_is_two_logins() {
        for organization in [json!("o2"), Value::Null] {
            let mut value = twins(read(40, AT), read(3, AT));
            value["result"]["claude"]["accounts"][2]["organizationUuid"] = organization;
            let shown = shown_meters(Provider::Claude, &Snapshot::from_value(value), NOW);
            assert_eq!(of(&shown, "ana.example.com")[0].used_pct, Some(40));
            assert_eq!(of(&shown, "ana.example.com-c3cc")[0].used_pct, Some(3));
        }
    }
}
