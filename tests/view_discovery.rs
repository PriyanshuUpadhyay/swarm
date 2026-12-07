mod sidebar_fixture;
use serde_json::{Value, json};
use sidebar_fixture::ChoicesHome;
use std::{fs, path::Path, process::Command};
use swarm::view::{
    choices::OwnerChoices,
    discovery::{self, Discovery},
    fields::FieldReader,
    github, tree,
};

fn chat_snapshot(cwd: &Path, log: &Path) -> Value {
    json!({
        "sessions": [{"id":"chat","cwd":cwd,"chair_log":log,"agents":1,"adapter":"tmux-swarm","chair_provider":"codex","created_at":1}],
        "agents": {"chat":[{"id":"orchestrator","alive":true,"pane":"fixture","state":"working"}]},
    })
}

#[test]
fn github_remote_identity_rejects_foreign_or_ambiguous_urls() {
    for remote in [
        "git@github.com:Owner/Repo.git",
        "https://github.com/Owner/Repo",
        "ssh://git@github.com/Owner/Repo.git",
    ] {
        assert_eq!(github::repository(remote).as_deref(), Some("owner/repo"));
    }
    for remote in [
        "https://evil.com/owner/repo",
        "https://github.com/owner/repo?token=x",
        "https://github.com/owner/../repo",
        "https://github.com/owner/repo/extra",
        "git@github.com:owner/repo#fragment",
    ] {
        assert!(github::repository(remote).is_none());
    }
}
#[test]
fn branch_totals_count_only_committed_changes_from_the_merge_base() {
    let home = ChoicesHome::new();
    let repo = home.root.join("repo");
    fs::create_dir(&repo).unwrap();
    let repo = fs::canonicalize(repo).unwrap();

    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };

    git(&["init", "-qb", "main"]);
    fs::write(repo.join("lines"), "keep\nremove\n").unwrap();
    git(&["add", "lines"]);
    git(&["commit", "-qm", "base"]);
    git(&["switch", "-qc", "feature"]);
    fs::write(repo.join("lines"), "keep\nadd one\nadd two\n").unwrap();
    git(&["commit", "-qam", "change"]);
    fs::write(repo.join("lines"), "uncommitted\n").unwrap();

    let log = home.root.join("chair.jsonl");
    fs::write(
        &log,
        "{\"type\":\"user\",\"message\":{\"content\":\"Change lines\"}}\n",
    )
    .unwrap();
    let mut snapshot = chat_snapshot(&repo, &log);
    let mut discovery = Discovery::default();
    let owner = OwnerChoices::default();
    discovery.augment(&mut snapshot, &owner, 100);
    let tree = tree::build(&snapshot, &owner);
    let mut reader = FieldReader::default();
    reader.select(repo.to_str());
    reader.refresh_fields(&tree, &owner, 100);

    assert_eq!(
        serde_json::to_value(reader.fields.get(repo.to_str().unwrap())).unwrap()["diff"],
        json!({"addedLines":2,"removedLines":1})
    );
}
#[test]
fn project_id_is_shared_by_worktrees_and_falls_back_to_the_folder() {
    let root = std::env::temp_dir().join(format!("swarm-project-id-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let root = fs::canonicalize(root).unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).status().unwrap().success());
    };
    let hub = root.join("hub");
    git(&["init", "-q", "--bare", hub.join(".bare").to_str().unwrap()]);
    let bare = hub.join(".bare");
    git(&[
        "-C",
        bare.to_str().unwrap(),
        "worktree",
        "add",
        "-q",
        "--orphan",
        "-b",
        "main",
        hub.join("main").to_str().unwrap(),
    ]);
    git(&[
        "-C",
        bare.to_str().unwrap(),
        "worktree",
        "add",
        "-q",
        "--orphan",
        "-b",
        "side",
        hub.join("side").to_str().unwrap(),
    ]);
    let workers = hub.join("main/.herdr/workers");
    fs::create_dir_all(&workers).unwrap();
    let expected = format!("repository:{}", bare.display());
    for path in [hub.join("main"), hub.join("side"), workers] {
        assert_eq!(discovery::project_id(path.to_str().unwrap()), expected);
    }
    let plain = root.join("plain");
    fs::create_dir(&plain).unwrap();
    assert_eq!(
        discovery::project_id(plain.to_str().unwrap()),
        format!("folder:{}", plain.display())
    );
    fs::remove_dir_all(&root).unwrap();
}
