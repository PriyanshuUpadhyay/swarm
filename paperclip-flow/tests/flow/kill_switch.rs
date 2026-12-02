use super::*;

fn launch_work(state: &State, api: &Api, run_id: &str) -> (Running, i32) {
    let wrapper = Running(
        wrap(state, api, run_id, "5")
            .args(shell(&format!("echo $$ > {run_id}.pid; exec /bin/sleep 1")))
            .spawn()
            .unwrap(),
    );
    let pid = until(Instant::now() + Duration::from_secs(1), || {
        fs::read_to_string(state.path().join(format!("{run_id}.pid")))
            .ok()?
            .trim()
            .parse()
            .ok()
    });
    (wrapper, pid)
}

#[test]
fn stop_settles_two_verified_runs() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(8);
    let (mut first, first_pid) = launch_work(&state, &api, "first");
    let (mut second, second_pid) = launch_work(&state, &api, "second");
    let mut stop = Running(
        watchdog(&state)
            .arg("stop")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(1);
    assert!(until(deadline, || stop.0.try_wait().unwrap()).success());
    let report: Value = serde_json::from_reader(stop.0.stdout.take().unwrap()).unwrap();
    assert_eq!(report["groups_stopped"], json!(["first", "second"]));
    assert_eq!(report["not_proved"], json!([]));
    assert_eq!(report["pause"], "not_sent");
    until(deadline, || first.0.try_wait().unwrap());
    until(deadline, || second.0.try_wait().unwrap());
    assert_stopped(&[first_pid, second_pid]);
    let flag: Value =
        serde_json::from_slice(&fs::read(state.path().join("stopped.json")).unwrap()).unwrap();
    assert_eq!(flag["paperclip_paused"], false);
    let needs = needs::list(state.path()).unwrap();
    for run_id in ["first", "second"] {
        assert_eq!(settled_run(&state, run_id)["settled"]["outcome"], "stopped");
        let id = format!("{run_id}:stopped");
        assert_eq!(needs.iter().filter(|entry| entry["id"] == id).count(), 1);
    }
    requests.join().unwrap();
}
