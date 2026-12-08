//! The to-do list of one worktree (ADR 0181): the owner's open asks and the agents' to-dos in
//! `<root>/tmp/todo.md`. `swarm todo` is the only writer, under `tmp/todo.lock`; the app reads it.

use serde::Serialize;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The app and the guards read no more than the file preview does, and no write goes past it, so
/// one long item cannot lock the list.
const MAX_BYTES: u64 = crate::paths::PREVIEW_BYTES;
/// `add` stops below `MAX_BYTES`, so a `done`, which makes its line longer, still has room.
const ADD_BYTES: u64 = 192 * 1024;
/// The largest id a browser reads exactly from JSON (`Number.MAX_SAFE_INTEGER`).
const MAX_ID: u64 = (1 << 53) - 1;
/// How long a write waits for a second writer's lock; each write holds it for one small file.
const LOCK_WAIT: Duration = Duration::from_secs(1);
const TITLE: &str = "# To do";
// The parts of an item line, shared by `render` and `item`:
// `- [ ] #<id> <text> — <by>, <date>` and, when done, `; closed by <by>, <date>: <reason>`.
// `clean` and `name` keep the separators out of the free text.
const OPEN: &str = "- [ ] #";
const DONE: &str = "- [x] #";
const DASH: &str = " — ";
const BY_DATE: &str = ", ";
const CLOSED: &str = "; closed by ";
const REASON: &str = ": ";

/// Clap names each side from its variant (`you`, `agents`); the JSON and `list` use that name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
#[serde(into = "String")]
pub enum Side {
    You,
    Agents,
}

impl Side {
    /// The name that `--for` takes.
    pub fn name(self) -> String {
        clap::ValueEnum::to_possible_value(&self)
            .map(|value| value.get_name().to_owned())
            .unwrap_or_default()
    }

    /// The heading of this side's section in the file; the order of `value_variants` is the
    /// file order.
    fn heading(self) -> &'static str {
        match self {
            Side::You => "## For you",
            Side::Agents => "## For agents",
        }
    }
}

impl From<Side> for String {
    fn from(side: Side) -> String {
        side.name()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: u64,
    pub side: Side,
    pub text: String,
    pub by: String,
    pub date: String,
    pub done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// The folder that holds the list: the git top folder of `cwd`, else `cwd` itself.
pub fn root(cwd: &Path) -> PathBuf {
    crate::process::git_text(
        cwd,
        &["rev-parse", "--show-toplevel"],
        Duration::from_secs(5),
    )
    .map_or_else(|| cwd.to_path_buf(), PathBuf::from)
}

fn file(root: &Path) -> PathBuf {
    root.join("tmp").join("todo.md")
}

/// Keep `tmp/` out of git status, as the kit's run-folder rule does with `.git/info/exclude`.
/// Without it, `tmp/todo.md` is an untracked file, and `task drop` and `sweep` refuse the
/// worktree for that reason.
pub fn exclude_tmp(root: &Path) -> Result<(), String> {
    // Not a git folder: nothing to keep out of git status.
    let Some(common) = crate::task::common_dir(root) else {
        return Ok(());
    };

    // `check-ignore -q` exits 0 only for an ignored path.
    let list = file(root).to_string_lossy().into_owned();
    let check = ["check-ignore", "-q", list.as_str()];
    if crate::process::git_text(root, &check, Duration::from_secs(5)).is_some() {
        return Ok(());
    }

    let info = common.join("info");
    std::fs::create_dir_all(&info).map_err(|error| error.to_string())?;
    let exclude = info.join("exclude");
    // Bytes, not text: git allows any bytes in the file, and only its last byte matters here.
    let bytes = match std::fs::read(&exclude) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    // `check-ignore` fails outside a work tree, such as at a hub root; the line is there already.
    if bytes
        .split(|byte| *byte == b'\n')
        .any(|line| line == b"/tmp/")
    {
        return Ok(());
    }

    let newline = if bytes.is_empty() || bytes.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
        .map_err(|error| error.to_string())?;
    file.write_all(format!("{newline}/tmp/\n").as_bytes())
        .map_err(|error| error.to_string())
}

/// All items in file order. A missing file has none. A file that is a symbolic link, too large,
/// not UTF-8, or has a line that does not parse is an error, so no caller takes it as empty.
pub fn read(root: &Path) -> Result<Vec<Item>, String> {
    let path = file(root);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        // A file named `tmp` leaves no place for a list, so it holds none.
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(error) => return Err(format!("tmp/todo.md cannot be read: {error}")),
    };

    if !meta.is_file() {
        return Err("tmp/todo.md is not a plain file".into());
    }
    if meta.len() > MAX_BYTES {
        return Err(format!("tmp/todo.md exceeds {} KiB", MAX_BYTES / 1024));
    }

    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .map_err(|error| format!("tmp/todo.md cannot be read: {error}"))?;
    let text = String::from_utf8(bytes).map_err(|_| "tmp/todo.md is not UTF-8".to_owned())?;
    parse(&text)
}

/// The owner's open items. An unreadable list is an error, never an empty list.
pub fn open_for_you(root: &Path) -> Result<Vec<Item>, String> {
    Ok(read(root)?
        .into_iter()
        .filter(|item| item.side == Side::You && !item.done)
        .collect())
}

/// Add an item and return its id: one more than the largest id in the file, so a done item's id
/// is never given again.
pub fn add(root: &Path, side: Side, text: &str, by: &str, date: &str) -> Result<u64, String> {
    let text = clean(text);
    if text.is_empty() {
        return Err("give the item's text".into());
    }
    check_date(date)?;

    change(root, ADD_BYTES, |items| {
        let id = items.iter().map(|item| item.id).max().unwrap_or(0) + 1;
        if id > MAX_ID {
            return Err("the item ids are used up; ask the owner to repair tmp/todo.md".into());
        }

        items.push(Item {
            id,
            side,
            text,
            by: name(by),
            date: date.into(),
            done: false,
            close_by: None,
            close_date: None,
            reason: None,
        });
        Ok(id)
    })
}

/// Close an open item with the reason the owner reads in the app.
pub fn done(root: &Path, id: u64, reason: &str, by: &str, date: &str) -> Result<(), String> {
    let reason = clean(reason);
    if reason.is_empty() {
        return Err(format!(
            "give a reason, such as `swarm todo done {id} \"the owner approved in chat\"`"
        ));
    }
    check_date(date)?;

    change(root, MAX_BYTES, |items| {
        let item = items
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or_else(|| format!("no item #{id}"))?;
        if item.done {
            return Err(format!("#{id} is already done"));
        }

        item.done = true;
        item.close_by = Some(name(by));
        item.close_date = Some(date.into());
        item.reason = Some(reason);
        Ok(())
    })
}

/// One line of free text without the dash that ends the text. The parser splits at the last
/// dash, so later separators in a reason stay text.
fn clean(text: &str) -> String {
    // A control byte such as ESC would reach the owner's terminal in `list` and the drop refusal.
    let text: String = text
        .chars()
        .filter(|c| c.is_whitespace() || !c.is_control())
        .collect();
    crate::view::tree::one_line(&text).replace(DASH.trim(), "-")
}

/// An author name keeps only name characters, so it holds none of the separators `, ` `; ` and
/// `: ` that follow it on an item line. A name with none left is `unknown`, never `owner`.
fn name(by: &str) -> String {
    let name: String = by
        .chars()
        .filter(|c| c.is_alphanumeric() || "-_.@".contains(*c))
        .collect();
    if name.is_empty() {
        "unknown".into()
    } else {
        name
    }
}

/// A wrong date would make the next read refuse the whole list.
fn check_date(date: &str) -> Result<(), String> {
    if is_date(date) {
        Ok(())
    } else {
        Err(format!("the date {date:?} is not YYYY-MM-DD"))
    }
}

/// Edit the list under its lock and write it, refusing a list longer than `cap` bytes.
fn change<T>(
    root: &Path,
    cap: u64,
    edit: impl FnOnce(&mut Vec<Item>) -> Result<T, String>,
) -> Result<T, String> {
    let dir = root.join("tmp");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot make {}: {error}", dir.display()))?;

    crate::managed::with_lock_within(&dir.join("todo.lock"), LOCK_WAIT, || {
        let mut items = read(root)?;
        let result = edit(&mut items)?;
        let text = render(&items);
        if text.len() as u64 > cap {
            return Err(format!(
                "the list would exceed {} KiB; shorten the text, or ask the owner to repair tmp/todo.md",
                cap / 1024
            ));
        }

        // A reader sees the old list or the new one, never half a file.
        crate::paths::replace_text(
            &file(root),
            &text,
            0o666,
            |e| e.to_string(),
            |file| file.sync_all().map_err(|e| e.to_string()),
        )
        .map_err(|error| format!("cannot write tmp/todo.md: {error}"))?;
        Ok(result)
    })
}

fn render(items: &[Item]) -> String {
    let mut out = format!("{TITLE}\n");
    for &side in <Side as clap::ValueEnum>::value_variants() {
        out.push_str(&format!("\n{}\n\n", side.heading()));
        for item in items.iter().filter(|item| item.side == side) {
            let mark = if item.done { DONE } else { OPEN };
            out.push_str(&format!(
                "{mark}{} {}{DASH}{}{BY_DATE}{}",
                item.id, item.text, item.by, item.date
            ));

            if let (Some(by), Some(date), Some(reason)) =
                (&item.close_by, &item.close_date, &item.reason)
            {
                out.push_str(&format!("{CLOSED}{by}{BY_DATE}{date}{REASON}{reason}"));
            }
            out.push('\n');
        }
    }

    out
}

fn parse(text: &str) -> Result<Vec<Item>, String> {
    let mut side = None;
    let mut items: Vec<Item> = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let bad = |why: &str| {
            format!(
                "tmp/todo.md line {number} is not an item line, because {why}; ask the owner to repair it"
            )
        };

        if let Some(next) = <Side as clap::ValueEnum>::value_variants()
            .iter()
            .find(|side| side.heading() == line)
        {
            side = Some(*next);
            continue;
        }

        match line {
            "" => {}
            TITLE if side.is_none() => {}
            _ => {
                let side = side.ok_or_else(|| bad("it comes before a section heading"))?;
                let item = item(line, side).map_err(bad)?;
                if items.iter().any(|seen| seen.id == item.id) {
                    return Err(format!(
                        "tmp/todo.md line {number} repeats item #{}",
                        item.id
                    ));
                }
                items.push(item);
            }
        }
    }

    Ok(items)
}

/// One item line, or why it is not one; `parse` names the reason for the owner who repairs it.
fn item(line: &str, side: Side) -> Result<Item, &'static str> {
    let (done, rest) = match (line.strip_prefix(OPEN), line.strip_prefix(DONE)) {
        (Some(rest), _) => (false, rest),
        (None, Some(rest)) => (true, rest),
        (None, None) => return Err("it does not start with `- [ ] #` or `- [x] #`"),
    };

    let (id, rest) = rest.split_once(' ').ok_or("it has no text")?;
    let id = id
        .parse()
        .ok()
        .filter(|id| (1..=MAX_ID).contains(id))
        .ok_or("its id is not a number from 1 to 2^53 - 1")?;
    let (text, meta) = rest
        .rsplit_once(DASH)
        .ok_or("it has no ` — ` before the author")?;
    let (made, closed) = match meta.split_once(CLOSED) {
        Some((made, closed)) if done => (made, Some(closed)),
        None if !done => (meta, None),
        _ => return Err("its close part does not match its mark"),
    };

    let (by, date) = made
        .rsplit_once(BY_DATE)
        .ok_or("it has no author and date")?;
    if !is_date(date) {
        return Err("its date is not YYYY-MM-DD");
    }

    let (close_by, close_date, reason) = match closed {
        Some(closed) => {
            let (who, reason) = closed.split_once(REASON).ok_or("its close has no reason")?;
            let (close_by, close_date) = who.rsplit_once(BY_DATE).ok_or("its close has no date")?;
            if !is_date(close_date) {
                return Err("its close date is not YYYY-MM-DD");
            }
            (Some(close_by), Some(close_date), Some(reason))
        }
        None => (None, None, None),
    };

    Ok(Item {
        id,
        side,
        text: text.into(),
        by: by.into(),
        date: date.into(),
        done,
        close_by: close_by.map(Into::into),
        close_date: close_date.map(Into::into),
        reason: reason.map(Into::into),
    })
}

/// `YYYY-MM-DD` with four digits for the year, as `swarm todo` writes it.
pub fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Whole days from `from` to `to`, both `YYYY-MM-DD`; None when either is not a date.
pub fn days_between(from: &str, to: &str) -> Option<i64> {
    let day = |date: &str| crate::view::timestamp(&format!("{date}T00:00:00Z"));
    Some(((day(to)? - day(from)?) / 86_400.0).round() as i64)
}

#[cfg(test)]
mod tests;
