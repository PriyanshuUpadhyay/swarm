use paperclip_flow::{cli, proxy::Proxy};
use std::{io, path::Path, process::ExitCode};
use tokio::net::TcpListener;

const PROGRAM: &str = "flow-proxy";

#[tokio::main]
async fn main() -> ExitCode {
    let (dir, check_config) = match cli::state_dir_only(PROGRAM, Some(cli::CHECK_CONFIG)) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    // `--check-config` reads `config.json` as a start does and stops, so `launchd.sh install`
    // refuses every config that this program refuses.
    let result = if check_config {
        Proxy::open(&dir).map(drop)
    } else {
        run(&dir).await
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{PROGRAM}: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(dir: &Path) -> io::Result<()> {
    let shutdown = cli::shutdown_signal(PROGRAM)?;
    let proxy = Proxy::open(dir)?;
    let listener = TcpListener::bind(proxy.listen()).await?;
    proxy.serve(listener, shutdown).await
}
