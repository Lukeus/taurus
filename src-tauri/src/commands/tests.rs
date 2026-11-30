use super::*;
use std::path::Path;

#[test]
fn a_turn_in_the_folder_the_conversation_belongs_to_is_allowed() {
    assert!(check_workspace(Path::new("/src/a"), Path::new("/src/a")).is_ok());
}

#[test]
fn a_turn_from_another_folder_is_refused_and_told_where_to_go() {
    // Two checkouts of one project is the case the path has to be spelled
    // out for: "wrong workspace" would not say which of them.
    let err = check_workspace(Path::new("/src/a/taurus"), Path::new("/work/taurus"))
        .expect_err("a conversation must not be continued from another folder");
    assert!(err.contains("/src/a/taurus"), "{err}");
    assert!(
        !err.contains("/work/taurus"),
        "names the way back, not the dead end: {err}"
    );
}

fn open(model: &str) -> SessionEntry {
    SessionEntry {
        session: Arc::new(Mutex::new(Session::new(model))),
        provider_id: Mutex::new("local".into()),
        model: Mutex::new(model.into()),
        workspace: std::path::PathBuf::from("/src/a"),
        cancel: Arc::new(Mutex::new(CancellationToken::new())),
        log: Arc::new(Mutex::new(SessionLog::disabled())),
        live: Mutex::new(None),
        unattended: Arc::new(AtomicBool::new(false)),
        released: AtomicBool::new(false),
        starting: AtomicUsize::new(0),
        left: AtomicBool::new(false),
        closed: AtomicBool::new(false),
        switches: Mutex::new(Vec::new()),
        plan_edits: Mutex::new(Vec::new()),
        unattended_marks: Mutex::new(Vec::new()),
    }
}

#[tokio::test]
async fn a_close_while_a_send_is_on_its_way_waits_for_its_turn() {
    // A send that hasn't marked the conversation running yet: closing then
    // used to drop the entry under the turn about to start.
    let entry = open("m");
    entry.starting.fetch_add(1, Ordering::SeqCst);
    assert_eq!(entry.release().await, Release::WhenTheTurnEnds);
    assert!(entry.was_released());
    // With nothing on its way and nothing running, it goes at once.
    let idle = open("m");
    assert_eq!(idle.release().await, Release::Now);
    // And says so, for a send that took hold of it a moment before.
    assert!(idle.closed.load(Ordering::SeqCst));
    assert!(!entry.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_conversation_mid_turn_still_says_which_model_it_is_on() {
    // The first thing a turn review asks. A turn holds the session for its
    // whole run, so an answer read out of the session waits for all of it
    // — and "Review this turn" sat on "Reading it over…" until it ended.
    let entry = open("small-model");
    let _turn = entry.session.lock().await;

    let model = tokio::time::timeout(std::time::Duration::from_secs(2), session_model(&entry))
        .await
        .expect("waited for the running turn to finish");

    assert_eq!(model, "small-model");
}

#[tokio::test]
async fn usage_mid_turn_is_left_to_the_transcript_rather_than_waited_for() {
    let entry = open("m");
    let fixed = usage::Fixed::new("", Vec::new());

    let turn = entry.session.lock().await;
    assert!(
        open_usage(&entry, &fixed).is_none(),
        "a running turn's session is not readable, and must not be waited on"
    );

    drop(turn);
    assert!(
        open_usage(&entry, &fixed).is_some(),
        "between turns it answers from memory"
    );
}

#[tokio::test]
async fn what_cannot_happen_mid_turn_is_refused_and_told_what_to_do() {
    let entry = open("m");

    let turn = entry.session.lock().await;
    let err = entry
        .idle("stop it before rewinding")
        .expect_err("a rewind must not run underneath a turn");
    assert_eq!(
        err,
        "this conversation is mid-turn; stop it before rewinding"
    );

    drop(turn);
    assert!(entry.idle("stop it before rewinding").is_ok());
}

/// Leaving a conversation is not stopping the turn in it.
///
/// The rule the whole of long-running work rests on. Closing is what happens
/// on every switch between conversations, and while it cancelled, a task you
/// started and then looked away from was a task you had killed.
#[tokio::test]
async fn letting_go_of_a_conversation_mid_turn_waits_for_the_turn() {
    let entry = open("m");
    *entry.live.lock().await = Some(Arc::new(crate::live::Live::new()));

    assert_eq!(entry.release().await, Release::WhenTheTurnEnds);
    assert!(
        entry.was_released(),
        "the turn has to find out, or the conversation is held for the life of the process"
    );
}

#[tokio::test]
async fn letting_go_of_an_idle_conversation_is_immediate() {
    let entry = open("m");

    assert_eq!(entry.release().await, Release::Now);
    assert!(
        !entry.was_released(),
        "nothing is owed to a turn that is not running"
    );
}

/// Coming back to a conversation before its turn ends must un-say the release,
/// or the turn ending reaps an entry the window is using.
#[tokio::test]
async fn reopening_a_released_conversation_keeps_it() {
    let entry = open("m");
    *entry.live.lock().await = Some(Arc::new(crate::live::Live::new()));
    entry.release().await;

    entry.keep();

    assert!(!entry.was_released());
}

/// A reload marks what the old page had open; the new page reopening one
/// takes it back, so the tidy-up still working through the list leaves it be.
#[test]
fn reopening_after_a_reload_takes_the_conversation_back() {
    let entry = open("m");
    entry.left.store(true, Ordering::SeqCst);

    entry.keep();

    assert!(!entry.left.load(Ordering::SeqCst));
}

#[test]
fn the_skill_draft_prompt_quotes_the_trigger_limit_the_loader_enforces() {
    let system = library::skill_draft_system();
    assert!(
        system.contains(&format!(
            "under {} characters",
            taurus_skills::skill::TRIGGER_MAX
        )),
        "{system}"
    );
}

#[test]
fn a_skill_draft_in_a_fence_is_still_read() {
    let reply = "Here you go:\n```json\n{\"name\": \"cut-release\", \"description\": \"Cuts a \
                 release\", \"when_to_use\": \"When a release is asked for\", \"body\": \"1. Run \
                 the tests. {braces} included.\"}\n```";
    let json = library::extract_json(reply).expect("an object");
    let drafted: library::DraftedSkill = serde_json::from_str(json).expect("a skill");
    let _ = drafted;
}

#[test]
fn links_can_open_in_the_browser() {
    // `allow-open-url` grants the command and no address, and the plugin
    // refuses whatever isn't in a scope. On its own it makes every link in a
    // reply a click that does nothing, and the error goes nowhere anyone sees.
    let capability: serde_json::Value =
        serde_json::from_str(include_str!("../../capabilities/default.json")).unwrap();
    let granted = capability["permissions"].as_array().unwrap();
    assert!(granted.iter().any(|p| p == "opener:allow-default-urls"));
}

#[tokio::test]
async fn a_proposal_that_fails_to_save_can_be_pressed_again() {
    let pending = dashmap::DashMap::new();
    pending.insert("p1".to_string(), "draft".to_string());

    let failed: CmdResult<()> = settling(&pending, "p1", "proposal", |_| async {
        Err("this can't be saved as written".to_string())
    })
    .await;
    assert!(failed.is_err());

    // The second press finds what the first one had.
    let saved = settling(&pending, "p1", "proposal", |draft| async move { Ok(draft) }).await;
    assert_eq!(saved.as_deref(), Ok("draft"));
    assert!(pending.is_empty(), "a settled proposal is still parked");

    let gone: CmdResult<()> = settling(&pending, "p1", "proposal", |_| async { Ok(()) }).await;
    assert_eq!(gone, Err("no pending proposal 'p1'".to_string()));
}
