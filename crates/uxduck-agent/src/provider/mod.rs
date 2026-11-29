//! Model providers behind one trait (ADR-0009): the OpenAI Responses and
//! Anthropic Messages APIs, both used statelessly (see `conversation`); the
//! hosted model in front of either; a scripted one for tests; and a wrapper
//! that retries, times out and falls back.

pub mod anthropic;
pub mod fake;
#[cfg(feature = "http")]
pub mod hosted;
#[cfg(feature = "http")]
mod http;
pub mod openai;
#[cfg(feature = "http")]
mod openai_ws;
pub mod resilient;
pub mod socket;

use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use futures::stream::BoxStream;
use serde_json::Value;

use crate::conversation::Wire;
use crate::tools::Tool;

/// The largest request the hosted model takes, in bytes: the API's
/// `MAX_BODY` for HTTP and `MAX_INPUT` for its socket, which a test of
/// UXDuck's API checks.
pub const HOSTED_MAX_REQUEST_BYTES: usize = 256 * 1024;

/// The largest hosted request that carries camera frames (FB-244), in
/// bytes: the API's `MAX_IMAGE_BODY`, set by the memory of the Worker that
/// reads, checks and sends it. Such a request goes over HTTP, not the
/// socket, whose messages stay at the limit above.
pub const HOSTED_MAX_IMAGE_REQUEST_BYTES: usize = 8 * 1024 * 1024;

/// Said when a request would pass that limit even with every earlier tool
/// result left out, and when the hosted model refuses one for its size.
pub const TOO_LARGE: &str =
    "This chat is too long to send to the AI model. Start a new chat to carry on.";

/// Waits, with the host's timer; the loop and providers have none.
pub type Sleep = Arc<dyn Fn(Duration) -> BoxFuture<'static, ()> + Send + Sync>;

/// Says where a hosted request's own input starts (`ProviderRequest::input_from`),
/// or `none` when none of it may be kept (FB-289).
pub const INPUT_FROM: &str = "x-uxduck-input-from";
/// Names the turn a hosted request belongs to (`ProviderRequest::turn`): the agent's
/// own key on the turn's first request, then the ID the hosted model issued for it
/// (`ProviderEvent::Turn`). Its rounds are staged until the agent commits it (FB-289).
pub const TURN: &str = "x-uxduck-turn";
/// `no` once nothing of the request's turn may be kept, as after the agent
/// read an attachment. The hosted model holds it even when it refuses the
/// request (FB-289).
pub const KEEP: &str = "x-uxduck-keep";

/// The `INPUT_FROM` value for a request: `none` once its turn may keep
/// nothing, else where its own input starts, or `none`.
#[must_use]
pub fn input_from(request: &ProviderRequest, sharing: bool) -> String {
    match request.input_from {
        _ if !sharing => "none".into(),
        Some(at) => at.to_string(),
        None => "none".into(),
    }
}

/// One request: the whole conversation, as the provider's own items.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRequest {
    pub model: String,
    /// The same for every request, so it caches.
    pub instructions: String,
    pub conversation: Vec<Value>,
    pub tools: Vec<Tool>,
    pub max_output_tokens: u32,
    /// The reasoning effort: OpenAI's `reasoning.effort`, Anthropic's
    /// `output_config.effort`. Changing it within a chat costs a cache miss.
    pub effort: Option<String>,
    /// The response this one continues: a tool round, or a summary. The
    /// hosted model counts it as part of the same chat.
    pub continues: Option<String>,
    /// Groups requests that share a prefix, for OpenAI's cache.
    pub cache_key: Option<String>,
    /// Where this request's own input starts in `conversation`: the
    /// message, or the tool results and updates since the last answer. The
    /// hosted model keeps only that much of a shared chat (FB-289), never an
    /// earlier message that went unanswered. None keeps nothing, as for a
    /// chat's summary or title, which carry the chat so far.
    pub input_from: Option<usize>,
    /// The turn this request belongs to (`TURN`): the agent's key on the
    /// turn's first request, then the ID the hosted model issued. None for a
    /// request kept apart from any turn, such as a chat's summary or title.
    pub turn: Option<String>,
}

/// Tokens one response used. `input_tokens` is the part read at full price;
/// the whole prompt is that plus what was read from and written to the
/// cache.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Earlier reasoning the provider set aside because the history did not
    /// match what produced it; more than zero is a bug to look into.
    pub thinking_dropped: u32,
}

impl Usage {
    pub fn add(&mut self, other: &Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.thinking_dropped += other.thinking_dropped;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProviderEvent {
    /// A provider response exists; retrying it could lose live steering.
    Started,
    /// Native steering was committed by the successor response.
    InputApplied(crate::input::Input),
    TextDelta(String),
    ToolCall {
        call_id: String,
        name: String,
        arguments: String,
    },
    /// The response is complete: its id, the items to append to the
    /// conversation exactly as they came, and what it used.
    Completed {
        response_id: String,
        output: Vec<Value>,
        usage: Usage,
        usage_known: bool,
        /// It stopped at its output limit. `output` then holds only its
        /// whole part: a tool call or reasoning it was still writing is
        /// left out, and never reported as a `ToolCall`.
        cut: bool,
    },
    /// The request was sent again after a busy answer or a dropped
    /// connection.
    Retried,
    /// The model stayed busy, so another answers from here.
    FellBack {
        model: String,
    },
    /// The hosted model's ID for the request's turn, issued when the turn's first request was
    /// admitted. Each later round and the commit present it (FB-289).
    Turn(String),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("no API key is set for this model")]
    NoKey,
    #[error("the provider refused the request: {0}")]
    Refused(String),
    /// The hosted model's own answer, such as a trial used up (S29).
    #[error("{0}")]
    Account(String),
    /// A hosted refusal with the service's code, such as
    /// `starter-allowance`, which the chat acts on (FB-289).
    #[error("{message}")]
    Hosted { code: String, message: String },
    /// Overloaded or rate-limited: worth sending again, after `retry_after`
    /// when the provider says.
    #[error("the model is busy: {message}")]
    Busy {
        message: String,
        retry_after: Option<Duration>,
    },
    /// The connection failed or stalled: worth sending again.
    #[error("the provider could not be reached: {0}")]
    Transport(String),
    /// Something is in the way, such as a network's sign-in page: sending
    /// again will not help.
    #[error("{0}")]
    Network(String),
}

impl ProviderError {
    /// Whether sending the same request again may work.
    #[must_use]
    pub const fn retryable(&self) -> bool {
        matches!(self, Self::Busy { .. } | Self::Transport(_))
    }

    /// The hosted service's code for its refusal, such as
    /// `starter-allowance`.
    #[must_use]
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Hosted { code, .. } => Some(code),
            _ => None,
        }
    }

    /// UXDuck's own refusal: with its code when the service sent one.
    #[must_use]
    pub fn hosted(code: Option<&str>, message: String) -> Self {
        match code {
            Some(code) => Self::Hosted {
                code: code.to_owned(),
                message,
            },
            None => Self::Account(message),
        }
    }
}

pub trait Provider: Send + Sync {
    /// The items this provider's conversations are made of.
    fn wire(&self) -> Wire;

    fn respond_once_private(
        &self,
        request: ProviderRequest,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        self.respond(request)
    }

    /// Optional full-duplex input; ordinary providers leave it for the shared loop.
    fn respond_with_input(
        &self,
        request: ProviderRequest,
        _inputs: crate::input::Inputs,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        self.respond(request)
    }

    /// The largest request body this provider takes, when it has a limit
    /// short of the model's own window.
    fn max_request_bytes(&self) -> Option<usize> {
        None
    }

    /// The largest request body this provider takes when it carries
    /// images, when that is larger than `max_request_bytes`.
    fn max_image_request_bytes(&self) -> Option<usize> {
        self.max_request_bytes()
    }

    /// How long after a request with `model` this provider likely still
    /// caches its conversation, so replaying it pays
    /// (`conversation::cache_warm`).
    fn cached_for_ms(&self, model: &str) -> u64 {
        crate::conversation::cached_for_ms(model)
    }

    /// Starts a response and streams its events.
    fn respond(
        &self,
        request: ProviderRequest,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>>;

    /// Commits a finished turn by the ID the hosted model issued, with how many
    /// of its rounds finished, so the hosted model may keep the rounds it
    /// staged, or says none of it may be kept (FB-289). Only the hosted model
    /// keeps anything, so other providers do nothing. A failure keeps nothing.
    fn keep_turn(&self, _turn: String, _commit: bool, _rounds: usize) -> BoxFuture<'static, ()> {
        Box::pin(futures::future::ready(()))
    }
}

#[cfg(test)]
mod input_from_tests {
    use super::*;

    #[test]
    fn a_request_says_what_of_it_may_be_kept() {
        let request = |input_from| ProviderRequest {
            model: "gpt-6-sol".into(),
            instructions: String::new(),
            conversation: Vec::new(),
            tools: Vec::new(),
            max_output_tokens: 100,
            effort: None,
            continues: None,
            cache_key: None,
            input_from,
            turn: None,
        };
        assert_eq!(input_from(&request(Some(3)), true), "3");
        assert_eq!(
            input_from(&request(None), true),
            "none",
            "a summary or a title"
        );
        assert_eq!(
            input_from(&request(Some(3)), false),
            "none",
            "once the turn read an attachment"
        );
    }
}
