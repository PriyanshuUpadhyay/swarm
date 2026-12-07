use paperclip_flow::{
    cli,
    receiver::{Credentials, Receiver},
};
use std::{io, path::Path, process::ExitCode};

const PROGRAM: &str = "flow-receiver";

#[tokio::main]
async fn main() -> ExitCode {
    let dir = match cli::state_dir_only(PROGRAM, None) {
        Ok((dir, _)) => dir,
        Err(code) => return code,
    };

    if run(&dir).await.is_err() {
        eprintln!("{PROGRAM}: could not start or maintain the listener");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn run(dir: &Path) -> io::Result<()> {
    let shutdown = cli::shutdown_signal(PROGRAM)?;
    let receiver = Receiver::open(dir, || Ok(Credentials::from_keychain()))?;
    receiver.serve(shutdown).await
}
