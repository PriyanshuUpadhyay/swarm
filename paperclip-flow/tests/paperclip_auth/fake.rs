//! A Paperclip 2026.1117.0 stand-in for the routes that `flow-watchdog paperclip-auth` calls.

use super::common;
use serde_json::{Value, json};
use std::{
    io::BufReader,
    net::{SocketAddr, TcpListener},
    sync::{Arc, Mutex},
    thread,
};

pub const COMPANY: &str = "4f29ab0d-0000-4000-8000-000000000001";
pub const LOCAL_BOARD: usize = 0;
const SESSION: &str = "better-auth.session_token=session-";

/// The n-th board key the fake makes. Its `+`, `/` and `=` check that base64 text can be stored.
pub fn key(n: usize) -> String {
    format!("pcp_board_made+up/key={n}")
}

fn key_id(n: usize) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

fn user_id(user: usize) -> String {
    if user == LOCAL_BOARD {
        "local-board".to_owned()
    } else {
        format!("user-{user}")
    }
}

/// The ID of a user's membership; one per user, as each user here has one company at most.
fn member_id(user: usize) -> String {
    format!("00000000-0000-4000-9000-{user:012}")
}

pub struct User {
    pub email: String,
    pub password: String,
    pub admin: bool,
    pub companies: Vec<String>,
    /// The membership role in each of `companies`; Paperclip gives `operator` on company access.
    pub role: &'static str,
}

pub struct Key {
    pub user: usize,
    pub name: String,
    pub revoked: bool,
}

#[derive(Default)]
pub struct Fake {
    pub mode: &'static str,
    pub calls: Vec<String>,
    pub users: Vec<User>,
    pub keys: Vec<Key>,
}

impl Fake {
    fn user_number(&self, id: &str) -> usize {
        (0..self.users.len()).find(|&n| user_id(n) == id).unwrap()
    }

    /// A new active key of `user`; returns its number.
    pub fn push_key(&mut self, user: usize, name: &str) -> usize {
        self.keys.push(Key {
            user,
            name: name.to_owned(),
            revoked: false,
        });
        self.keys.len()
    }
}

pub type Shared = Arc<Mutex<Fake>>;

/// A Paperclip 2026.1117.0 stand-in for the routes that paperclip-auth calls. `local-board` is an
/// instance admin and a member of the company, as a `local_trusted` start makes it.
pub fn fake_paperclip(mode: &'static str) -> (SocketAddr, Shared) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let local_board = User {
        email: "local@paperclip.local".to_owned(),
        password: String::new(),
        admin: true,
        companies: vec![COMPANY.to_owned()],
        role: "owner",
    };

    let shared = Arc::new(Mutex::new(Fake {
        mode,
        users: vec![local_board],
        ..Fake::default()
    }));
    let state = shared.clone();

    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let (start, headers, body) =
                common::read_http_request(&mut BufReader::new(stream.try_clone().unwrap()));
            let target = start.split(' ').take(2).collect::<Vec<_>>().join(" ");
            let body = serde_json::from_slice(&body).unwrap_or(Value::Null);

            let mut fake = state.lock().unwrap();
            fake.calls.push(target.clone());
            let (status, cookie, reply) = answer(&mut fake, address, &target, &headers, &body);

            let headers = format!("Content-Type: application/json\r\n{cookie}");
            let _ = common::write_http_response(&mut stream, status, &headers, &reply.to_string());
        }
    });

    (address, shared)
}

/// Who calls: `(user, key)`, with the key's number for a bearer.
fn actor(fake: &Fake, address: SocketAddr, headers: &[String]) -> Option<(usize, Option<usize>)> {
    let has = |text: &str| headers.iter().any(|line| line == text);
    let bearer = (1..=fake.keys.len())
        .find(|&n| has(&format!("Authorization: Bearer {}", key(n))))
        .filter(|&n| !fake.keys[n - 1].revoked);
    let session = (1..fake.users.len()).find(|&user| {
        has(&format!("Origin: http://{address}")) && has(&format!("Cookie: {SESSION}{user}"))
    });

    match (bearer, session) {
        (Some(n), _) => Some((fake.keys[n - 1].user, Some(n))),
        (None, Some(user)) => Some((user, None)),
        _ if fake.mode == "local_trusted"
            && !headers.iter().any(|h| h.starts_with("Authorization")) =>
        {
            Some((LOCAL_BOARD, None))
        }
        _ => None,
    }
}

fn answer(
    fake: &mut Fake,
    address: SocketAddr,
    target: &str,
    headers: &[String],
    body: &Value,
) -> (&'static str, String, Value) {
    let ok = |reply: Value| ("200 OK", String::new(), reply);
    let session = |user: usize| {
        let cookie = format!("Set-Cookie: {SESSION}{user}; Path=/; HttpOnly\r\n");
        ("200 OK", cookie, json!({"user": {"id": user_id(user)}}))
    };
    let email = body["email"].as_str().unwrap_or_default().to_owned();
    let password = body["password"].as_str().unwrap_or_default().to_owned();
    let found = fake.users.iter().position(|user| user.email == email);

    if target == "GET /api/health" {
        return ok(json!({"deploymentMode": fake.mode}));
    }

    if fake.mode == "authenticated" {
        match target {
            "POST /api/auth/sign-up/email" if found.is_none() => {
                fake.users.push(User {
                    email,
                    password,
                    admin: false,
                    companies: Vec::new(),
                    role: "operator",
                });
                return session(fake.users.len() - 1);
            }

            "POST /api/auth/sign-in/email" => {
                return match found.filter(|&user| fake.users[user].password == password) {
                    Some(user) if user != LOCAL_BOARD => session(user),
                    _ => ("401 Unauthorized", String::new(), json!({})),
                };
            }
            _ => (),
        }
    }

    let Some((user, bearer)) = actor(fake, address, headers) else {
        return (
            "401 Unauthorized",
            String::new(),
            json!({"error": "unauthorized"}),
        );
    };
    let admin = fake.users[user].admin;
    let parts = target.split(['/', ' ']).collect::<Vec<_>>();

    match parts.as_slice() {
        ["POST", "", "api", "board-api-keys"] => {
            let n = fake.push_key(user, body["name"].as_str().unwrap());
            let made = json!({"id": key_id(n), "token": key(n), "expiresAt": body["expiresAt"]});
            ("201 Created", String::new(), made)
        }

        ["GET", "", "api", "board-api-keys"] => {
            let active = (1..=fake.keys.len())
                .filter(|&n| fake.keys[n - 1].user == user && !fake.keys[n - 1].revoked);
            ok(active
                .map(|n| json!({"id": key_id(n), "name": fake.keys[n - 1].name}))
                .collect())
        }

        ["DELETE", "", "api", "board-api-keys", id] => {
            let n = (1..=fake.keys.len()).find(|&n| key_id(n) == *id).unwrap();
            assert_eq!(fake.keys[n - 1].user, user, "a key of another user");
            fake.keys[n - 1].revoked = true;
            ok(json!({"ok": true}))
        }

        ["GET", "", "api", "cli-auth", "me"] => {
            let me = &fake.users[user];
            let memberships = me.companies.iter().map(|company| {
                json!({"companyId": company, "membershipRole": me.role, "status": "active"})
            });
            ok(json!({
                "userId": user_id(user), "user": {"email": me.email},
                "isInstanceAdmin": me.admin, "companyIds": me.companies,
                "memberships": memberships.collect::<Vec<_>>(),
                "source": if bearer.is_some() { "board_key" } else { "session" },
                "keyId": bearer.map(key_id),
            }))
        }

        ["POST", .., "users", id, "promote-instance-admin"] if admin => {
            let target = fake.user_number(id);
            fake.users[target].admin = true;
            ("201 Created", String::new(), json!({}))
        }
        ["PUT", .., "users", id, "company-access"] if admin => {
            let target = fake.user_number(id);
            let companies = body["companyIds"].as_array().unwrap();
            fake.users[target].companies = companies
                .iter()
                .map(|id| id.as_str().unwrap().to_owned())
                .collect();
            ok(json!([]))
        }

        ["GET", "", "api", "companies", company, "members"] if admin => {
            let members = (0..fake.users.len())
                .filter(|&n| fake.users[n].companies.iter().any(|c| c == company))
                .map(|n| json!({"id": member_id(n), "principalId": user_id(n)}));
            ok(json!({"members": members.collect::<Vec<_>>()}))
        }
        ["PATCH", "", "api", "companies", _, "members", id] if admin => {
            let target = (0..fake.users.len())
                .find(|&n| member_id(n) == *id)
                .unwrap();
            fake.users[target].role = if body["membershipRole"] == "viewer" {
                "viewer"
            } else {
                "operator"
            };
            ok(json!({}))
        }

        _ => (
            "403 Forbidden",
            String::new(),
            json!({"error": "forbidden"}),
        ),
    }
}
