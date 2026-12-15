//! `swarm hud`: the LaunchAgent that starts the notch usage HUD at login (ADR 0087).

mod jobs;
pub use jobs::{kickstart_restart, loaded_job_args};

use crate::process::{Limit, Outcome, run};
use std::path::{Path, PathBuf};

pub const HUD_SCHEMA: &str = "swarm.hud.v1";
pub const LABEL: &str = "io.github.priyanshuupadhyay.swarm.hud";
/// ADR 0156: the Darwin notify name that a store write posts when the HUD's chats or inbox change.
/// It carries no data, so the HUD reads the store again; SwarmHUD/AppDelegate.swift uses the same name.
pub const CHANGED: &str = "io.github.priyanshuupadhyay.swarm.changed";

/// Tells a running HUD to read again. It costs one call into libSystem and fails silently: the
/// HUD's slow poll still reads, so a lost signal only delays a row.
pub fn signal_changed() {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn notify_post(name: *const std::ffi::c_char) -> u32;
        }
        let name = std::ffi::CString::new(CHANGED).expect("the name has no NUL");
        // SAFETY: `name` is a valid C string that lives through the call.
        unsafe { notify_post(name.as_ptr()) };
    }
}

#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Status {
    pub installed: bool,
    pub running: bool,
    /// The HUD app that `install` would start, or None when no HUD app is found.
    pub app: Option<String>,
    /// Each running HUD that the login item did not start, such as one that `swarm ui` started
    /// before the login item existed. `install`, `restart`, and `uninstall` stop them.
    pub strays: Vec<u32>,
}

/// `SWARM_HUD_APP` alone when set, else the app that ships beside this swarm (ADR 0079).
pub fn app() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SWARM_HUD_APP") {
        return Some(PathBuf::from(path)).filter(|path| path.exists());
    }
    crate::paths::bundled("SwarmHUD.app")
}

/// `<prefix>/Cellar/swarm/<version>/rest` as `<prefix>/opt/swarm/rest`, so a LaunchAgent written
/// by one formula version still works after `brew upgrade` removes that version's folder.
pub fn stable_path(path: &Path) -> PathBuf {
    let Some(prefix) = cellar_prefix(path) else {
        return path.to_path_buf();
    };
    // `Cellar`, `swarm`, and the version come after the prefix. cellar_prefix took the prefix
    // from this path, so strip_prefix cannot fail.
    let rest: PathBuf = path.strip_prefix(&prefix).unwrap().iter().skip(3).collect();
    if rest.as_os_str().is_empty() {
        return path.to_path_buf();
    }
    prefix.join("opt/swarm").join(rest)
}

/// `path` named through `<prefix>/opt/swarm` when that resolves to the same file or folder, else
/// `path`. `opt` names another version while an upgrade is half done, and the Cellar path stays.
pub fn stable_same(path: &Path) -> PathBuf {
    let opt = stable_path(path);
    if std::fs::canonicalize(&opt).is_ok_and(|resolved| resolved == path) {
        opt
    } else {
        path.to_path_buf()
    }
}

/// `<prefix>` when `path` is `<prefix>/Cellar/swarm/...`, else None, as for a cargo or checkout
/// build.
pub fn cellar_prefix(path: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = path.components().collect();
    let at = parts
        .windows(2)
        .position(|pair| pair[0].as_os_str() == "Cellar" && pair[1].as_os_str() == "swarm")?;
    Some(parts[..at].iter().collect())
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The LaunchAgent. `SuccessfulExit = false` restarts a crash but keeps a Quit from the HUD menu;
/// `ThrottleInterval` keeps a HUD app removed by `brew uninstall` from respawning every 10 s.
/// `PATH` is the installer's, because launchd's bare one has no `codex` for a usage refresh.
pub fn plist(app: &Path, swarm_bin: &Path, path: &str) -> String {
    let program = xml_escape(&app.join("Contents/MacOS/SwarmHUD").to_string_lossy());
    let swarm_bin = xml_escape(&swarm_bin.to_string_lossy());
    let path = xml_escape(path);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>SWARM_BIN</key>
		<string>{swarm_bin}</string>
		<key>PATH</key>
		<string>{path}</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>60</integer>
	<key>ProcessType</key>
	<string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Build a macOS LaunchAgent XML plist for a background job (restarts only on non-zero exit).
pub fn launch_agent_plist(
    label: &str,
    program_args: &[String],
    log_path: &Path,
    throttle_secs: u64,
) -> String {
    let label = xml_escape(label);
    let log = xml_escape(&log_path.to_string_lossy());
    let args_xml: String = program_args
        .iter()
        .map(|arg| format!("\t\t<string>{}</string>\n", xml_escape(arg)))
        .collect();

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{label}</string>
	<key>ProgramArguments</key>
	<array>
{args_xml}	</array>
	<key>EnvironmentVariables</key>
	<dict>
		<key>PATH</key>
		<string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string>
	</dict>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<dict>
		<key>SuccessfulExit</key>
		<false/>
	</dict>
	<key>ThrottleInterval</key>
	<integer>{throttle_secs}</integer>
	<key>StandardOutPath</key>
	<string>{log}</string>
	<key>StandardErrorPath</key>
	<string>{log}</string>
</dict>
</plist>
"#
    )
}

/// A LaunchAgent plist path inside `agents_dir`.
pub fn plist_path_for(agents_dir: &Path, label: &str) -> PathBuf {
    agents_dir.join(format!("{label}.plist"))
}

pub fn plist_path(home: &Path) -> PathBuf {
    plist_path_for(&home.join("Library/LaunchAgents"), LABEL)
}

/// `launchctl print` names a loaded job's state on a line such as `state = running`.
pub fn running(launchctl_print: &str) -> bool {
    launchctl_print
        .lines()
        .any(|line| line.trim() == "state = running")
}

/// The `pid = N` line of a running job in `launchctl print`.
pub fn job_pid(launchctl_print: &str) -> Option<u32> {
    launchctl_print
        .lines()
        .find_map(|line| line.trim().strip_prefix("pid = ")?.parse().ok())
}

/// The pids in `pgrep` output, without the login item's own.
pub fn others(pgrep: &str, job: Option<u32>) -> Vec<u32> {
    pgrep
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .filter(|pid| Some(*pid) != job)
        .collect()
}

pub(crate) use libc::getuid;

fn strays(job: Option<u32>) -> Vec<u32> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { getuid() }.to_string();
    let mut command = std::process::Command::new("/usr/bin/pgrep");
    command.args(["-x", "-U", &uid, "SwarmHUD"]);
    // pgrep exits 1 when it finds none, which reads as no strays.
    let pgrep = run(&mut command, Limit::quiet(STATUS_WITHIN))
        .ok()
        .and_then(Outcome::success_text)
        .unwrap_or_default();
    others(&pgrep, job)
}

fn stop(pids: &[u32]) {
    for &pid in pids {
        // SAFETY: kill only sends a signal; a pid that is gone returns an error we ignore.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    }
}

/// `swarm notices --due`, which the notice helper runs, reads `status` before each banner, so a
/// hung launchctl or pgrep must not hold the banners. Each of the two commands gets this long. A
/// launchctl print past it reads as not running, so the banner posts; a pgrep past it finds no
/// strays.
const STATUS_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);

/// The step of each wait on launchctl below.
const POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// Bound launchctl mutating commands so a stuck launchd cannot hold HTTP setup locks forever.
const LAUNCHCTL_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

pub fn domain() -> String {
    // SAFETY: getuid has no preconditions and cannot fail.
    format!("gui/{}", unsafe { getuid() })
}

fn launchctl(args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = std::process::Command::new("/bin/launchctl");
    command.args(args);
    let limit = Limit::until(std::time::Instant::now() + LAUNCHCTL_WITHIN);
    match run(&mut command, limit) {
        Ok(Outcome::Exited(output, _)) => Ok(output),
        Ok(Outcome::TimedOut) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "launchctl timed out",
        )),
        Err(err) => Err(err),
    }
}

/// Boot out `label` from the current user's GUI launchd domain and wait until it is gone.
/// Returns `true` only when `launchctl print` confirms the job is no longer loaded.
pub fn bootout_wait(label: &str) -> bool {
    let target = service_target_for(label);
    let _ = launchctl(&["bootout", &target]);

    for _ in 0..30 {
        if matches!(launchctl(&["print", &target]), Ok(output) if !output.status.success()) {
            return true;
        }
        std::thread::sleep(POLL);
    }

    false
}

fn launchctl_ok(verb: &str, args: &[&str]) -> Result<(), String> {
    match launchctl(args) {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let reason = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(format!("swarm: launchctl {verb} failed: {reason}"))
        }
        Err(error) => Err(format!("swarm: launchctl {verb} failed: {error}")),
    }
}

fn bootstrap(path: &Path) -> Result<(), String> {
    launchctl_ok(
        "bootstrap",
        &["bootstrap", &domain(), &path.to_string_lossy()],
    )
}

/// Replace and bootstrap a LaunchAgent plist in the current user's GUI launchd domain.
pub fn bootstrap_plist(label: &str, path: &Path) -> Result<(), String> {
    // A loaded job keeps its old plist until it is booted out, and bootout returns before the job
    // is gone; a bootstrap before then fails with error 5. Not loaded at all is fine.
    let _ = bootout_wait(label);
    bootstrap(path)
}

/// A LaunchAgent's launchctl service target, `gui/<uid>/<label>`.
pub fn service_target_for(label: &str) -> String {
    format!("{}/{label}", domain())
}

/// The login item's launchctl service target, `gui/<uid>/<label>`.
pub fn service_target() -> String {
    service_target_for(LABEL)
}

/// Start the installed login item now, as a login would.
pub fn kickstart() -> std::io::Result<std::process::Output> {
    launchctl(&["kickstart", &service_target()])
}

pub fn status(home: &Path) -> Status {
    let mut command = std::process::Command::new("/bin/launchctl");
    command.args(["print", &service_target()]);

    // A print that timed out says nothing of the job, so no HUD reads as a stray, and `setup hud`
    // plans no stop for the live one. A print that fails means no job is loaded.
    let print = run(&mut command, Limit::quiet(STATUS_WITHIN));
    let text = match &print {
        Ok(Outcome::Exited(output, _)) if output.status.success() => {
            String::from_utf8_lossy(&output.stdout)
        }
        _ => "".into(),
    };
    let running = running(&text);

    Status {
        installed: plist_path(home).exists(),
        running,
        app: app().map(|path| stable_path(&path).to_string_lossy().into_owned()),
        strays: match print {
            Ok(Outcome::Exited(..)) => strays(job_pid(&text).filter(|_| running)),
            Ok(Outcome::TimedOut) | Err(_) => Vec::new(),
        },
    }
}

/// The LaunchAgent text that `install` writes, so `swarm setup hud` shows and digests it first.
pub fn planned() -> Result<String, Box<dyn std::error::Error>> {
    let app = app()
        .ok_or("swarm: no SwarmHUD.app beside this swarm; set SWARM_HUD_APP to the app's path")?;
    let swarm_bin = std::env::current_exe()?.canonicalize()?;
    let search = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    Ok(plist(&stable_path(&app), &stable_path(&swarm_bin), &search))
}

pub fn install(home: &Path) -> Result<Status, Box<dyn std::error::Error>> {
    install_plist(&plist_path(home), &planned()?, reload)?;
    Ok(wait_running(home))
}

fn install_plist(
    path: &Path,
    text: &str,
    reload: impl FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(path.parent().ok_or("swarm: bad LaunchAgents path")?)?;
    let previous = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };

    crate::managed::write_text(path, previous.as_deref().unwrap_or_default(), text)?;

    if let Err(error) = reload(path) {
        let restored = match previous {
            Some(previous) => crate::managed::write_text(path, text, &previous),
            // A new plist left behind would start the HUD at the next login.
            None => crate::managed::remove_file(path, text),
        };
        return match restored {
            Ok(()) => Err(error),
            Err(restore) => {
                Err(format!("{error}; cannot restore the old HUD setup: {restore}").into())
            }
        };
    }
    Ok(())
}

/// Start the installed HUD again with the app that `opt` names now: boot the login item out and
/// load its plist again. A new ad hoc build fails its first start when the item stays loaded; a
/// reload is meant to start it at once, which the next release tests (ADR 0127). Does nothing
/// when the login item is not installed.
pub fn restart(home: &Path) -> Result<Status, Box<dyn std::error::Error>> {
    let path = plist_path(home);
    if !path.exists() {
        return Ok(status(home));
    }
    reload(&path)?;
    Ok(wait_running(home))
}

fn reload(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let _ = bootout_wait(LABEL);

    // The job is gone now, so each HUD left is a stray; one HUD runs after the bootstrap.
    stop(&strays(None));
    bootstrap(path).map_err(Into::into)
}

/// RunAtLoad starts the HUD a moment after bootstrap; wait up to 1 s so the reply shows it.
fn wait_running(home: &Path) -> Status {
    for _ in 0..10 {
        let now = status(home);
        if now.running {
            return now;
        }
        std::thread::sleep(POLL);
    }
    status(home)
}

pub fn uninstall(home: &Path) -> Result<Status, Box<dyn std::error::Error>> {
    let _ = launchctl(&["bootout", &service_target()]);
    stop(&strays(None));
    match std::fs::remove_file(plist_path(home)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    // bootout returns before the HUD has quit; wait up to 1 s so the reply shows it stopped.
    for _ in 0..10 {
        let now = status(home);
        if !now.running {
            return Ok(now);
        }
        std::thread::sleep(POLL);
    }
    Ok(status(home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_regression_hud_restores_the_installed_plist_on_reload_failure() {
        let home = std::env::temp_dir().join(format!("swarm-hud-plist-{}", uuid::Uuid::now_v7()));
        let path = plist_path(&home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "previous").unwrap();
        assert!(install_plist(&path, "next", |_| Err("bootstrap failed".into())).is_err());
        let kept = std::fs::read_to_string(&path);
        std::fs::remove_dir_all(home).unwrap();
        assert_eq!(kept.unwrap(), "previous");
    }

    #[test]
    fn stable_path_maps_a_cellar_version_to_opt_and_keeps_other_paths() {
        assert_eq!(
            stable_path(Path::new(
                "/opt/homebrew/Cellar/swarm/0.0.7/libexec/SwarmHUD.app"
            )),
            PathBuf::from("/opt/homebrew/opt/swarm/libexec/SwarmHUD.app")
        );
        assert_eq!(
            stable_path(Path::new("/opt/homebrew/Cellar/swarm/0.0.7/bin/swarm")),
            PathBuf::from("/opt/homebrew/opt/swarm/bin/swarm")
        );
        for kept in [
            "/Users/me/swarm/target/debug/swarm",
            "/opt/homebrew/Cellar/other/1.0/bin/swarm",
            "/opt/homebrew/Cellar/swarm/0.0.7",
        ] {
            assert_eq!(stable_path(Path::new(kept)), PathBuf::from(kept));
        }
        let exe = Path::new("/opt/homebrew/Cellar/swarm/0.0.37/bin/swarm");
        assert_eq!(cellar_prefix(exe), Some(PathBuf::from("/opt/homebrew")));
        assert_eq!(cellar_prefix(Path::new("/Users/me/.cargo/bin/swarm")), None);
    }

    #[test]
    fn plist_names_the_app_binary_and_swarm_and_escapes_xml() {
        let text = plist(
            Path::new("/a&b/SwarmHUD.app"),
            Path::new("/opt/homebrew/opt/swarm/bin/swarm"),
            "/opt/homebrew/bin:/usr/bin",
        );
        assert!(text.contains("<string>/a&amp;b/SwarmHUD.app/Contents/MacOS/SwarmHUD</string>"));
        assert!(text.contains(
            "<key>SWARM_BIN</key>\n\t\t<string>/opt/homebrew/opt/swarm/bin/swarm</string>"
        ));
        assert!(text.contains("<key>PATH</key>\n\t\t<string>/opt/homebrew/bin:/usr/bin</string>"));
        assert!(text.contains(&format!("<string>{LABEL}</string>")));
        assert!(text.contains("<key>SuccessfulExit</key>\n\t\t<false/>"));
        assert!(text.contains("<key>ThrottleInterval</key>\n\t<integer>60</integer>"));
        assert!(!text.contains("/a&b"));
    }

    #[test]
    fn a_stray_is_each_hud_pid_but_the_login_items() {
        let print = "gui/501/io.github.priyanshuupadhyay.swarm.hud = {\n\tstate = running\n\tpid = 63253\n}";
        assert_eq!(job_pid(print), Some(63253));
        assert_eq!(job_pid("\tstate = not running\n"), None);
        assert_eq!(others("63253\n88792\n", Some(63253)), vec![88792]);
        assert_eq!(others("63253\n", None), vec![63253]);
        assert!(others("", Some(1)).is_empty());
        assert!(running("\tpid = 42\n\tstate = running\n"));
        assert!(!running("\tstate = not running\n"));
        assert!(!running(""));
    }
}
