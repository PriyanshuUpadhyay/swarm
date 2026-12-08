//! The account switch (state/account-switch.md): a claude or codex run that hits a usage limit
//! continues on the next account.

use super::{
    agent_login::{A_DAY, Skip, TOKEN, codex_login, codex_token, serve_accounts},
    *,
};

/// A claude login of account `name` whose token expires in `secs` seconds.
fn claude_account(accounts: &Path, name: &str, secs: u64) {
    let token = format!("{TOKEN}-{name}");
    let expires_at_ms = (runfile::unix_secs() + secs) * 1000;
    let login = json!({"claudeAiOauth": {"accessToken": token, "expiresAt": expires_at_ms}});
    fs::write(accounts.join(name).join("keychain"), login.to_string()).unwrap();
}

/// A shell `case` arm that prints `lines` and exits 1 for each account of `names`, which
/// `pattern` makes a shell pattern of.
fn spent_arm(names: &[&str], pattern: impl Fn(&str) -> String, lines: &str) -> String {
    if names.is_empty() {
        return String::new();
    }
    let patterns: Vec<_> = names.iter().map(|name| pattern(name)).collect();
    format!(
        "{}) /bin/cat <<'EOF'\n{lines}EOF\nexit 1 ;;",
        patterns.join("|")
    )
}

/// The lines `attempt ...` that each attempt of the agent printed, in order.
fn attempts(state: &State, run: &str) -> Vec<String> {
    fs::read_to_string(agent_out(state, run))
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("attempt "))
        .map(str::to_owned)
        .collect()
}

/// The Needs-you entries of `run` as `(kind, cause)`.
fn run_needs(state: &State, run: &str) -> Vec<(String, String)> {
    needs::list(state.path())
        .unwrap()
        .iter()
        .filter(|entry| entry["run_id"] == run)
        .map(|entry| {
            let text = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (text("kind"), text("cause"))
        })
        .collect()
}

/// Check how a switch run settled: `done` with no Needs-you entry, or `blocked` with one entry
/// of `need`'s kind whose cause holds each of its parts.
fn assert_settled(state: &State, run: &str, output: &std::process::Output, need: Need) {
    let settled = settled_run(state, run)["settled"].clone();
    let stderr = String::from_utf8_lossy(&output.stderr);
    let Some((kind, parts)) = need else {
        assert!(output.status.success(), "{run}: {settled} {stderr}");
        assert_eq!(settled["outcome"], "done", "{run}");
        assert_eq!(run_needs(state, run), [], "{run}");
        return;
    };

    assert_eq!(output.status.code(), Some(1), "{run}: {stderr}");
    assert_eq!(settled["outcome"], "blocked", "{run}");
    let needs = run_needs(state, run);
    assert_eq!(needs.len(), 1, "{run}: {needs:?}");
    assert_eq!(needs[0].0, kind, "{run}");
    for part in parts {
        assert!(needs[0].1.contains(part), "{run}: {part}: {needs:?}");
    }
}

/// The lines that claude 2.1.333 and codex 0.169 printed at a usage limit (Phase 1b proof,
/// a fake API, no secret).
const CLAUDE_LIMIT: &str = include_str!("../fixtures/limits/claude.jsonl");
const CODEX_LIMIT: &str = include_str!("../fixtures/limits/codex.jsonl");
const THREAD: &str = "01a254b7-0623-78e2-a8de-32979f483c05";
/// codex's stderr line when it refuses a thread of another ChatGPT account.
const OTHER_ACCOUNT: &str = "Error: thread 01a254b7 was created with a different ChatGPT account";

/// The Needs-you kind of a run that does not settle `done`, and parts of its cause.
type Need = Option<(&'static str, &'static [&'static str])>;

/// One claude run of the switch test.
struct ClaudeCase {
    run: &'static str,
    /// The run's time limit in seconds.
    limit: &'static str,
    skip: Skip,
    /// The accounts that hit their limit, whose token ends too soon, and whose Keychain item
    /// is missing; the others work.
    spent: &'static [&'static str],
    ends_soon: &'static [&'static str],
    unreadable: &'static [&'static str],
    /// Each attempt as `<account> <$0> <whether the box of the attempt before still ran>`.
    attempts: &'static [&'static str],
    need: Need,
}

#[test]
fn a_claude_usage_limit_continues_the_chat_on_the_next_account() {
    let spent_all: &[&str] = &["A", "B", "C"];
    let cases = [
        ClaudeCase {
            run: "switch",
            limit: "300",
            skip: Skip::Honored,
            spent: &["A"],
            ends_soon: &[],
            unreadable: &[],
            attempts: &["A /bin/sh first", "B --continue stopped"],
            need: None,
        },
        ClaudeCase {
            run: "all-spent",
            limit: "300",
            skip: Skip::Honored,
            spent: spent_all,
            ends_soon: &[],
            unreadable: &[],
            attempts: &[
                "A /bin/sh first",
                "B --continue stopped",
                "C --continue stopped",
            ],
            need: Some((
                "no_account",
                &[
                    "no claude account is left: A (limit, resets in",
                    "first reset in",
                ],
            )),
        },
        ClaudeCase {
            run: "ends-soon",
            limit: "300",
            skip: Skip::Honored,
            spent: &[],
            ends_soon: &["A"],
            unreadable: &[],
            attempts: &["B /bin/sh first"],
            need: None,
        },
        // A login that cannot be read is passed over like a spent account.
        ClaudeCase {
            run: "unreadable",
            limit: "300",
            skip: Skip::Honored,
            spent: &["A"],
            ends_soon: &[],
            unreadable: &["B"],
            attempts: &["A /bin/sh first", "C --continue stopped"],
            need: None,
        },
        // A `swarm` that ignores --skip names a tried account again, which ends the loop.
        ClaudeCase {
            run: "skip-ignored",
            limit: "120",
            skip: Skip::Ignored,
            spent: spent_all,
            ends_soon: &[],
            unreadable: &[],
            attempts: &[
                "A /bin/sh first",
                "B --continue stopped",
                "C --continue stopped",
            ],
            need: Some(("no_account", &["no claude account is left: A (limit"])),
        },
        // Too little time is left for a pick and a useful attempt: the run ends as at its time
        // limit, not as no_account.
        ClaudeCase {
            run: "late",
            limit: "45",
            skip: Skip::Honored,
            spent: &["A"],
            ends_soon: &[],
            unreadable: &[],
            attempts: &["A /bin/sh first"],
            need: Some((
                "failed",
                &["account A hit its usage limit with", "too little"],
            )),
        },
        // The owner stops Flow while the pick of the next account runs: the stop wins over the
        // pick's answer.
        ClaudeCase {
            run: "stop-in-pick",
            limit: "300",
            skip: Skip::Honored,
            spent: &["A"],
            ends_soon: &[],
            unreadable: &[],
            attempts: &["A /bin/sh first"],
            need: Some(("failed", &["Flow is stopped"])),
        },
    ];

    for case in cases {
        let run = case.run;
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run, case.limit);
        let accounts = serve_accounts(&state, &mut wrapper, &["A", "B", "C"], case.skip);
        for name in ["A", "B", "C"] {
            let secs = if case.ends_soon.contains(&name) {
                120
            } else {
                A_DAY
            };
            if !case.unreadable.contains(&name) {
                claude_account(&accounts, name, secs);
            }
        }
        if run == "stop-in-pick" {
            let swarm = state.owner().join("fakebin").join("swarm");
            let flag = state.path().join("stopped.json");
            let stop = format!(
                "case \"$*\" in *--skip=*) /usr/bin/touch '{}' ;; esac",
                flag.display()
            );
            let script = fs::read_to_string(&swarm).unwrap();
            fs::write(&swarm, script.replacen('\n', &format!("\n{stop}\n"), 1)).unwrap();
        }

        // Each attempt names its account by the end of its token, which it keeps out of its
        // stdout, and whether the process that the first attempt left in its box still runs:
        // a signal to a process of another box fails with EPERM, to a gone one with ESRCH.
        let arm = spent_arm(case.spent, |name| format!("*-{name}"), CLAUDE_LIMIT);

        let script = format!(
            r#"pid="$HOME/left.pid"
if [ -f "$pid" ]; then
  case "$(kill -0 "$(/bin/cat "$pid")" 2>&1)" in *"No such process"*) box=stopped ;; *) box=left ;; esac
else
  box=first
  /bin/sleep 600 </dev/null >/dev/null 2>&1 &
  echo $! > "$pid"
fi
echo "attempt ${{CLAUDE_CODE_OAUTH_TOKEN##*-}} $0 $box"
case "$CLAUDE_CODE_OAUTH_TOKEN" in {arm} esac"#
        );

        let output = wrapper
            .args([cli::AGENT, "claude"])
            .args(shell(&script))
            .stderr(Stdio::piped())
            .output()
            .unwrap();

        requests.join().unwrap();
        assert_eq!(attempts(&state, run), case.attempts, "{run}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let out = fs::read_to_string(agent_out(&state, run)).unwrap();
        for name in ["A", "B", "C"] {
            let token = format!("{TOKEN}-{name}");
            assert!(!stderr.contains(&token) && !out.contains(&token), "{run}");
            assert_eq!(
                common::files_holding(state.path(), &token),
                Vec::<PathBuf>::new()
            );
        }

        assert_settled(&state, run, &output, case.need);
        if run == "switch" {
            assert!(
                stderr.contains("account A hit its usage limit; continuing on account B"),
                "{stderr}"
            );
        }
    }
}

/// One codex run of the switch test.
struct CodexCase {
    run: &'static str,
    /// What account A does before its limit, and a shell `case` arm for account B.
    before_limit: &'static str,
    b_arm: String,
    /// Each attempt as `<account in the login copy> <args>`.
    attempts: Vec<String>,
    need: Need,
}

#[test]
fn a_codex_usage_limit_resumes_the_thread_on_the_next_account() {
    let started = format!("{{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n");
    let limited = format!("{started}{CODEX_LIMIT}");
    let first = || "acct-A codex Do it.".to_owned();
    let resumed = || vec![first(), format!("acct-B codex resume {THREAD} Do it.")];
    // The profile denies a write of the login copy itself, not a move of its folder.
    let link = "/bin/mv \"$CODEX_HOME\" \"$HOME/moved\" && /bin/ln -s \"$PWD\" \"$CODEX_HOME\" && echo codex-linked";

    let cases = [
        CodexCase {
            run: "resume",
            before_limit: "",
            b_arm: String::new(),
            attempts: resumed(),
            need: None,
        },
        CodexCase {
            run: "refused",
            before_limit: "",
            b_arm: format!("*acct-B*) echo '{OTHER_ACCOUNT}' >&2; exit 1 ;;"),
            attempts: resumed(),
            need: Some((
                "no_account",
                &["codex did not continue its thread on account B"],
            )),
        },
        // A resumed attempt that fails without codex's refusal is a failed run.
        CodexCase {
            run: "resume-failed",
            before_limit: "",
            b_arm: "*acct-B*) exit 1 ;;".into(),
            attempts: resumed(),
            need: Some(("failed", &["command: "])),
        },
        // The agent makes its login folder a link to its work folder, which the bundle step
        // commits; flow-wrap writes no login through it (state/account-switch.md).
        CodexCase {
            run: "linked",
            before_limit: link,
            b_arm: String::new(),
            attempts: vec![first()],
            need: Some((
                "failed",
                &["the login of account B could not be given to the agent"],
            )),
        },
    ];

    for case in cases {
        let run = case.run;
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run, "300");
        let accounts = serve_accounts(&state, &mut wrapper, &["A", "B"], Skip::Honored);
        let logins = ["A", "B"].map(|name| {
            let login = codex_login(A_DAY, &format!("acct-{name}"));
            fs::write(accounts.join(name).join("auth.json"), &login).unwrap();
            codex_token(&login)
        });

        let arm = spent_arm(&["A"], |_| "*acct-A*".into(), &limited);

        let script = format!(
            "login=$(/bin/cat \"$CODEX_HOME/auth.json\")
case \"$login\" in *acct-A*) who=acct-A ;; *acct-B*) who=acct-B ;; esac
echo \"attempt $who $0 $*\"
case \"$login\" in *acct-A*) {} ;; esac
case \"$login\" in {} {arm} esac",
            case.before_limit, case.b_arm
        );

        let output = wrapper
            .args([cli::AGENT, "codex"])
            .args(shell(&script))
            .args(["codex", "Do it."])
            .stderr(Stdio::piped())
            .output()
            .unwrap();

        requests.join().unwrap();
        assert_eq!(attempts(&state, run), case.attempts, "{run}");
        let out = fs::read_to_string(agent_out(&state, run)).unwrap();
        assert_eq!(out.contains("codex-linked"), run == "linked", "{run}");
        for token in &logins {
            assert_eq!(
                common::files_holding(state.path(), token),
                Vec::<PathBuf>::new()
            );
            assert_eq!(
                common::files_holding(&state.work(), token),
                Vec::<PathBuf>::new()
            );
        }

        assert_eq!(super::publish::remote_refs(&state), "", "{run}");
        assert_settled(&state, run, &output, case.need);
    }
}
