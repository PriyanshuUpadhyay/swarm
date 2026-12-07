//! CLI and process lifecycle for the loopback page shelf.

use super::*;
use std::{fs, net::Ipv4Addr, process::Command as Process, time::Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const PORT: u16 = 4748;
const WAIT: Duration = Duration::from_secs(5);
use crate::{PagesArgs, PagesCommand};

pub fn pages(args: PagesArgs) -> Result<()> {
    let root = swarm::paths::root_dir()?;
    let record = root.join("pages-url");
    match args.command {
        None if !args.foreground => {
            let running = running(&record, Instant::now() + WAIT);
            println!(
                "{}",
                running.as_ref().map_or("no shelf runs", |(url, _)| url)
            );
            let shelf = root.join("pages");
            pages_hub::prepare_shelf(&shelf)?;
            for page in pages_hub::list(&shelf)? {
                println!("{}", list_line(&page));
            }
        }
        Some(PagesCommand::Stop) => stop(&record)?,
        None => {
            if let Some(id) = args.ids.iter().find(|id| !pages_hub::page_id(id)) {
                return Err(format!("swarm pages: {id} is not a page ID").into());
            }
            if let Some((url, _)) = running(&record, Instant::now() + WAIT) {
                return Err(format!(
                    "swarm pages: a shelf already runs at {url}; run `swarm pages stop` first"
                )
                .into());
            }
            foreground(&root, &record, args.port.unwrap_or(PORT), args.ids)?;
        }
        Some(PagesCommand::Publish { folder, slug }) => {
            let absolute = std::env::current_dir()?.join(folder);
            let source = fs::canonicalize(&absolute)?;
            let slug = slug.unwrap_or_else(|| default_slug(&source));
            // Keep the original path so publish can refuse a symlink at the source itself.
            let published = pages_hub::publish(&root.join("pages"), &absolute, &slug, &today()?)?;
            let deadline = Instant::now() + WAIT;
            let url = match running(&record, deadline) {
                Some((url, _)) => url,
                None => spawn(&root, &record, deadline)?,
            };
            print!(
                "{}",
                publish_lines(
                    &url,
                    &published.id,
                    &published.hash,
                    &source,
                    source_commit(&source).as_deref()
                )
            );
        }
    }
    Ok(())
}

fn list_line(page: &pages_hub::Page) -> String {
    let name = match (page.date.as_str(), page.slug.as_str()) {
        ("", slug) => slug.to_owned(),
        (date, slug) => format!("{date}-{slug}"),
    };
    let mut line = format!("{}  {name}", page.id);
    if !page.source.is_empty() {
        line.push_str("  ");
        line.push_str(&page.source);
    }
    line
}

fn default_slug(source: &Path) -> String {
    source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_owned()
}

fn url_port(url: &str) -> Option<u16> {
    url.strip_prefix("http://127.0.0.1:")?
        .strip_suffix('/')?
        .parse()
        .ok()
        .filter(|port| *port != 0)
}

fn read_record(record: &Path) -> Option<(String, i32)> {
    let text = fs::read_to_string(record).ok()?;
    let mut lines = text.lines();
    let url = lines.next()?;
    url_port(url)?;
    let pid = lines.next()?.parse::<i32>().ok().filter(|pid| *pid > 1)?;
    Some((url.to_owned(), pid))
}

fn running(record: &Path, deadline: Instant) -> Option<(String, i32)> {
    read_record(record).filter(|(url, pid)| answers(url, *pid, deadline))
}

fn write_record(record: &Path, url: &str, pid: u32) -> Result<()> {
    match fs::remove_file(record) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    create_record(record, format!("{url}\n{pid}\n"))?;
    Ok(())
}

fn publish_lines(url: &str, id: &str, hash: &str, source: &Path, commit: Option<&str>) -> String {
    let mut text = format!(
        "{url}{id}/\nhash sha256:{hash}\nsource {}\n",
        source.display()
    );
    if let Some(commit) = commit {
        text.push_str(commit);
        text.push('\n');
    }
    text
}

fn commit_line(head: &str, status: &str) -> Option<String> {
    let head = head.trim();
    if head.is_empty() || !head.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(format!(
        "commit {head}{}",
        if status.is_empty() { "" } else { "+dirty" }
    ))
}

fn source_commit(source: &Path) -> Option<String> {
    let git = |args: &[&str]| {
        let output = Process::new("git")
            .arg("--no-optional-locks")
            .arg("-C")
            .arg(source)
            .args(args)
            .output()
            .ok()?;
        output.status.success().then_some(output.stdout)
    };
    let head = String::from_utf8(git(&["rev-parse", "--short", "HEAD"])?).ok()?;
    let status = String::from_utf8(git(&["status", "--porcelain"])?).ok()?;
    // Bare repositories have a HEAD but no work tree, so status must succeed too.
    commit_line(&head, &status)
}

fn today() -> Result<String> {
    let output = Process::new("date").arg("+%Y-%m-%d").output()?;
    if !output.status.success() {
        return Err("swarm pages: could not read today's local date".into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn foreground(root: &Path, record: &Path, port: u16, ids: Vec<String>) -> Result<()> {
    let shelf = root.join("pages");
    pages_hub::prepare_shelf(&shelf)?;
    let pages = pages_hub::list(&shelf)?;
    if let Some(missing) = ids
        .iter()
        .find(|id| !pages.iter().any(|page| &page.id == *id))
    {
        return Err(format!("swarm pages: no page has ID {missing}").into());
    }
    let listener = bind_server(port, "swarm pages")?;
    let url = format!("http://127.0.0.1:{port}/");
    let runtime = tokio::runtime::Runtime::new()?;
    write_record(record, &url, std::process::id())?;
    println!("{url}");
    std::io::stdout().flush()?;
    runtime.block_on(async {
        axum::serve(
            tokio::net::TcpListener::from_std(listener)?,
            pages_hub::router(shelf, port, (!ids.is_empty()).then_some(ids)),
        )
        .await
    })?;
    Ok(())
}

/// Every socket timeout uses the remaining probe budget, which is within the caller's deadline.
fn answers(url: &str, pid: i32, deadline: Instant) -> bool {
    let deadline = deadline.min(Instant::now() + Duration::from_millis(500));
    let expected_pid = pid.to_string();
    let probe = || -> Option<()> {
        let port = url_port(url)?;
        let address = (Ipv4Addr::LOCALHOST, port).into();
        let remaining = || {
            deadline
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
        };
        let mut stream = std::net::TcpStream::connect_timeout(&address, remaining()?).ok()?;
        let request = format!(
            "GET /.swarm-pages-probe HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        );
        let mut bytes = request.as_bytes();
        while !bytes.is_empty() {
            stream.set_write_timeout(Some(remaining()?)).ok()?;
            let written = stream.write(bytes).ok()?;
            if written == 0 {
                return None;
            }
            bytes = &bytes[written..];
        }
        let mut headers = Vec::new();
        while headers.len() < 8192 {
            stream.set_read_timeout(Some(remaining()?)).ok()?;
            let mut byte = [0];
            stream.read_exact(&mut byte).ok()?;
            headers.push(byte[0]);
            if headers.ends_with(b"\r\n\r\n") {
                let headers = std::str::from_utf8(&headers).ok()?;
                let mut lines = headers.split("\r\n");
                let status = lines.next()?;
                if !status.starts_with("HTTP/1.1 ") && !status.starts_with("HTTP/1.0 ") {
                    return None;
                }
                return lines
                    .filter_map(|line| line.split_once(':'))
                    .any(|(name, value)| {
                        name.eq_ignore_ascii_case("x-swarm-pages-pid")
                            && value.trim() == expected_pid
                    })
                    .then_some(());
            }
        }
        None
    };
    probe().is_some()
}

fn spawn(root: &Path, record: &Path, deadline: Instant) -> Result<String> {
    spawn_daemon(
        Process::new(std::env::current_exe()?).args(["pages", "--foreground"]),
        record,
        &root.join("pages.log"),
        Some(deadline),
        "swarm pages: the shelf exited",
        "swarm pages: the shelf did not answer within 5 s",
        || {
            read_record(record)
                .filter(|(url, pid)| answers(url, *pid, deadline))
                .map(|(url, _)| url)
        },
    )
}

fn stop(record: &Path) -> Result<()> {
    let deadline = Instant::now() + WAIT;
    let Some((url, pid)) = running(record, deadline) else {
        let _ = fs::remove_file(record);
        println!("no shelf runs");
        return Ok(());
    };
    stop_pid(pid, "swarm pages")?;
    let port = url_port(&url).unwrap();
    if !wait_stopped(deadline, || {
        std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
    }) {
        return Err(format!("swarm pages: port {port} is still in use after 5 s").into());
    }
    let _ = fs::remove_file(record);
    println!("stopped");
    Ok(())
}

#[cfg(test)]
mod tests;
