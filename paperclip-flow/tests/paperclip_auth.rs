#![cfg(target_os = "macos")]

mod common;
#[path = "paperclip_auth/fake.rs"]
mod fake;

use common::TempDir;
use fake::{COMPANY, LOCAL_BOARD, Shared, fake_paperclip, key};
use paperclip_flow::paperclip_auth::BOARD_KEY as BOARD_KEY_ITEM;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const LOGIN_ITEM: &str = "swarm-flow-admin-login";
const BRIDGE_ITEM: &str = "swarm-flow-bridge-key";
/// The key that `swarm serve` reads the board with.
const READ_ITEM: &str = "swarm-flow-read-key";
/// The fake's user numbers: 0 is `local-board`, then the accounts in the order they sign up.
const ADMIN: usize = 1;
const READER: usize = 2;

/// A scratch keychain file; `security create-keychain` does not add it to the search list.
struct ScratchKeychain(PathBuf);

impl ScratchKeychain {
    fn new(dir: &Path) -> Self {
        let path = dir.join("scratch.keychain-db");
        let made = security(&["create-keychain", "-p", "scratch-only"], &path);
        assert!(made.status.success(), "{made:?}");
        Self(path)
    }

    fn read(&self, service: &str) -> Option<String> {
        let output = security(&["find-generic-password", "-s", service, "-w"], &self.0);
        output.status.success().then(|| {
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }
}

impl Drop for ScratchKeychain {
    fn drop(&mut self) {
        security(&["delete-keychain"], &self.0);
    }
}

fn security(args: &[&str], keychain: &Path) -> Output {
    Command::new("/usr/bin/security")
        .args(args)
        .arg(keychain)
        .output()
        .unwrap()
}

struct Setup {
    dir: TempDir,
    fake: Shared,
    keychain: ScratchKeychain,
}

impl Setup {
    fn new(mode: &'static str) -> Self {
        let dir = TempDir::new();
        let (paperclip, fake) = fake_paperclip(mode);
        let mut config = common::base_config();
        config["paperclip_api_url"] = format!("http://{paperclip}").into();
        config["company_id"] = COMPANY.into();
        fs::write(dir.path().join("config.json"), config.to_string()).unwrap();

        let keychain = ScratchKeychain::new(dir.path());
        Self {
            dir,
            fake,
            keychain,
        }
    }

    /// The owner's order: a run in `local_trusted` mode, the switch, and a run in `authenticated`.
    fn bridged() -> Self {
        let setup = Self::new("local_trusted");
        let bridge = setup.run(&[]);
        assert!(bridge.status.success(), "{bridge:?}");
        setup.fake.lock().unwrap().mode = "authenticated";
        setup
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(WATCHDOG);
        command
            .env_remove("SWARM_SECURITY_CMD")
            .arg("--state-dir")
            .arg(self.dir.path())
            .args(["paperclip-auth", "--keychain"])
            .arg(&self.keychain.0)
            .args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn calls(&self) -> Vec<String> {
        self.fake.lock().unwrap().calls.clone()
    }

    /// The names of the active keys of each user, in the order they were made.
    fn active_keys(&self) -> Vec<(usize, String)> {
        let fake = self.fake.lock().unwrap();
        let active = fake.keys.iter().filter(|key| !key.revoked);
        active.map(|key| (key.user, key.name.clone())).collect()
    }

    /// The key that Keychain item `service` holds, by the number the fake gave it.
    fn stored_key(&self, service: &str) -> usize {
        let stored = self.keychain.read(service).expect("a key");
        let fake = self.fake.lock().unwrap();
        (1..=fake.keys.len()).find(|&n| key(n) == stored).unwrap()
    }

    /// The active key of `user` named `name`.
    fn active_key(&self, user: usize, name: &str) -> usize {
        let fake = self.fake.lock().unwrap();
        (1..=fake.keys.len())
            .find(|&n| {
                let key = &fake.keys[n - 1];
                key.user == user && key.name == name && !key.revoked
            })
            .unwrap()
    }
}

/// The end state of a good run: one board key of the swarm-flow account, an instance admin and a
/// member of the company; one read key of the read account, a viewer of the company only; no
/// bridge.
fn assert_board_and_read_key_only(setup: &Setup) {
    assert_eq!(
        setup.active_keys(),
        [
            (ADMIN, "swarm-flow".to_owned()),
            (READER, "swarm-flow-read".to_owned())
        ]
    );
    assert_eq!(setup.keychain.read(BRIDGE_ITEM), None);
    assert_eq!(
        setup.stored_key(BOARD_KEY_ITEM),
        setup.active_key(ADMIN, "swarm-flow")
    );
    assert_eq!(
        setup.stored_key(READ_ITEM),
        setup.active_key(READER, "swarm-flow-read")
    );

    let fake = setup.fake.lock().unwrap();
    assert!(fake.users[ADMIN].admin);
    assert_eq!(fake.users[ADMIN].companies, [COMPANY]);
    let reader = &fake.users[READER];
    assert!(!reader.admin);
    assert_eq!(
        (reader.companies.as_slice(), reader.role),
        ([COMPANY.to_owned()].as_slice(), "viewer")
    );
}

/// The keys and the admin login go to Keychain only: not to a file, stdout or stderr.
#[test]
fn paperclip_auth_bridges_a_local_trusted_instance_to_an_admin_board_key() {
    let setup = Setup::new("local_trusted");

    let bridge = setup.run(&[]);

    assert!(bridge.status.success(), "{bridge:?}");
    assert_eq!(setup.keychain.read(BRIDGE_ITEM), Some(key(1)));
    assert_eq!(
        setup.active_keys(),
        [(LOCAL_BOARD, "swarm-flow-bridge".to_owned())]
    );

    setup.fake.lock().unwrap().mode = "authenticated";
    let output = setup.run(&[]);

    assert!(output.status.success(), "{output:?}");
    assert_board_and_read_key_only(&setup);
    let fake = setup.fake.lock().unwrap();
    let login = &fake.users[ADMIN];
    let item = format!("{} {}", login.email, login.password);
    assert_eq!(setup.keychain.read(LOGIN_ITEM), Some(item));

    let reader = fake.users[READER].password.clone();
    let secrets = [key(1), key(2), key(3), login.password.clone(), reader];
    let mut texts = vec![bridge.stdout, bridge.stderr, output.stdout, output.stderr];
    for entry in fs::read_dir(setup.dir.path()).unwrap() {
        let path = entry.unwrap().path();
        if path != setup.keychain.0 {
            texts.push(fs::read(path).unwrap_or_default());
        }
    }
    for text in texts {
        let text = String::from_utf8_lossy(&text);
        for secret in &secrets {
            assert!(!text.contains(secret.as_str()), "{text}");
        }
    }
}

#[test]
fn paperclip_auth_rotate_revokes_only_the_replaced_key_and_its_own_keys() {
    let setup = Setup::bridged();
    assert!(setup.run(&[]).status.success());
    let read_before = setup.stored_key(READ_ITEM);
    // The stored key has a name that no run revokes by name, so only its own revoke removes it.
    let replaced = setup.fake.lock().unwrap().push_key(ADMIN, "by-hand");
    store_board_key_by_hand(&setup, &key(replaced));
    // The account's other keys: one that a failed run left, and one a person made for a CLI.
    for name in ["swarm-flow", "cli"] {
        setup.fake.lock().unwrap().push_key(ADMIN, name);
    }
    let before = setup.calls().len();

    let output = setup.run(&["--rotate"]);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        setup.active_keys(),
        [
            (ADMIN, "cli".to_owned()),
            (ADMIN, "swarm-flow".to_owned()),
            (READER, "swarm-flow-read".to_owned())
        ]
    );
    assert_ne!(setup.stored_key(READ_ITEM), read_before);
    // The old key stays until the new one exists.
    let calls = &setup.calls()[before..];
    let create = calls
        .iter()
        .position(|call| call == "POST /api/board-api-keys");
    let first_revoke = calls.iter().position(|call| call.starts_with("DELETE "));
    assert!(
        matches!((create, first_revoke), (Some(create), Some(revoke)) if create < revoke),
        "{calls:?}"
    );
}

fn store_board_key_by_hand(setup: &Setup, key: &str) {
    let args = [
        "add-generic-password",
        "-U",
        "-a",
        "swarm-flow",
        "-s",
        BOARD_KEY_ITEM,
        "-w",
        key,
    ];
    assert!(security(&args, &setup.keychain.0).status.success());
}
