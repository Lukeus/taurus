//! `taurus acp` the way an editor drives it: the real binary, over stdin and
//! stdout, against a scripted OpenAI-compatible server and a scratch
//! `TAURUS_HOME`, so nothing on this machine's own config is read or written.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Editor {
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    /// Every `session/update` seen so far.
    updates: Vec<Value>,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    workspace: std::path::PathBuf,
}

impl Editor {
    async fn start(server: &MockServer) -> Self {
        Self::start_with(server, json!({})).await
    }

    /// Started against a model with `overrides` on top of the usual config,
    /// such as one that can't read images.
    async fn start_with(server: &MockServer, overrides: Value) -> Self {
        Self::start_configured(server, overrides, json!({})).await
    }

    /// Started with `settings` on top of the usual ones, such as a lower
    /// ceiling on a turn's rounds.
    async fn start_configured(server: &MockServer, overrides: Value, settings: Value) -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let mut model = json!({ "id": "scripted", "native_tools": true, "context_length": 32000 });
        for (key, value) in overrides.as_object().unwrap() {
            model[key] = value.clone();
        }
        std::fs::write(
            home.path().join("providers.json"),
            json!([{
                "id": "fake",
                "kind": "open_ai_compatible",
                "base_url": server.uri(),
                "models": [model]
            }])
            .to_string(),
        )
        .unwrap();
        // The once-per-turn "check your work" nudge would ask the scripted
        // model a second time after a write; these tests are about the
        // protocol, not that.
        let mut all = json!({"verify_changes": false});
        for (key, value) in settings.as_object().unwrap() {
            all[key] = value.clone();
        }
        std::fs::write(home.path().join("settings.json"), all.to_string()).unwrap();
        Self::spawn(home, workspace)
    }

    /// The editor closed and opened again: a new `taurus acp` on the same
    /// config and the same folder, with nothing carried over in memory.
    async fn restart(self) -> Self {
        let Editor {
            mut _child,
            stdin,
            _dirs: (home, workspace),
            ..
        } = self;
        drop(stdin);
        let _ = tokio::time::timeout(Duration::from_secs(15), _child.wait()).await;
        Self::spawn(home, workspace)
    }

    fn spawn(home: tempfile::TempDir, workspace: tempfile::TempDir) -> Self {
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_taurus"))
            .arg("acp")
            // Somewhere that isn't the workspace, as an editor's is: a path
            // resolved against the process's own folder would land here.
            .current_dir(home.path())
            .env("TAURUS_HOME", home.path())
            .env("RUST_LOG", "off")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let path = workspace.path().canonicalize().unwrap();
        Self {
            _child: child,
            stdin,
            lines,
            updates: Vec::new(),
            _dirs: (home, workspace),
            workspace: path,
        }
    }

    async fn send(&mut self, message: Value) {
        let mut line = message.to_string();
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    /// The next message that isn't a `session/update`, keeping the updates.
    async fn next(&mut self) -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(30), self.lines.next_line())
                .await
                .expect("an answer within 30 s")
                .unwrap()
                .expect("the agent is still running");
            let message: Value = serde_json::from_str(&line)
                .unwrap_or_else(|_| panic!("stdout carried something that isn't JSON: {line}"));
            if message["method"] == "session/update" {
                self.updates.push(message["params"]["update"].clone());
                continue;
            }
            return message;
        }
    }

    async fn call(&mut self, id: i64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        let answer = self.next().await;
        assert_eq!(answer["id"], id, "{answer}");
        answer
    }

    /// A session in `cwd`, after `initialize` has been done.
    async fn open_in(&mut self, id: i64, cwd: &std::path::Path) -> String {
        let created = self
            .call(
                id,
                "session/new",
                json!({"cwd": cwd.display().to_string(), "mcpServers": []}),
            )
            .await;
        created["result"]["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("{created}"))
            .to_string()
    }

    async fn open(&mut self) -> String {
        self.initialize().await;
        let cwd = self.workspace.display().to_string();
        let created = self
            .call(1, "session/new", json!({"cwd": cwd, "mcpServers": []}))
            .await;
        created["result"]["sessionId"]
            .as_str()
            .unwrap_or_else(|| panic!("{created}"))
            .to_string()
    }

    async fn initialize(&mut self) -> Value {
        let init = self
            .call(
                0,
                "initialize",
                json!({"protocolVersion": 1, "clientCapabilities": {}}),
            )
            .await;
        assert_eq!(init["result"]["protocolVersion"], 1, "{init}");
        init
    }

    fn said(&self) -> String {
        self.updates
            .iter()
            .filter(|u| u["sessionUpdate"] == "agent_message_chunk")
            .filter_map(|u| u["content"]["text"].as_str())
            .collect()
    }
}

fn sse(chunks: &[Value]) -> ResponseTemplate {
    let mut body: String = chunks.iter().map(|c| format!("data: {c}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

fn says(text: &str) -> ResponseTemplate {
    sse(&[
        json!({"choices": [{"index": 0, "delta": {"content": text}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
    ])
}

#[tokio::test]
async fn a_prompt_streams_its_answer_and_ends_the_turn() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Hello from Taurus."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let session = editor.open().await;

    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "say hello"}]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert_eq!(editor.said(), "Hello from Taurus.");
}

#[tokio::test]
async fn a_write_is_asked_about_in_the_editor_and_runs_when_allowed() {
    let server = MockServer::start().await;
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "write_file", "arguments": "{\"path\":\"note.txt\",\"content\":\"from the editor\"}"}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Written."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let session = editor.open().await;
    std::fs::write(editor.workspace.join("note.txt"), "what was there").unwrap();

    editor
        .send(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
            "params": {"sessionId": session, "prompt": [{"type": "text", "text": "write a note"}]}}))
        .await;

    // The agent asks before writing, with the edit as a diff against the
    // file in the workspace, named by its whole path, whatever folder the
    // editor started the agent in.
    let asked = editor.next().await;
    assert_eq!(asked["method"], "session/request_permission", "{asked}");
    let tool_call = &asked["params"]["toolCall"];
    let full = editor.workspace.join("note.txt").display().to_string();
    assert_eq!(tool_call["kind"], "edit");
    assert_eq!(tool_call["content"][0]["type"], "diff");
    assert_eq!(tool_call["content"][0]["path"], full);
    assert_eq!(tool_call["content"][0]["oldText"], "what was there");
    assert_eq!(tool_call["content"][0]["newText"], "from the editor");
    assert_eq!(tool_call["locations"][0]["path"], full);
    editor
        .send(json!({"jsonrpc": "2.0", "id": asked["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}}))
        .await;

    let done = editor.next().await;
    assert_eq!(done["id"], 2, "{done}");
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert_eq!(
        std::fs::read_to_string(editor.workspace.join("note.txt")).unwrap(),
        "from the editor"
    );
    let statuses: Vec<&str> = editor
        .updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "tool_call_update")
        .filter_map(|u| u["status"].as_str())
        .collect();
    assert_eq!(statuses, ["completed"]);
    assert_eq!(editor.said(), "Written.");
}

#[tokio::test]
async fn a_denied_write_writes_nothing() {
    let server = MockServer::start().await;
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "write_file", "arguments": "{\"path\":\"note.txt\",\"content\":\"x\"}"}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Understood."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let session = editor.open().await;
    editor
        .send(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
            "params": {"sessionId": session, "prompt": [{"type": "text", "text": "write a note"}]}}))
        .await;
    let asked = editor.next().await;
    assert_eq!(asked["method"], "session/request_permission");
    editor
        .send(json!({"jsonrpc": "2.0", "id": asked["id"],
            "result": {"outcome": {"outcome": "cancelled"}}}))
        .await;
    let done = editor.next().await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert!(!editor.workspace.join("note.txt").exists());
}

#[tokio::test]
async fn an_unknown_method_and_an_unknown_session_are_errors_not_silence() {
    let server = MockServer::start().await;
    let mut editor = Editor::start(&server).await;
    editor.open().await;
    let unknown = editor.call(7, "session/fly", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32601, "{unknown}");
    let missing = editor
        .call(
            8,
            "session/prompt",
            json!({"sessionId": "nope", "prompt": [{"type": "text", "text": "hi"}]}),
        )
        .await;
    assert_eq!(missing["error"]["code"], -32602, "{missing}");
}

#[tokio::test]
async fn a_session_s_turn_runs_in_its_own_folder_after_another_was_opened() {
    let server = MockServer::start().await;
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "write_file", "arguments": "{\"path\":\"note.txt\",\"content\":\"A\"}"}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Done."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let a = editor.open().await;
    // A second window's folder, opened after the first: the host now has
    // this one open.
    let other = tempfile::tempdir().unwrap();
    let other_path = other.path().canonicalize().unwrap();
    editor.open_in(5, &other_path).await;

    editor
        .send(
            json!({"jsonrpc": "2.0", "id": 6, "method": "session/prompt",
            "params": {"sessionId": a, "prompt": [{"type": "text", "text": "write a note"}]}}),
        )
        .await;
    let asked = editor.next().await;
    assert_eq!(asked["method"], "session/request_permission", "{asked}");
    editor
        .send(json!({"jsonrpc": "2.0", "id": asked["id"],
            "result": {"outcome": {"outcome": "selected", "optionId": "allow-once"}}}))
        .await;
    let done = editor.next().await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert_eq!(
        std::fs::read_to_string(editor.workspace.join("note.txt")).unwrap(),
        "A",
        "written in session A's folder"
    );
    assert!(
        !other_path.join("note.txt").exists(),
        "not in the folder opened last"
    );
}

#[tokio::test]
async fn the_agent_exits_when_the_editor_goes_even_mid_question() {
    let server = MockServer::start().await;
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "write_file", "arguments": "{\"path\":\"note.txt\",\"content\":\"x\"}"}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Stopped."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let session = editor.open().await;
    editor
        .send(json!({"jsonrpc": "2.0", "id": 2, "method": "session/prompt",
            "params": {"sessionId": session, "prompt": [{"type": "text", "text": "write a note"}]}}))
        .await;
    let asked = editor.next().await;
    assert_eq!(asked["method"], "session/request_permission", "{asked}");

    // The editor quits with the question unanswered.
    let Editor {
        mut _child, stdin, ..
    } = editor;
    drop(stdin);
    let exited = tokio::time::timeout(Duration::from_secs(15), _child.wait()).await;
    assert!(
        exited.is_ok(),
        "taurus acp was still running after its editor went"
    );
}

/// A PNG as far as anything checks: the signature, then bytes.
const PNG: &str = "iVBORw0KGgphbmQgdGhlbiBzb21lIHBpeGVscw==";

#[tokio::test]
async fn a_turn_out_of_rounds_is_picked_up_with_continue() {
    let server = MockServer::start().await;
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "read_file", "arguments": "{\"path\":\"notes.txt\"}"}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("It says to remember the milk."))
        .mount(&server)
        .await;
    let mut editor =
        Editor::start_configured(&server, json!({}), json!({"max_iterations": 1})).await;
    let session = editor.open().await;
    std::fs::write(editor.workspace.join("notes.txt"), "remember the milk").unwrap();

    let first = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "read my notes"}]}),
        )
        .await;
    assert_eq!(
        first["result"]["stopReason"], "max_turn_requests",
        "{first}"
    );

    // Typed in the editor's own box, as it is in the CLI.
    let second = editor
        .call(
            3,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "/continue"}]}),
        )
        .await;
    assert_eq!(second["result"]["stopReason"], "end_turn", "{second}");
    assert!(
        editor.said().ends_with("It says to remember the milk."),
        "{}",
        editor.said()
    );
}

#[tokio::test]
async fn an_image_in_the_prompt_reaches_the_model() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("A screenshot."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let init = editor
        .call(
            0,
            "initialize",
            json!({"protocolVersion": 1, "clientCapabilities": {}}),
        )
        .await;
    assert_eq!(
        init["result"]["agentCapabilities"]["promptCapabilities"]["image"], true,
        "{init}"
    );
    let cwd = editor.workspace.clone();
    let session = editor.open_in(1, &cwd).await;

    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [
                {"type": "text", "text": "what is this?"},
                {"type": "image", "mimeType": "image/png", "data": PNG},
            ]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert_eq!(editor.said(), "A screenshot.");

    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    let user = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .unwrap();
    let parts = user["content"]
        .as_array()
        .unwrap_or_else(|| panic!("{user}"));
    // Where the picture sits among the parts is the OpenAI adapter's choice,
    // so only that both arrived is asserted here.
    let image = parts
        .iter()
        .find(|p| p["type"] == "image_url")
        .unwrap_or_else(|| panic!("no image in {user}"));
    assert_eq!(
        image["image_url"]["url"],
        format!("data:image/png;base64,{PNG}")
    );
    assert!(
        parts.iter().any(|p| p["text"]
            .as_str()
            .is_some_and(|t| t.contains("what is this?"))),
        "{user}"
    );
}

#[tokio::test]
async fn an_image_for_a_model_that_cannot_see_is_said_and_nothing_is_sent() {
    let server = MockServer::start().await;
    let mut editor = Editor::start_with(&server, json!({"vision": false})).await;
    let session = editor.open().await;
    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [
                {"type": "image", "mimeType": "image/png", "data": PNG},
            ]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    assert!(
        editor.said().contains("cannot read images"),
        "{}",
        editor.said()
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_plan_reaches_the_editor_and_a_finished_one_is_cleared_next_turn() {
    let server = MockServer::start().await;
    let arguments = json!({"steps": [
        {"text": "Read the parser", "state": "done"},
        {"text": "Add the token type", "state": "done"},
    ]})
    .to_string();
    let call = json!({"choices": [{"index": 0, "delta": {"tool_calls": [{
        "index": 0, "id": "call_1", "type": "function",
        "function": {"name": "update_plan", "arguments": arguments}
    }]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[call, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("Done."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    let session = editor.open().await;

    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "add a token"}]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let plans: Vec<&Value> = editor
        .updates
        .iter()
        .filter(|u| u["sessionUpdate"] == "plan")
        .collect();
    assert_eq!(plans.len(), 1, "{:?}", editor.updates);
    assert_eq!(
        plans[0]["entries"],
        json!([
            {"content": "Read the parser", "priority": "medium", "status": "completed"},
            {"content": "Add the token type", "priority": "medium", "status": "completed"},
        ])
    );

    // The next turn starts without it, in Taurus and in the editor.
    editor.updates.clear();
    let done = editor
        .call(
            3,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "thanks"}]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let first_plan = editor
        .updates
        .iter()
        .find(|u| u["sessionUpdate"] == "plan")
        .expect("the finished plan is cleared");
    assert_eq!(first_plan["entries"], json!([]));
}

#[tokio::test]
async fn a_conversation_reopened_in_a_new_process_replays_and_goes_on() {
    let server = MockServer::start().await;
    let plan = json!({"steps": [
        {"text": "Read the note", "state": "done"},
        {"text": "Answer it", "state": "todo"},
    ]})
    .to_string();
    let calls = json!({"choices": [{"index": 0, "delta": {"tool_calls": [
        {"index": 0, "id": "call_1", "type": "function",
         "function": {"name": "read_file", "arguments": "{\"path\":\"note.txt\"}"}},
        {"index": 1, "id": "call_2", "type": "function",
         "function": {"name": "update_plan", "arguments": plan}},
    ]}}]});
    let stop = json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]});
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(&[calls, stop]))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(says("It says hello."))
        .mount(&server)
        .await;
    let mut editor = Editor::start(&server).await;
    std::fs::write(editor.workspace.join("note.txt"), "hello from the note").unwrap();
    let session = editor.open().await;
    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "read the note"}]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");

    // The editor closes and opens again, and asks for the conversation back.
    let mut editor = editor.restart().await;
    let init = editor.initialize().await;
    assert_eq!(
        init["result"]["agentCapabilities"]["loadSession"], true,
        "{init}"
    );
    let cwd = editor.workspace.display().to_string();
    let loaded = editor
        .call(
            1,
            "session/load",
            json!({"sessionId": session, "cwd": cwd, "mcpServers": []}),
        )
        .await;
    assert_eq!(
        loaded["result"]["modes"]["currentModeId"], "default",
        "{loaded}"
    );

    // Every update arrived before the answer, in the order it happened.
    let kinds: Vec<&str> = editor
        .updates
        .iter()
        .map(|u| u["sessionUpdate"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message_chunk",
            "tool_call",
            "tool_call",
            "tool_call_update",
            "tool_call_update",
            "agent_message_chunk",
            // The harness asking about the unfinished plan, and the answer.
            // It's in the conversation as a user message, so it's replayed as
            // one, as the app draws it.
            "user_message_chunk",
            "agent_message_chunk",
            "plan",
        ],
        "{:?}",
        editor.updates
    );
    assert_eq!(editor.updates[0]["content"]["text"], "read the note");
    assert_eq!(editor.updates[1]["toolCallId"], "call_1");
    assert_eq!(editor.updates[1]["kind"], "read");
    let read = &editor.updates[3];
    assert_eq!(read["toolCallId"], "call_1");
    assert_eq!(read["status"], "completed");
    assert!(
        read["content"][0]["content"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("hello from the note")),
        "{read}"
    );
    assert!(
        editor.said().starts_with("It says hello."),
        "{}",
        editor.said()
    );
    // The unfinished plan comes back as the host restored it.
    assert_eq!(
        editor.updates[8]["entries"],
        json!([
            {"content": "Read the note", "priority": "medium", "status": "completed"},
            {"content": "Answer it", "priority": "medium", "status": "pending"},
        ])
    );

    // And it goes on: the next turn is sent with what came before.
    editor.updates.clear();
    let done = editor
        .call(
            2,
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "text", "text": "thanks"}]}),
        )
        .await;
    assert_eq!(done["result"]["stopReason"], "end_turn", "{done}");
    let requests = server.received_requests().await.unwrap();
    let last: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
    assert_eq!(last["model"], "scripted");
    let sent = last["messages"].to_string();
    assert!(sent.contains("read the note"), "{sent}");
    assert!(sent.contains("hello from the note"), "{sent}");
    assert!(sent.contains("thanks"), "{sent}");
}

#[tokio::test]
async fn loading_a_conversation_that_was_never_saved_is_an_error() {
    let server = MockServer::start().await;
    let mut editor = Editor::start(&server).await;
    editor.initialize().await;
    let cwd = editor.workspace.display().to_string();
    let missing = editor
        .call(
            1,
            "session/load",
            json!({"sessionId": "nope", "cwd": cwd, "mcpServers": []}),
        )
        .await;
    assert_eq!(missing["error"]["code"], -32602, "{missing}");
    assert!(editor.updates.is_empty());
}
