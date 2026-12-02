//! [`Host::run_turn`], one test per step the three frontends used to do each
//! their own way. Written before any frontend moves onto it, so a frontend
//! that does can't quietly change what a turn does.

use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use base64::Engine as _;
use taurus_core::testing::{FakeProvider, ScriptedTurn};
use taurus_core::{AgentError, Session, TurnRecorder, UiEvent};
use taurus_provider::{ChatRequest, ContentBlock};
use tempfile::TempDir;
use tokio::sync::{mpsc, Mutex};

use super::tests::{host, write_settings};
use super::*;
use crate::attach::Attachment;
use crate::sessions::SessionLog;
use crate::testing::HomeGuard;

const SESSION: &str = "conversation1";

/// A host with `provider` configured as `fake`, and a conversation with a
/// transcript on disk. The guard and the directory are held by the caller for
/// the whole test.
struct World {
    host: Host,
    session: Session,
    log: Arc<Mutex<SessionLog>>,
    workspace: PathBuf,
    _home: HomeGuard,
    _dir: TempDir,
}

impl World {
    async fn new(provider: Arc<dyn Provider>) -> Self {
        Self::with_settings(provider, None).await
    }

    async fn with_settings(provider: Arc<dyn Provider>, settings: Option<&str>) -> Self {
        let dir = TempDir::new().unwrap();
        let workspace = dir.path().canonicalize().unwrap();
        if let Some(settings) = settings {
            write_settings(&workspace, settings);
        }
        let (host, home) = host(&workspace);
        host.reload().await;
        host.use_provider("fake", provider).await;

        let mut session = Session::new("fake");
        session.id = SESSION.into();
        let log = Arc::new(Mutex::new(SessionLog::create(&session, &workspace, None)));
        Self {
            host,
            session,
            log,
            workspace,
            _home: home,
            _dir: dir,
        }
    }

    /// Runs one turn and returns how it ended, with every event it sent.
    async fn run(&mut self, request: TurnRequest) -> (TurnEnd, Vec<UiEvent>) {
        self.run_with(request, None).await
    }

    async fn run_with(
        &mut self,
        request: TurnRequest,
        recorder: Option<Arc<dyn TurnRecorder>>,
    ) -> (TurnEnd, Vec<UiEvent>) {
        let (tx, mut rx) = mpsc::channel(256);
        let collect = tokio::spawn(async move {
            let mut events = Vec::new();
            while let Some(event) = rx.recv().await {
                events.push(event);
            }
            events
        });
        let end = self
            .host
            .run_turn(
                request,
                &mut self.session,
                self.log.clone(),
                recorder,
                CancellationToken::new(),
                tx,
            )
            .await;
        (end, collect.await.unwrap())
    }
}

fn ask(text: &str) -> TurnRequest {
    TurnRequest::message("fake", "fake", text)
}

fn png() -> Attachment {
    let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend_from_slice(b"and then some pixels");
    Attachment {
        mime_type: "image/png".into(),
        data: base64::engine::general_purpose::STANDARD.encode(bytes),
    }
}

fn refusal(end: &TurnEnd) -> &str {
    match end {
        TurnEnd::Refused(why) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn a_message_is_answered_and_written_to_the_transcript() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("Hello there.")]);
    let mut world = World::new(provider.clone()).await;

    let (end, _) = world.run(ask("hi")).await;

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    assert_eq!(provider.requests().await.len(), 1);
    // No recorder was passed, so the log itself recorded the turn. Read back
    // from disk, which is what a reopened conversation would see.
    let saved = crate::sessions::load(SESSION).expect("the transcript is on disk");
    let said: Vec<String> = saved.session.messages.iter().map(|m| m.text()).collect();
    assert_eq!(said, ["hi", "Hello there."]);
}

#[tokio::test]
async fn a_recorder_that_is_passed_is_the_one_that_records() {
    #[derive(Default)]
    struct Counting {
        rounds: AtomicUsize,
        started: AtomicUsize,
    }

    #[async_trait]
    impl TurnRecorder for Counting {
        async fn record(&self, _: &Session) {
            self.rounds.fetch_add(1, Ordering::SeqCst);
        }
        async fn turn_started(&self, _: &str, _: bool) {
            self.started.fetch_add(1, Ordering::SeqCst);
        }
    }

    let provider = FakeProvider::new(vec![ScriptedTurn::text("Hello there.")]);
    let mut world = World::new(provider).await;
    let counting = Arc::new(Counting::default());

    let (end, _) = world.run_with(ask("hi"), Some(counting.clone())).await;

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    assert_eq!(counting.started.load(Ordering::SeqCst), 1);
    assert!(counting.rounds.load(Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn a_provider_nobody_configured_is_refused() {
    let provider = FakeProvider::new(vec![]);
    let mut world = World::new(provider).await;

    let (end, _) = world
        .run(TurnRequest::message("missing", "fake", "hi"))
        .await;

    assert!(
        refusal(&end).contains("no provider configured with id 'missing'"),
        "{end:?}"
    );
}

#[tokio::test]
async fn a_mistyped_command_is_refused_before_the_model_is_asked() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("I shouldn't be asked.")]);
    let mut world = World::new(provider.clone()).await;

    let (end, events) = world.run(ask("/no-such-command do a thing")).await;

    assert!(refusal(&end).contains("no-such-command"), "{end:?}");
    assert!(provider.requests().await.is_empty());
    assert!(world.session.messages.is_empty());
    // Nothing on the event stream either: it's the frontend's to show, once,
    // its own way, and not something that looks like the model answering.
    assert!(events.is_empty(), "{events:?}");
}

#[tokio::test]
async fn a_command_is_expanded_on_the_way_to_the_model() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("Swept.")]);
    let mut world = World::new(provider.clone()).await;
    // Written after the host started: the turn's own refresh is what finds it.
    let skill = world.workspace.join(".taurus/skills/tidy");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: tidy\ndescription: tidies things\n---\n\nSweep the floor.\n",
    )
    .unwrap();

    let (end, _) = world.run(ask("/tidy the kitchen")).await;

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    let sent = provider.last_request().await.unwrap();
    let asked = sent.messages.last().unwrap().text();
    assert!(asked.contains("Sweep the floor."), "{asked}");
}

#[tokio::test]
async fn an_image_is_refused_for_a_model_that_cannot_read_one() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("I can't see that.")]);
    let mut world = World::new(provider.clone()).await;
    let mut request = ask("what is wrong here?");
    request.images = vec![png()];

    let (end, _) = world.run(request).await;

    assert!(refusal(&end).contains("cannot read images"), "{end:?}");
    assert!(provider.requests().await.is_empty());
}

#[tokio::test]
async fn images_go_before_the_words() {
    let provider = FakeProvider::seeing(vec![ScriptedTurn::text("A cat.")]);
    let mut world = World::new(provider.clone()).await;
    let mut request = ask("what is this?");
    request.images = vec![png()];

    let (end, _) = world.run(request).await;

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    let sent: ChatRequest = provider.last_request().await.unwrap();
    let content = &sent.messages.last().unwrap().content;
    assert!(
        matches!(content.first(), Some(ContentBlock::Image { .. })),
        "{content:?}"
    );
    assert!(
        matches!(content.last(), Some(ContentBlock::Text { text }) if text == "what is this?"),
        "{content:?}"
    );
}

#[tokio::test]
async fn continuing_with_nothing_to_continue_fails_without_asking_the_model() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("I shouldn't be asked.")]);
    let mut world = World::new(provider.clone()).await;

    let (end, _) = world
        .run(TurnRequest::continuing("fake", "fake", "/continue"))
        .await;

    assert!(
        matches!(end, TurnEnd::Failed(AgentError::Refused(_))),
        "{end:?}"
    );
    assert!(provider.requests().await.is_empty());
}

#[tokio::test]
async fn a_turn_out_of_rounds_can_be_continued() {
    let workspace_file = "notes.txt";
    let provider = FakeProvider::new(vec![
        ScriptedTurn::tool_call(
            "call1",
            "read_file",
            serde_json::json!({ "path": workspace_file }),
        ),
        ScriptedTurn::text("Read it, and that's everything."),
    ]);
    let mut world = World::with_settings(provider.clone(), Some(r#"{"max_iterations": 1}"#)).await;
    std::fs::write(world.workspace.join(workspace_file), "remember the milk").unwrap();

    let (first, _) = world.run(ask("read my notes")).await;
    assert!(
        matches!(first, TurnEnd::Failed(AgentError::IterationLimit(1))),
        "{first:?}"
    );
    assert!(world.session.interrupted.is_some());

    let (second, _) = world
        .run(TurnRequest::continuing("fake", "fake", "read my notes"))
        .await;
    assert!(matches!(second, TurnEnd::Finished(_)), "{second:?}");
    assert!(world.session.interrupted.is_none());
}

#[tokio::test]
async fn approving_a_plan_ends_planning_as_the_turn_is_built() {
    let provider = FakeProvider::new(vec![ScriptedTurn::text("On it.")]);
    let mut world = World::new(provider).await;
    world.host.set_planning(SESSION, true, None).await;
    let mut request = ask("go ahead");
    request.approve_plan = true;

    let (end, _) = world.run(request).await;

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    assert!(!world.host.is_planning(SESSION).await);
}

#[tokio::test]
async fn a_refused_message_leaves_the_plan_unapproved() {
    // Otherwise a send that never started a turn would hand the next message
    // every tool, with nothing approved.
    let provider = FakeProvider::new(vec![]);
    let mut world = World::new(provider).await;
    world.host.set_planning(SESSION, true, None).await;
    let mut request = ask("/no-such-command go ahead");
    request.approve_plan = true;

    let (end, _) = world.run(request).await;

    refusal(&end);
    assert!(world.host.is_planning(SESSION).await);
}

#[tokio::test]
async fn a_panic_inside_the_turn_is_caught() {
    // A recorder runs on the turn's own task, as the app's does. A panicking
    // provider wouldn't do: the loop streams each request on a task of its
    // own and already turns a panic there into a provider error.
    struct Panicking;

    #[async_trait]
    impl TurnRecorder for Panicking {
        async fn record(&self, _: &Session) {}
        async fn turn_started(&self, _: &str, _: bool) {
            panic!("the recorder fell over");
        }
    }

    let provider = FakeProvider::new(vec![ScriptedTurn::text("Hello there.")]);
    let mut world = World::new(provider).await;

    let (end, _) = world.run_with(ask("hi"), Some(Arc::new(Panicking))).await;

    match end {
        TurnEnd::Panicked(why) => assert_eq!(why, "the recorder fell over"),
        other => panic!("expected a caught panic, got {other:?}"),
    }
    // And nothing inside the turn kept hold of the log.
    assert_eq!(Arc::strong_count(&world.log), 1);
}

#[tokio::test]
async fn a_turn_checked_ahead_runs_in_the_conversation_it_was_checked_for() {
    // The app's order: prepare, take the conversation, check, mark it
    // running, run.
    let provider = FakeProvider::new(vec![ScriptedTurn::text("Hello there.")]);
    let world = World::new(provider).await;
    let mut session = world.session.clone();
    let mut turn = world.host.prepare_turn(ask("hi")).await.unwrap();
    world
        .host
        .check_on_disk(&mut turn, &session.id)
        .await
        .unwrap();

    let (tx, mut rx) = mpsc::channel(256);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let end = world
        .host
        .run_prepared(
            turn,
            &mut session,
            world.log.clone(),
            None,
            CancellationToken::new(),
            tx,
        )
        .await;
    drain.await.unwrap();

    assert!(matches!(end, TurnEnd::Finished(_)), "{end:?}");
    assert_eq!(session.messages.len(), 2);
}
