//! The shell interface. Parse flags here; leave session and owner checks to the handlers.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

mod options;
mod run;
pub(crate) use options::*;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Parser)]
#[command(name = "swarm", about, version = concat!(env!("CARGO_PKG_VERSION"), " ", env!("SWARM_BUILD_COMMIT"), " ", env!("SWARM_BUILD_BRANCH")), disable_help_subcommand = true)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    Init,
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Setup(SetupArgs),
    #[command(subcommand)]
    Hooks(HooksCommand),
    #[command(subcommand)]
    Managed(ManagedCommand),
    #[command(subcommand)]
    Adapter(AdapterCommand),
    #[command(subcommand)]
    Session(SessionCommand),
    Sessions {
        #[command(flatten)]
        json: Json,
        #[arg(long)]
        archived: bool,
    },
    #[command(subcommand)]
    Agent(AgentCommand),
    #[cfg(feature = "serve")]
    Serve(ServerArgs),
    #[cfg(feature = "serve")]
    Ui(UiArgs),
    #[cfg(feature = "serve")]
    Pages(PagesArgs),
    Notify {
        title: String,
        #[arg(long, default_value = "")]
        body: String,
    },
    Hud {
        verb: HudVerb,
        #[arg(long)]
        json: bool,
    },
    #[command(args_conflicts_with_subcommands = true)]
    Keys {
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        command: Option<KeysCommand>,
    },
    Notices(NoticesArgs),
    HostContext {
        #[arg(long)]
        provider: String,
    },
    #[command(disable_help_flag = true)]
    Hook {
        provider: Option<String>,
        event: Option<String>,
    },
    StatusFeed,
    #[command(disable_help_flag = true)]
    Guard {
        #[arg(value_enum)]
        provider: Provider,
        event: String,
    },
    Pty {
        #[arg(conflicts_with = "command", required_unless_present = "command")]
        verb: Option<String>,
        #[arg(last = true)]
        command: Vec<String>,
    },
    #[command(subcommand)]
    Task(TaskCommand),
    Todo(TodoArgs),
    Roles(RolesArgs),
    Providers(Json),
    Models {
        #[arg(long, value_enum)]
        provider: Provider,
        #[command(flatten)]
        json: Json,
    },
    Accounts(AccountsArgs),
    Usage(UsageArgs),
    Working(Json),
    Agents {
        #[command(flatten)]
        json: Json,
        #[arg(long)]
        all: bool,
        #[arg(long, hide = true, conflicts_with = "all")]
        for_switch: bool,
    },
    Messages {
        #[command(flatten)]
        json: Json,
        #[arg(long, default_value_t = -1, allow_negative_numbers = true)]
        after: i64,
    },
    Run {
        #[arg(value_parser = options::parse_account_provider)]
        provider: Provider,
        #[arg(long, num_args = 0..=1, default_value = "auto", default_missing_value = "menu")]
        account: String,
        #[arg(last = true)]
        extra: Vec<String>,
    },
    Launch(LaunchArgs),
    #[command(hide = true, disable_help_flag = true)]
    Spawn {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    Type {
        agent_id: String,
        #[arg(long, hide = true)]
        handoff_pane: Option<String>,
        #[arg(long, hide = true, requires = "handoff_pane")]
        handoff_source: Option<String>,
        #[arg(long, hide = true, conflicts_with = "handoff_pane")]
        flow_followup: bool,
    },
    Answer {
        agent_id: String,
        prompt_id: String,
        #[arg(required_unless_present_any = ["text", "answers"])]
        choice: Option<usize>,
        #[arg(long, conflicts_with_all = ["choice", "answers"])]
        text: bool,
        #[arg(long, conflicts_with_all = ["choice", "text"])]
        answers: bool,
    },
    Interrupt {
        agent_id: String,
    },
    Key {
        agent_id: String,
        key: String,
    },
    ClearBox {
        agent_id: String,
        #[arg(long)]
        dequeue: bool,
    },
    Attach {
        agent_id: String,
    },
    Focus {
        session_id: String,
        agent_id: String,
    },
    Close {
        #[arg(required = true)]
        agents: Vec<String>,
        #[arg(long)]
        now: bool,
    },
    Send {
        recipient: String,
        kind: String,
    },
    Commands {
        #[command(flatten)]
        json: Json,
        #[arg(required_unless_present = "provider")]
        agent_id: Option<String>,
        #[arg(long, conflicts_with = "agent_id", value_enum)]
        provider: Option<Provider>,
    },
    Finish,
    Exited,
    Sweep {
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        every: Option<u64>,
    },
    Inbox,
    Ack {
        #[arg(allow_negative_numbers = true)]
        seq: i64,
    },
    #[command(subcommand)]
    Board(BoardCommand),
    #[command(hide = true)]
    Mcp,
    #[command(hide = true)]
    Ask,
    #[command(name = "_pi-child-argv", hide = true)]
    PiChildArgv {
        provider: String,
        model: String,
        parent: String,
        call: String,
        slot: String,
    },
    #[command(name = "__prune-stale-trust", hide = true)]
    PruneStaleTrust {
        reason: TrustMaintenance,
    },
}
