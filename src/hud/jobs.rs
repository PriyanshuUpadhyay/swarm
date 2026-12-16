use super::{launchctl, launchctl_ok, service_target_for};

/// macOS `launchctl print` exit code when the service is not loaded in the domain.
const LAUNCHCTL_NO_SERVICE: i32 = 113;

fn job_arguments(launchctl_print: &str) -> Option<Vec<String>> {
    let mut lines = launchctl_print.lines();
    lines.find(|line| line.trim() == "arguments = {")?;

    let mut args = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "}" {
            return (!args.is_empty()).then_some(args);
        }
        args.push(trimmed.to_owned());
    }
    None
}

/// Returns `Ok(Some(args))` when `label` is loaded, `Ok(None)` when absent, else an error.
pub fn loaded_job_args(label: &str) -> Result<Option<Vec<String>>, String> {
    let target = service_target_for(label);
    let output = launchctl(&["print", &target])
        .map_err(|err| format!("swarm: launchctl print failed: {err}"))?;

    if output.status.success() {
        let text = String::from_utf8_lossy(&output.stdout);
        return job_arguments(&text)
            .map(Some)
            .ok_or_else(|| format!("swarm: loaded LaunchAgent {label} has no arguments"));
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() == Some(LAUNCHCTL_NO_SERVICE)
        || stderr.contains("Could not find service")
    {
        return Ok(None);
    }

    Err(format!("swarm: launchctl print failed: {}", stderr.trim()))
}

/// Restart an already-loaded LaunchAgent in place without unloading its registration.
pub fn kickstart_restart(label: &str) -> Result<(), String> {
    let target = service_target_for(label);
    launchctl_ok("kickstart", &["kickstart", "-k", &target])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loaded_job_arguments() {
        let sample = "gui/501/example = {\n\targuments = {\n\t\t/usr/bin/python3\n\t\t/Users/me/.swarm/bridge.py\n\t\t/Users/me/.swarm/config.json\n\t}\n}\n";
        assert_eq!(
            job_arguments(sample),
            Some(vec![
                "/usr/bin/python3".into(),
                "/Users/me/.swarm/bridge.py".into(),
                "/Users/me/.swarm/config.json".into(),
            ])
        );
        assert_eq!(
            job_arguments("gui/501/example = {\n\targuments = {\n\t}\n}\n"),
            None
        );
        assert_eq!(job_arguments("gui/501/example = {\n}\n"), None);
    }
}
