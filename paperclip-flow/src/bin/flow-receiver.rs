use paperclip_flow::{
    cli,
    receiver::{Credentials, Receiver},
};
use std::{ffi::OsString, io, path::PathBuf, process::ExitCode};
use tokio::net::TcpListener;

const USAGE: &str = "usage: flow-receiver --state-dir DIR";
const LISTEN: &str = "127.0.0.1:39010";

#[tokio::main]
async fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if matches!(args.as_slice(), [arg] if cli::is_help(arg)) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let [flag, dir]: &[OsString] = &args else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if flag != cli::STATE_DIR || dir.is_empty() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    if run(PathBuf::from(dir)).await.is_err() {
        eprintln!("flow-receiver: could not start or maintain the listener");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(dir: PathBuf) -> io::Result<()> {
    let listener = TcpListener::bind(LISTEN).await?;
    // Wave 2 replaces this empty provider with the service user's Keychain reader.
    let receiver = Receiver::open(&dir, || Ok(Credentials::default()))?;
    let slack = receiver.clone();
    tokio::try_join!(
        async { axum::serve(listener, receiver.linear_router()).await },
        slack.serve_slack()
    )?;
    Ok(())
}
