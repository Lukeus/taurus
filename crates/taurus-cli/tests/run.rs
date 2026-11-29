//! `taurus run` the way a script or a person at a pipe sees it: the real
//! binary, against a scripted OpenAI-compatible server and a scratch
//! `TAURUS_HOME`, so nothing on this machine's own config is read or written.

use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Run {
    stdout: String,
    success: bool,
}

async fn run(server: &MockServer, args: &[&str]) -> Run {
    let home = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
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
    std::fs::write(
        home.path().join("settings.json"),
        json!({"verify_changes": false}).to_string(),
    )
    .unwrap();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_taurus"))
        .arg("run")
        .args(["-p", "fake", "-m", "scripted", "-w"])
        .arg(workspace.path())
        .args(args)
        .env("TAURUS_HOME", home.path())
        .env("RUST_LOG", "off")
        .env("NO_COLOR", "1")
        .output()
        .await
        .unwrap();
    // Nothing of Taurus's own is left in the folder it worked in.
    assert!(
        !workspace.path().join(".taurus").exists(),
        "a run wrote a .taurus folder into the workspace"
    );
    Run {
        stdout: String::from_utf8(output.stdout).unwrap(),
        success: output.status.success(),
    }
}

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

#[tokio::test]
async fn a_json_run_the_backend_refuses_ends_on_an_error_event() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(400).set_body_string(r#"{"error":{"message":"bad request"}}"#),
        )
        .mount(&server)
        .await;

    let run = run(&server, &["--json", "say hi"]).await;
    assert!(!run.success);
    let last: Value = serde_json::from_str(run.stdout.lines().last().expect("some events"))
        .unwrap_or_else(|e| panic!("{e}: {}", run.stdout));
    assert_eq!(last["type"], "error", "{}", run.stdout);
    assert!(
        last["message"].as_str().is_some_and(|m| !m.is_empty()),
        "{last}"
    );
    // Exactly one: a turn that says why it stopped is not said for twice.
    assert_eq!(
        run.stdout
            .lines()
            .filter(|l| l.contains(r#""type":"error""#))
            .count(),
        1,
        "{}",
        run.stdout
    );
}

#[tokio::test]
async fn text_from_two_rounds_is_not_run_together() {
    // Quiet, so no tool line breaks the first round's sentence: the second
    // round's text used to follow it on the same line.
    let server = MockServer::start().await;
    let first = sse(&[
        json!({"choices": [{"index": 0, "delta": {"content": "Looking first."}}]}),
        json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": "call_1", "type": "function",
            "function": {"name": "list_dir", "arguments": "{}"}
        }]}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ]);
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(first)
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[
            json!({"choices": [{"index": 0, "delta": {"content": "Found it."}}]}),
            json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        ]))
        .mount(&server)
        .await;

    let run = run(&server, &["--quiet", "look"]).await;
    assert!(run.success, "{}", run.stdout);
    assert!(!run.stdout.contains("first.Found"), "{:?}", run.stdout);
    assert!(
        run.stdout.contains("Looking first.\n\nFound it."),
        "{:?}",
        run.stdout
    );
}

#[tokio::test]
async fn a_one_round_answer_gains_no_blank_lines() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[
            json!({"choices": [{"index": 0, "delta": {"content": "Hello."}}]}),
            json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        ]))
        .mount(&server)
        .await;

    let run = run(&server, &["--quiet", "say hello"]).await;
    assert!(run.success, "{}", run.stdout);
    assert_eq!(run.stdout, "Hello.\n");
}
