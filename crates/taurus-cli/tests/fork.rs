//! `taurus fork --question` through the real binary: a conversation asked
//! against a scripted OpenAI-compatible server under a scratch `TAURUS_HOME`,
//! then forked from the command line. Nothing on this machine's own config is
//! read or written, and no real provider is called.

use std::path::Path;

use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Out {
    stdout: String,
    stderr: String,
    success: bool,
}

async fn taurus(home: &Path, workspace: &Path, args: &[&str]) -> Out {
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_taurus"))
        .args(args)
        .arg("-w")
        .arg(workspace)
        .env("TAURUS_HOME", home)
        .env("RUST_LOG", "off")
        .env("NO_COLOR", "1")
        .output()
        .await
        .unwrap();
    Out {
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
        success: output.status.success(),
    }
}

/// A server that answers every request with one sentence and no tool calls,
/// so no turn changes a file.
async fn talker() -> MockServer {
    let server = MockServer::start().await;
    let body = [
        json!({"choices": [{"index": 0, "delta": {"content": "It says hello."}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ]
    .iter()
    .map(|c| format!("data: {c}\n\n"))
    .collect::<String>()
        + "data: [DONE]\n\n";
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_conversation_that_changed_no_files_forks_at_a_question() {
    let server = talker().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let workspace = workspace.path().canonicalize().unwrap();
    std::fs::write(
        home.path().join("providers.json"),
        json!([{
            "id": "fake",
            "kind": "open_ai_compatible",
            "base_url": server.uri(),
            "models": [{ "id": "scripted", "native_tools": true, "context_length": 32000 }]
        }])
        .to_string(),
    )
    .unwrap();
    std::fs::write(workspace.join("a.txt"), "hello").unwrap();

    let ask = |resume: bool, question: &'static str| {
        let (home, workspace) = (home.path().to_path_buf(), workspace.clone());
        async move {
            let mut args = vec!["run", "-p", "fake", "-m", "scripted", "-q"];
            args.push(question);
            // After the question: `--resume` takes an optional id, and
            // would take the question for one.
            if resume {
                args.push("--resume");
            }
            taurus(&home, &workspace, &args).await
        }
    };
    let first = ask(false, "what does a.txt say?").await;
    assert!(first.success, "{}{}", first.stdout, first.stderr);
    let second = ask(true, "and why?\nin one line").await;
    assert!(second.success, "{}{}", second.stdout, second.stderr);

    // Listed by question, though neither has a turn `--at` could name.
    let listed = taurus(home.path(), &workspace, &["fork"]).await;
    assert!(listed.success, "{}", listed.stderr);
    assert!(
        listed.stdout.contains("question 2") && listed.stdout.contains("and why?"),
        "{}",
        listed.stdout
    );
    assert!(listed.stdout.contains("question 1"), "{}", listed.stdout);
    assert!(
        !listed.stdout.contains("in one line"),
        "only the first line is listed: {}",
        listed.stdout
    );

    let forked = taurus(home.path(), &workspace, &["fork", "--question", "2"]).await;
    assert!(forked.success, "{}{}", forked.stdout, forked.stderr);
    assert!(
        forked
            .stdout
            .contains("Nothing from question 2 on changed files"),
        "{}",
        forked.stdout
    );
    assert!(
        forked.stdout.contains("taurus repl --resume"),
        "{}",
        forked.stdout
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("a.txt")).unwrap(),
        "hello"
    );

    // The fork holds only the first question.
    let id = forked
        .stdout
        .split("The new conversation is ")
        .nth(1)
        .and_then(|rest| rest.split('.').next())
        .unwrap_or_else(|| panic!("no new conversation named: {}", forked.stdout));
    let listed = taurus(home.path(), &workspace, &["fork", "--id", id]).await;
    assert!(listed.stdout.contains("question 1"), "{}", listed.stdout);
    assert!(!listed.stdout.contains("question 2"), "{}", listed.stdout);
}
