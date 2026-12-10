// Codex sandbox, worktree, and socket launch tests.
use super::*;

#[test]
fn a_codex_writable_root_has_no_symlink_in_its_path() {
    let dir = std::env::temp_dir().join(format!("swarm-writable-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("real/.swarm")).unwrap();
    std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
    let mut codex = role(Provider::Codex);
    codex.sandbox = Some("workspace-write".into());
    let args = argv(
        "coder",
        "coder",
        &codex,
        &dir.join("link").to_string_lossy(),
        std::path::Path::new("/"),
    )
    .unwrap();
    let real = std::fs::canonicalize(dir.join("real/.swarm")).unwrap();
    let root = format!(
        "{}=\"write\"",
        serde_json::to_string(&real.to_string_lossy()).unwrap()
    );
    assert!(args.iter().any(|arg| arg.contains(&root)), "{args:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_codex_seat_in_a_linked_worktree_can_write_its_git_dir() {
    let dir = std::env::temp_dir().join(format!("swarm-worktree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let repo = dir.join("repo");
    let tree = dir.join("tree");
    git(&["init", "-q", &repo.to_string_lossy()]);
    // An orphan worktree needs no commit.
    let (repo_arg, tree_arg) = (repo.to_string_lossy(), tree.to_string_lossy());
    git(&[
        "-C", &repo_arg, "worktree", "add", "-q", "--orphan", &tree_arg,
    ]);
    let mut codex = role(Provider::Codex);
    codex.sandbox = Some("workspace-write".into());
    let profile = |cwd: &std::path::Path| {
        let args = argv("coder", "coder", &codex, "/home", cwd).unwrap();
        args.into_iter()
            .find(|arg| arg.starts_with("permissions.swarm-code="))
            .unwrap()
    };
    let common = repo.join(".git").to_string_lossy().into_owned();
    assert!(profile(&tree).contains(&format!(
        r#","{common}"="write","{common}/hooks"="read","{common}/config"="read","{common}/modules"="read","{common}/worktrees/tree"="write","{common}/worktrees/tree/config.worktree"="read"}}"#
    )));
    // The main checkout's git dir is inside the workspace, which `.git` already covers.
    assert!(!profile(&repo).contains(&common));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_codex_chat_on_a_hubs_main_reads_main_and_writes_the_worktrees_beside_it() {
    let dir = crate::task::tests::hub_fixture("launch");
    let mut codex = role(Provider::Codex);
    codex.sandbox = Some("workspace-write".into());
    let args = argv("coder", "coder", &codex, "/home", &dir.join("wt/main")).unwrap();
    let profile = args
        .iter()
        .find(|arg| arg.starts_with("permissions.swarm-code="))
        .unwrap();
    let (wt, common) = (dir.join("wt"), dir.join(".bare"));
    let (wt, common) = (wt.to_string_lossy(), common.to_string_lossy());
    assert!(
        profile.contains(r#"":workspace_roots"={"."="read",".codex"="read",".agents"="read"}"#)
    );
    assert!(profile.contains(&format!(r#""{wt}"="write","{wt}/main/tmp"="write""#)));
    assert!(profile.contains(&format!(r#""{common}/worktrees/main"="read""#)));
    assert!(profile.contains(&format!(r#""{common}/HEAD"="read""#)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_a_building_codex_seat_may_reach_the_package_hosts() {
    let mut codex = role(Provider::Codex);
    codex.sandbox = Some("workspace-write".into());
    let profile = |role: &str| {
        argv("seat", role, &codex, "/home", std::path::Path::new("/"))
            .unwrap()
            .into_iter()
            .find(|arg| arg.starts_with("permissions.swarm-code="))
            .unwrap()
    };
    let uv = |role: &str| {
        argv("seat", role, &codex, "/home", std::path::Path::new("/"))
            .unwrap()
            .iter()
            .any(|arg| arg.starts_with("shell_environment_policy.set.UV_CACHE_DIR="))
    };
    assert!(uv("code.routine") && !uv("review.deep"));
    for role in ["code.routine", "code.complex", "build", "checker"] {
        assert!(
            profile(role).contains(r#""allow"},domains={"pypi.org"="allow","#),
            "{role}"
        );
    }
    for role in ["review.deep", "council.gpt", "search.web"] {
        assert!(!profile(role).contains("domains="), "{role}");
    }
}

#[test]
fn a_codex_seat_may_reach_the_tmux_socket_folder_tmux_names() {
    assert_eq!(
        tmux_socket_dir(Some("/no/such/dir"), 7),
        "/no/such/dir/tmux-7"
    );
    let tmp = std::fs::canonicalize("/tmp").unwrap();
    let tmp = format!("{}/tmux-7", tmp.to_string_lossy());
    assert_eq!(tmux_socket_dir(None, 7), tmp);
    assert_eq!(tmux_socket_dir(Some(""), 7), tmp);
}

#[test]
fn a_codex_seat_may_reach_only_its_chair_host_socket() {
    assert_eq!(pty_socket(None, None, 0), None);
    assert_eq!(pty_socket(Some(""), None, 0), None);
    // A socket that is not bound yet still gets /tmp resolved, as the sandbox resolves it.
    let tmp = std::fs::canonicalize("/tmp").unwrap();
    assert_eq!(
        pty_socket(Some("/tmp/swarm-test-none/ab.sock"), None, 0),
        Some(tmp.join("swarm-test-none/ab.sock").display().to_string())
    );
    let dir = std::env::temp_dir().join(format!("pty-socket-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cd.sock");
    let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    let named = path.to_string_lossy().into_owned();
    assert_eq!(
        pty_socket(Some(&named), None, 0),
        Some(std::fs::canonicalize(&path).unwrap().display().to_string())
    );
    let _ = std::fs::remove_dir_all(&dir);
}
