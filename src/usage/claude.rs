// The Keychain service of a Claude login, which swarm prints for `swarm accounts pick`.
use super::*;

/// The Keychain service that holds a claude account's login. `swarm accounts pick` prints it,
/// so flow-wrap reads the login without its own copy of this rule.
pub fn claude_keychain_service(secure_storage: Option<&str>) -> String {
    match secure_storage {
        None => "Claude Code-credentials".into(),
        Some(path) => {
            let hash = Sha256::digest(path.as_bytes());
            format!(
                "Claude Code-credentials-{:02x}{:02x}{:02x}{:02x}",
                hash[0], hash[1], hash[2], hash[3]
            )
        }
    }
}
