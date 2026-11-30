use crate::{
    lock,
    runfile::{read_json, unix_secs, write_json},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

const LOCK_WAIT: Duration = Duration::from_secs(10);

pub fn append(state: &Path, issue_id: &str, run_id: &str, reason: &str) -> io::Result<()> {
    append_started(state, issue_id, run_id, reason, Instant::now())
}

pub fn append_or_report(program: &str, state: &Path, issue_id: &str, run_id: &str, reason: &str) {
    if let Err(error) = append(state, issue_id, run_id, reason) {
        eprintln!(
            "{program}: could not write needs-you entry ({})",
            error.kind()
        );
    }
}

fn append_started(
    state: &Path,
    issue_id: &str,
    run_id: &str,
    reason: &str,
    started: Instant,
) -> io::Result<()> {
    fs::create_dir_all(state)?;
    let _lock = lock::exclusive(&state.join("needs-you.lock"), started + LOCK_WAIT)?;

    let mut entries = list(state)?;
    if !entries.iter().any(|entry| {
        entry["issue_id"] == issue_id && entry["run_id"] == run_id && entry["reason"] == reason
    }) {
        entries.push(json!({
            "issue_id": issue_id,
            "run_id": run_id,
            "reason": reason,
            "at_unix_secs": unix_secs(),
        }));
        write_json(&state.join("needs-you.json"), &Value::Array(entries))?;
    }
    Ok(())
}

pub fn list(state: &Path) -> io::Result<Vec<Value>> {
    match read_json(&state.join("needs-you.json")) {
        Ok(Value::Array(entries)) => Ok(entries),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "needs-you state is not a JSON array",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread};

    #[test]
    fn needs_append_times_out_with_lock_held() {
        let state = std::env::temp_dir().join(format!("pcflow-needs-{}", std::process::id()));
        fs::create_dir(&state).unwrap();
        let held = fs::File::create(state.join("needs-you.lock")).unwrap();
        held.lock().unwrap();

        let result = thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let state = &state;
            scope.spawn(move || {
                let started = Instant::now() - Duration::from_secs(10);
                tx.send(append_started(state, "issue", "run", "needs help", started))
                    .ok();
            });
            let result = rx.recv_timeout(Duration::from_millis(500));
            drop(held);
            result
        });

        let wrote_entry = state.join("needs-you.json").exists();
        fs::remove_dir_all(state).unwrap();
        assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(!wrote_entry);
    }
}
