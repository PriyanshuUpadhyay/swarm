//! The scratch Paperclip server that a check starts and stops, and its listener check.

use super::{PAPERCLIP_VERSION, Process, SERVER_LOG};
use crate::{
    Result, Settings, api_url, append_log, check, checks_script, env_path, get, out_log, wait,
};
use paperclip_flow::paperclip::Client;
use std::{fs, io, io::Write, path::Path, process::Command};

pub(crate) struct Server<'a> {
    root: &'a Path,
    settings: Settings,
    child: Option<Process>,
    client: Client,
}

impl<'a> Server<'a> {
    pub(crate) fn new(root: &'a Path, settings: Settings) -> Result<Self> {
        Ok(Self {
            root,
            settings,
            child: None,
            client: Client::new(&api_url(settings.api_port), None, None)?,
        })
    }

    pub(crate) fn start(&mut self) -> Result<()> {
        check(
            self.child.is_none(),
            "scratch Paperclip is already owned by this check",
        )?;

        let out = append_log(out_log(self.root, SERVER_LOG))?;
        self.child = Some(Process::spawn(
            Command::new(checks_script())
                .arg("start")
                .stdout(out.try_clone()?)
                .stderr(out),
        )?);

        wait(60, "Paperclip startup", || {
            if self.child.as_mut().unwrap().0.try_wait()?.is_some() {
                return Err(io::Error::other(format!(
                    "Paperclip exited during startup; see {SERVER_LOG}.{}",
                    crate::LOG_EXTENSION
                )));
            }
            Ok(get(&self.client, "/api/health", false)
                .ok()
                .filter(|v| v["status"] == "ok" && v["startupRecovery"]["phase"] == "ready"))
        })?;

        check(
            get(&self.client, "/api/health", true)?["version"] == PAPERCLIP_VERSION.trim(),
            "unexpected Paperclip version",
        )?;
        self.listeners(&[])
    }

    pub(crate) fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            child.stop()?;
            let pid_path = env_path("STAGE0_PIDFILE")?;
            if fs::read_to_string(&pid_path).is_ok_and(|pid| pid.trim() == child.0.id().to_string())
            {
                fs::remove_file(pid_path)?;
            }
        }
        Ok(())
    }

    /// `driver_ports` are this driver's own listeners: the fake MCP server and the proxy.
    pub(crate) fn listeners(&self, driver_ports: &[u16]) -> Result<()> {
        let server = self
            .child
            .as_ref()
            .ok_or_else(|| io::Error::other("missing server process"))?
            .0
            .id()
            .to_string();

        let pg = fs::read_to_string(env_path("STAGE0_POSTGRES_PIDFILE")?)?;
        let pg = pg
            .lines()
            .next()
            .ok_or_else(|| io::Error::other("missing scratch postgres pid"))?;

        let me = std::process::id().to_string();
        let mut expected = vec![
            (server.as_str(), self.settings.api_port),
            (pg, self.settings.postgres_port),
        ];
        expected.extend(driver_ports.iter().map(|&port| (me.as_str(), port)));

        verify_listeners(self.root, &expected)
    }
}

fn verify_listeners(root: &Path, expected: &[(&str, u16)]) -> Result<()> {
    let output = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN"])
        .output()?;
    check(output.status.success(), "lsof could not inspect listeners")?;
    let output = String::from_utf8_lossy(&output.stdout);

    let mut out = append_log(out_log(root, "listeners"))?;
    let mut seen = vec![false; expected.len()];

    for line in output.lines() {
        let cells: Vec<_> = line.split_whitespace().collect();
        let Some(pid) = cells.get(1) else { continue };
        if !expected.iter().any(|(expected_pid, _)| pid == expected_pid) {
            continue;
        }
        writeln!(out, "{line}")?;

        let address = cells
            .iter()
            .rev()
            .nth(1)
            .ok_or_else(|| io::Error::other("invalid lsof row"))?;

        // One process may hold more than one listener, such as the driver's MCP server and proxy.
        let index = expected
            .iter()
            .position(|(expected_pid, port)| {
                pid == expected_pid
                    && (*address == format!("127.0.0.1:{port}")
                        || *address == format!("[::1]:{port}"))
            })
            .ok_or_else(|| {
                io::Error::other("scratch listener is not on its assigned loopback address")
            })?;

        seen[index] = true;
    }

    check(
        seen.into_iter().all(|found| found),
        "missing scratch listener evidence",
    )
}
