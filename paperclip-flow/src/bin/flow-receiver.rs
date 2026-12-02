use paperclip_flow::{
    cli::{self, STATE_DIR},
    receiver::{Credentials, Receiver},
};
use std::{ffi::OsString, io, path::PathBuf, process::ExitCode};
use tokio::signal::unix::{SignalKind, signal};

#[tokio::main]
async fn main() -> ExitCode {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let usage = || format!("usage: flow-receiver {STATE_DIR} DIR");
    if matches!(args.as_slice(), [arg] if cli::is_help(arg)) {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let [flag, dir]: &[OsString] = &args else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };
    if flag != STATE_DIR || dir.is_empty() {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    }

    if run(PathBuf::from(dir)).await.is_err() {
        eprintln!("flow-receiver: could not start or maintain the listener");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(dir: PathBuf) -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;

    // Wave 2 replaces this empty provider with the service user's Keychain reader.
    let receiver = Receiver::open(&dir, || Ok(Credentials::default()))?;
    receiver
        .serve(async {
            tokio::select! {
                _ = terminate.recv() => (),
                _ = interrupt.recv() => (),
            }
        })
        .await
}
