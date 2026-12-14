use super::{
    choices::{OwnerChoices, ViewState},
    fields::{self, FieldValue, WorkspaceFields},
    navigation::{archived_fold, is_folder, workspace_heading},
    tree::*,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

mod lists;
mod rows;

pub(super) const PINNED: &str = "pinned";
pub(super) const MORE_PROJECTS: &str = "more-projects";

const CHAT_LIMIT: usize = 5;
const RECENT_SECONDS: i64 = 7 * 24 * 60 * 60;

type Item<'a> = (&'a Workspace, &'a Chat);

struct Projection<'a> {
    owner: &'a OwnerChoices,
    state: &'a ViewState,
    now: i64,
    cache: &'a BTreeMap<String, WorkspaceFields>,
    /// The key of the chat open in the selected workspace, which stays above a cut (ADR 0176).
    open_chat: Option<&'a str>,
}

pub fn sections(
    tree: &Tree,
    owner: &OwnerChoices,
    state: &ViewState,
    archive: bool,
    now: i64,
    cache: &BTreeMap<String, WorkspaceFields>,
) -> Vec<Section> {
    let open = state.selected_workspace.as_deref().and_then(|path| {
        let (p, w) = tree.workspace(path)?;
        let chat = super::navigation::selected_chat(tree, owner, state, path)?;
        Some((p, w, chat))
    });

    let view = Projection {
        owner,
        state,
        now,
        cache,
        open_chat: open.map(|(_, _, chat)| chat.key.as_str()),
    };

    // A chat shown only because it is open stands for its worktree last (owner, ADR 0176).
    let open_only = open
        .filter(|&(p, w, chat)| view.shows_only_because_open(p, w, chat))
        .map(|(_, _, chat)| chat.row_id());

    let mut sections = Vec::new();
    if !archive {
        lists::append(&view, tree, &mut sections);
    }

    let mut names = BTreeMap::new();
    for project in &tree.projects {
        *names
            .entry(super::navigation::project_title(project, owner))
            .or_insert(0) += 1;
    }
    let mut inactive = Vec::new();
    for project in &tree.projects {
        let section = view.project(project, archive, &names);
        if archive {
            if !section.rows.is_empty() {
                sections.push(section);
            }
        } else if project
            .workspaces
            .iter()
            .any(|w| !owner.archived.contains(&w.path) && w.chats.iter().any(|c| view.active(w, c)))
        {
            sections.push(section);
        } else if project
            .workspaces
            .iter()
            .any(|w| !owner.archived.contains(&w.path))
        {
            inactive.push(section);
        }
    }
    if !inactive.is_empty() {
        let count = inactive.len();
        let expanded = !state.is_collapsed(MORE_PROJECTS);
        let title = format!("{count} more project{}", if count == 1 { "" } else { "s" });
        sections.push(Section {
            count: Some(count),
            ..view.group(MORE_PROJECTS, title, Vec::new(), expanded)
        });
        if expanded {
            for mut section in inactive {
                section.parent_id = Some(MORE_PROJECTS.into());
                sections.push(section);
            }
        }
    }

    mark_chat_rows(tree, &mut sections, open_only.as_deref());
    sections
}

fn mark_chat_rows(tree: &Tree, sections: &mut [Section], open_only: Option<&str>) {
    let shown: Vec<_> = sections
        .iter_mut()
        .filter(|s| s.expanded || s.folder)
        .collect();

    let mut represented: BTreeSet<_> = shown
        .iter()
        .flat_map(|s| &s.rows)
        .filter(|row| row.kind == "workspace")
        .map(|row| row.id.clone())
        .collect();

    let workspaces: BTreeMap<_, _> = tree
        .projects
        .iter()
        .flat_map(|project| &project.workspaces)
        .map(|workspace| (workspace.path.as_str(), workspace))
        .collect();

    let mut rows: Vec<_> = shown
        .into_iter()
        .flat_map(|s| &mut s.rows)
        .filter(|row| row.kind == "chat")
        .collect();
    rows.sort_by_key(|row| Some(row.id.as_str()) == open_only);

    for row in rows {
        let Some(selection) = &row.selection else {
            continue;
        };
        let Some(workspace) = workspaces.get(selection.workspace.as_str()) else {
            continue;
        };
        if !represented.insert(selection.workspace.clone()) {
            continue;
        }

        // A branch group shows its primary's marks, not those of the other checkouts.
        row.stands_for_workspace = row.parent_id.is_none();

        for mark in [
            workspace.missing.then_some("folder missing"),
            workspace.mark.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            row.fields.push(FieldValue {
                field: "mark".into(),
                text: mark.into(),
                status: None,
            });
        }
    }
}

pub fn chat_catalog(
    tree: &Tree,
    owner: &OwnerChoices,
    state: &ViewState,
    now: i64,
    cache: &BTreeMap<String, WorkspaceFields>,
) -> Vec<SidebarRow> {
    let view = Projection {
        owner,
        state,
        now,
        cache,
        open_chat: None,
    };
    view.live_workspaces(tree)
        .flat_map(|w| {
            w.chats
                .iter()
                .map(|chat| view.chat_row(w, chat, None, false))
        })
        .collect()
}

fn has_workspace_row(chats: usize) -> bool {
    chats >= 2
}

fn primary_workspace<'a>(group: &[Item<'a>], fallback: &'a Workspace) -> &'a Workspace {
    group
        .iter()
        .map(|(ws, _)| *ws)
        .find(|ws| !ws.detached)
        .unwrap_or(fallback)
}

/// Newest start first, so a new message does not move a row (ADR 0176).
fn sort_chats(chats: &mut [Item<'_>]) {
    chats.sort_by(|(_, a), (_, b)| b.started_at.cmp(&a.started_at).then(a.key.cmp(&b.key)));
}

fn prompt(chat: &Chat) -> Option<&str> {
    chat.agents.iter().find_map(|a| {
        if AgentStatus::agent(a) != AgentStatus::Blocked || a["prompt"]["id"].as_str()?.is_empty() {
            return None;
        }
        a["prompt"]["question"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
    })
}

fn urgent(chat: &Chat) -> bool {
    matches!(
        chat.status,
        Some(AgentStatus::Working | AgentStatus::Blocked | AgentStatus::Error)
    )
}

fn more(group: &str, count: usize) -> SidebarRow {
    let expanded = count == 0;
    let title = if expanded {
        "Show fewer".into()
    } else {
        format!("… {count} more")
    };

    SidebarRow {
        id: format!("more:{group}"),
        kind: "more",
        expanded,
        title: title.clone(),
        help: if expanded {
            "Show fewer chats"
        } else {
            "Show all chats"
        }
        .into(),

        fields: vec![FieldValue {
            field: "title".into(),
            text: title,
            status: None,
        }],
        ..Default::default()
    }
}

impl<'a> Projection<'a> {
    fn live_workspaces(&self, tree: &'a Tree) -> impl Iterator<Item = &'a Workspace> {
        tree.projects
            .iter()
            .flat_map(|p| &p.workspaces)
            .filter(|w| !self.owner.archived.contains(&w.path))
    }

    fn needs_look(&self, chat: &Chat) -> bool {
        urgent(chat) || self.state.is_unread(&chat.key, chat.last_activity)
    }

    /// A working, waiting, failed, unread or open chat stays above a five-row cut (ADR 0176).
    /// Being open alone does not count in `active`, so opening a chat moves no other row.
    fn never_folds(&self, chat: &Chat) -> bool {
        self.needs_look(chat) || self.is_open(chat)
    }

    fn is_open(&self, chat: &Chat) -> bool {
        self.open_chat == Some(chat.key.as_str())
    }

    /// The open chat is past the project's cut and shows only because it is open.
    fn shows_only_because_open(&self, p: &Project, w: &Workspace, chat: &Chat) -> bool {
        self.is_open(chat)
            && !self.active(w, chat)
            && !self.state.expanded_lists.contains(&p.list_id())
    }

    /// A chat that was unread when it was opened stays active until another chat opens.
    fn active(&self, w: &Workspace, chat: &Chat) -> bool {
        self.needs_look(chat)
            || self.state.opened_unread.as_ref() == Some(&chat.key)
            || self.owner.pinned.contains(&w.path)
            || self.now.saturating_sub(chat.last_activity) <= RECENT_SECONDS
    }

    fn group(
        &self,
        id: &'static str,
        title: String,
        rows: Vec<SidebarRow>,
        expanded: bool,
    ) -> Section {
        Section {
            id: id.into(),
            kind: id,
            path: None,
            folder: false,
            collapse_id: id.into(),
            expanded,
            title,
            status: AgentStatus::aggregate(rows.iter().filter_map(|r| r.status)),
            fields: Vec::new(),
            rows,
            parent_id: None,
            count: None,
        }
    }

    fn project(&self, p: &'a Project, archive: bool, names: &BTreeMap<String, usize>) -> Section {
        let collapse_id = p.list_id();
        let mut rows = Vec::new();
        let mut folder = false;

        if archive {
            let mut archived = Vec::new();
            for w in &p.workspaces {
                if self.owner.archived.contains(&w.path) {
                    let mut chats: Vec<_> = w.chats.iter().map(|c| (w, c)).collect();
                    sort_chats(&mut chats);
                    rows.push(self.workspace_row(p, w, &chats));
                    for (_, chat) in chats {
                        self.chat_rows(w, chat, Some(w.path.as_str()), &mut rows);
                    }
                }
                let name =
                    (p.workspaces.len() > 1).then(|| workspace_heading(p, w, self.owner, true));
                archived.extend(w.archived.iter().map(|chat| (chat, name.clone())));
            }

            archived.sort_by_key(|(chat, _)| Reverse(chat.archived_at));

            rows.extend(archived_fold(
                format!("archived:project:{}", p.path),
                &archived,
                self.state,
                self.now,
            ));
        } else {
            let all = self.project_chats(p);
            let active: Vec<_> = all
                .iter()
                .copied()
                .filter(|(w, c)| self.active(w, c))
                .collect();

            let open = self.state.expanded_lists.contains(&collapse_id);
            let shown: Vec<_> = if open {
                all.clone()
            } else {
                // The open chat shows even when it is not active; the rest keeps the cut of
                // the active list.
                let mut seen = 0;
                all.iter()
                    .copied()
                    .filter(|&(w, chat)| {
                        if !self.active(w, chat) {
                            return self.is_open(chat);
                        }

                        seen += 1;
                        seen <= CHAT_LIMIT || self.never_folds(chat)
                    })
                    .collect()
            };

            self.grouped_rows(p, &shown, &active, &mut rows);
            folder = is_folder(p) && rows.first().is_some_and(|r| r.kind == "workspace");
            if all.len() > shown.len() {
                let mut fold = more(&collapse_id, all.len() - shown.len());
                if folder {
                    fold.parent_id = Some(p.workspaces[0].path.clone());
                    fold.depth = 1;
                }
                rows.push(fold);
            }
        }

        let name = super::navigation::project_title(p, self.owner);
        let parent = Path::new(&p.path)
            .parent()
            .map(|p| basename(&p.to_string_lossy()))
            .unwrap_or_default();
        let title = if names[&name] > 1 && !parent.is_empty() {
            format!("{name} — {parent}")
        } else {
            name
        };

        let status = AgentStatus::aggregate(rows.iter().filter_map(|r| r.status));
        let context =
            fields::workspace_context(&p.workspaces, &title, self.state, self.now, self.cache);

        Section {
            id: format!("project:{}", p.id),
            kind: "project",
            path: Some(p.path.clone()),
            folder,
            expanded: !self.state.is_collapsed(&collapse_id),
            collapse_id,
            title,
            status,
            fields: context
                .with_status(status)
                .values(&self.owner.fields.project),
            rows,
            parent_id: None,
            count: None,
        }
    }

    /// The project's chats outside "Pinned" and the archive, in start order.
    fn project_chats(&self, p: &'a Project) -> Vec<Item<'a>> {
        let mut all: Vec<_> = p
            .workspaces
            .iter()
            .filter(|w| {
                !self.owner.archived.contains(&w.path) && !self.owner.pinned.contains(&w.path)
            })
            .flat_map(|w| w.chats.iter().map(move |chat| (w, chat)))
            .collect();

        sort_chats(&mut all);
        all
    }

    fn group_key<'b>(project: &Project, w: &'b Workspace) -> GroupKey<'b> {
        // An ordinary clone's main_path is its root, even on a feature branch.
        let is_default = match project.default_branch.as_deref() {
            Some(default) => w.branch.as_deref() == Some(default),
            None => matches!(w.branch.as_deref(), Some("main" | "master")),
        };

        if !w.missing
            && !w.removed
            && let Some(branch) = w.branch.as_deref()
            && w.pr_meta.as_ref().is_some_and(|m| m.is_default_branch)
        {
            return GroupKey::DefaultReview(branch);
        }

        if !is_default
            && !w.hub_main
            && !w.pr_meta.as_ref().is_some_and(|m| m.is_cross_repository)
            && !w.missing
            && !w.removed
            && let Some(branch) = w.branch.as_deref()
        {
            GroupKey::Branch(branch)
        } else {
            GroupKey::Path(w.path.as_str())
        }
    }

    fn grouped_rows(
        &self,
        project: &Project,
        shown: &[Item<'_>],
        active: &[Item<'_>],
        out: &mut Vec<SidebarRow>,
    ) {
        let mut groups: BTreeMap<GroupKey<'_>, Vec<_>> = BTreeMap::new();
        for &(w, c) in active {
            groups
                .entry(Self::group_key(project, w))
                .or_default()
                .push((w, c));
        }

        let mut shown_groups: BTreeMap<GroupKey<'_>, Vec<_>> = BTreeMap::new();
        for &(w, chat) in shown {
            let key = Self::group_key(project, w);
            if groups
                .get(&key)
                .is_some_and(|chats| has_workspace_row(chats.len()))
            {
                shown_groups.entry(key).or_default().push((w, chat));
            }
        }

        // A chat that shows only because it is open joins its worktree's group in start order,
        // but the workspace row stays where its active chats put it (ADR 0176).
        // A group with only that chat in view gets no workspace row, so the chat is a plain row.
        let mut anchors: BTreeMap<GroupKey<'_>, &str> = BTreeMap::new();
        for (key, chats) in &shown_groups {
            if let Some((_, anchor)) = chats
                .iter()
                .find(|(w, c)| !self.shows_only_because_open(project, w, c))
            {
                anchors.insert(key.clone(), &anchor.key);
            }
        }

        for &(w, chat) in shown {
            let key = Self::group_key(project, w);
            let Some(group) = groups
                .get(&key)
                .filter(|group| has_workspace_row(group.len()))
                .filter(|_| anchors.contains_key(&key))
            else {
                self.chat_rows(w, chat, None, out);
                continue;
            };

            if anchors.get(&key) != Some(&chat.key.as_str()) {
                continue;
            }
            if let Some(shown) = shown_groups.remove(&key) {
                let primary = primary_workspace(group, w);
                self.workspace_rows(project, primary, group, &shown, out);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum GroupKey<'a> {
    DefaultReview(&'a str),
    Branch(&'a str),
    Path(&'a str),
}
