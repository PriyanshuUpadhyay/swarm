//! The rows of one workspace and one chat.

use super::*;

impl Projection<'_> {
    pub(super) fn workspace_rows(
        &self,
        project: &Project,
        primary: &Workspace,
        group: &[Item<'_>],
        shown: &[Item<'_>],
        out: &mut Vec<SidebarRow>,
    ) {
        let row = self.workspace_row(project, primary, group);
        let expanded = row.expanded;
        out.push(row);

        if expanded {
            for &(workspace, chat) in shown {
                self.chat_rows(workspace, chat, Some(&primary.path), out);
            }
        }
    }

    pub(super) fn workspace_row(
        &self,
        p: &Project,
        w: &Workspace,
        chats: &[Item<'_>],
    ) -> SidebarRow {
        let owner = self.owner;
        let pinned = owner.pinned.contains(&w.path);
        let archived = owner.archived.contains(&w.path);
        let in_project = !pinned || archived;

        let title = workspace_heading(p, w, owner, in_project);
        let key = Self::group_key(p, w);
        let mut grouped_workspaces = Vec::new();
        let mut ids: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for item in &p.workspaces {
            // A chat opened from search may still be below the list cut in this snapshot.
            if !archived
                && item.path != w.path
                && !item.chats.is_empty()
                && Self::group_key(p, item) == key
                && !owner.archived.contains(&item.path)
                && owner.pinned.contains(&item.path) == pinned
            {
                grouped_workspaces.push(item.path.clone());
            }

            ids.entry(super::super::navigation::title_key(&workspace_heading(
                p, item, owner, in_project,
            )))
            .or_default()
            .push(item.path.clone());
        }

        let mut parts =
            super::super::navigation::workspace_qualifiers(p, w, owner, in_project, &ids);
        let count_at = parts.len();
        if w.missing {
            parts.push("folder missing".into());
        }
        if let Some(mark) = &w.mark {
            parts.push(mark.clone());
        }

        let status = AgentStatus::aggregate(chats.iter().filter_map(|(_, c)| c.status));
        let mut seen_ws = BTreeSet::from([w.path.as_str()]);
        let mut grouped_ws = vec![w.clone()];
        for (ws, _) in chats {
            if seen_ws.insert(ws.path.as_str()) {
                grouped_ws.push((*ws).clone());
            }
        }

        let mut context =
            fields::workspace_context(&grouped_ws, &title, self.state, self.now, self.cache);
        // The workspace's newest activity, which fields.rs already folds for the age field.
        let newest_age = context.text.get("age").cloned();

        if owner.fields.workspace.iter().any(|f| f == "title") {
            context.text.insert("branch".into(), parts.join(" · "));
        } else if let Some(branch) = &w.branch {
            context.text.insert("branch".into(), branch.clone());
        }

        parts.insert(count_at, context.text["children"].clone());
        SidebarRow {
            id: w.path.clone(),
            kind: "workspace",
            grouped_workspaces,
            expanded: !self.state.is_collapsed(&w.path),
            has_children: !chats.is_empty(),
            title,
            detail: parts.join(" · "),
            status,
            counts: status_counts(
                chats
                    .iter()
                    .flat_map(|(_, c)| c.agents.iter().map(AgentStatus::agent)),
            ),
            age: newest_age,
            help: format!(
                "{} · {}\n{}",
                super::super::navigation::project_title(p, owner),
                w.name,
                w.path
            ),
            pinned,
            archived,
            missing: w.missing,
            new_chat_enabled: w.can_start_chat(archived),
            starts_chat_worktree: w.hub_main,
            fields: context.with_status(status).values(&owner.fields.workspace),
            selection: Some(Selection {
                workspace: w.path.clone(),
                chat: None,
                agent_session: None,
                agent: None,
            }),
            ..Default::default()
        }
    }

    pub(super) fn chat_row(
        &self,
        w: &Workspace,
        c: &Chat,
        parent: Option<&str>,
        show_prompt: bool,
    ) -> SidebarRow {
        let id = c.row_id();
        let children = c.children();
        let waiting = children
            .iter()
            .filter(|a| AgentStatus::agent(a) == AgentStatus::Blocked)
            .count();
        let summary = (!children.is_empty()).then(|| {
            let count = children.len();
            if waiting > 0 {
                format!("{count} · {waiting} waiting")
            } else {
                count.to_string()
            }
        });

        let mut context = fields::chat_context(
            c,
            self.state,
            self.now,
            w.branch.as_deref(),
            self.cache.get(&w.path),
        );
        if let Some(text) = &summary {
            context.text.insert("children".into(), text.clone());
        }

        let branch_parent = c
            .sessions
            .iter()
            .find_map(|s| s["branch_of"].as_str())
            .and_then(|parent| w.chats.iter().find(|c| c.contains(parent)));

        let question = prompt(c);
        let needs_you = question.is_some();
        let detail = if let Some(question) = question {
            context.text.remove("question");
            if show_prompt {
                shorten(&one_line(question), 80)
            } else {
                String::new()
            }
        } else {
            c.agents
                .iter()
                .find_map(|a| a["state_detail"].as_str())
                .map(one_line)
                .unwrap_or_default()
        };

        let limited = c
            .chair(&c.agents)
            .is_some_and(crate::bus::has_live_usage_limit);
        let fields = context
            .with_status(c.status)
            .sidebar_values(&self.owner.fields.chat, limited);

        SidebarRow {
            expanded: !self.state.is_collapsed(&id),
            id,
            kind: "chat",
            depth: u8::from(parent.is_some()),
            parent_id: parent.map(str::to_owned),
            has_children: !children.is_empty(),
            children_summary: summary,

            title: c.title.clone(),
            detail,
            status: c.status,
            counts: c.counts.clone(),
            age: Some(age(c.last_activity, self.now)),
            help: branch_parent.map_or_else(
                || format!("{}\n{}", c.title, w.path),
                |parent| format!("{}\nBranched from {}\n{}", c.title, parent.title, w.path),
            ),

            pinned: self.owner.pinned.contains(&w.path),
            archived: self.owner.archived.contains(&w.path),
            missing: w.missing,
            needs_you,
            fields,
            selection: Some(Selection {
                workspace: w.path.clone(),
                chat: Some(c.id.clone()),
                agent_session: None,
                agent: None,
            }),
            ..Default::default()
        }
    }

    pub(super) fn chat_rows(
        &self,
        w: &Workspace,
        c: &Chat,
        parent: Option<&str>,
        out: &mut Vec<SidebarRow>,
    ) {
        let row = self.chat_row(w, c, parent, true);
        let expanded = row.expanded;
        let depth = row.depth + 1;
        let id = row.id.clone();
        out.push(row);
        if !expanded {
            return;
        }

        for agent in c.children() {
            let status = AgentStatus::agent(agent);
            let name = agent["id"].as_str().unwrap_or_default();
            let role = agent["role"].as_str().unwrap_or_default();
            let mut context = fields::agent_context(agent, &format!("{name} · {role}"));
            context.add_workspace(self.cache.get(&w.path));
            if let Some(branch) = &w.branch {
                context.text.insert("branch".into(), branch.clone());
            }

            out.push(SidebarRow {
                id: c.child_id(agent),
                kind: "child",
                depth,
                parent_id: Some(id.clone()),
                title: name.into(),
                detail: format!("· {role}"),
                status: Some(status),
                help: format!("{name} · {role}"),

                pinned: self.owner.pinned.contains(&w.path),
                archived: self.owner.archived.contains(&w.path),
                dimmed: matches!(status, AgentStatus::Done | AgentStatus::Ended),
                fields: context.values(&self.owner.fields.chat),
                selection: Some(Selection {
                    workspace: w.path.clone(),
                    chat: Some(c.id.clone()),
                    agent_session: Some(c.id.clone()),
                    agent: Some(name.into()),
                }),
                ..Default::default()
            });
        }
    }
}
