//! Shared Flow resend eligibility, workspace scoping, and key-parsing policy for reads and writes.

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

pub(super) const RESENDABLE_THREAD_STATUSES: &[&str] = &["start_failed", "ended_empty", "missing"];
pub(super) const RESENDABLE_EXIT_DISPOSITIONS: &[&str] = &["dispatch_failed", "dismissed"];
pub(super) const START_CONFIRMATION_PREFIX: &str = "start_confirmation:";

pub(super) struct FlowTables {
    pub(super) dispatch: bool,
    pub(super) attempts: bool,
    pub(super) archive: bool,
    pub(super) meta: bool,
}

impl FlowTables {
    pub(super) fn probe(conn: &Connection) -> rusqlite::Result<Self> {
        Ok(Self {
            dispatch: conn.table_exists(None, "dispatch_queue")?,
            attempts: conn.table_exists(None, "dispatch_attempts")?,
            archive: conn.table_exists(None, "dispatch_archive")?,
            meta: conn.table_exists(None, "meta")?,
        })
    }
}

pub(super) fn saved_payload_sql(col: &str) -> String {
    format!("{col} != '' AND {col} != '{{}}'")
}

// Single source of truth for in-flight item checks across snapshots and resend guards.
pub(super) fn item_in_flight_status_sql(item_expr: &str, tables: &FlowTables) -> String {
    match (tables.dispatch, tables.attempts) {
        (true, true) => format!(
            "COALESCE(\
               (SELECT CASE WHEN status = 'uncertain' THEN 'uncertain' ELSE 'busy' END \
                FROM dispatch_queue q WHERE q.item_key = {item_expr} \
                ORDER BY (status = 'uncertain') DESC LIMIT 1), \
               (SELECT 'busy' FROM dispatch_attempts da \
                WHERE da.resume_item_key = {item_expr} LIMIT 1)\
             )"
        ),

        (true, false) => format!(
            "(SELECT CASE WHEN status = 'uncertain' THEN 'uncertain' ELSE 'busy' END \
              FROM dispatch_queue q WHERE q.item_key = {item_expr} \
              ORDER BY (status = 'uncertain') DESC LIMIT 1)"
        ),
        _ => "NULL".to_owned(),
    }
}

pub(super) fn payload_matches_workspace(
    payload_json: &str,
    active_workspace: Option<(&str, &str)>,
) -> bool {
    let Some((project_cwd, repo)) = active_workspace else {
        return true;
    };
    // Unparsable legacy payloads are backstopped at dispatch by flow_rules.py workspace verification.
    let Ok(parsed) = serde_json::from_str::<Value>(payload_json) else {
        return true;
    };

    let saved_cwd = parsed["project_cwd"].as_str();
    let saved_repo = parsed["repository"].as_str();
    saved_cwd.is_none_or(|cwd| cwd == project_cwd) && saved_repo.is_none_or(|r| r == repo)
}

pub(super) fn workspace_id(cwd: &str, repo: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(cwd.as_bytes());
    hasher.update(b"\0");
    hasher.update(repo.as_bytes());

    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

enum PrScope {
    Any,
    Unconfigured,
    ExactSuffix(String),
}

pub(super) struct WorkspaceScope<'a> {
    pub(super) active: Option<(&'a str, &'a str)>,
    pr: PrScope,
}

impl<'a> WorkspaceScope<'a> {
    pub(super) fn resolve(
        conn: &Connection,
        has_meta: bool,
        active: Option<(&'a str, &'a str)>,
    ) -> rusqlite::Result<Self> {
        let pr = match active {
            None => PrScope::Any,
            Some((_, "")) => PrScope::Unconfigured,

            Some((cwd, repo)) => {
                let scope = workspace_id(cwd, repo);
                let verified: Option<String> = if has_meta {
                    conn.query_row(
                        "SELECT value FROM meta WHERE key = 'verified_workspace'",
                        [],
                        |row| row.get(0),
                    )
                    .optional()?
                } else {
                    None
                };

                if verified.as_deref() == Some(scope.as_str()) {
                    PrScope::ExactSuffix(String::new())
                } else {
                    PrScope::ExactSuffix(format!("@{scope}"))
                }
            }
        };

        Ok(Self { active, pr })
    }

    pub(super) fn matches_pr(&self, pr_number: i64, item_key: &str) -> bool {
        match &self.pr {
            PrScope::Any => true,
            PrScope::Unconfigured => false,
            PrScope::ExactSuffix(suffix) => item_key == format!("github_pr:{pr_number}{suffix}"),
        }
    }
}

pub(super) fn github_pr_number_from_key(key: &str) -> Option<i64> {
    let rest = key.strip_prefix("github_pr:")?;
    let digits = rest.split([':', '@']).next()?;
    let num: i64 = digits.parse().ok()?;
    (num > 0).then_some(num)
}

pub(super) fn thread_pr_number(github_pr_number: Option<i64>, item_key: &str) -> Option<i64> {
    github_pr_number
        .filter(|&n| n > 0)
        .or_else(|| github_pr_number_from_key(item_key))
}

pub(super) fn github_pr_item_key_from_event_key(event_key: &str) -> Option<String> {
    let (item_key, sha) = event_key.rsplit_once(':')?;
    if sha.is_empty() || github_pr_number_from_key(item_key).is_none() {
        return None;
    }
    Some(item_key.to_owned())
}
