mod sidebar_fixture;
mod tab_fixture;
include!("view_tab_sidebar/pr_groups.rs");
use serde_json::{Value, json};
use sidebar_fixture::*;
use std::collections::BTreeMap;
use swarm::view::{
    choices::{self, ChoiceOp, OwnerChoices, ViewState},
    tabs::{self},
};
use tab_fixture::*;

fn waiting_agent(question: &str) -> Value {
    let mut waiting = agent("orchestrator", "blocked");
    waiting["prompt"] = json!({"id":"choose","question":question,"choices":["Yes","No"]});
    waiting
}

#[test]
fn continued_tab_key_survives_session_change() {
    let mut current = session("next", "/repo/wt/main", 2);
    current["continuation_of"] = json!("old");
    let snap = snapshot(
        vec![session("old", "/repo/wt/main", 1), current],
        json!({"old":[agent("orchestrator","ended")],"next":[agent("orchestrator","ended")]}),
    );
    let tree = swarm::view::tree::build(&snap, &owner());
    let mut owner = owner();
    owner.tabs.insert("/repo/wt/main".into(), strip(&["old"]));
    let mut state = ViewState::default();
    state
        .selected_chats
        .insert("/repo/wt/main".into(), "old".into());
    state.selected_workspace = Some("/repo/wt/main".into());
    let view = tabs::view(&tree, &owner, &state, "/repo/wt/main", 1, &BTreeMap::new()).unwrap();
    assert_eq!(view.tabs[0].id, "old");
    assert_eq!(view.tabs[0].session.as_deref(), Some("next"));
    assert!(!view.tabs[0].can_close);
    assert!(view.tabs[0].can_hide);
    choices::apply(
        &mut owner,
        &mut state,
        &tree,
        ChoiceOp::SelectedChat {
            workspace: "/repo/wt/main".into(),
            chat: Some("next".into()),
            recording_history: true,
        },
        1,
    )
    .unwrap();
    assert_eq!(owner.tabs["/repo/wt/main"].open, ["old"]);
}

#[test]
fn sidebar_keeps_waiting_chats_in_place_and_counts_every_hidden_project_chat() {
    let now = 700_000;
    let prompt = waiting_agent("Approve this change?");
    let mut sessions: Vec<_> = (1..=6)
        .map(|i| session(&format!("quiet-{i}"), "/repo/wt/main", now - i))
        .collect();
    sessions.extend([
        session("asks", "/repo/wt/feature", now - 9),
        session("quiet-wait", "/repo/wt/main", 1),
        session("old", "/repo/wt/main", 2),
    ]);
    let mut snap = snapshot(
        sessions,
        json!({
            "asks": [prompt], "quiet-wait": [agent("orchestrator", "blocked")],
        }),
    );
    snap["projects"].as_array_mut().unwrap().push(json!({
        "id":"folder:/notes","path":"/notes","launch_directory":"/notes",
        "workspaces":[{"path":"/notes"}],
    }));

    let mut owner = owner();
    owner.project_paths.push("/notes".into());
    let tree = swarm::view::tree::build(&snap, &owner);
    let mut state = ViewState::default();
    let show = |state: &ViewState| {
        swarm::view::tree::sections(&tree, &owner, state, false, now, &Default::default())
    };
    let display = show(&state);

    assert_eq!(
        display.iter().map(|s| s.kind).collect::<Vec<_>>(),
        ["project", "more-projects"]
    );
    let project = &display[0].rows;
    let asks = project.iter().find(|r| r.id == "chat:asks").unwrap();
    let quiet_wait = project.iter().find(|r| r.id == "chat:quiet-wait").unwrap();
    assert!(asks.needs_you);
    assert_eq!(asks.detail, "Approve this change?");
    assert!(!quiet_wait.needs_you);
    assert!(!project.iter().any(|r| r.id == "chat:old"));
    assert_eq!(project.last().unwrap().title, "… 2 more");

    state.expanded_lists.insert("project:/repo".into());
    assert!(show(&state)[0].rows.iter().any(|r| r.id == "chat:old"));
}

#[test]
fn needs_you_sends_one_cut_question_and_keeps_the_full_prompt() {
    use swarm::view::tree;
    let question = format!("Keep all of this? {}", "more ".repeat(45));
    let waiting = waiting_agent(&question);
    let snap = snapshot(
        vec![session("ask", "/repo/wt/feature", 1)],
        json!({"ask":[waiting]}),
    );

    let mut owner = owner();
    owner.fields.chat.push("question".into());
    let tree = tree::build(&snap, &owner);
    let state = ViewState::default();
    let fields = BTreeMap::new();
    let display = tree::sections(&tree, &owner, &state, false, 100, &fields);
    assert_eq!(display[0].kind, "project");
    let row = &display[0].rows[0];
    assert!(row.needs_you);
    assert!(row.detail.starts_with("Keep all of this?") && row.detail.ends_with('…'));
    assert!(row.detail.chars().count() <= 80);
    assert!(!row.fields.iter().any(|f| f.field == "question"));

    let catalog = tree::chat_catalog(&tree, &owner, &state, 100, &fields);
    assert!(catalog[0].needs_you);
    assert!(catalog[0].detail.is_empty());
    assert!(!catalog[0].fields.iter().any(|f| f.field == "question"));
    assert_eq!(
        tree.chats().next().unwrap().agents[0]["prompt"]["question"],
        question
    );
}

#[test]
fn a_list_can_return_to_the_saved_five_chat_cut_and_needs_you_list_is_gone() {
    use swarm::view::tree;
    let sessions = (0..6)
        .map(|i| session(&format!("chat-{i}"), "/repo/wt/main", i))
        .collect();

    let mut owner = owner();
    owner.pinned.insert("/repo/wt/main".into());
    let tree = tree::build(&snapshot(sessions, json!({})), &owner);
    let mut state = ViewState::default();
    state.expanded_lists.insert("pinned".into());
    let expanded = tree::sections(&tree, &owner, &state, false, 100, &BTreeMap::new());
    assert!(
        expanded[0]
            .rows
            .last()
            .is_some_and(|r| r.kind == "more" && r.expanded)
    );

    let op =
        serde_json::from_value(json!({"op":"expand_list","id":"pinned","expanded":false})).unwrap();
    choices::apply(&mut owner, &mut state, &tree, op, 100).unwrap();
    assert!(!state.expanded_lists.contains("pinned"));
    let cut = tree::sections(&tree, &owner, &state, false, 100, &BTreeMap::new());
    assert_eq!(cut[0].rows.last().unwrap().title, "… 1 more");

    let retired =
        serde_json::from_value(json!({"op":"expand_list","id":"needs-you","expanded":true}))
            .unwrap();
    assert!(choices::apply(&mut owner, &mut state, &tree, retired, 100).is_err());
}

#[test]
fn the_first_shown_chat_stands_for_its_workspace_without_a_workspace_row() {
    use swarm::view::tree;
    let now = 10 * 86_400;
    let main = "/repo/wt/main";
    let feature = "/repo/wt/feature";
    let flat = "/repo/wt/empty";
    let waiting = waiting_agent("Approve?");

    let sessions = vec![
        session("main-first", main, now),
        session("main-second", main, now - 1),
        session("feature-waiting", feature, now),
        session("feature-old", feature, 1),
        session("flat-recent", flat, now),
        session("flat-old", flat, 1),
    ];
    let agents =
        json!({"main-first":[waiting], "main-second":[waiting], "feature-waiting":[waiting]});
    let owner = owner();
    let tree = tree::build(&snapshot(sessions, agents), &owner);
    let mut state = ViewState::default();

    let show = |state: &ViewState| {
        tree::sections(&tree, &owner, state, false, now, &BTreeMap::new())
            .into_iter()
            .flat_map(|section| section.rows)
            .collect::<Vec<_>>()
    };

    let stands = |rows: &[tree::SidebarRow]| {
        rows.iter()
            .filter(|r| r.stands_for_workspace)
            .map(|r| r.id.clone())
            .collect::<Vec<_>>()
    };
    let cut = show(&state);
    assert!(cut.iter().any(|r| r.kind == "workspace" && r.id == main));
    let expected = ["chat:feature-waiting", "chat:flat-recent"];
    assert_eq!(stands(&cut), expected);
    assert!(!cut.iter().any(|r| r.id == "chat:feature-old"));

    state.expanded_lists.insert("project:/repo".into());
    let all = show(&state);
    assert_eq!(stands(&all), expected);
    assert!(all.iter().any(|r| r.id == "chat:flat-old"));
}

#[test]
fn pinned_cuts_only_the_chats_it_can_reveal() {
    use swarm::view::tree;
    let folded = "/repo/wt/main";
    let open = "/repo/wt/feature";
    let sessions = [folded, open]
        .into_iter()
        .flat_map(|path| (0..7).map(move |i| session(&format!("{path}-{i}"), path, i)))
        .collect();
    let mut owner = owner();
    owner.pinned.extend([folded.into(), open.into()]);
    let tree = tree::build(&snapshot(sessions, json!({})), &owner);
    let mut state = ViewState::default();
    state.fold(folded, true);

    let cut = tree::sections(&tree, &owner, &state, false, 100, &BTreeMap::new());
    assert!(cut[0].rows.iter().any(|r| r.id == folded && !r.expanded));
    assert_eq!(cut[0].rows.iter().filter(|r| r.kind == "chat").count(), 5);
    assert_eq!(cut[0].rows.last().unwrap().title, "… 2 more");

    // An unread chat past the cut stays in view (ADR 0176).
    let mut unread = state.clone();
    unread.last_seen.insert(format!("{open}-1"), 0);
    let kept = tree::sections(&tree, &owner, &unread, false, 100, &BTreeMap::new());
    assert!(
        kept[0]
            .rows
            .iter()
            .any(|r| r.id == format!("chat:{open}-1"))
    );
    assert_eq!(kept[0].rows.last().unwrap().title, "… 1 more");

    let op = serde_json::from_value(json!({"op":"expand_list","id":"pinned"})).unwrap();
    choices::apply(&mut owner, &mut state, &tree, op, 100).unwrap();
    let all = tree::sections(&tree, &owner, &state, false, 100, &BTreeMap::new());
    assert_eq!(all[0].rows.iter().filter(|r| r.kind == "chat").count(), 7);
}

#[test]
fn every_chat_shows_in_the_sidebar_whether_or_not_its_tab_is_open() {
    let tree = tree();
    let mut owner = owner();
    let mut state = ViewState::default();
    let rows = |owner: &OwnerChoices, state: &ViewState| -> Vec<String> {
        swarm::view::tree::sections(&tree, owner, state, false, 1, &BTreeMap::new())
            .into_iter()
            .flat_map(|s| s.rows)
            .map(|r| r.id)
            .collect()
    };
    let before = rows(&owner, &state);
    assert!(before.contains(&"chat:design".to_owned()));
    assert!(before.contains(&"chat:review".to_owned()));
    // Opening, moving or closing a tab does not change the sidebar (ADR 0115).
    for chat in ["review", "design"] {
        let op = ChoiceOp::OpenTab {
            workspace: "/repo/wt/main".into(),
            chat: chat.into(),
        };
        choices::apply(&mut owner, &mut state, &tree, op, 1).unwrap();
    }
    assert_eq!(rows(&owner, &state), before);
    let op = ChoiceOp::CloseTab {
        workspace: "/repo/wt/main".into(),
        chat: "review".into(),
    };
    choices::apply(&mut owner, &mut state, &tree, op, 1).unwrap();
    assert_eq!(rows(&owner, &state), before);
}

#[test]
fn an_open_old_chat_shows_and_moves_no_other_row() {
    use swarm::view::tree;
    // At this time "active" had a message just now and "old" is older than seven days. "old"
    // started later, so it sits above "active" in start order.
    let now = 1_000_000;
    let mut active = session("active", "/repo", 1);
    active["last_message_at"] = json!(now - 10);
    let snap = folder_snapshot(vec![active, session("old", "/repo", 5)], json!({}));

    let mut owner = OwnerChoices::default();
    owner.project_paths.push("/repo".into());
    let tree = tree::build(&snap, &owner);
    let state = ViewState {
        selected_workspace: Some("/repo".into()),
        selected_chats: [("/repo".into(), "old".into())].into(),
        ..Default::default()
    };

    // The open chat takes its start-order place, no workspace row comes in, and the worktree
    // marks stay on the active row (owner, ADR 0176).
    let rows = tree::sections(&tree, &owner, &state, false, now, &BTreeMap::new())
        .remove(0)
        .rows;
    assert_eq!(
        rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["chat:old", "chat:active"]
    );
    assert!(!rows[0].stands_for_workspace && rows[1].stands_for_workspace);

    // With "Show all" on, "old" shows anyway, so it stands for the worktree as before.
    let mut all = state.clone();
    all.expanded_lists.insert("project:/repo".into());
    let rows = tree::sections(&tree, &owner, &all, false, now, &BTreeMap::new())
        .remove(0)
        .rows;
    assert!(rows[0].stands_for_workspace && !rows[1].stands_for_workspace);
}

#[test]
fn an_open_chat_joins_its_worktree_below_the_workspace_row() {
    use swarm::view::tree;
    // "x" is old and starts last. "b" on main and "a1", "a2" on feature are active.
    let now = 1_000_000;
    let mut sessions = vec![session("x", "/repo/wt/feature", 300)];
    for (id, path, at) in [
        ("b", "/repo/wt/main", 200),
        ("a1", "/repo/wt/feature", 100),
        ("a2", "/repo/wt/feature", 50),
    ] {
        let mut chat = session(id, path, at);
        chat["last_message_at"] = json!(now - 10);
        sessions.push(chat);
    }

    let tree = tree::build(&snapshot(sessions, json!({})), &owner());
    let state = ViewState {
        selected_workspace: Some("/repo/wt/feature".into()),
        selected_chats: [("/repo/wt/feature".into(), "x".into())].into(),
        ..Default::default()
    };

    // The feature row stays where its active chats put it, and "x" joins it (ADR 0176).
    let rows = tree::sections(&tree, &owner(), &state, false, now, &BTreeMap::new());
    let ids: Vec<_> = rows[0].rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        ["chat:b", "/repo/wt/feature", "chat:x", "chat:a1", "chat:a2"]
    );
}

#[test]
fn an_open_chat_carries_the_marks_of_a_worktree_with_no_other_row() {
    use swarm::view::tree;
    // "b" on main is active; "x" is the only chat on feature, and it is old.
    let now = 1_000_000;
    let mut b = session("b", "/repo/wt/main", 200);
    b["last_message_at"] = json!(now - 10);
    let snap = snapshot(vec![session("x", "/repo/wt/feature", 300), b], json!({}));
    let tree = tree::build(&snap, &owner());
    let state = ViewState {
        selected_workspace: Some("/repo/wt/feature".into()),
        selected_chats: [("/repo/wt/feature".into(), "x".into())].into(),
        ..Default::default()
    };

    // No other row stands for feature, so the open chat does (owner, ADR 0176).
    let rows = tree::sections(&tree, &owner(), &state, false, now, &BTreeMap::new());
    let x = rows[0].rows.iter().find(|r| r.id == "chat:x").unwrap();
    assert!(x.stands_for_workspace);
}

#[test]
fn a_chat_opened_while_unread_keeps_its_project_in_view() {
    use swarm::view::tree;
    // The project shows only because its old chat is unread.
    let now = 1_000_000;
    let snap = folder_snapshot(vec![session("old", "/repo", 5)], json!({}));
    let mut owner = OwnerChoices::default();
    owner.project_paths.push("/repo".into());
    let tree = tree::build(&snap, &owner);
    let mut state = ViewState::default();
    state.last_seen.insert("old".into(), 0);

    // Opening marks it read, and it stays active until another chat opens, also after its
    // tab closes and when it opens again (owner, ADR 0176).
    let (workspace, chat) = ("/repo", "old");

    let open = ChoiceOp::OpenTab {
        workspace: workspace.into(),
        chat: chat.into(),
    };
    let select = ChoiceOp::SelectedChat {
        workspace: workspace.into(),
        chat: Some(chat.into()),
        recording_history: true,
    };
    let close = ChoiceOp::CloseTab {
        workspace: workspace.into(),
        chat: chat.into(),
    };

    for op in [open.clone(), select.clone(), close, open, select] {
        choices::apply(&mut owner, &mut state, &tree, op, now).unwrap();
        let sections = tree::sections(&tree, &owner, &state, false, now, &BTreeMap::new());
        assert_eq!(sections[0].id, "project:folder:/repo");
    }
}

#[test]
fn an_open_chat_alone_in_view_of_its_worktree_gets_no_workspace_row() {
    use swarm::view::tree;
    // Five new chats on main fill the cut, so the active "a1" and "a2" on feature fold.
    let now = 1_000_000;
    let mut sessions: Vec<_> = (1..=5)
        .map(|i| session(&format!("b{i}"), "/repo/wt/main", now - 100 + i))
        .collect();
    sessions.push(session("x", "/repo/wt/feature", 300));
    for (id, at) in [("a1", 100), ("a2", 50)] {
        let mut chat = session(id, "/repo/wt/feature", at);
        chat["last_message_at"] = json!(now - 10);
        sessions.push(chat);
    }

    let tree = tree::build(&snapshot(sessions, json!({})), &owner());
    let state = ViewState {
        selected_workspace: Some("/repo/wt/feature".into()),
        selected_chats: [("/repo/wt/feature".into(), "x".into())].into(),
        ..Default::default()
    };

    // "x" is a plain row with the worktree marks, and no feature row comes in (ADR 0176).
    let rows = tree::sections(&tree, &owner(), &state, false, now, &BTreeMap::new());
    let rows = &rows[0].rows;

    assert_eq!(
        rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [
            "/repo/wt/main",
            "chat:b5",
            "chat:b4",
            "chat:b3",
            "chat:b2",
            "chat:b1",
            "chat:x",
            "more:project:/repo"
        ]
    );
    assert!(rows[6].stands_for_workspace && rows[6].depth == 0);
}

#[test]
fn sidebar_groups_detached_pr_review_worktree_with_its_head_ref_branch_and_keeps_fork_main_separate()
 {
    use swarm::view::tree;
    let now = 1_000_000;
    let mut snap = snapshot(
        vec![
            session("dev", "/repo/wt/feature", now - 10),
            session("rev", "/repo/wt/pr-42", now - 5),
            session("fork-rev", "/repo/wt/pr-99", now - 2),
            session("main-chat", "/repo/wt/main", now - 20),
        ],
        json!({}),
    );

    let review = json!({
        "path": "/repo/wt/pr-42",
        "branch": "feature",
        "detached": true,
        "pr_meta": {
            "repo": "example/project",
            "pr": 42,
            "headRefName": "feature",
            "isCrossRepository": false,
            "detachedOid": "1111111111111111111111111111111111111111"
        }
    });

    let fork_review = json!({
        "path": "/repo/wt/pr-99",
        "branch": "main",
        "detached": true,
        "pr_meta": {
            "repo": "example/project",
            "pr": 99,
            "headRefName": "main",
            "isCrossRepository": true,
            "detachedOid": "1111111111111111111111111111111111111111"
        }
    });

    snap["projects"][0]["workspaces"]
        .as_array_mut()
        .unwrap()
        .extend([review, fork_review]);

    let tree = tree::build(&snap, &owner());
    let rows = &tree::sections(
        &tree,
        &owner(),
        &ViewState::default(),
        false,
        now,
        &BTreeMap::new(),
    )[0]
    .rows;

    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "chat:fork-rev",
            "/repo/wt/feature",
            "chat:rev",
            "chat:dev",
            "chat:main-chat",
        ]
    );

    // The grouped review chat keeps its own workspace selection while nesting under the branch group.
    let rev = rows.iter().find(|r| r.id == "chat:rev").unwrap();
    assert_eq!(rev.parent_id.as_deref(), Some("/repo/wt/feature"));
    assert_eq!(rev.selection.as_ref().unwrap().workspace, "/repo/wt/pr-42");
    assert!(!rev.stands_for_workspace);

    // The fork PR targeting main stays a separate standalone chat, never grouped into main.
    let fork_rev = rows.iter().find(|r| r.id == "chat:fork-rev").unwrap();
    assert_eq!(fork_rev.parent_id, None);
}
