// Two Orca accounts of one login have one usage, so a person sees it once (ADR 0191).
use super::orca_reads::meters;
use super::*;
use crate::orca::{OrcaAccount, Snapshot};

/// `orca_reads::meters` to show a person: accounts of one login show once.
pub(crate) fn shown_meters(provider: Provider, snapshot: &Snapshot, now: i64) -> Vec<UsageMeter> {
    fold_twins(
        &crate::orca::accounts(snapshot, provider),
        &meters(provider, snapshot, now),
    )
}

/// Orca accounts with one email and organization are one login with one usage, so the meters show
/// it once: with its best reading, under the name `swarm accounts` keeps (the first), and active
/// when Orca uses any of them next, or the CLI's own home with that login.
fn fold_twins(accounts: &[OrcaAccount], meters: &[UsageMeter]) -> Vec<UsageMeter> {
    let same = |one: &OrcaAccount, other: &OrcaAccount| {
        let email = |account: &OrcaAccount| account.email.as_deref().map(str::to_lowercase);
        one.id == other.id
            || (one.email.is_some()
                && email(one) == email(other)
                && one.organization == other.organization)
    };
    let rows = |account: &OrcaAccount| -> Vec<&UsageMeter> {
        meters
            .iter()
            .filter(|meter| meter.account.as_deref() == Some(&account.name))
            .collect()
    };

    let mut shown = Vec::new();
    let mut seen: Vec<&OrcaAccount> = Vec::new();
    for first in accounts.iter().filter(|account| !account.system) {
        if seen.iter().any(|before| same(before, first)) {
            continue;
        }
        seen.push(first);

        let twins = || accounts.iter().filter(|other| same(first, other));
        let active = twins().any(|twin| twin.active);
        let best = twins().filter(|twin| !twin.system).min_by_key(|twin| {
            let fresh = rows(twin).iter().any(|meter| meter.state == "fresh");
            let read = rows(twin).iter().any(|meter| meter.used_pct.is_some());
            (!fresh, !read, !twin.active)
        });

        shown.extend(
            rows(best.unwrap_or(first))
                .into_iter()
                .cloned()
                .map(|meter| UsageMeter {
                    account: Some(first.name.clone()),
                    label: first.name.clone(),
                    email: first.email.clone(),
                    active,
                    ..meter
                }),
        );
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reading time of the Orca reading below, in milliseconds; `NOW` is a minute later.
    const AT: i64 = 1_798_000_000_000;
    const NOW: i64 = AT / 1000 + 60;

    #[test]
    fn accounts_of_one_login_show_once_under_the_first_name_with_the_best_reading() {
        // The fixture's first and third Claude accounts have one email; Orca uses the third next.
        let week = json!({"usedPercent": 3, "windowMinutes": 10080, "resetsAt": AT + 86_400_000});
        let fresh = json!({"status": "ok", "updatedAt": AT, "weekly": week});
        let limits = json!({"inactiveClaudeAccounts": [
            {"accountId": "c3cccccc-0000-4000-8000-000000000003", "rateLimits": fresh}]});
        let mut value: Value = serde_json::from_str(crate::orca::ACCOUNTS_FIXTURE).unwrap();
        value["result"]["rateLimits"] = limits;
        value["result"]["claude"]["activeAccountId"] =
            json!("c3cccccc-0000-4000-8000-000000000003");

        let snapshot = |value: &Value| Snapshot::from_value(value.clone());
        let shown = shown_meters(Provider::Claude, &snapshot(&value), NOW);
        let of = |meters: &[UsageMeter], name: &str| -> Vec<UsageMeter> {
            let of_name = |meter: &&UsageMeter| meter.account.as_deref() == Some(name);
            meters.iter().filter(of_name).cloned().collect()
        };
        let ana = of(&shown, "ana.example.com");
        assert_eq!((ana[0].used_pct, ana[0].active), (Some(3), true));
        assert!(of(&shown, "ana.example.com-c3cc").is_empty());

        // The account pick sees each one.
        let every = meters(Provider::Claude, &snapshot(&value), NOW);
        assert_eq!(of(&every, "ana.example.com")[0].state, "missing");

        // The same email in another organization is another login.
        value["result"]["claude"]["accounts"][2]["organizationUuid"] = json!("o2");
        let shown = shown_meters(Provider::Claude, &snapshot(&value), NOW);
        assert_eq!(of(&shown, "ana.example.com")[0].state, "missing");
        assert_eq!(of(&shown, "ana.example.com-c3cc")[0].used_pct, Some(3));
    }
}
