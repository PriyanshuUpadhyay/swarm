use std::{fs::OpenOptions, io::Write, os::unix::fs::OpenOptionsExt, path::Path};

/// Replaces a file in one rename, so readers never see a partial write.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    replace_text(path, text, 0o666, |error| error, |_| Ok(()))
}

/// Atomic write with exact Unix mode.
pub fn write_atomic_mode(path: &Path, text: &str, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    replace_text(
        path,
        text,
        mode,
        |e| e,
        |f| f.set_permissions(std::fs::Permissions::from_mode(mode)),
    )
}

pub(crate) fn replace_text<E>(
    path: &Path,
    text: &str,
    mode: u32,
    map_error: impl Fn(std::io::Error) -> E,
    before_rename: impl FnOnce(&std::fs::File) -> Result<(), E>,
) -> Result<(), E> {
    let tmp = path.with_extension(format!("{}.tmp", uuid::Uuid::now_v7()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .map_err(&map_error)?;
    let result = file
        .write_all(text.as_bytes())
        .map_err(&map_error)
        .and_then(|()| before_rename(&file))
        .and_then(|()| std::fs::rename(&tmp, path).map_err(map_error));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The most a preview, or a reader that must stay fast in the app, takes of one file.
pub const PREVIEW_BYTES: u64 = 256 * 1024;

/// True when `token` is a Swarm uploaded-image path (`.../uploads/...`).
pub fn is_upload_path(token: &str) -> bool {
    token.starts_with('/') && token.contains("/uploads/")
}

/// True when `token` starts with an `http://` or `https://` prefix.
pub fn is_http_url(token: &str) -> bool {
    token.starts_with("http://") || token.starts_with("https://")
}

/// A new empty folder for one test, named for the test and the process. It is public, not
/// `cfg(test)`, because the binary's tests use it too.
#[doc(hidden)]
pub fn scratch(name: &str) -> std::io::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join(format!("swarm-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

const SWARM_DIR: &str = ".swarm";
const SWARM_DB: &str = "swarm.db";
/// The file that proves a `.swarm` folder is swarm's own (ADR 0036).
const MARKER: &str = "swarm-home";
/// The owner's guard rule list, which `swarm guard` reads (ADR 0040).
pub const GUARDS: &str = "guards.json";
/// The owner's consent for launch folder trust (ADR 0043).
const CONSENT: &str = "consent.json";
/// The lock every build takes before it edits a file outside its home (ADR 0043, C6).
const TRUST_LOCK: &str = "trust.lock";

/// The parent of the `.swarm` data directory for this build. See ADR 0027.
///
/// SWARM_HOME is read first, so an explicit one works when HOME is unset or not UTF-8. An empty
/// one is an error, because as a relative path it would put `.swarm` in the current folder.
pub fn home() -> Result<String, Box<dyn std::error::Error>> {
    match std::env::var("SWARM_HOME") {
        Err(std::env::VarError::NotPresent) => Ok(branch_home(
            &std::env::var("HOME")?,
            env!("SWARM_BUILD_BRANCH"),
        )),
        Ok(explicit) if explicit.is_empty() => Err("SWARM_HOME is set but empty".into()),
        explicit => {
            let explicit = explicit?;

            // With no home in the user database, HOME stands in, so the guard still applies.
            if let Some(owner) = account_home().or_else(|| std::env::var("HOME").ok())
                && let Some(refusal) =
                    refuse_owner_home(&explicit, &owner, env!("SWARM_BUILD_BRANCH"))
            {
                return Err(refusal.into());
            }
            Ok(explicit)
        }
    }
}

/// ADR 0148: the refusal when a dev build of `branch` gets an explicit `SWARM_HOME` that names the
/// folder `owner`, else None. A release build (`branch` is `""`) takes any folder. Each path is
/// compared as `task::resolve` gives it, against the current folder, so a symlink, `..`, a
/// relative path, or a trailing `/` does not get past the guard.
fn refuse_owner_home(explicit: &str, owner: &str, branch: &str) -> Option<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let resolve = |path: &str| crate::task::resolve(&cwd, std::path::Path::new(path));

    (!branch.is_empty() && resolve(explicit) == resolve(owner)).then(|| {
        format!(
            "this is a dev build of branch {branch}, so it does not open the owner's ~/.swarm \
             (SWARM_HOME={explicit}); unset SWARM_HOME to use {}, or set it to another folder \
             (ADR 0148)",
            branch_home(owner, branch)
        )
    })
}

/// The home folder of the account that runs this process, from the user database, not from
/// `HOME`. A test sets `HOME` to a scratch folder, but the account's home stays the owner's.
fn account_home() -> Option<String> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];

    // SAFETY: every pointer is valid for the call, and `buffer` outlives the read of `pw_dir`.
    let code = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if code != 0 || found.is_null() || entry.pw_dir.is_null() {
        return None;
    }

    let dir = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    dir.to_str().ok().map(String::from)
}

/// HOME for a release build (`""`, see `build.rs`), else `HOME/<branch_folder>`. A dev build from
/// `main` is `HOME/.swarm-main` and one from a detached HEAD (`HEAD`) is `HOME/.swarm-head+<hash>`.
pub fn branch_home(home: &str, branch: &str) -> String {
    match branch_folder(branch) {
        None => home.to_string(),
        Some(folder) => std::path::Path::new(home)
            .join(folder)
            .to_string_lossy()
            .into_owned(),
    }
}

/// The folder a branch build keeps its data in. A branch of at most 200 bytes made only of `[a-z0-9._-]` that does
/// not start with `.` or `-` is `.swarm-<branch>`, whole. Any other branch is
/// `.swarm-<slug>+<hash>`: the slug lowercases ASCII `A-Z`, maps each other UTF-8 byte outside that
/// set to `-`, and keeps at most 200 bytes, and the hash is the 64-bit FNV-1a of the whole branch's
/// original UTF-8 bytes as 16 lowercase hex digits. A safe name never holds `+`, so the two forms
/// cannot meet, and two plain names are two different branches, so they cannot collide. The plain
/// form is lowercase only because the default macOS disk ignores case: `.swarm-Feature` would be
/// the same directory as `.swarm-feature`, so `Feature` takes the hashed form. Only an unsafe,
/// uppercase, or very long name relies on the hash, which keeps `feat/login` apart from
/// `feat-login`. A folder name is at most 7 + 200 + 17 = 224 bytes, under NAME_MAX 255.
fn branch_folder(branch: &str) -> Option<String> {
    if branch.is_empty() {
        return None;
    }
    let safe = |byte: u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
    };
    let bytes = branch.as_bytes();
    if bytes.len() <= 200
        && bytes.iter().all(|&byte| safe(byte))
        && !matches!(bytes[0], b'.' | b'-')
    {
        return Some(format!(".swarm-{branch}"));
    }
    let slug: String = bytes[..bytes.len().min(200)]
        .iter()
        .map(|&byte| byte.to_ascii_lowercase())
        .map(|byte| if safe(byte) { byte as char } else { '-' })
        .collect();
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    Some(format!(".swarm-{slug}+{hash:016x}"))
}

/// A file that the release ships beside `swarm` (ADR 0079): `<prefix>/libexec/<name>`, where
/// `<prefix>/bin/swarm` is the real binary behind any link (Homebrew links `bin/swarm` into the
/// Cellar), else `<name>` in the binary's own folder.
pub fn bundled(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()?;
    let dir = exe.parent()?;
    let libexec = dir.parent().map(|prefix| prefix.join("libexec").join(name));
    [libexec, Some(dir.join(name))]
        .into_iter()
        .flatten()
        .find(|path| path.exists())
}

pub fn root_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let root = std::path::PathBuf::from(home()?).join(SWARM_DIR);
    claim(&root)?;
    Ok(root)
}

/// The folder of the Codex homes that `swarm accounts login` makes. It is only read through this
/// path, so it does not claim the swarm folder.
pub fn codex_accounts_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(crate::accounts::accounts_dir(
        &std::path::PathBuf::from(home()?).join(SWARM_DIR),
        crate::providers::Provider::Codex,
    ))
}

/// Check the existing ownership marker without claiming or creating a home (ADR 0036).
pub fn is_claimed(root: &std::path::Path) -> bool {
    root.join(MARKER).is_file()
}

/// Prove that swarm owns `root` before anything writes there (ADR 0036). A missing or empty
/// folder is claimed with the marker before any other write. A folder with no marker is adopted
/// only when it holds a db that an older swarm made. Any other folder is refused with no write.
/// A linked folder is judged by its target, because each read follows the link.
fn claim(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let marker = root.join(MARKER);
    if is_claimed(root) {
        return Ok(());
    }
    // The Mac-wide files (ADR 0040, 0043) can arrive before this build first runs: the owner's
    // rule list, or a branch build's lock and consent. They do not count.
    let empty = match std::fs::read_dir(root) {
        Ok(mut entries) => entries.all(|entry| {
            entry.is_ok_and(|entry| {
                [GUARDS, CONSENT, TRUST_LOCK].contains(&&*entry.file_name().to_string_lossy())
            })
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => return Err(format!("swarm: cannot read {}: {error}", root.display()).into()),
    };
    // Another swarm may have claimed it since the first look; a claim writes the marker first.
    if !empty && !marker.is_file() && !crate::store::made_by_swarm(&root.join(SWARM_DB)) {
        return Err(format!(
            "swarm: {} is not a swarm home: it has files that swarm did not make, or a \
             swarm.db that swarm cannot read.\n\
             Move them, or set SWARM_HOME to another folder.",
            root.display()
        )
        .into());
    }
    std::fs::create_dir_all(root)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(mut file) => std::io::Write::write_all(&mut file, b"swarm\n")?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// The owner's guard rule list (ADR 0040): `SWARM_GUARDS` when set, else `~/.swarm/guards.json`
/// for every build and every SWARM_HOME, because the hooks that read it are global to each CLI.
pub fn guards_file() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    match std::env::var_os("SWARM_GUARDS") {
        Some(path) => Ok(path.into()),
        None => Ok(mac_dir()?.join(GUARDS)),
    }
}

/// `~/.swarm` for every build and every SWARM_HOME, for what is global to the Mac.
fn mac_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(std::path::PathBuf::from(std::env::var("HOME")?).join(SWARM_DIR))
}

/// The owner's launch trust consent, `~/.swarm/consent.json`, global like the trust files.
pub fn consent_file() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(mac_dir()?.join(CONSENT))
}

/// `~/.swarm/trust.lock`, made with its folder, so two builds with two homes take one lock on the
/// files they share (C6).
pub fn trust_lock() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let path = trust_lock_path()?;
    std::fs::create_dir_all(path.parent().expect("trust lock has a parent"))?;
    Ok(path)
}

/// The shared lock's path without creating a home that may have been removed during cleanup.
pub fn trust_lock_path() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(mac_dir()?.join(TRUST_LOCK))
}

pub fn runs_dir() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(root_dir()?.join("runs"))
}

pub fn sqlite_db() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(root_dir()?.join(SWARM_DB))
}

/// The db path for a read that must leave a new home as it is, such as a seat's start hook, so it
/// does not claim the swarm folder.
pub fn sqlite_db_to_read() -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    Ok(std::path::PathBuf::from(home()?)
        .join(SWARM_DIR)
        .join(SWARM_DB))
}

/// Whether an executable file named `name` is in a folder of PATH.
pub fn on_path(name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            std::fs::metadata(dir.join(name))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{branch_folder, branch_home};

    /// ADR 0148: a dev build refuses the owner's home, also written with `..` and a trailing `/`
    /// or through a symlink, and a release build takes it.
    #[test]
    fn a_dev_build_refuses_the_owners_home() {
        let refusal = super::refuse_owner_home("/owner/missing/../", "/owner", "feat").unwrap();
        assert!(
            refusal.contains("unset SWARM_HOME to use /owner/.swarm-feat"),
            "{refusal}"
        );
        assert_eq!(super::refuse_owner_home("/owner", "/owner", ""), None);
        assert_eq!(super::refuse_owner_home("/scratch", "/owner", "feat"), None);

        let root = std::env::temp_dir().join(format!("swarm-guard-{}", std::process::id()));
        let owner = root.join("owner");
        std::fs::create_dir_all(&owner).unwrap();
        std::os::unix::fs::symlink(&owner, root.join("alias")).unwrap();
        let through_link = format!("{}/alias/missing/..", root.display());
        let refused = super::refuse_owner_home(&through_link, owner.to_str().unwrap(), "feat");
        std::fs::remove_dir_all(&root).unwrap();
        assert!(refused.is_some());
    }

    #[test]
    fn settings_paths_match_the_shared_swift_vectors() {
        let vectors: serde_json::Value =
            serde_json::from_str(include_str!("../tests/fixtures/settings-paths.json")).unwrap();
        for vector in vectors.as_array().unwrap() {
            let home = vector["explicit"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| {
                    branch_home(
                        vector["home"].as_str().unwrap(),
                        vector["branch"].as_str().unwrap(),
                    )
                });
            let root = std::path::Path::new(&home).join(super::SWARM_DIR);
            assert_eq!(root.to_str().unwrap(), vector["root"].as_str().unwrap());
            let mut probe = std::process::Command::new(std::env::current_exe().unwrap());
            probe
                .env_clear()
                .env("HOME", vector["home"].as_str().unwrap())
                .env(
                    "SWARM_TEST_GUARDS_EXPECTED",
                    vector["guards"].as_str().unwrap(),
                )
                .args(["--exact", "paths::tests::guards_path_probe"]);
            if let Some(explicit) = vector["explicit"].as_str() {
                probe.env("SWARM_HOME", explicit);
            }
            if let Some(guards) = vector["guardsOverride"].as_str() {
                probe.env("SWARM_GUARDS", guards);
            }
            let output = probe.output().unwrap();
            assert!(output.status.success(), "{vector}: {output:?}");
            assert!(
                String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "guard path probe did not run: {vector}: {output:?}"
            );
        }
    }

    // A subprocess keeps each vector's environment separate from concurrent tests.
    #[test]
    fn guards_path_probe() {
        let Ok(expected) = std::env::var("SWARM_TEST_GUARDS_EXPECTED") else {
            return;
        };
        assert_eq!(
            super::guards_file().unwrap(),
            std::path::PathBuf::from(expected)
        );
    }

    const VECTORS: [(&str, Option<&str>); 15] = [
        ("main", Some(".swarm-main")),
        ("", None),
        ("HEAD", Some(".swarm-head+4b9253d8ff1ee183")),
        ("unknown", Some(".swarm-unknown")),
        ("ui-polish", Some(".swarm-ui-polish")),
        ("feat/login", Some(".swarm-feat-login+407712bf7898fb7f")),
        ("feat-login", Some(".swarm-feat-login")),
        ("feat/👩‍💻", Some(".swarm-feat------------+351989ced13b5f34")),
        ("..", Some(".swarm-..+07da1a07b4a03f2d")),
        ("-x", Some(".swarm--x+07d04207b4982ea0")),
        ("\"main\"", Some(".swarm--main-+f2c462bd1704f4de")),
        ("a'b", Some(".swarm-a-b+e63cb31904812ee9")),
        ("Feature", Some(".swarm-feature+43e05bec7713cffd")),
        ("feature", Some(".swarm-feature")),
        ("UI-Polish", Some(".swarm-ui-polish+39b24d57f056cb17")),
    ];

    fn long_vectors() -> Vec<(String, Option<String>)> {
        let a = |count: usize| "a".repeat(count);
        vec![
            (
                format!("feat/{}", a(235)),
                Some(format!(".swarm-feat-{}+92be3c58bd6b9ccb", a(195))),
            ),
            (
                format!("{}e6uomhlyrr3q", a(64)),
                Some(format!(".swarm-{}e6uomhlyrr3q", a(64))),
            ),
            (
                format!("{}zimprpqj6tk7", a(64)),
                Some(format!(".swarm-{}zimprpqj6tk7", a(64))),
            ),
            (a(200), Some(format!(".swarm-{}", a(200)))),
            (a(201), Some(format!(".swarm-{}+9a253eda0ce95884", a(200)))),
            (
                format!("{}X", a(64)),
                Some(format!(".swarm-{}x+808822a889f90227", a(64))),
            ),
            (format!("{}x", a(64)), Some(format!(".swarm-{}x", a(64)))),
        ]
    }

    #[test]
    fn branch_folders_match_the_shared_vectors() {
        let short = VECTORS.map(|(branch, folder)| (branch.to_string(), folder.map(String::from)));
        let mut seen = std::collections::HashSet::new();
        for (branch, folder) in short.into_iter().chain(long_vectors()) {
            let actual = branch_folder(&branch);
            assert_eq!(actual, folder, "branch {branch:?}");
            if let Some(name) = actual {
                assert!(name.len() <= 255, "branch {branch:?}");
                // A case-insensitive disk sees these as one name.
                assert!(seen.insert(name.to_lowercase()), "branch {branch:?}");
            }
        }
    }

    #[test]
    fn a_release_build_uses_home_and_a_dev_build_a_folder_in_it() {
        assert_eq!(branch_home("/home-dir", ""), "/home-dir");
        assert_eq!(branch_home("/home-dir", "main"), "/home-dir/.swarm-main");
        assert_eq!(
            branch_home("/home-dir", "HEAD"),
            "/home-dir/.swarm-head+4b9253d8ff1ee183"
        );
        assert_eq!(
            branch_home("/home-dir", "ui-polish"),
            "/home-dir/.swarm-ui-polish"
        );
    }
}
