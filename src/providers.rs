//! The agent CLIs swarm can launch, and what each one accepts. This module is the only place that
//! names a provider in launch metadata (ids, models, efforts, login); other code matches on
//! `Provider` so a new variant shows those places. Provider-native file and plugin protocols
//! keep their own names at their boundaries.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::str_enum;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The claude account names that `swarm accounts pick` reads.
const CLAUDE_ACCOUNT_ENV: [&str; 3] = [
    "CLAUDE_CONFIG_DIR",
    "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    "AGENT_PROFILE_LABEL",
];
/// The claude account name that holds an account's login storage folder, which
/// `Provider::launch_env` writes and `swarm accounts pick` reads back: the list's second entry.
pub const CLAUDE_STORAGE_ENV: &str = CLAUDE_ACCOUNT_ENV[1];
/// pi gets a Claude account for claude-bridge and a Codex one for openai-codex.
const PI_ACCOUNT_ENV: [&str; CLAUDE_ACCOUNT_ENV.len() + 2] = {
    let mut keys = [""; CLAUDE_ACCOUNT_ENV.len() + 2];
    let mut index = 0;
    while index < CLAUDE_ACCOUNT_ENV.len() {
        keys[index] = CLAUDE_ACCOUNT_ENV[index];
        index += 1;
    }
    keys[index] = "PI_CODEX_HOME";
    keys[index + 1] = "PI_CODEX_PROFILE";
    keys
};

str_enum::str_enum!(
    #[derive(clap::ValueEnum)]
    pub enum Provider {
        Claude = "claude",
        Codex = "codex",
        Agy = "agy",
        Pi = "pi",
    }
);

/// A provider name read from a record. Unknown names keep their original spelling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum StoredProvider {
    Known(Provider),
    Other(String),
}

impl StoredProvider {
    pub fn parse(name: String) -> Self {
        match Provider::parse(&name) {
            Some(provider) => Self::Known(provider),
            None => Self::Other(name),
        }
    }

    pub fn known(&self) -> Option<Provider> {
        match self {
            Self::Known(provider) => Some(*provider),
            Self::Other(_) => None,
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Known(provider) => provider.id(),
            Self::Other(name) => name,
        }
    }
}

impl<'de> Deserialize<'de> for StoredProvider {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::parse)
    }
}

impl From<Provider> for StoredProvider {
    fn from(provider: Provider) -> Self {
        Self::Known(provider)
    }
}

/// One flag a provider takes beside model and effort, as a profile runner field.
#[derive(Debug, Serialize)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    /// The values the CLI help listed on 2026-09-30. A hint for the app's picker, not a gate:
    /// the CLIs add and drop values between releases.
    pub values: &'static [&'static str],
    pub default: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Info {
    pub id: &'static str,
    pub label: &'static str,
    pub efforts: &'static [&'static str],
    pub default_effort: &'static str,
    pub accounts: bool,
    pub fields: &'static [Field],
}

#[derive(Debug, Serialize)]
pub struct InfoList {
    pub providers: Vec<Info>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    /// The efforts this model takes, when the CLI says; else the provider's list applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub efforts: Option<Vec<String>>,
    /// A short line on what the model is for, when the CLI or the alias list gives one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The level the CLI picks for this model, when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct ModelList {
    pub provider: Provider,
    pub models: Vec<Model>,
}

const CLAUDE_FIELDS: &[Field] = &[Field {
    name: "permission",
    label: "Permission",
    values: &[
        "acceptEdits",
        "auto",
        "bypassPermissions",
        "manual",
        "dontAsk",
        "plan",
    ],
    default: "auto",
}];

const CODEX_FIELDS: &[Field] = &[
    Field {
        name: "sandbox",
        label: "Sandbox",
        values: &["read-only", "workspace-write", "danger-full-access"],
        default: "workspace-write",
    },
    Field {
        name: "approval",
        label: "Approval",
        values: &["on-request", "never"],
        default: "never",
    },
];

const AGY_FIELDS: &[Field] = &[Field {
    name: "permission",
    label: "Permission",
    values: &["skip", "accept-edits", "plan"],
    default: "skip",
}];

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::Claude,
        Provider::Codex,
        Provider::Agy,
        Provider::Pi,
    ];

    /// The provider's id is also the name of its CLI on PATH.
    pub fn id(self) -> &'static str {
        self.as_str()
    }

    pub fn info(self) -> Info {
        let (label, efforts, fields): (_, &'static [&'static str], _) = match self {
            Provider::Claude => (
                "Claude",
                &["low", "medium", "high", "xhigh", "max"],
                CLAUDE_FIELDS,
            ),
            Provider::Codex => (
                "Codex",
                &["low", "medium", "high", "xhigh", "max", "ultra"],
                CODEX_FIELDS,
            ),
            Provider::Agy => ("AGY", &["low", "medium", "high", "max"], AGY_FIELDS),
            // pi's `--thinking` levels.
            Provider::Pi => (
                "Pi",
                &["off", "minimal", "low", "medium", "high", "xhigh", "max"],
                &[],
            ),
        };
        Info {
            id: self.id(),
            label,
            efforts,
            default_effort: "medium",
            accounts: self.has_accounts(),
            fields,
        }
    }

    /// AGY and pi have no native account adapter and use their CLI login.
    pub fn has_accounts(self) -> bool {
        !matches!(self, Provider::Agy | Provider::Pi)
    }

    /// The CLI whose accounts a launch on `model` uses. pi's claude-bridge starts `claude` with
    /// pi's environment, so a Claude account applies to it. pi's openai-codex reads the Codex
    /// account that `PI_CODEX_HOME` names (`pi_codex_env`).
    pub fn account_provider(self, model: &str) -> Option<Provider> {
        match self {
            Provider::Pi => match pi_provider(model).as_deref() {
                Some("claude-bridge") => Some(Provider::Claude),
                Some("openai-codex") => Some(Provider::Codex),
                _ => None,
            },
            Self::Claude | Self::Codex => Some(self),
            Self::Agy => None,
        }
    }

    pub fn login_argv(self) -> Option<&'static [&'static str]> {
        match self {
            Provider::Codex => Some(&["codex", "login"]),
            Provider::Claude => Some(&["claude", "auth", "login"]),
            Provider::Agy | Provider::Pi => None,
        }
    }

    /// Clear inherited keys before applying an account, including the native default.
    pub fn account_env_keys(self) -> &'static [&'static str] {
        match self {
            Provider::Claude => &CLAUDE_ACCOUNT_ENV,
            Provider::Pi => &PI_ACCOUNT_ENV,
            Provider::Codex => &["CODEX_HOME"],
            Provider::Agy => &[],
        }
    }

    /// The account variables of a chat launch. It never sets `CLAUDE_CONFIG_DIR`: each Claude
    /// account uses the owner's one config folder and differs only in its login storage.
    pub fn launch_env(self, name: &str, dir: &str) -> BTreeMap<String, String> {
        match self {
            Provider::Claude => {
                secure_storage_dir(dir, name).map_or_else(BTreeMap::new, |storage| {
                    BTreeMap::from([
                        ("AGENT_PROFILE_LABEL".into(), name.into()),
                        (CLAUDE_STORAGE_ENV.into(), storage),
                    ])
                })
            }
            Provider::Codex => BTreeMap::from([("CODEX_HOME".into(), dir.into())]),
            Provider::Agy | Provider::Pi => BTreeMap::new(),
        }
    }

    /// Only for `claude auth status` and `claude auth login`, which find a login by
    /// `CLAUDE_CONFIG_DIR`. Never give this to a chat launch.
    pub fn identity_env(self, name: &str, dir: &str) -> BTreeMap<String, String> {
        let mut env = self.launch_env(name, dir);
        if self == Provider::Claude && !matches!(name, "default" | crate::orca::SYSTEM) {
            env.insert("CLAUDE_CONFIG_DIR".into(), dir.into());
        }
        env
    }

    /// The models the provider's CLI lists. `run` runs a CLI and returns its stdout. Claude has no
    /// list command, so it gets its documented aliases.
    pub fn models(
        self,
        run: impl Fn(&str, &[&str]) -> Result<String, String>,
    ) -> Result<Vec<Model>, String> {
        match self {
            Provider::Claude => Ok(claude_models()),
            Provider::Codex => codex_models(run("codex", &["debug", "models"])?.as_bytes()),
            Provider::Agy => Ok(agy_models(&run("agy", &["models"])?)),
            Provider::Pi => {
                // `pi --list-models` is a full pi start (about 1 s); the list is kept while pi's
                // settings, auth, models, and extension files are unchanged (commands::saved).
                let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
                let env = BTreeMap::new();
                if let Some(saved) = crate::commands::saved::load("models", self, &env, &cwd) {
                    return Ok(saved);
                }
                let models = pi_models(&run("pi", &["--list-models"])?);
                if !models.is_empty() {
                    crate::commands::saved::save("models", self, &env, &cwd, &models);
                }
                Ok(models)
            }
        }
    }

    /// The Claude binary on PATH, for `model_known`, because full ids such as `claude-opus-5-5`
    /// are not in Claude's alias list. None when no `claude` file is on PATH.
    pub fn claude_catalog() -> Option<Vec<u8>> {
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|dir| dir.join("claude"))
            .find(|path| path.is_file())
            .and_then(|path| std::fs::read(path).ok())
    }

    /// `catalog` is the Claude binary itself, where every model id and alias sits as a quoted
    /// string.
    pub fn model_known(catalog: &[u8], model: &str) -> bool {
        let quoted = format!("\"{model}\"");
        catalog
            .windows(quoted.len())
            .any(|window| window == quoted.as_bytes())
    }

    /// Provider flags the role owns; a caller's extra args may not set them.
    pub fn owned_flags(self) -> &'static [&'static str] {
        match self {
            Provider::Codex => &[
                "-m",
                "--model",
                "-s",
                "--sandbox",
                "-a",
                "--ask-for-approval",
            ],
            // Preserve the fixed log id, the launch's extension set, and the configured skills.
            Provider::Pi => &[
                "--extension",
                "-e",
                "--no-skills",
                "-ns",
                "--model",
                "--provider",
                "--thinking",
                "--session-id",
                "--session",
                "--session-dir",
                "--no-session",
                "--continue",
                "-c",
                "--resume",
                "-r",
                "--fork",
            ],
            Provider::Claude | Provider::Agy => &[
                "--model",
                "--effort",
                "--permission-mode",
                "--mode",
                "--dangerously-skip-permissions",
                "--yolo",
            ],
        }
    }

    /// Owned flags that `launch --force` still refuses: the model and effort, which launch stores
    /// and takes as `--model`/`--effort`, and pi's session flags, which carry its fixed log id.
    pub fn locked_flags(self) -> &'static [&'static str] {
        match self {
            Provider::Codex => &["-m", "--model"],
            Provider::Pi => &[
                "--model",
                "--provider",
                "--thinking",
                "--session-id",
                "--session",
                "--session-dir",
                "--no-session",
                "--continue",
                "-c",
                "--resume",
                "-r",
                "--fork",
            ],
            Provider::Claude | Provider::Agy => &["--model", "--effort"],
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

pub fn info_list() -> InfoList {
    InfoList {
        providers: Provider::ALL.into_iter().map(Provider::info).collect(),
    }
}

fn claude_models() -> Vec<Model> {
    [
        ("default", "the account's default"),
        ("sonnet", "fast, most work"),
        ("opus", "deepest"),
        ("haiku", "quickest"),
        ("fable", "own usage limit"),
        ("best", "most capable, now Fable"),
        ("sonnet[1m]", "Sonnet, 1M context"),
        ("opus[1m]", "Opus, 1M context"),
        ("opusplan", "Opus plans, Sonnet builds"),
    ]
    .into_iter()
    .map(|(id, note)| Model {
        id: id.into(),
        label: id.into(),
        efforts: None,
        note: Some(note.into()),
        default_effort: None,
    })
    .collect()
}

fn codex_models(json: &[u8]) -> Result<Vec<Model>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(json).map_err(|error| format!("codex model JSON: {error}"))?;
    let rows = value["models"]
        .as_array()
        .ok_or("codex model JSON has no models")?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            if row["visibility"] == "hide" {
                return None;
            }
            let id = row["slug"].as_str()?;
            let label = row["display_name"].as_str().unwrap_or(id);
            let efforts = row["supported_reasoning_levels"].as_array().map(|levels| {
                levels
                    .iter()
                    .filter_map(|level| level["effort"].as_str().map(str::to_string))
                    .collect()
            });
            // An empty string is no value, so the field stays absent.
            let text = |key: &str| {
                row[key]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            Some(Model {
                id: id.into(),
                label: label.into(),
                efforts,
                note: text("description"),
                default_effort: text("default_reasoning_level"),
            })
        })
        .collect())
}

fn agy_models(output: &str) -> Vec<Model> {
    output
        .lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            (!id.is_empty() && !label.is_empty()).then(|| Model {
                id: id.into(),
                label: label.into(),
                efforts: (!crate::bus::agy_takes_effort(id)).then(Vec::new),
                note: None,
                default_effort: None,
            })
        })
        .collect()
}

#[path = "providers/pi_run.rs"]
mod pi_run;

/// The pi provider a launch on `model` runs, as pi chooses it: the model's prefix, or for
/// `default`, which passes no `--model`, the default of pi's settings. A bare model id, which pi
/// searches for, names none.
fn pi_provider(model: &str) -> Option<String> {
    let model = (model != "default").then_some(model);
    match pi_run::pi_provider(model, pi_settings) {
        Some(pi_run::PiProvider::Named(provider)) => Some(provider),
        _ => None,
    }
}

/// The variables that give pi's openai-codex the Codex account `name` in `home`. The owner's pi
/// extension `codex-profile.ts` reads them; pi without it keeps its own login.
pub fn pi_codex_env(name: &str, home: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("PI_CODEX_HOME".into(), home.into()),
        ("PI_CODEX_PROFILE".into(), name.into()),
    ])
}

/// pi's `default` as the `provider/model` its settings name, so a launch records which login it
/// runs on. None when the settings name no provider and model.
pub fn pi_default_model() -> Option<String> {
    let settings = pi_settings()?;
    let (provider, model) = (
        settings["defaultProvider"].as_str()?,
        settings["defaultModel"].as_str()?,
    );
    Some(format!("{provider}/{model}"))
}

/// The session id in Pi's `<timestamp>_<id>.jsonl` file name.
pub fn pi_file_id(path: &std::path::Path) -> Option<&str> {
    let stem = path.file_name()?.to_str()?.strip_suffix(".jsonl")?;
    stem.rsplit_once('_').map(|(_, id)| id)
}

/// The Pi user configuration directory, including its installed packages.
pub fn pi_agent_dir(home: &std::path::Path) -> std::path::PathBuf {
    match std::env::var_os("PI_CODING_AGENT_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => {
            let dir = std::path::PathBuf::from(dir);
            match dir.strip_prefix("~") {
                Ok(relative) => home.join(relative),
                Err(_) => dir,
            }
        }
        None => home.join(".pi/agent"),
    }
}

fn pi_settings() -> Option<serde_json::Value> {
    let home = std::env::home_dir()?;
    let dir = pi_agent_dir(&home);
    serde_json::from_slice(&std::fs::read(dir.join("settings.json")).ok()?).ok()
}

/// The table of `pi --list-models`: a header row, then `provider model context ...` rows.
fn pi_models(output: &str) -> Vec<Model> {
    output
        .lines()
        .skip_while(|line| !line.starts_with("provider "))
        .skip(1)
        .filter_map(|line| {
            let mut columns = line.split_whitespace();
            let (provider, model) = (columns.next()?, columns.next()?);
            Some(Model {
                id: format!("{provider}/{model}"),
                label: format!("{model} ({provider})"),
                efforts: None,
                note: None,
                default_effort: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
