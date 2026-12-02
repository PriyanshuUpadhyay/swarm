use crate::{
    Fixture, LOG_EXTENSION, Result, WORK_DIR, board, check, contains_secret, env_path,
    fixture::SERVER_LOG, gateway::keys, lifecycle::Check, out_dir, out_log,
};
use paperclip_flow::paperclip::adapter_env;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const RUN_LOG_EXTENSION: &str = "ndjson";

pub(super) fn gateway_logs(root: &Path, fixture: Option<&Fixture>) -> Result<String> {
    let server_logs = env_path("STAGE0_SERVER_LOG_DIR")?;
    let run_logs = env_path("RUN_LOG_BASE_PATH")?;
    let fixture = fixture.ok_or_else(|| io::Error::other("no gateway fixture to scan"))?;
    let secrets = fixture.queue.as_ref().map(board::Queue::connection_secrets);
    let board = if let Some(secrets) = secrets.as_ref() {
        let scratch = &fixture.scratch;
        Some(BoardLogs {
            auth_root: board::auth_root(root)?,
            transcripts: board::transcript_root(root)?,
            worker_log: scratch.join(board::WORKER_LOG),
            transcript: board::transcript_dir(root, scratch)?.join(board::CLI_LOG),
            secrets,
        })
    } else {
        None
    };
    let (driver, server, runs, current, worker) = scan_logs(
        root,
        &server_logs,
        &run_logs,
        fixture.company_id(),
        board.as_ref(),
    )?;
    let (scope, checked) = if board.is_some() {
        (
            format!(
                " and Board fixture work logs and protected transcripts ({} or *.log; {worker} files)",
                board::CLI_LOG
            ),
            "synthetic gateway keys, Board token values or Board connection secrets",
        )
    } else {
        (String::new(), "synthetic gateway keys")
    };

    Ok(format!(
        "scanned out/**/*.{LOG_EXTENSION} ({driver} files), all Paperclip server log files ({server}), Paperclip run-logs/**/*.{RUN_LOG_EXTENSION} ({runs} files, {current} from this check){scope}: no raw {checked} found; {} not checked (driver does not receive it)",
        adapter_env::API_KEY
    ))
}

struct BoardLogs<'a> {
    auth_root: PathBuf,
    transcripts: PathBuf,
    worker_log: PathBuf,
    transcript: PathBuf,
    secrets: &'a [String],
}

fn scan_logs(
    root: &Path,
    server_logs: &Path,
    run_logs: &Path,
    company: &str,
    board: Option<&BoardLogs<'_>>,
) -> Result<(usize, usize, usize, usize, usize)> {
    let keys = keys();
    let mut board_tokens = Vec::new();
    if let Some(board) = board {
        check(
            !board.secrets.is_empty(),
            "no Board connection secrets to scan for",
        )?;
        scan_dir(&board.auth_root, None, &mut |path| {
            if path.ends_with(board::TOKEN_FILE) {
                board_tokens.push(board::read_token(path)?);
            }
            Ok(())
        })?;
        check(
            !board_tokens.is_empty(),
            "no Board token values to scan for",
        )?;
    }

    let mut scan = |path: &Path| {
        let data = fs::read(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot scan {}: {error}", path.display()),
            )
        })?;
        let kind = if keys.iter().any(|key| contains_secret(&data, key)) {
            "synthetic gateway credential"
        } else if board_tokens
            .iter()
            .any(|token| contains_secret(&data, token))
        {
            "Board worker token"
        } else if board.is_some_and(|board| {
            board
                .secrets
                .iter()
                .any(|secret| contains_secret(&data, secret))
        }) {
            "Board connection secret"
        } else {
            return Ok(());
        };
        Err(io::Error::other(format!(
            "raw {kind} found in {}",
            path.display()
        )))
    };

    scan(&out_log(root, Check::GATEWAY_NAME))?;
    // Paperclip can write only to captured stdout/stderr and leave its log directory empty.
    scan(&out_log(root, SERVER_LOG))?;

    let mut worker = 0;
    if let Some(board) = board {
        for path in required_board_logs(root, board) {
            scan(&path)?;
        }
        scan_dir(&board.transcripts, None, &mut |path| {
            if path.file_name().is_some_and(|name| name == board::CLI_LOG) {
                scan(path)?;
                worker += 1;
            }
            Ok(())
        })?;
        scan_dir(&root.join(WORK_DIR), None, &mut |path| {
            if path.extension().is_some_and(|ext| ext == LOG_EXTENSION) {
                scan(path)?;
                worker += 1;
            }
            Ok(())
        })?;
    }

    let driver = scan_dir(&out_dir(root), Some(LOG_EXTENSION), &mut scan)?;
    let server = scan_dir(server_logs, None, &mut scan)?;

    let company_logs = run_logs.join(company);
    let mut current = 0;
    let runs = scan_dir(run_logs, Some(RUN_LOG_EXTENSION), &mut |path| {
        scan(path)?;
        current += usize::from(path.starts_with(&company_logs));
        Ok(())
    })?;

    check(
        current >= 2,
        "expected Paperclip run logs for both gateway commands",
    )?;
    Ok((driver, server, runs, current, worker))
}

fn required_board_logs(root: &Path, board: &BoardLogs<'_>) -> [PathBuf; 3] {
    [
        out_log(root, board::SERVER_LOG),
        board.worker_log.clone(),
        board.transcript.clone(),
    ]
}

fn scan_dir(
    dir: &Path,
    extension: Option<&str>,
    scan: &mut impl FnMut(&Path) -> Result<()>,
) -> Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();

        if kind.is_dir() {
            count += scan_dir(&path, extension, scan)?;
        } else if kind.is_file()
            && extension.is_none_or(|ext| path.extension().is_some_and(|e| e == ext))
        {
            scan(&path)?;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch_nonce;
    use std::env;

    #[test]
    fn rejects_raw_credentials_in_paperclip_logs() -> Result<()> {
        let nonce = scratch_nonce().unwrap();
        let root = env::temp_dir().join(format!("stage0-log-test-{}-{nonce}", std::process::id()));
        fs::create_dir(&root)?;

        let result = guard_outcomes(&root);
        fs::remove_dir_all(root)?;
        let (rejects_driver, rejects_server, rejects_empty, rejects_run_log) = result?;
        assert!(
            rejects_driver,
            "missed a raw credential in a nested driver log"
        );
        assert!(rejects_server);
        assert!(
            rejects_run_log,
            "missed a raw credential in a nested run log"
        );
        assert!(rejects_empty, "one current run log is not enough evidence");
        Ok(())
    }

    #[test]
    fn board_scan_requires_logs_and_rejects_raw_credentials() -> Result<()> {
        let nonce = scratch_nonce().unwrap();
        let root = env::temp_dir().join(format!(
            "stage0-board-log-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root)?;

        let result = board_guard_outcomes(&root);
        fs::remove_dir_all(root)?;
        let (missing_rejected, leaks_rejected) = result?;
        assert!(missing_rejected, "missing Board log is not evidence");
        assert!(leaks_rejected, "missed a raw credential in a Board log");
        Ok(())
    }

    fn board_guard_outcomes(root: &Path) -> Result<(bool, bool)> {
        let out = out_dir(root);
        let server = root.join("server");
        let run_logs = root.join("run-logs");
        let company_logs = run_logs.join("company");
        let scratch = root.join(WORK_DIR).join("scratch");
        let auth_root = root.join("auth");
        let transcripts = auth_root.join("transcripts");
        let worker_transcripts = transcripts.join("scratch");
        let contender = transcripts.join("contender");
        let token_path = auth_root.join("worker-home").join(board::TOKEN_FILE);
        for dir in [
            &out,
            &server,
            &company_logs,
            &scratch,
            &contender,
            &worker_transcripts,
        ] {
            fs::create_dir_all(dir)?;
        }
        fs::write(out_log(root, Check::GATEWAY_NAME), "clean")?;
        fs::write(out_log(root, SERVER_LOG), "clean")?;
        fs::write(company_logs.join("run-a.ndjson"), "clean")?;
        fs::write(company_logs.join("run-b.ndjson"), "clean")?;

        let token = "made-up-board-token-fo7c";
        fs::create_dir_all(token_path.parent().unwrap())?;
        fs::write(&token_path, format!(r#"{{"token":"{token}"}}"#))?;
        let secrets = ["made-up-board-connection-secret-2z7".to_owned()];
        let board = BoardLogs {
            auth_root,
            transcripts,
            worker_log: scratch.join(board::WORKER_LOG),
            transcript: worker_transcripts.join(board::CLI_LOG),
            secrets: &secrets,
        };
        let scan = || scan_logs(root, &server, &run_logs, "company", Some(&board));
        let logs = required_board_logs(root, &board);
        for log in &logs {
            fs::write(log, "clean")?;
        }
        scan()?;

        let mut missing_rejected = true;
        let mut leaks_rejected = true;
        for log in logs {
            fs::remove_file(&log)?;
            missing_rejected &= scan().is_err();
            fs::write(&log, token)?;
            leaks_rejected &= scan().is_err();
            fs::write(&log, "clean")?;
        }
        let contender_output = contender.join(board::CLI_LOG);
        // Earlier stderr must still be covered when the last output was clean.
        fs::write(
            &contender_output,
            format!("stderr: {}\nstdout: clean", secrets[0]),
        )?;
        leaks_rejected &= scan().is_err();
        Ok((missing_rejected, leaks_rejected))
    }

    fn guard_outcomes(root: &Path) -> io::Result<(bool, bool, bool, bool)> {
        let out = out_dir(root);
        let driver = out.join("driver");
        let server = root.join("server");
        let run_logs = root.join("run-logs");
        let company = "company";
        let agent = run_logs.join(company).join("agent");
        let old_agent = run_logs.join("previous-company/agent");
        for dir in [&driver, &server, &agent, &old_agent] {
            fs::create_dir_all(dir)?;
        }
        let scan = || scan_logs(root, &server, &run_logs, company, None);

        let server_file = server.join("paperclip.jsonl");
        let run_file = agent.join("run").with_extension(RUN_LOG_EXTENSION);
        fs::write(out_log(root, Check::GATEWAY_NAME), "redacted")?;
        fs::write(out_log(root, SERVER_LOG), "redacted")?;
        fs::write(&server_file, "redacted")?;
        fs::write(old_agent.join("run").with_extension(RUN_LOG_EXTENSION), "")?;
        fs::write(&run_file, "redacted")?;
        let rejects_empty = scan().is_err();
        fs::write(agent.join("run-b.ndjson"), "redacted")?;
        assert_eq!(scan()?, (2, 1, 3, 2, 0));

        let driver_file = driver.join("agent.log");
        fs::write(&driver_file, &keys()[0])?;
        let rejects_driver = scan().is_err();
        fs::remove_file(driver_file)?;

        fs::write(&server_file, &keys()[0])?;
        let rejects_server = scan().is_err();
        fs::write(&server_file, "redacted")?;
        fs::write(run_file, &keys()[0])?;
        Ok((
            rejects_driver,
            rejects_server,
            rejects_empty,
            scan().is_err(),
        ))
    }
}
