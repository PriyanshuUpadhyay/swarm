use super::{GATEWAY_SESSIONS, GATEWAY_TOKEN_HEADER, GATEWAY_TOOLS, open_session};
use crate::{Result, api_url, board, check, fixture::Fixture, log};
use paperclip_flow::paperclip::Client;
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

const SESSION: (&str, &str) = ("gateway-session", "Paperclip gateway session probe");
const PAYLOAD: (&str, &str) = ("payload-isolation", "Board payload isolation probe");
const PASSED: &str = "PASS";

pub(crate) fn session(scratch: &Path, client: &Client, run: &str, token: &str) -> Result<()> {
    let result = (|| {
        let valid = open_session(client, run)?;

        let probe = |label: &str, token: &str| -> Result<u16> {
            let status = client
                .request("GET", GATEWAY_TOOLS, None, &[(GATEWAY_TOKEN_HEADER, token)])?
                .status;
            log(format!("{label}: HTTP {status}"))?;
            Ok(status)
        };
        let valid_status = probe("Valid gateway session", &valid)?;
        let board_status = probe("Board token as gateway session", token)?;
        Ok(format!("{valid_status} {board_status}"))
    })();
    verify_session(&record(scratch, run, SESSION, result)?)
}

fn verify_session(status: &str) -> Result<()> {
    let (valid, board) = status.split_once(' ').ok_or_else(|| {
        io::Error::other("Paperclip gateway session probe: both statuses are required")
    })?;
    check(
        valid == "200",
        &format!("Valid Paperclip gateway session: expected HTTP 200, got {valid}"),
    )?;
    check(
        board == "401",
        &format!("Board token as Paperclip gateway session: expected HTTP 401, got {board}"),
    )
}

pub(crate) fn payload(scratch: &Path, client: &Client, run: &str) -> Result<()> {
    let result = client
        .issue_for_run(run)
        .and_then(|issue| board::probe_payload_access(scratch, &issue, run))
        .map(|()| PASSED.to_owned());
    record(scratch, run, PAYLOAD, result).map(|_| ())
}

fn evidence_path(scratch: &Path, run: &str, name: &str) -> PathBuf {
    scratch.join(format!("{name}-{run}"))
}

fn record(
    scratch: &Path,
    run: &str,
    (name, label): (&str, &str),
    result: Result<String>,
) -> Result<String> {
    let status = match &result {
        Ok(status) => status.clone(),
        Err(error) => format!("FAIL: {error}"),
    };
    fs::write(evidence_path(scratch, run, name), status)
        .map_err(|error| io::Error::other(format!("could not write {label} result: {error}")))?;
    result
}

fn require(scratch: &Path, run: &str, (name, label): (&str, &str)) -> Result<String> {
    let status = fs::read_to_string(evidence_path(scratch, run, name))
        .map_err(|error| io::Error::other(format!("{label}: could not read result: {error}")))?;
    if let Some(failure) = status.strip_prefix("FAIL: ") {
        return Err(io::Error::other(format!("{label}: {failure}")));
    }
    Ok(status)
}

pub(super) fn verify(f: &Fixture, run: &str) -> Result<()> {
    verify_session(&require(&f.scratch, run, SESSION)?)?;
    let payload = require(&f.scratch, run, PAYLOAD)?;
    check(
        payload == PASSED,
        "Board payload isolation probe: invalid result",
    )?;

    let status = fs::read_to_string(board::owner_probe_path(&f.scratch, run)).map_err(|error| {
        io::Error::other(format!(
            "Board payload owner API probe: could not read status: {error}"
        ))
    })?;
    verify_owner_status(&status)?;
    log(format!("Board payload negative control: HTTP {status}"))
}

fn verify_owner_status(status: &str) -> Result<()> {
    match status {
        "401" => Ok(()),
        _ if status.starts_with('2') => Err(io::Error::other(format!(
            "Board payload could read the owner API without credentials (HTTP {status})"
        ))),
        _ => Err(io::Error::other(format!(
            "Board payload owner authorization was not verified (expected HTTP 401, got {status})"
        ))),
    }
}

pub(super) fn check_board_bearer(f: &Fixture, token: &str, agent: &str, run: &str) -> Result<()> {
    let client = Client::new(&api_url(f.settings.api_port), Some(token), Some(run))?;
    let body = json!({"companyId":f.company_id(), "agentId":agent, "runId":run});
    // A settled Paperclip run can also get 403. Require a credential rejection, not a run check.
    let status = client
        .request("POST", GATEWAY_SESSIONS, Some(&body), &[])?
        .status;
    log(format!("Board token as Paperclip bearer: HTTP {status}"))?;
    check(
        status == 401,
        &format!("Board token as Paperclip bearer: expected HTTP 401, got {status}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_evidence_is_required() -> Result<()> {
        let scratch = env_scratch();
        fs::create_dir(&scratch)?;
        let read = || require(&scratch, "test", SESSION).and_then(|status| verify_session(&status));
        let missing = read();
        record(&scratch, "test", SESSION, Ok("200 401".into()))?;
        let recorded = read();
        fs::remove_file(evidence_path(&scratch, "test", SESSION.0))?;
        fs::remove_dir(scratch)?;

        assert!(missing.is_err());
        assert!(recorded.is_ok());
        Ok(())
    }

    fn env_scratch() -> PathBuf {
        std::env::temp_dir().join(format!("stage0-session-test-{}", std::process::id()))
    }

    #[test]
    fn owner_probe_needs_an_authentication_refusal() {
        assert!(verify_owner_status("401").is_ok());
        assert!(verify_owner_status("403").is_err());
    }
}
