//! Shared Flow resend eligibility, workspace scoping, and key-parsing policy for reads and writes.

use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(super) const SOURCE_GITHUB_PR: &str = "github_pr";
pub(super) const SOURCE_GITHUB_PR_PREFIX: &str = "github_pr:";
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

pub(super) const LATEST_ARCHIVE_ORDER: &str =
    "ORDER BY archived_unix_secs DESC, event_key DESC LIMIT 1";

pub(super) fn saved_payload_sql(col: &str) -> String {
    format!("{col} != '' AND {col} != '{{}}'")
}

pub(super) fn is_saved_payload(payload_json: &str) -> bool {
    !payload_json.is_empty() && payload_json != "{}"
}

// Single source of truth for in-flight item checks across snapshots and resend guards.
pub(super) fn item_in_flight_status_sql(item_expr: &str, tables: &FlowTables) -> String {
    if !tables.dispatch {
        return "NULL".to_owned();
    }

    let queue = format!(
        "(SELECT CASE WHEN status = 'uncertain' THEN 'uncertain' ELSE 'busy' END \
          FROM dispatch_queue q WHERE q.item_key = {item_expr} \
          ORDER BY (status = 'uncertain') DESC LIMIT 1)"
    );
    if tables.attempts {
        format!(
            "COALESCE({queue}, \
             (SELECT 'busy' FROM dispatch_attempts da WHERE da.resume_item_key = {item_expr} LIMIT 1))"
        )
    } else {
        queue
    }
}

// Fails closed on unconfigured Flow, malformed JSON, or mismatched workspace keys, matching flow_rules.py.
pub(super) fn payload_matches_workspace(
    payload_json: &str,
    active_workspace: Option<(&str, &str)>,
) -> bool {
    let Some((project_cwd, repo)) = active_workspace else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(payload_json) else {
        return false;
    };

    parsed["project_cwd"].as_str() == Some(project_cwd)
        && parsed["repository"].as_str() == Some(repo)
}

pub(super) fn workspace_id(cwd: &str, repo: &str) -> String {
    format!(
        "{:x}",
        Sha256::new()
            .chain_update(cwd.as_bytes())
            .chain_update(b"\0")
            .chain_update(repo.as_bytes())
            .finalize()
    )
}

enum PrScope {
    Unconfigured,
    ExactSuffix(String),
}

pub(super) struct WorkspaceScope<'a> {
    active: Option<(&'a str, &'a str)>,
    pr: PrScope,
}

impl<'a> WorkspaceScope<'a> {
    pub(super) fn resolve(
        conn: &Connection,
        has_meta: bool,
        active: Option<(&'a str, &'a str)>,
    ) -> rusqlite::Result<Self> {
        let pr = match active {
            None | Some((_, "")) => PrScope::Unconfigured,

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

    pub(super) fn is_replayable(
        &self,
        source: &str,
        pr_item_key: Option<&str>,
        pr_number: Option<i64>,
        archived_payload: Option<&str>,
    ) -> bool {
        if source == SOURCE_GITHUB_PR {
            return match (&self.pr, pr_number, pr_item_key) {
                (PrScope::ExactSuffix(suffix), Some(num), Some(item_key)) => {
                    item_key == format!("{SOURCE_GITHUB_PR_PREFIX}{num}{suffix}")
                }
                _ => false,
            };
        }

        archived_payload
            .is_some_and(|p| is_saved_payload(p) && payload_matches_workspace(p, self.active))
    }
}

pub(super) fn github_pr_number_from_key(key: &str) -> Option<i64> {
    let rest = key.strip_prefix(SOURCE_GITHUB_PR_PREFIX)?;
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
