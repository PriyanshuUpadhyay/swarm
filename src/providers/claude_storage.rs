// Where a Claude account keeps its login: the storage folder and its Keychain service.
use super::Provider;
use sha2::{Digest, Sha256};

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

/// The default uses the native Keychain item; existing named homes keep their legacy item.
pub fn secure_storage_dir(home: &str, name: &str) -> Option<String> {
    // The CLI's own home keeps its login under the plain Keychain service.
    if matches!(name, "default" | crate::orca::SYSTEM) {
        return None;
    }

    // An Orca Claude account is its own home: Keychain service `Claude Code-credentials-` and the
    // first 8 hex digits of the home's SHA-256.
    if name == "current"
        || std::path::Path::new(home).starts_with(crate::orca::user_data().join("claude-profiles"))
        || crate::paths::root_dir().is_ok_and(|root| {
            let root = std::fs::canonicalize(&root).unwrap_or(root);
            std::path::Path::new(home)
                .starts_with(crate::accounts::accounts_dir(&root, Provider::Claude))
        })
    {
        return Some(home.into());
    }

    Some(
        std::path::PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
            .join(format!(".claude-{name}"))
            .to_string_lossy()
            .into_owned(),
    )
}
