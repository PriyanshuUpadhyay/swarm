use super::*;

#[test]
fn failed_quarantine_stays_deferred_until_the_next_tick() {
    let scratch = crate::test_support::TempDir::new();
    let dir = scratch.path().join(DIR);
    fs::create_dir(&dir).unwrap();
    let bad = dir.join("bad.json");
    let rejected = dir.join("rejected");
    fs::write(&bad, "{").unwrap();
    fs::write(&rejected, "not a directory").unwrap();

    let mut deferred = HashSet::new();
    assert!(requests(scratch.path(), &mut deferred).unwrap().is_empty());
    fs::remove_file(&rejected).unwrap();

    assert!(requests(scratch.path(), &mut deferred).unwrap().is_empty());
    assert!(bad.exists());

    deferred.clear();
    assert!(requests(scratch.path(), &mut deferred).unwrap().is_empty());
    assert_eq!(fs::read(rejected.join("bad.json")).unwrap(), b"{");
    assert!(!bad.exists());
}
