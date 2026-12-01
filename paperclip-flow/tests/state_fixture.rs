use paperclip_flow::needs;
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn shared_state_examples_are_valid() {
    let state = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/state");
    let entries = needs::list(&state).unwrap();
    assert_eq!(entries.len(), 4);
    for entry in entries {
        needs::Entry::try_from(entry).unwrap();
    }
    assert!(!state.join("stopped.json").exists());
    for dir in [&state, &state.join("runs")] {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                continue;
            }
            let data = fs::read_to_string(&path).unwrap();
            let records = match path.extension().and_then(|ext| ext.to_str()) {
                Some("json" | "settled") => vec![data.as_str()],
                Some("jsonl") => data.lines().collect(),
                _ => continue,
            };
            assert!(!records.is_empty(), "{}", path.display());
            for record in records {
                serde_json::from_str::<Value>(record)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            }
        }
    }
}
