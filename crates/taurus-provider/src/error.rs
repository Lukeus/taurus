use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("cannot reach {provider} at {base_url}: {source}")]
    Unreachable {
        provider: String,
        base_url: String,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },

    /// The connection opened, and then nothing arrived for `after`.
    ///
    /// Apart from [`Self::Unreachable`] because the advice is different: the
    /// backend was there, so the address and the network are not what to
    /// check.
    #[error(
        "{provider} sent nothing for {} and the request was given up. The backend \
         accepted it, so it is overloaded or stuck rather than unreachable.",
        span(*.after)
    )]
    Stalled { provider: String, after: Duration },

    #[error("{provider} returned {status}: {body}{}", wait_note(.retry_after))]
    Api {
        provider: String,
        status: u16,
        body: String,
        /// How long the backend asked to be left alone, when it said.
        ///
        /// From a `Retry-After` header, or the `RetryInfo` Gemini puts in the
        /// body. The agent loop waits for this or its own backoff, whichever
        /// is longer.
        retry_after: Option<Duration>,
    },

    /// The backend failed part-way through an answer it had already begun,
    /// and said so inside the stream rather than with a status code.
    ///
    /// Its own kind rather than an API error with a made-up status: a status
    /// of 200 would file a server-side failure as a client error, and one
    /// that is never retried.
    #[error("{provider} failed part-way through its answer: {message}")]
    Stream { provider: String, message: String },

    #[error("model '{model}' is not available on {provider}")]
    ModelNotFound { provider: String, model: String },

    #[error("could not decode {provider} stream: {source}")]
    Decode {
        provider: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("{0}")]
    Protocol(String),

    #[error("request was canceled")]
    Canceled,

    /// The backend refused the key, in its own words.
    ///
    /// Only a 401. A 403 is a key that works and may not do this — no access
    /// to a model, a region the account cannot use — and reads as an API error
    /// with its reason, because telling somebody to fix a key that is fine
    /// sends them to the wrong place.
    #[error("{provider} did not accept the API key: {detail}")]
    MissingCredentials { provider: String, detail: String },
}

impl ProviderError {
    /// A stream that closed cleanly without saying how the answer ended. A
    /// proxy whose upstream died looks like this, and what arrived may be half
    /// an answer or half a tool call: retried, not kept.
    pub fn cut_off(provider: &str) -> Self {
        Self::Stream {
            provider: provider.to_string(),
            message: "the stream closed before the response finished".into(),
        }
    }

    /// A stable, low-cardinality name for this kind of failure.
    ///
    /// For `error.type` on a span, where the value is meant to be something a
    /// dashboard can group by. The message goes on the log event beside it,
    /// where a unique string — a URL, a body, a model name — costs nothing;
    /// here it would make every failure its own bucket and the grouping
    /// useless.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unreachable { .. } => "unreachable",
            Self::Stalled { .. } => "stalled",
            Self::Stream { .. } => "stream",
            // The status and not the body. `api_429` and `api_500` are the two
            // somebody actually charts, and they are worth telling apart.
            Self::Api { status, .. } if *status == 429 => "api_429",
            Self::Api { status, .. } if *status >= 500 => "api_5xx",
            Self::Api { .. } => "api_4xx",
            Self::ModelNotFound { .. } => "model_not_found",
            Self::Decode { .. } => "decode",
            Self::Protocol(_) => "protocol",
            Self::Canceled => "canceled",
            Self::MissingCredentials { .. } => "missing_credentials",
        }
    }

    /// Whether retrying the identical request could plausibly succeed. Used by
    /// the agent loop to decide between a retry and surfacing the failure.
    pub fn is_transient(&self) -> bool {
        match self {
            // A stall is a request that got lost, and nothing about it says
            // the next one will be. The loop still retries only when nothing
            // reached the screen, so a stream that went quiet half-way through
            // an answer surfaces rather than starting over.
            Self::Unreachable { .. } | Self::Stalled { .. } | Self::Stream { .. } => true,
            // Not 501 or 505: a server that doesn't implement the route, or
            // the protocol, says the same on every try. And not a 429 that
            // is a spent account rather than a busy one (OpenAI's
            // `insufficient_quota` comes with no Retry-After), which only
            // cost the user every backoff before the same refusal.
            //
            // A 429 that says how long to wait is a busy one whatever its
            // wording: Gemini's per-minute limit reads "You exceeded your
            // current quota, please check your plan and billing details" and
            // then "Please retry in 31.5s".
            Self::Api {
                status,
                body,
                retry_after,
                ..
            } => match status {
                429 => retry_after.is_some() || !out_of_quota(body),
                501 | 505 => false,
                s => *s >= 500,
            },
            _ => false,
        }
    }

    /// Whether the backend refused the request for being longer than its
    /// window.
    ///
    /// Read from the words, because no two backends agree on a code for it:
    /// Anthropic's "prompt is too long", OpenAI's `context_length_exceeded` and
    /// "maximum context length", Gemini's "exceeds the maximum number of tokens
    /// allowed", llama.cpp's "exceeds the available context size". Only on a
    /// refusal of the request itself (400, 413), where a phrase like these
    /// can't be about anything else. Not transient: the same request fails the
    /// same way, and what helps is a shorter one.
    pub fn is_context_overflow(&self) -> bool {
        const SAID: &[&str] = &[
            "prompt is too long",
            "context_length_exceeded",
            "maximum context length",
            "context length",
            "context window",
            "context size",
            "maximum number of tokens allowed",
            "input is too long",
            "too many input tokens",
        ];
        match self {
            Self::Api {
                status: 400 | 413,
                body,
                ..
            } => {
                let body = body.to_lowercase();
                SAID.iter().any(|said| body.contains(said))
            }
            _ => false,
        }
    }

    /// How many tokens an overflowing request came to, when the refusal says.
    ///
    /// The largest count in the message, since each backend states the
    /// request's size beside the limit it went over and the size is the larger
    /// one: "215000 tokens > 200000 maximum", "maximum context length is 128000
    /// tokens. However, your messages resulted in 130000". OpenAI's figure can
    /// include the reply it was asked to leave room for, which overstates the
    /// prompt, and an overstatement only makes the next request smaller.
    pub fn overflowing_tokens(&self) -> Option<u32> {
        if !self.is_context_overflow() {
            return None;
        }
        let Self::Api { body, .. } = self else {
            return None;
        };
        body.split(|c: char| !(c.is_ascii_digit() || c == ','))
            .filter_map(|run| run.replace(',', "").parse::<u32>().ok())
            // Not a year, a status, or an id's stray digits.
            .filter(|n| (1_000..=100_000_000).contains(n))
            .max()
    }

    /// Whether Anthropic refused a replayed thinking block because the history
    /// before it changed since the block was written.
    ///
    /// Anthropic's newer models check each signed thinking block against the
    /// system prompt, the tools, and every message that came before it. When
    /// any of those differs from when the block was produced, the request is a
    /// 400 saying the block "is bound to a different conversation". Fable 5.2
    /// enforces that for every account, and Opus 5.5, Sonnet 5.5 and Haiku 5.5
    /// may. The same body fails again on every retry, so the fix is a shorter
    /// history: the same history without the signed blocks, which the API
    /// accepts. Read from the words because the API gives it no code of its
    /// own. A tampered signature reads "Invalid `signature`" with no mention of
    /// a different conversation, and is not this.
    pub fn is_thinking_unbound(&self) -> bool {
        matches!(
            self,
            Self::Api { status: 400, body, .. }
                if body.contains("bound to a different conversation")
        )
    }

    /// How long the backend asked to be left alone before the next attempt.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Api { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, ProviderError>;

/// Whether a 429 is about the account's money rather than its pace.
fn out_of_quota(body: &str) -> bool {
    let body = body.to_lowercase();
    [
        "insufficient_quota",
        "exceeded your current quota",
        "billing",
    ]
    .iter()
    .any(|said| body.contains(said))
}

/// A response body, as the sentence of it a person needs.
///
/// Every backend here wraps its reason in JSON — `{"error": {"message": …}}`
/// for OpenAI, Anthropic, and Gemini, `{"error": "…"}` for Ollama — and the
/// wrapper is noise in an error message. Anything else is passed through
/// trimmed and cut short, because the other common body is a proxy's HTML
/// error page, and nobody reads all of one.
pub fn brief(body: &str) -> String {
    const MOST: usize = 300;
    let body = body.trim();
    let said = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            let error = &value["error"];
            error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .or_else(|| value["message"].as_str())
                .map(str::to_string)
        });
    let text = said.unwrap_or_else(|| body.to_string());
    if text.trim().is_empty() {
        return "no reason given".into();
    }
    if text.chars().count() <= MOST {
        return text;
    }
    let cut: String = text.chars().take(MOST).collect();
    format!("{cut}…")
}

/// A duration as a person says it: "45 seconds", "3 minutes".
fn span(duration: Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 1.0 {
        return format!("{} ms", duration.as_millis());
    }
    let seconds = seconds.round() as u64;
    match seconds {
        1 => "1 second".into(),
        s if s < 120 => format!("{s} seconds"),
        s => format!("{} minutes", s.div_ceil(60)),
    }
}

/// The part of an API error that says how long the backend asked to wait.
fn wait_note(retry_after: &Option<Duration>) -> String {
    match retry_after {
        Some(wait) => format!(" (it asks to wait {} before trying again)", span(*wait)),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_api_error_says_how_long_the_backend_asked_to_wait() {
        let error = ProviderError::Api {
            provider: "anthropic".into(),
            status: 429,
            body: "rate_limit_error: slow down".into(),
            retry_after: Some(Duration::from_secs(20)),
        };
        assert_eq!(
            error.to_string(),
            "anthropic returned 429: rate_limit_error: slow down \
             (it asks to wait 20 seconds before trying again)"
        );
        assert_eq!(error.retry_after(), Some(Duration::from_secs(20)));
    }

    #[test]
    fn a_stall_names_how_long_it_waited() {
        let error = ProviderError::Stalled {
            provider: "openai".into(),
            after: Duration::from_secs(600),
        };
        assert!(
            error
                .to_string()
                .starts_with("openai sent nothing for 10 minutes"),
            "{error}"
        );
        assert_eq!(error.kind(), "stalled");
    }

    #[test]
    fn a_failure_inside_a_stream_is_a_server_failure_worth_retrying() {
        let error = ProviderError::Stream {
            provider: "ollama".into(),
            message: "model runner has unexpectedly stopped".into(),
        };
        assert!(error.is_transient());
        assert_eq!(error.kind(), "stream");
        assert!(error.to_string().contains("part-way"), "{error}");
    }

    #[test]
    fn only_a_failure_that_could_pass_next_time_is_retried() {
        let api = |status: u16, body: &str| ProviderError::Api {
            provider: "p".into(),
            status,
            body: body.into(),
            retry_after: None,
        };
        for retried in [
            api(429, "rate limit"),
            api(500, ""),
            api(502, ""),
            api(503, ""),
            api(529, "overloaded"),
        ] {
            assert!(retried.is_transient(), "{retried}");
        }
        for not in [
            api(501, "not implemented"),
            api(505, ""),
            api(
                429,
                "You exceeded your current quota, please check your plan and billing",
            ),
            api(429, r#"{"error":{"code":"insufficient_quota"}}"#),
        ] {
            assert!(!not.is_transient(), "{not}");
        }

        // Gemini's per-minute limit, in the same words as a spent account but
        // with a wait attached: that one is worth waiting out.
        let paced = ProviderError::Api {
            provider: "gemini".into(),
            status: 429,
            body: "You exceeded your current quota, please check your plan and billing \
                   details. Please retry in 31.5s."
                .into(),
            retry_after: Some(std::time::Duration::from_millis(31_500)),
        };
        assert!(paced.is_transient(), "{paced}");
    }

    #[test]
    fn a_request_too_long_for_the_window_is_told_apart() {
        let api = |status: u16, body: &str| ProviderError::Api {
            provider: "p".into(),
            status,
            body: body.into(),
            retry_after: None,
        };
        for (body, tokens) in [
            (
                "prompt is too long: 215000 tokens > 200000 maximum",
                Some(215_000),
            ),
            (
                "This model's maximum context length is 128000 tokens. However, your messages \
                 resulted in 130,512 tokens.",
                Some(130_512),
            ),
            (
                "The input token count (1100000) exceeds the maximum number of tokens allowed \
                 (1048576).",
                Some(1_100_000),
            ),
            (
                "the request exceeds the available context size, try increasing it",
                None,
            ),
        ] {
            let error = api(400, body);
            assert!(error.is_context_overflow(), "{body}");
            assert!(!error.is_transient(), "{body}");
            assert_eq!(error.overflowing_tokens(), tokens, "{body}");
        }
        for error in [
            api(429, "too many input tokens per minute"),
            api(400, "messages.1.content: tool_use ids must be unique"),
            api(500, "prompt is too long"),
        ] {
            assert!(!error.is_context_overflow(), "{error}");
        }
    }

    #[test]
    fn a_thinking_block_from_an_edited_history_is_told_apart() {
        let api = |status, body: &str| ProviderError::Api {
            provider: "anthropic".into(),
            status,
            body: body.into(),
            retry_after: None,
        };
        let unbound = api(
            400,
            r#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.5.content.0: Invalid `signature` in `thinking` block. The block is bound to a different conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\"."}}"#,
        );
        assert!(unbound.is_thinking_unbound());
        assert!(!unbound.is_transient());
        assert!(!unbound.is_context_overflow());

        for error in [
            // A tampered signature: no retry without the block would be honest.
            api(
                400,
                "messages.5.content.0: Invalid `signature` in `thinking` block",
            ),
            api(500, "bound to a different conversation"),
        ] {
            assert!(!error.is_thinking_unbound(), "{error}");
        }
    }

    #[test]
    fn brief_reads_the_reason_out_of_each_backends_error_body() {
        assert_eq!(
            brief(
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#
            ),
            "invalid x-api-key"
        );
        assert_eq!(
            brief(
                r#"{"error":{"code":401,"message":"API key not valid.","status":"UNAUTHENTICATED"}}"#
            ),
            "API key not valid."
        );
        assert_eq!(brief(r#"{"error":"unauthorized"}"#), "unauthorized");
        assert_eq!(brief("  Bad gateway \n"), "Bad gateway");
        assert_eq!(brief(""), "no reason given");
        assert!(brief(&"x".repeat(1_000)).chars().count() <= 301);
    }
}
