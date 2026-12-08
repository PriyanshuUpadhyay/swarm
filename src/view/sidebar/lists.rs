//! The cross-project Pinned sidebar list.

use super::*;

pub(super) fn append<'a>(view: &Projection<'a>, tree: &'a Tree, sections: &mut Vec<Section>) {
    let owner = view.owner;
    let state = view.state;

    let mut pinned = Vec::new();
    let expanded = state.expanded_lists.contains(PINNED);
    let mut seen = 0;
    let mut hidden = 0;
    for project in &tree.projects {
        for w in &project.workspaces {
            if !owner.archived.contains(&w.path) && owner.pinned.contains(&w.path) {
                let mut chats: Vec<_> = w.chats.iter().map(|chat| (w, chat)).collect();
                sort_chats(&mut chats);

                let folded = has_workspace_row(chats.len()) && state.is_collapsed(&w.path);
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

                view.grouped_rows(project, &shown, &chats, &mut pinned);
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
