use crate::{
    Fixture, LOG_EXTENSION, Result, check, contains_secret, env_path, fixture::SERVER_LOG,
    gateway::keys, lifecycle::Check, out_dir, out_log,
};
use paperclip_flow::paperclip::adapter_env;
use std::{fs, io, path::Path};

pub(super) const RUN_LOG_EXTENSION: &str = "ndjson";

pub(super) fn gateway_logs(root: &Path, fixture: Option<&Fixture>) -> Result<String> {
    let server_logs = env_path("STAGE0_SERVER_LOG_DIR")?;
    let run_logs = env_path("RUN_LOG_BASE_PATH")?;
    let fixture = fixture.ok_or_else(|| io::Error::other("no gateway fixture to scan"))?;

    let (driver, server, runs, current) =
        scan_logs(root, &server_logs, &run_logs, fixture.company_id())?;

    Ok(format!(
        "scanned out/**/*.{LOG_EXTENSION} ({driver} files), all Paperclip server log files ({server}), Paperclip run-logs/**/*.{RUN_LOG_EXTENSION} ({runs} files, {current} from this check) (with the boxed agents' own log lines): no raw synthetic gateway keys found; {} not checked (driver does not receive it)",
        adapter_env::API_KEY
    ))
}

fn scan_logs(
    root: &Path,
    server_logs: &Path,
    run_logs: &Path,
    company: &str,
) -> Result<(usize, usize, usize, usize)> {
    let keys = keys();

    let mut scan = |path: &Path| {
        let data = fs::read(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("cannot scan {}: {error}", path.display()),
            )
        })?;

        if !keys.iter().any(|key| contains_secret(&data, key)) {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "raw synthetic gateway credential found in {}",
            path.display()
        )))
    };

    scan(&out_log(root, Check::GATEWAY_NAME))?;
    // Paperclip can write only to captured stdout/stderr and leave its log directory empty.
    scan(&out_log(root, SERVER_LOG))?;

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
        let scan = || scan_logs(root, &server, &run_logs, company);

        let server_file = server.join("paperclip.jsonl");
        let run_file = agent.join("run").with_extension(RUN_LOG_EXTENSION);
        fs::write(out_log(root, Check::GATEWAY_NAME), "redacted")?;
        fs::write(out_log(root, SERVER_LOG), "redacted")?;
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
