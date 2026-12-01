use crate::{
    Fixture, LOG_EXTENSION, Result, check, contains_secret, env_path, fail, gateway::keys, out_dir,
};
use paperclip_flow::paperclip::adapter_env;
use std::{fs, path::Path};

const RUN_LOG_EXTENSION: &str = "ndjson";

pub(super) fn gateway_logs(root: &Path, fixture: Option<&Fixture>) -> Result<String> {
    let server_logs = env_path("STAGE0_SERVER_LOG_DIR")?;
    let run_logs = env_path("RUN_LOG_BASE_PATH")?;
    let company = fixture.map(Fixture::company_id);
    let (driver, server, runs, current) =
        scan_logs(&out_dir(root), &server_logs, &run_logs, company)?;

    Ok(format!(
        "scanned out/**/*.{LOG_EXTENSION} ({driver} files), Paperclip server logs ({server} files), and Paperclip run-logs/**/*.{RUN_LOG_EXTENSION} ({runs} files, {current} from this check): no raw synthetic gateway credential found; {} not checked (driver does not receive it)",
        adapter_env::API_KEY
    ))
}

fn scan_logs(
    out: &Path,
    server_logs: &Path,
    run_logs: &Path,
    company: Option<&str>,
) -> Result<(usize, usize, usize, usize)> {
    let keys = keys();
    let mut scan = |path: &Path| {
        let data = fs::read(path)?;
        if keys.iter().any(|key| contains_secret(&data, key)) {
            return Err(fail(format!(
                "raw synthetic gateway credential found in {}",
                path.display()
            )));
        }
        Ok(())
    };
    let driver = scan_dir(out, Some(LOG_EXTENSION), &mut scan)?;
    let server = scan_dir(server_logs, None, &mut scan)?;

    let company_logs = company.map(|id| run_logs.join(id));
    let mut current = 0;
    let runs = scan_dir(run_logs, Some(RUN_LOG_EXTENSION), &mut |path| {
        scan(path)?;
        current += usize::from(
            company_logs
                .as_ref()
                .is_some_and(|dir| path.starts_with(dir)),
        );
        Ok(())
    })?;

    check(
        current > 0,
        "no Paperclip run-log files from this gateway check",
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
    use std::{
        env, io,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn rejects_raw_credentials_in_paperclip_logs() -> Result<()> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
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
        assert!(rejects_empty, "no run logs from this check is not evidence");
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
        let scan = || scan_logs(&out, &server, &run_logs, Some(company));

        let server_file = server.join("paperclip.jsonl");
        let run_file = agent.join("run").with_extension(RUN_LOG_EXTENSION);
        fs::write(&server_file, "redacted")?;
        fs::write(old_agent.join("run").with_extension(RUN_LOG_EXTENSION), "")?;
        let rejects_empty = scan().is_err();
        fs::write(&run_file, "redacted")?;
        assert_eq!(scan()?, (0, 1, 2, 1));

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
