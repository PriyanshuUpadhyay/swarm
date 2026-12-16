//! Title lookups shared across all workspaces in one tree build.
use super::*;

/// The chat id that the page header shows (`shortId` in `web/src/core/route.ts`): the shortest
/// start of `id`, at least 8 characters, that no other live or archived session shares. A UUID v7
/// starts with the time, so chats made in the same minute share their first 8 characters.
pub fn short_id(id: &str, snapshot: &Value) -> String {
    SessionIndex::new(snapshot).short_id(id)
}

/// The snapshot's archived sessions in `workspace`, newest first.
/// A chat with no name or title shows its provider and short id, as a live one does.
pub fn archived_chats(
    snapshot: &Value,
    workspace: &str,
    owner: &OwnerChoices,
) -> Vec<ArchivedChat> {
    SessionIndex::new(snapshot).archived_chats(workspace, owner)
}

/// Resolve every title for the archive picker with one snapshot index.
pub fn archived_titles(snapshot: &Value, owner: &OwnerChoices) -> BTreeMap<String, String> {
    let index = SessionIndex::new(snapshot);
    index
        .archived
        .keys()
        .flat_map(|workspace| index.archived_chats(workspace, owner))
        .map(|chat| (chat.id, chat.title))
        .collect()
}

pub(super) struct SessionIndex<'a> {
    by_id: BTreeMap<&'a str, &'a Value>,
    archived: BTreeMap<&'a str, Vec<&'a Value>>,
}

impl<'a> SessionIndex<'a> {
    pub(super) fn new(snapshot: &'a Value) -> Self {
        let mut by_id = BTreeMap::new();
        let mut archived = BTreeMap::<_, Vec<_>>::new();

        for list in ["sessions", "archived"] {
            for s in snapshot[list].as_array().into_iter().flatten() {
                if let Some(id) = s["id"].as_str() {
                    by_id.entry(id).or_insert(s);
                }
                if list == "archived"
                    && let Some(path) = s["workspace"].as_str()
                {
                    archived.entry(path).or_default().push(s);
                }
            }
        }

        Self { by_id, archived }
    }

    pub(super) fn short_id(&self, id: &str) -> String {
        use std::ops::Bound::{Excluded, Unbounded};
        // Any shared prefix also occurs on one of the two adjacent distinct IDs.
        let before = self.by_id.range::<&str, _>(..id).next_back();
        let after = self
            .by_id
            .range::<&str, _>((Excluded(id), Unbounded))
            .next();

        let mut length = 8.min(id.len());
        for (other, _) in [before, after].into_iter().flatten() {
            while length < id.len() && other.starts_with(&id[..length]) {
                length += 1;
            }
        }
        id[..length].to_owned()
    }

    // A rename belongs to the first session, even across live and archived sessions.
    fn key<'b>(&'b self, mut id: &'b str) -> &'b str {
        let mut seen = BTreeSet::new();
        while seen.insert(id) {
            match self
                .by_id
                .get(id)
                .and_then(|s| s["continuation_of"].as_str())
            {
                Some(parent) if self.by_id.contains_key(parent) => id = parent,
                _ => break,
            }
        }
        id
    }

    pub(super) fn archived_chats(
        &self,
        workspace: &str,
        owner: &OwnerChoices,
    ) -> Vec<ArchivedChat> {
        let mut chats: Vec<_> = self
            .archived
            .get(workspace)
            .into_iter()
            .flatten()
            .filter_map(|s| {
                let id = s["id"].as_str()?.to_owned();

                let title = nonblank(owner.chat_names.get(self.key(&id)).map(String::as_str))
                    .or_else(|| nonblank(s["title"].as_str()))
                    .unwrap_or_else(|| {
                        format!(
                            "{} {}",
                            s["chair_provider"].as_str().unwrap_or("Chat"),
                            self.short_id(&id)
                        )
                    });

                Some(ArchivedChat {
                    title,
                    archived_at: s["archivedAt"].as_i64().unwrap_or_default(),
                    id,
                })
            })
            .collect();

        chats.sort_by(|a, b| {
            b.archived_at
                .cmp(&a.archived_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        chats
    }
}
