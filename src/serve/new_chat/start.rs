//! A new chat's start in the background, step by step (ADR 0149).

use super::*;

/// `GET /api/chat/start?id=`: `{done: frame}` for a recent start, `{running: true}` while it
/// runs, and `{}` for an id the server does not know or no longer keeps. A page whose stream
/// was down reads it, as the frame then never reached it. A completed start carries a
/// `sendError` if its first prompt did not send, or `sendUnconfirmed` if it may have sent.
pub(in crate::serve) async fn chat_start_done(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let id = query.get("id").map(String::as_str).unwrap_or_default();
    let hub = app.hub.lock().unwrap();
    if let Some((_, frame)) = hub.starts_done.iter().find(|(start, _)| start == id) {
        return Json(json!({"done": frame}));
    }
    Json(if hub.starts_running.contains(id) {
        json!({"running": true})
    } else {
        json!({})
    })
}

/// The worktree a start makes or opens: the places of `Place` other than `here`.
#[derive(Clone)]
pub(super) enum Worktree {
    New,
    Branch { branch: String },
    Pr { number: u64 },
    Issue { number: u64 },
}

/// Checks a new chat request and the folder it names, before any change.
pub(super) async fn checked_start(app: &App, body: NewChat) -> Result<(Start, Launch), ApiError> {
    let role = body.role.clone().unwrap_or_else(|| "chat".into());
    let account = body.account.clone().or(if body.provider.is_none() {
        Some("auto".into())
    } else {
        None
    });

    validate_launch_options([
        Some(role.as_str()),
        body.provider.as_deref(),
        body.model.as_deref(),
        body.effort.as_deref(),
        account.as_deref(),
    ])?;

    if body.cwd.contains('\0') || !Path::new(&body.cwd).is_absolute() {
        return Err(error(StatusCode::BAD_REQUEST, "absolute cwd required"));
    }

    let place = body.place.clone();
    let snapshot_app = app.clone();
    let allowed_cwd = body.cwd.clone();

    let project_of = blocking(move || {
        let target = chat_target(&snapshot_app, &allowed_cwd, true)?;

        if let Some(common) = &target.worktree_only {
            match &place {
                None | Some(Place::Here) => return Err(read_only_error("chat")),
                Some(Place::Branch { branch }) => {
                    let name = branch.strip_prefix("origin/").unwrap_or(branch);
                    if lifecycle::references(common)
                        .map_err(lifecycle_error)?
                        .checkouts
                        .contains_key(name)
                    {
                        return Err(error(
                            StatusCode::CONFLICT,
                            "Pick a branch with no worktree.",
                        ));
                    }
                }
                _ => {}
            }
        }

        if place.is_none() {
            let project = target.tree_project()?;
            if project.bare && project.default_branch.is_none() {
                return Err(error(
                    StatusCode::CONFLICT,
                    "Cannot identify the hub default branch. Refresh and retry.",
                ));
            }
        }

        // With no place, a hub's main makes the chat's own worktree and any other folder starts
        // the chat in itself (ADR 0146); the composer's `new` makes one in any git project.
        Ok::<_, ApiError>(match place {
            Some(Place::Here) => None,
            None => target.hub_main.then_some((target.project, Worktree::New)),
            Some(Place::New | Place::FlowNew) => Some((target.project, Worktree::New)),
            Some(Place::Branch { branch }) => Some((target.project, Worktree::Branch { branch })),
            Some(Place::Pr { number } | Place::FlowPr { number, .. }) => {
                Some((target.project, Worktree::Pr { number }))
            }
            Some(Place::Issue { number }) => Some((target.project, Worktree::Issue { number })),
        })
    })
    .await??;

    let start = Start {
        app: app.clone(),
        id: uuid::Uuid::new_v4().to_string(),
        step: Step::Start,
    };
    let launch = Launch {
        body,
        role,
        account,
        worktree: project_of,
    };
    Ok((start, launch))
}

/// Each previous command may have outlived the reviewed checkout.
pub(super) async fn start_cli(
    app: &App,
    call: CliCall,
    review: Option<&PrCheckout>,
) -> Result<String, ApiError> {
    let Some(review) = review else {
        return run_cli(app, call, None).await;
    };

    let root = app.root.clone();
    let cwd = call.cwd.clone();
    let review = review.clone();
    blocking(move || {
        let path = cwd.to_str().ok_or(lifecycle::Error::Forbidden)?;
        lifecycle::verify_pr_checkout(&root, path, &review.common, &review.meta)
    })
    .await?
    .map_err(lifecycle_error)?;

    let timeout = call.timeout();
    run_cli_in_cwd(app, call, None, timeout).await
}

/// What a checked start launches, and where.
pub(super) struct Launch {
    pub(super) body: NewChat,
    pub(super) role: String,
    pub(super) account: Option<String>,
    pub(super) worktree: Option<(String, Worktree)>,
}

/// A step of a chat start, as its `chat-start` frames name it; `Done` is the last frame.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Step {
    Worktree,
    Setup,
    Start,
    Send,
    Done,
}

impl Step {
    fn name(self) -> &'static str {
        match self {
            Step::Worktree => "worktree",
            Step::Setup => "setup",
            Step::Start => "start",
            Step::Send => "send",
            Step::Done => "done",
        }
    }

    /// The words the page shows for the step.
    fn words(self) -> Option<&'static str> {
        match self {
            Step::Worktree => Some("Make the worktree"),
            Step::Setup => Some("Run the setup script"),
            Step::Start => Some("Start the agent"),
            Step::Send => Some("Send your prompt"),
            Step::Done => None,
        }
    }
}

/// The error text of a failed step, never empty, so the page always shows a reason.
fn failure(err: &ApiError) -> String {
    let text = err.text();
    if text.trim().is_empty() {
        "The start failed with no error text. Look in the server log.".into()
    } else {
        text.to_owned()
    }
}

/// One chat start in the background, and the step it is on.
pub(super) struct Start {
    pub(super) app: App,
    pub(super) id: String,
    pub(super) step: Step,
}

impl Start {
    /// Publishes a `chat-start` frame for this start, with the words the page shows for its step.
    pub(super) fn frame(&self, step: Step, state: &str, extra: Value) {
        let mut payload =
            json!({"start": self.id, "step": step.name(), "state": state, "words": step.words()});
        if let Value::Object(extra) = extra {
            payload.as_object_mut().unwrap().extend(extra);
        }

        let mut hub = self.app.hub.lock().unwrap();
        if step == Step::Done {
            hub.finish_start(&self.id, payload.clone());
        }
        hub.publish(Frame::new("chat-start", payload, None));
    }

    /// Marks `step` running; the previous step completed.
    fn enter(&mut self, step: Step) {
        self.step = step;
        self.frame(step, "running", json!({}));
    }

    fn complete(&self, extra: Value) {
        self.frame(self.step, "completed", extra);
    }

    pub(super) async fn run(mut self, launch: Launch) {
        match self.steps(&launch).await {
            Ok(done) => self.frame(Step::Done, "completed", done),
            Err(err) => {
                let text = failure(&err);
                eprintln!("swarm: a new chat did not start: {text}");
                self.frame(self.step, "failed", json!({"error": text}));
                self.frame(Step::Done, "failed", json!({"error": text}));
            }
        }
    }

    /// Makes the worktree, the session and the chair, then sends the first prompt. A send error
    /// does not stop the chat.
    async fn steps(&mut self, launch: &Launch) -> Result<Value, ApiError> {
        let body = &launch.body;
        let app = self.app.clone();
        let prompt = body
            .prompt
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());

        let Made {
            path: cwd,
            own_branch,
            prompt,
            review,
        } = match &launch.worktree {
            Some((project, place)) => {
                self.chat_worktree(project.clone(), body, place.clone(), prompt)
                    .await?
            }

            None => Made {
                path: body.cwd.clone(),
                own_branch: None,
                prompt: prompt.map(str::to_owned),
                review: None,
            },
        };

        self.enter(Step::Start);
        // In a hub, a chat that did not start removes its own worktree, so a retry does not add
        // another; outside a hub the worktree stays (ADR 0149).
        let session = match open_session(&app, &cwd, review.as_ref()).await {
            Ok(session) => session,
            Err(err) => {
                if let Some(branch) = &own_branch {
                    forget_chat(&app, &cwd, None, branch).await;
                }
                return Err(err);
            }
        };

        let started = start_chair(
            &app,
            launch,
            &cwd,
            &session,
            own_branch.is_some(),
            review.as_ref(),
        )
        .await;
        if let (Some(branch), Err(_)) = (&own_branch, &started) {
            forget_chat(&app, &cwd, Some(&session), branch).await;
        }
        let warning = started?;
        self.complete(json!({"session": session, "warning": warning}));

        // `swarm type` waits for the agent's input box, so the prompt goes once it is ready.
        let mut done = json!({"session": session, "workspace": cwd});
        let mut send_error = None;
        if let Some(text) = prompt {
            self.enter(Step::Send);
            let send = SendAction {
                session: session.clone(),
                agent: "orchestrator".into(),
                text,
                flow_followup: false,
                received: std::time::Instant::now(),
            };

            // The chat runs, so a failed send leaves the prompt to the owner and still opens it.
            match enqueue_action(&app, Action::Send(send)).await {
                Ok(_) => self.complete(json!({})),
                Err(err) if err.send_unconfirmed() => {
                    done["sendUnconfirmed"] = json!(true);
                    return Ok(done);
                }

                Err(err) => {
                    let text = failure(&err);
                    self.frame(Step::Send, "failed", json!({"error": text}));
                    send_error = Some(text);
                }
            }
        } else {
            // A send normally wakes the sidebar poll after the chair exists.
            app.wake_coordinator();
        }

        done["sendError"] = json!(send_error);
        Ok(done)
    }

    /// A PR chat can reuse an active checkout and keep its local commits. Automated PR
    /// reviews skip the project's setup script but wait for any setup already in progress.
    /// Place `new` makes `swarm/` and the prompt's name (ADR 0149), or `swarm/chat-<8 hex>`
    /// with no prompt, which the first prompt names later (ADR 0146). A failed setup starts
    /// no chat (ADR 0097). In a hub, a worktree of place `new` then goes when it holds no
    /// change. Any other worktree stays, as New workspace kept it.
    async fn chat_worktree(
        &mut self,
        project: String,
        body: &NewChat,
        place: Worktree,
        prompt: Option<&str>,
    ) -> Result<Made, ApiError> {
        self.enter(Step::Worktree);
        // The hub is found from the checkout; a hub project's own folder is no checkout.
        let checkout = body.cwd.clone();

        let starts = self.app.project_starts(&project);
        let held = starts.creating.lock().await;

        let named = match (&place, prompt) {
            (Worktree::New, Some(prompt)) => {
                let prompt = prompt.to_owned();
                let app = self.app.clone();

                blocking(move || {
                    let target = chat_target(&app, &checkout, true)?;
                    let project = target.tree_project()?;
                    Ok::<_, ApiError>(
                        prompt_worktree(&app.root, &target, project, &checkout, &prompt).0,
                    )
                })
                .await??
            }
            _ => None,
        };

        let own = matches!(place, Worktree::New);
        let (mode, name, branch, pr, issue) = match place {
            Worktree::New => {
                let name = named
                    .map(|branch| swarm::task::task_name(&branch).to_owned())
                    .unwrap_or_else(swarm::task::chat_placeholder);
                (lifecycle::Mode::NewBranch, name, None, None, None)
            }

            Worktree::Branch { branch } => {
                let name = branch
                    .rsplit_once('/')
                    .map_or(branch.as_str(), |(_, last)| last)
                    .to_owned();
                (
                    lifecycle::Mode::ExistingBranch,
                    name,
                    Some(branch),
                    None,
                    None,
                )
            }

            Worktree::Pr { number } => {
                (lifecycle::Mode::Pr, String::new(), None, Some(number), None)
            }

            Worktree::Issue { number } => (
                lifecycle::Mode::Issue,
                String::new(),
                None,
                None,
                Some(number),
            ),
        };

        let prefix = own.then(|| swarm::task::PREFIX.to_owned());
        let request = lifecycle::NewWorkspace {
            project,
            name: name.clone(),
            folder: None,
            prefix: prefix.clone(),
            mode,
            base: None,
            branch,
            pr,
            issue,
        };

        let action = match body.flow_pr_repo() {
            Some(repo) => LifecycleAction::FlowPr(request, repo.to_owned()),
            None => LifecycleAction::New(request),
        };
        let (made, setup, review) = apply_lifecycle_action(&self.app, action, Some(held)).await?;

        if let Some(existing) = made["existing"].as_object() {
            return Err(error(
                StatusCode::CONFLICT,
                &format!(
                    "The branch {} already exists. Pick it under Existing branch.",
                    existing["branch"].as_str().unwrap_or_default()
                ),
            ));
        }

        let path = made["workspace"]
            .as_str()
            .filter(|_| made["created"] == true || !own)
            .ok_or_else(|| {
                error(
                    StatusCode::CONFLICT,
                    "Swarm made no worktree for the chat; try again",
                )
            })?
            .to_owned();

        // Only a hub keeps a record of the chat's worktree, so only there does the chat own it:
        // the rename and the cleanup of a failed start need that record (ADR 0146).
        let in_hub = swarm::task::hub(Path::new(&path)).is_some();
        let branch = match &review {
            Some(review) => Some(review.meta.head_ref_name.clone()),
            None => lifecycle::check_git(&path, &["branch", "--show-current"])
                .ok()
                .filter(|b| !b.is_empty()),
        };
        let own_branch = branch.clone().filter(|_| own && in_hub);

        // An issue's text goes before the prompt, as the New workspace dialog put it in the draft.
        let issue_text = made["issue"].as_object().map(|issue| {
            let title = issue["title"].as_str().unwrap_or_default();
            let body = issue["body"].as_str().unwrap_or_default().trim();
            let number = &issue["number"];
            if body.is_empty() {
                format!("Issue #{number}: {title}")
            } else {
                format!("Issue #{number}: {title}\n\n{body}")
            }
        });
        let prompt = match (issue_text, prompt) {
            (Some(issue), Some(prompt)) => Some(format!("{issue}\n\n{prompt}")),
            (issue, prompt) => issue.or(prompt.map(str::to_owned)),
        };

        self.complete(json!({"workspace": path, "branch": branch}));

        if let Some(setup) = setup {
            self.enter(Step::Setup);
            let result = setup.run(&self.app, &path).await;

            if result["state"] != "completed" {
                if let Some(branch) = &own_branch {
                    forget_chat(&self.app, &path, None, branch).await;
                }

                let reason = result["error"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| {
                        result["exit_code"]
                            .as_i64()
                            .map(|code| format!("Exit code {code}."))
                    })
                    .unwrap_or_default();

                return Err(error(
                    StatusCode::BAD_GATEWAY,
                    &format!(
                        "The setup script of {path} ended with {}, so no chat started. {reason}",
                        result["state"].as_str().unwrap_or("an error")
                    ),
                ));
            }
            self.complete(json!({}));
        }

        Ok(Made {
            path,
            own_branch,
            prompt,
            review,
        })
    }
}

/// The folder a chat start made or opened, its branch when the chat owns the worktree, and the
/// first message to send.
struct Made {
    path: String,
    own_branch: Option<String>,
    prompt: Option<String>,
    review: Option<PrCheckout>,
}
