//! Per-session agent OS thread — keeps running when the TUI focuses elsewhere.

use crate::agent::r#loop::AgentEvent;
use crate::agent::state::AgentState;
use crate::agent::AgentLoop;
use crate::ai::provider::Provider;
use crate::ai::types::Message;
use crate::permission::PendingPermission;
use crate::session::{SessionData, SessionStore};
use crossbeam_channel as channel;
use std::sync::Arc;
use std::time::Duration;

use super::helpers::summarize_api_messages;
use super::AppCommand;

struct SessionMeta {
    id: String,
    title: Option<String>,
    created_at: String,
    parent_id: Option<String>,
    branch_label: Option<String>,
}

impl SessionMeta {
    fn save(
        &mut self,
        store: &SessionStore,
        agent_loop: &AgentLoop,
        event_tx: &channel::Sender<AgentEvent>,
    ) -> bool {
        let state = agent_loop.state();
        let mut data = SessionData {
            id: self.id.clone(),
            title: self.title.clone(),
            parent_id: self.parent_id.clone(),
            branch_label: self.branch_label.clone(),
            created_at: self.created_at.clone(),
            updated_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            model: state.model.clone(),
            provider: state.provider.clone(),
            system_prompt: state.system_prompt.clone(),
            messages: state.messages.clone(),
            total_input_tokens: state.total_input_tokens,
            total_output_tokens: state.total_output_tokens,
            call_tree: serde_json::to_value(agent_loop.call_tree().snapshot()).ok(),
            todos: Some(crate::tools::todowrite::snapshot()),
            goal: state.goal.clone(),
            project_root: None,
        };
        data.ensure_title();
        data.stamp_project();
        self.title = data.title.clone();
        match store.save(&data) {
            Ok(()) => true,
            Err(message) => {
                let _ = event_tx.send(AgentEvent::SaveFailed { message });
                false
            }
        }
    }
}

pub struct SessionRuntime {
    pub id: String,
    pub command_tx: channel::Sender<AppCommand>,
    pub event_rx: channel::Receiver<AgentEvent>,
    pub abort_flag: crate::agent::AbortFlag,
    pub steer_queue: crate::agent::SteerQueue,
    pub turn_active: bool,
    pub stopped: bool,
    /// Stream events while this session was unfocused — replayed on re-attach.
    pub offline_events: Vec<AgentEvent>,
    /// True once the focused TUI has snapped chat for this runtime (includes user bubbles).
    pub has_ui_snapshot: bool,
}

/// Everything needed to boot one agent OS thread.
pub struct SessionRuntimeConfig {
    pub provider: Arc<dyn Provider>,
    pub model: String,
    pub timeout_secs: u64,
    pub approve: bool,
    pub max_iterations: usize,
    pub rlm_depth: u32,
    pub thinking_budget: Option<u32>,
    pub system_prompt: Option<String>,
    pub permission_tx: channel::Sender<PendingPermission>,
    pub id: String,
    pub created_at: String,
    pub title: Option<String>,
    pub parent_id: Option<String>,
    pub branch_label: Option<String>,
    pub messages: Vec<Message>,
    pub total_input_tokens: usize,
    pub total_output_tokens: usize,
    pub goal: Option<crate::agent::goal::GoalState>,
    pub todos: Option<Vec<crate::tools::todowrite::TodoItem>>,
}

impl SessionRuntimeConfig {
    #[allow(clippy::too_many_arguments)]
    pub fn from_session_data(
        data: &SessionData,
        provider: Arc<dyn Provider>,
        model: String,
        timeout_secs: u64,
        approve: bool,
        max_iterations: usize,
        rlm_depth: u32,
        thinking_budget: Option<u32>,
        system_prompt: Option<String>,
        permission_tx: channel::Sender<PendingPermission>,
    ) -> Self {
        let goal = data.goal.clone().filter(|g| {
            matches!(
                g.status,
                crate::agent::goal::GoalStatus::Active | crate::agent::goal::GoalStatus::Paused
            )
        });
        Self {
            provider,
            model,
            timeout_secs,
            approve,
            max_iterations,
            rlm_depth,
            thinking_budget,
            system_prompt: system_prompt.or_else(|| {
                if data.system_prompt.trim().is_empty() {
                    None
                } else {
                    Some(data.system_prompt.clone())
                }
            }),
            permission_tx,
            id: data.id.clone(),
            created_at: data.created_at.clone(),
            title: data.title.clone(),
            parent_id: data.parent_id.clone(),
            branch_label: data.branch_label.clone(),
            messages: data.messages.clone(),
            total_input_tokens: data.total_input_tokens,
            total_output_tokens: data.total_output_tokens,
            goal,
            todos: data.todos.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn empty_new(
        provider: Arc<dyn Provider>,
        model: String,
        timeout_secs: u64,
        approve: bool,
        max_iterations: usize,
        rlm_depth: u32,
        thinking_budget: Option<u32>,
        system_prompt: Option<String>,
        permission_tx: channel::Sender<PendingPermission>,
    ) -> Self {
        Self {
            provider,
            model,
            timeout_secs,
            approve,
            max_iterations,
            rlm_depth,
            thinking_budget,
            system_prompt,
            permission_tx,
            id: SessionStore::generate_id(),
            created_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            title: None,
            parent_id: None,
            branch_label: None,
            messages: Vec::new(),
            total_input_tokens: 0,
            total_output_tokens: 0,
            goal: None,
            todos: None,
        }
    }
}

pub fn spawn_session_runtime(cfg: SessionRuntimeConfig) -> SessionRuntime {
    let (command_tx, command_rx) = channel::unbounded::<AppCommand>();
    let (event_tx, event_rx) = channel::bounded::<AgentEvent>(1024);
    let abort_flag = crate::agent::AbortFlag::new();
    let steer_queue = crate::agent::SteerQueue::new();
    let abort_for_thread = abort_flag.clone();
    let steer_for_thread = steer_queue.clone();
    let id = cfg.id.clone();

    let provider_name = cfg.provider.name().to_string();
    let provider2 = cfg.provider;
    let model2 = cfg.model;
    let timeout = Duration::from_secs(cfg.timeout_secs);
    let timeout_secs = cfg.timeout_secs;
    let approve = cfg.approve;
    let max_iterations = cfg.max_iterations;
    let max_rlm_depth = cfg.rlm_depth;
    let thinking_budget = cfg.thinking_budget;
    let system_prompt_for_thread = cfg.system_prompt;
    let permission_tx = cfg.permission_tx;
    let mut meta = SessionMeta {
        id: cfg.id,
        title: cfg.title,
        created_at: cfg.created_at,
        parent_id: cfg.parent_id,
        branch_label: cfg.branch_label,
    };
    let resume_msgs = cfg.messages;
    let resume_goal = cfg.goal;
    let resume_todos = cfg.todos;

    // A failed spawn drops both channel endpoints; the event pump reports
    // the disconnect just as it would a worker that exited unexpectedly.
    let _ = std::thread::Builder::new().name("agent-session".into()).spawn(move || {
        // Tool-output sink is thread-local; bash/repl readers run on tokio
        // worker threads, so install the sink there too — otherwise live
        // tool output is silently dropped before it reaches the TUI.
        let rt = {
            let worker_sink = event_tx.clone();
            let Ok(rt) = tokio::runtime::Builder::new_multi_thread().worker_threads(2)
                .enable_all()
                .on_thread_start(move || {
                    crate::tools::output_sink::set_tool_output_sink(worker_sink.clone());
                })
                .build()
                else { return; };
            rt
        };
        rt.block_on(async move {
            let sp = system_prompt_for_thread
                .unwrap_or_else(crate::agent::default_system_prompt);

            let mut state = AgentState::new(model2, provider_name)
                .with_system_prompt(sp)
                .with_thinking_budget(thinking_budget);
            state.goal = resume_goal;
            state.total_input_tokens = cfg.total_input_tokens;
            state.total_output_tokens = cfg.total_output_tokens;

            for msg in resume_msgs {
                state.add_message(msg);
            }

            if let Some(todos) = resume_todos {
                crate::tools::todowrite::restore(todos);
            } else {
                crate::tools::todowrite::clear();
            }

            let cfg_full = crate::config::Config::load();
            let goal_verify = cfg_full.goal_verify.unwrap_or(true);
            let mut agent_loop = AgentLoop::new(provider2, state)
                .with_max_iterations(max_iterations)
                .with_abort(abort_for_thread.clone())
                .with_steer(steer_for_thread.clone())
                .with_rlm_depth(0, max_rlm_depth)
                .with_goal_verify(goal_verify)
                .with_exit_gates(cfg_full.auto_goal.unwrap_or(true))
                .with_verify_cmd(cfg_full.verify_cmd.clone());
            if !approve {
                agent_loop.set_permission_channel(permission_tx);
            }
            crate::tools::output_sink::set_tool_output_sink(event_tx.clone());
            agent_loop = agent_loop.with_event_sink(event_tx.clone());
            crate::tools::register_default_tools_with_rlm(&mut agent_loop, max_rlm_depth);
            {
                let mcp_cfg = crate::config::Config::load().mcp;
                if !mcp_cfg.servers.is_empty() {
                    let lines =
                        crate::mcp::attach_mcp_from_config(&mut agent_loop, &mcp_cfg).await;
                    for line in lines {
                        let _ = event_tx.send(AgentEvent::Status { message: line });
                    }
                }
            }

            let store = SessionStore::new();
            let mut snapshots = crate::tools::turn_snapshot::Snapshots::default();
            loop {
                let cmd = command_rx.recv().unwrap_or(AppCommand::Exit);
                match cmd {
                    AppCommand::Exit => break,
                    AppCommand::Revert => {
                        let result = snapshots.restore_last_turn();
                        let _ = event_tx.send(AgentEvent::RevertResult { result });
                    }
                    AppCommand::Compact => {
                        abort_for_thread.clear();
                        let _ = agent_loop
                            .compact_now(&mut |event: AgentEvent| {
                                let _ = event_tx.send(event);
                            })
                            .await;
                    }
                    AppCommand::ForkSession { label, at } => {
                        if !meta.save(&store, &agent_loop, &event_tx) { continue; }
                        match store.fork_at(&meta.id, at, label) {
                            Ok(forked) => {
                                meta.id = forked.id.clone();
                                snapshots = Default::default();
                                meta.created_at = forked.created_at.clone();
                                meta.title = forked.title.clone();
                                meta.parent_id = forked.parent_id.clone();
                                meta.branch_label = forked.branch_label.clone();
                                agent_loop.state_mut().messages = forked.messages.clone();
                                agent_loop.state_mut().goal = forked.goal.clone();
                                let _ = event_tx.send(AgentEvent::SessionMeta {
                                        id: meta.id.clone(),
                                        title: meta.title.clone(),
                                    });
                                if let Some(ref g) = forked.goal {
                                    let _ = event_tx.send(AgentEvent::GoalUpdate {
                                            summary: format!(
                                                "{}: {}",
                                                g.status.as_str(),
                                                g.condition
                                            ),
                                        });
                                }
                                let _ = event_tx.send(AgentEvent::ReloadTranscript {
                                        messages: forked.messages.clone(),
                                    });
                                let _ = event_tx.send(AgentEvent::TimelineSnapshot {
                                        entries: summarize_api_messages(&forked.messages),
                                    });
                                let _ = event_tx.send(AgentEvent::Status {
                                        message: format!(
                                            "forked → {} (parent {}){}",
                                            meta.id,
                                            meta.parent_id.as_deref().unwrap_or("?"),
                                            at.map(|n| format!(" @{n}")).unwrap_or_default()
                                        ),
                                    });
                            }
                            Err(e) => {
                                let _ = event_tx.send(AgentEvent::Error {
                                        message: format!("fork failed: {e}"),
                                    });
                            }
                        }
                    }
                    AppCommand::RequestTimeline => {
                        let entries = summarize_api_messages(&agent_loop.state().messages);
                        let _ = event_tx.send(AgentEvent::TimelineSnapshot { entries });
                    }
                    AppCommand::SetModel { model } => {
                        agent_loop.set_model(model.clone());
                        let _ = event_tx.send(AgentEvent::Status {
                                message: format!("model set to {model}"),
                            });
                    }
                    AppCommand::SetProvider { provider, model } => {
                        let pname = provider.name().to_string();
                        agent_loop.set_provider_and_model(provider, model.clone());
                        let _ = event_tx.send(AgentEvent::Status {
                                message: format!("provider {pname} · model {model}"),
                            });
                    }
                    AppCommand::SetMode { mode } => {
                        agent_loop.state_mut().set_mode(mode);
                        let _ = event_tx.send(AgentEvent::Status {
                                message: format!("mode set to {}", mode.as_str()),
                            });
                    }
                    AppCommand::SetSkillTools { tools } => {
                        let note = if tools.is_empty() {
                            agent_loop.state_mut().clear_skill_tools();
                            "skill tools cleared".to_string()
                        } else {
                            let joined = tools.join(", ");
                            agent_loop.state_mut().set_skill_tools(tools);
                            format!("skill tools: [{joined}]")
                        };
                        let _ = event_tx.send(AgentEvent::Status { message: note });
                    }
                    AppCommand::SetSystemPrompt { prompt } => {
                        agent_loop.state_mut().system_prompt = prompt;
                        let _ = event_tx.send(AgentEvent::Status {
                                message: "system prompt rebuilt".to_string(),
                            });
                    }
                    AppCommand::GoalSet { condition } => {
                        agent_loop.set_goal(condition.clone());
                        let _ = event_tx.send(AgentEvent::GoalUpdate {
                                summary: format!("active: {condition}"),
                            });
                        let _ = event_tx.send(AgentEvent::Status {
                                message: "◎ /goal set — starting turn".into(),
                            });
                    }
                    AppCommand::GoalClear => {
                        let msg = match agent_loop.clear_goal() {
                            Some(g) => format!("Goal cleared: {}", g.condition),
                            None => "No goal set".into(),
                        };
                        let _ = event_tx.send(AgentEvent::GoalUpdate {
                                summary: String::new(),
                            });
                        let _ = event_tx.send(AgentEvent::Status { message: msg });
                    }
                    AppCommand::GoalPause => {
                        let msg = if agent_loop.pause_goal() {
                            "Goal paused".into()
                        } else {
                            "No active goal to pause".into()
                        };
                        let _ = event_tx.send(AgentEvent::GoalUpdate {
                                summary: "paused".into(),
                            });
                        let _ = event_tx.send(AgentEvent::Status { message: msg });
                    }
                    AppCommand::GoalResume => {
                        let msg = if agent_loop.resume_goal() {
                            "Goal resumed".into()
                        } else {
                            "No paused goal to resume".into()
                        };
                        let summary = agent_loop
                            .state()
                            .goal
                            .as_ref()
                            .map(|g| format!("{}: {}", g.status.as_str(), g.condition))
                            .unwrap_or_default();
                        let _ = event_tx.send(AgentEvent::GoalUpdate { summary });
                        let _ = event_tx.send(AgentEvent::Status { message: msg });
                    }
                    AppCommand::GoalStatus => {
                        let s = agent_loop.state();
                        let msg = match &s.goal {
                            Some(g) => {
                                g.status_line(s.total_input_tokens, s.total_output_tokens)
                            }
                            None => "No goal set. Usage: /goal <condition>".into(),
                        };
                        let _ = event_tx.send(AgentEvent::Status { message: msg.clone() });
                        let _ = event_tx.send(AgentEvent::GoalUpdate {
                                summary: format!("STATUS\n{msg}"),
                            });
                    }
                    AppCommand::PersistSession => {
                        if !meta.save(&store, &agent_loop, &event_tx) { continue; }
                        let _ = event_tx.send(AgentEvent::Status {
                                message: format!("persisted session {}", meta.id),
                            });
                    }
                    AppCommand::SetTitle { title } => {
                        meta.title = Some(title.clone());
                        if !meta.save(&store, &agent_loop, &event_tx) { continue; }
                        let _ = event_tx.send(AgentEvent::Status {
                                message: format!("renamed to \"{title}\""),
                            });
                    }
                    AppCommand::Submit { text } => {
                        snapshots.begin_turn();
                        // Save before notifying the UI that the turn finished.
                        let mut outcome = None;
                        let result = tokio::time::timeout(
                            timeout,
                            snapshots.scope(agent_loop.run_with_current_abort(&text, &mut |event| {
                                if matches!(event, AgentEvent::Done | AgentEvent::Aborted | AgentEvent::Error { .. }) {
                                    outcome = Some(event);
                                } else {
                                    let _ = event_tx.send(event);
                                }
                            })),
                        ).await;
                        if result.is_err() {
                            agent_loop.state_mut().repair_tool_pairing();
                            steer_for_thread.clear();
                            outcome = Some(AgentEvent::Error {
                                message: format!("Turn timed out after {timeout_secs}s. Check completed changes before continuing."),
                            });
                        }
                        let _ = event_tx.send(AgentEvent::TreeUpdate {
                            tree: agent_loop.call_tree().clone(),
                        });
                        meta.save(&store, &agent_loop, &event_tx);
                        if let Some(ref t) = meta.title {
                            let _ = event_tx.send(AgentEvent::TitleUpdate { title: t.clone() });
                        }
                        let _ = event_tx.send(outcome.unwrap_or_else(|| AgentEvent::Error {
                            message: "Turn ended without a result".into(),
                        }));
                    }
                }
            }
        });
    });

    SessionRuntime {
        id,
        command_tx,
        event_rx,
        abort_flag,
        steer_queue,
        turn_active: false,
        stopped: false,
        offline_events: Vec::new(),
        has_ui_snapshot: false,
    }
}
