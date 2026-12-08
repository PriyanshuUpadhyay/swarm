//! The to-do list of one worktree (ADR 0181): the owner's open asks and the agents' to-dos in
//! `<root>/tmp/todo.md`. `swarm todo` is the only writer, under `tmp/todo.lock`; the app reads it.

use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The app and the guards read no more than this, as the file preview does.
const MAX_BYTES: u64 = 256 * 1024;
const TITLE: &str = "# To do";
const FOR_YOU: &str = "## For you";
const FOR_AGENTS: &str = "## For agents";
// The field separators of an item line; `clean` and `name` keep them out of the free text.
const DASH: &str = " — ";
const CLOSED: &str = "; closed by ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    You,
    Agents,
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
    Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|top| PathBuf::from(top.trim()))
        .unwrap_or_else(|| cwd.to_path_buf())
}

pub fn file(root: &Path) -> PathBuf {
    root.join("tmp").join("todo.md")
}

/// All items in file order. A missing file has none. A file that is a symbolic link, too large,
/// not UTF-8, or has a line that does not parse is an error, so no caller takes it as empty.
pub fn read(root: &Path) -> Result<Vec<Item>, String> {
    let path = file(root);
    let meta = match std::fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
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
    change(root, |items| {
        let id = items.iter().map(|item| item.id).max().unwrap_or(0) + 1;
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
    change(root, |items| {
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
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(DASH.trim(), "-")
}

/// An author name sits before the separators `, ` `; ` and `: `, so it keeps none of them.
fn name(by: &str) -> String {
    let name = clean(by).replace([',', ';', ':'], "");
    if name.is_empty() {
        "owner".into()
    } else {
        name
    }
}

fn change<T>(
    root: &Path,
    edit: impl FnOnce(&mut Vec<Item>) -> Result<T, String>,
) -> Result<T, String> {
    let dir = root.join("tmp");
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("cannot make {}: {error}", dir.display()))?;
    let _lock = lock(&dir)?;
    let mut items = read(root)?;
    let result = edit(&mut items)?;
    write(&dir, &render(&items))?;
    Ok(result)
}

/// The same bounded wait as the owner choices store: a second writer waits, then fails busy.
fn lock(dir: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(dir.join("todo.lock"))
        .map_err(|error| format!("cannot open tmp/todo.lock: {error}"))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut delay = Duration::from_millis(10);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(delay.min(deadline.saturating_duration_since(Instant::now())));
                delay = (delay * 2).min(Duration::from_millis(100));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err("another agent is writing tmp/todo.md; try again".into());
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(format!("cannot lock tmp/todo.lock: {error}"));
            }
        }
    }
}

/// Write a new file and rename it over the list, so a reader never sees half a file.
fn write(dir: &Path, text: &str) -> Result<(), String> {
    let temp = dir.join(format!(".todo.md.{}", uuid::Uuid::now_v7()));
    let result = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, dir.join("todo.md")));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|error| format!("cannot write tmp/todo.md: {error}"))
}

fn render(items: &[Item]) -> String {
    let mut out = format!("{TITLE}\n");
    for (side, heading) in [(Side::You, FOR_YOU), (Side::Agents, FOR_AGENTS)] {
        out.push_str(&format!("\n{heading}\n\n"));
        for item in items.iter().filter(|item| item.side == side) {
            let mark = if item.done { 'x' } else { ' ' };
            out.push_str(&format!(
                "- [{mark}] #{} {}{DASH}{}, {}",
                item.id, item.text, item.by, item.date
            ));
            if let (Some(by), Some(date), Some(reason)) =
                (&item.close_by, &item.close_date, &item.reason)
            {
                out.push_str(&format!("{CLOSED}{by}, {date}: {reason}"));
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
        let bad = || format!("tmp/todo.md line {number} is not an item line; fix it by hand");
        match line {
            "" => {}
            TITLE if side.is_none() => {}
            FOR_YOU => side = Some(Side::You),
            FOR_AGENTS => side = Some(Side::Agents),
            _ => {
                let item = side.and_then(|side| item(line, side)).ok_or_else(bad)?;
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

fn item(line: &str, side: Side) -> Option<Item> {
    let (done, rest) = if let Some(rest) = line.strip_prefix("- [ ] #") {
        (false, rest)
    } else {
        (true, line.strip_prefix("- [x] #")?)
    };
    let (id, rest) = rest.split_once(' ')?;
    let id = id.parse().ok().filter(|id| *id > 0)?;
    let (text, meta) = rest.rsplit_once(DASH)?;
    let (made, closed) = match meta.split_once(CLOSED) {
        Some((made, closed)) if done => (made, Some(closed)),
        None if !done => (meta, None),
        _ => return None,
    };
    let (by, date) = made.rsplit_once(", ")?;
    let (close_by, close_date, reason) = match closed {
        Some(closed) => {
            let (who, reason) = closed.split_once(": ")?;
            let (close_by, close_date) = who.rsplit_once(", ")?;
            (Some(close_by), Some(close_date), Some(reason))
        }
        None => (None, None, None),
    };
    Some(Item {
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

/// Whole days from `from` to `to`, both `YYYY-MM-DD`; None when either does not parse.
pub fn days_between(from: &str, to: &str) -> Option<i64> {
    Some(day_number(to)? - day_number(from)?)
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (H. Hinnant's days_from_civil).
fn day_number(date: &str) -> Option<i64> {
    let mut parts = date.splitn(3, '-').map(|part| part.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("swarm-todo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn ids_grow_and_a_done_item_keeps_its_id() {
        let root = fresh("ids");
        assert_eq!(
            add(&root, Side::You, "Approve the push", "chair", "2026-12-08"),
            Ok(1)
        );
        assert_eq!(
            add(&root, Side::Agents, "Fix test X", "chair", "2026-12-08"),
            Ok(2)
        );
        done(&root, 2, "test X passes", "reviewer", "2026-12-09").unwrap();
        assert_eq!(
            add(&root, Side::Agents, "Next", "chair", "2026-12-09"),
            Ok(3)
        );
        let items = read(&root).unwrap();
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 2, 3]);
        let closed = items.iter().find(|i| i.id == 2).unwrap();
        assert!(closed.done);
        assert_eq!(closed.reason.as_deref(), Some("test X passes"));
        assert_eq!(closed.close_by.as_deref(), Some("reviewer"));
        assert_eq!(open_for_you(&root).unwrap().len(), 1);
    }

    #[test]
    fn done_refuses_an_empty_reason_an_unknown_id_and_a_second_close() {
        let root = fresh("done");
        add(&root, Side::You, "Approve", "chair", "2026-12-08").unwrap();
        assert!(
            done(&root, 1, "  ", "chair", "2026-12-08")
                .unwrap_err()
                .contains("give a reason")
        );
        assert_eq!(
            done(&root, 9, "x", "chair", "2026-12-08"),
            Err("no item #9".into())
        );
        done(&root, 1, "approved", "chair", "2026-12-08").unwrap();
        assert_eq!(
            done(&root, 1, "again", "chair", "2026-12-08"),
            Err("#1 is already done".into())
        );
    }

    #[test]
    fn free_text_with_separators_reads_back_the_same() {
        let root = fresh("text");
        add(
            &root,
            Side::You,
            "a — b; closed by c, d: e\nnext",
            "x, y: z",
            "2026-12-08",
        )
        .unwrap();
        done(
            &root,
            1,
            "why — because; closed by: yes",
            "chair",
            "2026-12-08",
        )
        .unwrap();
        let item = &read(&root).unwrap()[0];
        assert_eq!(item.text, "a - b; closed by c, d: e next");
        assert_eq!(item.by, "x y z");
        assert_eq!(
            item.reason.as_deref(),
            Some("why - because; closed by: yes")
        );
    }

    #[test]
    fn a_damaged_list_is_an_error_and_never_empty() {
        let root = fresh("damaged");
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::write(file(&root), "# To do\n\n## For you\n\nhand-written note\n").unwrap();
        assert!(open_for_you(&root).unwrap_err().contains("line 5"));
        std::fs::remove_file(file(&root)).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", file(&root)).unwrap();
        assert!(read(&root).unwrap_err().contains("not a plain file"));
        assert!(add(&root, Side::You, "x", "chair", "2026-12-08").is_err());
    }

    #[test]
    fn days_between_counts_whole_days_across_months() {
        assert_eq!(days_between("2026-11-30", "2026-12-08"), Some(8));
        assert_eq!(days_between("2024-02-28", "2024-03-01"), Some(2));
        assert_eq!(days_between("bad", "2026-12-08"), None);
    }
}
