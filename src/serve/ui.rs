//! Server ui.

use super::*;

/// The port `swarm ui` takes when no `--port` names one. A fixed port keeps the page's origin, so
/// the token that the page saves in local storage is there after a restart (ADR 0088).
pub(super) const UI_PORT: u16 = 4747;

/// `swarm ui`: reuse the `swarm ui` server of this home when its recorded URL still answers with its
/// token, else start one in the background and wait until it answers. Then open the page and start
/// the usage HUD when it is not running. `--foreground` serves in this process until Ctrl-C, and
/// `stop` stops the recorded server.
pub fn ui(args: crate::UiArgs) -> Result<(), Box<dyn std::error::Error>> {
    open_ui(args, None)
}

/// ADR 0102: a notice click on a chat of the app's own adapter opens Swarm.app on that chat. An
/// open page gets a `show` frame; with none, the app starts on the chat's path.
pub fn open_chat(session: &str) -> Result<(), Box<dyn std::error::Error>> {
    if !valid_session(session) {
        return Err(format!("swarm: bad session id {session}").into());
    }
    // Only macOS opens a window, so elsewhere a click says so rather than exit 0 with none.
    if !cfg!(target_os = "macos") {
        return Err("swarm: only macOS opens the app on a click".into());
    }
    open_ui(crate::UiArgs::default(), Some(session))
}

/// A session id that may go into a URL path and a `show` frame as it is: the chair id's shape.
pub(super) fn valid_session(id: &str) -> bool {
    crate::valid_chair_id(id)
}

/// The page URL that opens `session`: its path before the `#token=` fragment.
pub(super) fn chat_url(url: &str, session: &str) -> String {
    match url.split_once("/#") {
        Some((base, fragment)) => format!("{base}/chat/{session}#{fragment}"),
        None => format!("{}/chat/{session}", url.trim_end_matches('/')),
    }
}

fn open_ui(args: crate::UiArgs, chat: Option<&str>) -> Result<(), Box<dyn std::error::Error>> {
    let root = swarm::paths::root_dir()?;
    let record = root.join("ui-url");
    if matches!(args.command, Some(crate::UiCommand::Stop)) {
        return stop_ui(&record);
    }
    let assets = args
        .server
        .assets
        .as_ref()
        .map(std::fs::canonicalize)
        .transpose()?;
    if assets.is_none() && WEB_ASSETS.is_empty() {
        return Err("swarm ui: this build has no web UI; run `pnpm --dir web build` and rebuild, or pass --assets DIR".into());
    }
    let started = std::time::Instant::now();
    let running = recorded(&record).filter(|(url, ..)| answers(url));
    let probe_ms = started.elapsed().as_millis();
    if args.foreground {
        if let Some((url, ..)) = running {
            return Err(format!(
                "swarm ui: a server of this home already runs at {}; run `swarm ui stop` first",
                page_base(&url)
            )
            .into());
        }
        return start(
            args.server.port.unwrap_or(UI_PORT),
            assets,
            args.server.dev_origin,
            Some(record),
        );
    }
    let (url, spawned) = match running {
        Some((url, _, build)) if build.as_deref() == Some(BUILD) => (url, false),
        // A server of another build, such as one whose files an upgrade removed, gives way.
        Some(_) => {
            stop_ui(&record)?;
            (spawn_ui(&root, &record, &args.server)?, true)
        }
        None => (spawn_ui(&root, &record, &args.server)?, true),
    };
    // The URL holds the token, so a notice click, which any caller can run, does not print it.
    if chat.is_none() {
        println!("{url}");
    }
    // An open page reloads in place. After a new server starts, its pages need up to a second to
    // reconnect, so wait for them before a new window opens beside them. Swarm.app is opened even
    // then, because that `open` brings its window to the front.
    let deadline =
        std::time::Instant::now() + Duration::from_millis(if spawned { 1500 } else { 0 });
    // ponytail: a page that reloads for a new build in this second can miss the `show` frame and
    // keep its own chat; the app still comes to the front.
    let page = chat.map_or_else(|| url.clone(), |session| chat_url(&url, session));
    let mut timing = OpenTiming {
        probe_ms,
        spawned,
        ..OpenTiming::default()
    };
    let show_started = std::time::Instant::now();
    loop {
        timing.tries += 1;
        let reached = match chat {
            Some(session) => show_chat(&url, session) > 0,
            None => reload_pages(&url) > 0,
        };
        if reached || std::time::Instant::now() >= deadline {
            timing.show_ms = show_started.elapsed().as_millis();
            timing.pages_reached = reached;
            // ponytail: a changed Swarm.app shell takes effect at its next launch, not on Restart.
            if !reached || (shell_app().is_some() && std::env::var_os(RELOAD_ONLY).is_none()) {
                // `swarm ui` keeps going when `open` fails, as it always did; a notice click
                // reports it, so it does not claim a window it never opened.
                let open_started = std::time::Instant::now();
                let opened = open_page(&page);
                timing.open_ms = Some(open_started.elapsed().as_millis());
                if let Some(session) = chat {
                    log_open(&root, session, &timing);
                    opened?;
                }
            } else if let Some(session) = chat {
                log_open(&root, session, &timing);
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    start_hud();
    Ok(())
}

/// The time of each step of a chat open, logged to find why a HUD or notice click is slow.
#[derive(Default)]
struct OpenTiming {
    probe_ms: u128,
    spawned: bool,
    tries: u32,
    show_ms: u128,
    pages_reached: bool,
    open_ms: Option<u128>,
}

/// Appends one line per chat open to `<root>/open-chat.log`. The HUD passes its click time in
/// `SWARM_OPEN_CLICKED_MS` (Unix ms), so the line also shows the wait before this process ran.
/// A failed write is ignored, because the log must not stop the open.
fn log_open(root: &Path, session: &str, timing: &OpenTiming) {
    use std::io::Write;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let clicked = std::env::var("SWARM_OPEN_CLICKED_MS")
        .ok()
        .and_then(|ms| ms.parse::<u128>().ok())
        .map_or("-".to_string(), |ms| now.saturating_sub(ms).to_string());
    let open_ms = timing.open_ms.map_or("-".to_string(), |ms| ms.to_string());
    let line = format!(
        "{now} session={session} click_to_done_ms={clicked} probe_ms={} spawned={} show_ms={} tries={} pages={} open_ms={open_ms}\n",
        timing.probe_ms, timing.spawned, timing.show_ms, timing.tries, timing.pages_reached,
    );
    if let Ok(mut log) = owner_log(&root.join("open-chat.log")) {
        let _ = log.write_all(line.as_bytes());
    }
}

/// Set by the page's Restart server: the window that asked is open, so the reload is enough and
/// `open` of the new Swarm.app would close that window and open a new one.
pub(super) const RELOAD_ONLY: &str = "SWARM_UI_RELOAD_ONLY";

/// The version and commit of this binary, which `swarm ui` records so it can tell its own server.
pub(super) const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), " ", env!("SWARM_BUILD_COMMIT"));

/// The URL, server pid, and server build in `record`: the first line, the second, and the third.
pub(super) fn recorded(record: &Path) -> Option<(String, Option<i32>, Option<String>)> {
    let text = std::fs::read_to_string(record).ok()?;
    let mut lines = text.lines();
    let url = lines.next()?.trim().to_string();
    let pid = lines.next().and_then(|line| line.trim().parse().ok());
    let build = lines.next().map(|line| line.trim().to_string());
    Some((url, pid, build))
}

/// The doctor's row for the `swarm ui` server of this home: whether it runs, and with this build.
pub fn ui_state() -> (&'static str, String) {
    let Ok(root) = swarm::paths::root_dir() else {
        return ("broken", "No swarm home".into());
    };
    match recorded(&root.join("ui-url")).filter(|(url, ..)| answers(url)) {
        None => (
            "ok",
            "No `swarm ui` server is recorded; `swarm ui` starts one".into(),
        ),
        Some((_, _, build)) if build.as_deref() == Some(BUILD) => ("ok", format!("Runs {BUILD}")),
        Some((_, _, build)) => (
            "broken",
            format!(
                "Runs {}, not {BUILD}; `swarm ui` replaces it",
                build.as_deref().unwrap_or("an older build")
            ),
        ),
    }
}

/// The URL without its `#token=` fragment, for a message that may be shown or logged.
pub(super) fn page_base(url: &str) -> &str {
    url.split_once('#').map_or(url, |(base, _)| base)
}

/// `path` opened to append, readable by the owner only, because a server prints its URL there,
/// and the `swarm ui` URL holds the token. `mode` applies only to a new file, so an older log is
/// narrowed too.
pub(super) fn owner_log(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const OWNER_ONLY: u32 = 0o600;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(OWNER_ONLY)
        .open(path)?;
    log.set_permissions(std::fs::Permissions::from_mode(OWNER_ONLY))?;
    Ok(log)
}

/// Start `swarm ui --foreground` with `args` as a background process whose output goes to
/// `<root>/ui.log`, and wait until the URL that it records answers.
pub(super) fn spawn_ui(
    root: &Path,
    record: &Path,
    args: &crate::ServerArgs,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::os::unix::process::CommandExt;
    let log_path = root.join("ui.log");
    let log = owner_log(&log_path)?;
    let _ = std::fs::remove_file(record);
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command.args(["ui", "--foreground"]);
    if let Some(port) = args.port {
        command.args(["--port", &port.to_string()]);
    }
    if let Some(assets) = &args.assets {
        command.arg("--assets").arg(assets);
    }
    if let Some(origin) = &args.dev_origin {
        command.args(["--dev-origin", origin]);
    }
    let mut child = command
        .env_remove(RELOAD_ONLY)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // Its own process group, so a Ctrl-C in this terminal does not stop it.
        .process_group(0)
        .spawn()?;
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            let log = std::fs::read_to_string(&log_path).unwrap_or_default();
            let last = log.lines().last().unwrap_or("no output");
            return Err(format!("{last} (log: {})", log_path.display()).into());
        }
        if let Some((url, ..)) = recorded(record).filter(|(url, ..)| answers(url)) {
            return Ok(url);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!(
        "swarm ui: the server did not answer within 15 s; see {}",
        log_path.display()
    )
    .into())
}

/// `swarm ui stop`: stop the recorded server only while it still answers with its token, so a pid
/// that the system gave to another process since is never signalled.
pub(super) fn stop_ui(record: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let Some((url, Some(pid), _)) = recorded(record).filter(|(url, ..)| answers(url)) else {
        let _ = std::fs::remove_file(record);
        if let Some(root) = record.parent() {
            crate::cli::spawn_trust_cleanup(root, "ui-exit");
        }
        println!("swarm ui: no server of this home is running");
        return Ok(());
    };
    // SAFETY: kill has no memory preconditions; a gone pid only returns an error.
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        return Err(format!(
            "swarm ui: could not stop pid {pid}: {}",
            std::io::Error::last_os_error()
        )
        .into());
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while answers(&url) {
        if std::time::Instant::now() >= deadline {
            return Err(format!("swarm ui: pid {pid} still answers after 5 s").into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(record);
    if let Some(root) = record.parent() {
        crate::cli::spawn_trust_cleanup(root, "ui-exit");
    }
    println!("swarm ui: stopped the server at {}", page_base(&url));
    Ok(())
}

/// Start the usage HUD when it is not running: its login item when one is installed, else the
/// app beside this swarm. Without a HUD app it says so and goes on, because the page still works.
pub(super) fn start_hud() {
    let running = std::process::Command::new("/usr/bin/pgrep")
        .args(["-x", "SwarmHUD"])
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if running {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    if swarm::hud::plist_path(Path::new(&home)).exists() {
        let _ = swarm::hud::kickstart();
        return;
    }
    let Some(app) = swarm::hud::app() else {
        eprintln!("swarm ui: no SwarmHUD.app beside this swarm, so the usage HUD stays off");
        return;
    };
    use std::os::unix::process::CommandExt;
    let mut command = std::process::Command::new(app.join("Contents/MacOS/SwarmHUD"));
    if let Ok(swarm) = std::env::current_exe() {
        command.env("SWARM_BIN", swarm);
    }
    if let Err(error) = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
    {
        eprintln!("swarm ui: the usage HUD did not start: {error}");
    }
}

#[cfg(test)]
#[path = "ui/tests.rs"]
mod tests;
