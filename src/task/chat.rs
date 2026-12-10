//! A chat's own worktree (ADR 0146): its placeholder name, its record, the name its first
//! prompt gives, and its removal when the chat never used it.

use super::*;
use crate::process::{Limit, Outcome};

/// A chat worktree's placeholder name is this and `CHAT_ID_LEN` hex digits.
const CHAT_NAME: &str = "chat-";
const CHAT_ID_LEN: usize = 8;
/// The most words of a first prompt that go into a branch name.
const SLUG_WORDS: usize = 5;
/// Words a branch name leaves out, so it reads as the task: "Fix the flaky smoke test" gives
/// `fix-flaky-smoke-test`, not `fix-the-flaky-smoke-test`.
const FILLER: &[&str] = &[
    "a", "an", "the", "please", "can", "could", "would", "will", "you", "we", "i", "me", "my",
    "our", "us", "let", "lets", "s", "to", "of", "for", "in", "on", "at", "by", "with", "and",
    "or", "is", "are", "be", "it", "its", "this", "that", "when", "so", "make", "just", "some",
];

/// A new chat worktree's folder and placeholder branch name, `chat-<8 hex>`; its branch is
/// `swarm/` and this name until the first prompt names it.
pub fn chat_placeholder() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("{CHAT_NAME}{}", &id[..CHAT_ID_LEN])
}

/// True for the branch a chat worktree gets before its first prompt: `swarm/chat-<8 hex>`.
pub fn unnamed_chat(branch: &str) -> bool {
    branch
        .strip_prefix(PREFIX)
        .and_then(|rest| rest.strip_prefix(CHAT_NAME))
        .is_some_and(|id| id.len() == CHAT_ID_LEN && id.chars().all(|c| c.is_ascii_hexdigit()))
}

/// The branch name a first prompt gives: the on-device model's name for it (ADR 0158, ADR 0187),
/// else the word rules of `chat_branch`. The model can take up to `MODEL_DEADLINE`.
fn prompt_branch(prompt: &str) -> Option<String> {
    let cleaned = clean_prompt(prompt);

    // The model invents a task for a prompt as short as "fix it"; its own words name it better.
    let name = (ascii_words(&cleaned).count() > MODEL_MIN_WORDS)
        .then(|| model_name(&cleaned))
        .flatten();

    named_branch_cleaned(name, &cleaned)
}

fn ascii_words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn is_filler(word: &str) -> bool {
    FILLER.contains(&word.to_ascii_lowercase().as_str())
}

/// Collects byte ranges of fenced `Node::Code` blocks in document order.
fn collect_fenced_ranges(
    node: &markdown::mdast::Node,
    source: &str,
    out: &mut Vec<(usize, usize)>,
) {
    if let markdown::mdast::Node::Code(code) = node
        && let Some(pos) = &code.position
        && let Some(slice) = source.get(pos.start.offset..pos.end.offset)
    {
        // `Node::Code` also covers indented blocks; require 0-3 leading spaces and a fence marker.
        let spaces = slice.bytes().take_while(|&b| b == b' ').count();
        if spaces <= 3 && matches!(slice.as_bytes().get(spaces), Some(b'`' | b'~')) {
            out.push((pos.start.offset, pos.end.offset));
        }
        return;
    }

    if let Some(children) = node.children() {
        for child in children {
            collect_fenced_ranges(child, source, out);
        }
    }
}

/// Removes CommonMark fenced code blocks from `prompt` via the vendored `markdown` crate.
/// Returns `None` when `prompt` contains no fenced code blocks or parsing fails.
fn strip_fenced_code(prompt: &str) -> Option<String> {
    let normalized = crate::view::transcript::markdown::prelude(prompt);

    // The vendored parser can panic on mixed list/fence nesting; fall back to unstripped text.
    let tree = std::panic::catch_unwind(|| {
        markdown::to_mdast(&normalized, &markdown::ParseOptions::default())
    })
    .ok()?
    .ok()?;
    let mut ranges = Vec::new();
    collect_fenced_ranges(&tree, &normalized, &mut ranges);
    if ranges.is_empty() {
        return None;
    }

    let mut kept = String::with_capacity(normalized.len());
    let mut cursor = 0;
    for (start, end) in ranges {
        kept.push_str(&normalized[cursor..start]);
        cursor = end;
    }
    kept.push_str(&normalized[cursor..]);
    Some(kept)
}

/// Drops upload paths, bare URLs, empty lines, and a leading `/word` command from `text`.
fn clean_lines(text: &str) -> String {
    let lines: Vec<_> = text
        .lines()
        .filter_map(|line| {
            let words: Vec<_> = line
                .split_whitespace()
                .filter(|token| !is_noise_token(token))
                .collect();
            (!words.is_empty()).then(|| words.join(" "))
        })
        .collect();

    let joined = lines.join("\n");
    strip_leading_command(&joined).to_owned()
}

/// Strips prompt noise (fenced code blocks, Swarm upload paths, bare URLs, and a leading slash
/// command) from the first `MODEL_PROMPT_CHARS` characters (ADR 0187). Keeps fenced content when
/// stripping fences leaves at most `MODEL_MIN_WORDS` non-filler words.
fn clean_prompt(prompt: &str) -> String {
    // Cap before Markdown parsing so quadratic container nesting cannot stall a blocking thread.
    let prefix = match prompt.char_indices().nth(MODEL_PROMPT_CHARS) {
        Some((idx, _)) => &prompt[..idx],
        None => prompt,
    };

    if let Some(without_fences) = strip_fenced_code(prefix) {
        let candidate = clean_lines(&without_fences);
        let meaningful = ascii_words(&candidate).filter(|w| !is_filler(w)).count();
        if meaningful > MODEL_MIN_WORDS {
            return candidate;
        }
    }

    clean_lines(prefix)
}

/// True for a pasted upload path or bare HTTP(S) URL that adds noise to branch naming.
fn is_noise_token(token: &str) -> bool {
    let bare =
        token.trim_matches(|c: char| matches!(c, '<' | '>' | '(' | ')' | '"' | '\'' | ',' | '.'));
    crate::paths::is_upload_path(bare) || crate::paths::is_http_url(bare)
}

/// Removes a leading single-segment `/word` command (`/plan`, `/swarm:review`) when text follows.
fn strip_leading_command(text: &str) -> &str {
    let Some((first, rest)) = text.split_once(char::is_whitespace) else {
        return text;
    };

    let rest = rest.trim_start();
    if first.starts_with('/') && first.len() > 1 && !first[1..].contains('/') && !rest.is_empty() {
        rest
    } else {
        text
    }
}

/// A prompt of this many ASCII words or fewer is named by the word rules alone.
const MODEL_MIN_WORDS: usize = 2;

#[cfg(test)]
pub(super) fn named_branch(name: Option<String>, prompt: &str) -> Option<String> {
    named_branch_cleaned(name, &clean_prompt(prompt))
}

/// The branch of the model's `name` for `cleaned`, made safe as each branch name is, else the
/// word rules' branch. The name is model text, so it passes `slug` and the length cap.
fn named_branch_cleaned(name: Option<String>, cleaned: &str) -> Option<String> {
    name.map(|name| capped_branch(&name))
        // `slug` gives `task` for text with no ASCII word.
        .filter(|branch| branch != &branch_name("task") && !unnamed_chat(branch))
        .or_else(|| chat_branch(cleaned))
}

/// The most time the naming helper gets; its first run after a boot loads the model.
const MODEL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

const MODEL_PROMPT_CHARS: usize = 2_000;

/// The name that `SwarmName`, shipped beside this swarm, prints for `prompt`, or None when the
/// helper is missing, the model is off or refuses, or the deadline passes.
fn model_name(prompt: &str) -> Option<String> {
    let mut command = std::process::Command::new(crate::paths::bundled("SwarmName")?);
    // The model reads about 4,096 tokens, instructions and reply included, so a long prompt
    // sends only its start; this also keeps the argument far under the system's limit.
    command.arg(prompt.chars().take(MODEL_PROMPT_CHARS).collect::<String>());

    let limit = Limit::until(std::time::Instant::now() + MODEL_DEADLINE);
    let outcome = match crate::process::run(&mut command, limit) {
        Ok(outcome) => outcome,
        Err(err) => {
            eprintln!("swarm: SwarmName failed to start ({err}); fell back to word rules");
            return None;
        }
    };

    let reason = match &outcome {
        Outcome::Exited(output, _) if output.status.success() => return outcome.success_text(),
        Outcome::Exited(output, _) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first = stderr.lines().next().unwrap_or_default().trim();
            if first.is_empty() {
                format!("exited with {}", output.status)
            } else {
                format!("failed ({first})")
            }
        }
        Outcome::TimedOut => format!("timed out after {}s", MODEL_DEADLINE.as_secs()),
    };

    eprintln!("swarm: SwarmName {reason}; fell back to word rules");
    None
}

/// The branch name a cleaned prompt gives: its first five ASCII words that are not filler,
/// lowercase and joined by `-`, at most 38 characters, under `swarm/`. A prompt of filler only
/// keeps its words. None when the prompt has no ASCII word.
fn chat_branch(cleaned: &str) -> Option<String> {
    let all: Vec<_> = ascii_words(cleaned).collect();
    let task: Vec<_> = all
        .iter()
        .copied()
        .filter(|word| !is_filler(word))
        .collect();
    let words: Vec<_> = if task.is_empty() { all } else { task };
    let words = &words[..words.len().min(SLUG_WORDS)];
    if words.is_empty() {
        return None;
    }

    Some(capped_branch(&words.join(" ")))
}

/// The `swarm/` branch of `text`'s workspace slug, two characters shorter than the slug keeps.
/// Cuts at the last hyphen when that keeps at least half the cap; otherwise keeps the full cap.
fn capped_branch(text: &str) -> String {
    // The workspace slug lowercases and joins with `-`; two characters fewer than it keeps leave
    // room for the `-2` to `-9` of a taken name, which the new worktree's name passes through it.
    let cap = crate::view::lifecycle::SLUG_MAX_CHARS - 2;
    let slug = crate::view::lifecycle::slug(text);

    let kept = if slug.len() <= cap || slug.as_bytes().get(cap) == Some(&b'-') {
        &slug[..slug.len().min(cap)]
    } else if let Some(cut) = slug[..cap].rfind('-').filter(|&i| i >= cap / 2) {
        &slug[..cut]
    } else {
        &slug[..cap]
    };

    branch_name(kept)
}

/// The record of a chat's own worktree at `path`, which the app made when the chat opened, so
/// `land`, `drop`, and `sweep` treat it as a task. Only the server calls it. Local default moves
/// to origin's (ADR 0145), and the ref hook is set. Returns the record and a warning when either could not be done.
pub fn record_chat(
    root: &Path,
    path: &Path,
    session: Option<String>,
) -> Result<(Task, Option<String>), String> {
    let hub = hub(path).ok_or("this folder is not in a worktree hub (a bare .bare with wt/)")?;
    let branch = git(path, &["symbolic-ref", "-q", "--short", "HEAD"])
        .filter(|branch| branch.starts_with(PREFIX))
        .ok_or_else(|| format!("{} is not on a {PREFIX} branch", path.display()))?;
    let repo = hub.common.to_string_lossy().into_owned();

    let sync_warning = git(&hub.common, &["remote", "get-url", "origin"])
        .and_then(|_| origin::sync_default(&hub, &format!("origin/{}", hub.default)).err());
    let task = Task {
        branch: branch.clone(),
        path: path.to_string_lossy().into_owned(),
        repo: repo.clone(),
        default: hub.default.clone(),
        session,
        agent: Some("orchestrator".into()),
        created_unix_s: now(),
    };

    write_json(&record_path(root, &repo, &branch), &task)
        .map_err(|error| format!("cannot write the task record: {error}"))?;
    let warnings: Vec<_> = [
        sync_warning,
        install_hook(&hub),
        crate::todo::exclude_tmp(path).err(),
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok((task, (!warnings.is_empty()).then(|| warnings.join("; "))))
}

/// Renames an unnamed chat worktree's branch after the chat's first prompt, and moves its
/// record. A name that a local or an origin branch has gets `-2` to `-9`. A prompt with no ASCII
/// word, or one whose nine names are all taken, gives `untitled-<id>`, so a chat that had a prompt
/// never reads as unnamed. The folder keeps its name, so the agent's folder stays. None for a
/// folder that is not an unnamed chat worktree, or whose record names another branch.
pub fn name_chat(root: &Path, cwd: &Path, prompt: &str) -> Result<Option<String>, String> {
    // One git call settles every send after the first, and every folder that is no chat worktree.
    let head = git(cwd, &["symbolic-ref", "-q", "--short", "HEAD"]);
    if !head.as_deref().is_some_and(unnamed_chat) {
        return Ok(None);
    }
    // A record is a file an agent can write, so it must name the branch that git has.
    let Ok((hub, task)) = task_here(root, cwd) else {
        return Ok(None);
    };
    if head.as_deref() != Some(task.branch.as_str()) {
        return Ok(None);
    }

    let id = &task.branch[PREFIX.len() + CHAT_NAME.len()..];
    let untitled = branch_name(&format!("untitled-{id}"));

    let base = prompt_branch(prompt)
        .filter(|name| !unnamed_chat(name))
        .unwrap_or_else(|| untitled.clone());
    let names = prompt_names(&base).chain([untitled]);
    let renamed = names
        .filter(|name| free_branch(&hub.common, name))
        .find_map(|name| claim_record(root, &task, name).transpose())
        .transpose()?
        .ok_or_else(|| format!("{base}, its -2 to -9 names, and the untitled name are taken"))?;

    // The new record is this call's own claim, so a failed rename removes only that file.
    let (branch, new_record) = renamed;
    if let Err(error) = run(
        Path::new("git"),
        Path::new(&task.path),
        &["branch", "-m", &task.branch, &branch],
        false,
    ) {
        let _ = std::fs::remove_file(&new_record);
        return Err(error);
    }

    let _ = std::fs::remove_file(record_path(root, &task.repo, &task.branch));
    Ok(Some(branch))
}

/// The names a prompt's branch `base` may take, in order: `base`, then `-2` to `-9`.
fn prompt_names(base: &str) -> impl Iterator<Item = String> {
    std::iter::once(base.to_owned()).chain((2..=9).map(move |n| format!("{base}-{n}")))
}

/// True when neither a local branch nor an origin branch has the name.
fn free_branch(common: &Path, name: &str) -> bool {
    branch_state(common, name) == BranchState::Absent
        && !ref_exists(common, &format!("refs/remotes/origin/{name}"))
}

/// The branch a new chat worktree of the git checkout `project` gets from `prompt`: the first
/// name of `name_chat`'s list that no branch has and whose folder `free_folder` accepts. It
/// writes nothing, and it waits for the model as `prompt_branch` does. None when the prompt has
/// no ASCII word, when its nine names are taken, or when `project` is in no git checkout; the
/// chat then starts on a placeholder name.
pub fn chat_preview(
    project: &Path,
    prompt: &str,
    free_folder: impl Fn(&str) -> bool,
) -> Option<String> {
    let common = crate::task::common_dir(project)?;
    let base = prompt_branch(prompt).filter(|name| !unnamed_chat(name))?;
    prompt_names(&base).find(|name| free_branch(&common, name) && free_folder(name))
}

/// Writes the record of `task` under the new branch `name`, only when no record has that name.
/// Creating the file is the claim, so two first prompts at once never share a name. None when
/// another chat claimed it first.
fn claim_record(
    root: &Path,
    task: &Task,
    name: String,
) -> Result<Option<(String, PathBuf)>, String> {
    let path = record_path(root, &task.repo, &name);
    let renamed = Task {
        branch: name.clone(),
        ..task.clone()
    };
    let text = serde_json::to_string_pretty(&renamed).map_err(|error| error.to_string())? + "\n";
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }

    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path);

    match file {
        Ok(mut file) => match std::io::Write::write_all(&mut file, text.as_bytes()) {
            Ok(()) => Ok(Some((name, path))),
            Err(error) => {
                // A half-written claim would hold the name for no chat.
                let _ = std::fs::remove_file(&path);
                Err(format!("cannot write the task record: {error}"))
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(error) => Err(format!("cannot write the task record: {error}")),
    }
}

/// The top folder of the git checkout that `folder` sits in when that top's name starts with
/// `chat-`, else None. A plain repository named so passes too; `drop_unnamed_chat` then checks
/// its task record. Only a path with a `chat-` part costs a git call.
pub fn chat_top(folder: &Path) -> Option<String> {
    let in_chat = |path: &Path| {
        path.components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with(CHAT_NAME))
    };
    if !in_chat(folder) {
        return None;
    }

    // The bounded call (10 s), because archive runs this for each folder.
    let top = crate::view::lifecycle::check_git(
        &folder.to_string_lossy(),
        &["rev-parse", "--show-toplevel"],
    )
    .ok()?;
    Path::new(&top)
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(CHAT_NAME))
        .then_some(top)
}

/// Removes the chat worktree on `branch` that a failed chat start left, and its record, through
/// Worktrunk, so its remove hooks run. With no `--force`, a worktree with changes stays. The
/// branch goes only when it has no commit that the default branch, origin's when fetched, lacks;
/// local main can be behind origin's, where the chat started.
pub fn remove_failed_chat(root: &Path, wt: &Path, path: &Path, branch: &str) -> Result<(), String> {
    let hub = hub(path).ok_or("this folder is not in a worktree hub")?;
    // The caller made this worktree on `branch`; any other checkout there is not its own.
    let branch = git(path, &["symbolic-ref", "-q", "--short", "HEAD"])
        .filter(|head| head == branch && head.starts_with(PREFIX))
        .ok_or("this folder is not the new chat worktree")?;
    let origin = format!("refs/remotes/origin/{}", hub.default);
    let base = if ref_exists(&hub.common, &origin) {
        origin
    } else {
        hub.default.clone()
    };
    let own = git(
        &hub.common,
        &["rev-list", "--count", &format!("{base}..{branch}")],
    );

    let mut args = vec![
        "remove",
        branch.as_str(),
        "--foreground",
        "--format",
        "json",
    ];
    if own.as_deref() == Some("0") {
        args.push("--force-delete");
    } else {
        args.push("--no-delete-branch");
    }
    run(wt, &hub.main, &args, false)?;
    let _ = std::fs::remove_file(record_path(root, &hub.common.to_string_lossy(), &branch));
    Ok(())
}

/// `drop` for a chat worktree whose chat ended before its first prompt, so its branch still has
/// no name. None for any other folder. `drop` still refuses a worktree with changes or commits.
pub fn drop_unnamed_chat(root: &Path, wt: &Path, cwd: &Path) -> Result<Option<Task>, String> {
    match task_here(root, cwd) {
        Ok((_, task)) if unnamed_chat(&task.branch) => drop(root, wt, cwd, None, false).map(Some),
        _ => Ok(None),
    }
}
