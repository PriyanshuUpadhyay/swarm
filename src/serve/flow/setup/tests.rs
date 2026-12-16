use super::*;
use crate::serve::test_support::Fixture;
use std::os::unix::fs::symlink;

fn test_sync_env(app: &App) -> FlowEnv {
    FlowEnv {
        home: app.root.join("home"),
        probe_system: true,
        ..FlowEnv::for_app(app)
    }
}

fn write_configured_workspace(env: &FlowEnv, root: &Path) {
    let work_dir = root.join("repo");
    std::fs::create_dir_all(&work_dir).unwrap();
    std::fs::create_dir_all(&env.bridge_dir).unwrap();

    let mut cfg = FlowConfig::default_for(env);
    cfg.swarm.project_cwd = work_dir.to_string_lossy().into_owned();
    cfg.github.repo = "acme/demo".into();
    save_config(&env.bridge_dir, &cfg).unwrap();
}

#[test]
fn flow_bridge_auto_sync_updates_stale_assets_and_recovers_pending_reload() {
    let fixture = Fixture::new();
    let env = test_sync_env(&fixture.app);
    write_configured_workspace(&env, &fixture.app.root);
    let own_args = bridge_program_args(&env.bridge_dir).to_vec();

    // Hard-linked external file must stay untouched when assets are replaced.
    let hard_target = fixture.app.root.join("hardlinked.py");
    std::fs::write(&hard_target, "# external backup\n").unwrap();
    std::fs::hard_link(&hard_target, env.bridge_dir.join("bridge.py")).unwrap();

    let mut reloaded = Vec::new();
    let updated = sync_installed_bridge_with(
        &env,
        |_| Ok(Some(own_args.clone())),
        |label| {
            reloaded.push(label.to_owned());
            Ok(())
        },
    )
    .unwrap();

    assert!(updated);
    assert_eq!(reloaded, vec![BRIDGE_LABEL]);
    assert!(bridge_assets_current(&env.bridge_dir));
    assert_eq!(
        std::fs::read_to_string(&hard_target).unwrap(),
        "# external backup\n"
    );

    let second = sync_installed_bridge_with(
        &env,
        |_| Ok(Some(own_args.clone())),
        |_| panic!("reload must not run when already current"),
    )
    .unwrap();
    assert!(!second);

    // Even when a symlink target holds the exact bundled text, it must be detected and replaced
    // atomically without writing through the link.
    let bundled_store = BRIDGE_FILES
        .iter()
        .find_map(|(name, content, _)| (*name == "flow_store.py").then_some(*content))
        .unwrap();
    let sym_target = fixture.app.root.join("symlinked.py");
    std::fs::write(&sym_target, bundled_store).unwrap();
    std::fs::remove_file(env.bridge_dir.join("flow_store.py")).unwrap();
    symlink(&sym_target, env.bridge_dir.join("flow_store.py")).unwrap();
    assert!(!bridge_assets_current(&env.bridge_dir));

    let replaced_link =
        sync_installed_bridge_with(&env, |_| Ok(Some(own_args.clone())), |_| Ok(())).unwrap();
    assert!(replaced_link);
    assert!(
        std::fs::symlink_metadata(env.bridge_dir.join("flow_store.py"))
            .unwrap()
            .file_type()
            .is_file()
    );
    assert_eq!(std::fs::read_to_string(&sym_target).unwrap(), bundled_store);

    // Failed reload leaves the newly written pending marker on disk so next startup retries even
    // though all bridge files now match the bundle.
    std::fs::write(env.bridge_dir.join("bridge.py"), "# stale\n").unwrap();
    let failed = sync_installed_bridge_with(
        &env,
        |_| Ok(Some(own_args.clone())),
        |_| Err("launchctl kickstart failed".into()),
    )
    .unwrap_err();
    assert!(failed.contains("launchctl kickstart failed"));
    assert!(env.bridge_dir.join(RELOAD_PENDING_FILE).is_file());
    assert!(!bridge_assets_current(&env.bridge_dir));

    let mut retried_labels = Vec::new();
    let retried = sync_installed_bridge_with(
        &env,
        |_| Ok(Some(own_args)),
        |label| {
            retried_labels.push(label.to_owned());
            Ok(())
        },
    )
    .unwrap();
    assert!(retried);
    assert_eq!(retried_labels, vec![BRIDGE_LABEL]);
    assert!(!env.bridge_dir.join(RELOAD_PENDING_FILE).exists());
    assert!(bridge_assets_current(&env.bridge_dir));
}

#[test]
fn flow_bridge_auto_sync_skips_when_unloaded_mismatched_or_unconfigured() {
    let fixture = Fixture::new();
    let env = test_sync_env(&fixture.app);
    write_configured_workspace(&env, &fixture.app.root);
    std::fs::write(env.bridge_dir.join("bridge.py"), "# stale\n").unwrap();

    let no_reload = |loaded: Option<Vec<String>>| {
        sync_installed_bridge_with(
            &env,
            |_| Ok(loaded),
            |_| panic!("reload must not run on skipped sync"),
        )
        .unwrap()
    };

    assert!(!no_reload(None));

    let other_bridge = fixture
        .app
        .root
        .join("owner-home/.swarm/flow/composio-bridge");
    assert!(!no_reload(Some(
        bridge_program_args(&other_bridge).to_vec()
    )));

    let own_args = bridge_program_args(&env.bridge_dir).to_vec();
    std::fs::write(env.bridge_dir.join("flow_lead.py"), "# legacy\n").unwrap();
    assert!(!no_reload(Some(own_args.clone())));
    std::fs::remove_file(env.bridge_dir.join("flow_lead.py")).unwrap();

    let empty_workspace = FlowConfig::default_for(&env);
    save_config(&env.bridge_dir, &empty_workspace).unwrap();
    assert!(!no_reload(Some(own_args)));

    assert_eq!(
        std::fs::read_to_string(env.bridge_dir.join("bridge.py")).unwrap(),
        "# stale\n"
    );
}

#[test]
fn manual_bridge_refresh_keeps_pending_marker_on_failure_and_clears_on_success() {
    let fixture = Fixture::new();
    let env = test_sync_env(&fixture.app);
    write_configured_workspace(&env, &fixture.app.root);

    let mut cfg = load_config(&env.bridge_dir).unwrap().unwrap();
    cfg.slack.enabled = false;

    let err = steps::refresh_bridge_assets(&env, &cfg, || {
        Err(StepError::Failed("bootstrap failed".into()))
    })
    .unwrap_err();
    assert!(matches!(err, StepError::Failed(msg) if msg.contains("bootstrap failed")));
    assert!(env.bridge_dir.join(RELOAD_PENDING_FILE).is_file());
    assert!(!bridge_assets_current(&env.bridge_dir));

    steps::refresh_bridge_assets(&env, &cfg, || Ok(())).unwrap();
    assert!(!env.bridge_dir.join(RELOAD_PENDING_FILE).exists());
    assert!(bridge_assets_current(&env.bridge_dir));
}
