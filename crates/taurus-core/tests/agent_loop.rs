//! End-to-end tests for the agent loop against a scripted provider.

use std::sync::Arc;

use taurus_core::testing::{FakeProvider, ScriptedTurn};
use taurus_core::{Agent, AgentConfig, AgentError, Session, TurnRecorder, UiEvent};
use taurus_provider::{ContentBlock, Message, ProviderError, Role, StopReason, StreamEvent};
use taurus_tools::{
    AllowAll, DenyAll, PermissionEngine, PermissionPrompt, ToolContext, ToolRegistry,
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

struct Harness {
    agent: Agent,
    provider: Arc<FakeProvider>,
    cancel: CancellationToken,
    _dir: TempDir,
    workspace: std::path::PathBuf,
}

fn harness(turns: Vec<ScriptedTurn>) -> Harness {
    harness_with(turns, Box::new(AllowAll), AgentConfig::default(), 128_000)
}

fn harness_with(
    turns: Vec<ScriptedTurn>,
    prompt: Box<dyn PermissionPrompt>,
    config: AgentConfig,
    context_length: u32,
) -> Harness {
    harness_on(
        FakeProvider::with_context_length(turns, context_length),
        prompt,
        config,
    )
}

/// A harness on a provider the caller built, for the tests that care what the
/// backend can *do* — read images, say — rather than what it answers.
fn harness_on(
    provider: Arc<FakeProvider>,
    prompt: Box<dyn PermissionPrompt>,
    config: AgentConfig,
) -> Harness {
    harness_using(provider, prompt, config, ToolRegistry::with_builtins())
}

/// The one place a test agent is wired. Everything above it is a shorthand for
/// a common set of arguments; the registry is a parameter for the two tests
/// that need a tool the builtins do not provide.
fn harness_using(
    provider: Arc<FakeProvider>,
    prompt: Box<dyn PermissionPrompt>,
    config: AgentConfig,
    registry: ToolRegistry,
) -> Harness {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let cancel = CancellationToken::new();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        prompt,
    ));
    let tools = ToolContext::new(workspace.clone(), permissions, cancel.clone());
    let agent = Agent::new(provider.clone(), registry, tools, config);
    Harness {
        agent,
        provider,
        cancel,
        _dir: dir,
        workspace,
    }
}

fn recording(h: Harness, recorder: Arc<dyn TurnRecorder>) -> Harness {
    Harness {
        agent: h.agent.with_recorder(recorder),
        ..h
    }
}

/// A recorder that remembers how much of the conversation it was handed, and
/// when. How far a transcript got is the whole question here — a recorder
/// called only at the end would pass any assertion about content.
#[derive(Default)]
struct Spy {
    snapshots: tokio::sync::Mutex<Vec<usize>>,
    /// `start <continues>` and `end <outcome>`, in order.
    boundaries: tokio::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl TurnRecorder for Spy {
    async fn record(&self, session: &Session) {
        self.snapshots.lock().await.push(session.messages.len());
    }

    async fn turn_started(&self, _id: &str, continues: bool) {
        self.boundaries
            .lock()
            .await
            .push(format!("start {continues}"));
    }

    async fn turn_ended(&self, _id: &str, outcome: &str) {
        self.boundaries.lock().await.push(format!("end {outcome}"));
    }
}

/// Runs a turn and returns the outcome alongside every UI event emitted.
async fn run(
    h: &Harness,
    session: &mut Session,
    text: &str,
) -> (Result<taurus_core::TurnOutcome, AgentError>, Vec<UiEvent>) {
    let (tx, mut rx) = mpsc::channel(256);
    let collector = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            events.push(e);
        }
        events
    });
    let outcome = h.agent.run_turn(session, Message::user(text), tx).await;
    (outcome, collector.await.unwrap())
}

#[tokio::test]
async fn a_plain_answer_ends_the_turn_in_one_iteration() {
    let h = harness(vec![ScriptedTurn::text("Hello there")]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    let outcome = outcome.unwrap();
    assert_eq!(outcome.iterations, 1);
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    assert_eq!(session.messages.len(), 2, "user + assistant");
    assert_eq!(session.messages[1].text(), "Hello there");
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::TextDelta { text } if text == "Hello there")));
}

/// Every `TextDelta` in order, and how many events carried them.
fn text_deltas(events: &[UiEvent]) -> (String, usize) {
    let parts: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    (parts.concat(), parts.len())
}

#[tokio::test]
async fn a_run_of_tokens_crosses_to_the_ui_in_one_piece() {
    /*
     * One `UiEvent` per token means one serialize, one webview message and one
     * JS dispatch per token, and a small local model streams hundreds a second
     * — all of them competing with rendering for the same main thread. The
     * gathering window is short enough that a scripted turn, which streams with
     * no pauses at all, arrives inside a single one.
     *
     * The text itself has to survive intact: the frontend appends what it is
     * given, so a delta dropped or reordered here is a word missing from the
     * answer on screen.
     */
    let h = harness(vec![ScriptedTurn::tokens(&[
        "The ", "quick ", "brown ", "fox ", "jumps",
    ])]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    outcome.unwrap();
    let (text, pieces) = text_deltas(&events);
    assert_eq!(text, "The quick brown fox jumps");
    assert!(pieces < 5, "{pieces} events for 5 tokens is not coalescing");
    assert_eq!(session.messages[1].text(), "The quick brown fox jumps");
}

#[tokio::test]
async fn thinking_is_never_gathered_into_the_answer_beside_it() {
    // The two are separate messages on screen. A run of one absorbing the other
    // would put the model's reasoning into what it said out loud.
    let h = harness(vec![ScriptedTurn::thinks_then_says(
        &["let me ", "check"],
        &["Here ", "you ", "go"],
    )]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    outcome.unwrap();
    let (text, _) = text_deltas(&events);
    assert_eq!(text, "Here you go");

    let thinking: String = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::ThinkingDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thinking, "let me check");

    // And in that order, which the flush on a change of kind is what preserves.
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::ThinkingDelta { .. } => Some("thinking"),
            UiEvent::TextDelta { .. } => Some("text"),
            _ => None,
        })
        .collect();
    let first_text = kinds.iter().position(|k| *k == "text").unwrap();
    assert!(
        !kinds[first_text..].contains(&"thinking"),
        "thinking arrived after the answer began: {kinds:?}"
    );
}

#[tokio::test]
async fn a_stream_that_dies_mid_answer_still_shows_what_it_said() {
    // The gathered deltas are handed on before the failure is looked at. This
    // is also what `produced_output` promises — the loop refuses to retry a
    // stream that already put text on screen, so that text has to be on screen.
    let h = harness(vec![
        ScriptedTurn::transient_failure_after_text("half an ans"),
        ScriptedTurn::text("recovered"),
    ]);
    let mut session = Session::new("fake");
    let (_, events) = run(&h, &mut session, "hi").await;

    let (text, _) = text_deltas(&events);
    assert!(text.starts_with("half an ans"), "{text:?}");
}

#[tokio::test]
async fn a_call_written_as_text_runs_as_a_call() {
    // The local-model failure: tools offered through the API, and the call
    // written into the reply instead. Without the guard this ends the turn
    // on a reply that is JSON, with nothing written.
    let h = harness(vec![
        ScriptedTurn::tokens(&[
            "{\"name\": \"write_file\", ",
            "\"arguments\": {\"path\": \"note.txt\", \"content\": \"from text\"}}",
        ]),
        ScriptedTurn::text("Done."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "write a note").await;

    assert_eq!(outcome.unwrap().iterations, 2);
    assert_eq!(
        std::fs::read_to_string(h.workspace.join("note.txt")).unwrap(),
        "from text"
    );
    // Held, then read as a call: none of the JSON reached the screen.
    assert!(!events
        .iter()
        .any(|e| matches!(e, UiEvent::TextDelta { text } if text.contains("write_file"))));
}

#[tokio::test]
async fn json_naming_no_offered_tool_stays_the_answer() {
    let reply = "{\"name\": \"taurus\", \"version\": \"1.0\"}";
    let h = harness(vec![ScriptedTurn::text(reply)]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "show the manifest").await;

    assert_eq!(outcome.unwrap().iterations, 1);
    assert_eq!(session.messages.last().unwrap().text(), reply);
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::TextDelta { text } if text == reply)));
}

#[tokio::test]
async fn a_tool_call_runs_and_the_result_feeds_the_next_iteration() {
    let h = harness(vec![
        ScriptedTurn::tool_call(
            "t1",
            "write_file",
            serde_json::json!({
                "path": "note.txt", "content": "written by the agent"
            }),
        ),
        ScriptedTurn::text("Done."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "write a note").await;

    let outcome = outcome.unwrap();
    assert_eq!(outcome.iterations, 2);
    assert_eq!(
        std::fs::read_to_string(h.workspace.join("note.txt")).unwrap(),
        "written by the agent"
    );

    // The model must have seen the tool result on its second request.
    let last = h.provider.last_request().await.unwrap();
    let saw_result = last.messages.iter().any(|m| {
        m.content
            .iter()
            .any(|b| matches!(b, taurus_provider::ContentBlock::ToolResult { .. }))
    });
    assert!(saw_result, "second request omitted the tool result");

    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::ToolCallFinished { ok: true, .. })));
}

#[tokio::test]
async fn a_failing_tool_reports_back_to_the_model_instead_of_aborting() {
    let h = harness(vec![
        ScriptedTurn::tool_call(
            "t1",
            "read_file",
            serde_json::json!({"path": "missing.txt"}),
        ),
        ScriptedTurn::text("I could not read it."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "read missing.txt").await;

    assert!(outcome.is_ok(), "a tool failure must not fail the turn");
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::ToolCallFinished { ok: false, .. })));

    let error_result = session.messages.iter().any(|m| {
        m.content.iter().any(|b| {
            matches!(
                b,
                taurus_provider::ContentBlock::ToolResult { is_error: true, .. }
            )
        })
    });
    assert!(error_result, "the error was not recorded as a tool result");
}

#[tokio::test]
async fn a_denied_tool_tells_the_model_not_to_retry() {
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "x.txt", "content": "no"}),
            ),
            ScriptedTurn::text("Understood."),
        ],
        Box::new(DenyAll),
        AgentConfig::default(),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "write x").await;

    assert!(outcome.is_ok());
    assert!(
        !h.workspace.join("x.txt").exists(),
        "denied write touched the disk"
    );

    let told = session.messages.iter().any(|m| {
        m.content.iter().any(|b| match b {
            taurus_provider::ContentBlock::ToolResult { content, .. } => {
                content.to_text().contains("denied") && content.to_text().contains("Do not retry")
            }
            _ => false,
        })
    });
    assert!(told, "the model was not told the action was denied");
}

#[tokio::test]
async fn several_tool_calls_return_results_in_the_order_they_were_requested() {
    let h = harness(vec![
        ScriptedTurn::tool_calls(vec![
            ("a", "list_dir", serde_json::json!({})),
            ("b", "glob", serde_json::json!({"pattern": "**/*.none"})),
            ("c", "list_dir", serde_json::json!({})),
        ]),
        ScriptedTurn::text("ok"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "look around").await;
    assert!(outcome.is_ok());

    let results = session
        .messages
        .iter()
        .find(|m| {
            m.content
                .iter()
                .any(|b| matches!(b, taurus_provider::ContentBlock::ToolResult { .. }))
        })
        .expect("no tool results recorded");

    let ids: Vec<&str> = results
        .content
        .iter()
        .filter_map(|b| match b {
            taurus_provider::ContentBlock::ToolResult { tool_use_id, .. } => {
                Some(tool_use_id.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(ids, vec!["a", "b", "c"], "results were reordered");
}

#[tokio::test]
async fn an_answer_that_failed_partway_is_kept_as_it_was_shown() {
    let h = harness(vec![ScriptedTurn::transient_failure_after_text(
        "The answer is",
    )]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "what is it").await;
    assert!(outcome.is_err(), "{outcome:?}");
    let last = session.messages.last().expect("nothing kept");
    assert_eq!(last.role, Role::Assistant);
    let text = last.text();
    assert!(text.contains("The answer is"), "{text}");
    assert!(text.contains("cut off"), "{text}");
}

#[tokio::test]
async fn a_read_listed_after_a_write_reads_what_was_written() {
    let h = harness(vec![
        ScriptedTurn::tool_calls(vec![
            ("r0", "read_file", serde_json::json!({"path": "a.txt"})),
            (
                "w",
                "write_file",
                serde_json::json!({"path": "a.txt", "content": "after\n"}),
            ),
            ("r1", "read_file", serde_json::json!({"path": "a.txt"})),
            ("r2", "grep", serde_json::json!({"pattern": "after"})),
        ]),
        ScriptedTurn::text("ok"),
    ]);
    std::fs::write(h.workspace.join("a.txt"), "before\n").unwrap();
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "write then confirm").await;
    assert!(outcome.is_ok());

    let text_of = |id: &str| {
        session
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } if tool_use_id == id => Some(content.to_text()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no result for {id}"))
    };
    assert!(text_of("r0").contains("before"), "{}", text_of("r0"));
    assert!(text_of("r1").contains("after"), "{}", text_of("r1"));
    assert!(!text_of("r1").contains("before"), "{}", text_of("r1"));
    assert!(text_of("r2").contains("a.txt"), "{}", text_of("r2"));
    assert_eq!(results_in(&session), ["r0", "w", "r1", "r2"]);
}

#[tokio::test]
async fn a_call_the_output_limit_cut_off_is_answered_not_run() {
    let h = harness(vec![
        ScriptedTurn {
            events: vec![
                StreamEvent::ToolUseStart {
                    id: "whole".into(),
                    name: "list_dir".into(),
                },
                StreamEvent::ToolUseInputDelta {
                    id: "whole".into(),
                    json: "{}".into(),
                },
                StreamEvent::ToolUseEnd { id: "whole".into() },
                StreamEvent::ToolUseStart {
                    id: "cut".into(),
                    name: "write_file".into(),
                },
                StreamEvent::ToolUseInputDelta {
                    id: "cut".into(),
                    json: r#"{"path": "big.txt", "content": "aaaa"#.into(),
                },
                StreamEvent::ToolUseEnd { id: "cut".into() },
            ],
            stop: StopReason::MaxTokens,
            failure: None,
            stopped: false,
        },
        ScriptedTurn::text("ok"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "write a big file").await;
    assert!(outcome.is_ok());

    assert!(!h.workspace.join("big.txt").exists());
    let result = |id: &str| {
        session
            .messages
            .iter()
            .flat_map(|m| &m.content)
            .find_map(|b| match b {
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                    ..
                } if tool_use_id == id => Some((content.to_text(), *is_error)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no result for {id}"))
    };
    let (text, failed) = result("cut");
    assert!(failed, "{text}");
    assert!(text.contains("output limit"), "{text}");
    // A call that finished before the limit is whole, and runs.
    let (text, failed) = result("whole");
    assert!(!failed, "{text}");
}

#[tokio::test]
async fn an_unparseable_prompted_call_gets_syntax_guidance_not_a_missing_tool_error() {
    let h = harness(vec![
        ScriptedTurn::tool_call(
            "t1",
            taurus_provider::prompted::MALFORMED_TOOL,
            serde_json::json!("garbage"),
        ),
        ScriptedTurn::text("Retrying."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do something").await;
    assert!(outcome.is_ok());

    let guidance = session.messages.iter().any(|m| {
        m.content.iter().any(|b| match b {
            taurus_provider::ContentBlock::ToolResult { content, .. } => {
                content.to_text().contains("<tool_call>")
            }
            _ => false,
        })
    });
    assert!(
        guidance,
        "the model got no guidance on how to fix its syntax"
    );
}

#[tokio::test]
async fn the_iteration_ceiling_stops_a_model_stuck_in_a_tool_loop() {
    // Every round calls a tool, so only the ceiling can end this.
    let mut turns: Vec<ScriptedTurn> = (0..4)
        .map(|_| ScriptedTurn::tool_call("t", "list_dir", serde_json::json!({})))
        .collect();
    turns.push(ScriptedTurn::text(
        "Listed it four times; the config is still unread.",
    ));
    let config = AgentConfig {
        max_iterations: 4,
        ..Default::default()
    };
    let h = harness_with(turns, Box::new(AllowAll), config, 128_000);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "spin").await;

    assert!(matches!(outcome, Err(AgentError::IterationLimit(4))));
    // Four rounds, then the one that answers the harness's request to sum up.
    assert_eq!(h.provider.request_count().await, 5);
    assert!(events.iter().any(|e| matches!(e, UiEvent::Error { .. })));
    let last = session.messages.last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert!(last.text().contains("still unread"), "{}", last.text());
}

#[tokio::test]
async fn a_turn_out_of_rounds_can_be_continued_until_the_request_is_out_of_turns() {
    let turns = (0..30)
        .map(|_| ScriptedTurn::tool_call("t", "list_dir", serde_json::json!({})))
        .collect();
    let config = AgentConfig {
        max_iterations: 2,
        ..Default::default()
    };
    let h = harness_with(turns, Box::new(AllowAll), config, 128_000);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "spin").await;

    assert!(matches!(outcome, Err(AgentError::IterationLimit(2))));
    assert_eq!(
        session.interrupted,
        Some(taurus_core::Interrupted {
            attempts: 1,
            unanswered: 0,
            cause: taurus_core::Cause::Ceiling,
        }),
        "continuable live, without reopening"
    );
    assert!(
        matches!(
            events.last(),
            Some(UiEvent::OutOfRounds {
                attempts: 1,
                max_attempts: 3
            })
        ),
        "the window is told after the error, so it can offer Continue: {events:?}"
    );

    // Continued: a fresh set of rounds, under words that withdraw the
    // harness's request to summarize.
    let (tx, _rx) = mpsc::channel(256);
    let again = h.agent.continue_turn(&mut session, tx).await;
    assert!(matches!(again, Err(AgentError::IterationLimit(2))));
    // Two rounds and a summing up, each time.
    assert_eq!(h.provider.request_count().await, 6);
    assert!(session
        .messages
        .iter()
        .any(|m| m.text() == taurus_core::CEILING_CONTINUE_PROMPT));
    assert_eq!(session.interrupted.as_ref().unwrap().attempts, 2);

    let (tx, _rx) = mpsc::channel(256);
    let _ = h.agent.continue_turn(&mut session, tx).await;
    assert_eq!(session.interrupted.as_ref().unwrap().attempts, 3);

    // The third was the last one this request gets.
    let (tx, _rx) = mpsc::channel(256);
    let spent = h.agent.continue_turn(&mut session, tx).await;
    assert!(matches!(spent, Err(AgentError::Refused(_))), "{spent:?}");
    assert_eq!(
        h.provider.request_count().await,
        9,
        "a refusal asks nothing"
    );

    // A typed message is a new request, and gets its own three.
    let (outcome, _) = run(&h, &mut session, "try a different approach").await;
    assert!(matches!(outcome, Err(AgentError::IterationLimit(2))));
    assert_eq!(session.interrupted.as_ref().unwrap().attempts, 1);
}

#[tokio::test]
async fn cancellation_before_a_turn_starts_returns_immediately() {
    let h = harness(vec![ScriptedTurn::text("should not be reached")]);
    h.cancel.cancel();
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;

    let outcome = outcome.unwrap();
    assert_eq!(outcome.stop_reason, StopReason::Canceled);
    assert_eq!(h.provider.request_count().await, 0);
}

#[tokio::test]
async fn cancellation_partway_through_stops_the_loop_without_a_further_request() {
    // Cancel fires as the provider serves the second request, so the loop must
    // stop there rather than continuing to a third.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let cancel = CancellationToken::new();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let tools = ToolContext::new(workspace, permissions, cancel.clone());
    let provider = FakeProvider::cancelling_after(
        vec![
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({})),
            ScriptedTurn::tool_call("t2", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("unreached"),
        ],
        2,
    );
    let agent = Agent::new(
        provider.clone(),
        ToolRegistry::with_builtins(),
        tools,
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let outcome = agent
        .run_turn(&mut session, Message::user("go"), tx)
        .await
        .unwrap();

    assert_eq!(outcome.stop_reason, StopReason::Canceled);
    assert_eq!(
        provider.request_count().await,
        2,
        "the loop kept going after cancellation"
    );
}

#[tokio::test]
async fn stop_while_a_tool_call_is_streaming_answers_every_call_it_leaves() {
    // Every hosted API refuses a history holding a tool call with no result
    // after it. Stop arriving while the model is still writing a call must not
    // leave one, or the next message in the conversation gets a 400 — and so
    // does every one after it, because the call is still there.
    use taurus_provider::StreamEvent;
    let h = harness(vec![ScriptedTurn::stopped_after(vec![
        StreamEvent::ToolUseStart {
            id: "t1".into(),
            name: "list_dir".into(),
        },
        StreamEvent::ToolUseInputDelta {
            id: "t1".into(),
            json: "{}".into(),
        },
        StreamEvent::ToolUseEnd { id: "t1".into() },
        // Cut off half-way through its arguments.
        StreamEvent::ToolUseStart {
            id: "t2".into(),
            name: "write_file".into(),
        },
        StreamEvent::ToolUseInputDelta {
            id: "t2".into(),
            json: r#"{"path": "a.txt", "con"#.into(),
        },
    ])]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "write it").await;
    assert_eq!(outcome.unwrap().stop_reason, StopReason::Canceled);

    let calls: Vec<(String, serde_json::Value)> = session
        .messages
        .iter()
        .flat_map(|m| {
            m.tool_uses()
                .map(|(id, _, input)| (id.to_string(), input.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(calls.len(), 2, "{calls:?}");
    // A call cut off mid-arguments has none that parse, and `null` is refused
    // as a call's input on its own.
    assert!(
        calls.iter().all(|(_, input)| input.is_object()),
        "{calls:?}"
    );

    let last = session.messages.last().expect("the turn wrote something");
    assert_eq!(last.role, Role::User);
    let answered: Vec<&str> = last
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_use_id,
                is_error: true,
                ..
            } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(answered, ["t1", "t2"]);
    assert!(
        !h.workspace.join("a.txt").exists(),
        "a call answered as canceled was run anyway"
    );
}

#[tokio::test]
async fn superseded_tool_output_is_trimmed_instead_of_summarized() {
    let h = harness_with(
        // One turn only. A second would mean the summarizer ran.
        vec![ScriptedTurn::text("Carrying on.")],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        // Big enough to hold the tool schemas and still have a budget left to
        // be over and then under. The nine built-in tools are around 1,650
        // tokens of every request before a single message is added, and those
        // count now — a window that cannot fit them has no room to trim into.
        8_000,
    );

    // The same file read four times over. Only the last answer is current, so
    // three bulky results are dead weight the trim pass can collapse.
    let mut session = Session::new("fake");
    for i in 0..4 {
        session.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                format!("t{i}"),
                "read_file",
                serde_json::json!({ "path": "a.rs" }),
            )],
        ));
        session.push(Message::new(
            Role::User,
            vec![ContentBlock::tool_result(
                format!("t{i}"),
                "fn main() {}\n".repeat(600),
            )],
        ));
    }
    let before = session.messages.len();

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok());

    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::ContextTrimmed { .. })),
        "the trim pass did not run: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "trimming got under budget, so nothing should have been summarized"
    );
    assert_eq!(
        h.provider.request_count().await,
        1,
        "a summarizer request was made when trimming was enough"
    );

    // Trimming shortens messages rather than removing them, which is what keeps
    // every tool call paired with a result.
    assert_eq!(session.messages.len(), before + 2);
    let trimmed = match &session.messages[1].content[0] {
        ContentBlock::ToolResult { content, .. } => content.clone(),
        other => panic!("expected a tool result, got {other:?}"),
    };
    let trimmed = trimmed.to_text();
    assert!(trimmed.contains("called again later"), "{trimmed}");
}

#[tokio::test]
async fn every_request_says_how_full_the_window_is() {
    // There was nothing. A turn's usage was reported at the end and the app
    // dropped it, so a conversation approaching its ceiling looked exactly
    // like one that was not — until the harness started summarizing for
    // reasons nobody could see.
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        AgentConfig::default(),
        20_000,
    );

    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hello").await;
    assert!(outcome.is_ok());

    let readings: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::ContextUsed { used, window, .. } => Some((*used, *window)),
            _ => None,
        })
        .collect();

    assert_eq!(readings.len(), 2, "one before each request: {readings:?}");
    for (_, window) in &readings {
        assert_eq!(*window, 20_000, "the window is carried with the reading");
    }
    // A near-empty conversation still costs the tool schemas, which is exactly
    // what a reading taken off the messages would have missed.
    assert!(
        readings[0].0 > 1_000,
        "the reading left out everything but the messages: {:?}",
        readings[0]
    );
    assert!(readings[1].0 > readings[0].0, "{readings:?}");

    // Where compaction starts goes with the reading, so the meter can say
    // "summarizing" at the harness's point rather than at a guess.
    for event in &events {
        if let UiEvent::ContextUsed { window, budget, .. } = event {
            assert!(*budget > 0 && *budget < *window, "{budget} of {window}");
        }
    }
}

#[tokio::test]
async fn a_turn_totals_the_cache_reads_of_every_request_in_it() {
    // The turn's total kept input and output and dropped the rest, so the turn
    // event, the session total and the turn span all said a cached session had
    // read nothing from its cache.
    let cached = |mut turn: ScriptedTurn| {
        turn.events.push(StreamEvent::Usage {
            usage: taurus_provider::TokenUsage {
                cache_read_input_tokens: Some(300),
                reasoning_tokens: Some(7),
                ..Default::default()
            },
        });
        turn
    };
    let h = harness(vec![
        cached(ScriptedTurn::tool_call(
            "t1",
            "list_dir",
            serde_json::json!({}),
        )),
        cached(ScriptedTurn::text("Done.")),
    ]);

    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hello").await;
    let outcome = outcome.expect("the turn finishes");

    assert_eq!(outcome.usage.cache_read_input_tokens, Some(600));
    assert_eq!(outcome.usage.reasoning_tokens, Some(14));
    assert_eq!(session.usage.cache_read_input_tokens, Some(600));
    let reported = events.iter().find_map(|e| match e {
        UiEvent::TurnFinished { usage, .. } => Some(usage.cache_read_input_tokens),
        _ => None,
    });
    assert_eq!(reported, Some(Some(600)));
}

#[tokio::test]
async fn the_budget_counts_what_the_messages_cannot_see() {
    // A conversation well under the window, and a system prompt that is not.
    // Measured by its messages alone this session has room to spare; measured
    // as a request it is over, and the request is what the provider has to fit.
    let h = harness_with(
        vec![ScriptedTurn::text("SUMMARY"), ScriptedTurn::text("Done.")],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            // ~2,500 tokens of standing instructions, which is an ordinary
            // AGENTS.md plus a skills catalog. With the tool schemas beside it
            // the request carries about 4,150 tokens before a message is added.
            system_prompt: "x".repeat(10_000),
            ..Default::default()
        },
        20_000,
    );

    let mut session = Session::new("fake");
    for i in 0..12 {
        session.push(Message::user(format!("message {i} {}", "y".repeat(4_400))));
    }
    // Under budget on its own: 0.8 * 20,000 = 16,000.
    assert!(
        session.estimated_tokens() < 16_000,
        "the fixture is over budget on messages alone, which is not the case \
         under test: {}",
        session.estimated_tokens()
    );

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "the prompt was over the window and nothing was compacted: {events:?}"
    );
}

#[tokio::test]
async fn what_a_request_really_cost_replaces_the_estimate() {
    // The provider counts the whole prompt and reports it. That number is the
    // only exact one available, and it is what the next budget works from.
    let h = harness(vec![
        ScriptedTurn::text("First."),
        ScriptedTurn::text("Second."),
    ]);

    let mut session = Session::new("fake");
    assert!(session.last_request.is_none(), "nothing measured yet");

    let (outcome, _) = run(&h, &mut session, "hello").await;
    assert!(outcome.is_ok());

    let measured = session.last_request.expect("a measurement");
    // The fake charges for the system prompt and every tool schema, so the
    // anchor recorded beside the count is what the messages could never have
    // shown.
    assert!(
        measured.estimated_overhead > 1_000,
        "the built-in tool schemas alone are around 1,650 tokens; got {}",
        measured.estimated_overhead
    );
    assert_eq!(
        measured.input_tokens,
        h.provider
            .last_request()
            .await
            .map(|r| {
                let system = r.system.as_deref().unwrap_or("").len();
                let tools: usize = r
                    .tools
                    .iter()
                    .map(|t| t.name.len() + t.description.len() + t.input_schema.to_string().len())
                    .sum();
                r.messages
                    .iter()
                    .map(taurus_core::session::estimate_message)
                    .sum::<u32>()
                    + ((system + tools) / 4) as u32
            })
            .unwrap(),
        "the measurement is not of the request that was sent"
    );

    // And it is the whole prompt, not the messages: the two differ by the
    // overhead, which is the entire point of keeping it.
    assert!(measured.input_tokens > measured.estimated_messages);
}

#[tokio::test]
async fn a_backend_that_reports_nothing_leaves_the_estimate_alone() {
    // Zero is not a measurement. Taking it at face value would say the whole
    // prompt cost nothing and turn compaction off for the rest of the session.
    let mut session = Session::new("fake");
    // Enough history for a reading to mean something; see
    // `MIN_CALIBRATION_SAMPLE`.
    session.push(Message::user("y".repeat(40_000)));
    let estimated = session.estimated_tokens();

    session.record_request(0, 50);
    assert!(session.last_request.is_none());
    assert_eq!(
        session.estimated_prompt_tokens(50),
        estimated + 50,
        "with nothing measured the estimate stands on its own"
    );

    // And a real one is used: this backend counted half again what the
    // messages were estimated at, over a 50-token fixed part.
    session.record_request((estimated as f32 * 1.5) as u32 + 50, 50);
    let expected = (estimated as f32 * 1.5) as u32 + 50;
    assert!(
        session.estimated_prompt_tokens(50).abs_diff(expected) <= 2,
        "the measurement did not replace the estimate: {} vs {expected}",
        session.estimated_prompt_tokens(50)
    );
}

#[tokio::test]
async fn a_window_too_small_for_the_prompt_says_so_rather_than_summarizing_at_it() {
    // Nothing here is a message, so no amount of summarizing changes it. This
    // used to be a turn that summarized on every iteration and never got under
    // budget, saying nothing about why.
    let h = harness_with(
        vec![ScriptedTurn::text("Done.")],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        // The built-in tool schemas alone are around 1,650 tokens.
        2_000,
    );

    let mut session = Session::new("fake");
    session.push(Message::user("hello"));
    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let said: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(said.len(), 1, "said once, or not at all: {said:?}");
    assert!(said[0].contains("tool definitions"), "{}", said[0]);
    assert!(said[0].contains("Summarizing cannot help"), "{}", said[0]);
    assert_eq!(
        h.provider.request_count().await,
        1,
        "a summarizer was asked to solve something it cannot"
    );
}

#[tokio::test]
async fn a_tail_too_large_to_summarize_around_says_so_once() {
    // One enormous recent result — a whole file, a long build log — and the
    // messages that could be summarized are not the problem.
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        20_000,
    );

    let mut session = Session::new("fake");
    for i in 0..4 {
        session.push(Message::user(format!("old {i}")));
    }
    session.push(Message::user("x".repeat(60_000)));

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let said: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(
        said.len(),
        1,
        "said once per turn, not per iteration: {said:?}"
    );
    assert!(said[0].contains("most recent messages"), "{}", said[0]);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "it summarized anyway"
    );
}

#[tokio::test]
async fn a_summarizer_that_fails_is_not_asked_again_this_turn() {
    // The session stays over budget for the whole turn, so every iteration
    // reaches the compaction check. One broken summarizer request used to
    // become one per iteration — up to `max_iterations` of them — and with the
    // reason swallowed, a gateway answering with a 404 looked from the outside
    // like the context quietly filling up.
    let h = harness_with(
        vec![
            // Consumed by the summarizer, which fails.
            ScriptedTurn::permanent_failure(),
            // The turn carries on: a tool call, then an answer. The second
            // iteration reaches the compaction check with the session still
            // over budget.
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("Carrying on."),
        ],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        // The built-in tool schemas are about 1,650 tokens of every request,
        // so a window that small has no usable room at all — which the harness
        // now says out loud instead of summarizing at it.
        8_000,
    );

    let mut session = Session::new("fake");
    for i in 0..20 {
        session.push(Message::user(format!(
            "old message {i} {}",
            "x".repeat(1_200)
        )));
    }

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let summarizer_requests = h
        .provider
        .seen
        .lock()
        .await
        .iter()
        // The summarizer's requests are the ones whose whole answer has a
        // shape; a turn's own never do.
        .filter(|r| r.response_schema.is_some())
        .count();
    assert_eq!(
        summarizer_requests, 1,
        "the summarizer was asked again after failing"
    );

    // And the reason reaches the reader, once, in the provider's own words.
    let said: Vec<&String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("could not be summarized"), "{}", said[0]);
    assert!(said[0].contains("invalid api key"), "{}", said[0]);

    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "nothing was summarized, so nothing was compacted"
    );
}

/// The room a large window buys is room the budget actually spends.
///
/// A flat fraction could not do this. Eighty percent of 400,000 is 320,000, so
/// a history of 340,000 tokens was summarized — throwing away detail to protect
/// 80,000 tokens of headroom for a reply capped at 32,000. What is held back is
/// the reply now, so this conversation simply fits.
#[tokio::test]
async fn a_large_window_holds_history_a_flat_fraction_would_have_summarized() {
    let h = harness_with(
        // One turn only. A second would mean the summarizer ran.
        vec![ScriptedTurn::text("Carrying on.")],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        400_000,
    );

    // ~340,000 tokens: over the 320,000 a flat 0.8 would have allowed, under
    // the 368,000 left once the reply's 32,000 is set aside.
    let mut session = Session::new("fake");
    for i in 0..400 {
        session.push(Message::user(format!(
            "old message {i} {}",
            "x".repeat(3_400)
        )));
    }
    let before = session.messages.len();

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(
        session.messages.len(),
        before + 2,
        "history was compacted: only the prompt and the answer should have been added"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "a conversation that fits was summarized anyway"
    );
}

#[tokio::test]
async fn history_is_compacted_when_it_outgrows_the_context_window() {
    let h = harness_with(
        vec![
            // First request triggers compaction; the summarizer answers, then
            // the real turn runs.
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        // The built-in tool schemas are about 1,650 tokens of every request,
        // so a window that small has no usable room at all — which the harness
        // now says out loud instead of summarizing at it.
        8_000,
    );

    let mut session = Session::new("fake");
    for i in 0..20 {
        session.push(Message::user(format!(
            "old message {i} {}",
            "x".repeat(1_200)
        )));
    }
    let before = session.messages.len();

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok());

    assert!(
        session.messages.len() < before,
        "history was not compacted: {} -> {}",
        before,
        session.messages.len()
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::Compacted { .. })));
    assert!(
        session.messages[0]
            .text()
            .contains("SUMMARY OF EARLIER WORK"),
        "the summary did not replace the dropped history"
    );
}

#[tokio::test]
async fn the_kept_tail_leaves_room_for_the_prompt_on_a_small_window() {
    // The shape an 8k eval ended on. The recent tail was held to half the
    // budget, which ignored the system prompt and the tools: here they come
    // to more than half of it, so eight recent messages that fit under that
    // half could not fit beside them, and the turn stopped saying the tail
    // left no room. Held to half of what the messages may use, fewer are
    // kept, the rest is summarized, and the turn goes on.
    let h = harness_with(
        vec![
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        Box::new(AllowAll),
        AgentConfig {
            // About 2,000 tokens; with the tools' 1,650, over half of the
            // 6,000 an 8k window leaves past the reply reserve.
            system_prompt: "Be careful. ".repeat(670),
            ..Default::default()
        },
        8_000,
    );
    let mut session = Session::new("fake");
    // About 400 tokens each: seven of them come in under half the budget.
    for i in 0..20 {
        session.push(Message::user(format!("message {i} {}", "x".repeat(1_600))));
    }

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "{events:?}"
    );
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::Compacted { .. })));
}

#[tokio::test]
async fn a_large_window_keeps_more_than_eight_messages_when_it_summarizes() {
    // 64 messages of about 4,000 tokens each, on a 262,144-token window: well
    // over the budget, and nothing in it is tool output trimming could shrink.
    // Half the budget is about 115,000 tokens, room for some 28 of them; the
    // old fixed ceiling of eight kept 32,000.
    let h = harness_with(
        vec![
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        Box::new(AllowAll),
        AgentConfig::default(),
        262_144,
    );
    let mut session = Session::new("fake");
    for i in 0..64 {
        let role = if i % 2 == 0 {
            Role::User
        } else {
            Role::Assistant
        };
        session.push(Message::new(
            role,
            vec![ContentBlock::text(format!(
                "message {i} {}",
                "x".repeat(16_000)
            ))],
        ));
    }

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    let kept = events
        .iter()
        .find_map(|e| match e {
            UiEvent::Compacted {
                messages_removed, ..
            } => Some(65 - *messages_removed),
            _ => None,
        })
        .expect("summarized");
    assert!(
        (20..=32).contains(&kept),
        "kept {kept} messages verbatim; half the budget holds about 28"
    );
}

#[tokio::test]
async fn the_system_prompt_and_tool_definitions_reach_the_provider() {
    let config = AgentConfig {
        system_prompt: "You are Taurus.".into(),
        ..Default::default()
    };
    let h = harness_with(
        vec![ScriptedTurn::text("ok")],
        Box::new(AllowAll),
        config,
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;
    assert!(outcome.is_ok());

    let request = h.provider.last_request().await.unwrap();
    assert_eq!(request.system.as_deref(), Some("You are Taurus."));
    assert!(request.tools.iter().any(|t| t.name == "read_file"));
    assert!(request.tools.iter().any(|t| t.name == "run_command"));
}

#[tokio::test]
async fn allowed_tools_restricts_what_the_model_is_offered() {
    let config = AgentConfig {
        allowed_tools: vec!["read_file".into(), "glob".into()],
        ..Default::default()
    };
    let h = harness_with(
        vec![ScriptedTurn::text("ok")],
        Box::new(AllowAll),
        config,
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;
    assert!(outcome.is_ok());

    let names: Vec<String> = h
        .provider
        .last_request()
        .await
        .unwrap()
        .tools
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, vec!["glob", "read_file"]);
}

// ---------------------------------------------------------------------------
// Deferred tools
//
// A tool that says it can wait — every MCP server's — is offered by name in
// `load_tools` until the model asks for it, when the waiting tools would
// crowd the window. See `taurus_core::deferred`.

/// A tool from somewhere the system prompt says nothing about, with a schema
/// the size of a real MCP server's.
struct Remote(&'static str);

#[async_trait::async_trait]
impl taurus_tools::Tool for Remote {
    fn name(&self) -> &str {
        self.0
    }
    fn description(&self) -> &str {
        "Search the web for pages about a query. Returns titles, links and snippets."
    }
    fn input_schema(&self) -> serde_json::Value {
        let mut properties = serde_json::Map::new();
        for n in 0..30 {
            properties.insert(
                format!("option_{n}"),
                serde_json::json!({ "type": "string", "description": "x".repeat(240) }),
            );
        }
        serde_json::json!({ "type": "object", "properties": properties })
    }
    fn effect(&self) -> taurus_tools::Effect {
        taurus_tools::Effect::Execute
    }
    fn deferrable(&self) -> bool {
        true
    }
    async fn execute(&self, _: serde_json::Value, _: &ToolContext) -> taurus_tools::ToolResult {
        Ok("three results".into())
    }
}

fn with_remote(turns: Vec<ScriptedTurn>, context_length: u32) -> Harness {
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(Remote("mcp__web__search")));
    harness_using(
        FakeProvider::with_context_length(turns, context_length),
        Box::new(AllowAll),
        AgentConfig::default(),
        registry,
    )
}

fn offered(request: &taurus_provider::ChatRequest) -> Vec<&str> {
    request.tools.iter().map(|t| t.name.as_str()).collect()
}

#[tokio::test]
async fn a_tool_that_would_crowd_a_small_window_waits_to_be_loaded() {
    let h = with_remote(
        vec![
            ScriptedTurn::tool_call(
                "l1",
                taurus_core::LOAD_TOOLS,
                serde_json::json!({ "names": ["mcp__web__search"] }),
            ),
            ScriptedTurn::tool_call("s1", "mcp__web__search", serde_json::json!({})),
            ScriptedTurn::text("Found three."),
        ],
        16_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "search for it").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let requests = h.provider.requests().await;
    assert_eq!(requests.len(), 3);
    let first = offered(&requests[0]);
    assert!(first.contains(&taurus_core::LOAD_TOOLS), "{first:?}");
    assert!(!first.contains(&"mcp__web__search"), "{first:?}");
    let listed = &requests[0]
        .tools
        .iter()
        .find(|t| t.name == taurus_core::LOAD_TOOLS)
        .unwrap()
        .description;
    assert!(
        listed.contains("- mcp__web__search: Search the web"),
        "{listed}"
    );
    // Loaded from the next step on, and kept.
    assert!(offered(&requests[1]).contains(&"mcp__web__search"));
    assert!(offered(&requests[2]).contains(&"mcp__web__search"));

    // And a later turn in the same conversation still has it.
    let next = with_remote(vec![ScriptedTurn::text("ok")], 16_000);
    let _ = run(&next, &mut session, "again").await;
    assert!(offered(&next.provider.last_request().await.unwrap()).contains(&"mcp__web__search"));
}

#[tokio::test]
async fn a_tool_called_without_loading_it_runs_and_is_loaded() {
    let h = with_remote(
        vec![
            ScriptedTurn::tool_call("s1", "mcp__web__search", serde_json::json!({})),
            ScriptedTurn::text("Found three."),
        ],
        16_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "search for it").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    let answered = session.messages.iter().flat_map(|m| &m.content).any(|b| {
        matches!(b, ContentBlock::ToolResult { content, is_error: false, .. }
            if content.to_text().contains("three results"))
    });
    assert!(answered, "{:?}", session.messages);
    let requests = h.provider.requests().await;
    assert!(offered(&requests[1]).contains(&"mcp__web__search"));
}

#[tokio::test]
async fn a_large_window_sends_every_tool_and_no_loader() {
    let h = with_remote(vec![ScriptedTurn::text("ok")], 200_000);
    let mut session = Session::new("fake");
    let _ = run(&h, &mut session, "hi").await;
    let request = h.provider.last_request().await.unwrap();
    let names = offered(&request);
    assert!(names.contains(&"mcp__web__search"), "{names:?}");
    assert!(!names.contains(&taurus_core::LOAD_TOOLS), "{names:?}");
}

#[tokio::test]
async fn nothing_waits_when_nothing_can() {
    let h = harness_with(
        vec![ScriptedTurn::text("ok")],
        Box::new(AllowAll),
        AgentConfig::default(),
        8_000,
    );
    let mut session = Session::new("fake");
    let _ = run(&h, &mut session, "hi").await;
    let request = h.provider.last_request().await.unwrap();
    assert!(!offered(&request).contains(&taurus_core::LOAD_TOOLS));
}

// ---------------------------------------------------------------------------
// Transient failures
//
// `ProviderError::is_transient` classifies a 429 or a 5xx as worth another go.
// These cover what the loop does with that answer — including the case where it
// must ignore it.

/// A config that retries without ever sleeping. The backoff is real behaviour
/// but its duration is not what any of these assert on.
fn instant_retries(retries: u32) -> AgentConfig {
    AgentConfig {
        max_transient_retries: retries,
        retry_backoff: std::time::Duration::ZERO,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_transient_failure_is_retried_and_the_turn_survives() {
    let h = harness_with(
        vec![
            ScriptedTurn::transient_failure(),
            ScriptedTurn::text("Recovered."),
        ],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    assert!(
        outcome.is_ok(),
        "a 503 should not end the turn: {outcome:?}"
    );
    assert_eq!(session.messages[1].text(), "Recovered.");
    assert_eq!(
        h.provider.request_count().await,
        2,
        "should have retried once"
    );

    let retried = events.iter().find_map(|e| match e {
        UiEvent::Retrying { attempt, of, .. } => Some((*attempt, *of)),
        _ => None,
    });
    assert_eq!(
        retried,
        Some((2, 4)),
        "the user must be told a retry is why they are waiting"
    );
}

#[tokio::test]
async fn a_failure_part_way_through_an_answer_is_not_retried() {
    // The half-answer is already on screen. Retrying would write it twice.
    let h = harness_with(
        vec![
            ScriptedTurn::transient_failure_after_text("The answer is "),
            ScriptedTurn::text("42."),
        ],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    assert!(
        matches!(outcome, Err(AgentError::Provider(_))),
        "a stream that died mid-answer must surface, not retry: {outcome:?}"
    );
    assert_eq!(h.provider.request_count().await, 1);
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Retrying { .. })),
        "nothing should have been retried"
    );
}

#[tokio::test]
async fn an_overload_after_an_empty_thinking_block_is_still_retried() {
    // How Anthropic opens every thinking block: an empty delta, before a
    // word of it exists. Nothing has reached the screen, so the overload that
    // follows is as retryable as one that arrived before the stream opened.
    let opened = ScriptedTurn {
        events: vec![StreamEvent::ThinkingDelta {
            text: String::new(),
        }],
        stop: StopReason::EndTurn,
        failure: Some(ProviderError::Api {
            provider: "fake".into(),
            status: 529,
            body: "overloaded_error: Overloaded".into(),
            retry_after: None,
        }),
        stopped: false,
    };
    let h = harness_with(
        vec![opened, ScriptedTurn::text("Recovered.")],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(h.provider.request_count().await, 2);
    assert_eq!(session.messages[1].text(), "Recovered.");
}

#[tokio::test]
async fn a_permanent_failure_is_not_retried() {
    let h = harness_with(
        vec![ScriptedTurn::permanent_failure(), ScriptedTurn::text("hi")],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;

    assert!(matches!(outcome, Err(AgentError::Provider(_))));
    assert_eq!(
        h.provider.request_count().await,
        1,
        "a bad API key does not improve on the second attempt"
    );
}

#[tokio::test]
async fn retries_are_bounded() {
    let h = harness_with(
        (0..6).map(|_| ScriptedTurn::transient_failure()).collect(),
        Box::new(AllowAll),
        instant_retries(2),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "hi").await;

    assert!(matches!(outcome, Err(AgentError::Provider(_))));
    assert_eq!(
        h.provider.request_count().await,
        3,
        "one attempt plus two retries"
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, UiEvent::Retrying { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn canceling_during_a_backoff_does_not_wait_it_out() {
    // A backoff long enough that sitting through it would fail the timeout
    // below, so only honoring the cancellation can pass this.
    let config = AgentConfig {
        max_transient_retries: 3,
        retry_backoff: std::time::Duration::from_secs(30),
        ..Default::default()
    };
    let h = harness_with(
        (0..4).map(|_| ScriptedTurn::transient_failure()).collect(),
        Box::new(AllowAll),
        config,
        128_000,
    );
    let cancel = h.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        cancel.cancel();
    });

    let mut session = Session::new("fake");
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(&h, &mut session, "hi"),
    )
    .await;
    assert!(
        outcome.is_ok(),
        "cancellation should cut the backoff short rather than run it to term"
    );
}

#[tokio::test]
async fn a_retry_waits_as_long_as_the_backend_asked() {
    // The loop's own backoff is zero, so any wait at all is the backend's.
    let wait = std::time::Duration::from_millis(400);
    let h = harness_with(
        vec![
            ScriptedTurn::rate_limited(wait),
            ScriptedTurn::text("Recovered."),
        ],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let started = std::time::Instant::now();
    let (outcome, events) = run(&h, &mut session, "hi").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        started.elapsed() >= wait,
        "retried after {:?}, before the {wait:?} the backend asked for",
        started.elapsed()
    );
    let reason = events.iter().find_map(|e| match e {
        UiEvent::Retrying { reason, .. } => Some(reason.clone()),
        _ => None,
    });
    assert!(
        reason.is_some_and(|r| r.contains("asks to wait")),
        "the notice must say why the wait is as long as it is"
    );
}

#[tokio::test]
async fn a_wait_longer_than_the_loop_will_sit_through_surfaces_instead() {
    let h = harness_with(
        vec![
            ScriptedTurn::rate_limited(std::time::Duration::from_secs(3600)),
            ScriptedTurn::text("never reached"),
        ],
        Box::new(AllowAll),
        instant_retries(3),
        128_000,
    );
    let mut session = Session::new("fake");
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        run(&h, &mut session, "hi"),
    )
    .await
    .expect("an hour's wait must not be served out");

    let (outcome, _) = outcome;
    let Err(AgentError::Provider(error)) = outcome else {
        panic!("a quota that resets in an hour must end the turn: {outcome:?}");
    };
    assert!(error.to_string().contains("60 minutes"), "{error}");
    assert_eq!(h.provider.request_count().await, 1);
}

// ---------------------------------------------------------------------------
// Stalls
//
// The system prompt tells the model not to retry a failed call unchanged. These
// are what make that true rather than merely stated.

/// Calls `read_file` on a path that is not there, which fails every time.
fn failing_read(id: &str, path: &str) -> ScriptedTurn {
    ScriptedTurn::tool_call(id, "read_file", serde_json::json!({ "path": path }))
}

#[tokio::test]
async fn repeating_one_failing_call_unchanged_stops_the_turn() {
    let h = harness(vec![
        failing_read("t1", "missing.txt"),
        failing_read("t2", "missing.txt"),
        failing_read("t3", "missing.txt"),
        ScriptedTurn::text("never reached"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "read it").await;

    assert!(
        matches!(outcome, Err(AgentError::Stalled(3))),
        "expected a stall after three identical failures: {outcome:?}"
    );
    assert_eq!(
        h.provider.request_count().await,
        3,
        "the turn should stop rather than spend its whole iteration budget"
    );
    assert!(
        events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "the user must be told why the turn stopped"
    );
    // The transcript has to carry the reason, or a resumed session finds a turn
    // that simply ends.
    assert!(session
        .messages
        .last()
        .unwrap()
        .text()
        .contains("came back 3 times"));
    // In the same message as the failure it's about, not after it as a second
    // user message, which a strict chat template can refuse.
    let last = session.messages.last().unwrap();
    assert!(last
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::ToolResult { .. })));
    assert!(session
        .messages
        .windows(2)
        .all(|pair| !(pair[0].role == Role::User && pair[1].role == Role::User)));
}

#[tokio::test]
async fn a_failing_call_that_changes_is_not_a_stall() {
    // Three failures, but the model is trying something new each time. That is
    // the model working, not the model stuck.
    let h = harness(vec![
        failing_read("t1", "one.txt"),
        failing_read("t2", "two.txt"),
        failing_read("t3", "three.txt"),
        ScriptedTurn::text("None of those exist."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "find it").await;

    assert!(
        outcome.is_ok(),
        "changing the argument is progress: {outcome:?}"
    );
    assert_eq!(
        session.messages.last().unwrap().text(),
        "None of those exist."
    );
}

#[tokio::test]
async fn alternating_between_two_failing_calls_stops_the_turn() {
    // A model going A, B, A, B, A is as stuck as one going A, A, A — but every
    // round differs from the round before it, so comparing against that one
    // alone saw progress and let the whole iteration budget drain.
    let h = harness(vec![
        failing_read("t1", "one.txt"),
        failing_read("t2", "two.txt"),
        failing_read("t3", "one.txt"),
        failing_read("t4", "two.txt"),
        failing_read("t5", "one.txt"),
        ScriptedTurn::text("never reached"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "read it").await;

    assert!(
        matches!(outcome, Err(AgentError::Stalled(3))),
        "expected a stall on the third failure of the same call: {outcome:?}"
    );
    assert_eq!(
        h.provider.request_count().await,
        5,
        "the turn should stop on the third `one.txt`, not run to the ceiling"
    );
}

/// A harness with `update_plan` wired the way a real turn wires it: the tool in
/// the registry, the board on the agent, both sharing one `PlanBoard` — which
/// is what `Host::build_agent` does for a real turn.
fn plan_harness(turns: Vec<ScriptedTurn>) -> Harness {
    let board = taurus_tools::PlanBoard::new();
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(taurus_tools::builtin::plan::UpdatePlan::new(
        board.clone(),
    )));
    let h = harness_using(
        FakeProvider::new(turns),
        Box::new(AllowAll),
        AgentConfig::default(),
        registry,
    );
    Harness {
        agent: h.agent.with_plan(board),
        ..h
    }
}

/// One fixed two-step plan, with only the field `update_plan` ignores varying —
/// which is how a model rewords a call it has just been refused for.
fn set_plan(id: &str, active_form: &str) -> ScriptedTurn {
    plan_call(
        id,
        serde_json::json!([
            { "text": "Verify the project setup", "state": "active", "active_form": active_form },
            { "text": "Execute implementation phase-by-phase", "state": "todo" },
        ]),
    )
}

#[tokio::test]
async fn retrying_a_refusal_with_reworded_arguments_still_stops_the_turn() {
    /*
     * The reported loop, end to end.
     *
     * `update_plan` refuses a plan identical to the one already on the board,
     * and a model that reads the refusal as "try again" sends it back with the
     * one field the tool ignores reworded. Nothing about the exchange has
     * moved — the same refusal, four times — but every round carried different
     * JSON, and while the stall detector compared arguments that was four
     * first offences in a row. The turn ran to its iteration ceiling.
     *
     * Counting the *answer* instead is what makes this stop: the model has
     * been told the same sentence three times and has learned nothing from it.
     */
    let h = plan_harness(vec![
        set_plan("t1", "Verifying the project setup"),
        set_plan("t2", "Working on the project setup"),
        set_plan("t3", "Checking the project setup"),
        set_plan("t4", "Looking at the project setup"),
        ScriptedTurn::text("never reached"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do the thing").await;

    assert!(
        matches!(outcome, Err(AgentError::Stalled(3))),
        "the same refusal three times is a stall however the arguments read: {outcome:?}"
    );
    assert_eq!(
        h.provider.request_count().await,
        4,
        "the first call sets the plan; the turn stops on the third refusal"
    );
}

#[tokio::test]
async fn a_refused_call_is_not_told_to_retry() {
    /*
     * The other half of the same bug, and the more embarrassing one: the
     * refusal was an `InvalidInput`, and every `InvalidInput` had "Check the
     * tool's schema and retry" appended to it. So the message ended by telling
     * the model to do the thing it had just been refused for, and the models
     * did.
     */
    let h = plan_harness(vec![
        set_plan("t1", "Verifying the project setup"),
        set_plan("t2", "Verifying the project setup"),
        ScriptedTurn::text("Right — doing step 1 now."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do the thing").await;
    assert!(
        outcome.is_ok(),
        "two rounds is not yet a stall: {outcome:?}"
    );

    let refusal = session
        .messages
        .iter()
        .flat_map(|m| m.content.iter())
        .find_map(|b| match b {
            ContentBlock::ToolResult {
                is_error: true,
                content,
                ..
            } => Some(content.to_text().into_owned()),
            _ => None,
        })
        .expect("the second call is refused");

    assert!(refusal.contains("already on the board"), "{refusal}");
    assert!(
        !refusal.contains("retry"),
        "a refusal must not end by asking for the call again: {refusal}"
    );
}

#[tokio::test]
async fn three_different_calls_the_user_denies_are_not_a_stall() {
    /*
     * The counted identity is the answer, and `Denied` is one fixed sentence
     * whatever was asked for — so three *different* calls the user turned down
     * arrived as three identical rounds and killed the turn on the third.
     *
     * Which punished the model for obeying: the denial tells it to choose
     * another approach, and it did, twice, and was cut off before it could say
     * so. An answer that describes no particular call cannot identify one, so
     * these fall back to comparing what was asked.
     */
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.txt", "content": "one"}),
            ),
            ScriptedTurn::tool_call(
                "t2",
                "write_file",
                serde_json::json!({"path": "b.txt", "content": "two"}),
            ),
            ScriptedTurn::tool_call(
                "t3",
                "write_file",
                serde_json::json!({"path": "c.txt", "content": "three"}),
            ),
            ScriptedTurn::text("You have turned all three down — what would you prefer?"),
        ],
        Box::new(DenyAll),
        AgentConfig::default(),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "write the files").await;

    assert!(
        outcome.is_ok(),
        "three different denied calls are three attempts, not one repeated: {outcome:?}"
    );
    assert_eq!(
        session.messages.last().unwrap().text(),
        "You have turned all three down — what would you prefer?",
        "the model must get the turn where it asks the user what to do instead"
    );
}

#[tokio::test]
async fn repeating_one_call_stops_the_turn_however_the_error_reads() {
    /*
     * The other side of counting the answer: an error that carries a detail
     * which moves on every attempt — a request id, a retry-after, a timestamp
     * out of a server's own error body — never matches the round before it, so
     * a model resending one identical call ran to the iteration ceiling.
     *
     * What repeats here is the call, so that is what has to be noticed.
     */
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(FailsFreshly::default()));
    let h = harness_using(
        FakeProvider::new(vec![
            flaky_search("t1"),
            flaky_search("t2"),
            flaky_search("t3"),
            ScriptedTurn::text("never reached"),
        ]),
        Box::new(AllowAll),
        AgentConfig::default(),
        registry,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "search").await;

    assert!(
        matches!(outcome, Err(AgentError::Stalled(3))),
        "the same call three times is a stall however the error reads: {outcome:?}"
    );
    assert_eq!(
        h.provider.request_count().await,
        3,
        "the turn should stop rather than spend its whole iteration budget"
    );
}

fn flaky_search(id: &str) -> ScriptedTurn {
    ScriptedTurn::tool_call(id, "flaky_search", serde_json::json!({ "query": "tokio" }))
}

/// Fails every time, and never with the same sentence twice — a rate limiter
/// that puts a fresh request id in every rejection.
#[derive(Default)]
struct FailsFreshly {
    attempts: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl taurus_tools::Tool for FailsFreshly {
    fn name(&self) -> &str {
        "flaky_search"
    }

    fn description(&self) -> &str {
        "Searches, badly."
    }

    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"],
        })
    }

    fn effect(&self) -> taurus_tools::Effect {
        taurus_tools::Effect::Read
    }

    async fn execute(
        &self,
        _input: serde_json::Value,
        _ctx: &ToolContext,
    ) -> taurus_tools::ToolResult {
        let n = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(taurus_tools::ToolError::Failed(format!(
            "rate limited; wait before searching again (429): {{\"retry_after\":{},\"id\":\"a1f{n}\"}}",
            60 - n
        )))
    }
}

#[tokio::test]
async fn anything_succeeding_clears_the_count() {
    // The guard against the widened check ending turns it should not. This
    // fails on `missing.txt` four times in all, which would trip a counter that
    // simply accumulated — but something worked in between, and a model that is
    // getting somewhere is allowed to come back to a call that failed earlier.
    let h = harness(vec![
        failing_read("t1", "missing.txt"),
        failing_read("t2", "missing.txt"),
        ScriptedTurn::tool_call("t3", "list_dir", serde_json::json!({ "path": "." })),
        failing_read("t4", "missing.txt"),
        failing_read("t5", "missing.txt"),
        ScriptedTurn::text("It really is not there."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "find it").await;

    assert!(
        outcome.is_ok(),
        "progress in between must reset the count: {outcome:?}"
    );
    assert_eq!(
        session.messages.last().unwrap().text(),
        "It really is not there."
    );
}

#[tokio::test]
async fn repeating_a_call_that_succeeds_is_not_a_stall() {
    // A model may legitimately repeat a call while it works — polling a build,
    // re-listing a directory it is changing. Only a repeat that keeps failing
    // is a stall.
    let h = harness(vec![
        ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({ "path": "." })),
        ScriptedTurn::tool_call("t2", "list_dir", serde_json::json!({ "path": "." })),
        ScriptedTurn::tool_call("t3", "list_dir", serde_json::json!({ "path": "." })),
        ScriptedTurn::text("Still empty."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "watch it").await;

    assert!(
        outcome.is_ok(),
        "a succeeding repeat is not a stall: {outcome:?}"
    );
}

#[tokio::test]
async fn a_command_the_model_ran_can_be_undone() {
    // The gap this closes, through the whole loop rather than the registry
    // alone: no tool declared these paths, the model reached them with a shell
    // command, and the turn is still recoverable afterwards.
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    std::fs::write(workspace.join("keep.txt"), "the user's work").unwrap();
    std::fs::write(workspace.join("doomed.txt"), "also the user's work").unwrap();

    let logs = TempDir::new().unwrap();
    let store = taurus_tools::CheckpointStore::new(logs.path());
    let cancel = CancellationToken::new();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let tools = ToolContext::new(workspace.clone(), permissions, cancel)
        .with_checkpoints(store.begin_turn("s1", &workspace, "tidy up"));

    // What a model actually does: one command, several files, none declared.
    let command = if cfg!(windows) {
        "echo clobbered > keep.txt & del doomed.txt & echo new > built.txt"
    } else {
        "echo clobbered > keep.txt; rm doomed.txt; echo new > built.txt"
    };
    let provider = FakeProvider::new(vec![
        ScriptedTurn::tool_call("t1", "run_command", serde_json::json!({"command": command})),
        ScriptedTurn::text("Tidied."),
    ]);
    let agent = Agent::new(
        provider,
        ToolRegistry::with_builtins(),
        tools,
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    let collector = tokio::spawn(async move {
        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            events.push(e);
        }
        events
    });
    agent
        .run_turn(&mut session, Message::user("tidy up"), tx)
        .await
        .unwrap();
    let events = collector.await.unwrap();

    assert!(
        !workspace.join("doomed.txt").exists(),
        "the command no-opped"
    );

    // It reaches the list the app reads for its changed-file count and its
    // Changes drawer, which is where the user is told.
    let turns = store.turns("s1").unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].files, vec!["built.txt", "doomed.txt", "keep.txt"]);

    // The model is told what changed, and nothing more: a sweep that covered
    // the command has no warning to add.
    let finished = events
        .iter()
        .find_map(|e| match e {
            UiEvent::ToolCallFinished { output, .. } => Some(output),
            _ => None,
        })
        .unwrap();
    assert!(
        finished.contains("This command changed 3 files: built.txt, doomed.txt, keep.txt"),
        "{finished}"
    );
    assert!(
        !finished.contains("rewind will report") && !finished.contains("couldn't"),
        "a covered command should carry no warning: {finished}"
    );

    store.rewind("s1", &workspace, 1, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(workspace.join("keep.txt")).unwrap(),
        "the user's work"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("doomed.txt")).unwrap(),
        "also the user's work",
        "a deleted file is the case nothing else in the harness remembers"
    );
    assert!(
        !workspace.join("built.txt").exists(),
        "a file the command created must not survive the rewind"
    );
}

/// A harness whose turns are checkpointed, which is what the app and the CLI
/// both do — and what the verify nudge keys off, since the checkpoint log is
/// the authority on whether a turn actually changed anything.
fn recorded(
    turns: Vec<ScriptedTurn>,
    config: AgentConfig,
) -> (
    Agent,
    Arc<FakeProvider>,
    std::path::PathBuf,
    TempDir,
    TempDir,
) {
    let dir = TempDir::new().unwrap();
    let logs = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let store = taurus_tools::CheckpointStore::new(logs.path());
    let tools = ToolContext::new(workspace.clone(), permissions, CancellationToken::new())
        .with_checkpoints(store.begin_turn("s1", &workspace, "do some work"));
    let provider = FakeProvider::new(turns);
    let agent = Agent::new(
        provider.clone(),
        ToolRegistry::with_builtins(),
        tools,
        config,
    );
    (agent, provider, workspace, dir, logs)
}

async fn drive(agent: &Agent, session: &mut Session, text: &str) {
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let _ = agent.run_turn(session, Message::user(text), tx).await;
}

/// How many times the nudge appears in what the provider was last sent.
fn nudges(request: &taurus_provider::ChatRequest) -> usize {
    request
        .messages
        .iter()
        .filter(|m| {
            m.content.iter().any(|b| {
                matches!(b, ContentBlock::Text { text } if text.contains("have not run anything since"))
            })
        })
        .count()
}

/// Everything a turn sent, kept in order.
async fn collect(agent: &Agent, session: &mut Session, text: &str) -> Vec<UiEvent> {
    let (tx, mut rx) = mpsc::channel(256);
    let sink = tokio::spawn(async move {
        let mut seen = Vec::new();
        while let Some(event) = rx.recv().await {
            seen.push(event);
        }
        seen
    });
    let _ = agent.run_turn(session, Message::user(text), tx).await;
    sink.await.unwrap()
}

/// Every block of every message the provider was actually sent.
fn sent_blocks(request: &taurus_provider::ChatRequest) -> Vec<&ContentBlock> {
    request.messages.iter().flat_map(|m| &m.content).collect()
}

#[tokio::test]
async fn a_model_that_cannot_see_is_told_an_image_was_there() {
    // What makes moving a conversation to a text-only model survivable. The
    // picture stays in the session and in the transcript; only the request is
    // rewritten, so moving back to a model that can see brings it back.
    let provider = FakeProvider::new(vec![ScriptedTurn::text("I cannot see it.")]);
    let h = harness_on(provider.clone(), Box::new(AllowAll), AgentConfig::default());

    let mut session = Session::new("fake");
    session.push(Message::new(
        Role::User,
        vec![
            ContentBlock::Image {
                mime_type: "image/png".into(),
                data: "aGVsbG8=".into(),
            },
            ContentBlock::text("what is wrong with this?"),
        ],
    ));
    let (outcome, _) = run(&h, &mut session, "and now?").await;
    assert!(outcome.is_ok());

    let sent = provider.last_request().await.unwrap();
    let blocks = sent_blocks(&sent);
    assert!(
        !blocks
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. })),
        "an image reached a model that cannot read one: {blocks:#?}"
    );
    // Replaced, not dropped: the question beside it says "this", and a question
    // about nothing is worse than one that says what is missing.
    assert!(
        blocks.iter().any(|b| matches!(
            b,
            ContentBlock::Text { text } if text.contains("cannot read images")
        )),
        "{blocks:#?}"
    );
    // And the session itself is untouched.
    assert!(session.messages[0]
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Image { .. })));
}

#[tokio::test]
async fn a_model_that_can_see_is_sent_the_picture() {
    let provider = FakeProvider::seeing(vec![ScriptedTurn::text("It is upside down.")]);
    let h = harness_on(provider.clone(), Box::new(AllowAll), AgentConfig::default());

    let mut session = Session::new("fake");
    session.push(Message::new(
        Role::User,
        vec![
            ContentBlock::Image {
                mime_type: "image/png".into(),
                data: "aGVsbG8=".into(),
            },
            ContentBlock::text("what is wrong with this?"),
        ],
    ));
    let (outcome, _) = run(&h, &mut session, "and now?").await;
    assert!(outcome.is_ok());

    let sent = provider.last_request().await.unwrap();
    assert!(
        sent_blocks(&sent)
            .iter()
            .any(|b| matches!(b, ContentBlock::Image { .. })),
        "the picture was withheld from a model that reads them"
    );
}

#[tokio::test]
async fn a_turn_reports_the_files_it_changes_while_it_changes_them() {
    // The count in the header used to be read off the checkpoint log after the
    // turn was over, so a turn spent rewriting the project said "no file
    // changes" for all of it and told the truth once there was nothing left to
    // watch.
    let (agent, _provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::tool_call(
                "t2",
                "write_file",
                serde_json::json!({"path": "b.rs", "content": "fn other() {}"}),
            ),
            ScriptedTurn::text("Both written."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    let events = collect(&agent, &mut session, "write two files").await;

    let reports: Vec<&Vec<String>> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::FilesChanged { paths } => Some(paths),
            _ => None,
        })
        .collect();

    // One per round that changed something, never one for the round that only
    // spoke — and each carries the whole set, so a listener that missed one is
    // not short a file for the rest of the turn.
    assert_eq!(reports.len(), 2, "{events:#?}");
    assert_eq!(reports[0], &vec!["a.rs".to_string()]);
    assert_eq!(reports[1], &vec!["a.rs".to_string(), "b.rs".to_string()]);
}

#[tokio::test]
async fn a_turn_that_changes_nothing_reports_nothing() {
    let (agent, _provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call("t1", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Nothing to change."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    let events = collect(&agent, &mut session, "have a look").await;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::FilesChanged { .. })),
        "{events:#?}"
    );
}

#[tokio::test]
async fn a_turn_that_changed_files_without_checking_is_asked_to_check() {
    // The system prompt already says to run the tests. A small model edits a
    // file and stops anyway, so being told once more, at the moment it tries to
    // finish, is what actually makes it happen.
    let (agent, provider, workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::text("Done."),
            ScriptedTurn::tool_call("t2", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Checked; it builds."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write a.rs").await;

    assert!(workspace.join("a.rs").exists());
    let last = provider.last_request().await.unwrap();
    assert_eq!(nudges(&last), 1, "the model was never asked to check");
    // And it kept going rather than the turn ending on the nudge.
    assert_eq!(provider.request_count().await, 4);
}

#[tokio::test]
async fn a_turn_that_already_checked_its_work_is_left_alone() {
    // Ran a command after editing and it changed nothing — that is the model
    // asking the project a question and getting an answer, which is the whole
    // behavior being asked for. Nagging here would be nagging for compliance.
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::tool_call("t2", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Done, and it builds."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write a.rs").await;

    assert_eq!(
        provider.request_count().await,
        3,
        "an unnecessary round trip"
    );
    assert_eq!(nudges(&provider.last_request().await.unwrap()), 0);
}

#[tokio::test]
async fn a_check_that_leaves_a_file_behind_is_still_a_check() {
    // The bug this replaced. A test runner writes a `.coverage` beside the
    // code, and the sweep looks past a file an ignore rule excludes on purpose
    // — so the run registered as work, the debt stood, and the model was told
    // it had not run anything since, one line after running the tests.
    let (agent, provider, workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::tool_call(
                "t2",
                "run_command",
                serde_json::json!({"command": "echo data > .coverage"}),
            ),
            ScriptedTurn::text("Done, and the tests pass."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write a.rs and test it").await;

    assert!(workspace.join(".coverage").exists(), "the check wrote it");
    assert_eq!(
        nudges(&provider.last_request().await.unwrap()),
        0,
        "told to check work it had just checked"
    );
    assert_eq!(provider.request_count().await, 3, "a wasted round trip");
}

#[tokio::test]
async fn writing_after_the_check_still_owes_a_check() {
    // The order is what decides, not which of the two happened. A round that
    // ran the tests and *then* edited has changed something nothing has been
    // run against, exactly as if the edit had come in a round of its own.
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_calls(vec![
                ("t1", "run_command", serde_json::json!({"command": "true"})),
                (
                    "t2",
                    "write_file",
                    serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
                ),
            ]),
            ScriptedTurn::text("Done."),
            ScriptedTurn::tool_call("t3", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Checked."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "test then write").await;

    assert_eq!(
        nudges(&provider.last_request().await.unwrap()),
        1,
        "an edit after the check went unchecked"
    );
}

#[tokio::test]
async fn a_check_listed_after_a_write_checks_it() {
    // Calls run in the order the message gives them, so a `check_command`
    // listed after a write reads a run that came after it, and nothing is
    // owed.
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_calls(vec![
                (
                    "t1",
                    "write_file",
                    serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
                ),
                ("t2", "check_command", serde_json::json!({})),
            ]),
            ScriptedTurn::text("Done."),
            ScriptedTurn::tool_call("t3", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Checked."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write then check").await;

    assert_eq!(
        nudges(&provider.last_request().await.unwrap()),
        0,
        "a check that ran after the write was taken for none"
    );
}

#[tokio::test]
async fn a_check_listed_before_a_write_still_owes_one() {
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_calls(vec![
                ("t1", "check_command", serde_json::json!({})),
                (
                    "t2",
                    "write_file",
                    serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
                ),
            ]),
            ScriptedTurn::text("Done."),
            ScriptedTurn::tool_call("t3", "run_command", serde_json::json!({"command": "true"})),
            ScriptedTurn::text("Checked."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "check then write").await;

    assert_eq!(
        nudges(&provider.last_request().await.unwrap()),
        1,
        "a write that landed after the check went unchecked"
    );
}

#[tokio::test]
async fn a_turn_that_only_read_things_is_left_alone() {
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("Empty."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "look around").await;

    assert_eq!(provider.request_count().await, 2);
    assert_eq!(nudges(&provider.last_request().await.unwrap()), 0);
}

#[tokio::test]
async fn the_model_is_asked_to_check_at_most_once_a_turn() {
    // A model that answers the nudge with prose rather than a command must not
    // be asked again. One round trip is a fair price for the behavior; an
    // argument the model cannot win is not.
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::text("Done."),
            ScriptedTurn::text("Really done."),
            ScriptedTurn::text("Still done."),
        ],
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write a.rs").await;

    assert_eq!(provider.request_count().await, 3, "it kept arguing");
    assert_eq!(nudges(&provider.last_request().await.unwrap()), 1);
}

#[tokio::test]
async fn the_check_can_be_turned_off() {
    let (agent, provider, _workspace, _dir, _logs) = recorded(
        vec![
            ScriptedTurn::tool_call(
                "t1",
                "write_file",
                serde_json::json!({"path": "a.rs", "content": "fn main() {}"}),
            ),
            ScriptedTurn::text("Done."),
        ],
        AgentConfig {
            verify_changes: false,
            ..AgentConfig::default()
        },
    );

    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write a.rs").await;

    assert_eq!(provider.request_count().await, 2);
    assert_eq!(nudges(&provider.last_request().await.unwrap()), 0);
}

// ------------------------------------------------------------------ the plan

/// [`plan_harness`] as the three pieces these tests read. They drive the agent
/// and inspect the requests; the cancel token and workspace are the harness's
/// to keep.
fn planning(turns: Vec<ScriptedTurn>) -> (Agent, Arc<FakeProvider>, TempDir) {
    let h = plan_harness(turns);
    (h.agent, h.provider, h._dir)
}

fn plan_call(id: &str, steps: serde_json::Value) -> ScriptedTurn {
    ScriptedTurn::tool_call(id, "update_plan", serde_json::json!({ "steps": steps }))
}

/// How many times the model has been asked to close its plan.
/// The plan as the request actually carries it, wherever that is.
///
/// A helper rather than a field read, because *where* is the thing that changed
/// and the properties below are about the plan being in front of the model at
/// all — one copy, always live — not about which field holds it.
fn plan_as_sent(request: &taurus_provider::ChatRequest) -> String {
    let mut out = request.system.clone().unwrap_or_default();
    for message in &request.messages {
        out.push('\n');
        out.push_str(&message.text());
    }
    out
}

fn plan_nudges(request: &taurus_provider::ChatRequest) -> usize {
    request
        .messages
        .iter()
        .filter(|m| {
            m.content.iter().any(|b| {
                matches!(b, ContentBlock::Text { text } if text.contains("still has steps that are not marked done"))
            })
        })
        .count()
}

#[tokio::test]
async fn a_turn_that_stops_with_steps_open_is_asked_to_close_them() {
    // The reported failure, end to end. The model does all the work, marks the
    // last step active, runs it, and reports finishing in prose — leaving a
    // checklist that says 1 of 2 and a panel that would say so tomorrow. Being
    // told in the prompt to close the list does not fix it: the plan is in the
    // system prompt on every one of these iterations and it stops anyway.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([
                {"text": "Change the greeting", "state": "active"},
                {"text": "Add the version field", "state": "todo"},
            ]),
        ),
        plan_call(
            "t2",
            serde_json::json!([
                {"text": "Change the greeting", "state": "done"},
                {"text": "Add the version field", "state": "active"},
            ]),
        ),
        ScriptedTurn::text("All done — both steps are finished."),
        plan_call(
            "t3",
            serde_json::json!([
                {"text": "Change the greeting", "state": "done"},
                {"text": "Add the version field", "state": "done"},
            ]),
        ),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    // Asked once, and the turn ran on rather than ending on the prose.
    let last = provider.last_request().await.unwrap();
    assert_eq!(plan_nudges(&last), 1);
    // And the list it went back and closed is the one the request now carries.
    let sent = plan_as_sent(&last);
    assert!(sent.contains("[x] Add the version field"), "{sent}");
}

#[tokio::test]
async fn a_plan_with_every_step_closed_is_left_alone() {
    // The nudge costs a round trip, so it has to be silent on the turns that
    // did the bookkeeping themselves — which is most of them.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([{"text": "Change the greeting", "state": "done"}]),
        ),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    assert_eq!(provider.request_count().await, 2);
    assert_eq!(plan_nudges(&provider.last_request().await.unwrap()), 0);
}

#[tokio::test]
async fn a_turn_that_means_to_stop_early_is_only_asked_once() {
    // The way out the wording offers has to be real. A turn that genuinely
    // stopped — a question to ask, work it cannot do — says so and finishes,
    // and asking again every time it tried would be an unbreakable loop.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([
                {"text": "Change the greeting", "state": "done"},
                {"text": "Add the version field", "state": "active"},
            ]),
        ),
        ScriptedTurn::text("Stopping here."),
        ScriptedTurn::text("I cannot do the second step: there is no config.toml."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    assert_eq!(provider.request_count().await, 3);
    assert_eq!(plan_nudges(&provider.last_request().await.unwrap()), 1);
}

#[tokio::test]
async fn a_turn_with_no_plan_at_all_is_never_asked_about_one() {
    // Every sub-agent, and every turn the model answered without planning. The
    // board is empty rather than unfinished, and the two must not read alike.
    let (agent, provider, _dir) = planning(vec![ScriptedTurn::text("It is 4pm.")]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("what time is it"), tx)
        .await
        .unwrap();

    assert_eq!(provider.request_count().await, 1);
    assert_eq!(plan_nudges(&provider.last_request().await.unwrap()), 0);
}

#[tokio::test]
async fn a_plan_is_restated_to_the_model_on_every_later_iteration() {
    // The whole feature. A 9B model does not lose the steps because it forgot
    // them — they are still in the history — it loses them because by iteration
    // nine they are twenty messages back behind a wall of tool output. So the
    // plan is not left in the history: it is rebuilt onto the end of every
    // request, and this is the test that it actually arrives there.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([
                {"text": "Read the parser", "state": "active"},
                {"text": "Add the token type", "state": "todo"},
            ]),
        ),
        ScriptedTurn::tool_call("t2", "list_dir", serde_json::json!({"path": "."})),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    let seen = provider.seen.lock().await;
    // Four, not three: this model says "Done." on a plan it never closed, so
    // the third request is followed by one more asking it to — see
    // `a_turn_that_stops_with_steps_open_is_asked_to_close_them`. It carries
    // the same unclosed plan, which is what the loop below wants anyway.
    assert_eq!(seen.len(), 4);

    // Nothing on the first request: the plan did not exist when it was built.
    let first = plan_as_sent(&seen[0]);
    assert!(!first.contains("[>] Read the parser"), "{first}");

    // On every request after the call, in the state the model set, and last of
    // everything — nearer the model's attention than the system prompt was, and
    // behind a prefix that no longer moves when a step does.
    for request in &seen[1..] {
        let sent = plan_as_sent(request);
        assert!(sent.contains("[>] Read the parser"), "{sent}");
        assert!(sent.contains("[ ] Add the token type"), "{sent}");
        let tail = request.messages.last().expect("a message").text();
        assert!(tail.contains("# Your current plan"), "{tail}");
    }
}

#[tokio::test]
async fn the_prompt_carries_the_plan_as_it_stands_rather_than_as_it_started() {
    // Restated, not captured. A model that marked step one done on iteration
    // two must not read it as still in progress on iteration three — that is
    // the exact drift this exists to stop, reintroduced by caching.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([{"text": "Read the parser", "state": "active"}]),
        ),
        plan_call(
            "t2",
            serde_json::json!([{"text": "Read the parser", "state": "done"}]),
        ),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    let last = plan_as_sent(&provider.last_request().await.unwrap());
    assert!(last.contains("[x] Read the parser"), "{last}");
    assert!(!last.contains("[>] Read the parser"), "{last}");
}

#[tokio::test]
async fn only_one_copy_of_the_plan_is_ever_in_front_of_the_model() {
    // Stored in the session instead, this would accumulate: one copy per
    // iteration, each staler than the last, leaving the model to work out which
    // of nine checklists is current. It is written onto the copy being sent and
    // never into the session, so there is only ever the live one.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([{"text": "Read the parser", "state": "active"}]),
        ),
        ScriptedTurn::tool_call("t2", "list_dir", serde_json::json!({"path": "."})),
        ScriptedTurn::tool_call("t3", "list_dir", serde_json::json!({"path": "."})),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    let last = provider.last_request().await.unwrap();
    let sent = plan_as_sent(&last);
    assert_eq!(
        sent.matches("# Your current plan").count(),
        1,
        "the plan was stacked rather than rebuilt: {sent}"
    );
    // And nothing of it is in the session, which is the copy that persists and
    // the one compaction would erode. The request carries it; the record does
    // not.
    let stored = session
        .messages
        .iter()
        .any(|m| m.text().contains("# Your current plan"));
    assert!(!stored, "the plan leaked into the stored conversation");
}

#[tokio::test]
async fn moving_a_step_leaves_the_prompt_prefix_untouched() {
    // Why the plan sits where it does. A backend reuses the longest identical
    // prefix of a prompt it has already processed, and this one is asked to
    // move a step at the start and end of every step it works on. Measured on a
    // local 30B: one 9,550-token prompt costs 16ms to repeat unchanged and
    // 10,933ms to repeat with one line of the plan edited — so anything ahead
    // of the plan is paid for again every time a checkbox moves. On Anthropic
    // it is the same fact with a price on it: the cache breakpoint sits on the
    // system field and covers the tools rendered before it.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([
                {"text": "Read the parser", "state": "active"},
                {"text": "Add the token type", "state": "todo"},
            ]),
        ),
        plan_call(
            "t2",
            serde_json::json!([
                {"text": "Read the parser", "state": "done"},
                {"text": "Add the token type", "state": "active"},
            ]),
        ),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    let seen = provider.seen.lock().await;
    let plans: Vec<String> = seen.iter().map(plan_as_sent).collect();
    assert!(plans.last().unwrap().contains("[x] Read the parser"));

    // The plan moved. Nothing ahead of it did.
    for pair in seen.windows(2) {
        assert_eq!(
            pair[0].system, pair[1].system,
            "the system prompt moved between iterations"
        );
        assert_eq!(
            pair[0].tools, pair[1].tools,
            "the tool schemas moved between iterations"
        );
    }
}

#[tokio::test]
async fn a_turn_that_never_plans_carries_no_planning_text_at_all() {
    // The cost of this feature for every short turn has to be zero — not a
    // small section, not an empty heading. A standing instruction to keep a
    // checklist is exactly how a two-step turn grows a six-step plan.
    let (agent, provider, _dir) = planning(vec![ScriptedTurn::text("Hello there")]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("hi"), tx)
        .await
        .unwrap();

    let system = provider
        .last_request()
        .await
        .unwrap()
        .system
        .unwrap_or_default();
    assert!(!system.contains("plan"), "{system}");
}

#[tokio::test]
async fn a_refused_plan_leaves_the_previous_one_standing() {
    // A model that sends two steps in progress gets an error, and the plan it
    // set a moment ago has to survive that — a rejected update that wiped the
    // checklist would be worse than one that was accepted wrongly.
    let (agent, provider, _dir) = planning(vec![
        plan_call(
            "t1",
            serde_json::json!([{"text": "Read the parser", "state": "active"}]),
        ),
        plan_call(
            "t2",
            serde_json::json!([
                {"text": "Read the parser", "state": "active"},
                {"text": "Add the token type", "state": "active"},
            ]),
        ),
        ScriptedTurn::text("Done."),
    ]);

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("do the thing"), tx)
        .await
        .unwrap();

    let last = provider.last_request().await.unwrap();
    let sent = plan_as_sent(&last);
    assert!(sent.contains("[>] Read the parser"), "{sent}");
    assert!(!sent.contains("[>] Add the token type"), "{sent}");
    // And the model was told what was wrong with it, in terms it can act on.
    let told = last.messages.iter().any(|m| {
        m.text().contains("exactly one step may be in progress")
            || m.content.iter().any(|b| {
                matches!(
                    b,
                    ContentBlock::ToolResult { content, .. }
                        if content.to_text().contains("exactly one step may be in progress")
                )
            })
    });
    assert!(told, "the model was not told why: {:#?}", last.messages);
}

#[tokio::test]
async fn a_recorded_turn_is_written_down_as_it_runs() {
    let spy = Arc::new(Spy::default());
    let h = recording(
        harness(vec![
            ScriptedTurn::tool_call("t1", "list_dir", serde_json::json!({"path": "."})),
            ScriptedTurn::text("Nothing much in there."),
        ]),
        spy.clone(),
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "look around").await;
    assert_eq!(outcome.unwrap().iterations, 2);

    let snapshots = spy.snapshots.lock().await.clone();
    // Four times: the question before the model is asked it, the first round's
    // calls before they run, their results as they land, and the finished
    // turn. Each one is a point a crash could happen at and still leave
    // something worth having — the first is what makes a conversation
    // listable, with its title, while it is being answered, and the second is
    // what lets a reopened conversation say which calls were running.
    assert_eq!(snapshots, [1, 2, 3, 4]);
    assert_eq!(
        snapshots[1], 2,
        "the calls are written down before they run, not with their results"
    );
    assert_eq!(snapshots[3], session.messages.len());
    assert_eq!(
        *spy.boundaries.lock().await,
        ["start false", "end finished"],
        "a turn says where it starts and that it ended"
    );
}

#[tokio::test]
async fn owed_results_ride_in_front_of_the_next_message() {
    // A transcript the process died in: calls with no results. Sending it as
    // it stands is a request every provider rejects.
    let h = harness(vec![ScriptedTurn::text("Picking up.")]);
    let mut session = Session::new("fake");
    session.push(Message::user("write it"));
    let calls = Message::new(
        Role::Assistant,
        vec![ContentBlock::ToolUse {
            id: "w1".into(),
            name: "write_file".into(),
            input: serde_json::json!({ "path": "src/a.rs", "content": "x" }),
            signature: None,
        }],
    );
    session.owed = taurus_core::owed_results(&calls);
    session.push(calls);
    session.interrupted = Some(taurus_core::Interrupted {
        attempts: 1,
        unanswered: 1,
        cause: taurus_core::Cause::Stopped,
    });

    let (tx, _rx) = mpsc::channel(256);
    h.agent.continue_turn(&mut session, tx).await.unwrap();

    let next = &session.messages[2];
    assert_eq!(next.role, Role::User);
    match &next.content[0] {
        ContentBlock::ToolResult {
            tool_use_id,
            content,
            is_error,
        } => {
            assert_eq!(tool_use_id, "w1");
            assert!(*is_error, "nothing reported success");
            let text = content.to_text();
            assert!(text.starts_with("Outcome unknown"), "{text}");
            assert!(
                text.contains("`src/a.rs`"),
                "it names what to check: {text}"
            );
        }
        other => panic!("the owed result must come first, straight after the call: {other:?}"),
    }
    assert_eq!(next.text(), taurus_core::CONTINUE_PROMPT);
    assert!(session.owed.is_empty() && session.interrupted.is_none());
}

#[tokio::test]
async fn a_request_is_continued_at_most_three_turns_in_all() {
    let h = harness(vec![]);
    let mut session = Session::new("fake");
    session.push(Message::user("do it"));

    let (tx, _rx) = mpsc::channel(256);
    let nothing = h.agent.continue_turn(&mut session, tx).await;
    assert!(
        matches!(&nothing, Err(AgentError::Refused(m)) if m.contains("no unfinished turn")),
        "{nothing:?}"
    );

    session.interrupted = Some(taurus_core::Interrupted {
        attempts: taurus_core::MAX_ATTEMPTS,
        unanswered: 0,
        cause: taurus_core::Cause::Stopped,
    });
    let (tx, _rx) = mpsc::channel(256);
    let spent = h.agent.continue_turn(&mut session, tx).await;
    assert!(
        matches!(&spent, Err(AgentError::Refused(m)) if m.contains("Send a message")),
        "{spent:?}"
    );
    assert_eq!(session.messages.len(), 1, "a refusal adds nothing");
}

#[tokio::test]
async fn a_turn_that_failed_is_recorded_too() {
    let spy = Arc::new(Spy::default());
    let h = recording(
        harness(vec![ScriptedTurn::permanent_failure()]),
        spy.clone(),
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "ask something").await;
    assert!(outcome.is_err(), "the script fails in a way no retry fixes");

    // The transcript of a turn that broke is worth more than the transcript of
    // one that went fine, not less. Twice, both holding only the question: once
    // before the request that failed, once after it did. A turn that produced
    // nothing still leaves what was asked.
    let snapshots = spy.snapshots.lock().await.clone();
    assert_eq!(snapshots, vec![1, session.messages.len()]);
}

/// What the harness estimates a request's fixed part at, the way the loop
/// does: the system prompt plus every tool it advertises.
fn fixed_part(system_prompt: &str) -> u32 {
    use taurus_core::session::estimate_tokens;
    let tools: u32 = ToolRegistry::with_builtins()
        .definitions()
        .iter()
        .map(|t| {
            estimate_tokens(&t.name)
                + estimate_tokens(&t.description)
                + estimate_tokens(&t.input_schema.to_string())
        })
        .sum();
    estimate_tokens(system_prompt).saturating_add(tools)
}

#[tokio::test]
async fn a_long_history_on_a_dense_tokenizer_compacts_instead_of_giving_up() {
    // The failure this exists for, on the setup that produced it: a 32k local
    // model, a long conversation, and a real tokenizer that runs denser over
    // code and JSON than four-characters-a-token predicts.
    //
    // The loop refuses to summarize when the recent messages it *cannot*
    // summarize would not fit on their own — a good check, because no summary
    // can rescue that. It used to price those messages by adding the whole
    // prompt's measured overhead to them, and that overhead was a leftover:
    // the provider's count minus the estimate for the messages, so it carried
    // every token the estimator had been wrong by across the entire history.
    // On a conversation this size that is tens of thousands of tokens, all of
    // them charged against eight messages that come to eight thousand. The
    // turn then reported a window too small for its own recent history, which
    // was not true and not what had happened.
    const DENSITY: f32 = 1.35;
    let system_prompt = "x".repeat(4_000);
    let h = harness_on(
        FakeProvider::dense(vec![ScriptedTurn::text("Done.")], 32_768, DENSITY),
        Box::new(AllowAll),
        AgentConfig {
            system_prompt: system_prompt.clone(),
            ..Default::default()
        },
    );

    let mut session = Session::new("fake");
    for i in 0..60 {
        session.push(Message::user(format!("message {i} {}", "y".repeat(4_200))));
    }

    // A request on this history has already been answered, which is the
    // ordinary state of any turn past its first iteration and the state the
    // failure needs: the reading has to have been taken while the
    // conversation was already long.
    let overhead = fixed_part(&system_prompt);
    let estimated = session.estimated_tokens();
    session.record_request((estimated as f32 * DENSITY) as u32 + overhead, overhead);

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let complaints: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        complaints.is_empty(),
        "summarizing would have made room; the turn gave up instead: {complaints:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "the history was far over the window and nothing was compacted: {events:?}"
    );
}

#[tokio::test]
async fn a_tail_that_really_is_too_big_still_says_so() {
    // The other side of the same check, so the fix above cannot have been to
    // stop checking. One recent message larger than the whole budget is not a
    // thing summarizing can help with, however well the estimate is corrected,
    // and saying so once beats spending a request per iteration proving it.
    let system_prompt = "x".repeat(4_000);
    let h = harness_on(
        FakeProvider::dense(vec![ScriptedTurn::text("Done.")], 32_768, 1.0),
        Box::new(AllowAll),
        AgentConfig {
            system_prompt: system_prompt.clone(),
            ..Default::default()
        },
    );

    let mut session = Session::new("fake");
    session.push(Message::user("older".repeat(100)));
    // Comfortably past the whole budget on its own: 32,768 less the reply
    // reserve leaves about 24,500, and this is 30,000.
    session.push(Message::user("z".repeat(120_000)));

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events.iter().any(|e| matches!(
            e,
            UiEvent::Error { message } if message.contains("most recent messages")
        )),
        "a tail past the budget has to be reported, not summarized at: {events:?}"
    );
}

#[tokio::test]
async fn the_kept_tail_is_sized_in_the_units_it_is_counted_in() {
    // Code-heavy: the backend counts well over twice the estimate. The tail
    // kept verbatim is meant to be half the budget once calibrated; sized at
    // half the budget *before* calibrating, it came to more than the whole
    // budget after, and the turn said its recent messages were too large to
    // summarize around.
    const DENSITY: f32 = 2.4;
    let system_prompt = "x".repeat(4_000);
    let h = harness_on(
        FakeProvider::dense(
            vec![ScriptedTurn::text("SUMMARY"), ScriptedTurn::text("Done.")],
            32_768,
            DENSITY,
        ),
        Box::new(AllowAll),
        AgentConfig {
            system_prompt: system_prompt.clone(),
            ..Default::default()
        },
    );
    // Large enough that the tail is bounded by its tokens, not its count.
    let mut session = Session::new("fake");
    for i in 0..30 {
        session.push(Message::user(format!("message {i} {}", "y".repeat(12_000))));
    }
    let overhead = fixed_part(&system_prompt);
    let estimated = session.estimated_tokens();
    session.record_request((estimated as f32 * DENSITY) as u32 + overhead, overhead);

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    let complaints: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert!(complaints.is_empty(), "{complaints:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_configured_reply_limit_is_held_to_what_the_window_leaves() {
    let h = harness_with(
        vec![ScriptedTurn::text("Done.")],
        Box::new(AllowAll),
        AgentConfig {
            max_tokens: Some(64_000),
            ..Default::default()
        },
        8_192,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "hi").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    // A quarter of the window, the most `reply_reserve` holds back.
    assert_eq!(
        h.provider.last_request().await.unwrap().max_tokens,
        Some(2_048)
    );

    let h = harness_with(
        vec![ScriptedTurn::text("Done.")],
        Box::new(AllowAll),
        AgentConfig {
            max_tokens: Some(1_000),
            ..Default::default()
        },
        8_192,
    );
    run(&h, &mut session, "hi").await.0.unwrap();
    assert_eq!(
        h.provider.last_request().await.unwrap().max_tokens,
        Some(1_000)
    );
}

#[tokio::test]
async fn a_turn_whose_own_reads_fill_the_window_trims_inside_the_tail() {
    // A first turn: one question, then four reads of a large file, every one
    // of them recent. The trim pass used to leave the recent tail alone and
    // summarizing cannot reach it, so the turn reported a window too small
    // for its own reads — when shortening the reads it was finished with
    // made room.
    const DENSITY: f32 = 2.5;
    let system_prompt = "x".repeat(4_000);
    let h = harness_on(
        FakeProvider::dense(vec![ScriptedTurn::text("Done.")], 32_768, DENSITY),
        Box::new(AllowAll),
        AgentConfig {
            system_prompt: system_prompt.clone(),
            ..Default::default()
        },
    );

    let mut session = Session::new("fake");
    session.push(Message::user("why is the supplier id empty?"));
    for i in 0..4 {
        session.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                format!("r{i}"),
                "read_file",
                serde_json::json!({ "path": "advisor.py", "offset": i * 400 }),
            )],
        ));
        session.push(Message::new(
            Role::User,
            vec![ContentBlock::tool_result(
                format!("r{i}"),
                format!("def part_{i}():\n    return {i}\n").repeat(500),
            )],
        ));
    }
    let overhead = fixed_part(&system_prompt);
    let estimated = session.estimated_tokens();
    session.record_request((estimated as f32 * DENSITY) as u32 + overhead, overhead);

    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let complaints: Vec<&str> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::Error { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        complaints.is_empty(),
        "shortening the turn's earlier reads made room: {complaints:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::ContextTrimmed { results, .. } if *results >= 2)),
        "the reads inside the tail were not trimmed: {events:?}"
    );

    // The read the model is in the middle of is kept whole.
    let latest = session
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .find_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                ..
            } if tool_use_id == "r3" => Some(content.to_text()),
            _ => None,
        })
        .unwrap();
    assert!(latest.contains("def part_3") && latest.len() > 10_000);
}

/// A read-only tool that says, per call, whether it may share its round, and
/// counts how many of its calls were ever running at the same moment.
struct Probe {
    running: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl taurus_tools::Tool for Probe {
    fn name(&self) -> &str {
        "probe"
    }
    fn description(&self) -> &str {
        "Test probe."
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object" })
    }
    fn effect(&self) -> taurus_tools::Effect {
        taurus_tools::Effect::Read
    }
    fn runs_concurrently(&self, input: &serde_json::Value) -> bool {
        !input["alone"].as_bool().unwrap_or(false)
    }
    async fn execute(
        &self,
        _input: serde_json::Value,
        _ctx: &ToolContext,
    ) -> taurus_tools::ToolResult {
        use std::sync::atomic::Ordering;
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        self.running.fetch_sub(1, Ordering::SeqCst);
        Ok("done".into())
    }
}

/// The most calls to the probe that ran at once, over one round of two calls
/// that both ask for `alone`.
async fn most_at_once(alone: bool) -> usize {
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let tools = ToolContext::new(workspace, permissions, CancellationToken::new());
    let provider = FakeProvider::with_context_length(
        vec![
            ScriptedTurn::tool_calls(vec![
                ("p1", "probe", serde_json::json!({ "alone": alone })),
                ("p2", "probe", serde_json::json!({ "alone": alone })),
            ]),
            ScriptedTurn::text("Both finished."),
        ],
        128_000,
    );
    let probe = Arc::new(Probe {
        running: 0.into(),
        most: 0.into(),
    });
    let mut registry = ToolRegistry::with_builtins();
    registry.register(probe.clone());
    let h = Harness {
        agent: Agent::new(provider.clone(), registry, tools, AgentConfig::default()),
        provider,
        cancel: CancellationToken::new(),
        _dir: dir,
        workspace: std::path::PathBuf::new(),
    };
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "probe twice").await;
    outcome.unwrap();
    probe.most.load(std::sync::atomic::Ordering::SeqCst)
}

#[tokio::test]
async fn a_read_only_call_that_asks_to_run_alone_does() {
    // The effect says "read", which on its own would put both calls in the
    // concurrent batch. `spawn_subagent` is the real case: spawning reads,
    // and a child that writes must still not share the working tree.
    assert_eq!(most_at_once(true).await, 1);
    assert_eq!(most_at_once(false).await, 2);
}

fn relaying() -> AgentConfig {
    AgentConfig {
        context_strategy: taurus_core::ContextStrategy::Relay,
        ..Default::default()
    }
}

/// A history too big for an 8k window that trimming can't shrink, with one
/// command in it so the brief has something to list.
fn full_history() -> Session {
    let mut session = Session::new("fake");
    session.push(Message::user("Start on the report."));
    session.push(Message::new(
        Role::Assistant,
        vec![ContentBlock::tool_use(
            "c1",
            "run_command",
            serde_json::json!({ "command": "cargo test" }),
        )],
    ));
    session.push(Message::new(
        Role::User,
        vec![ContentBlock::tool_result("c1", "Exit code 101\nfailures:")],
    ));
    for i in 0..6 {
        session.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::text(format!(
                "note {i} {}",
                "z".repeat(4_000)
            ))],
        ));
        session.push(Message::user(format!("more {i} {}", "y".repeat(4_000))));
    }
    session
}

fn brief_of(session: &Session) -> String {
    session.messages[0].text()
}

#[tokio::test]
async fn a_relay_replaces_the_whole_history_with_a_brief() {
    let h = harness_with(
        vec![
            ScriptedTurn::text(
                r#"{"goal":"Finish the report","learned":["The totals are off by one"],"next":"Fix sum() in report.py"}"#,
            ),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        relaying(),
        8_000,
    );
    let mut session = full_history();
    let before = session.messages.len();

    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let relayed = events.iter().find_map(|e| match e {
        UiEvent::Relayed {
            leg,
            messages_removed,
            notes,
        } => Some((*leg, *messages_removed, *notes)),
        _ => None,
    });
    // Everything that was there, plus the message this turn added.
    assert_eq!(relayed, Some((2, before + 1, true)), "{events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "a relay is instead of a summary, not beside one"
    );

    // The brief, then the answer the next leg gave from it.
    assert_eq!(session.messages.len(), 2, "{:?}", session.messages);
    let brief = brief_of(&session);
    assert!(brief.contains("leg 2"), "{brief}");
    assert!(brief.contains("Finish the report."), "{brief}");
    assert!(brief.contains("The totals are off by one"), "{brief}");
    assert!(brief.contains("Next: Fix sum() in report.py"), "{brief}");
    assert!(brief.contains("- `cargo test` → exit 101"), "{brief}");
    // The transcript offset moves with it, so a rewind still lines up.
    assert_eq!(session.summarized_away, before);
}

#[tokio::test]
async fn a_relay_goes_ahead_when_the_notes_cannot_be_written() {
    let h = harness_with(
        vec![
            ScriptedTurn::permanent_failure(),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        relaying(),
        8_000,
    );
    let mut session = full_history();

    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(
        outcome.is_ok(),
        "the leg should go ahead without notes: {outcome:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Relayed { notes: false, .. })),
        "{events:?}"
    );
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "nothing failed that the user has to act on: {events:?}"
    );
    let brief = brief_of(&session);
    assert!(brief.contains("None were written"), "{brief}");
    assert!(brief.contains("- `cargo test` → exit 101"), "{brief}");
}

#[tokio::test]
async fn a_model_repeating_itself_in_a_half_full_window_is_handed_over_early() {
    let read = || ScriptedTurn::tool_call("r", "list_dir", serde_json::json!({ "path": "." }));
    let h = harness_with(
        vec![
            read(),
            read(),
            read(),
            read(),
            ScriptedTurn::text(r#"{"goal":"g","learned":[],"next":"Answer"}"#),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        relaying(),
        20_000,
    );
    // About 6,000 tokens of history, so with the tool schemas the window is
    // past half its 15,000-token budget and nowhere near full.
    let mut session = Session::new("fake");
    session.push(Message::user("y".repeat(24_000)));
    session.push(Message::new(
        Role::Assistant,
        vec![ContentBlock::text("ok")],
    ));

    let (outcome, events) = run(&h, &mut session, "What's here?").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events.iter().any(|e| matches!(e, UiEvent::Relayed { .. })),
        "four identical reads in a half-full window should end the leg: {events:?}"
    );
    let brief = brief_of(&session);
    assert!(brief.contains("You called `list_dir`"), "{brief}");
}

#[tokio::test]
async fn repeating_itself_in_an_empty_window_is_not_a_reason_to_hand_over() {
    let read = || ScriptedTurn::tool_call("r", "list_dir", serde_json::json!({ "path": "." }));
    let h = harness_with(
        vec![
            read(),
            read(),
            read(),
            read(),
            read(),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        relaying(),
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "What's here?").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Relayed { .. })),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_request_the_backend_says_is_too_long_is_compacted_and_sent_again() {
    // The estimate says it fits a 64,000-token window, and the backend counts
    // more than that: the case a reopened, uncalibrated conversation is.
    let too_long = ScriptedTurn {
        events: Vec::new(),
        stop: StopReason::EndTurn,
        failure: Some(ProviderError::Api {
            provider: "fake".into(),
            status: 400,
            body: "prompt is too long: 90000 tokens > 64000 maximum".into(),
            retry_after: None,
        }),
        stopped: false,
    };
    let h = harness_with(
        vec![
            too_long,
            ScriptedTurn::text("SUMMARY"),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        AgentConfig::default(),
        64_000,
    );
    let mut session = full_history();
    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "{events:?}"
    );
    assert_eq!(h.provider.request_count().await, 3);
    assert!(session
        .messages
        .iter()
        .any(|m| m.text().contains("Summary of the earlier conversation")));
}

#[tokio::test]
async fn a_relay_after_an_overflow_asks_for_its_notes_over_what_now_fits() {
    // The same overflow, under relay. The handover's notes used to be sized
    // from the whole window, so they were asked over the very history the
    // backend had just refused, and overflowed in turn.
    let too_long = ScriptedTurn {
        events: Vec::new(),
        stop: StopReason::EndTurn,
        failure: Some(ProviderError::Api {
            provider: "fake".into(),
            status: 400,
            body: "prompt is too long: 90000 tokens > 64000 maximum".into(),
            retry_after: None,
        }),
        stopped: false,
    };
    let h = harness_with(
        vec![
            too_long,
            ScriptedTurn::text(r#"{"goal":"Finish the report","learned":[],"next":"Carry on"}"#),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        relaying(),
        64_000,
    );
    let mut session = full_history();
    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events.iter().any(|e| matches!(e, UiEvent::Relayed { .. })),
        "{events:?}"
    );

    let seen = h.provider.seen.lock().await;
    let refused = &seen[0];
    let notes = &seen[1];
    let chars = |r: &taurus_provider::ChatRequest| -> usize {
        r.messages.iter().map(|m| m.text().len()).sum()
    };
    assert!(
        chars(notes) < chars(refused) / 2,
        "the notes were asked over {} characters, against {} that did not fit",
        chars(notes),
        chars(refused)
    );
}

#[tokio::test]
async fn a_request_still_too_long_after_compacting_ends_the_turn() {
    let too_long = || ScriptedTurn {
        events: Vec::new(),
        stop: StopReason::EndTurn,
        failure: Some(ProviderError::Api {
            provider: "fake".into(),
            status: 400,
            body: "prompt is too long: 90000 tokens > 64000 maximum".into(),
            retry_after: None,
        }),
        stopped: false,
    };
    let h = harness_with(
        vec![too_long(), ScriptedTurn::text("SUMMARY"), too_long()],
        Box::new(AllowAll),
        AgentConfig::default(),
        64_000,
    );
    let mut session = full_history();
    let (outcome, _) = run(&h, &mut session, "Finish the report.").await;
    assert!(
        matches!(&outcome, Err(AgentError::Provider(e)) if e.is_context_overflow()),
        "tried once, and then the backend's own words: {outcome:?}"
    );
}

#[tokio::test]
async fn a_summary_asked_again_without_tools_carries_no_tool_blocks() {
    // The summarizer answered with a call instead of the JSON, so it is asked
    // again with no tools offered. A history that still held `tool_use` and
    // `tool_result` blocks was refused by Anthropic for exactly that.
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call("x", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("SUMMARY"),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        AgentConfig::default(),
        8_000,
    );
    let mut session = full_history();
    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::Compacted { .. })));

    let seen = h.provider.seen.lock().await;
    let again = &seen[1];
    assert!(again.tools.is_empty());
    let blocks: Vec<&ContentBlock> = again.messages.iter().flat_map(|m| &m.content).collect();
    assert!(
        !blocks.iter().any(|b| matches!(
            b,
            ContentBlock::ToolUse { .. } | ContentBlock::ToolResult { .. }
        )),
        "{blocks:?}"
    );
}

#[tokio::test]
async fn the_default_strategy_still_summarizes() {
    let h = harness_with(
        vec![ScriptedTurn::text("SUMMARY"), ScriptedTurn::text("Done.")],
        Box::new(AllowAll),
        AgentConfig::default(),
        8_000,
    );
    let mut session = full_history();
    let (outcome, events) = run(&h, &mut session, "Finish the report.").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::Compacted { .. })));
    assert!(!events.iter().any(|e| matches!(e, UiEvent::Relayed { .. })));
}

#[tokio::test]
async fn the_plan_rides_after_the_point_a_cache_is_written_at() {
    // The plan is rebuilt on every request and never written into the
    // history, so a backend that caches at a marked point has to be told it
    // is there — or it marks the plan, and every step writes an entry no
    // later request carries.
    let h = plan_harness(vec![
        set_plan("t1", "Verifying the project setup"),
        ScriptedTurn::text("Done."),
        ScriptedTurn::text("Stopping here."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do the thing").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let seen = h.provider.seen.lock().await;
    assert_eq!(seen[0].volatile_tail, 0, "no plan yet, nothing volatile");
    let planned = &seen[1];
    assert_eq!(planned.volatile_tail, 1);
    let tail = planned.messages.last().unwrap().content.last().unwrap();
    assert!(
        matches!(tail, ContentBlock::Text { text } if text.contains("Verify the project setup")),
        "{tail:?}"
    );
    assert!(
        !session
            .messages
            .iter()
            .any(|m| m.text().contains("Verify the project setup")),
        "the plan stays out of the history"
    );
    assert!(seen
        .iter()
        .all(|r| r.cache_key.as_deref() == Some(session.id.as_str())));
}

/// The compaction fixture: a window too small for twenty long messages, and a
/// conversation that already has them.
fn crowded(turns: Vec<ScriptedTurn>, config: AgentConfig, window: u32) -> (Harness, Session) {
    let h = harness_with(turns, Box::new(AllowAll), config, window);
    let mut session = Session::new("fake");
    for i in 0..20 {
        session.push(Message::user(format!(
            "old message {i} {}",
            "x".repeat(1_200)
        )));
    }
    (h, session)
}

#[tokio::test]
async fn a_summary_is_asked_over_the_prefix_the_turn_already_sent() {
    // Same system prompt, same tools, the history as the turn sent it, and
    // the instruction at the end — so a backend that cached the conversation
    // reads it back rather than billing it fresh. And what it cost is counted.
    let (h, mut session) = crowded(
        vec![
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        AgentConfig {
            system_prompt: "You are Taurus.".into(),
            keep_recent_messages: 2,
            ..Default::default()
        },
        8_000,
    );
    let (outcome, _) = run(&h, &mut session, "continue").await;
    let outcome = outcome.unwrap();

    let seen = h.provider.seen.lock().await;
    let asked = &seen[0];
    assert_eq!(asked.system.as_deref(), Some("You are Taurus."));
    assert_eq!(asked.tools, seen[1].tools);
    assert!(asked.response_schema.is_some());
    assert_eq!(asked.volatile_tail, 1);
    assert!(asked
        .messages
        .last()
        .unwrap()
        .text()
        .contains("Summarize the conversation"));
    assert!(session.messages[0]
        .text()
        .contains("SUMMARY OF EARLIER WORK"));

    // One output token per request from the fake: the summary and the answer.
    assert_eq!(outcome.usage.output_tokens, 2);
    assert_eq!(session.usage.output_tokens, 2);
}

#[tokio::test]
async fn a_summary_answered_with_a_call_is_asked_again_without_tools() {
    let (h, mut session) = crowded(
        vec![
            ScriptedTurn::tool_call("c1", "read_file", serde_json::json!({ "path": "a" })),
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        8_000,
    );
    let (outcome, _) = run(&h, &mut session, "continue").await;
    let outcome = outcome.unwrap();

    let seen = h.provider.seen.lock().await;
    assert!(!seen[0].tools.is_empty());
    assert!(seen[1].tools.is_empty(), "the second ask is standalone");
    assert!(seen[1].system.as_deref().unwrap().contains("Summarize"));
    assert!(session.messages[0]
        .text()
        .contains("SUMMARY OF EARLIER WORK"));
    assert_eq!(outcome.usage.output_tokens, 3, "both attempts are billed");
}

#[tokio::test]
async fn stop_during_a_summary_leaves_the_history_alone() {
    let (h, mut session) = crowded(
        vec![ScriptedTurn::stopped_after(vec![StreamEvent::TextDelta {
            text: r#"{"goal":"fix the"#.into(),
        }])],
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        8_000,
    );
    let before = session.messages.len();
    let (outcome, events) = run(&h, &mut session, "continue").await;

    assert_eq!(outcome.unwrap().stop_reason, StopReason::Canceled);
    assert!(
        session.messages.len() > before,
        "nothing was summarized away"
    );
    assert!(!session.messages[0].text().contains("goal"));
    let summaries = h
        .provider
        .seen
        .lock()
        .await
        .iter()
        .filter(|r| r.response_schema.is_some())
        .count();
    assert_eq!(summaries, 1, "not asked again");
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "Stop is not a failure: {events:?}"
    );
}

/// A reply that ran into the output limit before it called anything: a small
/// model writing out a plan, or a file, in prose.
fn prose_cut_off(bytes: usize) -> ScriptedTurn {
    ScriptedTurn {
        stop: StopReason::MaxTokens,
        ..ScriptedTurn::text(&format!("Here is my plan. {}", "step ".repeat(bytes / 5)))
    }
}

fn told_cut_off(session: &Session) -> usize {
    session
        .messages
        .iter()
        .filter(|m| m.role == Role::User && m.text().contains("was cut off before you called"))
        .count()
}

#[tokio::test]
async fn a_reply_cut_off_before_any_call_is_told_so_and_the_turn_goes_on() {
    // Measured on a 9B model at 8k: 3,500 tokens of prose, no call, and the
    // turn ended on half a sentence with nothing edited. Left whole, that
    // prose is also more than the next request has room for.
    let h = harness_with(
        vec![
            prose_cut_off(14_000),
            ScriptedTurn::tool_call("r1", "list_dir", serde_json::json!({})),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        heavy_prompt(),
        8_000,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "rename the key").await;

    let outcome = outcome.expect("the turn finished");
    assert_eq!(outcome.stop_reason, StopReason::EndTurn);
    assert_eq!(told_cut_off(&session), 1);
    let prose = session
        .messages
        .iter()
        .find(|m| m.role == Role::Assistant && m.text().starts_with("Here is my plan"))
        .expect("the cut-off reply is still there");
    assert!(
        prose.text().len() < 5_000,
        "{} bytes kept",
        prose.text().len()
    );
    assert!(prose.text().contains("not kept"), "{}", prose.text());
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "{events:?}"
    );
    assert_eq!(h.provider.request_count().await, 3);
}

#[tokio::test]
async fn a_reply_cut_off_twice_ends_the_turn() {
    let h = harness_with(
        vec![prose_cut_off(400), prose_cut_off(400)],
        Box::new(AllowAll),
        AgentConfig::default(),
        8_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "rename the key").await;

    assert_eq!(
        outcome.expect("the turn finished").stop_reason,
        StopReason::MaxTokens
    );
    assert_eq!(told_cut_off(&session), 1, "told once, not every time");
    assert_eq!(h.provider.request_count().await, 2);
}

#[tokio::test]
async fn a_cut_off_reply_a_large_window_can_hold_is_kept_whole() {
    let h = harness(vec![prose_cut_off(14_000), ScriptedTurn::text("Done.")]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "rename the key").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert_eq!(told_cut_off(&session), 1);
    let prose = session
        .messages
        .iter()
        .find(|m| m.role == Role::Assistant && m.text().starts_with("Here is my plan"))
        .expect("the cut-off reply is still there");
    assert!(
        !prose.text().contains("not kept"),
        "shortened on a large window"
    );
}

#[tokio::test]
async fn a_summary_cut_off_at_the_token_limit_is_not_kept() {
    let (h, mut session) = crowded(
        vec![
            ScriptedTurn {
                stop: StopReason::MaxTokens,
                ..ScriptedTurn::text(r#"{"goal":"fix the"#)
            },
            ScriptedTurn::text("Carrying on."),
        ],
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        8_000,
    );
    let (outcome, events) = run(&h, &mut session, "continue").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(!session.messages[0].text().contains("goal"));
    assert!(
        events.iter().any(|e| matches!(
            e,
            UiEvent::Error { message } if message.contains("cut off")
        )),
        "{events:?}"
    );
}

#[tokio::test]
async fn a_call_with_words_in_front_of_it_is_not_a_summary() {
    let mut call = ScriptedTurn::tool_call("c1", "read_file", serde_json::json!({ "path": "a" }));
    call.events.insert(
        0,
        StreamEvent::TextDelta {
            text: "Let me check that first.".into(),
        },
    );
    let (h, mut session) = crowded(
        vec![
            call,
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        AgentConfig {
            keep_recent_messages: 2,
            ..Default::default()
        },
        8_000,
    );
    let (outcome, _) = run(&h, &mut session, "continue").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(session.messages[0]
        .text()
        .contains("SUMMARY OF EARLIER WORK"));
}

#[tokio::test]
async fn a_working_context_compacts_a_large_window_early() {
    // A 128k model held to 8k behaves as an 8k one: the conversation is
    // compacted, and the window reported is the one being worked in.
    let (h, mut session) = crowded(
        vec![
            ScriptedTurn::text("SUMMARY OF EARLIER WORK"),
            ScriptedTurn::text("Carrying on."),
        ],
        AgentConfig {
            keep_recent_messages: 2,
            context_limit: Some(8_000),
            ..Default::default()
        },
        128_000,
    );
    let (outcome, events) = run(&h, &mut session, "continue").await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::Compacted { .. })));
    assert!(events
        .iter()
        .any(|e| matches!(e, UiEvent::ContextUsed { window: 8_000, .. })));
}

// ------------------------------------------------------------ a plan's checks

/// `recorded` and `planning` at once: a turn whose writes are checkpointed and
/// whose plan names its checks, which is the only turn the checks are held to.
fn checked_plan(turns: Vec<ScriptedTurn>) -> (Agent, Arc<FakeProvider>, TempDir, TempDir) {
    let dir = TempDir::new().unwrap();
    let logs = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let store = taurus_tools::CheckpointStore::new(logs.path());
    let tools = ToolContext::new(workspace.clone(), permissions, CancellationToken::new())
        .with_checkpoints(store.begin_turn("s1", &workspace, "do some work"));
    let board = taurus_tools::PlanBoard::new();
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(taurus_tools::builtin::plan::UpdatePlan::new(
        board.clone(),
    )));
    let provider = FakeProvider::new(turns);
    let agent =
        Agent::new(provider.clone(), registry, tools, AgentConfig::default()).with_plan(board);
    (agent, provider, dir, logs)
}

/// How many times the model was handed its plan's checks to run.
fn check_nudges(request: &taurus_provider::ChatRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .map(|m| m.text())
        .filter(|text| text.contains("your plan says how to check them"))
        .collect()
}

fn bump_plan(id: &str, state: &str) -> ScriptedTurn {
    plan_call(
        id,
        serde_json::json!([{
            "text": "Write the marker",
            "state": state,
            "check": "echo marker-checked"
        }]),
    )
}

#[tokio::test]
async fn a_turn_that_ran_something_else_is_handed_the_check_its_plan_named() {
    // The model ran *a* command after its edit, which clears the generic
    // nudge — but not the one its own plan said would prove the step.
    let (agent, provider, _dir, _logs) = checked_plan(vec![
        bump_plan("p1", "active"),
        ScriptedTurn::tool_call(
            "w1",
            "write_file",
            serde_json::json!({"path": "marker.txt", "content": "x"}),
        ),
        ScriptedTurn::tool_call(
            "r1",
            "run_command",
            serde_json::json!({"command": "echo unrelated"}),
        ),
        bump_plan("p2", "done"),
        ScriptedTurn::text("Done."),
        ScriptedTurn::tool_call(
            "r2",
            "run_command",
            serde_json::json!({"command": "echo marker-checked"}),
        ),
        ScriptedTurn::text("Checked, and it passes."),
    ]);
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write the marker").await;

    let sent = provider.last_request().await.unwrap();
    let nudged = check_nudges(&sent);
    assert_eq!(nudged.len(), 1, "asked once, and only once: {nudged:#?}");
    assert!(nudged[0].contains("- echo marker-checked"), "{}", nudged[0]);
    assert_eq!(
        nudges(&sent),
        0,
        "the generic nudge is replaced, not added to"
    );
}

#[tokio::test]
async fn a_turn_that_ran_its_check_is_left_alone() {
    let (agent, provider, _dir, _logs) = checked_plan(vec![
        bump_plan("p1", "active"),
        ScriptedTurn::tool_call(
            "w1",
            "write_file",
            serde_json::json!({"path": "marker.txt", "content": "x"}),
        ),
        ScriptedTurn::tool_call(
            "r1",
            "run_command",
            serde_json::json!({"command": "echo marker-checked"}),
        ),
        bump_plan("p2", "done"),
        ScriptedTurn::text("Done, and checked."),
    ]);
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "write the marker").await;

    let sent = provider.last_request().await.unwrap();
    assert!(check_nudges(&sent).is_empty());
    assert_eq!(nudges(&sent), 0);
}

#[tokio::test]
async fn a_transcript_that_reused_a_tool_id_is_sent_with_unique_ones() {
    // An older prompted conversation, moved to a native model. The session keeps
    // what it holds; only the request is rewritten.
    let h = harness(vec![ScriptedTurn::text("ok")]);
    let mut session = Session::new("m");
    for body in ["first", "second"] {
        session.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use(
                "ptc_1",
                "read_file",
                serde_json::json!({}),
            )],
        ));
        session.push(Message::new(
            Role::User,
            vec![ContentBlock::tool_result("ptc_1", body)],
        ));
    }
    let (tx, _rx) = mpsc::channel(256);
    h.agent
        .run_turn(&mut session, Message::user("go"), tx)
        .await
        .unwrap();

    let seen = h.provider.seen.lock().await;
    let ids: Vec<&str> = seen[0]
        .messages
        .iter()
        .flat_map(Message::tool_uses)
        .map(|(id, _, _)| id)
        .collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        session.messages[2].tool_uses().next().unwrap().0,
        "ptc_1",
        "the session itself is left as it was"
    );
}

/// Every call id in a history, with its input, oldest first.
fn calls_in(session: &Session) -> Vec<(String, serde_json::Value)> {
    session
        .messages
        .iter()
        .flat_map(Message::tool_uses)
        .map(|(id, _, input)| (id.to_string(), input.clone()))
        .collect()
}

fn results_in(session: &Session) -> Vec<String> {
    session
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_provider_reusing_an_id_across_rounds_and_in_one_response_gets_distinct_calls() {
    let read = |path: &str| serde_json::json!({ "path": path });
    let h = harness(vec![
        ScriptedTurn::tool_call("x", "read_file", read("a")),
        ScriptedTurn::tool_calls(vec![
            ("x", "read_file", read("b")),
            ("x", "read_file", read("c")),
        ]),
        ScriptedTurn::text("done"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "go").await;
    outcome.unwrap();

    let calls = calls_in(&session);
    let paths: Vec<&str> = calls
        .iter()
        .map(|(_, i)| i["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["a", "b", "c"], "fragments stay with their call");
    assert_eq!(calls[0].0, "x", "an id not yet used is the provider's own");
    let ids: std::collections::HashSet<&String> = calls.iter().map(|(id, _)| id).collect();
    assert_eq!(ids.len(), 3, "{calls:?}");

    // The results and the screen go by the same ids.
    let stored: Vec<String> = calls.iter().map(|(id, _)| id.clone()).collect();
    assert_eq!(results_in(&session), stored);
    let started: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            UiEvent::ToolCallStarted { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(started, stored);
}

#[tokio::test]
async fn an_id_taken_by_compacted_history_stays_taken() {
    let h = harness(vec![
        ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "a" })),
        ScriptedTurn::text("done"),
        ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "b" })),
        ScriptedTurn::text("done"),
    ]);
    let mut session = Session::new("fake");
    run(&h, &mut session, "first").await.0.unwrap();
    // What a compaction leaves: the call is gone from the list, not the transcript.
    let count = session.messages.len();
    session.summarize_front(count, Message::user("Summary."));
    run(&h, &mut session, "second").await.0.unwrap();

    let calls = calls_in(&session);
    assert_eq!(calls.len(), 1);
    assert_ne!(calls[0].0, "x");
}

#[tokio::test]
async fn an_id_compacted_away_stays_taken_by_the_next_turns_agent() {
    // The app builds an agent per turn, so whatever a turn's agent remembers
    // is gone by the next one. The conversation has to carry it.
    let first = harness(vec![
        ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "a" })),
        ScriptedTurn::text("done"),
    ]);
    let mut session = Session::new("fake");
    run(&first, &mut session, "first").await.0.unwrap();
    let count = session.messages.len();
    session.summarize_front(count, Message::user("Summary."));

    let second = harness(vec![
        ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "b" })),
        ScriptedTurn::text("done"),
    ]);
    run(&second, &mut session, "second").await.0.unwrap();

    let calls = calls_in(&session);
    assert_eq!(calls.len(), 1);
    assert_ne!(
        calls[0].0, "x",
        "x names the first turn's call in the transcript and its spill"
    );
}

#[tokio::test]
async fn a_retry_after_a_partial_call_keeps_the_arguments_on_one_new_id() {
    // Cut off inside its arguments, with no close: nothing to keep.
    let partial = vec![
        StreamEvent::ToolUseStart {
            id: "x".into(),
            name: "read_file".into(),
        },
        StreamEvent::ToolUseInputDelta {
            id: "x".into(),
            json: "{\"pa".into(),
        },
    ];
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "a" })),
            ScriptedTurn::transient_failure_after(partial),
            ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "b" })),
            ScriptedTurn::text("done"),
        ],
        Box::new(AllowAll),
        AgentConfig {
            retry_backoff: std::time::Duration::ZERO,
            ..Default::default()
        },
        128_000,
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "go").await;
    outcome.unwrap();

    let calls = calls_in(&session);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[1].1["path"], "b");
    assert_ne!(calls[1].0, "x");
    assert_eq!(results_in(&session)[1], calls[1].0);
}

/// Notes the call each delegate's transcript was opened for.
#[derive(Default)]
struct OpenedFor(std::sync::Mutex<Vec<String>>);

#[async_trait::async_trait]
impl taurus_core::SubagentRecorder for OpenedFor {
    async fn open(
        &self,
        _agent_type: &str,
        _child: &Session,
        call: Option<&str>,
    ) -> Option<Arc<dyn TurnRecorder>> {
        self.0.lock().unwrap().push(call.unwrap_or_default().into());
        None
    }
}

#[tokio::test]
async fn two_delegations_at_once_under_one_id_stay_apart_end_to_end() {
    let task = |n: u32| {
        serde_json::json!({
            "agent_type": "explorer",
            "prompt": format!("Look through the workspace and report finding number {n}."),
        })
    };
    let provider = FakeProvider::new(vec![ScriptedTurn::tool_calls(vec![
        ("x", taurus_core::SPAWN_TOOL, task(1)),
        ("x", taurus_core::SPAWN_TOOL, task(2)),
    ])]);
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let cancel = CancellationToken::new();
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let opened = Arc::new(OpenedFor::default());
    let shared = Arc::new(tokio::sync::RwLock::new(ToolRegistry::with_builtins()));
    let spawn = taurus_core::SpawnSubagent::new(provider.clone(), shared, "fake", 2)
        .with_recorder(opened.clone());
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(spawn));
    let agent = Agent::new(
        provider,
        registry,
        ToolContext::new(workspace, permissions, cancel),
        AgentConfig::default(),
    );

    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(4096);
    agent
        .run_turn(&mut session, Message::user("go"), tx)
        .await
        .unwrap();
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }

    let stored: Vec<String> = calls_in(&session).into_iter().map(|(id, _)| id).collect();
    assert_eq!(stored.len(), 2);
    assert_ne!(stored[0], stored[1]);
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let want = sorted(stored.clone());

    let of = |pick: &dyn Fn(&UiEvent) -> Option<String>| -> Vec<String> {
        sorted(events.iter().filter_map(pick).collect())
    };
    assert_eq!(
        of(&|e| match e {
            UiEvent::ToolCallStarted { id, .. } => Some(id.clone()),
            _ => None,
        }),
        want
    );
    assert_eq!(
        of(&|e| match e {
            UiEvent::ToolCallFinished { id, .. } => Some(id.clone()),
            _ => None,
        }),
        want
    );
    assert_eq!(
        of(&|e| match e {
            UiEvent::DelegateReport { id, .. } => Some(id.clone()),
            _ => None,
        }),
        want
    );
    assert_eq!(
        of(&|e| match e {
            UiEvent::DelegateActivity {
                id,
                step: taurus_tools::DelegateStep::Started { .. },
            } => Some(id.clone()),
            _ => None,
        }),
        want
    );
    // At once: both were under way before either reported.
    let first_report = events
        .iter()
        .position(|e| matches!(e, UiEvent::DelegateReport { .. }))
        .unwrap();
    let started_before = events[..first_report]
        .iter()
        .filter(|e| {
            matches!(
                e,
                UiEvent::DelegateActivity {
                    step: taurus_tools::DelegateStep::Started { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(started_before, 2);

    assert_eq!(sorted(results_in(&session)), want);
    assert_eq!(sorted(opened.0.lock().unwrap().clone()), want);
}

#[tokio::test]
async fn an_id_in_a_reopened_conversation_is_taken() {
    // Nothing but the loaded history knows about this call.
    let h = harness(vec![
        ScriptedTurn::tool_call("x", "read_file", serde_json::json!({ "path": "b" })),
        ScriptedTurn::text("done"),
    ]);
    let mut session = Session::new("fake");
    session.push(Message::new(
        Role::Assistant,
        vec![ContentBlock::tool_use(
            "x",
            "read_file",
            serde_json::json!({ "path": "a" }),
        )],
    ));
    session.push(Message::new(
        Role::User,
        vec![ContentBlock::tool_result("x", "of a")],
    ));
    run(&h, &mut session, "go").await.0.unwrap();

    let calls = calls_in(&session);
    assert_eq!(calls[0].0, "x", "old history stays as it is");
    assert_ne!(calls[1].0, "x");
}

/// A `user_prompt_submit` hook that passes and prints something has it carried
/// into the message the model reads: "attach the current branch to every
/// prompt" as a three-line script.
#[cfg(unix)]
#[tokio::test]
async fn what_a_prompt_hook_prints_reaches_the_model_with_the_message() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let workspace = dir.path().canonicalize().unwrap();
    let script = workspace.join("branch.sh");
    std::fs::write(&script, "#!/bin/sh\necho 'on branch main'\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = taurus_hooks::HookRunner::new(vec![(
        "branch".to_string(),
        taurus_hooks::Hook {
            on: taurus_hooks::HookEvent::UserPromptSubmit,
            command: script.display().to_string(),
            args: vec![],
            matches: None,
            timeout_seconds: 5,
            foreign: None,
            disabled: false,
        },
    )]);
    let provider = FakeProvider::with_context_length(vec![ScriptedTurn::text("Hi.")], 128_000);
    let permissions = Arc::new(PermissionEngine::new(
        &workspace,
        workspace.join(".taurus"),
        Box::new(AllowAll),
    ));
    let tools = ToolContext::new(workspace.clone(), permissions, CancellationToken::new())
        .with_hooks(Arc::new(runner));
    let agent = Agent::new(
        provider.clone(),
        ToolRegistry::with_builtins(),
        tools,
        AgentConfig::default(),
    );
    let mut session = Session::new("fake");
    let (tx, mut rx) = mpsc::channel(256);
    tokio::spawn(async move { while rx.recv().await.is_some() {} });
    agent
        .run_turn(&mut session, Message::user("what's here?"), tx)
        .await
        .unwrap();

    let sent = provider.last_request().await.unwrap();
    let asked = sent.messages.last().unwrap().text();
    assert!(asked.contains("what's here?"), "{asked}");
    assert!(asked.contains("hook 'branch': on branch main"), "{asked}");
}

/// [`plan_harness`], planning.
fn planning_harness(turns: Vec<ScriptedTurn>) -> Harness {
    let h = plan_harness(turns);
    Harness {
        agent: h.agent.with_planning(true),
        ..h
    }
}

#[tokio::test]
async fn a_planning_turn_is_told_so_on_every_request() {
    // At the tail, beside the plan, and on each request rather than the first:
    // a small model reads the end of what it was sent.
    let h = planning_harness(vec![
        plan_call(
            "p1",
            serde_json::json!([{ "text": "Read the parser", "state": "todo" }]),
        ),
        ScriptedTurn::text("That's the plan."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "rework the parser").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let seen = h.provider.seen.lock().await;
    assert_eq!(seen.len(), 2);
    for request in seen.iter() {
        let tail = request.messages.last().unwrap().text();
        assert!(tail.contains(taurus_core::PLANNING_NOTE), "{tail}");
    }
    // And never in the history the conversation keeps.
    assert!(!session
        .messages
        .iter()
        .any(|m| m.text().contains(taurus_core::PLANNING_NOTE)));
}

#[tokio::test]
async fn a_plan_described_in_prose_is_asked_for_once_and_open_steps_are_not_chased() {
    // A planning turn's steps are all open by design — they're the proposal.
    // Asking it to close them would be asking it to claim work it was told not
    // to do. What it can owe is the plan itself, when it wrote it as prose.
    let h = planning_harness(vec![
        ScriptedTurn::text("First I'd read the parser, then split it."),
        plan_call(
            "p1",
            serde_json::json!([
                { "text": "Read the parser", "state": "todo" },
                { "text": "Split it in two", "state": "todo" },
            ]),
        ),
        ScriptedTurn::text("That's the plan."),
        ScriptedTurn::text("never reached"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "rework the parser").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let seen = h.provider.seen.lock().await;
    assert_eq!(
        seen.len(),
        3,
        "prose, nudge, plan; no nudge about open steps"
    );
    assert!(seen[1]
        .messages
        .iter()
        .any(|m| m.text().contains("You haven't written the plan yet")));
    assert!(!seen
        .iter()
        .flat_map(|r| r.messages.iter())
        .any(|m| m.text().contains("not marked done")));
}

/// A turn that says a lot and then calls a tool, so a few rounds fill a small
/// window with history only summarizing can shrink.
fn says_then_calls(id: &str, name: &str, input: serde_json::Value) -> ScriptedTurn {
    let mut turn = ScriptedTurn::tool_call(id, name, input);
    turn.events.insert(
        0,
        StreamEvent::TextDelta {
            text: format!("Working through it. {}", "z".repeat(6_000)),
        },
    );
    turn
}

#[tokio::test]
async fn a_summary_carries_the_request_and_the_files_exactly() {
    // The request and the file list are the two parts of a summary the
    // harness already knows exactly. Left to the model, a request becomes one
    // sentence and the file list is the part every summarizer is worst at.
    let request = "Change the greeting in small.txt to goodbye, and check other.txt agrees.";
    let summary = serde_json::json!({
        "goal": "Change the greeting.",
        "decisions": [],
        "outstanding": ["Check other.txt."],
    })
    .to_string();
    let h = harness_with(
        vec![
            says_then_calls(
                "r1",
                "read_file",
                serde_json::json!({ "path": "other.txt" }),
            ),
            says_then_calls(
                "e1",
                "edit_file",
                serde_json::json!({ "path": "small.txt", "old_string": "hello", "new_string": "goodbye" }),
            ),
            says_then_calls(
                "r2",
                "read_file",
                serde_json::json!({ "path": "small.txt" }),
            ),
            ScriptedTurn::text(&summary),
            ScriptedTurn::text("Done."),
        ],
        Box::new(AllowAll),
        AgentConfig {
            keep_recent_messages: 2,
            verify_changes: false,
            ..Default::default()
        },
        8_000,
    );
    std::fs::write(h.workspace.join("small.txt"), "hello\n").unwrap();
    std::fs::write(h.workspace.join("other.txt"), "hello\n").unwrap();

    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, request).await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, UiEvent::Compacted { .. })),
        "{events:?}"
    );
    let summary = session.messages[0].text();
    assert!(
        summary.starts_with("Summary of the earlier conversation:"),
        "{summary}"
    );
    assert!(summary.contains(request), "{summary}");
    assert!(summary.contains("Goal: Change the greeting."), "{summary}");
    let changed = summary
        .split("Files changed (recorded by the harness):")
        .nth(1)
        .expect("a changed list");
    assert!(changed.contains("- small.txt"), "{summary}");
    let read = summary
        .split("Files read (recorded by the harness):")
        .nth(1)
        .expect("a read list");
    assert!(read.contains("- other.txt"), "{summary}");
    // Read and then changed is listed once, as changed.
    assert!(!read.contains("small.txt"), "{summary}");
}

/// The text of the results message answering the call with `id`.
fn results_for(session: &Session, id: &str) -> String {
    session
        .messages
        .iter()
        .find(|m| {
            m.content.iter().any(
                |b| matches!(b, ContentBlock::ToolResult { tool_use_id, .. } if tool_use_id == id),
            )
        })
        .map(|m| m.text())
        .unwrap_or_default()
}

#[tokio::test]
async fn the_model_is_warned_one_failure_before_a_stall_ends_the_turn() {
    // Stopping cold at the limit gave a model that would have changed course
    // on being told no chance to. One short of it, it hears what's coming.
    let missing = |id: &str| {
        ScriptedTurn::tool_call(id, "read_file", serde_json::json!({ "path": "missing.rs" }))
    };
    let h = harness(vec![
        missing("t1"),
        missing("t2"),
        missing("t3"),
        ScriptedTurn::text("never reached"),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "read it").await;

    assert!(
        matches!(outcome, Err(AgentError::Stalled(3))),
        "{outcome:?}"
    );
    assert!(!results_for(&session, "t1").contains("ends this turn"));
    assert!(
        results_for(&session, "t2").contains("Another identical failure ends this turn"),
        "{}",
        results_for(&session, "t2")
    );
}

#[tokio::test]
async fn a_read_answered_the_same_three_times_is_pointed_back_at_its_answer() {
    let read =
        |id: &str| ScriptedTurn::tool_call(id, "read_file", serde_json::json!({ "path": "a.txt" }));
    let h = harness(vec![
        read("r1"),
        read("r2"),
        read("r3"),
        ScriptedTurn::text("Done."),
    ]);
    std::fs::write(h.workspace.join("a.txt"), "alpha\n").unwrap();
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "what's in a.txt?").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(!results_for(&session, "r2").contains("[taurus]"));
    assert!(
        results_for(&session, "r3").contains("`read_file` just returned exactly what"),
        "{}",
        results_for(&session, "r3")
    );
}

#[tokio::test]
async fn anything_but_a_read_starts_the_count_over() {
    // A command may have changed what the file says, so the reads after it
    // are new questions even when the answer turns out the same.
    let read =
        |id: &str| ScriptedTurn::tool_call(id, "read_file", serde_json::json!({ "path": "a.txt" }));
    let h = harness(vec![
        read("r1"),
        read("r2"),
        ScriptedTurn::tool_call(
            "c1",
            "run_command",
            serde_json::json!({ "command": "true" }),
        ),
        read("r3"),
        read("r4"),
        ScriptedTurn::text("Done."),
    ]);
    std::fs::write(h.workspace.join("a.txt"), "alpha\n").unwrap();
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "what's in a.txt?").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    for id in ["r3", "r4"] {
        assert!(!results_for(&session, id).contains("[taurus]"), "{id}");
    }
}

fn told_check_failed(session: &Session) -> bool {
    session
        .messages
        .iter()
        .any(|m| m.text().contains("The last check you ran failed"))
}

fn writes(id: &str, text: &str) -> ScriptedTurn {
    ScriptedTurn::tool_call(
        id,
        "write_file",
        serde_json::json!({ "path": "out.txt", "content": text }),
    )
}

fn runs(id: &str, command: &str) -> ScriptedTurn {
    ScriptedTurn::tool_call(id, "run_command", serde_json::json!({ "command": command }))
}

#[tokio::test]
async fn finishing_on_a_failed_check_is_asked_about_once() {
    // The paging eval: edit, run the tests, read two failures, report fixed.
    // Something ran after the edit, so the verify nudge was satisfied.
    let (agent, provider, _ws, _d, _l) = recorded(
        vec![
            writes("w1", "draft"),
            runs("c1", "echo 2 failed; exit 3"),
            ScriptedTurn::text("Fixed."),
            ScriptedTurn::text("The failure is in code I didn't touch."),
        ],
        AgentConfig::default(),
    );
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "fix it").await;

    assert!(told_check_failed(&session), "{:?}", session.messages);
    let asked = session
        .messages
        .iter()
        .find(|m| m.text().contains("The last check you ran failed"))
        .unwrap()
        .text();
    assert!(
        asked.contains("`echo 2 failed; exit 3` exited with code 3"),
        "{asked}"
    );
    // Once: the second answer ends the turn.
    assert_eq!(provider.request_count().await, 4);
}

#[tokio::test]
async fn a_check_that_passes_after_a_fix_owes_nothing() {
    let (agent, provider, _ws, _d, _l) = recorded(
        vec![
            writes("w1", "draft"),
            runs("c1", "exit 3"),
            writes("w2", "fixed"),
            runs("c2", "true"),
            ScriptedTurn::text("Fixed, and the check passes."),
        ],
        AgentConfig::default(),
    );
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "fix it").await;

    assert!(!told_check_failed(&session));
    assert_eq!(provider.request_count().await, 5);
}

#[tokio::test]
async fn a_failure_in_a_turn_that_changed_nothing_is_just_reported() {
    // "Run the tests" with nothing written: the failure is the answer, and
    // asking the model to fix it would be doing something nobody asked for.
    let (agent, provider, _ws, _d, _l) = recorded(
        vec![runs("c1", "exit 1"), ScriptedTurn::text("Two tests fail.")],
        AgentConfig::default(),
    );
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "run the tests").await;

    assert!(!told_check_failed(&session));
    assert_eq!(provider.request_count().await, 2);
}

#[tokio::test]
async fn an_edit_after_a_failed_check_is_owed_the_ordinary_nudge() {
    // Write, fail, write again, stop: what's owed is a run of the new code,
    // which the verify nudge asks for — not an argument about the old run.
    let (agent, _provider, _ws, _d, _l) = recorded(
        vec![
            writes("w1", "draft"),
            runs("c1", "exit 3"),
            writes("w2", "fixed"),
            ScriptedTurn::text("Fixed."),
            ScriptedTurn::text("Nothing to run."),
        ],
        AgentConfig::default(),
    );
    let mut session = Session::new("fake");
    drive(&agent, &mut session, "fix it").await;

    assert!(!told_check_failed(&session));
    assert!(session
        .messages
        .iter()
        .any(|m| m.text().contains("have not run anything since")));
}

/// The text of `id`'s result in `session`.
fn result_text(session: &Session, id: &str) -> String {
    session
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .find_map(|b| match b {
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                ..
            } if tool_use_id == id => Some(content.to_text().into_owned()),
            _ => None,
        })
        .expect("the call was answered")
}

/// A system prompt the size of a real one with a few instructions and skills
/// in it: with the tools, most of what an 8k window holds.
fn heavy_prompt() -> AgentConfig {
    AgentConfig {
        system_prompt: "Be careful. ".repeat(1_000),
        ..Default::default()
    }
}

#[tokio::test]
async fn a_read_on_a_small_window_is_sized_to_the_room_left() {
    // On an 8k window the system prompt and the tools take most of what isn't
    // held back for the reply. A read sized against the whole window came to
    // more than the rest, and the turn ended on it. Sized against the room
    // left, it fits as it is, and says where to pick up.
    let h = harness_with(
        vec![
            ScriptedTurn::tool_call("r1", "read_file", serde_json::json!({ "path": "big.txt" })),
            ScriptedTurn::text("It's a list of numbered lines."),
        ],
        Box::new(AllowAll),
        heavy_prompt(),
        8_000,
    );
    // Long lines: two hundred of these, the old floor, came to more than the
    // window had room for.
    let body: String = (0..3_000)
        .map(|n| format!("line {n:05} of the file {}\n", "x".repeat(90)))
        .collect();
    std::fs::write(h.workspace.join("big.txt"), body).unwrap();
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "what's in big.txt?").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "{events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, UiEvent::ContextTrimmed { .. })),
        "the read fit without being cut: {events:?}"
    );
    let result = result_text(&session, "r1");
    assert!(result.contains("line 00000"), "the start is kept: {result}");
    assert!(
        !result.contains("line 00199"),
        "not the old floor: {result}"
    );
    assert!(result.contains("read again with offset"), "{result}");
    assert_eq!(h.provider.request_count().await, 2);
}

/// A tool that answers with what it has, whatever the window: an MCP server's
/// tool knows nothing of the budget, and neither does this one.
struct Unbudgeted;

#[async_trait::async_trait]
impl taurus_tools::Tool for Unbudgeted {
    fn name(&self) -> &str {
        "dump"
    }
    fn description(&self) -> &str {
        "Dumps everything."
    }
    fn input_schema(&self) -> serde_json::Value {
        serde_json::json!({ "type": "object", "properties": {} })
    }
    fn effect(&self) -> taurus_tools::Effect {
        taurus_tools::Effect::Read
    }
    async fn execute(&self, _: serde_json::Value, _: &ToolContext) -> taurus_tools::ToolResult {
        Ok((0..3_000)
            .map(|n| format!("line {n:05} of the dump {}\n", "x".repeat(90)))
            .collect::<String>()
            .into())
    }
}

#[tokio::test]
async fn a_fresh_result_too_big_for_the_window_is_cut_rather_than_sent() {
    // A tool that doesn't size its answer to the window can still return more
    // than the system prompt and the tools leave room for. Sent whole, the
    // backend refuses it and the turn ends; cut, the model reads the start and
    // is told to ask for less.
    let mut registry = ToolRegistry::with_builtins();
    registry.register(Arc::new(Unbudgeted));
    let h = harness_using(
        FakeProvider::with_context_length(
            vec![
                ScriptedTurn::tool_call("r1", "dump", serde_json::json!({})),
                ScriptedTurn::text("It's a list of numbered lines."),
            ],
            8_000,
        ),
        Box::new(AllowAll),
        heavy_prompt(),
        registry,
    );
    let mut session = Session::new("fake");
    let (outcome, events) = run(&h, &mut session, "what's in the dump?").await;

    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(
        !events.iter().any(|e| matches!(e, UiEvent::Error { .. })),
        "{events:?}"
    );
    let result = result_text(&session, "r1");
    assert!(result.contains("cut to fit"), "{result}");
    assert!(result.contains("line 00000"), "the start is kept: {result}");
    assert_eq!(h.provider.request_count().await, 2);
}

/// `turn` with reasoning in front of it, signed the way Anthropic signs it.
fn signed(mut turn: ScriptedTurn, signature: &str) -> ScriptedTurn {
    let mut events = vec![
        StreamEvent::ThinkingDelta {
            text: "weighing it".into(),
        },
        StreamEvent::ThinkingSignature {
            signature: signature.into(),
        },
    ];
    events.append(&mut turn.events);
    turn.events = events;
    turn
}

/// Every thinking block's signature, in order.
fn signatures(messages: &[Message]) -> Vec<Option<String>> {
    messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|block| match block {
            ContentBlock::Thinking { signature, .. } => Some(signature.clone()),
            _ => None,
        })
        .collect()
}

/// Anthropic's refusal of a thinking block whose history was edited.
fn unbound() -> ScriptedTurn {
    ScriptedTurn {
        events: Vec::new(),
        stop: StopReason::EndTurn,
        failure: Some(ProviderError::Api {
            provider: "anthropic".into(),
            status: 400,
            body: "messages.1.content.0: Invalid `signature` in `thinking` block. The block is \
                   bound to a different conversation."
                .into(),
            retry_after: None,
        }),
        stopped: false,
    }
}

#[tokio::test]
async fn a_thinking_block_refused_for_an_edited_history_is_let_go_and_asked_again() {
    let h = harness(vec![unbound(), ScriptedTurn::text("Carrying on.")]);
    let mut session = Session::new("fake");
    session.push(Message::user("earlier"));
    session.push(Message::new(
        Role::Assistant,
        vec![
            ContentBlock::Thinking {
                text: "weighing it".into(),
                signature: Some("sig-1".into()),
            },
            ContentBlock::text("Earlier answer."),
        ],
    ));

    let (outcome, _) = run(&h, &mut session, "and now?").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let seen = h.provider.seen.lock().await;
    assert_eq!(seen.len(), 2, "one refusal, one retry");
    assert_eq!(signatures(&seen[0].messages), vec![Some("sig-1".into())]);
    assert_eq!(signatures(&seen[1].messages), vec![None]);
    // Kept that way, or the next request would carry the refused block again.
    assert_eq!(signatures(&session.messages), vec![None]);
    assert!(session.messages[1]
        .content
        .contains(&ContentBlock::thinking("weighing it")));
}

#[tokio::test]
async fn a_refusal_with_nothing_signed_to_let_go_ends_the_turn() {
    // The same body would fail the same way, so it isn't sent again.
    let h = harness(vec![unbound(), ScriptedTurn::text("never asked")]);
    let mut session = Session::new("fake");

    let (outcome, _) = run(&h, &mut session, "hi").await;

    assert!(
        matches!(&outcome, Err(AgentError::Provider(e)) if e.is_thinking_unbound()),
        "{outcome:?}"
    );
    assert_eq!(h.provider.seen.lock().await.len(), 1);
}

#[tokio::test]
async fn a_changed_system_prompt_lets_go_of_the_reasoning_written_under_the_old_one() {
    let on = |turns, prompt: &str| {
        harness_with(
            turns,
            Box::new(AllowAll),
            AgentConfig {
                system_prompt: prompt.into(),
                ..Default::default()
            },
            128_000,
        )
    };
    let mut session = Session::new("fake");
    let first = on(
        vec![signed(ScriptedTurn::text("First."), "sig-1")],
        "You are Taurus.",
    );
    run(&first, &mut session, "one").await.0.unwrap();
    assert_eq!(signatures(&session.messages), vec![Some("sig-1".into())]);

    // A new turn on the same prompt replays it.
    let same = on(vec![ScriptedTurn::text("Second.")], "You are Taurus.");
    run(&same, &mut session, "two").await.0.unwrap();
    assert_eq!(
        signatures(&same.provider.seen.lock().await[0].messages),
        vec![Some("sig-1".into())]
    );

    // One whose prompt changed between turns (memory saved, an instructions
    // file edited) doesn't: that block was written after the old prompt.
    let edited = on(
        vec![ScriptedTurn::text("Third.")],
        "You are Taurus.\n\nRemember: tabs.",
    );
    run(&edited, &mut session, "three").await.0.unwrap();
    assert_eq!(
        signatures(&edited.provider.seen.lock().await[0].messages),
        vec![None]
    );
}

#[tokio::test]
async fn a_plan_a_signed_reply_answered_stays_where_it_was_sent() {
    let h = plan_harness(vec![
        set_plan("t1", "Verifying the project setup"),
        signed(ScriptedTurn::text("Done."), "sig-1"),
        ScriptedTurn::text("Stopping here."),
    ]);
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do the thing").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    let seen = h.provider.seen.lock().await;
    assert!(seen.len() >= 3, "{}", seen.len());
    // The request the signed reply answered carried the plan at its tail.
    assert_eq!(seen[1].volatile_tail, 1);
    // The one after it starts with exactly what that request sent, the plan
    // included, which is what lets Anthropic accept the block again.
    let sent = &seen[1].messages;
    assert_eq!(&seen[2].messages[..sent.len()], &sent[..]);
    assert_eq!(signatures(&seen[2].messages), vec![Some("sig-1".into())]);
    // And doesn't send the same plan a second time.
    assert_eq!(seen[2].volatile_tail, 0);
    assert_eq!(
        seen[2]
            .messages
            .iter()
            .map(|m| m.text().matches("# Your current plan").count())
            .sum::<usize>(),
        1
    );
}

/// A recorder that keeps what it was handed, the way a transcript does: each
/// message once, as it stood when it was first recorded.
#[derive(Default)]
struct Transcript(tokio::sync::Mutex<Vec<Message>>);

#[async_trait::async_trait]
impl TurnRecorder for Transcript {
    async fn record(&self, session: &Session) {
        let mut written = self.0.lock().await;
        let from = written.len();
        written.extend(session.messages.iter().skip(from).cloned());
    }
}

#[tokio::test]
async fn a_plan_written_back_stays_out_of_the_transcript() {
    // A nudge is the message the plan rides on here, and nothing records a
    // nudge before it is sent. Written down with the plan on it, a reopened
    // conversation would show the plan as something the person said.
    let transcript = Arc::new(Transcript::default());
    let h = recording(
        plan_harness(vec![
            set_plan("t1", "Verifying the project setup"),
            ScriptedTurn::text("Done."),
            signed(ScriptedTurn::text("Still done."), "sig-1"),
            ScriptedTurn::text("Stopping here."),
        ]),
        transcript.clone(),
    );
    let mut session = Session::new("fake");
    let (outcome, _) = run(&h, &mut session, "do the thing").await;
    assert!(outcome.is_ok(), "{outcome:?}");

    assert!(
        session
            .messages
            .iter()
            .any(|m| m.text().contains("# Your current plan")),
        "the plan was written back into the session"
    );
    let written = transcript.0.lock().await;
    assert!(
        !written
            .iter()
            .any(|m| m.text().contains("# Your current plan")),
        "{written:#?}"
    );
}
