use serde_json::json;
use std::{fs, path::PathBuf, process::Command};
use swarm::view::{
    changes::{self, Mode},
    choices::{self, OwnerChoices, ViewState},
    discovery::Discovery,
    lifecycle, tree,
};

struct Fixture {
    root: PathBuf,
    repo: String,
}
impl Fixture {
    fn new() -> Self {
        let root = fs::canonicalize(std::env::var("HOME").unwrap()).unwrap();
        let repo = root.join("project").to_string_lossy().into_owned();
        fs::create_dir(&repo).unwrap();
        lifecycle::check_git(&repo, &["init", "-q", "-b", "main"]).unwrap();
        lifecycle::check_git(&repo, &["config", "user.name", "Fixture"]).unwrap();
        lifecycle::check_git(&repo, &["config", "user.email", "fixture@example.com"]).unwrap();
        lifecycle::check_git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/example/project.git",
            ],
        )
        .unwrap();
        Self { root, repo }
    }
    fn git(&self, args: &[&str]) -> String {
        lifecycle::check_git(&self.repo, args).unwrap()
    }
    fn write(&self, name: &str, contents: &str) {
        fs::write(PathBuf::from(&self.repo).join(name), contents).unwrap();
    }
    fn commit(&self) {
        self.git(&["add", "."]);
        self.git(&["-c", "commit.gpgsign=false", "commit", "-qm", "fixture"]);
    }
}
macro_rules! isolated {
    ($name:ident, |$fixture:ident| $body:block) => {
        #[test]
        fn $name() {
            if std::env::var("SWARM_PANEL_CASE").ok().as_deref() != Some(stringify!($name)) {
                let root = std::env::temp_dir().join(format!("swarm-panel-{}", uuid::Uuid::now_v7()));
                fs::create_dir_all(root.join("bin")).unwrap();
                use std::os::unix::fs::PermissionsExt;
                fs::write(root.join("bin/gh"), r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/gh-calls"
case "$1 $2" in
 'repo view')
   if [ "$3" = github.com/example/project ]; then
     printf '{"nameWithOwner":"example/project","parent":{"owner":{"login":"parent"},"name":"project"}}\n'
   else
     printf '{"nameWithOwner":"%s","parent":null}\n' "${3#github.com/}"
   fi ;;
 'pr list')
   case "$4" in
     github.com/example/project) cat "$HOME/pr-list" ;;
     github.com/fork/project|github.com/parent/project)
       owner=${4#github.com/}
       file="$HOME/pr-${owner%/project}"
       if [ -f "$file" ]; then cat "$file"; else printf '[]\n'; fi ;;
     *) printf '[]\n' ;;
   esac ;;
 'pr view') cat "$HOME/pr-view" ;;
 'issue list') printf '[{"number":7,"title":"Fix Sidebar","body":"Use less space","state":"OPEN"}]\n' ;;
 'issue view') printf '{"number":7,"title":"Fix Sidebar","body":"Use less space","state":"OPEN"}\n' ;;
 *) exit 1 ;;
esac
"#).unwrap();
                fs::set_permissions(root.join("bin/gh"), fs::Permissions::from_mode(0o755)).unwrap();
                let out = Command::new(std::env::current_exe().unwrap()).args(["--exact", stringify!($name), "--nocapture"])
                    .env_clear().env("HOME", &root).env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
                    .env("GIT_CEILING_DIRECTORIES", fs::canonicalize(&root).unwrap()).env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", root.join(".gitconfig")).env("SWARM_PANEL_CASE", stringify!($name))
                    .envs(std::env::var("SWARM_GIT_BASELINE").ok().map(|value| ("SWARM_GIT_BASELINE", value))).output().unwrap();
                fs::remove_dir_all(root).unwrap();
                print!("{}", String::from_utf8_lossy(&out.stdout));
                assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
                return;
            }
            let $fixture = Fixture::new();
            $body
        }
    }
}

isolated!(local_layers_counts_and_literal_paths, |fixture| {
    fixture.write("file.txt", "base\n");
    fixture.write("deleted.txt", "gone\n");
    fixture.commit();
    fixture.write("file.txt", "base\nstaged\n");
    fixture.git(&["add", "file.txt"]);
    fixture.write("file.txt", "base\nstaged\nunstaged\n");
    fs::remove_file(PathBuf::from(&fixture.repo).join("deleted.txt")).unwrap();
    fixture.write("untracked.txt", "first\nsecond\n");
    fixture.write(":(glob)*", "literal\n");
    let listing = changes::list(&fixture.repo, &Mode::Local, None).unwrap();
    let files = listing["files"].as_array().unwrap();
    for layer in ["staged", "unstaged"] {
        let row = files
            .iter()
            .find(|r| r["path"] == "file.txt" && r["layer"] == layer)
            .unwrap();
        assert_eq!(row["added"], 1);
        assert_eq!(row["removed"], 0);
        let patch =
            changes::patch(&fixture.repo, "file.txt", &Mode::Local, None, Some(layer)).unwrap();
        assert_eq!(patch["added"], 1);
        assert!(
            patch["patch"]
                .as_str()
                .unwrap()
                .contains(&format!("+{layer}"))
        );
    }
    assert!(changes::patch(&fixture.repo, "file.txt", &Mode::Local, None, None).is_err());
    assert_eq!(
        files.iter().find(|r| r["path"] == "deleted.txt").unwrap()["removed"],
        1
    );
    let literal = changes::patch(&fixture.repo, ":(glob)*", &Mode::Local, None, None).unwrap();
    assert!(literal["patch"].as_str().unwrap().contains("+literal"));
    assert!(!literal["patch"].as_str().unwrap().contains("first"));
    assert_eq!(
        files.iter().find(|r| r["path"] == "untracked.txt").unwrap()["added"],
        2
    );
    fixture.write("large-untracked", &"long line\n".repeat(40_000));
    let large = changes::patch(&fixture.repo, "large-untracked", &Mode::Local, None, None).unwrap();
    assert_eq!(large["added"], 40_000);
    assert_eq!(large["is_truncated"], true);
    assert_eq!(large["full_lines"], 40_004);
    assert!(large["full_bytes"].as_u64().unwrap() > 400_000);
    fixture.write("no-newline", "last");
    let last = changes::patch(&fixture.repo, "no-newline", &Mode::Local, None, None).unwrap();
    assert!(
        last["patch"]
            .as_str()
            .unwrap()
            .contains("\\ No newline at end of file")
    );
    assert_eq!(
        last["full_bytes"].as_u64().unwrap(),
        last["patch"].as_str().unwrap().len() as u64
    );
});

isolated!(branch_comparison_caps_and_conflicts, |fixture| {
    fixture.write("file.txt", "base\n");
    fixture.commit();
    fixture.git(&["switch", "-qc", "feature"]);
    fixture.write("file.txt", &"new\n".repeat(1000));
    fixture.commit();
    let patch =
        changes::patch(&fixture.repo, "file.txt", &Mode::Branch, Some("main"), None).unwrap();
    assert_eq!(patch["added"], 1000);
    assert_eq!(patch["removed"], 1);
    assert_eq!(patch["is_truncated"], true);
    assert!(patch["full_lines"].as_u64().unwrap() > 1000);
    assert!(patch["patch"].as_str().unwrap().lines().count() <= 200);
    assert!(changes::list(&fixture.repo, &Mode::Branch, Some("--output=/tmp/escape")).is_err());
    fixture.git(&["switch", "-q", "main"]);
    fixture.write("file.txt", "other\n");
    fixture.commit();
    assert!(
        !lifecycle::git(&fixture.repo, &["merge", "feature"])
            .unwrap()
            .status
            .success()
    );
    let listing = changes::list(&fixture.repo, &Mode::Local, None).unwrap();
    assert_eq!(listing["files"][0]["layer"], "conflicted");
    let patch = changes::patch(
        &fixture.repo,
        "file.txt",
        &Mode::Local,
        None,
        Some("conflicted"),
    )
    .unwrap();
    assert!(patch["patch"].as_str().unwrap().contains("diff --cc"));
    assert_eq!(patch["added"], listing["files"][0]["added"]);
    assert_eq!(patch["removed"], listing["files"][0]["removed"]);
});

isolated!(
    preview_refuses_symlinks_traversal_binary_and_large_files,
    |fixture| {
        fixture.write("text", "hello\n");
        let file = changes::file(&fixture.repo, "text").unwrap();
        assert_eq!(file["preview"]["text"], "hello\n");
        fs::write(fixture.root.join("secret"), "private").unwrap();
        std::os::unix::fs::symlink(
            fixture.root.join("secret"),
            PathBuf::from(&fixture.repo).join("escape"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&fixture.root, PathBuf::from(&fixture.repo).join("parent"))
            .unwrap();
        for path in ["escape", "parent/secret"] {
            assert!(changes::file(&fixture.repo, path).unwrap()["notice"].is_string());
        }
        for path in ["../secret", "/etc/passwd", ".git/config", "a//b"] {
            assert!(changes::file(&fixture.repo, path).is_err());
        }
        fixture.write("binary", "a\0b");
        fixture.write("large", &"x".repeat(256 * 1024 + 1));
        for path in ["binary", "large"] {
            assert!(changes::file(&fixture.repo, path).unwrap()["notice"].is_string());
        }
    }
);

isolated!(
    setup_choice_preserves_defaults_and_workspace_creation_returns_only_its_keys,
    |fixture| {
        let home = fixture.root.join(".swarm");
        fs::create_dir(&home).unwrap();
        fs::write(home.join("swarm-home"), "fixture").unwrap();
        let mut owner = OwnerChoices::default();
        owner.project_paths.push(fixture.repo.clone());
        owner
            .project_defaults
            .insert(fixture.repo.clone(), json!({"custom":"keep"}));
        let mut snapshot = json!({"sessions":[],"agents":{}});
        Discovery::default().augment(&mut snapshot, &owner, 100);
        let tree = tree::build(&snapshot, &owner);
        let mut state = ViewState::default();
        let op = serde_json::from_value(
            json!({"op":"setup_script","project":fixture.repo,"setup_script":"printf ready"}),
        )
        .unwrap();
        choices::apply(&mut owner, &mut state, &tree, op, 100).unwrap();
        let request = serde_json::from_value(json!({"project":fixture.repo,"name":"task","mode":"new-branch","prefix":"","folder":"../workspaces"})).unwrap();
        let (_, defaults, _) =
            lifecycle::create_workspace(&home, &tree.projects[0], &owner, &request).unwrap();
        // Only the keys it changes; the caller merges them, so `custom` and the script stay.
        assert_eq!(
            defaults,
            json!({"worktreeFolder":"../workspaces","branchPrefix":""})
        );
        let unknown = serde_json::from_value(
            json!({"op":"setup_script","project":"/unlisted","setup_script":"true"}),
        )
        .unwrap();
        assert!(choices::apply(&mut owner, &mut state, &tree, unknown, 100).is_err());
    }
);

isolated!(named_review_tracks_origin_prs, |fixture| {
    fixture.write("file.txt", "base\n");
    fixture.commit();
    fixture.git(&["switch", "-qc", "feature"]);
    fixture.git(&["remote", "add", "fork", "https://github.com/fork/project"]);
    fixture.git(&["config", "remote.pushDefault", "fork"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);

    let request = |number: u64, repo: &str, target: &str, base: &str| {
        json!({
            "number": number, "title": "Feature", "state": "OPEN",
            "updatedAt": format!("2026-12-14T00:00:{number}Z"),
            "baseRefName": base, "baseRefOid": head, "headRefName": "feature", "headRefOid": head,
            "headRepository": {"nameWithOwner": repo}, "statusCheckRollup": [],
            "url": format!("https://github.com/{target}/pull/{number}")
        })
    };

    let origin = "example/project";
    let list = json!([
        request(42, origin, origin, "main"),
        request(43, origin, origin, "release"),
        request(44, "fork/project", origin, "main")
    ]);
    let remote = request(45, origin, "fork/project", "main");
    let newest = request(46, origin, "parent/project", "main");
    fs::write(fixture.root.join("pr-list"), list.to_string()).unwrap();
    fs::write(fixture.root.join("pr-fork"), json!([remote]).to_string()).unwrap();
    fs::write(fixture.root.join("pr-parent"), json!([newest]).to_string()).unwrap();
    fs::write(fixture.root.join("pr-view"), newest.to_string()).unwrap();

    let mut owner = OwnerChoices::default();
    owner.project_paths.push(fixture.repo.clone());
    owner.fields.workspace.push("pr".into());
    let mut reader = swarm::view::fields::FieldReader::default();
    let mut refresh = |at| {
        let mut snapshot = json!({"sessions":[],"agents":{}});
        Discovery::default().augment(&mut snapshot, &owner, at);
        reader.refresh_fields(&tree::build(&snapshot, &owner), &owner, at);
        reader.fields[&fixture.repo].clone()
    };
    assert_eq!(refresh(100).pr_fact.unwrap().number, 44);

    swarm::view::pr_meta::write_pr_meta(
        std::path::Path::new(&fixture.repo),
        &swarm::view::pr_meta::PrWorktreeMeta {
            repo: "example/project".into(),
            pr: 42,
            head_ref_name: "feature".into(),
            is_cross_repository: false,
            is_default_branch: false,
            detached_oid: None,
        },
    )
    .unwrap();

    let review = refresh(101);
    assert_eq!(review.pr_fact.unwrap().number, 46);
    let choices = review.pr_choices.unwrap();
    let numbers: Vec<_> = choices.iter().map(|choice| choice.fact.number).collect();
    assert_eq!(numbers, [46, 45, 43, 42]);
    let panel = swarm::view::workspace_panel::pr(&fixture.repo).unwrap();
    assert_eq!(panel["pullRequest"]["number"], 46);
});

isolated!(
    detached_pr_worktree_correlates_with_github_pr_lookup_and_panel,
    |fixture| {
        fixture.write("file.txt", "base\n");
        fixture.commit();
        let base = fixture.git(&["rev-parse", "HEAD"]);
        let wt = fixture.root.join("pr-42").to_string_lossy().into_owned();
        fixture.git(&["worktree", "add", "--detach", "--", &wt, "HEAD"]);

        swarm::view::pr_meta::write_pr_meta(
            std::path::Path::new(&wt),
            &swarm::view::pr_meta::PrWorktreeMeta {
                repo: "example/project".into(),
                pr: 42,
                head_ref_name: "feat/rate-limit".into(),
                is_cross_repository: true,
                is_default_branch: false,
                detached_oid: Some(base.clone()),
            },
        )
        .unwrap();

        let pr_json = json!({
            "number": 42,
            "title": "Add rate limit",
            "body": "Body",
            "updatedAt": "2026-12-14T00:00:00Z",
            "state": "OPEN",
            "isDraft": false,
            "baseRefName": "main",
            "baseRefOid": base,
            "headRefName": "feat/rate-limit",
            "headRefOid": base,
            "headRepository": {"nameWithOwner": "fork/project"},

            "reviewDecision": null,
            "statusCheckRollup": [],
            "url": "https://github.com/example/project/pull/42"
        });
        fs::write(fixture.root.join("pr-view"), pr_json.to_string()).unwrap();

        let looked = swarm::view::github::lookup(&wt).unwrap();
        assert_eq!(looked["number"], 42);
        assert_eq!(looked["headRefName"], "feat/rate-limit");

        let panel = swarm::view::workspace_panel::pr(&wt).unwrap();
        assert_eq!(panel["pullRequest"]["number"], 42);
        assert_eq!(panel["pullRequest"]["headRefName"], "feat/rate-limit");
        assert_eq!(panel["differsFromLocalHead"], false);
    }
);
