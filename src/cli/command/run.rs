//! Execute a parsed command.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

fn open_store() -> Result<rusqlite::Connection> {
    swarm::store::open(&swarm::paths::sqlite_db()?)
}

fn open_bus() -> Result<(PathBuf, rusqlite::Connection)> {
    Ok((swarm::paths::root_dir()?, open_store()?))
}

impl Command {
    pub(crate) fn run(self) -> Result {
        use Command::*;
        if env::var_os("SWARM_PI_NATIVE_CHILD").is_some()
            && !matches!(
                self,
                Guard { .. }
                    | Pty { .. }
                    | Hook { .. }
                    | Attach { .. }
                    | StatusFeed
                    | PruneStaleTrust { .. }
            )
        {
            return Err("swarm: a native Pi child cannot use Swarm commands".into());
        }
        match self {
            Guard { provider, event } => {
                let (stdout, stderr, code) = guard(provider, &event);
                print!("{stdout}");
                eprint!("{stderr}");
                std::process::exit(code);
            }
            Pty { verb, command } => match verb.as_deref() {
                None => std::process::exit(pty(&command)),
                Some("host") => std::process::exit(pty_host_headless()),
                Some(verb) => { print!("{}", pty_client(verb)?); Ok(()) }
            },
            Hook { provider, event } => {
                let output = hook(provider.as_deref(), event.as_deref()).unwrap_or_else(|error| {
                    eprintln!("{error}");
                    None
                });
                println!("{}", output.unwrap_or_else(|| serde_json::json!({})));
                Ok(())
            }
            StatusFeed => {
                if let Err(error) = status_feed() { eprintln!("swarm status-feed: {error}"); }
                Ok(())
            }
            Attach { agent_id } => {
                use std::os::unix::process::ExitStatusExt;
                let status = attach(&agent_id)?;
                std::process::exit(status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            Mcp => mcp_server(),
            Ask => ask_cli(),
            PiChildArgv { provider, model, parent, call, slot } => commands_launch::pi::child_argv(&provider, &model, &parent, &call, &slot),
            PruneStaleTrust { reason } => { trust_maintenance(reason); Ok(()) }
            Init => init(),
            Doctor { json } => doctor(json),
            Setup(args) => setup(&args),
            Hooks(HooksCommand::Status(_)) => hooks_status(),
            Hooks(HooksCommand::Setup { .. }) => Err("swarm: `swarm hooks setup` is now `swarm setup hooks`".into()),
            Managed(command) => managed(command),
            #[cfg(feature = "serve")]
            Serve(args) => serve::run(args),
            #[cfg(feature = "serve")]
            Ui(args) => serve::ui(args),
            #[cfg(feature = "serve")]
            Pages(args) => serve::pages(args),
            Notify { title, body } => notify(&title, &body),
            Hud { verb, json } => hud(verb, json),
            Keys { json, command } => keys(json, command),
            Notices(args) => notices_command(args),
            HostContext { provider } => host_context(&provider),
            Task(command) => task(command),
            Todo(command) => todo(command),
            Roles(args) => roles(args.command),
            Providers(_) => print_json(&swarm::providers::info_list()),
            Models { provider, .. } => print_json(&list_models(provider)?),
            Accounts(args) => match args.command {
                Some(AccountsCommand::Login(login)) => account_login(login),
                Some(AccountsCommand::Pick(pick)) => account_pick(pick),
                Some(AccountsCommand::Reset { revision, .. }) => print_json(&serde_json::json!({"revision":swarm::accounts::reset(&revision.revision)?})),
                None => print_json(&Versioned {
                    schema: swarm::profiles::ACCOUNTS_SCHEMA,
                    body: &swarm::profiles::native::load(args.provider.ok_or("swarm: accounts needs --provider")?, native_read_deadline())?,
                }),
            },
            Working(_) => working(),
            Usage(args) => usage(args.format.as_deref(), args.refresh, args.provider),
            Run { provider, account, extra } => run_cli(provider, &account, &extra),
            Launch(args) => {
                let (root, mut connection) = open_bus()?;
                let (options, mode) = args.into_launch()?;
                launch(&root, &mut connection, options, mode)
            }
            Spawn { .. } => Err("swarm: spawn was removed; use swarm launch <id> <role> [--provider p] [--model m] [--effort e] [--force] [-- args]".into()),
            Focus { session_id, agent_id } => focus(&session_id, &agent_id),
            Adapter(AdapterCommand::Check { name }) => adapter_check(&name),
            Session(command) => {
                let (root, mut connection) = open_bus()?;
                match command {
                    SessionCommand::New { talk_mode, chair } => session_new(&root, &mut connection, talk_mode, chair.as_deref()),
                    SessionCommand::Chair { value } => session_chair(&connection, &value),
                    SessionCommand::Continue { new_id, old_id } => swarm::store::continue_session(&connection, &new_id, &old_id),
                    SessionCommand::Branch { new_id, old_id, chair } => {
                        let chair = match chair.as_deref() { Some(value) => Some(parse_chair(value)?.ok_or("swarm: invalid branch chair id")?), None => None };
                        swarm::store::branch_session(&connection, &new_id, &old_id, chair)?;
                        record_pi_log(&connection, &new_id, chair)
                    }
                    SessionCommand::Archive(ids) => swarm::store::set_sessions_archived(&mut connection, &ids.ids, true),
                    SessionCommand::Unarchive(ids) => swarm::store::set_sessions_archived(&mut connection, &ids.ids, false),
                }
            }
            Sessions { archived, .. } => sessions(&open_store()?, archived),
            Agent(AgentCommand::Add { agent_id, role }) => {
                let (root, connection) = open_bus()?;
                add_agent(&connection, &root, &adapter_name(), &session_id()?, &agent_id, &role)
            }
            Agents { all, for_switch, .. } => {
                let (root, mut connection) = open_bus()?;
                let mode = if all {
                    AgentListing::All
                } else if for_switch {
                    AgentListing::ForSwitch
                } else {
                    AgentListing::Current
                };
                agents(&root, &mut connection, mode)
            }
            Messages { after, .. } => {
                let (root, connection) = open_bus()?;
                messages(&root, &connection, after)
            }
            Close { agents, now } => {
                let (root, mut connection) = open_bus()?;
                close_agents(&mut connection, &root, &adapter_name(), &session_id()?, &agents, (!now).then_some(WRAP_UP_WAIT))
            }
            Commands { provider: Some(provider), .. } => print_json(&swarm::commands::list(provider, &Default::default(), &env::current_dir()?, swarm::profiles::native::deadline(15))),
            Commands { agent_id, provider: None, .. } => pane_commands(&open_store()?, &agent_id.ok_or("swarm: commands needs an agent id")?),
            Type { agent_id, handoff_pane, handoff_source, flow_followup } => {
                let (root, mut connection) = open_bus()?;
                type_into(&root, &mut connection, &agent_id, handoff_pane.as_deref(), handoff_source.as_deref(), flow_followup)
            }
            Answer { agent_id, prompt_id, choice, text, answers } => {
                let (root, mut connection) = open_bus()?;
                answer(&root, &mut connection, &agent_id, &prompt_id, choice, text, answers)
            }
            Board(command) => {
                let (root, mut connection) = open_bus()?;
                board(command, &root, &mut connection)
            }
            Interrupt { agent_id } => {
                let (root, connection) = open_bus()?;
                let session = session_id()?;
                let pane = swarm::store::require_pane(&connection, &session, &agent_id)?;
                if in_agent_pane() {
                    let (_, caller) = identity()?;
                    worker_mail(&connection, &session, &caller)?.commit()?;
                }
                swarm::question::cancel_for_pane(&root, &session, &agent_id, &pane)?;
                swarm::adapter::load(&root, &adapter_name())?.run("interrupt", &[("pane", &pane)])?;
                Ok(())
            }
            Key { agent_id, key } => {
                let (root, connection) = open_bus()?;
                // The app's pull-back of a queued message. Escape and C-c would stop the agent's turn.
                if in_agent_pane() {
                    return Err(
                        "swarm: only the owner presses keys in an agent's pane; the Swarm app sends them"
                            .into(),
                    );
                }
                if !["Up", "C-u"].contains(&key.as_str()) {
                    return Err(format!("swarm: key {key:?} is not allowed; only Up and C-u").into());
                }
                let pane = swarm::store::require_pane(&connection, &session_id()?, &agent_id)?;
                swarm::adapter::load(&root, &adapter_name())?
                    .run("key", &[("pane", &pane), ("key", &key)])?;
                Ok(())
            }
            ClearBox { agent_id, dequeue } => {
                let (root, connection) = open_bus()?;
                if in_agent_pane() {
                    return Err(
                        "swarm: only the owner clears an agent's input box; the Swarm app does it".into(),
                    );
                }
                let session_id = session_id()?;
                if swarm::store::provider_of(&connection, &session_id, &agent_id)? != Some(Provider::Pi) {
                    return Err("swarm: clear-box reads only pi's input box".into());
                }
                let pane = swarm::store::require_pane(&connection, &session_id, &agent_id)?;
                let adapter = swarm::adapter::load(&root, &adapter_name())?;
                println!("{}", clear_box(&adapter, &pane, dequeue)?);
                Ok(())
            }
            Send { recipient, kind } => {
                let (root, mut connection) = open_bus()?;
                let (session_id, agent_id) = identity()?;
                let body = std::io::read_to_string(std::io::stdin())?;
                if body.trim().is_empty() {
                    return Err("swarm: send body is empty; pipe a non-empty body on stdin".into());
                }
                let seq = Bus::named(&mut connection, &root, &adapter_name(), &session_id).deliver(&agent_id, &recipient, &Kind::parse(&kind), &body, Proof::Wait)?;
                println!("{seq}");
                Ok(())
            }
            Finish => {
                let (root, mut connection) = open_bus()?;
                let (session_id, agent_id) = identity()?;
                let summary = std::io::read_to_string(std::io::stdin())?;
                let seq = finish(
                    &mut connection,
                    &root,
                    &adapter_name(),
                    &session_id,
                    &agent_id,
                    &summary,
                )?;
                if let Some(hint) = finish_hint(&connection, &session_id, &agent_id) {
                    eprintln!("{hint}");
                }
                println!("{seq}");
                Ok(())
            }
            Exited => {
                let (root, mut connection) = open_bus()?;
                let (session_id, agent_id) = identity()?;
                let pane = own_pane()?;
                crate::cli::record_staged_exit(&root, &session_id, &agent_id, &pane)?;
                // A `run` pane can end before swarm stores it. This runs inside that pane, so the
                // adapter's `self` names it. An id the session does not hold stays an error.
                let row = swarm::store::agents(&connection, &session_id)?
                    .into_iter()
                    .find(|row| row.id == agent_id)
                    .ok_or_else(|| format!("swarm: no agent {agent_id} in this session"))?;
                // Once a launch was registered, a missing pane means it was already retired.
                if row.pane.is_none() && row.profile.is_some() {
                    return Ok(());
                }

                if row.pane.as_ref().is_some_and(|id| *id != pane) {
                    return Ok(());
                }
                let adapter = adapter_name();
                let text = swarm::adapter::load(&root, &adapter)?.run("capture", &[("pane", &pane)])?;

                let mut bus = Bus::named(&mut connection, &root, &adapter, &session_id);
                bus.report_dead_at(&agent_id, &pane, row.pane.is_none(), || {
                    let run_dir = root.join(format!("runs/{session_id}"));
                    std::fs::create_dir_all(&run_dir)?;
                    let log = run_dir.join(format!("{agent_id}.log"));
                    swarm::store::write_atomic(&log, &text)?;
                    Ok(format!(
                        "agent {agent_id} exited without a summary; screen log: {}",
                        log.display()
                    ))
                })?;
                Ok(())
            }
            Sweep { every } => {
                let (root, mut connection) = open_bus()?;
                let (session_id, agent_id) = identity()?;
                if let Some(refusal) = swarm::bus::sweep_refusal(&adapter_name(), every.is_some()) {
                    return Err(refusal.into());
                }
                let adapter = swarm::adapter::load(&root, &adapter_name())?;
                loop {
                    let mut lines = Vec::new();
                    let pass = Bus::new(&mut connection, &root, &adapter, &session_id).sweep_once(&agent_id, &mut lines);
                    lines.iter().for_each(|line| println!("{line}"));
                    match pass {
                        Ok(()) => {}
                        Err(error) if every.is_some() => eprintln!("swarm: sweep skipped: {error}"),
                        Err(error) => return Err(error),
                    }
                    let Some(secs) = every else { return Ok(()) };
                    std::thread::sleep(std::time::Duration::from_secs(secs));
                }
            }
            Inbox => {
                let connection = open_store()?;
                let (session_id, agent_id) = identity()?;
                if let Some(hint) = start_hint(&connection, &session_id, &agent_id) {
                    eprintln!("{hint}");
                }
                let tx = worker_mail(&connection, &session_id, &agent_id)?;
                let pending = swarm::store::inbox(&tx, &session_id, &agent_id)?;
                tx.commit()?;
                for m in pending {
                    println!("{} {} {} {}", m.seq, m.sender_id, m.kind, m.body_path);
                }
                Ok(())
            }
            Ack { seq } => {
                let (root, mut connection) = open_bus()?;
                let (session_id, agent_id) = identity()?;
                Bus::named(&mut connection, &root, &adapter_name(), &session_id).ack(&agent_id, seq)
            }
        }
    }
}

fn adapter_check(name: &str) -> Result {
    let root = swarm::paths::root_dir()?;
    swarm::adapter::load(&root, name)?;
    // Which verbs a deployed file takes over, because a parse alone says nothing: the file
    // that stopped every chat parsed cleanly and answered `self` with the wrong line.
    let path = root.join("adapters").join(format!("{name}.conf"));
    match std::fs::read_to_string(&path) {
        Ok(text) => match swarm::adapter::overrides(name, &text)?.join(" ") {
            named if named.is_empty() => println!("ok {name}: shipped"),
            named => println!("ok {name}: shipped, with {named} from {}", path.display()),
        },
        Err(_) => println!("ok {name}: shipped"),
    }
    Ok(())
}
