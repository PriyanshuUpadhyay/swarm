use super::super::{
    sidebar::{MORE_PROJECTS, NEEDS_YOU, PINNED},
    tree::Tree,
};
use super::{OwnerChoices, ViewState, state::object, tabs::apply_tab};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize)]
pub struct ChoiceWrite {
    pub revision: String,
    #[serde(flatten)]
    pub operation: ChoiceOp,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChoiceOp {
    Pin {
        workspace: String,
    },
    Unpin {
        workspace: String,
    },
    ReorderWorkspace {
        workspace: String,
        target: String,
    },
    Collapse {
        id: String,
    },
    Expand {
        id: String,
    },
    ExpandList {
        id: Option<String>,
        workspace: Option<String>,
        expanded: Option<bool>,
    },
    RenameWorkspace {
        workspace: String,
        name: String,
    },
    RenameChat {
        workspace: String,
        chat: String,
        name: String,
    },
    RenameProject {
        project: String,
        name: String,
    },
    SetupScript {
        project: String,
        setup_script: String,
    },
    OpenTab {
        workspace: String,
        chat: String,
    },
    ImportChat {
        workspace: String,
        chat: String,
    },
    CloseTab {
        workspace: String,
        chat: String,
    },
    MoveTab {
        workspace: String,
        chat: String,
        target: String,
    },
    StepTab {
        workspace: String,
        chat: String,
        target: String,
    },
    TabGroupCreate {
        workspace: String,
        id: String,
        name: String,
        color: String,
        chat: String,
    },
    TabGroupRename {
        workspace: String,
        group: String,
        name: String,
    },
    TabGroupColor {
        workspace: String,
        group: String,
        color: String,
    },
    TabGroupDelete {
        workspace: String,
        group: String,
    },
    TabGroupFold {
        workspace: String,
        group: String,
        folded: bool,
    },
    MoveTabToGroup {
        workspace: String,
        chat: String,
        group: Option<String>,
    },
    SelectedChat {
        workspace: String,
        chat: Option<String>,
        #[serde(default = "yes")]
        recording_history: bool,
    },
    Seen {
        workspace: String,
        chat: String,
    },
    RowFields {
        list: String,
        fields: Vec<String>,
    },
    /// One owner preference under `prefs`. `apply` checks the key and its allowed values.
    Pref {
        key: String,
        value: Value,
    },
    MuteProject {
        project: String,
        muted: bool,
    },
}
fn yes() -> bool {
    true
}

pub fn apply(
    owner: &mut OwnerChoices,
    state: &mut ViewState,
    tree: &Tree,
    op: ChoiceOp,
    now: i64,
) -> Result<(), String> {
    let op = if let ChoiceOp::SelectedChat {
        workspace,
        chat: None,
        recording_history,
    } = op
    {
        let chat = super::super::navigation::selected_chat(tree, owner, state, &workspace)
            .map(|c| c.id.clone());
        ChoiceOp::SelectedChat {
            workspace,
            chat,
            recording_history,
        }
    } else {
        op
    };
    match op {
        ChoiceOp::Pin { workspace } => {
            tree.workspace(&workspace).ok_or("unknown workspace")?;
            if owner.archived.contains(&workspace) {
                return Err("archived workspace cannot be pinned".into());
            }
            owner.pinned.insert(workspace);
        }
        ChoiceOp::Unpin { workspace } => {
            tree.workspace(&workspace).ok_or("unknown workspace")?;
            owner.pinned.remove(&workspace);
        }
        ChoiceOp::ReorderWorkspace { workspace, target } => {
            let (project, _) = tree.workspace(&workspace).ok_or("unknown workspace")?;
            let (other, _) = tree.workspace(&target).ok_or("unknown target workspace")?;
            if project.id != other.id
                || workspace == target
                || owner.archived.contains(&workspace)
                || owner.archived.contains(&target)
            {
                return Err("workspace move must stay in one active project".into());
            }
            let mut paths: Vec<_> = project.workspaces.iter().map(|w| w.path.clone()).collect();
            let start = paths.iter().position(|p| p == &workspace).unwrap();
            let end = paths.iter().position(|p| p == &target).unwrap();
            paths.remove(start);
            paths.insert(end, workspace);
            owner.workspace_order.insert(project.path.clone(), paths);
        }
        ChoiceOp::Collapse { id } => {
            validate_fold(tree, &id)?;
            state.fold(&id, true);
            state.expanded_lists.remove(&id);
        }
        ChoiceOp::Expand { id } => {
            validate_fold(tree, &id)?;
            state.fold(&id, false);
        }

        ChoiceOp::ExpandList {
            id,
            workspace,
            expanded,
        } => {
            let id = match (id, workspace) {
                (Some(id), None)
                    if matches!(id.as_str(), NEEDS_YOU | PINNED)
                        || id
                            .strip_prefix("project:")
                            .is_some_and(|path| tree.projects.iter().any(|p| p.path == path)) =>
                {
                    id
                }

                (None, Some(workspace)) => {
                    let Some((project, _)) = tree.workspace(&workspace) else {
                        return Ok(());
                    };
                    project.list_id()
                }
                _ => return Err("unknown list id".into()),
            };

            if expanded.unwrap_or(true) {
                state.expanded_lists.insert(id);
            } else {
                state.expanded_lists.remove(&id);
            }
        }

        ChoiceOp::RenameWorkspace { workspace, name } => {
            tree.workspace(&workspace).ok_or("unknown workspace")?;
            rename(&mut owner.names, workspace, name);
        }
        ChoiceOp::RenameProject { project, name } => {
            if !tree.projects.iter().any(|p| p.path == project) {
                return Err("unknown project".into());
            }
            rename(&mut owner.project_names, project, name);
        }
        ChoiceOp::SetupScript {
            project,
            setup_script,
        } => {
            if !tree.projects.iter().any(|p| p.path == project) {
                return Err("unknown project".into());
            }
            if setup_script.contains('\0') || setup_script.len() > 16_384 {
                return Err("setup script is invalid or exceeds 16 KiB".into());
            }
            let defaults = owner.project_defaults.entry(project).or_insert_with(object);
            if !defaults.is_object() {
                return Err("project defaults must be an object".into());
            }
            if setup_script.trim().is_empty() {
                defaults.as_object_mut().unwrap().remove("setup_script");
            } else {
                defaults["setup_script"] = setup_script.into();
            }
        }
        ChoiceOp::RenameChat {
            workspace,
            chat,
            name,
        } => {
            let chat = tree
                .chat_in(&workspace, &chat)
                .ok_or("unknown chat in workspace")?;
            rename(&mut owner.chat_names, chat.key.clone(), name);
        }
        ChoiceOp::ImportChat { workspace, chat } => {
            let (_, chat) = tree
                .importable
                .iter()
                .find(|(w, c)| *w == workspace && c.contains(&chat))
                .ok_or("no chat to import in workspace")?;
            owner.imported.insert(chat.key.clone());
        }
        ChoiceOp::Seen { workspace, chat } => {
            let chat = tree
                .chat_in(&workspace, &chat)
                .ok_or("unknown chat in workspace")?;
            state.mark_seen(&chat.key, now, chat.last_activity);
        }
        ChoiceOp::SelectedChat {
            workspace,
            chat,
            recording_history,
        } => {
            let (_, entry) = tree.workspace(&workspace).ok_or("unknown workspace")?;

            let previous = state.selected_workspace.as_deref().and_then(|w| {
                state
                    .selected_chats
                    .get(w)
                    .map(|id| (w.to_owned(), id.clone()))
            });

            if let Some((previous_workspace, id)) = previous
                && let Some(old) = tree.chat_in(&previous_workspace, &id)
                && old.is_running == Some(false)
                // Unknown liveness keeps the tab; is_running alone treats it as ended (ADR 0098).
                && old.agents.iter().all(|agent| agent["alive"] == false)
                && chat
                    .as_deref()
                    .and_then(|id| tree.chat_in(&workspace, id))
                    .map(|c| &c.key)
                    != Some(&old.key)
                && let Some(strip) = owner.tabs.get_mut(&previous_workspace)
            {
                *strip = strip.closing(&old.key);
                if let Some(history) = state.tab_history.get_mut(&previous_workspace) {
                    history.retain(|k| k != &old.key);
                }
            }

            state.selected_workspace = Some(workspace.clone());
            if let Some(id) = chat {
                let chat = entry.chat(&id).ok_or("unknown chat in workspace")?;
                state
                    .selected_chats
                    .insert(workspace.clone(), chat.id.clone());

                if state.opened_unread.as_deref() != Some(chat.key.as_str()) {
                    state.opened_unread = state
                        .is_unread(&chat.key, chat.last_activity)
                        .then(|| chat.key.clone());
                }
                state.mark_seen(&chat.key, now, chat.last_activity);

                if recording_history {
                    state.record_selection(&workspace, &chat.key);
                }
            } else {
                state.selected_chats.remove(&workspace);
            }
            state.selected_child = None;
        }
        ChoiceOp::RowFields { list, fields } => {
            if fields.iter().any(|f| !super::super::fields::known_field(f)) {
                return Err("unknown row field".into());
            }
            match list.as_str() {
                "project" => owner.fields.project = fields,
                "workspace" => owner.fields.workspace = fields,
                "chat" => owner.fields.chat = fields,
                "tab" => owner.fields.tab = fields,
                _ => return Err("unknown row field list".into()),
            }
        }
        ChoiceOp::Pref { key, value } => {
            let valid = match key.as_str() {
                "theme" => matches!(value.as_str(), Some("system" | "light" | "dark")),
                "sendKey" => matches!(value.as_str(), Some("return" | "commandReturn")),
                "switchCarry" => matches!(value.as_str(), Some("file" | "summary" | "clean")),
                "newChatModel" => value.is_null() || valid_model_choice(&value),
                "recentModels" => valid_model_choice(&value),
                "favoriteModels" => value.as_array().is_some_and(|models| {
                    let mut seen = std::collections::BTreeSet::new();
                    models.iter().all(|model| {
                        valid_model_choice(model)
                            && seen.insert((model["provider"].as_str(), model["model"].as_str()))
                    })
                }),
                "terminalHost" => matches!(value.as_str(), Some("pty" | "tmux")),
                "fontSans" => matches!(
                    value.as_str(),
                    Some("swarm" | "system" | "helvetica" | "avenir")
                ),
                "fontMono" => matches!(
                    value.as_str(),
                    Some("swarm" | "system" | "menlo" | "monaco")
                ),
                "chatDetail" => matches!(value.as_str(), Some("compact" | "full")),
                "usageHUDAsked" | "notices.post" | "notices.sound" | "notices.done"
                | "notices.badge" => value.is_boolean(),
                _ => return Err("unknown preference".into()),
            };
            if !valid {
                return Err(format!("invalid value for {key}"));
            }
            let (section, name) = key
                .split_once('.')
                .map_or((None, key.as_str()), |(section, name)| {
                    (Some(section), name)
                });
            let prefs = prefs_object(&mut owner.prefs, section)?;
            if key == "recentModels" {
                put_recent(prefs, value);
            } else if key == "newChatModel" && value.is_null() {
                prefs.remove(name);
            } else {
                prefs.insert(name.into(), value);
            }
        }
        ChoiceOp::MuteProject { project, muted } => {
            if !tree.projects.iter().any(|p| p.path == project) {
                return Err("unknown project".into());
            }
            let paths = prefs_object(&mut owner.prefs, Some("notices"))?
                .entry("mutedProjects")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or("prefs.notices.mutedProjects must be a list")?;
            paths.retain(|path| path != project.as_str());
            if muted {
                paths.push(project.into());
            }
        }
        op => apply_tab(owner, state, tree, op)?,
    }
    Ok(())
}

impl OwnerChoices {
    pub fn remember_model(&mut self, provider: String, model: String) -> Result<bool, String> {
        if !valid_recent_names(&provider, &model) {
            return Err("invalid value for recentModels".into());
        }
        let value = serde_json::json!({ "provider": provider, "model": model });
        Ok(put_recent(prefs_object(&mut self.prefs, None)?, value))
    }
}

fn put_recent(prefs: &mut serde_json::Map<String, Value>, value: Value) -> bool {
    let mut models = vec![value];
    if let Some(old) = prefs.get("recentModels").and_then(Value::as_array) {
        for model in old.iter().filter(|model| {
            model_choice(model).is_some_and(|(provider, model)| valid_recent_names(provider, model))
        }) {
            if !models.contains(model) {
                models.push(model.clone());
            }
            if models.len() == 4 {
                break;
            }
        }
    }

    let next = Value::Array(models);
    if prefs.get("recentModels") == Some(&next) {
        return false;
    }
    prefs.insert("recentModels".into(), next);
    true
}

fn model_choice(value: &Value) -> Option<(&str, &str)> {
    if value.as_object()?.len() != 2 {
        return None;
    }

    value["provider"].as_str().zip(value["model"].as_str())
}

fn valid_model_choice(value: &Value) -> bool {
    model_choice(value).is_some_and(|(provider, model)| valid_model_names(provider, model))
}

fn valid_recent_names(provider: &str, model: &str) -> bool {
    valid_model_names(provider, model)
        // Already-started Pi settings can name an ID with spaces. Recent shows it, but
        // a choice from the browser must still pass the launch's one-word guard.
        || (provider == "pi" && model.contains(' ') && !model.trim().is_empty()
            && !model.starts_with('-') && !model.chars().any(char::is_control))
}

fn valid_model_names(provider: &str, model: &str) -> bool {
    crate::providers::Provider::parse(provider).is_some() && crate::config::valid_name(model)
}

/// `prefs`, or its `section` object made when absent. A value of another type is refused, not
/// replaced, so a Swift field that Rust does not know survives.
fn prefs_object<'a>(
    prefs: &'a mut Value,
    section: Option<&str>,
) -> Result<&'a mut serde_json::Map<String, Value>, String> {
    let prefs = prefs.as_object_mut().ok_or("prefs must be an object")?;
    match section {
        None => Ok(prefs),
        Some(section) => prefs
            .entry(section)
            .or_insert_with(object)
            .as_object_mut()
            .ok_or_else(|| format!("prefs.{section} must be an object")),
    }
}

fn rename(names: &mut BTreeMap<String, String>, key: String, name: String) {
    if name.trim().is_empty() {
        names.remove(&key);
    } else {
        names.insert(key, name.trim().into());
    }
}

fn validate_fold(tree: &Tree, id: &str) -> Result<(), String> {
    if matches!(id, PINNED | MORE_PROJECTS)
        || tree.workspace(id).is_some()
        || tree.projects.iter().any(|p| p.list_id() == id)
        || tree.chats().any(|c| c.row_id() == id)
        || id
            .strip_prefix("archived:")
            .and_then(|path| tree.workspace(path))
            .is_some_and(|(_, w)| !w.archived.is_empty())
        || id.strip_prefix("archived:project:").is_some_and(|path| {
            tree.projects
                .iter()
                .any(|p| p.path == path && p.workspaces.iter().any(|w| !w.archived.is_empty()))
        })
    {
        Ok(())
    } else {
        Err("unknown fold id".into())
    }
}
