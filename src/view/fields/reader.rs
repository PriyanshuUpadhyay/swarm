//! Refresh and retain the sidebar's workspace facts.

use super::{LineTotals, PrState, WorkspaceFields, github::github_batch, requested_paths};
use crate::view::{
    changes,
    choices::OwnerChoices,
    discovery::{self, command_seconds_left},
    github::{self, LookupError},
    tree::Tree,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

struct GithubStamp {
    at: i64,
    branch: Option<String>,
    merged_head: Option<String>,
}

#[derive(Default)]
pub struct FieldReader {
    pub fields: BTreeMap<String, WorkspaceFields>,
    dirty_at: BTreeMap<String, i64>,
    github_at: BTreeMap<String, GithubStamp>,
    diff_at: BTreeMap<String, (i64, String)>,
    cursor: Option<String>,
    cut_path: Option<String>,
    selected: Option<String>,
}

impl FieldReader {
    pub fn select(&mut self, workspace: Option<&str>) {
        self.selected = workspace.map(str::to_owned);
    }

    /// The field worker owns this cache; a GitHub deadline cut is not a completed read.
    pub fn refresh_fields(&mut self, tree: &Tree, owner: &OwnerChoices, at: i64) -> bool {
        self.refresh_fields_with(
            tree,
            owner,
            at,
            discovery::workspace_dirty,
            github::lookup_for_chip,
            changes::branch_totals,
        )
    }

    pub fn refresh_fields_with(
        &mut self,
        tree: &Tree,
        owner: &OwnerChoices,
        at: i64,
        mut inspect: impl FnMut(&str, Instant) -> Option<usize>,
        mut lookup: impl FnMut(&str, Option<&str>, Instant) -> Result<Option<Vec<Value>>, LookupError>,
        mut totals: impl FnMut(&str, &str, Instant) -> Option<LineTotals>,
    ) -> bool {
        let branches: BTreeMap<_, _> = tree
            .projects
            .iter()
            .flat_map(|p| &p.workspaces)
            .filter(|w| {
                !w.missing && !w.removed && !w.chats.is_empty() && !owner.archived.contains(&w.path)
            })
            .filter_map(|w| Some((w.path.as_str(), w.branch.as_deref()?)))
            .collect();

        let dirty: BTreeSet<_> = requested_paths("dirty", tree, &owner.fields)
            .into_iter()
            .map(str::to_owned)
            .collect();
        let github: BTreeSet<_> = requested_paths("pr", tree, &owner.fields)
            .into_iter()
            .chain(requested_paths("ci", tree, &owner.fields))
            .chain(branches.keys().copied())
            .map(str::to_owned)
            .collect();

        let previous = self.fields.clone();
        let deadline = Instant::now() + github::LOOKUP_TIMEOUT;
        let time_left = || command_seconds_left(deadline).is_some();
        let branch_of = |path: &str| tree.workspace(path).and_then(|(_, w)| w.branch.as_ref());

        self.dirty_at.retain(|path, _| dirty.contains(path));
        self.github_at.retain(|path, stamp| {
            let keep = github.contains(path) && stamp.branch.as_ref() == branch_of(path);
            if !keep && let Some(fields) = self.fields.get_mut(path) {
                fields.pr = None;
                fields.ci = None;
                fields.pr_fact = None;
                fields.pr_choices = None;
            }
            keep
        });

        if self
            .cut_path
            .as_ref()
            .is_some_and(|path| !github.contains(path))
        {
            self.cut_path = None;
        }

        self.diff_at.retain(|path, (_, branch)| {
            let keep = branches.get(path.as_str()).copied() == Some(branch.as_str());
            if !keep && let Some(fields) = self.fields.get_mut(path) {
                fields.diff = None;
            }
            keep
        });

        self.fields
            .retain(|path, _| dirty.contains(path) || github.contains(path));
        if let Some(path) = self.selected.as_deref()
            && let Some(&branch) = branches.get(path)
            && self
                .diff_at
                .get(path)
                .is_none_or(|(last, _)| at - last >= 10)
        {
            self.diff_at.insert(path.into(), (at, branch.into()));
            self.fields.entry(path.into()).or_default().diff = totals(path, branch, deadline);
        }

        let paths: Vec<_> = dirty.union(&github).collect();
        let next = self
            .cursor
            .as_ref()
            .map_or(0, |last| paths.partition_point(|path| *path <= last));

        for path in paths[next..].iter().chain(&paths[..next]).copied() {
            if !time_left() {
                break;
            }

            let branch = branch_of(path);
            let read_dirty =
                dirty.contains(path) && self.dirty_at.get(path).is_none_or(|last| at - last >= 10);
            let read_github = github.contains(path)
                && self
                    .github_at
                    .get(path)
                    .is_none_or(|stamp| at - stamp.at >= 120);

            if read_dirty {
                self.dirty_at.insert(path.clone(), at);
                self.fields.entry(path.clone()).or_default().dirty_count = inspect(path, deadline);
            }

            if read_github {
                let retry = self
                    .cut_path
                    .take_if(|cut| cut.as_str() == path.as_str())
                    .is_some();

                let merged_head = match lookup(path, branch.map(String::as_str), deadline) {
                    Err(LookupError::Deadline(_)) => {
                        if retry {
                            self.cursor = Some(path.clone());
                        } else {
                            self.cut_path = Some(path.clone());
                        }
                        break;
                    }

                    Err(LookupError::CommandFailed { head }) => {
                        let old_head = self
                            .github_at
                            .get(path)
                            .and_then(|stamp| stamp.merged_head.as_deref());
                        match old_head {
                            Some(old) if old == head => Some(head),
                            Some(_) => {
                                if let Some(fields) = self.fields.get_mut(path) {
                                    fields.pr_fact = None;
                                }
                                None
                            }
                            None => None,
                        }
                    }

                    Ok(requests) => {
                        let requests = requests.as_deref().unwrap_or_default();
                        let fields = github_batch(requests);
                        let head = requests
                            .first()
                            .filter(|_| {
                                fields
                                    .pr_fact
                                    .as_ref()
                                    .is_some_and(|pr| pr.state == PrState::Merged)
                            })
                            .and_then(|pr| pr["headRefOid"].as_str())
                            .map(str::to_owned);

                        let current = self.fields.entry(path.clone()).or_default();
                        current.pr = fields.pr;
                        current.ci = fields.ci;
                        current.pr_fact = fields.pr_fact;
                        current.pr_choices = fields.pr_choices;
                        head
                    }
                };

                self.github_at.insert(
                    path.clone(),
                    GithubStamp {
                        at,
                        branch: branch.cloned(),
                        merged_head,
                    },
                );
            }
            self.cursor = Some(path.clone());
        }
        previous != self.fields
    }
}
