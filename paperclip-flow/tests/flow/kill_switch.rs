use super::*;

#[test]
fn stop_repairs_unreadable_flags_and_treats_legacy_flags_as_paused() {
    let state = State::configured();
    let flag = state.path().join("stopped.json");
    fs::write(&flag, br#"{"at_unix_secs":1}"#).unwrap();
    let clock = paperclip_flow::page::Clock::now().unwrap();
    let view = paperclip_flow::page::snapshot(state.path(), clock);
    assert_eq!(view["stopped"]["paperclip_paused"], true);

    fs::write(&flag, "{").unwrap();
    paperclip_flow::killswitch::stop(state.path()).unwrap();
    let repaired: Value = serde_json::from_slice(&fs::read(flag).unwrap()).unwrap();
    assert_eq!(repaired["paperclip_paused"], true);
    assert!(repaired["at_unix_secs"].is_u64());
}

#[test]
fn stop_works_on_a_config_without_agent_api_url() {
    let state = State::configured();
    state.remove_config("agent_api_url");

    paperclip_flow::killswitch::stop(state.path()).unwrap();
    assert!(runfile::is_stopped(state.path()));
}

#[test]
fn turn_on_clears_a_paused_flag_without_a_configured_company() {
    let state = State::configured();
    let flag = state.path().join("stopped.json");
    fs::write(&flag, br#"{"at_unix_secs":1}"#).unwrap();
    let on = watchdog(&state).arg("turn-on").output().unwrap();

    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&on.stdout).trim(),
        "Paperclip resume skipped: no company configured"
    );
    assert!(!flag.exists());
}

#[test]
fn stop_reports_wrongly_typed_company_settings_but_stays_stopped() {
    let state = State::configured();
    state.set_config(|config| config["company_id"] = json!(17));

    let error = paperclip_flow::killswitch::stop(state.path())
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "invalid flow configuration");
    assert!(runfile::is_stopped(state.path()));
}
