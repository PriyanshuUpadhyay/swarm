// Build projects and workspaces from snapshot facts.
use super::*;

pub fn order_workspaces(workspaces: &mut [Workspace], main: Option<&str>, hub: &str) {
    let group = |w: &Workspace| {
        if w.removed {
            2
        } else if w.path == hub && Some(w.path.as_str()) != main {
            1
        } else {
            0
        }
    };
    workspaces.sort_by(|a, b| {
        group(a)
            .cmp(&group(b))
            .then_with(|| (Some(b.path.as_str()) == main).cmp(&(Some(a.path.as_str()) == main)))
            .then_with(|| natural_cmp(&a.name, &b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
}

fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    let mut a = a.chars().peekable();
    let mut b = b.chars().peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut left = String::new();
                let mut right = String::new();
                while a.peek().is_some_and(char::is_ascii_digit) {
                    left.push(a.next().unwrap());
                }
                while b.peek().is_some_and(char::is_ascii_digit) {
                    right.push(b.next().unwrap());
                }
                let left = left.trim_start_matches('0');
                let right = right.trim_start_matches('0');
                let order = left.len().cmp(&right.len()).then_with(|| left.cmp(right));
                if !order.is_eq() {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                a.next();
                b.next();
                let order = x.cmp(&y);
                if !order.is_eq() {
                    return order;
                }
            }
        }
    }
}

pub fn build(snapshot: &Value, owner: &OwnerChoices) -> Tree {
    let titles = SessionIndex::new(snapshot);
    let sessions: Vec<_> = snapshot["sessions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["archivedAt"].is_null() && s["archived_at_s"].is_null())
        .collect();

    let mut facts: Vec<ProjectFact> =
        serde_json::from_value(snapshot["projects"].clone()).unwrap_or_default();

    // Fixtures and older snapshots can provide just the project/workspace facts on sessions.
    if facts.is_empty() {
        for session in &sessions {
            let cwd = session["cwd"].as_str().unwrap_or_default();
            let path = session["project"].as_str().unwrap_or(cwd);
            let common = session["common"].as_str().map(str::to_owned);
            let id = common
                .as_ref()
                .map_or_else(|| format!("folder:{path}"), |c| format!("repository:{c}"));

            let index = facts.iter().position(|p| p.id == id).unwrap_or_else(|| {
                facts.push(ProjectFact {
                    id,
                    path: path.into(),
                    launch_directory: path.into(),
                    default_branch: None,
                    common,
                    workspaces: Vec::new(),
                });
                facts.len() - 1
            });

            let path = session["workspace"].as_str().unwrap_or(cwd);
            if !facts[index].workspaces.iter().any(|w| w.path == path) {
                facts[index].workspaces.push(WorkspaceFact {
                    path: path.into(),
                    branch: session["branch"].as_str().map(str::to_owned),
                    ..Default::default()
                });
            }
        }

        for path in &owner.project_paths {
            if !facts
                .iter()
                .any(|p| p.path == *path || p.workspaces.iter().any(|w| w.path == *path))
            {
                facts.push(ProjectFact {
                    id: format!("folder:{path}"),
                    path: path.clone(),
                    launch_directory: path.clone(),

                    workspaces: vec![WorkspaceFact {
                        path: path.clone(),
                        ..Default::default()
                    }],
                    ..Default::default()
                });
            }
        }
    }

    let mut projects = Vec::new();
    let mut importable = Vec::new();
    for fact in facts {
        if owner.removed_projects.contains(&fact.path) {
            continue;
        }

        let project_sessions: Vec<_> = sessions
            .iter()
            .filter(|s| {
                s["project_id"] == fact.id
                    || (s["project_id"].is_null()
                        && s["project"]
                            .as_str()
                            .unwrap_or(s["cwd"].as_str().unwrap_or_default())
                            == fact.path)
            })
            .copied()
            .collect();

        let opened = owner
            .project_paths
            .iter()
            .any(|p| *p == fact.path || fact.workspaces.iter().any(|w| w.path == *p));

        let bare = fact.workspaces.iter().any(|w| w.bare);
        let default_branch = fact.default_branch.or_else(|| {
            fact.workspaces
                .iter()
                .find(|w| w.hub_main)
                .and_then(|w| w.branch.clone())
        });
        let hub_default = default_branch.as_deref().filter(|_| bare);
        let main_branches = if hub_default.is_some() {
            hub_default.as_slice()
        } else {
            &["main", "master"]
        };

        let mut workspaces = Vec::new();
        let mut matched = BTreeSet::new();

        for ws in fact.workspaces.iter().filter(|w| !w.bare) {
            let matching: Vec<_> = project_sessions
                .iter()
                .filter(|s| {
                    if s["workspace"].is_string() {
                        s["workspace"] == ws.path
                    } else {
                        fact.workspaces
                            .iter()
                            .filter(|w| {
                                !w.bare && contains(s["cwd"].as_str().unwrap_or_default(), &w.path)
                            })
                            .max_by_key(|w| w.path.len())
                            .is_some_and(|w| w.path == ws.path)
                    }
                })
                .copied()
                .collect();

            matched.extend(
                matching
                    .iter()
                    .filter_map(|s| s["id"].as_str())
                    .map(str::to_owned),
            );

            // An opened project lists main and the worktrees the owner made, opened, pinned, or archived.
            let main = ws
                .branch
                .as_deref()
                .is_some_and(|b| main_branches.contains(&b));
            let kept = ws.path == fact.path
                || (!ws.detached && main)
                || owner.project_paths.contains(&ws.path)
                || owner.pinned.contains(&ws.path)
                || owner.archived.contains(&ws.path);
            if matching.is_empty() && !ws.missing && !(opened && kept) {
                continue;
            }

            let (listed, unlisted) = chats(matching, snapshot, owner, &titles);
            let branch = ws
                .pr_meta
                .as_ref()
                .map(|meta| &meta.head_ref_name)
                .or(ws.branch.as_ref());

            workspaces.push(Workspace {
                path: ws.path.clone(),
                name: branch.cloned().unwrap_or_else(|| basename(&ws.path)),
                branch: branch.cloned(),
                missing: ws.missing,

                mark: if ws.locked {
                    Some("locked".into())
                } else if ws.detached && ws.pr_meta.is_none() {
                    Some("detached".into())
                } else {
                    None
                },

                detached: ws.detached,
                pr_meta: ws.pr_meta.clone(),
                removed: false,
                hub_main: ws.hub_main,
                chats: listed,
                unlisted,
                archived: titles.archived_chats(&ws.path, owner),
            });
        }

        let unmatched: Vec<_> = project_sessions
            .into_iter()
            .filter(|s| !matched.contains(s["id"].as_str().unwrap_or_default()))
            .collect();
        let (removed, hub): (Vec<_>, Vec<_>) = unmatched.into_iter().partition(|s| {
            s["folder_missing"] == true && s["cwd"] != fact.path && s["cwd"] != json!(fact.common)
        });
        let hub_is_workspace = workspaces.iter().any(|w| w.path == fact.path);

        for (removed, sessions) in [(false, hub), (true, removed)] {
            if !sessions.is_empty() {
                let (listed, unlisted) = chats(sessions, snapshot, owner, &titles);

                workspaces.push(Workspace {
                    path: if removed {
                        format!("{}#removed", fact.path)
                    } else {
                        fact.path.clone()
                    },
                    name: if removed {
                        "Removed worktrees".into()
                    } else {
                        basename(&fact.path)
                    },

                    branch: None,
                    missing: false,
                    mark: None,
                    detached: false,
                    pr_meta: None,
                    removed,
                    hub_main: false,

                    chats: listed,
                    unlisted,

                    // A removed worktree's chats keep their own gone folder, so none matches.
                    archived: if removed || hub_is_workspace {
                        Vec::new()
                    } else {
                        titles.archived_chats(&fact.path, owner)
                    },
                });
            }
        }

        for w in &workspaces {
            importable.extend(
                w.unlisted
                    .iter()
                    .filter(|c| c.importable)
                    .map(|c| (w.path.clone(), c.clone())),
            );
        }
        if workspaces.is_empty() && !opened {
            continue;
        }
        if !opened && workspaces.iter().all(|w| w.chats.is_empty()) {
            continue;
        }

        let main_path = if bare
            || fact
                .common
                .as_ref()
                .is_some_and(|c| *c != format!("{}/.git", fact.path))
        {
            main_branches.iter().find_map(|&name| {
                workspaces
                    .iter()
                    .find(|w| !w.detached && w.branch.as_deref() == Some(name))
                    .map(|w| w.path.clone())
            })
        } else {
            Some(fact.path.clone())
        };

        order_workspaces(&mut workspaces, main_path.as_deref(), &fact.path);

        projects.push(Project {
            id: fact.id,
            name: basename(&fact.path),
            path: fact.path,
            main_path,
            bare,
            default_branch,
            launch_directory: fact.launch_directory,
            workspaces,
        });
    }

    projects.sort_by(|a, b| natural_cmp(&a.path, &b.path));
    Tree {
        projects,
        importable,
    }
}
