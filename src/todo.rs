//! The to-do list of one worktree (ADR 0181): the owner's open asks and the agents' to-dos in
//! `<root>/tmp/todo.md`. `swarm todo` is the only writer, under `tmp/todo.lock`; the app reads it.

use serde::Serialize;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The app and the guards read no more than this, as the file preview does, and `add` writes no
/// more, so one long item cannot lock the list.
const MAX_BYTES: u64 = 256 * 1024;
/// `add` stops below `MAX_BYTES`, so a `done`, which makes its line longer, still has room.
const ADD_BYTES: u64 = 192 * 1024;
/// The largest id a browser reads exactly from JSON (`Number.MAX_SAFE_INTEGER`).
const MAX_ID: u64 = (1 << 53) - 1;
/// How long a write waits for a second writer's lock; each write holds it for one small file.
const LOCK_WAIT: Duration = Duration::from_secs(1);
const TITLE: &str = "# To do";
const FOR_YOU: &str = "## For you";
const FOR_AGENTS: &str = "## For agents";
// The field separators of an item line; `clean` and `name` keep them out of the free text.
const DASH: &str = " — ";
const CLOSED: &str = "; closed by ";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, clap::ValueEnum)]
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
    crate::process::git_text(
        cwd,
        &["rev-parse", "--show-toplevel"],
        Duration::from_secs(5),
    )
    .map_or_else(|| cwd.to_path_buf(), PathBuf::from)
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
        let id = items
            .iter()
            .map(|item| item.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .filter(|id| *id <= MAX_ID)
            .ok_or("the item ids are used up; ask the owner to repair tmp/todo.md")?;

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
    crate::view::tree::one_line(text).replace(DASH.trim(), "-")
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
        let bad =
            || format!("tmp/todo.md line {number} is not an item line; ask the owner to repair it");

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
    let id = id.parse().ok().filter(|id| (1..=MAX_ID).contains(id))?;
    let (text, meta) = rest.rsplit_once(DASH)?;
    let (made, closed) = match meta.split_once(CLOSED) {
        Some((made, closed)) if done => (made, Some(closed)),
        None if !done => (meta, None),
        _ => return None,
    };

    let (by, date) = made.rsplit_once(", ")?;
    if !is_date(date) {
        return None;
    }
    let (close_by, close_date, reason) = match closed {
        Some(closed) => {
            let (who, reason) = closed.split_once(": ")?;
            let (close_by, close_date) = who.rsplit_once(", ")?;
            if !is_date(close_date) {
                return None;
            }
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

/// `YYYY-MM-DD` with four digits for the year, as `swarm todo` writes it.
fn is_date(text: &str) -> bool {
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
        assert_eq!(item.by, "xyz");
        assert_eq!(name(", ;: "), "unknown");
        assert_eq!(
            item.reason.as_deref(),
            Some("why - because; closed by: yes")
        );
    }

    #[test]
    fn a_damaged_list_is_an_error_and_never_empty() {
        let root = fresh("damaged");
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        for text in [
            "# To do\n\n## For you\n\nhand-written note\n",
            "## For you\n- [ ] #1 x — o, 9223372036854775807-01-01\n",
        ] {
            std::fs::write(file(&root), text).unwrap();
            assert!(
                open_for_you(&root)
                    .unwrap_err()
                    .contains("is not an item line"),
                "{text}"
            );
        }

        std::fs::remove_file(file(&root)).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", file(&root)).unwrap();
        assert!(read(&root).unwrap_err().contains("not a plain file"));
        assert!(add(&root, Side::You, "x", "chair", "2026-12-08").is_err());
    }

    #[test]
    fn add_refuses_text_that_would_make_the_list_unreadable() {
        let root = fresh("size");
        let long = "a".repeat(MAX_BYTES as usize);
        assert!(
            add(&root, Side::You, &long, "chair", "2026-12-08")
                .unwrap_err()
                .contains("KiB")
        );

        add(&root, Side::You, "short", "chair", "2026-12-08").unwrap();
        assert_eq!(read(&root).unwrap().len(), 1);
    }

    #[test]
    fn done_has_room_when_add_reached_its_cap() {
        let root = fresh("room");
        let near = "a".repeat(ADD_BYTES as usize - 200);
        add(&root, Side::You, &near, "chair", "2026-12-08").unwrap();
        assert!(add(&root, Side::You, &"b".repeat(400), "chair", "2026-12-08").is_err());

        done(&root, 1, &"r".repeat(1000), "chair", "2026-12-08").unwrap();
        assert!(read(&root).unwrap()[0].done);
    }

    #[test]
    fn add_and_done_refuse_a_date_that_is_not_yyyy_mm_dd() {
        let root = fresh("date");
        assert!(
            add(&root, Side::You, "x", "chair", "2026/12/08")
                .unwrap_err()
                .contains("YYYY-MM-DD")
        );

        add(&root, Side::You, "x", "chair", "2026-12-08").unwrap();
        assert!(
            done(&root, 1, "ok", "chair", "08-12-2026")
                .unwrap_err()
                .contains("YYYY-MM-DD")
        );
        assert!(read(&root).is_ok());
    }

    #[test]
    fn a_file_named_tmp_holds_no_list() {
        let root = fresh("tmp-file");
        std::fs::write(root.join("tmp"), "").unwrap();

        assert_eq!(read(&root), Ok(Vec::new()));
        assert!(open_for_you(&root).unwrap().is_empty());
    }

    #[test]
    fn add_refuses_when_a_hand_edit_used_up_the_ids() {
        let root = fresh("ids-max");
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        let line = format!("## For agents\n- [ ] #{MAX_ID} x — o, 2026-12-08\n");
        std::fs::write(file(&root), line).unwrap();

        let refused = add(&root, Side::Agents, "y", "chair", "2026-12-08").unwrap_err();
        assert!(refused.contains("ids are used up"), "{refused}");
        assert_eq!(read(&root).unwrap().len(), 1);

        // A larger id is one that a browser cannot read exactly, so the line does not parse.
        let line = format!("## For agents\n- [ ] #{} x — o, 2026-12-08\n", MAX_ID + 1);
        std::fs::write(file(&root), line).unwrap();
        assert!(read(&root).unwrap_err().contains("is not an item line"));
    }

    #[test]
    fn days_between_counts_whole_days_and_refuses_other_dates() {
        assert_eq!(days_between("2026-11-30", "2026-12-08"), Some(8));
        assert_eq!(days_between("2024-02-28", "2024-03-01"), Some(2));
        assert_eq!(days_between("bad", "2026-12-08"), None);
    }
}
