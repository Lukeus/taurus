//! Normalized blocks to Anthropic's Messages API shape.
//!
//! The shortest conversion in the harness, and deliberately so: the normalized
//! types were modelled on Anthropic content blocks in the first place, because
//! blocks are the superset that an OpenAI or Ollama response maps into without
//! loss. This file is mostly renaming fields.

use serde_json::{json, Value};
use taurus_provider::{
    anthropic_redacted, anthropic_signature, replay_input, ChatRequest, ContentBlock, Role, ToolDef,
};

/// Marks a prefix worth caching on the way out.
///
/// Anthropic prices a cache read at about a tenth of a fresh read, and the part
/// of every request that repeats is the fixed overhead — the system prompt and
/// the tool schemas — plus the whole conversation before the newest round.
/// Three breakpoints out of the four allowed cover it:
///
/// - one after the system prompt, which also covers the tools rendered before
///   it;
/// - one at the end of the stable history, which writes the entry the *next*
///   request reads;
/// - one where the previous request put that second one, which is the entry
///   *this* request reads.
///
/// The third is what makes a read certain rather than likely. Anthropic only
/// looks back about twenty blocks from a breakpoint for an earlier entry, and
/// a round of nine parallel tool calls is more blocks than that — so without
/// it, a wide round re-wrote the whole conversation at a premium.
fn ephemeral() -> Value {
    json!({ "type": "ephemeral" })
}

/// The `tools` array. Unmarked: the system prompt's breakpoint covers it, since
/// tools render first.
pub fn tools_to_wire(tools: &[ToolDef]) -> Vec<Value> {
    tools
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                // The one field that needs no translation at all: `ToolDef`
                // already carries a JSON Schema under the name Anthropic uses.
                "input_schema": t.input_schema,
            })
        })
        .collect()
}

/// The `system` field, as blocks so a cache breakpoint can sit on it.
///
/// Tools render before system, so a breakpoint here covers both. That is the
/// whole fixed overhead of a request in one entry.
pub fn system_to_wire(system: Option<&str>) -> Option<Value> {
    let system = system.map(str::trim).filter(|s| !s.is_empty())?;
    Some(json!([{
        "type": "text",
        "text": system,
        "cache_control": ephemeral(),
    }]))
}

/// Flattens history into Anthropic's message list.
///
/// Two structural differences from the normalized form. System messages do not
/// exist here — the system prompt is a top-level field, and a `Role::System`
/// inside the history would be rejected — so any that appear are folded into
/// the following user turn rather than dropped. And a tool result is a *user*
/// message containing `tool_result` blocks, not a role of its own, which is
/// already how the normalized form carries it.
pub fn messages_to_wire(request: &ChatRequest) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut carried_system = String::new();

    for message in &request.messages {
        if message.role == Role::System {
            // Nowhere to put it in the wire format, and silently discarding a
            // system message would lose an instruction somebody wrote.
            carried_system.push_str(&message.text());
            carried_system.push('\n');
            continue;
        }

        let mut blocks = block_list(&message.content);
        if !carried_system.is_empty() && message.role == Role::User {
            blocks.insert(0, json!({ "type": "text", "text": carried_system.trim() }));
            carried_system.clear();
        }
        if blocks.is_empty() {
            continue;
        }

        out.push(json!({
            "role": match message.role {
                Role::Assistant => "assistant",
                // System was handled above; anything else is a user turn.
                _ => "user",
            },
            "content": blocks,
        }));
    }

    // A trailing system message with no user turn after it still has to arrive.
    if !carried_system.is_empty() {
        out.push(json!({
            "role": "user",
            "content": [{ "type": "text", "text": carried_system.trim() }],
        }));
    }

    mark_for_caching(&mut out, volatile_blocks(request));
    out
}

/// How many wire blocks at the very end belong to this request alone. See
/// [`ChatRequest::volatile_tail`].
///
/// Counted after conversion rather than taken as given, because conversion
/// drops blocks — an empty text, an unsigned thinking block — and a count of
/// the normalized blocks would then skip past the end of the plan and into the
/// history it was meant to protect.
fn volatile_blocks(request: &ChatRequest) -> usize {
    match request.messages.last() {
        Some(last) if last.role != Role::System => {
            let tail = request.volatile_tail.min(last.content.len());
            block_list(&last.content[last.content.len() - tail..]).len()
        }
        _ => 0,
    }
}

fn block_list(content: &[ContentBlock]) -> Vec<Value> {
    let mut blocks = Vec::new();
    for block in content {
        match block {
            // Whitespace counts as empty: Anthropic refuses a text block with
            // nothing but whitespace in it, and a local model's "\n\n" before a
            // tool call would otherwise fail every later request once the
            // conversation moved here.
            ContentBlock::Text { text } if text.trim().is_empty() => {}
            ContentBlock::Text { text } => blocks.push(json!({"type": "text", "text": text})),

            // Replayed rather than dropped, unlike every other adapter here. A
            // turn that reasoned and then called a tool is only legal on the
            // next request if its thinking comes back signed and unedited.
            //
            // Without a signature it cannot be sent at all — the field is not
            // optional on the wire, and a fabricated one is worse than none —
            // so an unsigned block is omitted. Reasoning the provider withheld
            // goes back as it came, `redacted_thinking` with its data, which
            // was carried where a signature goes. Another provider's
            // signature, from earlier in a conversation that changed provider,
            // is left out like an unsigned block: this API can't verify it,
            // and sending it is a 400.
            ContentBlock::Thinking { text, signature } => {
                let signature = signature.as_deref();
                if let Some(data) = signature.and_then(anthropic_redacted) {
                    blocks.push(json!({"type": "redacted_thinking", "data": data}));
                } else if let Some(signature) = signature.and_then(anthropic_signature) {
                    blocks.push(json!({
                        "type": "thinking",
                        "thinking": text,
                        "signature": signature,
                    }));
                }
            }

            ContentBlock::ToolUse {
                id, name, input, ..
            } => blocks.push(json!({
                "type": "tool_use",
                "id": id,
                "name": name,
                // An object here, unlike OpenAI, where it is a JSON string.
                "input": replay_input(input),
            })),

            // The one adapter that can carry a picture inside the result
            // itself. Everywhere else a tool's image has to be relocated into
            // the message after it; here `content` is a block list of the same
            // shape the rest of this function is building, so it goes across
            // as it stands.
            ContentBlock::ToolResult {
                tool_use_id,
                content,
                is_error,
            } => blocks.push(json!({
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "content": tool_result_content(content),
                "is_error": is_error,
            })),

            ContentBlock::Image { mime_type, data } => blocks.push(json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": mime_type,
                    "data": data,
                },
            })),
        }
    }
    blocks
}

/// Puts the two message breakpoints: at the end of the stable history, and on
/// the user message before it, where the previous request put its own.
///
/// Every request in an agent loop is the one before it plus an assistant
/// message and a user message, so the previous request's newest user message
/// is this request's second-newest — and since the volatile tail is never
/// written into the history, its last block is exactly where that request's
/// breakpoint sat. The same holds across turns: the first request of a turn
/// reads what the last request of the turn before it wrote.
fn mark_for_caching(messages: &mut [Value], volatile: usize) {
    let Some((index, block)) = stable_end(messages, volatile) else {
        return;
    };
    mark(messages, index, block);

    let previous = messages[..index]
        .iter()
        .rposition(|m| m["role"] == "user")
        .filter(|&user| {
            messages[user + 1..=index]
                .iter()
                .any(|m| m["role"] == "assistant")
        });
    if let Some(user) = previous {
        if let Some(block) = last_markable(&messages[user]) {
            mark(messages, user, block);
        }
    }
}

/// The last block before the volatile tail that can carry a breakpoint, as a
/// message index and a block index.
fn stable_end(messages: &[Value], volatile: usize) -> Option<(usize, usize)> {
    let mut skip = volatile;
    for (index, message) in messages.iter().enumerate().rev() {
        let blocks = message["content"].as_array()?;
        let usable = blocks.len().saturating_sub(skip);
        skip = skip.saturating_sub(blocks.len());
        if let Some(block) = (0..usable).rev().find(|&b| markable(&blocks[b])) {
            return Some((index, block));
        }
    }
    None
}

fn last_markable(message: &Value) -> Option<usize> {
    let blocks = message["content"].as_array()?;
    (0..blocks.len()).rev().find(|&b| markable(&blocks[b]))
}

/// Thinking blocks cannot carry `cache_control`; the API rejects the request.
fn markable(block: &Value) -> bool {
    !matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

fn mark(messages: &mut [Value], index: usize, block: usize) {
    if let Some(block) = messages[index]["content"]
        .as_array_mut()
        .and_then(|blocks| blocks.get_mut(block))
        .and_then(Value::as_object_mut)
    {
        block.insert("cache_control".into(), ephemeral());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use taurus_provider::Message;

    #[test]
    fn whitespace_only_text_is_left_out() {
        let blocks = block_list(&[
            ContentBlock::text("\n\n"),
            ContentBlock::tool_use("toolu_1", "read_file", json!({"path": "a.txt"})),
        ]);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(blocks[0]["type"], "tool_use");
    }

    fn user_and_assistant() -> ChatRequest {
        ChatRequest::new(
            "claude-opus-5",
            vec![
                Message::user("hello"),
                Message::new(
                    Role::Assistant,
                    vec![ContentBlock::tool_use(
                        "toolu_1",
                        "read_file",
                        json!({"path": "a.txt"}),
                    )],
                ),
                Message::new(
                    Role::User,
                    vec![ContentBlock::tool_result("toolu_1", "file body")],
                ),
            ],
        )
    }

    #[test]
    fn tool_input_stays_an_object() {
        // The structural difference from OpenAI, where the same field is a
        // JSON string assembled across frames.
        let wire = messages_to_wire(&user_and_assistant());
        assert!(wire[1]["content"][0]["input"].is_object());
        assert_eq!(wire[1]["content"][0]["input"]["path"], "a.txt");
    }

    #[test]
    fn a_tool_result_is_a_user_message_not_a_role_of_its_own() {
        let wire = messages_to_wire(&user_and_assistant());
        assert_eq!(wire[2]["role"], "user");
        assert_eq!(wire[2]["content"][0]["type"], "tool_result");
        assert_eq!(wire[2]["content"][0]["tool_use_id"], "toolu_1");
    }

    #[test]
    fn the_system_prompt_leaves_the_message_list_entirely() {
        // A `system` role inside `messages` is rejected by this API, so it
        // rides the top-level field instead.
        let request = ChatRequest::new("m", vec![Message::user("hi")]).with_system("S");
        let system = system_to_wire(request.system.as_deref()).expect("a system block");
        assert_eq!(system[0]["text"], "S");
        let wire = messages_to_wire(&request);
        assert!(wire.iter().all(|m| m["role"] != "system"));
    }

    #[test]
    fn a_system_message_inside_the_history_is_folded_forward_not_dropped() {
        // Somebody wrote that instruction. Having nowhere to put it is not a
        // reason for it to vanish.
        let request = ChatRequest::new(
            "m",
            vec![
                Message::new(Role::System, vec![ContentBlock::text("be terse")]),
                Message::user("hello"),
            ],
        );
        let wire = messages_to_wire(&request);
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0]["role"], "user");
        assert_eq!(wire[0]["content"][0]["text"], "be terse");
        assert_eq!(wire[0]["content"][1]["text"], "hello");
    }

    #[test]
    fn signed_thinking_is_replayed_and_unsigned_thinking_is_not() {
        // Signed: a turn that reasoned and then called a tool is only legal on
        // the next request with its thinking intact. Unsigned: the field is not
        // optional on the wire and this harness cannot produce one.
        let request = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        text: "reasoned".into(),
                        signature: Some("sig-abc".into()),
                    },
                    ContentBlock::thinking("redacted, no signature"),
                    ContentBlock::text("answer"),
                ],
            )],
        );
        let wire = messages_to_wire(&request);
        let blocks = wire[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 2, "{blocks:#?}");
        assert_eq!(blocks[0]["type"], "thinking");
        assert_eq!(blocks[0]["signature"], "sig-abc");
        assert_eq!(blocks[1]["text"], "answer");
    }

    #[test]
    fn openai_reasoning_from_earlier_in_the_conversation_is_left_out() {
        // A conversation that started on OpenAI's Responses route and moved
        // here. That reasoning is sealed for another API, and passing it off
        // as a signature fails every request from now on.
        let request = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        text: "reasoned on OpenAI".into(),
                        signature: Some(format!(
                            "{}sealed",
                            taurus_provider::OPENAI_REASONING_PREFIX
                        )),
                    },
                    ContentBlock::text("answer"),
                ],
            )],
        );
        let wire = messages_to_wire(&request);
        let blocks = wire[0]["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 1, "{blocks:#?}");
        assert_eq!(blocks[0]["text"], "answer");
    }

    #[test]
    fn a_call_whose_input_never_parsed_goes_back_as_an_empty_object() {
        // Truncated at max_tokens, recorded as null, and refused on replay on
        // every request after it. Transcripts already hold these.
        let request = ChatRequest::new(
            "m",
            vec![
                Message::new(
                    Role::Assistant,
                    vec![ContentBlock::tool_use("t1", "write_file", Value::Null)],
                ),
                Message::new(
                    Role::User,
                    vec![ContentBlock::tool_error("t1", "bad input")],
                ),
            ],
        );
        let wire = messages_to_wire(&request);
        assert_eq!(wire[0]["content"][0]["input"], json!({}));
    }

    #[test]
    fn a_gemini_signature_is_left_out() {
        let request = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::Assistant,
                vec![
                    ContentBlock::Thinking {
                        text: "reasoned on Gemini".into(),
                        signature: Some(format!("{}g", taurus_provider::GEMINI_THOUGHT_PREFIX)),
                    },
                    ContentBlock::text("answer"),
                ],
            )],
        );
        let wire = messages_to_wire(&request);
        assert_eq!(wire[0]["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn the_system_prompt_and_the_newest_turn_are_both_cache_breakpoints() {
        // The system prompt and tool schemas are the fixed overhead `taurus
        // usage` reports; the newest turn is what makes the cached prefix grow
        // with the conversation rather than reset each iteration.
        let request = ChatRequest::new("m", vec![Message::user("hi")]).with_system("S");
        let system = system_to_wire(request.system.as_deref()).unwrap();
        assert_eq!(system[0]["cache_control"]["type"], "ephemeral");

        let wire = messages_to_wire(&request);
        assert_eq!(
            wire.last().unwrap()["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
    }

    fn marked(wire: &[Value]) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for (m, message) in wire.iter().enumerate() {
            for (b, block) in message["content"].as_array().unwrap().iter().enumerate() {
                if block.get("cache_control").is_some() {
                    found.push((m, b));
                }
            }
        }
        found
    }

    #[test]
    fn the_newest_turn_and_the_one_before_it_carry_the_message_breakpoints() {
        // Four is the ceiling on breakpoints per request, and the system
        // prompt takes one. The newest round writes the entry the next request
        // reads; the round before it is the entry this request reads.
        let wire = messages_to_wire(&user_and_assistant());
        assert_eq!(marked(&wire), vec![(0, 0), (2, 0)]);

        let mut longer = user_and_assistant();
        longer.messages.push(Message::new(
            Role::Assistant,
            vec![ContentBlock::tool_use("toolu_2", "grep", json!({}))],
        ));
        longer.messages.push(Message::new(
            Role::User,
            vec![ContentBlock::tool_result("toolu_2", "hits")],
        ));
        assert_eq!(marked(&messages_to_wire(&longer)), vec![(2, 0), (4, 0)]);
    }

    #[test]
    fn the_breakpoint_sits_before_the_plan_not_on_it() {
        // The plan is appended to each request and never written into the
        // history. An entry that ends in it is one no later request carries,
        // so marking it paid a cache write on the whole conversation every
        // iteration and read none of it back.
        let mut request = user_and_assistant();
        request.messages[2]
            .content
            .push(ContentBlock::text("Your plan: 1. [active] read a.txt"));
        request.volatile_tail = 1;
        let wire = messages_to_wire(&request);
        assert_eq!(
            wire[2]["content"][1]["text"],
            "Your plan: 1. [active] read a.txt"
        );
        assert_eq!(marked(&wire), vec![(0, 0), (2, 0)]);
    }

    #[test]
    fn a_volatile_message_of_its_own_moves_the_breakpoint_into_the_one_before() {
        let mut request = user_and_assistant();
        request.messages.push(Message::new(
            Role::Assistant,
            vec![
                ContentBlock::Thinking {
                    text: "hm".into(),
                    signature: Some("sig".into()),
                },
                ContentBlock::text("done"),
            ],
        ));
        request
            .messages
            .push(Message::user("Write the summary now."));
        request.volatile_tail = 1;
        let wire = messages_to_wire(&request);
        // On the answer's text, never its thinking, and the user message
        // before it is the previous request's breakpoint.
        assert_eq!(marked(&wire), vec![(2, 0), (3, 1)]);
    }

    #[test]
    fn an_image_becomes_a_base64_source_block() {
        let request = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::User,
                vec![
                    ContentBlock::text("what is this"),
                    ContentBlock::Image {
                        mime_type: "image/png".into(),
                        data: "AAAA".into(),
                    },
                ],
            )],
        );
        let wire = messages_to_wire(&request);
        let image = &wire[0]["content"][1];
        assert_eq!(image["source"]["type"], "base64");
        assert_eq!(image["source"]["media_type"], "image/png");
        assert_eq!(image["source"]["data"], "AAAA");
    }

    #[test]
    fn a_tool_definition_needs_no_translation() {
        let tools = tools_to_wire(&[ToolDef {
            name: "read_file".into(),
            description: "reads".into(),
            input_schema: json!({"type": "object"}),
        }]);
        assert_eq!(tools[0]["name"], "read_file");
        assert_eq!(tools[0]["input_schema"]["type"], "object");
    }
}

/// A tool's answer as Anthropic's `tool_result` content list.
///
/// Text and images map straight across. JSON becomes text, because this API has
/// no structured block inside a tool result and a bare object there is a 400 —
/// the model still reads it as JSON, which is what the tool meant by it.
fn tool_result_content(output: &taurus_provider::ToolOutput) -> Value {
    use taurus_provider::ToolResultBlock;
    // Without empty text, which this API refuses inside a result as it does
    // anywhere else. An MCP server answering `{"type":"text","text":""}` put
    // one in the history, and every request after it failed.
    let mut blocks: Vec<Value> = output
        .as_slice()
        .iter()
        .filter(|block| !matches!(block, ToolResultBlock::Text { text } if text.trim().is_empty()))
        .map(|block| match block {
            ToolResultBlock::Text { text } => json!({"type": "text", "text": text}),
            ToolResultBlock::Json { value } => {
                json!({"type": "text", "text": value.to_string()})
            }
            ToolResultBlock::Image { mime_type, data } => json!({
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": mime_type,
                    "data": data,
                },
            }),
        })
        .collect();
    if blocks.is_empty() {
        blocks.push(json!({"type": "text", "text": "(no output)"}));
    }
    Value::Array(blocks)
}

#[cfg(test)]
mod image_tests {
    use super::*;
    use taurus_provider::{ChatRequest, ContentBlock, Message, Role};

    #[test]
    fn an_empty_text_in_a_result_is_left_out() {
        use taurus_provider::{ToolOutput, ToolResultBlock};
        let only_empty = ToolOutput::blocks(vec![ToolResultBlock::Text {
            text: String::new(),
        }])
        .unwrap();
        assert_eq!(
            tool_result_content(&only_empty),
            json!([{"type": "text", "text": "(no output)"}])
        );
        let mixed = ToolOutput::blocks(vec![
            ToolResultBlock::Text { text: " ".into() },
            ToolResultBlock::Text { text: "ok".into() },
        ])
        .unwrap();
        assert_eq!(
            tool_result_content(&mixed),
            json!([{"type": "text", "text": "ok"}])
        );
    }

    #[test]
    fn a_tool_that_returned_a_picture_sends_it_inside_the_result() {
        // The one adapter that can. Everywhere else the image has to be lifted
        // into a message of its own; here `tool_result` content is a block list
        // of the same shape this whole function builds.
        let output = taurus_provider::ToolOutput::blocks(vec![
            taurus_provider::ToolResultBlock::text("the chart"),
            taurus_provider::ToolResultBlock::image("image/png", "aGk="),
        ])
        .expect("two blocks");
        let request = ChatRequest::new(
            "claude",
            vec![Message::new(
                Role::User,
                vec![ContentBlock::tool_result("t1", output)],
            )],
        );

        let wire = messages_to_wire(&request);
        let content = &wire[0]["content"][0]["content"];
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(content[1]["source"]["data"], "aGk=");
    }

    #[test]
    fn structured_output_crosses_as_text_rather_than_a_bare_object() {
        // There is no JSON block inside a `tool_result` here, and an object in
        // that position is a 400. The model still reads it as JSON.
        let request = ChatRequest::new(
            "claude",
            vec![Message::new(
                Role::User,
                vec![ContentBlock::tool_result(
                    "t1",
                    taurus_provider::ToolOutput::json(serde_json::json!({"rows": 3})),
                )],
            )],
        );
        let wire = messages_to_wire(&request);
        let content = &wire[0]["content"][0]["content"];
        assert_eq!(content[0]["type"], "text");
        assert!(content[0]["text"].as_str().unwrap().contains("rows"));
    }
    /// What building one request costs on a long conversation with pictures
    /// in it: sixty messages, three 2 MB screenshots, and twenty 8 KB tool
    /// results. Ignored, because only a release build's numbers mean anything.
    ///
    /// Three numbers, one per copy the request makes: the history cloned for
    /// the attempt, the wire body built from it, and the body serialized. The
    /// first two are the ones that look avoidable, and measured they are about
    /// a sixth of the whole — serialization is the rest, and every design pays
    /// it, because those are the bytes that go on the wire. See
    /// `docs/development.md` before rewriting the adapters to save them.
    #[test]
    #[ignore]
    fn request_build_cost_on_a_long_conversation() {
        let image = "A".repeat(2 * 1024 * 1024);
        let mut messages = Vec::new();
        for turn in 0..20 {
            let mut asked = vec![ContentBlock::text(format!(
                "question {turn}: what does this part of the code do, and why"
            ))];
            if turn % 7 == 0 {
                asked.push(ContentBlock::Image {
                    mime_type: "image/png".into(),
                    data: image.clone(),
                });
            }
            messages.push(Message::new(Role::User, asked));
            messages.push(Message::new(
                Role::Assistant,
                vec![ContentBlock::tool_use(
                    format!("toolu_{turn}"),
                    "read_file",
                    serde_json::json!({"path": "src/lib.rs"}),
                )],
            ));
            messages.push(Message::new(
                Role::User,
                vec![ContentBlock::ToolResult {
                    tool_use_id: format!("toolu_{turn}"),
                    content: taurus_provider::ToolOutput::text("x".repeat(8 * 1024)),
                    is_error: false,
                }],
            ));
        }
        let request = ChatRequest::new("claude-opus-5", messages);
        let time = |label: &str, f: &mut dyn FnMut()| {
            f();
            let t = std::time::Instant::now();
            for _ in 0..20 {
                f();
            }
            eprintln!("{label}  {:>10.1?} per request", t.elapsed() / 20);
        };
        time("clone the messages     ", &mut || {
            std::hint::black_box(request.messages.clone());
        });
        time("build the wire body    ", &mut || {
            std::hint::black_box(crate::wire::MessagesBody::from_request(
                &request, None, None,
            ));
        });
        let body = crate::wire::MessagesBody::from_request(&request, None, None);
        time("serialize the wire body", &mut || {
            std::hint::black_box(serde_json::to_vec(&body).unwrap());
        });
    }
}
