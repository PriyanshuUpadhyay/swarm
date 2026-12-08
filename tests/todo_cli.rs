mod common;

use common::{Home, cli::swarm_command, git::git};
use std::{fs, path::Path, process::Output};

fn todo(home: &Path, repo: &Path, args: &[&str]) -> Output {
    let mut args = args.to_vec();
    args.insert(0, "todo");
    swarm_command(home, &args)
        .current_dir(repo)
        .output()
        .unwrap()
}

/// A fresh git repo whose exclude file holds `exclude`, or is a folder when `exclude` is None.
fn repo(home: &Home, exclude: Option<&[u8]>) -> std::path::PathBuf {
    let repo = home.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);

    let path = repo.join(".git/info/exclude");
    let _ = fs::remove_file(&path);
    match exclude {
        Some(bytes) => fs::write(&path, bytes).unwrap(),
        None => fs::create_dir_all(&path).unwrap(),
    }
    repo
}

/// `drop` and `sweep` refuse a worktree that git status shows as changed, so `tmp/` must stay
/// out of it, also when the exclude file is not UTF-8 and has no final newline.
#[test]
fn add_keeps_tmp_out_of_git_status_with_any_exclude_bytes() {
    let home = Home::marked("todo-cli-exclude");
    let repo = repo(&home, Some(b"*.\xFF"));

    let added = todo(&home, &repo, &["add", "--for", "you", "Approve the push"]);
    assert!(added.status.success(), "{added:?}");

    assert_eq!(
        fs::read(repo.join(".git/info/exclude")).unwrap(),
        b"*.\xFF\n/tmp/\n"
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

/// `done` makes `tmp/` for its lock, also when it refuses, so it must add the exclude too.
#[test]
fn a_refused_done_leaves_git_status_clean() {
    let home = Home::marked("todo-cli-done");
    let repo = repo(&home, Some(b""));

    let refused = todo(&home, &repo, &["done", "1", "x"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no item #1"));

    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

/// A sandbox may refuse the write to git's folder; the item still goes on the list.
#[test]
fn add_records_the_item_when_the_exclude_cannot_be_written() {
    let home = Home::marked("todo-cli-sandbox");
    let repo = repo(&home, None);

    let added = todo(&home, &repo, &["add", "--for", "agents", "Fix test X"]);
    assert!(added.status.success(), "{added:?}");
    assert!(String::from_utf8_lossy(&added.stderr).contains("warning"));

    let listed = todo(&home, &repo, &["list"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("#1 [agents, open] Fix test X"));
}

/// A drop or sweep refusal names the worktree, because the reader often runs from main.
#[test]
fn in_acts_on_another_worktree_from_any_folder() {
    let home = Home::marked("todo-cli-in");
    let repo = repo(&home, Some(b""));
    let elsewhere = home.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let path = repo.to_str().unwrap();

    let added = todo(
        &home,
        &elsewhere,
        &["--in", path, "add", "--for", "you", "Approve"],
    );
    assert!(added.status.success(), "{added:?}");
    let closed = todo(&home, &elsewhere, &["done", "1", "approved", "--in", path]);
    assert!(closed.status.success(), "{closed:?}");

    let listed = todo(&home, &repo, &["list"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains("#1 [you, done] Approve"));
    assert!(!elsewhere.join("tmp").exists());
}
