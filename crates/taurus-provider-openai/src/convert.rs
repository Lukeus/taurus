//! Content blocks to OpenAI messages.

use taurus_provider::{relocated_note, replay_input, ChatRequest, ContentBlock, ToolDef};

pub fn tools_to_wire(tools: &[ToolDef]) -> Vec<serde_json::Value> {
    tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.input_schema,
                }
            })
        })
        .collect()
}

/// [`messages_with_reasoning`] with no reasoning handed back, for the tests
/// that are about the shape of everything else.
#[cfg(test)]
pub fn messages_to_wire(request: &ChatRequest) -> Vec<serde_json::Value> {
    messages_with_reasoning(request, false)
}

/// Flattens block-structured history into OpenAI's message list, optionally
/// handing the current turn's reasoning back as `reasoning_content`.
///
/// Tool results become standalone `role: "tool"` messages keyed by
/// `tool_call_id`, and images ride along inside a multi-part user message.
///
/// DeepSeek in thinking mode and Kimi K2 Thinking refuse a tool loop whose
/// earlier assistant calls come back without the reasoning that produced
/// them ("reasoning_content is missing in assistant tool call message"), so
/// the second request of every such turn failed.
///
/// Narrow on purpose, because a strict server can refuse a field it doesn't
/// know:
///
/// - Only on assistant messages that carry `tool_calls`, which is what those
///   APIs ask for.
/// - Only after the last message a person wrote: the current turn's loop.
///   Reasoning from earlier turns isn't wanted back by either, and older
///   DeepSeek models refused it.
/// - Only unsigned reasoning. Signed blocks are Anthropic's or the Responses
///   route's, and mean nothing here.
///
/// Inside one turn, reasoning on this route exists only if this backend
/// streamed it, so a server that never sends `reasoning_content` is never
/// sent one back. OpenAI's own API hides reasoning on this route and is
/// left out regardless; see [`crate::OpenAiProvider`].
pub fn messages_with_reasoning(request: &ChatRequest, replay: bool) -> Vec<serde_json::Value> {
    let mut out = Vec::new();

    // The last message a person wrote, as opposed to one carrying tool
    // results. Everything after it is the turn in progress.
    let turn_starts = request
        .messages
        .iter()
        .rposition(|m| {
            m.role == taurus_provider::Role::User
                && m.content
                    .iter()
                    .any(|b| !matches!(b, ContentBlock::ToolResult { .. }))
        })
        .map_or(0, |at| at + 1);

    if let Some(system) = request.system.as_ref().filter(|s| !s.trim().is_empty()) {
        out.push(serde_json::json!({ "role": "system", "content": system }));
    }

    // Which call each result answers, for the one thing the wire format does
    // not carry it for: the note on a relocated image, which has to name the
    // tool or the picture reads as something the user sent. Built up front
    // rather than per message because a result and its call are in different
    // messages by construction.
    let names_by_id: std::collections::HashMap<&str, &str> = request
        .messages
        .iter()
        .flat_map(|m| m.tool_uses())
        .map(|(id, name, _)| (id, name))
        .collect();

    for (at, message) in request.messages.iter().enumerate() {
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut images = Vec::new();
        let mut tool_calls = Vec::new();
        let mut results = Vec::new();
        // After every result rather than beside its own: the next result still
        // has to follow the assistant's calls with nothing between.
        let mut relocated_images = Vec::new();

        for block in &message.content {
            match block {
                ContentBlock::Text { text: t } => text.push_str(t),
                // Never as text, which distorts the next turn. Collected for
                // `reasoning_content` only; see `messages_with_reasoning`.
                ContentBlock::Thinking {
                    text: t,
                    signature: None,
                } => reasoning.push_str(t),
                ContentBlock::Thinking { .. } => {}
                ContentBlock::Image { mime_type, data } => {
                    images.push(serde_json::json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime_type};base64,{data}") }
                    }));
                }
                ContentBlock::ToolUse {
                    id, name, input, ..
                } => {
                    tool_calls.push(serde_json::json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            // Arguments are a JSON *string* here, unlike Ollama.
                            "arguments": replay_input(input).to_string(),
                        }
                    }));
                }
                ContentBlock::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    // `role: "tool"` carries a string and nothing else here,
                    // so an image a tool handed back travels as a user message
                    // after the round's results.
                    let (body, relocated) = content.split_relocating_images();
                    // No error flag on this message shape, so the marker has
                    // to be in the text.
                    let body = if *is_error {
                        format!("Error: {body}")
                    } else {
                        body
                    };
                    results.push(serde_json::json!({
                        "role": "tool",
                        "tool_call_id": tool_use_id,
                        "content": body,
                    }));
                    if !relocated.is_empty() {
                        let mut parts = vec![serde_json::json!({
                            "type": "text",
                            "text": relocated_note(names_by_id.get(tool_use_id.as_str()).copied(), relocated.len()),
                        })];
                        parts.extend(relocated.iter().map(|(mime_type, data)| {
                            serde_json::json!({
                                "type": "image_url",
                                "image_url": { "url": format!("data:{mime_type};base64,{data}") }
                            })
                        }));
                        relocated_images.push(serde_json::json!({
                            "role": "user",
                            "content": parts,
                        }));
                    }
                }
            }
        }

        results.append(&mut relocated_images);

        if !text.is_empty() || !images.is_empty() || !tool_calls.is_empty() {
            let mut msg = serde_json::Map::new();
            msg.insert("role".into(), message.role.as_str().into());
            if images.is_empty() {
                msg.insert("content".into(), text.into());
            } else {
                let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
                parts.extend(images);
                msg.insert("content".into(), parts.into());
            }
            if !tool_calls.is_empty() {
                msg.insert("tool_calls".into(), tool_calls.into());
                if replay
                    && at >= turn_starts
                    && message.role == taurus_provider::Role::Assistant
                    && !reasoning.trim().is_empty()
                {
                    msg.insert("reasoning_content".into(), reasoning.into());
                }
            }
            // Results first when a message carries both. A `role: "tool"`
            // message answers the assistant call before it and nothing may come
            // between the two, so text sharing a message with tool results has
            // to follow them rather than lead.
            if results.is_empty() {
                out.push(serde_json::Value::Object(msg));
            } else {
                out.extend(std::mem::take(&mut results));
                out.push(serde_json::Value::Object(msg));
            }
        }
        out.extend(results);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_current_turns_reasoning_goes_back_with_its_tool_calls() {
        use taurus_provider::{Message, Role};
        let thought = |t: &str| ContentBlock::Thinking {
            text: t.into(),
            signature: None,
        };
        let request = ChatRequest::new(
            "deepseek",
            vec![
                Message::user("first question"),
                Message::new(
                    Role::Assistant,
                    vec![
                        thought("old"),
                        ContentBlock::tool_use("a", "read", serde_json::json!({})),
                    ],
                ),
                Message::new(Role::User, vec![ContentBlock::tool_result("a", "x")]),
                Message::new(
                    Role::Assistant,
                    vec![thought("said"), ContentBlock::text("done")],
                ),
                Message::user("second question"),
                Message::new(
                    Role::Assistant,
                    vec![
                        thought("look first"),
                        ContentBlock::tool_use("b", "read", serde_json::json!({})),
                    ],
                ),
                Message::new(Role::User, vec![ContentBlock::tool_result("b", "y")]),
                Message::new(
                    Role::Assistant,
                    vec![
                        ContentBlock::Thinking {
                            text: "sealed".into(),
                            signature: Some("sig".into()),
                        },
                        ContentBlock::tool_use("c", "read", serde_json::json!({})),
                    ],
                ),
            ],
        );
        let wire = messages_with_reasoning(&request, true);
        let carried: Vec<&str> = wire
            .iter()
            .filter_map(|m| m.get("reasoning_content")?.as_str())
            .collect();
        // This turn's unsigned reasoning on its call; not the earlier turn's,
        // not the plain answer's, not a signed block.
        assert_eq!(carried, ["look first"], "{wire:#?}");

        // And none of it when not asked to.
        assert!(messages_to_wire(&request)
            .iter()
            .all(|m| m.get("reasoning_content").is_none()));
    }

    #[test]
    fn an_image_never_lands_between_two_results() {
        let output = taurus_provider::ToolOutput::image("image/png", "aGk=");
        let request = ChatRequest::new(
            "gpt",
            vec![
                taurus_provider::Message::new(
                    taurus_provider::Role::Assistant,
                    vec![
                        ContentBlock::tool_use("a", "shot", serde_json::json!({})),
                        ContentBlock::tool_use("b", "read", serde_json::json!({})),
                    ],
                ),
                taurus_provider::Message::new(
                    taurus_provider::Role::User,
                    vec![
                        ContentBlock::tool_result("a", output),
                        ContentBlock::tool_result("b", "text"),
                    ],
                ),
            ],
        );
        let wire = messages_to_wire(&request);
        let roles: Vec<&str> = wire.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, vec!["assistant", "tool", "tool", "user"]);
    }

    #[test]
    fn a_call_whose_input_never_parsed_goes_back_as_an_empty_object() {
        let request = ChatRequest::new(
            "gpt",
            vec![taurus_provider::Message::new(
                taurus_provider::Role::Assistant,
                vec![ContentBlock::tool_use("a", "x", serde_json::Value::Null)],
            )],
        );
        let wire = messages_to_wire(&request);
        assert_eq!(wire[0]["tool_calls"][0]["function"]["arguments"], "{}");
    }
    use taurus_provider::{Message, Role};

    #[test]
    fn tool_arguments_are_serialized_as_a_string() {
        let req = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::Assistant,
                vec![ContentBlock::tool_use(
                    "call_1",
                    "read_file",
                    serde_json::json!({"path": "a.txt"}),
                )],
            )],
        );
        let wire = messages_to_wire(&req);
        let args = wire[0]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .expect("arguments must be a string, not an object");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(args).unwrap(),
            serde_json::json!({"path": "a.txt"})
        );
    }

    #[test]
    fn tool_results_become_tool_role_messages_keyed_by_call_id() {
        let req = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::User,
                vec![ContentBlock::tool_result("call_1", "file body")],
            )],
        );
        let wire = messages_to_wire(&req);
        assert_eq!(wire[0]["role"], "tool");
        assert_eq!(wire[0]["tool_call_id"], "call_1");
        assert_eq!(wire[0]["content"], "file body");
    }

    #[test]
    fn system_leads_the_message_list() {
        let req = ChatRequest::new("m", vec![Message::user("hi")]).with_system("S");
        let wire = messages_to_wire(&req);
        assert_eq!(wire[0]["role"], "system");
        assert_eq!(wire[1]["role"], "user");
    }

    #[test]
    fn images_produce_a_multipart_content_array() {
        let req = ChatRequest::new(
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
        let wire = messages_to_wire(&req);
        let parts = wire[0]["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert!(parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
    }

    #[test]
    fn thinking_is_not_sent_back() {
        let req = ChatRequest::new(
            "m",
            vec![Message::new(
                Role::Assistant,
                vec![ContentBlock::thinking("internal")],
            )],
        );
        assert!(messages_to_wire(&req).is_empty());
    }
    #[test]
    fn text_beside_tool_results_follows_them() {
        // A `role: "tool"` message answers the assistant call before it and
        // nothing may come between the two. The plan rides the last message,
        // which is the one carrying a round of tool results, so leading with
        // the text would orphan every result behind it.
        let req = ChatRequest::new(
            "m",
            vec![
                Message::new(
                    Role::Assistant,
                    vec![ContentBlock::tool_use(
                        "call_1",
                        "read_file",
                        serde_json::json!({}),
                    )],
                ),
                Message::new(
                    Role::User,
                    vec![
                        ContentBlock::tool_result("call_1", "contents"),
                        ContentBlock::text("# Your current plan"),
                    ],
                ),
            ],
        );
        let wire = messages_to_wire(&req);
        let roles: Vec<&str> = wire.iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, vec!["assistant", "tool", "user"]);
        assert_eq!(wire[2]["content"], "# Your current plan");
    }

    #[test]
    fn a_tool_image_follows_its_result_as_its_own_user_message() {
        // `role: "tool"` carries a string here, so the picture cannot ride
        // inside it. It has to land immediately after, or the model has no way
        // to know which call it answers.
        let output = taurus_provider::ToolOutput::blocks(vec![
            taurus_provider::ToolResultBlock::text("the chart"),
            taurus_provider::ToolResultBlock::image("image/png", "aGk="),
        ])
        .expect("two blocks");
        let request = ChatRequest::new(
            "gpt",
            vec![
                Message::new(
                    Role::Assistant,
                    vec![ContentBlock::tool_use("t1", "draw", serde_json::json!({}))],
                ),
                Message::new(Role::User, vec![ContentBlock::tool_result("t1", output)]),
            ],
        );

        let wire = messages_to_wire(&request);
        let tool_index = wire
            .iter()
            .position(|m| m["role"] == "tool")
            .expect("a tool message");
        let follower = &wire[tool_index + 1];

        assert_eq!(follower["role"], "user");
        assert!(
            follower["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("draw"),
            "the note must name the call: {follower}"
        );
        assert_eq!(follower["content"][1]["type"], "image_url");
        assert!(wire[tool_index]["content"]
            .as_str()
            .unwrap()
            .contains("[image 1"));
    }
}
