//! The cross-project Pinned sidebar list.

use super::*;

/// Preserve the order of the first pinned worktree in each group.
fn pinned_groups<'a>(project: &'a Project, owner: &OwnerChoices) -> Vec<Vec<Item<'a>>> {
    let mut positions = BTreeMap::new();
    let mut groups = Vec::new();
    for w in &project.workspaces {
        if w.chats.is_empty() || owner.archived.contains(&w.path) || !owner.pinned.contains(&w.path)
        {
            continue;
        }

        let key = Projection::group_key(project, w);
        let index = positions.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[*index].extend(w.chats.iter().map(|chat| (w, chat)));
    }
    groups
}

pub(super) fn append<'a>(view: &Projection<'a>, tree: &'a Tree, sections: &mut Vec<Section>) {
    let owner = view.owner;
    let state = view.state;

    let mut pinned = Vec::new();
    let expanded = state.expanded_lists.contains(PINNED);
    let mut seen = 0;
    let mut hidden = 0;
    for project in &tree.projects {
        for mut chats in pinned_groups(project, owner) {
            sort_chats(&mut chats);
            let primary = primary_workspace(&chats, chats[0].0);
            let grouped = has_workspace_row(chats.len());
            let folded = grouped && state.is_collapsed(&primary.path);

            let shown: Vec<_> = chats
                .iter()
                .copied()
                .filter(|(_, chat)| {
                    if folded {
                        return true;
                    }
                    seen += 1;
                    let beyond_cut = seen > CHAT_LIMIT && !view.never_folds(chat);
                    hidden += usize::from(beyond_cut);
                    expanded || !beyond_cut
                })
                .collect();

            let Some(&(workspace, chat)) = shown.first() else {
                continue;
            };
            if grouped {
                view.workspace_rows(project, primary, &chats, &shown, &mut pinned);
            } else {
                view.chat_rows(workspace, chat, None, &mut pinned);
            }
        }
    }

    if hidden > 0 {
        pinned.push(more(PINNED, if expanded { 0 } else { hidden }));
    }
    if !pinned.is_empty() {
        sections.push(view.group(PINNED, "Pinned".into(), pinned, !state.is_collapsed(PINNED)));
    }
}
