use clap::Parser;

#[cfg(feature = "serve")]
mod serve;

mod cli;
use cli::*;

// The server must not infer delivery from a message that an adapter can also print.
const SEND_UNCONFIRMED_EXIT: i32 = 3;

#[derive(Debug)]
struct SendUnconfirmed;

impl std::fmt::Display for SendUnconfirmed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("swarm: send unconfirmed. Check Codex before resending.")
    }
}

impl std::error::Error for SendUnconfirmed {}

#[deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]
fn main() {
    let invoked = std::env::args_os().nth(1);
    let invoked = invoked.as_deref().and_then(|s| s.to_str());
    if invoked == Some("guard") {
        // A panic exits 101, which Claude and Codex read as allow. Exit 2 blocks.
        std::panic::set_hook(Box::new(|info| {
            eprintln!("swarm guard: {info}, so the call is blocked");
            std::process::exit(2);
        }));
    }
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        let code = match (invoked, error.use_stderr()) {
            (Some("hook"), _) => {
                println!("{{}}");
                0
            }
            (Some("guard"), _) | (Some("pty"), true) => 2,
            (_, true) => 1,
            (_, false) => 0,
        };
        let _ = error.print();
        std::process::exit(code);
    });
    if let Err(error) = cli.command.run() {
        eprintln!("{error}");
        if error.is::<SendUnconfirmed>() {
            std::process::exit(SEND_UNCONFIRMED_EXIT);
        }
        std::process::exit(1);
    }
}
