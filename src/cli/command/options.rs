//! Arguments shared by, or specific to, command groups.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

#[derive(Args)]
pub(crate) struct Json {
    #[arg(long, required = true)]
    json: bool,
}

#[derive(Args)]
pub(crate) struct Revision {
    #[arg(long)]
    pub(crate) revision: String,
}

#[derive(Subcommand)]
pub(crate) enum AdapterCommand {
    Check { name: String },
}

#[derive(Subcommand)]
pub(crate) enum AgentCommand {
    Add { agent_id: String, role: String },
}

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
    New {
        #[arg(value_enum)]
        talk_mode: TalkMode,
        #[arg(long)]
        chair: Option<String>,
    },
    Chair {
        value: String,
    },
    Continue {
        new_id: String,
        old_id: String,
    },
    Branch {
        new_id: String,
        old_id: String,
        chair: Option<String>,
    },
    Archive(SessionIds),
    Unarchive(SessionIds),
}

#[derive(Args)]
pub(crate) struct SessionIds {
    #[arg(required = true, value_parser = parse_session_id)]
    pub(super) ids: Vec<String>,
}

fn parse_session_id(id: &str) -> std::result::Result<String, &'static str> {
    valid_session_id(id).map_err(|_| "swarm: expected a version 7 session id")
}

#[derive(Args)]
pub(crate) struct SetupArgs {
    #[command(subcommand)]
    pub(crate) command: Option<SetupCommand>,
    pub(crate) items: Option<String>,
    #[arg(long, requires = "items", conflicts_with_all = ["yes", "digest"])]
    pub(crate) plan: bool,
    #[arg(long)]
    pub(crate) json: bool,
    #[arg(long, requires = "items", conflicts_with = "digest")]
    pub(crate) yes: bool,
    #[arg(long, requires = "items")]
    pub(crate) digest: Option<String>,
    #[arg(long, requires = "items")]
    pub(crate) cwd: Option<PathBuf>,
    #[arg(long, requires = "items", value_parser = [STANDING, ASK])]
    pub(crate) consent: Option<String>,
    #[arg(long, requires = "items")]
    pub(crate) resume: bool,
    #[arg(long, hide = true, num_args = 0..=1)]
    pub(crate) only: Option<Option<String>>,
}

#[derive(Subcommand)]
pub(crate) enum SetupCommand {
    Status(Json),
}

#[derive(Subcommand)]
pub(crate) enum HooksCommand {
    Status(Json),
    #[command(hide = true)]
    Setup {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
pub(crate) enum ManagedCommand {
    List {
        #[arg(long)]
        json: bool,
    },
    Revert {
        #[arg(required_unless_present = "all")]
        ids: Vec<String>,
        #[arg(long, conflicts_with = "ids")]
        all: bool,
        #[arg(long, conflicts_with = "digest")]
        plan: bool,
        #[arg(long, requires = "plan")]
        json: bool,
        #[arg(long)]
        digest: Option<String>,
    },
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub(crate) enum HudVerb {
    #[value(hide = true)]
    Install,
    Uninstall,
    Restart,
    Status,
}

#[derive(Subcommand)]
pub(crate) enum KeysCommand {
    Set { name: String },
    Remove { name: String },
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct NoticesArgs {
    #[arg(long, required_unless_present = "due")]
    pub(crate) json: bool,
    #[arg(long, requires = "json")]
    pub(crate) inbox: bool,
    #[arg(long, conflicts_with_all = ["json", "inbox"])]
    pub(crate) due: bool,
    #[command(subcommand)]
    pub(crate) command: Option<NoticesCommand>,
}

#[derive(Subcommand)]
pub(crate) enum NoticesCommand {
    Seen {
        #[arg(long)]
        through: Option<i64>,
        #[arg(required = true)]
        sessions: Vec<String>,
    },
    Health(Json),
    Allow(Json),
    Test(Json),
    Settings {
        pane: SettingsPane,
    },
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub(crate) enum SettingsPane {
    Notifications,
    Focus,
}

/// `swarm todo`: the worktree's list of owner asks and agent to-dos (ADR 0183).
#[derive(clap::Args)]
pub(crate) struct TodoArgs {
    /// Act on the list of this worktree, not the current folder's.
    #[arg(long = "in", global = true, value_name = "WORKTREE")]
    pub(crate) dir: Option<std::path::PathBuf>,
    #[command(subcommand)]
    pub(crate) command: TodoCommand,
}

#[derive(Subcommand)]
pub(crate) enum TodoCommand {
    /// Add an item for the owner (`you`) or for agents, and print its id.
    Add {
        #[arg(long = "for", value_enum)]
        side: swarm::todo::Side,
        text: String,
    },
    /// Close an item with the reason the app shows.
    Done { id: u64, reason: String },
    /// Print the items, open ones first, or JSON with `--json`.
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub(crate) enum TaskCommand {
    Land {
        name: Option<String>,
        #[arg(long)]
        merge: bool,
        #[arg(long, conflicts_with = "merge")]
        pr: bool,
        #[arg(long = "skip-review", value_name = "REASON")]
        skip_review: Option<String>,
        #[arg(long)]
        json: bool,
    },
    Drop {
        name: Option<String>,
        #[arg(long)]
        force: bool,
        #[arg(long)]
        json: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Sweep {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct RolesArgs {
    #[arg(long, required = true)]
    json: bool,
    #[command(subcommand)]
    pub(super) command: Option<RolesCommand>,
}

#[derive(Subcommand)]
pub(crate) enum RolesCommand {
    Get {
        role: String,
        #[arg(long, value_enum)]
        provider: Option<Provider>,
    },
    Check(Json),
    Save {
        #[command(flatten)]
        revision: Revision,
        profile: String,
    },
    New {
        #[command(flatten)]
        revision: Revision,
        name: String,
    },
    Rename {
        #[command(flatten)]
        revision: Revision,
        old: String,
        new: String,
    },
    Copy {
        #[command(flatten)]
        revision: Revision,
        from: String,
        to: String,
    },
    Delete {
        #[command(flatten)]
        revision: Revision,
        name: String,
    },
    Reset(Revision),
    SetMinUsage {
        #[command(flatten)]
        revision: Revision,
        #[arg(allow_negative_numbers = true, value_parser = parse_pct)]
        pct: i64,
    },
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct AccountsArgs {
    #[arg(long, required = true, value_enum)]
    pub(super) provider: Option<Provider>,
    #[arg(long, required = true)]
    json: bool,
    #[command(subcommand)]
    pub(super) command: Option<AccountsCommand>,
}

#[derive(Subcommand)]
pub(crate) enum AccountsCommand {
    Login(AccountLogin),
    Pick(AccountPickArgs),
    Reset {
        #[command(flatten)]
        revision: Revision,
        #[command(flatten)]
        json: Json,
    },
}

#[derive(Args)]
pub(crate) struct AccountLogin {
    #[arg(long, value_parser = parse_account_provider)]
    pub(crate) provider: Provider,
    #[arg(long)]
    pub(crate) name: String,
    #[command(flatten)]
    pub(crate) revision: Revision,
    #[command(flatten)]
    json: Json,
    #[arg(long)]
    pub(crate) cwd: Option<PathBuf>,
}

#[derive(Args)]
pub(crate) struct AccountPickArgs {
    #[arg(long, value_parser = parse_account_provider)]
    pub(crate) provider: Provider,
    #[arg(long, conflicts_with_all = ["session", "last"])]
    pub(crate) account: Option<String>,
    /// Leave this account out of the automatic pick; repeat for more.
    #[arg(long = "skip", conflicts_with_all = ["account", "session", "last"])]
    pub(crate) skip: Vec<String>,
    #[arg(long, conflicts_with = "last")]
    pub(crate) session: Option<String>,
    #[arg(long)]
    pub(crate) last: bool,
    #[arg(long, requires = "last")]
    pub(crate) all: bool,
    #[arg(long)]
    pub(crate) model: Option<String>,
    #[command(flatten)]
    json: Json,
}

#[derive(Args)]
pub(crate) struct UsageArgs {
    #[arg(long, required_unless_present = "format", conflicts_with = "format")]
    json: bool,
    #[arg(long, requires = "provider")]
    refresh: bool,
    #[arg(long, requires = "refresh", value_parser = parse_usage_provider)]
    pub(super) provider: Option<Provider>,
    #[arg(long)]
    pub(super) format: Option<String>,
}

#[derive(Args)]
#[command(args_override_self = true)]
pub(crate) struct LaunchArgs {
    #[command(flatten)]
    options: LaunchOptions,
    #[arg(last = true)]
    extra: Vec<String>,
    #[arg(long)]
    force: bool,
    #[arg(long, conflicts_with_all = ["provider", "extra"])]
    resume: bool,
    #[arg(long = swarm::bus::CLI_DEFAULT_MODEL_FLAG.trim_start_matches("--"), requires = "provider", conflicts_with_all = ["resume", "force", "extra", "model"])]
    cli_default: bool,
}

impl LaunchArgs {
    pub(super) fn into_launch(self) -> Result<(LaunchOptions, LaunchMode)> {
        let LaunchArgs {
            options,
            extra,
            force,
            resume,
            cli_default,
        } = self;
        let mode = if resume {
            if options.agent_id != "orchestrator" {
                return Err(
                    "swarm: --resume takes the chair and its own provider, with no extra args"
                        .into(),
                );
            }
            LaunchMode::Resume
        } else if cli_default {
            if options.agent_id != "orchestrator" || options.role != "chat" {
                return Err(format!(
                    "swarm: {} takes the chat chair",
                    swarm::bus::CLI_DEFAULT_MODEL_FLAG
                )
                .into());
            }
            LaunchMode::CliDefault
        } else {
            LaunchMode::Fresh { force, extra }
        };
        Ok((options, mode))
    }
}

pub(crate) enum LaunchMode {
    Fresh { force: bool, extra: Vec<String> },
    Resume,
    CliDefault,
}

#[derive(Clone)]
pub(crate) enum AccountPick {
    Auto,
    Named(String),
}

impl AccountPick {
    fn parse(name: &str) -> std::result::Result<Self, std::convert::Infallible> {
        Ok(if name == "auto" {
            Self::Auto
        } else {
            Self::Named(name.into())
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Auto => "auto",
            Self::Named(name) => name,
        }
    }
}

#[derive(Args)]
pub(crate) struct LaunchOptions {
    pub(crate) agent_id: String,
    pub(crate) role: String,
    #[arg(long, hide = true, requires_all = ["provider", "model", "effort", "cwd", "failed_at", "failed_seq", "failed_log_sha256"], conflicts_with_all = ["force", "resume", "cli_default", "extra"])]
    pub(crate) replace_failed_pane: Option<String>,
    #[arg(long, hide = true, requires = "replace_failed_pane")]
    pub(crate) failed_at: Option<i64>, // Unix seconds.
    #[arg(long, hide = true, requires = "replace_failed_pane")]
    #[arg(allow_negative_numbers = true)]
    pub(crate) failed_seq: Option<i64>, // Last message sequence, or -1 if none.
    #[arg(long, hide = true, requires = "replace_failed_pane")]
    pub(crate) failed_log_sha256: Option<String>, // "absent" if no transcript.
    #[arg(long, hide = true, requires = "replace_failed_pane")]
    pub(crate) failed_detail_sha256: Option<String>, // Omit only for a live warning.

    #[arg(long, value_enum)]
    pub(crate) provider: Option<Provider>,
    #[arg(long)]
    pub(crate) model: Option<String>,
    #[arg(long)]
    pub(crate) effort: Option<String>,
    #[arg(long, default_value = "auto", value_parser = AccountPick::parse)]
    pub(crate) account: AccountPick,
    #[arg(long)]
    pub(crate) cwd: Option<PathBuf>,
    #[arg(long = swarm::bus::AUTOMATED_FLAG.trim_start_matches("--"), hide = true)]
    pub(crate) automated: bool,
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub(crate) enum TrustMaintenance {
    ScheduleUpgrade,
    Upgrade,
    UiExit,
}

fn parse_pct(value: &str) -> std::result::Result<i64, &'static str> {
    value
        .parse()
        .map_err(|_| "swarm: min_usage_left_pct must be 0 to 100.")
}

pub(super) fn parse_account_provider(name: &str) -> std::result::Result<Provider, String> {
    let provider = name.parse::<Provider>()?;
    provider
        .has_accounts()
        .then_some(provider)
        .ok_or_else(|| "requires claude or codex".into())
}

pub(super) fn parse_usage_provider(name: &str) -> std::result::Result<Provider, String> {
    let provider = name.parse::<Provider>()?;
    matches!(provider, Provider::Claude | Provider::Codex | Provider::Agy)
        .then_some(provider)
        .ok_or_else(|| "requires claude, codex, or agy".into())
}

#[derive(Subcommand)]
pub(crate) enum BoardCommand {
    #[command(args_override_self = true)]
    Post {
        post_kind: String,
        #[command(flatten)]
        flags: BoardFlags,
    },
    #[command(args_override_self = true)]
    Answer {
        #[command(flatten)]
        flags: BoardFlags,
    },
    #[command(args_override_self = true)]
    Read {
        #[command(flatten)]
        flags: BoardFlags,
    },
    Relink {
        old_project_id: String,
    },
}

#[derive(Args)]
pub(crate) struct BoardFlags {
    #[arg(long)]
    pub(crate) subject: Option<String>,
    #[arg(long)]
    pub(crate) to: Option<String>,
    #[arg(long)]
    pub(crate) work: Option<String>,
    #[arg(long, allow_negative_numbers = true)]
    pub(crate) lease: Option<i64>,
    #[arg(long, allow_negative_numbers = true)]
    pub(crate) generation: Option<i64>,
    #[arg(long, value_parser = post_number)]
    pub(crate) reply_to: Option<i64>,
    #[arg(long, value_parser = post_number)]
    pub(crate) supersedes: Option<i64>,
    #[arg(long = "source")]
    pub(crate) sources: Vec<String>,
    #[arg(long)]
    pub(crate) needs_owner: bool,
    #[arg(long)]
    pub(crate) relayed: bool,
    #[arg(long)]
    pub(crate) idem: Option<String>,
    #[arg(long)]
    pub(crate) kind: Option<String>,
    #[arg(long)]
    pub(crate) all: bool,
    #[arg(long)]
    pub(crate) json: bool,
    #[arg(value_parser = post_number)]
    pub(crate) target: Option<i64>,
}

#[cfg(feature = "serve")]
#[derive(Args, Default)]
#[command(args_override_self = true)]
pub(crate) struct ServerArgs {
    #[arg(long)]
    pub(crate) port: Option<u16>,
    #[arg(long)]
    pub(crate) assets: Option<PathBuf>,
    #[arg(long)]
    pub(crate) dev_origin: Option<String>,
}

#[cfg(feature = "serve")]
#[derive(Args, Default)]
#[command(args_conflicts_with_subcommands = true)]
pub(crate) struct UiArgs {
    #[command(subcommand)]
    pub(crate) command: Option<UiCommand>,
    #[arg(long)]
    pub(crate) foreground: bool,
    #[command(flatten)]
    pub(crate) server: ServerArgs,
}

#[cfg(feature = "serve")]
#[derive(Subcommand)]
pub(crate) enum UiCommand {
    Stop,
}

#[cfg(feature = "serve")]
#[derive(Args, Debug, PartialEq)]
#[command(args_conflicts_with_subcommands = true, args_override_self = true)]
pub(crate) struct PagesArgs {
    #[command(subcommand)]
    pub(crate) command: Option<PagesCommand>,
    #[arg(long)]
    pub(crate) foreground: bool,
    #[arg(long, requires = "foreground", value_parser = clap::value_parser!(u16).range(1..))]
    pub(crate) port: Option<u16>,
    #[arg(long = "id", requires = "foreground")]
    pub(crate) ids: Vec<String>,
}

#[cfg(feature = "serve")]
#[derive(Subcommand, Debug, PartialEq)]
pub(crate) enum PagesCommand {
    Publish {
        folder: PathBuf,
        #[arg(long)]
        slug: Option<String>,
    },
    Stop,
}
