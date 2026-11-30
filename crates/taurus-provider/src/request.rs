//! The request shape handed to every provider adapter.

use serde::{Deserialize, Serialize};

use crate::message::{ContentBlock, Message, Role};

/// A tool as advertised to the model. `input_schema` is a JSON Schema object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: String,
    /// Kept out of `messages` so adapters can place it wherever their wire
    /// format wants it, and so the prompted-tool fallback can append to it.
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    pub stop_sequences: Vec<String>,
    /// A JSON Schema the whole answer must satisfy, where the backend can
    /// enforce one.
    ///
    /// Constrained decoding, not a request in the prompt: a backend that
    /// supports this rejects any token that would make the output violate the
    /// schema, so malformed output stops being a thing that has to be
    /// recovered from. That is worth most on exactly the models that most
    /// often produce it.
    ///
    /// It constrains the *response*, so it belongs only to a request whose
    /// whole answer has a known shape. It cannot be used to constrain one tool
    /// call inside a turn that might equally have answered in prose — that
    /// needs the tool schemas, which are a different mechanism.
    ///
    /// Callers must not depend on it. Backends that cannot enforce a schema
    /// ignore this and answer as they would have, so whatever reads the answer
    /// parses defensively and has something to fall back to.
    pub response_schema: Option<serde_json::Value>,
    /// How many blocks at the end of the last message exist for this request
    /// only.
    ///
    /// The live plan, or an instruction appended to a copy of the history, is
    /// rebuilt for every request and is never in the next one. A backend that
    /// caches a prompt at a marked point has to mark the point *before* these:
    /// a cache entry that ends in text the next request does not carry is an
    /// entry nothing will ever read, written at a premium on every iteration.
    /// Backends that match prefixes on their own can ignore it, since a
    /// difference at the tail costs them only the tail.
    #[serde(default)]
    pub volatile_tail: usize,
    /// Names the conversation this request belongs to, for a backend that
    /// routes requests to a prompt cache by one. Every request of one
    /// conversation shares a prefix, so sending them to the same place is
    /// what turns that prefix into cache hits. `None` outside a conversation.
    #[serde(default)]
    pub cache_key: Option<String>,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            messages,
            ..Default::default()
        }
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    pub fn with_tools(mut self, tools: Vec<ToolDef>) -> Self {
        self.tools = tools;
        self
    }

    pub fn with_response_schema(mut self, schema: serde_json::Value) -> Self {
        self.response_schema = Some(schema);
        self
    }

    /// Where the turn in progress begins: just past the last message a person
    /// wrote, as opposed to one carrying tool results.
    ///
    /// For adapters that replay this turn's reasoning and nothing older. The
    /// [`Self::volatile_tail`] is left out of the last message, because the
    /// live plan rides there on every request of a planned turn: counted, it
    /// made every round's results look like a person's new message, so this
    /// turn's reasoning was never replayed, and the prompt changed shape at
    /// the first `update_plan`, a prefix-cache miss on backends that match
    /// one. A message that carries a tool result is mid-turn whatever else
    /// rides with it.
    pub fn turn_starts(&self) -> usize {
        let last = self.messages.len().saturating_sub(1);
        self.messages
            .iter()
            .enumerate()
            .rposition(|(at, m)| {
                if m.role != Role::User {
                    return false;
                }
                let blocks = if at == last {
                    &m.content[..m.content.len().saturating_sub(self.volatile_tail)]
                } else {
                    &m.content[..]
                };
                !blocks.is_empty()
                    && !blocks
                        .iter()
                        .any(|b| matches!(b, ContentBlock::ToolResult { .. }))
            })
            .map_or(0, |at| at + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn results() -> Message {
        Message {
            role: Role::User,
            content: vec![ContentBlock::tool_result("1", "ok")],
        }
    }

    #[test]
    fn the_plan_on_a_round_of_results_does_not_start_a_turn() {
        let mut last = results();
        last.content.push(ContentBlock::text("the plan"));
        let mut request = ChatRequest::new(
            "m",
            vec![Message::user("do it"), Message::assistant("calling"), last],
        );
        request.volatile_tail = 1;
        assert_eq!(request.turn_starts(), 1);
        // Without the tail it would still be mid-turn: it carries a result.
        request.volatile_tail = 0;
        assert_eq!(request.turn_starts(), 1);
    }

    #[test]
    fn a_persons_message_starts_a_turn() {
        let mut request = ChatRequest::new(
            "m",
            vec![
                Message::user("first"),
                Message::assistant("a"),
                Message::user("second"),
            ],
        );
        assert_eq!(request.turn_starts(), 3);
        // The plan appended to that same message doesn't change it.
        request.messages[2].content.push(ContentBlock::text("plan"));
        request.volatile_tail = 1;
        assert_eq!(request.turn_starts(), 3);
    }
}
