//! Rule process execution and bounded deny reasons.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use super::*;

pub(super) enum Outcome {
    Allow,
    Deny(String),
    Failed(String),
}

/// Run one rule with the call on stdin, in the session's folder when it exists. Exit 0 allows,
/// exit 2 denies with stderr as the reason, and anything else is a failure.
pub(super) fn run(
    command: &[String],
    home: &str,
    cwd: Option<&std::path::Path>,
    input: &str,
    limit: Duration,
) -> Outcome {
    let command: Vec<String> = command
        .iter()
        .map(|word| match word.strip_prefix("~/") {
            Some(rest) => format!("{home}/{rest}"),
            None => word.clone(),
        })
        .collect();
    let Some((program, args)) = command.split_first() else {
        return Outcome::Failed("its command is empty".into());
    };
    if limit.is_zero() {
        return Outcome::Failed("no time left before the deadline".into());
    }
    use crate::process::{Drain, Limit};
    let mut process = std::process::Command::new(program);
    process.args(args);
    if let Some(cwd) = cwd.filter(|cwd| cwd.is_dir()) {
        process.current_dir(cwd);
    }
    let result = crate::process::run(
        &mut process,
        Some(input.as_bytes()),
        Limit {
            capture_stdout: false,
            stderr_cap: REASON_MAX as usize,
            drain: Drain::Ready,
            poll: POLL,
            ..Limit::until(Instant::now() + limit)
        },
    );
    let (status, mut text) = match result {
        Ok(crate::process::Outcome::Exited { output, .. }) => (output.status, output.stderr),
        Ok(crate::process::Outcome::TimedOut) => {
            return Outcome::Failed(format!("no answer within {} s", limit.as_secs_f32()));
        }
        Err(error) => return Outcome::Failed(format!("{program} did not start: {error}")),
    };
    // A character the read cut in two is dropped, else it would decode to a U+FFFD.
    if text.len() as u64 == REASON_MAX
        && let Some(chunk) = text.utf8_chunks().last()
    {
        text.truncate(text.len() - chunk.invalid().len());
    }
    // Invalid bytes expand to 3-byte U+FFFDs, so cap the decoded text at a character boundary.
    let mut text = String::from_utf8_lossy(&text).into_owned();
    text.truncate(text.floor_char_boundary(REASON_MAX as usize));
    match status.code() {
        Some(0) => Outcome::Allow,
        Some(2) => Outcome::Deny(text.trim().to_string()),
        Some(code) => Outcome::Failed(format!("exit {code}")),
        None => Outcome::Failed("killed by a signal".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    #[test]
    fn audit_regression_rule_timeout_closes_the_helpers_descriptor() {
        let root = std::env::temp_dir().join(format!("swarm-rule-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir(&root).unwrap();
        let pipe = root.join("pipe");
        let ready = root.join("ready");

        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let mut reader = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&pipe)
            .unwrap();

        let command = [
            "sh".into(),
            "-c".into(),
            "exec 3>\"$1\"; sleep 1 & printf ready >\"$2\"; wait".into(),
            "rule".into(),
            pipe.to_string_lossy().into_owned(),
            ready.to_string_lossy().into_owned(),
        ];
        let result = run(&command, "", None, "", Duration::from_millis(300));
        let mut byte = [0];
        let deadline = Instant::now() + Duration::from_millis(100);

        let eof = loop {
            match reader.read(&mut byte) {
                Ok(0) => break true,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                _ => break false,
            }
        };

        let started = ready.exists();
        std::fs::remove_dir_all(root).unwrap();
        assert!(matches!(result, Outcome::Failed(_)));
        assert!(started && eof);
    }
}
