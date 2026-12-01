use crate::{
    Fixture, LOG_EXTENSION, Result, check, contains_secret, env_path, gateway::keys, out_dir,
};
use paperclip_flow::paperclip::adapter_env;
use std::{fs, io, path::Path};

const RUN_LOG_EXTENSION: &str = "ndjson";

pub(super) fn gateway_logs(root: &Path, fixture: Option<&Fixture>) -> Result<String> {
    let server_logs = env_path("STAGE0_SERVER_LOG_DIR")?;
    let run_logs = env_path("RUN_LOG_BASE_PATH")?;
    let fixture = fixture.ok_or_else(|| io::Error::other("no gateway fixture to scan"))?;
    let board_scratch = fixture.queue.as_ref().map(|_| fixture.scratch.as_path());
    let (driver, server, runs, current) = scan_logs(
        &out_dir(root),
        &server_logs,
        &run_logs,
        fixture.company_id(),
        board_scratch,
    )?;
    let board = if board_scratch.is_some() {
        "; scanned OpenBoard server, worker, and queue CLI logs"
    } else {
        ""
    };

    Ok(format!(
        "scanned out/**/*.{LOG_EXTENSION} ({driver} files), Paperclip server logs ({server} files), and Paperclip run-logs/**/*.{RUN_LOG_EXTENSION} ({runs} files, {current} from this check){board}: no raw synthetic gateway credential found; {} is a separate Paperclip run credential",
        adapter_env::API_KEY
    ))
}

fn scan_logs(
    out: &Path,
    server_logs: &Path,
    run_logs: &Path,
    company: &str,
    board_scratch: Option<&Path>,
) -> Result<(usize, usize, usize, usize)> {
    let keys = keys();
    let mut scan = |path: &Path| {
        let data = fs::read(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot scan {}: {error}", path.display()),
            )
        })?;
        if keys.iter().any(|key| contains_secret(&data, key)) {
            return Err(io::Error::other(format!(
                "raw synthetic gateway credential found in {}",
                path.display()
            )));
        }
        Ok(())
    };
    scan(&out.join("gateway.log"))?;
    // Paperclip can write only to captured stdout/stderr and leave its log directory empty.
    scan(&out.join("server.log"))?;
    if let Some(scratch) = board_scratch {
        scan(&out.join("board-server.log"))?;
        scan(&scratch.join("board-worker.log"))?;
        scan(&scratch.join("queue-cli.out"))?;
        scan_dir(scratch, Some(LOG_EXTENSION), &mut scan)?;
    }
    let driver = scan_dir(out, Some(LOG_EXTENSION), &mut scan)?;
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
    Ok((driver, server, runs, current))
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
        let scratch = root.join("scratch");
        for dir in [&out, &server, &company_logs, &scratch] {
            fs::create_dir_all(dir)?;
        }
        fs::write(out.join("gateway.log"), "clean")?;
        fs::write(out.join("server.log"), "clean")?;
        fs::write(company_logs.join("run-a.ndjson"), "clean")?;
        fs::write(company_logs.join("run-b.ndjson"), "clean")?;
        let scan = || scan_logs(&out, &server, &run_logs, "company", Some(&scratch));
        let logs = [
            out.join("board-server.log"),
            scratch.join("board-worker.log"),
            scratch.join("queue-cli.out"),
        ];
        for log in &logs {
            fs::write(log, "clean")?;
        }
        scan()?;
        let mut missing_rejected = true;
        let mut leaks_rejected = true;
        for log in logs {
            fs::remove_file(&log)?;
            missing_rejected &= scan().is_err();
            fs::write(&log, &keys()[0])?;
            leaks_rejected &= scan().is_err();
            fs::write(&log, "clean")?;
        }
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
        let scan = || scan_logs(&out, &server, &run_logs, company, None);

        let server_file = server.join("paperclip.jsonl");
        let run_file = agent.join("run").with_extension(RUN_LOG_EXTENSION);
        fs::write(out.join("gateway.log"), "redacted")?;
        fs::write(out.join("server.log"), "redacted")?;
        fs::write(&server_file, "redacted")?;
        fs::write(old_agent.join("run").with_extension(RUN_LOG_EXTENSION), "")?;
        fs::write(&run_file, "redacted")?;
        let rejects_empty = scan().is_err();
        fs::write(agent.join("run-b.ndjson"), "redacted")?;
        assert_eq!(scan()?, (2, 1, 3, 2));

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
