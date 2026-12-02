//! What a turn is assembled from: the agent, its tools, its checkpoints, and the work running beside it.

use super::*;

use taurus_provider::{ContentBlock, Message};
use taurus_tools::builtin::plan::{UpdatePlanInput, UPDATE_PLAN_TOOL};
use taurus_tools::view::Step;
use taurus_tools::{EditRefused, PlanEdit, RestoredPlan};

use crate::sessions::{Loaded, PlanEditMark, SessionLog};

impl Host {
    /// Builds the agent for one turn.
    ///
    /// Re-reads config first — see [`Self::refresh_for_turn`] for why a turn
    /// boundary is where that belongs.
    ///
    /// The single place system prompt, tool set, sub-agent wiring, and the
    /// turn's checkpoint come together, so the CLI and the desktop app cannot
    /// disagree about how an agent is configured — or about whether a turn is
    /// rewindable.
    ///
    /// Private to this crate: a frontend runs a turn with [`Self::run_turn`],
    /// which calls this. Before that existed, each frontend drove the turn
    /// around this call itself, and the copies drifted.
    pub(crate) async fn build_agent(
        &self,
        provider: Arc<dyn Provider>,
        model: &str,
        cancel: CancellationToken,
        turn: TurnRef<'_>,
    ) -> Agent {
        // Before anything is read out of the host, so the snapshot below and
        // the prompt built further down both see the same, current config.
        self.refresh_for_turn().await;

        // Started here rather than when the workspace opened: nobody's machine
        // should embed a repository because they looked at it, and a turn is
        // the point where a search becomes likely. It has the length of the
        // model's first few tool calls to get ahead, and `search_code` takes
        // over whatever is left. See [`Self::warm_index`].
        self.warm_index().await;

        // What every agent in this turn runs with: the parent, and each child it
        // delegates to. Read per turn rather than captured once, so raising the
        // iteration ceiling in Settings applies to the next message instead of
        // the next launch.
        //
        // Content capture follows the same rule, and it matters more there:
        // turning it off has to take effect on the next message rather than the
        // next launch, or somebody who has just realized what they switched on
        // cannot switch it off.
        let base = {
            let settings = self.settings.read().await;
            AgentConfig {
                max_iterations: settings.max_iterations,
                context_strategy: settings.context_strategy,
                defer_tools: settings.defer_tools,
                context_limit: (settings.context_limit > 0).then_some(settings.context_limit),
                verify_changes: settings.verify_changes,
                capture: if settings.otlp_capture_content {
                    taurus_core::Capture::Content
                } else {
                    taurus_core::Capture::MetadataOnly
                },
                ..Default::default()
            }
        };

        // Bound to this session's provider and model, so it is added per turn
        // rather than living in the shared registry. Children get the shared
        // registry, which has no spawn tool — that is the depth cap.
        let mut registry = self.registry.read().await.clone();
        let planning = self.is_planning(turn.session_id).await;
        // The roster is snapshotted here, so a turn sees the set of agents it
        // started with even if a file is saved while it runs. Each read is
        // bound before the next await, so no guard is held across one — see
        // `Self::rosters`.
        //
        // While planning, only the agents that read, and children whose tools
        // come from a copy of the registry with every writer taken out. See
        // `crate::planning` for why it takes both.
        let (roster, children) = if planning {
            let readers = crate::planning::readers(&self.agents.read().await.to_vec(), &registry);
            let mut copy = registry.clone();
            crate::planning::read_only(&mut copy);
            (readers, Arc::new(RwLock::new(copy)))
        } else {
            (self.agents.read().await.to_vec(), self.registry.clone())
        };
        let roster = Arc::new(roster);
        let concurrent = self.settings.read().await.max_concurrent_agents as usize;
        let models = self.agent_models.read().await.clone();
        let logs = SubagentLogs::new(self.workspace().await, turn.session_id);
        let built = self.built_cache();
        let book = Arc::new(ProviderBook {
            configs: self.providers.read().await.clone(),
            generation: super::providers::generation_of(&built),
            built,
        });
        // With nobody left to delegate to, there is no spawn tool: a tool whose
        // every call is refused is a turn spent learning that.
        if !roster.is_empty() {
            registry.register(Arc::new(
                SpawnSubagent::new(provider.clone(), children, model, concurrent)
                    .with_defaults(base.clone())
                    .with_roster(roster, models)
                    // Every child's conversation is kept, under this one's. The parent
                    // transcript still records a delegation as one call and one answer
                    // — that is what delegating is for — but the work behind that
                    // answer is no longer thrown away with the tool result.
                    .with_recorder(Arc::new(logs))
                    // A delegate that writes can have a copy of the workspace, so
                    // it can run beside others and in the background.
                    .with_isolation(self.worktrees.clone())
                    // A delegation can name its model, which is how one task is
                    // tried on several: see `/best-of`.
                    .with_models(book),
            ));
        }

        // Registered per turn, alongside the spawn tool and for the same
        // reason: these address the person watching this conversation, and a
        // sub-agent has no such person. It shares the registry above, which is
        // what keeps `ask_user` away from a worker that cannot ask anyone
        // anything, and keeps a delegate from drawing a chart into a transcript
        // it is not part of.
        // Per turn, beside the spawn tool: what it applies is this
        // conversation's own delegates' work, and a delegate has none of its
        // own to apply.
        registry.register(Arc::new(taurus_core::ApplyDelegate::new(
            self.worktrees.clone(),
        )));
        // Beside it, for the same reason: the runs it reads are this
        // conversation's delegates'.
        registry.register(Arc::new(taurus_core::CompareDelegates::new(
            self.worktrees.clone(),
        )));
        registry.register(Arc::new(ShowTable));
        registry.register(Arc::new(ShowChart));
        // Per turn too. A proposal is put to the person watching, and a
        // delegate in the shared registry could queue one that replaces an
        // agent with a definition that inherits every tool, checked against a
        // registry wider than its own, on a card that didn't say a delegate
        // wrote it.
        //
        // Only when the setting is on. The prompt's authoring guidance already
        // follows this setting, and advertising the tool without it left the
        // model holding a schema — one of the largest here — that nothing told
        // it when to use. Same rule the web tools follow: never offer a tool the
        // prompt cannot explain.
        let (skills, agents) = {
            let settings = self.settings.read().await;
            (
                settings.skill_synthesis_enabled,
                settings.agent_synthesis_enabled,
            )
        };
        if skills {
            registry.register(Arc::new(taurus_skills::ProposeSkill::new(
                self.catalog.clone(),
                self.proposals.clone(),
            )));
        }
        if agents {
            registry.register(Arc::new(taurus_core::ProposeAgent::new(
                self.agents.clone(),
                self.registry.clone(),
                self.agent_proposals.clone(),
            )));
        }
        registry.register(Arc::new(ShowSequence));
        registry.register(Arc::new(ShowFlow));
        registry.register(Arc::new(AskUser::new(self.asker.clone())));
        // Per turn with the rest of them, and the argument is the sharpest
        // here: the canvas is one pane in one window belonging to one
        // conversation. A delegate opening a file would put it on a screen
        // nobody had asked to change, in the middle of work they cannot see.
        registry.register(Arc::new(OpenFile));
        // A card in the conversation, like the charts: a delegate's would land
        // in a transcript nobody is reading.
        registry.register(Arc::new(crate::notebook::OpenNote::new(
            &self.workspace().await,
        )));
        // Per turn for the canvas's reason: the dock is the person's own shell,
        // in this window. A delegate has no window, and reading what somebody
        // typed is a step past anything it was sent to do.
        //
        // Offered whenever the app has a dock, open or not. Tools lead every
        // request, so one that came and went with the dock would cost a hosted
        // backend's whole cached prefix each time it was opened or shut, and
        // the tool says plainly when there is nothing to read.
        if let Some(terminal) = self.terminal() {
            registry.register(Arc::new(
                taurus_tools::builtin::terminal::ReadTerminal::new(terminal),
            ));
        }

        // Per turn for the canvas's reason: a preview is a tab in this
        // window, and a delegate has no window. Offered whenever the app has a
        // preview to show, for the dock's reason above: a tool list that
        // changed with what's on screen would cost the cached prefix each time.
        if let Some(eye) = self.preview() {
            registry.register(Arc::new(taurus_tools::builtin::preview::OpenPreview));
            registry.register(Arc::new(
                taurus_tools::builtin::preview::LookAtPreview::new(eye),
            ));
        }

        // The *tool* is per turn, like the three above: a delegate writing into
        // the parent's checklist would report progress against a task nobody
        // gave it. The *board* is per conversation, so an unfinished plan
        // survives the message that interrupted it — `start_turn` is what drops
        // a finished one, and is the whole of the staleness rule.
        let plan = self.plan_board(turn.session_id).await;
        plan.start_turn();
        registry.register(Arc::new(UpdatePlan::new(plan.clone())));

        // Per turn for the mechanical reason the rest of this block is: a note
        // names the conversation that wrote it, and the shared registry a child
        // inherits has no session id to name.
        //
        // So this is the parent's tool only, and that is the right place for it
        // rather than a limitation to work around. A delegate's conclusion
        // comes back as its answer; the parent is the one that can see it
        // beside everything else the turn learned and judge whether it outlives
        // the conversation. A worker writing directly into a workspace's memory
        // would file what it found without knowing whether it mattered.
        registry.register(Arc::new(memory::Remember::new(
            self.workspace().await,
            turn.session_id,
        )));

        // `reload` applies this to the shared registry, which is everything
        // registered *there* — so without a second pass here, the per-turn
        // tools were the one set `disabled_tools` could not reach, and the
        // guarantee that a disabled tool is not registered at all held for
        // every tool but the four the parent turn adds for itself. Silent, and
        // exactly the direction that matters: a name typed to take a tool away
        // that quietly leaves it on.
        //
        // Unmatched names are not reported from here. `reload` already reports
        // them once, against the full set including these, and a turn is not a
        // place to raise a configuration problem — it would arrive once per
        // message for as long as the typo lived.
        disable(
            &mut registry,
            &self.settings.read().await.disabled_tools.clone(),
        );
        // Last, so it applies to everything above: the shared tools, the
        // per-turn ones, and whatever a plugin or MCP server added.
        if planning {
            let removed = crate::planning::read_only(&mut registry);
            info!(
                tools = removed.len(),
                "planning: tools that change things withheld"
            );
        }

        let workspace = self.workspace.read().await.clone();
        let skill_section = self.catalog.read().await.prompt_section();
        let instructions_section = instructions::section(&self.instructions.read().await);
        let person_section = self.profile.read().await.prompt_section();
        // This conversation's own notes are left out — see `memory::section`.
        // Read off the runtime: a file read and a parse per turn, and the
        // notes file can be locked by the CLI writing to it.
        let notes = {
            let workspace = workspace.clone();
            tokio::task::spawn_blocking(move || memory::load(&workspace))
                .await
                .unwrap_or_default()
        };
        let memory_section = memory::section(&notes, turn.session_id);
        let synthesis = self.settings.read().await.skill_synthesis_enabled;
        let agent_synthesis = self.settings.read().await.agent_synthesis_enabled;

        // Opened here rather than by the loop, because a sub-agent runs its own
        // loop and must record into the turn that spawned it, not one of its
        // own. Cloning the context is what carries it down.
        let recorder =
            self.checkpoints()
                .await
                .begin_turn(turn.session_id, &workspace, turn.prompt);

        Agent::new(
            provider,
            registry,
            {
                let context = self
                    .tool_context(cancel)
                    .await
                    .with_checkpoints(recorder)
                    .with_session(turn.session_id);
                match turn.unattended {
                    Some(switch) => context.with_unattended(switch),
                    None => context,
                }
            },
            AgentConfig {
                system_prompt: prompt::build(
                    &workspace,
                    person_section,
                    skill_section,
                    instructions_section,
                    memory_section,
                    synthesis,
                    agent_synthesis,
                ),
                ..base
            },
        )
        // The same board the tool writes to, so what the model wrote on the
        // last iteration is what it reads on the next one.
        .with_plan(plan)
        .with_planning(planning)
    }

    /// The steps of a conversation's plan as they stand: what a frontend
    /// shows the person when a planning turn ends, to approve or not.
    pub async fn plan_steps(&self, session_id: &str) -> Vec<Step> {
        self.plan_board(session_id).await.steps()
    }

    /// Whether a conversation is planning. See [`crate::planning`].
    pub async fn is_planning(&self, session_id: &str) -> bool {
        self.planning.read().await.contains(session_id)
    }

    /// Starts or stops planning in a conversation, from its next turn.
    ///
    /// Never mid-turn: the turn running now was built with the tools it has,
    /// and keeps them. Approving a plan is this with `false`, followed by the
    /// message that says so.
    ///
    /// Starting drops whatever plan the conversation had. Planning is asking
    /// for a plan to approve, and an unfinished one carried in from earlier
    /// work would otherwise stand in for it: the model wouldn't be asked for
    /// the plan it described in prose, and a frontend would offer the old
    /// steps for approval as though they answered the new request.
    ///
    /// `log` is the conversation's transcript, which gets the change written
    /// into it so reopening the conversation reopens it planning or not; see
    /// [`Self::reopen`]. Written here rather than by each frontend so none of
    /// them can switch planning and forget to say so. `None` for a caller
    /// that can't reach the log right now, which can catch up later with
    /// [`Self::note_planning`], or one whose conversation is gone.
    pub async fn set_planning(&self, session_id: &str, on: bool, log: Option<&mut SessionLog>) {
        let started = {
            let mut planning = self.planning.write().await;
            if on {
                planning.insert(session_id.to_string())
            } else {
                planning.remove(session_id);
                false
            }
        };
        if started {
            self.forget_plan(session_id).await;
        }
        if let Some(log) = log {
            log.record_planning(on);
        }
    }

    /// Writes whether a conversation is planning into its transcript, if the
    /// transcript says otherwise.
    ///
    /// For a frontend whose log was lent to a running turn when planning was
    /// switched, to call once it has the log back.
    pub async fn note_planning(&self, session_id: &str, log: &mut SessionLog) {
        log.record_planning(self.is_planning(session_id).await);
    }

    /// Refuses a turn in a conversation whose files are set aside because
    /// another branch of it is in the workspace. Both frontends ask before
    /// building a turn. See [`crate::fork::ensure_on_disk`].
    ///
    /// Read from the conversation's own workspace, where its checkpoint log
    /// is, the same way a rewind finds it.
    pub async fn ensure_on_disk(&self, session_id: &str) -> Result<(), String> {
        // `workspace_of` lists every workspace directory to find this one.
        let id = session_id.to_string();
        let found = off_runtime_or_default(move || crate::sessions::workspace_of(&id)).await;
        let workspace = match found {
            Some(workspace) => workspace,
            None => self.workspace.read().await.clone(),
        };
        // Reads the conversation's whole checkpoint log, before every turn.
        let (store, session_id) = (self.checkpoints_for(&workspace), session_id.to_string());
        off_runtime("checking the checkpoints", move || {
            crate::fork::ensure_on_disk(&store, &session_id)
        })
        .await
    }

    /// The open workspace's checkpoint logs, for the turn about to record into
    /// them.
    ///
    /// Carries the clone limit from your settings. See
    /// [`crate::config::Settings::checkpoint_clone_limit_gb`].
    pub async fn checkpoints(&self) -> CheckpointStore {
        let gb = u64::from(self.settings.read().await.checkpoint_clone_limit_gb);
        CheckpointStore::new(crate::sessions::checkpoints_dir(
            &self.workspace.read().await,
        ))
        .with_clone_limit(gb.saturating_mul(1024 * 1024 * 1024))
    }

    /// One named workspace's checkpoint logs.
    ///
    /// What anything *reading* a conversation's history wants, because a
    /// checkpoint log is keyed by the workspace the conversation was held in
    /// rather than by the one open now. Asked against the wrong workspace the
    /// log is simply not there, and the answer is an empty history for a
    /// conversation that rewrote half the project — which is what listing and
    /// rewinding both used to do the moment somebody switched folders.
    pub fn checkpoints_for(&self, workspace: &Path) -> CheckpointStore {
        CheckpointStore::new(crate::sessions::checkpoints_dir(workspace))
    }

    /// Reads one turn back to an agent that did not write it.
    ///
    /// Assembled here for the reason `Self::build_agent` is: this is the
    /// second place a provider, a registry and a tool context come together,
    /// and the two of them agreeing about what an agent may do is the whole
    /// value of there being one host. What differs is everything a review does
    /// not need — no checkpoint recorder, no background jobs, no per-turn tools
    /// — and the absences are the design. With no recorder the reviewer cannot
    /// produce a rewindable write even if its tool list were wrong, which is
    /// the belt beside [`crate::review`]'s braces.
    ///
    /// Config is *not* refreshed first, unlike a turn. A review is about a turn
    /// that has already run, and re-reading `AGENTS.md` on the way in would
    /// change nothing about it while costing a walk of the workspace.
    ///
    /// The answer comes back to the caller and goes nowhere near the
    /// transcript. See [`crate::review`] for why that is not an omission.
    pub async fn review_turn(
        &self,
        provider: Arc<dyn Provider>,
        model: &str,
        session_id: &str,
        turn: u32,
        // Run it even if the same question has been answered. See
        // `crate::review::stored`.
        again: bool,
        cancel: CancellationToken,
    ) -> Result<crate::review::ReviewReport, String> {
        let workspace = self.workspace().await;
        let checkpoints = self.checkpoints_for(&workspace);

        // Everything up to the model call reads files — the checkpoint log,
        // the transcript, the stored review — so it runs on a blocking thread.
        let read = {
            let (workspace, session_id, model) =
                (workspace.clone(), session_id.to_string(), model.to_string());
            move || -> Result<Result<crate::review::ReviewReport, _>, String> {
                let changes = checkpoints.changes(&session_id, &workspace, turn)?;

                // What the turn said about itself, found through the id its
                // checkpoint shares with its transcript. Absent for a turn
                // recorded before the two were linked, which is then reviewed
                // on its diff alone, as every turn used to be.
                let claims = checkpoints
                    .conversation_turn(&session_id, turn)?
                    .and_then(|id| crate::sessions::turn_messages(&session_id, &id))
                    .and_then(|messages| crate::review::Claims::from_turn(&messages));
                let prepared = crate::review::prepare(changes, claims.as_ref(), turn, &model)?;

                if !again {
                    if let Some(kept) =
                        crate::review::stored(&workspace, &session_id, &prepared.fingerprint)
                    {
                        return Ok(Ok(kept));
                    }
                }
                Ok(Err(prepared))
            }
        };
        let prepared = match off_runtime("reading the turn", read).await? {
            Ok(kept) => return Ok(kept),
            Err(prepared) => prepared,
        };

        // The shared registry, which is the one a delegate gets: it holds no
        // `ask_user`, no chart tools, and no plan board, because those address
        // the person watching a conversation and a review is not one.
        let registry = self.registry.read().await.clone();

        let report = crate::review::run(
            provider,
            model,
            registry,
            self.review_context(cancel.clone()).await,
            prepared,
            turn,
            cancel,
        )
        .await?;
        let (stored, session_id) = (report.clone(), session_id.to_string());
        off_runtime_or_default(move || crate::review::store(&workspace, &session_id, &stored))
            .await;
        Ok(report)
    }

    /// The context a review's tools run in.
    ///
    /// [`Self::tool_context`] with three things left off, each an absence with
    /// a reason. No checkpoint recorder: nothing here writes, and a recorder
    /// would open a turn on a conversation that is not having one. No jobs: a
    /// reviewer that started a background command would leave it running for a
    /// review that has ended. No command output directory: it has no
    /// `run_command` to cut the output of.
    ///
    /// Hooks are kept. A guard a delegate could route around is not a guard,
    /// and this is a delegate by every measure but the one that spawned it.
    pub(super) async fn review_context(&self, cancel: CancellationToken) -> ToolContext {
        let workspace = self.workspace.read().await.clone();
        let permissions = self.permissions.read().await.clone();
        // The loaded skills' own directories, so a reviewer following a
        // procedure's "see references/…" can read it. Read-only, and it widens
        // nothing that may be written.
        let roots = self.catalog.read().await.dirs(&workspace);
        let hooks = self.hooks.read().await.clone();
        ToolContext::new(workspace, permissions, cancel)
            .with_readable_roots(roots)
            .with_hooks(hooks)
    }

    /// Where this workspace stands with git.
    ///
    /// Read on demand rather than cached: a user switches branches in a
    /// terminal beside this window, and a cached answer would be wrong exactly
    /// when it matters — the moment before someone commits a turn.
    pub async fn repo_status(&self) -> crate::git::RepoStatus {
        crate::git::Repo::status(&self.workspace.read().await.clone()).await
    }

    /// The branch this workspace is on, for the status and for stamping onto a
    /// new conversation.
    ///
    /// Read off disk rather than asked of git — see
    /// [`crate::git::branch_on_disk`] — because the status is pushed after
    /// nearly everything, and asking cost two git processes every time. Git is
    /// asked only when the disk does not settle it.
    pub async fn branch(&self) -> Option<String> {
        let workspace = self.workspace.read().await.clone();
        let on_disk = {
            let workspace = workspace.clone();
            tokio::task::spawn_blocking(move || crate::git::branch_on_disk(&workspace))
                .await
                .ok()
                .flatten()
        };
        match on_disk {
            Some(branch) => branch,
            None => crate::git::Repo::status(&workspace).await.branch,
        }
    }

    /// The hooks in force. Cloned rather than borrowed so a turn holds the set
    /// it started with, the same rule the agent roster follows.
    pub async fn hooks(&self) -> Arc<taurus_hooks::HookRunner> {
        self.hooks.read().await.clone()
    }

    /// Every hook that will run, for a listing.
    pub async fn hook_summaries(&self) -> Vec<taurus_hooks::HookSummary> {
        self.hooks.read().await.summaries()
    }

    /// Every hook the layers define, on or off, for Settings › Hooks.
    pub async fn hook_list(&self) -> Vec<config::HookView> {
        let workspace = self.workspace.read().await.clone();
        config::hook_listing(Some(&workspace))
    }

    /// Switches a hook on or off in one layer. See [`config::set_hook`].
    ///
    /// Only writes; the runner is rebuilt by the reload the caller runs, the
    /// same one that re-reads every hook problem.
    pub async fn set_hook(&self, name: &str, scope: Scope, enabled: bool) -> Result<(), String> {
        let workspace = self.workspace.read().await.clone();
        config::set_hook(Some(&workspace), name, scope, enabled)
    }

    /// The files hooks are read from, in precedence order.
    ///
    /// Answers "why is my hook not running" in the one case a listing cannot:
    /// in an untrusted workspace the project file is deliberately not among
    /// them, and a list that quietly omitted it would look like a bug.
    pub async fn hook_files(&self) -> Vec<PathBuf> {
        let workspace = self.workspace.read().await.clone();
        config::config_dirs(Some(&workspace))
            .iter()
            .map(|dir| taurus_hooks::config_file(dir))
            .collect()
    }

    pub async fn tool_context(&self, cancel: CancellationToken) -> ToolContext {
        let workspace = self.workspace.read().await.clone();
        // Where a command whose output had to be cut writes the whole of it.
        // Out of the project, keyed by workspace, beside the transcripts and
        // checkpoints it is the third kind of.
        let command_output = crate::sessions::output_dir(&workspace);
        // Read-only, and only what the session actually reaches for: the
        // skills it loaded, whose procedures point at their own bundled files
        // under the home directory, and the place a cut command's output was
        // written. Both are outside the workspace the guard otherwise confines
        // everything to, and neither widens what may be written.
        let mut readable = self.catalog.read().await.dirs(&workspace);
        readable.push(command_output.clone());
        let context = ToolContext::new(workspace, self.permissions.read().await.clone(), cancel)
            .with_readable_roots(readable)
            .with_command_output(command_output)
            // Carried on the context rather than looked up per call, so a
            // clone — which is how a sub-agent gets its context — goes through
            // the same hooks the parent does. A guard a delegate could route
            // around is not a guard.
            .with_hooks(self.hooks.read().await.clone())
            // The one thing on the context that is neither per turn nor per
            // call: a background command is read by the turns after the one
            // that started it, so a fresh set per turn would lose every one of
            // them.
            .with_jobs(self.jobs.clone())
            // The same for what earlier commands read of the workspace. Held
            // here rather than per turn, a turn's first command costs what its
            // second does.
            .with_sweep_cache(self.sweeps.clone());
        // On the context for the reason the hooks are: a delegate's edits are
        // checked by the same servers.
        match self.language_servers() {
            Some(lsp) => context.with_diagnostics(Arc::new(LspDiagnostics(lsp))),
            None => context,
        }
    }

    /// The language servers in force, if any. See [`Self::refresh_lsp`].
    pub fn language_servers(&self) -> Option<Arc<taurus_lsp::Lsp>> {
        let held = self.lsp.lock().unwrap_or_else(|e| e.into_inner());
        held.as_ref().map(|h| h.lsp.clone())
    }

    /// Makes the language servers match the workspace and its settings.
    ///
    /// None in a workspace that isn't trusted, whatever the settings say:
    /// starting rust-analyzer runs the project's build scripts, which is the
    /// project configuring this machine, the thing the trust prompt is the
    /// gate for. Built only when something moved, so a reload that changed
    /// nothing keeps the servers that are already warm; and built lazily, so
    /// nothing starts until a file one covers is read or written.
    pub(super) async fn refresh_lsp(&self, workspace: &Path) {
        let settings = self.settings.read().await.lsp.clone();
        let wanted = settings.enabled && crate::trust::is_trusted(workspace);
        let old = {
            let mut held = self.lsp.lock().unwrap_or_else(|e| e.into_inner());
            let current = held
                .as_ref()
                .is_some_and(|h| h.workspace == workspace && h.settings == settings);
            if wanted && current {
                return;
            }
            let old = held.take();
            if wanted {
                *held = Some(HeldLsp {
                    workspace: workspace.to_path_buf(),
                    lsp: Arc::new(taurus_lsp::Lsp::new(
                        workspace,
                        settings.specs(),
                        std::time::Duration::from_millis(u64::from(settings.timeout_ms)),
                    )),
                    settings,
                });
            }
            old
        };
        if let Some(old) = old {
            // Not waited for: a server that's slow to exit shouldn't hold a
            // folder switch.
            tokio::spawn(async move { old.lsp.shutdown().await });
        }
    }

    /// Ends every background command, for a window closing.
    ///
    /// Public because the app is what knows the window is going: nothing in
    /// the OS tidies up a child that outlived the call that spawned it.
    pub fn stop_background(&self) {
        self.jobs.stop_all();
        // Synchronously, like the jobs: nothing async is sure to run after
        // the window has gone.
        self.mcp.end_all_now();
        // Asked to exit where there's a runtime to ask from. Either way the
        // handles go, which ends each server's own process, and a server
        // also exits by itself when this process does: it was told this
        // process's id, and its stdin closes.
        let held = self.lsp.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let (Some(held), Ok(runtime)) = (held, tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move { held.lsp.shutdown().await });
        }
    }

    /// Every background command, for the window that draws them.
    ///
    /// Hands the host the terminal beside the conversation.
    ///
    /// The desktop calls this once, at startup, with every shell its dock will
    /// open. `read_terminal` is then offered on every turn, whether or not a
    /// shell is running, so the tool list holds still while the dock opens and
    /// closes. A closed dock or a shell without integration is answered by the
    /// tool itself. The CLI never calls this, and never gets the tool.
    pub fn set_terminal(&self, terminal: Option<Arc<dyn taurus_tools::blocks::TerminalReader>>) {
        *self.terminal.write().unwrap_or_else(|e| e.into_inner()) = terminal;
    }

    /// Hands the host the window's preview, which is what makes
    /// `open_preview` and `look_at_preview` worth offering. The app calls this
    /// once at startup; the CLI never does, and never gets the tools.
    pub fn set_preview(&self, eye: Option<Arc<dyn taurus_tools::builtin::preview::PreviewEye>>) {
        *self.preview.write().unwrap_or_else(|e| e.into_inner()) = eye;
    }

    fn preview(&self) -> Option<Arc<dyn taurus_tools::builtin::preview::PreviewEye>> {
        self.preview
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The terminal, if this frontend has one.
    fn terminal(&self) -> Option<Arc<dyn taurus_tools::blocks::TerminalReader>> {
        self.terminal
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The model reaches these through `check_command`; this is the other
    /// reader, and the two do not move each other's place in the output. See
    /// [`taurus_tools::Jobs`].
    pub fn jobs(&self) -> Vec<taurus_tools::BackgroundJob> {
        self.jobs.list()
    }

    /// What one background command has said after `cursor`.
    pub fn job_output(&self, id: u32, cursor: usize) -> Result<taurus_tools::JobOutput, String> {
        self.jobs.read(id, cursor)
    }

    /// Ends one background command, and waits for it to actually be gone.
    pub async fn stop_job(&self, id: u32) -> Result<String, String> {
        self.jobs.stop(id).await
    }

    pub async fn workspace(&self) -> PathBuf {
        self.workspace.read().await.clone()
    }

    /// Records the provider and model just used: globally, and for this
    /// workspace.
    ///
    /// The workspace's entry is what makes a repo reopen on the model it was
    /// last worked in; the global one is the starting point for a workspace
    /// that has no memory of its own yet. Both are kept in the user's home,
    /// never in the workspace: see [`config::last_used`].
    pub async fn remember_session(&self, provider_id: &str, model: &str) {
        let workspace = self.workspace.read().await.clone();
        // Logged rather than returned: remembering the model is a side
        // effect of a turn that has already happened, and a settings file
        // that won't parse is reported on its own by the next reload.
        if let Err(e) = config::edit_settings(Scope::Global, None, |s| {
            s.last_provider = Some(provider_id.to_string());
            s.last_model = Some(model.to_string());
        }) {
            tracing::warn!(error = %e, "could not remember the model");
        }
        if let Err(e) = config::remember_last_used(&workspace, provider_id, model) {
            tracing::warn!(error = %e, "could not remember this workspace's model");
        }

        let mut settings = self.settings.write().await;
        settings.last_provider = Some(provider_id.to_string());
        settings.last_model = Some(model.to_string());
    }

    /// This conversation's checklist, created on first use.
    pub(super) async fn plan_board(&self, session_id: &str) -> PlanBoard {
        if let Some(board) = self.plans.read().await.get(session_id) {
            return board.clone();
        }
        self.plans
            .write()
            .await
            .entry(session_id.to_string())
            .or_default()
            .clone()
    }

    /// Applies the person's edit to a conversation's checklist. See
    /// [`PlanBoard::edit`].
    pub async fn edit_plan(
        &self,
        session_id: &str,
        seen: &[Step],
        steps: Vec<Step>,
    ) -> Result<Option<(Vec<Step>, PlanEdit)>, EditRefused> {
        self.plan_board(session_id).await.edit(seen, steps)
    }

    /// Puts back what a conversation read from its transcript had in memory:
    /// its checklist, and whether it was planning. Every frontend that reopens
    /// a saved conversation calls this, so none of them reopens it differently.
    ///
    /// The board isn't saved — the model's `update_plan` calls and the
    /// person's edits are — so this replays both, in the order they happened,
    /// into a board nothing has written yet. Without it, a restart left the
    /// panel drawing a plan the model's reminder no longer carried.
    ///
    /// Planning is only ever turned on here, never off. A conversation this
    /// process already holds as planning is newer than its transcript, which
    /// says doing only when it never planned or a write didn't land. Turned on
    /// without [`Self::set_planning`], which would drop the plan just put back.
    pub async fn reopen(&self, loaded: &Loaded) {
        let session_id = &loaded.session.id;
        if let Some(plan) = replay_plan(&loaded.session.messages, &loaded.plan_edits) {
            self.plan_board(session_id).await.restore(plan);
        }
        if loaded.planning {
            self.planning.write().await.insert(session_id.clone());
        }
    }

    /// Drops a conversation's checklist.
    ///
    /// Called when a session is deleted. Without it the map is the one thing in
    /// the host that only ever grows — a few hundred bytes per conversation
    /// opened, which is nothing until a long-running window has opened a
    /// thousand of them.
    pub async fn forget_plan(&self, session_id: &str) {
        self.plans.write().await.remove(session_id);
    }

    pub async fn permissions(&self) -> Arc<PermissionEngine> {
        self.permissions.read().await.clone()
    }
}

/// A transcript's plan as it stood at the end: its steps, which of them the
/// person wrote, what they took off, and the edits the model hadn't answered
/// yet. `None` when it never had one.
///
/// Replays the model's accepted `update_plan` calls and the person's edits in
/// transcript order, through the same rule [`PlanBoard::set`] keeps: a list
/// that shares no step with the one before it is a new plan, and the person's
/// marks belonged to the old one. A call the harness refused never reached
/// the board, so it is skipped here too.
///
/// An edit is positioned by how many messages came before it, so one at
/// `after <= i` happened before the call in message `i`. Any accepted call
/// answers the edits before it, the way [`PlanBoard::set`] clears the note.
fn replay_plan(messages: &[Message], edits: &[PlanEditMark]) -> Option<RestoredPlan> {
    let accepted = accepted_calls(messages);
    let mut plan: Vec<Step> = Vec::new();
    let mut yours: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut pending: Option<PlanEdit> = None;
    let mut edits = edits.iter().peekable();
    let apply = |edit: &PlanEditMark,
                 plan: &mut Vec<Step>,
                 yours: &mut Vec<String>,
                 removed: &mut Vec<String>,
                 pending: &mut Option<PlanEdit>| {
        for text in &edit.edit.added {
            removed.retain(|t| t != text);
            yours.push(text.clone());
        }
        for text in &edit.edit.removed {
            yours.retain(|t| t != text);
            removed.push(text.clone());
        }
        *plan = edit.steps.clone();
        *pending = Some(match pending.take() {
            Some(earlier) => earlier.then(edit.edit.clone()),
            None => edit.edit.clone(),
        });
    };

    for (at, message) in messages.iter().enumerate() {
        while let Some(edit) = edits.next_if(|edit| edit.after <= at) {
            apply(edit, &mut plan, &mut yours, &mut removed, &mut pending);
        }
        for (position, block) in message.content.iter().enumerate() {
            let ContentBlock::ToolUse { name, input, .. } = block else {
                continue;
            };
            if name != UPDATE_PLAN_TOOL || !accepted.contains(&(at, position)) {
                continue;
            }
            let Ok(input) = serde_json::from_value::<UpdatePlanInput>(input.clone()) else {
                continue;
            };
            if !plan
                .iter()
                .any(|old| input.steps.iter().any(|s| s.text.trim() == old.text.trim()))
            {
                yours.clear();
                removed.clear();
            }
            plan = input.steps;
            pending = None;
        }
    }
    for edit in edits {
        apply(edit, &mut plan, &mut yours, &mut removed, &mut pending);
    }
    (!plan.is_empty()).then_some(RestoredPlan {
        steps: plan,
        yours,
        removed,
        pending,
    })
}

/// Which calls got a result that wasn't an error, by message and block.
///
/// Paired by [`taurus_provider::pair_tool_results`], the one rule for a history
/// whose ids repeat.
fn accepted_calls(messages: &[Message]) -> std::collections::HashSet<(usize, usize)> {
    taurus_provider::pair_tool_results(messages)
        .into_iter()
        .filter(|((at, position), _)| {
            matches!(
                messages[*at].content[*position],
                ContentBlock::ToolResult {
                    is_error: false,
                    ..
                }
            )
        })
        .map(|(_, call)| call)
        .collect()
}

/// The configured providers as a turn found them, for a delegation that names
/// its own model. See [`taurus_core::ModelResolver`].
///
/// A snapshot of the configs rather than the host, so a turn resolves against
/// the providers it started with, like every other thing it reads at the
/// start. The built providers are the host's own cache, so six delegations on
/// one provider share one connection and one keychain read, as a turn's own
/// requests do.
struct ProviderBook {
    configs: Vec<ProviderConfig>,
    built: Arc<std::sync::Mutex<super::BuiltProviders>>,
    generation: u64,
}

/// How close a name has to be to a provider's id to be taken for a typo of
/// it. Two edits catches `anthropc` and `olama` without catching an
/// organization's name in a model id.
const TYPO_DISTANCE: usize = 2;

impl ProviderBook {
    /// The provider `prefix` was probably meant to be, when it's nearly one.
    fn nearly(&self, prefix: &str) -> Option<&str> {
        self.configs
            .iter()
            .map(|c| c.id.as_str())
            .find(|id| edit_distance(id, prefix) <= TYPO_DISTANCE)
    }
}

#[async_trait::async_trait]
impl taurus_core::ModelResolver for ProviderBook {
    /// `provider/model` when the part before the first slash is a configured
    /// provider's id, and otherwise the whole name as a model on the
    /// conversation's provider: `meta-llama/Llama-3.3-70B` is a model, on an
    /// OpenAI-compatible server, not a provider called `meta-llama`. A prefix
    /// within [`TYPO_DISTANCE`] of a provider's id is refused instead, before
    /// a copy of the workspace is made for a delegate that would only fail.
    async fn resolve(&self, name: &str) -> Result<AgentModel, String> {
        let Some((prefix, model)) = name.split_once('/') else {
            return Ok(AgentModel {
                provider: None,
                model: name.to_string(),
            });
        };
        let model = model.trim();
        let Some(config) = self.configs.iter().find(|c| c.id == prefix) else {
            if let Some(meant) = self.nearly(prefix) {
                let ids: Vec<&str> = self.configs.iter().map(|c| c.id.as_str()).collect();
                return Err(format!(
                    "no provider '{prefix}' (did you mean '{meant}'?). Configured: {}",
                    ids.join(", ")
                ));
            }
            return Ok(AgentModel {
                provider: None,
                model: name.to_string(),
            });
        };
        if model.is_empty() {
            return Err(format!("'{name}' names provider '{prefix}' but no model"));
        }
        super::routes::has_key(config).await?;
        let provider =
            super::providers::build_and_keep(&self.built, self.generation, config.clone()).await?;
        Ok(AgentModel {
            provider: Some(provider),
            model: model.to_string(),
        })
    }
}

/// Levenshtein distance, for telling a typo from another name.
fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = if ca == *cb {
                prev
            } else {
                1 + prev.min(cur).min(row[j])
            };
            prev = cur;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod book_tests {
    use super::*;
    use taurus_core::ModelResolver;

    /// The refusal, for a resolution expected to be refused.
    fn refused(resolved: Result<AgentModel, String>) -> String {
        match resolved {
            Ok(m) => panic!("resolved to {} instead of being refused", m.model),
            Err(e) => e,
        }
    }

    fn book() -> ProviderBook {
        let configs: Vec<ProviderConfig> = serde_json::from_value(serde_json::json!([
            {"id": "ollama", "kind": "ollama", "base_url": "http://127.0.0.1:1"},
            {"id": "anthropic", "kind": "anthropic", "base_url": "https://api.anthropic.com",
             "api_key_env": "TAURUS_TEST_NO_SUCH_KEY_VAR"}
        ]))
        .unwrap();
        ProviderBook {
            configs,
            built: Arc::default(),
            generation: 0,
        }
    }

    #[tokio::test]
    async fn a_typo_of_a_provider_is_refused_and_says_which_it_meant() {
        let err = refused(book().resolve("anthropc/claude-sonnet-5-5").await);
        assert!(err.contains("did you mean 'anthropic'"), "{err}");
        let err = refused(book().resolve("olama/qwen3:8b").await);
        assert!(err.contains("'ollama'"), "{err}");
    }

    #[tokio::test]
    async fn an_organization_in_a_model_id_is_still_a_model() {
        let resolved = book().resolve("meta-llama/Llama-3.3-70B").await.unwrap();
        assert!(resolved.provider.is_none());
        assert_eq!(resolved.model, "meta-llama/Llama-3.3-70B");
    }

    #[tokio::test]
    async fn one_provider_is_built_once_however_many_delegations_name_it() {
        let book = book();
        let a = book.resolve("ollama/qwen3:8b").await.unwrap();
        let b = book.resolve("ollama/gemma3:27b").await.unwrap();
        assert!(Arc::ptr_eq(
            a.provider.as_ref().unwrap(),
            b.provider.as_ref().unwrap()
        ));
        assert_eq!(b.model, "gemma3:27b");
    }

    #[tokio::test]
    async fn a_provider_with_no_key_is_refused_before_anything_starts() {
        let err = refused(book().resolve("anthropic/claude-sonnet-5-5").await);
        assert!(err.contains("has no API key"), "{err}");
    }

    #[test]
    fn edit_distance_counts_edits() {
        assert_eq!(edit_distance("anthropic", "anthropc"), 1);
        assert_eq!(edit_distance("ollama", "meta-llama"), 5);
        assert_eq!(edit_distance("", "abc"), 3);
    }
}

#[cfg(test)]
mod replay_tests {
    use taurus_provider::Role;
    use taurus_tools::view::StepState;

    use super::*;

    fn call(id: &str, steps: &[(&str, &str)]) -> Message {
        let steps: Vec<_> = steps
            .iter()
            .map(|(text, state)| serde_json::json!({ "text": text, "state": state }))
            .collect();
        Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                id,
                UPDATE_PLAN_TOOL,
                serde_json::json!({ "steps": steps }),
            )],
        )
    }

    fn answered(id: &str) -> Message {
        Message::new(Role::User, vec![ContentBlock::tool_result(id, "ok")])
    }

    fn refused(id: &str) -> Message {
        Message::new(Role::User, vec![ContentBlock::tool_error(id, "no")])
    }

    fn edit(after: usize, steps: &[&str], added: &[&str], removed: &[&str]) -> PlanEditMark {
        PlanEditMark {
            after,
            steps: steps
                .iter()
                .map(|text| Step {
                    text: text.to_string(),
                    state: StepState::Todo,
                    active_form: None,
                    check: None,
                })
                .collect(),
            edit: PlanEdit {
                added: added.iter().map(|t| t.to_string()).collect(),
                removed: removed.iter().map(|t| t.to_string()).collect(),
                reordered: false,
            },
            at: 0,
        }
    }

    fn texts(steps: &[Step]) -> Vec<&str> {
        steps.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn the_last_accepted_list_wins_and_a_refused_one_never_happened() {
        let messages = [
            Message::user("go"),
            call("a", &[("One", "active")]),
            answered("a"),
            call("b", &[("One", "active"), ("One", "active")]),
            refused("b"),
        ];
        let plan = replay_plan(&messages, &[]).expect("a plan");
        assert_eq!(texts(&plan.steps), ["One"]);
    }

    #[test]
    fn an_edit_after_the_models_last_list_is_the_plan() {
        let messages = [
            Message::user("go"),
            call("a", &[("One", "active")]),
            answered("a"),
        ];
        let edits = [edit(3, &["One", "Two"], &["Two"], &[])];
        let plan = replay_plan(&messages, &edits).unwrap();
        assert_eq!(texts(&plan.steps), ["One", "Two"]);
        assert_eq!(plan.yours, ["Two"]);
        // The model never answered it, so it's still news.
        assert_eq!(plan.pending.unwrap().added, ["Two"]);
    }

    #[test]
    fn the_models_list_after_an_edit_keeps_the_users_marks() {
        let messages = [
            Message::user("go"),
            call("a", &[("One", "active"), ("Three", "todo")]),
            answered("a"),
            call("b", &[("One", "done"), ("Two", "active")]),
            answered("b"),
        ];
        let edits = [edit(3, &["One", "Two"], &["Two"], &["Three"])];
        let plan = replay_plan(&messages, &edits).unwrap();
        assert_eq!(texts(&plan.steps), ["One", "Two"]);
        assert_eq!(plan.yours, ["Two"]);
        assert_eq!(plan.removed, ["Three"]);
        assert_eq!(plan.pending, None, "the model's list answered it");
    }

    #[test]
    fn a_new_plan_leaves_the_old_ones_marks_behind() {
        let messages = [
            Message::user("go"),
            call("a", &[("One", "active")]),
            answered("a"),
            Message::user("something else"),
            call("b", &[("Other", "active")]),
            answered("b"),
        ];
        let edits = [edit(3, &["One", "Two"], &["Two"], &[])];
        let plan = replay_plan(&messages, &edits).unwrap();
        assert_eq!(texts(&plan.steps), ["Other"]);
        assert!(plan.yours.is_empty());
    }

    #[test]
    fn a_conversation_without_a_plan_restores_nothing() {
        assert!(replay_plan(&[Message::user("hi")], &[]).is_none());
    }

    #[test]
    fn a_call_is_answered_even_with_a_message_between_it_and_its_result() {
        let messages = [
            call("ptc_1", &[("One", "pending")]),
            Message::user("while you're at it"),
            answered("ptc_1"),
        ];
        let plan = replay_plan(&messages, &[]).expect("a plan");
        assert_eq!(plan.steps[0].text, "One");
    }

    /// One response with a read and a plan under the same id, in that order.
    fn a_read_then_a_plan(id: &str) -> Message {
        let mut both = call(id, &[("One", "pending")]);
        both.content.insert(
            0,
            ContentBlock::tool_use(id, "read_file", serde_json::json!({})),
        );
        both
    }

    #[test]
    fn two_calls_under_one_id_are_answered_in_the_order_they_went_out() {
        let answers = Message::new(
            Role::User,
            vec![
                ContentBlock::tool_result("x", "contents"),
                ContentBlock::tool_result("x", "ok"),
            ],
        );
        let plan = replay_plan(&[a_read_then_a_plan("x"), answers], &[]).expect("a plan");
        assert_eq!(plan.steps[0].text, "One");
    }

    #[test]
    fn both_of_two_calls_under_one_id_are_accepted_when_both_are_answered() {
        let mut both = a_read_then_a_plan("x");
        both.content.reverse();
        let answers = Message::new(
            Role::User,
            vec![
                ContentBlock::tool_result("x", "ok"),
                ContentBlock::tool_result("x", "contents"),
            ],
        );
        let accepted = accepted_calls(&[both, answers]);
        assert!(
            accepted.contains(&(0, 0)) && accepted.contains(&(0, 1)),
            "{accepted:?}"
        );
    }

    #[test]
    fn one_result_for_two_calls_under_one_id_answers_the_first() {
        // The read got it, so the plan never reached the board.
        assert!(replay_plan(&[a_read_then_a_plan("x"), answered("x")], &[]).is_none());

        // The plan went out first, so it's the plan that got it.
        let mut plan_first = call("x", &[("One", "pending")]);
        plan_first.content.push(ContentBlock::tool_use(
            "x",
            "read_file",
            serde_json::json!({}),
        ));
        assert!(replay_plan(&[plan_first, answered("x")], &[]).is_some());
    }

    #[test]
    fn an_old_call_left_unanswered_doesnt_take_a_newer_ones_result() {
        let messages = [
            call("x", &[("Abandoned", "pending")]),
            Message::user("never mind"),
            call("x", &[("Taken", "pending")]),
            answered("x"),
        ];
        let plan = replay_plan(&messages, &[]).expect("a plan");
        assert_eq!(plan.steps[0].text, "Taken");
    }

    #[test]
    fn a_repeated_id_later_on_doesnt_stand_in_for_an_earlier_refusal() {
        let messages = [
            call("ptc_1", &[("Refused", "pending")]),
            refused("ptc_1"),
            call("ptc_1", &[("Taken", "pending")]),
            answered("ptc_1"),
        ];
        let plan = replay_plan(&messages, &[]).expect("a plan");
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].text, "Taken");
    }
}
