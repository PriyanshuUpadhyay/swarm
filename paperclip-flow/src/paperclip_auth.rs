//! `flow-watchdog paperclip-auth`: make the Paperclip board key with no browser and keep it only
//! in Keychain (build plan Decision 3, `state/proxy.md`).
//!
//! The owner's Paperclip ran in `local_trusted` mode, so its `local-board` user is an instance
//! admin that cannot sign in, and the CLI's bootstrap invite is refused. So the command runs once
//! before the owner's switch to `authenticated`, to keep a key of `local-board` (the bridge key),
//! and once after it: the bridge makes the swarm-flow account an instance admin and a member of
//! the Flow company, that account makes the board key, and the bridge is revoked. The same run
//! makes the read key of `swarm serve` with a second account, a viewer of the Flow company. Each
//! step can be repeated, so a rerun repairs a run that stopped part way.

use crate::{
    invalid, keychain, lock,
    paperclip::{Client, DeploymentMode, HttpStatus, READ_KEY, admission_deadline, path_id},
    runfile::Config,
};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

mod read;

pub const BOARD_KEY: &str = "swarm-flow-board-key";
/// The admin account's login, so a later run can sign in and make a new key.
pub const ADMIN_LOGIN: &str = "swarm-flow-admin-login";
/// A key of `local-board`, made in `local_trusted` mode and revoked after the first board key.
pub const BRIDGE_KEY: &str = "swarm-flow-bridge-key";
/// A scratch item that proves Keychain keeps a value before any account or key exists.
const KEYCHAIN_CHECK: &str = "swarm-flow-keychain-check";
/// The Keychain account of each item.
pub(crate) const KEYCHAIN_ACCOUNT: &str = "swarm-flow";
/// The names of the keys in Paperclip. A run revokes only keys with these names.
const KEY_NAME: &str = "swarm-flow";
const BRIDGE_NAME: &str = "swarm-flow-bridge";
/// Who the credential of a call is.
const ME: &str = "/api/cli-auth/me";
/// In the state dir; one run at a time.
const LOCK_FILE: &str = "paperclip-auth.lock";

/// What a run stored.
pub enum Stored {
    /// `local_trusted`: the bridge key. Switch Paperclip to `authenticated` and run again.
    BridgeKey,
    BoardKey,
}

impl Stored {
    pub fn message(&self) -> String {
        match self {
            Self::BridgeKey => format!(
                "Paperclip is in local_trusted mode: a one-time key is stored in Keychain item {BRIDGE_KEY}; switch Paperclip to authenticated mode, then run paperclip-auth again"
            ),
            Self::BoardKey => {
                format!("board key stored in Keychain item {BOARD_KEY}, read key in {READ_KEY}")
            }
        }
    }
}

/// A board credential for one call.
enum Board {
    /// No credential: `local_trusted` mode acts as `local-board`.
    Local,
    Session(String),
    Key(String),
}

/// The admin account's email and password. Keychain keeps them as `<email> <password>`; the email
/// is `swarm-flow-<hex>@swarm.invalid`, so it holds no space.
struct Login {
    email: String,
    password: String,
}

impl Login {
    fn new() -> io::Result<Self> {
        Ok(Self {
            email: format!("swarm-flow-{}@swarm.invalid", random_hex(8)?),
            password: random_hex(32)?,
        })
    }

    fn parse(service: &str, item: &str) -> io::Result<Self> {
        let (email, password) = item.split_once(' ').ok_or_else(|| {
            let message = format!("Keychain: {service} is not `<email> <password>`");
            io::Error::new(io::ErrorKind::InvalidData, message)
        })?;
        Ok(Self {
            email: email.to_owned(),
            password: password.to_owned(),
        })
    }

    fn item(&self) -> String {
        format!("{} {}", self.email, self.password)
    }
}

/// With `rotate` false: in `local_trusted` mode store the bridge key; in `authenticated` mode make
/// a board key with no expiry, store it in `swarm-flow-board-key`, and revoke the earlier keys
/// that this command made; then the same for the read key. With `rotate`: make the new board key
/// with the stored one. `keychain` names a keychain file (tests use a scratch one); `None` uses the
/// default keychain.
pub fn make_board_key(state: &Path, rotate: bool, keychain: Option<&Path>) -> io::Result<Stored> {
    let _lock = lock(state)?;
    let config = Config::read(state)?;
    let api_url = config
        .paperclip_api_url
        .ok_or_else(|| invalid("config.json has no paperclip_api_url"))?;
    let company_id = config
        .company_id
        .ok_or_else(|| invalid("config.json has no company_id"))?;
    let mode = Client::deployment_mode(&api_url, admission_deadline())?;

    // Owner decision of 2026-12-04: prove a Keychain write and read before any change.
    keychain_works(keychain)?;

    match (mode, rotate) {
        (DeploymentMode::LocalTrusted, false) => {
            store_bridge(&api_url, keychain)?;
            Ok(Stored::BridgeKey)
        }
        (DeploymentMode::LocalTrusted, true) => Err(invalid(
            "Paperclip is in local_trusted mode; it has no board key to rotate",
        )),

        (DeploymentMode::Authenticated, rotate) => {
            let start = if rotate {
                rotating_key(&api_url, keychain)?
            } else {
                (admin_session(&api_url, &company_id, keychain)?, None)
            };
            let admin = store_board_key(&api_url, &company_id, start, keychain)?;
            read::store_read_key(&api_url, &company_id, &admin, keychain)?;
            Ok(Stored::BoardKey)
        }
    }
}

/// A second run while one holds the lock stops, so two runs cannot revoke each other's keys.
fn lock(state: &Path) -> io::Result<File> {
    lock::try_exclusive(&state.join(LOCK_FILE))?
        .ok_or_else(|| invalid("another paperclip-auth run is active"))
}

fn step(name: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{name}: {error}"))
}

fn keychain_read(service: &str, keychain: Option<&Path>) -> io::Result<Option<String>> {
    keychain::read_in(service, keychain, admission_deadline())
        .map_err(|error| step("Keychain", error))
}

/// Store an item and read it back, because `security -i` exits 0 also when its command fails.
fn store_checked(service: &str, secret: &str, keychain: Option<&Path>) -> io::Result<()> {
    keychain::store(
        service,
        KEYCHAIN_ACCOUNT,
        secret,
        keychain,
        admission_deadline(),
    )?;

    if keychain::read_in(service, keychain, admission_deadline())?.as_deref() == Some(secret) {
        Ok(())
    } else {
        Err(invalid("the stored item did not read back"))
    }
}

fn keychain_works(keychain: Option<&Path>) -> io::Result<()> {
    let checked = store_checked(KEYCHAIN_CHECK, &random_hex(16)?, keychain);
    let deleted = keychain::delete(KEYCHAIN_CHECK, keychain, admission_deadline());
    checked
        .and(deleted)
        .map_err(|error| step("Keychain check before any change", error))
}

/// `local_trusted`: a key of `local-board` with Paperclip's default expiry, then the revoke of the
/// bridge keys of earlier runs.
fn store_bridge(api_url: &str, keychain: Option<&Path>) -> io::Result<()> {
    let (key, key_id) = create_key(api_url, &Board::Local, &json!({"name": BRIDGE_NAME}))?;

    store_checked(BRIDGE_KEY, &key, keychain).map_err(|error| step("Keychain", error))?;
    revoke_named(api_url, &Board::Local, BRIDGE_NAME, &key_id)
        .map_err(|error| step("revoke old bridge keys (the new one is stored)", error))
}

/// `--rotate`: the stored key and its ID, only when it belongs to the account of
/// `swarm-flow-admin-login`.
fn rotating_key(api_url: &str, keychain: Option<&Path>) -> io::Result<(Board, Option<String>)> {
    let key = keychain_read(BOARD_KEY, keychain)?
        .ok_or_else(|| invalid("Keychain has no board key to rotate"))?;
    let login = keychain_read(ADMIN_LOGIN, keychain)?.ok_or_else(|| {
        invalid(
            "--rotate: Keychain has no swarm-flow-admin-login; run paperclip-auth without --rotate",
        )
    })?;
    let login = Login::parse(ADMIN_LOGIN, &login)?;

    let board = Board::Key(key);
    let me = me(api_url, &board).map_err(|error| step("--rotate: key check", error))?;
    if me["user"]["email"] != login.email.as_str() {
        return Err(invalid(
            "--rotate: swarm-flow-board-key is not a key of the swarm-flow account; run paperclip-auth without --rotate",
        ));
    }
    let key_id = me["keyId"].as_str().map(str::to_owned);
    Ok((board, key_id))
}

/// A session of the swarm-flow account, an instance admin and a member of `company_id`.
fn admin_session(api_url: &str, company_id: &str, keychain: Option<&Path>) -> io::Result<Board> {
    let (board, me) = sign_in(api_url, ADMIN_LOGIN, "swarm flow", keychain)?;
    if !admin_of(&me, company_id) {
        grant_admin(api_url, &me, company_id, keychain)?;
    }
    Ok(board)
}

/// A session of the account whose login Keychain item `service` holds, and who the account is. A
/// missing login is made and stored before the account exists, so a rerun signs in to the same
/// account.
fn sign_in(
    api_url: &str,
    service: &str,
    name: &str,
    keychain: Option<&Path>,
) -> io::Result<(Board, Value)> {
    let login = match keychain_read(service, keychain)? {
        Some(item) => Login::parse(service, &item)?,
        None => {
            let login = Login::new()?;
            store_checked(service, &login.item(), keychain)
                .map_err(|error| step("Keychain", error))?;
            login
        }
    };

    let body = json!({"email": login.email, "password": login.password});
    let cookie = match open_session(api_url, "/api/auth/sign-in/email", &body) {
        Err(error) if HttpStatus::of(&error) == Some(401) => {
            let sign_up = json!({"name": name, "email": login.email, "password": login.password});
            // Paperclip answers 401 both for a wrong password and for no account.
            open_session(api_url, "/api/auth/sign-up/email", &sign_up).map_err(|error| {
                let cause = format!(
                    "sign-in refused the {service} login (its password is wrong, or its account does not exist), and sign-up"
                );
                step(&cause, error)
            })?
        }
        other => other.map_err(|error| step("sign-in", error))?,
    };

    let board = Board::Session(cookie);
    let me = me(api_url, &board).map_err(|error| step("account check", error))?;
    Ok((board, me))
}

fn admin_of(me: &Value, company_id: &str) -> bool {
    me["isInstanceAdmin"] == true
        && me["companyIds"]
            .as_array()
            .is_some_and(|ids| ids.iter().any(|id| id == company_id))
}

/// With the bridge key: make the account an instance admin, and add `company_id` to its companies.
fn grant_admin(
    api_url: &str,
    me: &Value,
    company_id: &str,
    keychain: Option<&Path>,
) -> io::Result<()> {
    let bridge = keychain_read(BRIDGE_KEY, keychain)?.ok_or_else(|| {
        invalid(
            "the swarm-flow account is not an instance admin and member of company_id, and Keychain has no swarm-flow-bridge-key: put Paperclip in local_trusted mode, run paperclip-auth, put it back in authenticated mode, and run paperclip-auth again",
        )
    })?;
    let bridge = Board::Key(bridge);
    let user = path_id(me["userId"].as_str().unwrap_or_default())?;

    let promote = format!("/api/admin/users/{user}/promote-instance-admin");
    board_call(api_url, &bridge, "POST", &promote, None)
        .map_err(|error| step("make the account an instance admin", error))?;

    let mut companies = me["companyIds"].as_array().cloned().unwrap_or_default();
    if !companies.iter().any(|id| id == company_id) {
        companies.push(company_id.into());
    }
    let access = format!("/api/admin/users/{user}/company-access");
    board_call(
        api_url,
        &bridge,
        "PUT",
        &access,
        Some(&json!({"companyIds": companies})),
    )
    .map_err(|error| step("add the account to company_id", error))?;
    Ok(())
}

/// Make, check and store the new key, then revoke the key it replaces, the earlier keys that this
/// command made, and the bridge key. A failure before the store leaves the old key working; a
/// rerun revokes any key that a failed run left. Returns the new key.
fn store_board_key(
    api_url: &str,
    company_id: &str,
    (board, replaced): (Board, Option<String>),
    keychain: Option<&Path>,
) -> io::Result<Board> {
    // Owner decision of 2026-12-04: the key has no expiry. Paperclip's default is 30 days.
    let body = json!({"name": KEY_NAME, "expiresAt": null});
    let (key, key_id) = create_key(api_url, &board, &body)?;
    check_key(api_url, &key, &key_id, company_id)?;
    store_checked(BOARD_KEY, &key, keychain).map_err(|error| step("Keychain", error))?;

    let new = Board::Key(key);
    replaced
        .map_or(Ok(()), |old| revoke(api_url, &new, &old))
        .and_then(|()| revoke_named(api_url, &new, KEY_NAME, &key_id))
        .and_then(|()| drop_bridge(api_url, keychain))
        .map_err(|error| step("revoke old keys (the new key is stored; run again)", error))?;
    Ok(new)
}

/// One JSON call with a board credential; a status outside 2xx is an error.
fn board_call(
    api_url: &str,
    board: &Board,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> io::Result<Value> {
    let key = match board {
        Board::Key(key) => Some(key.as_str()),
        Board::Session(_) | Board::Local => None,
    };
    let client = Client::new(api_url, key, None)?;

    let reply = match board {
        Board::Session(cookie) => {
            client
                .session_request(method, path, body, Some(cookie), admission_deadline())?
                .0
        }
        Board::Key(_) | Board::Local => {
            client.request_until(method, path, body, &[], admission_deadline())?
        }
    };
    reply.require_success()
}

/// A sign-up or sign-in; returns the session cookie.
fn open_session(api_url: &str, path: &str, body: &Value) -> io::Result<String> {
    let (reply, cookies) = Client::new(api_url, None, None)?.session_request(
        "POST",
        path,
        Some(body),
        None,
        admission_deadline(),
    )?;
    reply.require_success()?;

    let cookie = cookies
        .iter()
        .filter_map(|cookie| cookie.split(';').next())
        .map(str::trim)
        .filter(|pair| pair.contains('='))
        .collect::<Vec<_>>()
        .join("; ");
    if cookie.is_empty() {
        return Err(invalid("Paperclip sent no session cookie"));
    }
    Ok(cookie)
}

fn create_key(api_url: &str, board: &Board, body: &Value) -> io::Result<(String, String)> {
    let made = board_call(api_url, board, "POST", "/api/board-api-keys", Some(body))
        .map_err(|error| step("board key", error))?;

    let key = ["token", "key", "apiKey"]
        .into_iter()
        .find_map(|field| made[field].as_str())
        .ok_or_else(|| invalid("board key: Paperclip sent no key"))?;
    let id = made["id"]
        .as_str()
        .ok_or_else(|| invalid("board key: Paperclip sent no key id"))?;
    Ok((key.to_owned(), id.to_owned()))
}

/// The key alone, with no session cookie, must act as an instance admin with access to the Flow
/// company, which the kill switch pauses.
fn check_key(api_url: &str, key: &str, key_id: &str, company_id: &str) -> io::Result<()> {
    let me =
        me(api_url, &Board::Key(key.to_owned())).map_err(|error| step("board key check", error))?;

    if admin_of(&me, company_id) && me["source"] == "board_key" && me["keyId"] == key_id {
        Ok(())
    } else {
        Err(invalid(
            "board key check: the key is not an instance admin key with access to company_id",
        ))
    }
}

fn me(api_url: &str, board: &Board) -> io::Result<Value> {
    board_call(api_url, board, "GET", ME, None)
}

fn key_id_of(api_url: &str, board: &Board) -> io::Result<String> {
    me(api_url, board)?["keyId"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("Paperclip sent no key id"))
}

/// Revoke the caller's active keys named `name`, except `keep`. Keys with other names, such as a
/// person's CLI login, stay.
fn revoke_named(api_url: &str, board: &Board, name: &str, keep: &str) -> io::Result<()> {
    let keys = board_call(api_url, board, "GET", "/api/board-api-keys", None)?;
    let keys = keys
        .as_array()
        .ok_or_else(|| invalid("Paperclip sent no key list"))?;

    for other in keys.iter().filter(|other| other["name"] == name) {
        let id = other["id"].as_str().unwrap_or_default();
        if id != keep {
            revoke(api_url, board, id)?;
        }
    }
    Ok(())
}

fn revoke(api_url: &str, board: &Board, key_id: &str) -> io::Result<()> {
    let path = format!("/api/board-api-keys/{}", path_id(key_id)?);
    board_call(api_url, board, "DELETE", &path, None).map(drop)
}

/// Revoke the bridge key with itself and delete its Keychain item. A bridge that Paperclip no
/// longer accepts is already revoked.
fn drop_bridge(api_url: &str, keychain: Option<&Path>) -> io::Result<()> {
    let Some(bridge) = keychain_read(BRIDGE_KEY, keychain)? else {
        return Ok(());
    };

    let bridge = Board::Key(bridge);
    match key_id_of(api_url, &bridge) {
        Ok(id) => revoke(api_url, &bridge, &id)?,
        Err(error) if HttpStatus::of(&error) == Some(401) => (),
        Err(error) => return Err(error),
    }
    keychain::delete(BRIDGE_KEY, keychain, admission_deadline())
}

fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buffer = vec![0; bytes];
    File::open("/dev/urandom")?.read_exact(&mut buffer)?;
    Ok(buffer.iter().map(|byte| format!("{byte:02x}")).collect())
}
