//! OpenAI's Responses API, used statelessly: `store: false`, the whole
//! conversation in `input`, and each response's output items appended to
//! it exactly as they came, encrypted reasoning included, so the next
//! request continues the reasoning and shares its prefix with this one.
//! OpenAI caches repeated prefixes by itself; `prompt_cache_key` keeps one
//! chat's requests together. Nothing is kept at OpenAI.
//!
//! A response that stops at `max_output_tokens` is reported as cut, with
//! only its whole items (`whole`): a call whose arguments did not finish
//! is never run. Any other incomplete response is an error.

#[cfg(feature = "http")]
use std::sync::Arc;
#[cfg(feature = "http")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(feature = "http")]
use futures::stream::{self, BoxStream, StreamExt};
#[cfg(feature = "http")]
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue};
use serde_json::{Value, json};

#[cfg(feature = "http")]
use super::Provider;
#[cfg(feature = "http")]
use super::http::{self, client};
use super::{ProviderError, ProviderEvent, ProviderRequest, Usage};
#[cfg(feature = "http")]
use crate::conversation::Wire;

#[cfg(feature = "http")]
const DEFAULT_API_BASE: &str = "https://api.openai.com/v1";

#[cfg(feature = "http")]
#[derive(Clone, Debug)]
pub struct OpenAiProvider {
    client: reqwest::Client,
    api_base: String,
    headers: HeaderMap,
    /// Sends `X-UXDuck-Continues` (the hosted model only).
    hosted: bool,
}

#[cfg(feature = "http")]
impl OpenAiProvider {
    /// With a developer's own key; `api_base` defaults to OpenAI's.
    #[must_use]
    pub fn new(api_key: &str, api_base: Option<&str>) -> Self {
        Self::build(api_key, api_base, &[], false)
    }

    /// Through UXDuck's hosted model, with the session and its headers.
    #[must_use]
    pub fn hosted(session: &str, api_base: &str, extra: &[(&'static str, &str)]) -> Self {
        Self::build(session, Some(api_base), extra, true)
    }

    fn build(
        key: &str,
        api_base: Option<&str>,
        extra: &[(&'static str, &str)],
        hosted: bool,
    ) -> Self {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {key}")) {
            headers.insert(AUTHORIZATION, value);
        }
        for (name, value) in extra {
            if let Ok(value) = HeaderValue::from_str(value) {
                headers.insert(HeaderName::from_static(name), value);
            }
        }
        Self {
            client: client(),
            api_base: api_base
                .unwrap_or(DEFAULT_API_BASE)
                .trim_end_matches('/')
                .to_owned(),
            headers,
            hosted,
        }
    }
}

/// The `POST /responses` body.
#[must_use]
pub fn body(request: &ProviderRequest) -> Value {
    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.parameters,
                "strict": false,
            })
        })
        .collect();
    let mut body = json!({
        "model": request.model,
        "instructions": request.instructions,
        "input": request.conversation,
        "tools": tools,
        "stream": true,
        "store": false,
        "include": ["reasoning.encrypted_content"],
        "max_output_tokens": request.max_output_tokens,
    });
    if let Some(key) = &request.cache_key {
        body["prompt_cache_key"] = json!(key);
    }
    if let Some(effort) = &request.effort {
        body["reasoning"] = json!({ "effort": effort });
    }
    body
}

/// Whether `model` reads top-level `instructions` after `input` and bills
/// them uncached on every request, as OpenAI's models from GPT-6.2 do
/// (<https://developers.openai.com/api/docs/guides/prompt-caching>, read
/// 2026-11-18). Mirrors `instructionsInInput` in the hosted model's
/// `models.ts`.
#[must_use]
pub fn instructions_in_input(model: &str) -> bool {
    let Some((version, _)) = model
        .strip_prefix("gpt-")
        .and_then(|rest| rest.split_once('-'))
    else {
        return false;
    };
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    match (major.parse::<u32>(), minor.parse::<u32>()) {
        (Ok(major), Ok(minor)) => major > 6 || (major == 6 && minor >= 2),
        _ => false,
    }
}

/// The body sent to OpenAI itself, with a developer's own key: from GPT-6.2
/// the instructions go first in `input`, as a developer message, where they
/// stay cached. The hosted model sets its own instructions (`models.ts`).
#[must_use]
pub fn direct_body(request: &ProviderRequest) -> Value {
    let mut body = body(request);
    if instructions_in_input(&request.model)
        && let Some(instructions) = body
            .as_object_mut()
            .and_then(|fields| fields.remove("instructions"))
        && instructions.as_str().is_some_and(|text| !text.is_empty())
        && let Some(input) = body["input"].as_array_mut()
    {
        input.insert(0, json!({ "role": "developer", "content": instructions }));
    }
    body
}

fn usage(value: &Value) -> Usage {
    let count = |pointer: &str| value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0);
    let cached = count("/input_tokens_details/cached_tokens");
    Usage {
        input_tokens: count("/input_tokens").saturating_sub(cached),
        output_tokens: count("/output_tokens"),
        cache_read_tokens: cached,
        cache_write_tokens: 0,
        thinking_dropped: 0,
    }
}

/// The whole part of a response's `output`: an item it was still writing
/// when it stopped is left out, but for a message, whose text so far is
/// kept. So is a call whose arguments are not a JSON object, and reasoning
/// with nothing after it, which the API takes only with what follows.
#[must_use]
pub fn whole(output: &[Value]) -> Vec<Value> {
    let finished = |item: &Value| item["status"] != "incomplete" && item["status"] != "in_progress";
    let mut items: Vec<Value> = output
        .iter()
        .filter(|item| match item["type"].as_str() {
            Some("message") => true,
            Some("function_call") => {
                finished(item)
                    && item["arguments"]
                        .as_str()
                        .and_then(|arguments| serde_json::from_str::<Value>(arguments).ok())
                        .is_some_and(|arguments| arguments.is_object())
            }
            _ => finished(item),
        })
        .cloned()
        .collect();
    while items.last().is_some_and(|item| item["type"] == "reasoning") {
        items.pop();
    }
    items
}

/// One streamed event, or `None` for the many this does not need.
///
/// # Errors
/// A failed or cut-off response, or an error event.
pub fn event(value: &Value) -> Result<Option<ProviderEvent>, ProviderError> {
    let message = |value: &Value| {
        value
            .pointer("/response/error/message")
            .or_else(|| value.pointer("/error/message"))
            .or_else(|| value.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("unknown error")
            .to_owned()
    };
    Ok(match value["type"].as_str().unwrap_or_default() {
        "response.output_text.delta" => value["delta"]
            .as_str()
            .map(|delta| ProviderEvent::TextDelta(delta.to_owned())),
        "response.output_item.done"
            if value.pointer("/item/type") == Some(&json!("function_call"))
                && value.pointer("/item/status") != Some(&json!("incomplete")) =>
        {
            let field = |name: &str| value["item"][name].as_str().unwrap_or_default().to_owned();
            Some(ProviderEvent::ToolCall {
                call_id: field("call_id"),
                name: field("name"),
                arguments: field("arguments"),
            })
        }
        kind @ ("response.completed" | "response.incomplete")
            if kind == "response.completed"
                || value.pointer("/response/incomplete_details/reason")
                    == Some(&json!("max_output_tokens")) =>
        {
            let response = &value["response"];
            let output = response["output"].as_array().map_or(&[][..], Vec::as_slice);
            let cut = kind == "response.incomplete";
            Some(ProviderEvent::Completed {
                response_id: response["id"].as_str().unwrap_or_default().to_owned(),
                output: if cut { whole(output) } else { output.to_vec() },
                usage: usage(&response["usage"]),
                usage_known: response["usage"]["input_tokens"].as_u64().is_some()
                    && response["usage"]["output_tokens"].as_u64().is_some(),
                cut,
            })
        }
        "response.incomplete" => {
            let why = value
                .pointer("/response/incomplete_details/reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            return Err(ProviderError::Refused(format!(
                "the answer was cut off ({why})"
            )));
        }
        "uxduck.turn" => value["turn"]
            .as_str()
            .map(|turn| ProviderEvent::Turn(turn.to_owned())),
        "response.failed" | "error" => {
            let code = value
                .pointer("/response/error/code")
                .or_else(|| value.pointer("/error/code"))
                .or_else(|| value.get("code"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let hosted = value.pointer("/error/type").and_then(Value::as_str) == Some("uxduck");
            return Err(if code == "uxduck-upstream" {
                ProviderError::Transport(message(value))
            } else if (hosted && code == "too-large")
                || (code == "uxduck-socket" && message(value) == "The AI request is too large.")
            {
                ProviderError::Account(super::TOO_LARGE.into())
            } else if hosted {
                ProviderError::hosted((!code.is_empty()).then_some(code), message(value))
            } else if matches!(
                code,
                "rate_limit_exceeded" | "server_error" | "server_is_overloaded"
            ) {
                ProviderError::Busy {
                    message: message(value),
                    retry_after: None,
                }
            } else {
                ProviderError::Refused(message(value))
            });
        }
        _ => None,
    })
}

#[cfg(feature = "http")]
impl Provider for OpenAiProvider {
    fn respond_once_private(
        &self,
        request: ProviderRequest,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        let mut provider = self.clone();
        if provider.hosted {
            provider.headers.insert(
                HeaderName::from_static("x-uxduck-share"),
                HeaderValue::from_static("none"),
            );
            provider.headers.insert(
                HeaderName::from_static(super::INPUT_FROM),
                HeaderValue::from_static("none"),
            );
        }
        provider.respond(request)
    }

    fn respond_with_input(
        &self,
        request: ProviderRequest,
        inputs: crate::input::Inputs,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        let mut provider = self.clone();
        if provider.hosted && !inputs.sharing() {
            provider.headers.insert(
                HeaderName::from_static("x-uxduck-share"),
                HeaderValue::from_static("none"),
            );
            provider.headers.insert(
                HeaderName::from_static(super::INPUT_FROM),
                HeaderValue::from_static("none"),
            );
            provider.headers.insert(
                HeaderName::from_static(super::KEEP),
                HeaderValue::from_static("no"),
            );
        }
        // Camera frames go over HTTP, which takes a larger request than a
        // socket message (`HOSTED_MAX_IMAGE_REQUEST_BYTES`).
        if !request.model.starts_with("gpt-6")
            || crate::conversation::has_images(&request.conversation)
        {
            return provider.respond(request);
        }
        let url = format!("{}/responses", self.api_base)
            .replacen("https://", "wss://", 1)
            .replacen("http://", "ws://", 1);
        super::openai_ws::respond(url, provider.headers, self.hosted, request, inputs)
    }
    fn wire(&self) -> Wire {
        Wire::OpenAi
    }

    fn max_request_bytes(&self) -> Option<usize> {
        self.hosted.then_some(super::HOSTED_MAX_REQUEST_BYTES)
    }

    fn keep_turn(
        &self,
        turn: String,
        commit: bool,
        rounds: usize,
    ) -> futures::future::BoxFuture<'static, ()> {
        if !self.hosted {
            return Box::pin(futures::future::ready(()));
        }
        http::keep_turn(
            &self.client,
            &self.api_base,
            self.headers.clone(),
            &turn,
            commit,
            rounds,
        )
    }

    fn max_image_request_bytes(&self) -> Option<usize> {
        self.hosted.then_some(super::HOSTED_MAX_IMAGE_REQUEST_BYTES)
    }

    fn respond(
        &self,
        request: ProviderRequest,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        let client = self.client.clone();
        let mut headers = self.headers.clone();
        if self.hosted
            && let Some(previous) = request
                .continues
                .as_deref()
                .and_then(|id| HeaderValue::from_str(id).ok())
        {
            headers.insert(HeaderName::from_static("x-uxduck-continues"), previous);
        }
        if self.hosted
            && let Some(turn) = request
                .turn
                .as_deref()
                .and_then(|turn| HeaderValue::from_str(turn).ok())
        {
            headers.insert(HeaderName::from_static(super::TURN), turn);
        }
        if self.hosted
            && !headers.contains_key(super::INPUT_FROM)
            && let Ok(value) = HeaderValue::from_str(&super::input_from(&request, true))
        {
            headers.insert(HeaderName::from_static(super::INPUT_FROM), value);
        }
        let url = format!("{}/responses", self.api_base);
        let body = if self.hosted {
            body(&request)
        } else {
            direct_body(&request)
        };
        stream::once(async move { http::post(&client, &url, headers, &body).await })
            .flat_map(|opened| match opened {
                Err(error) => stream::once(async move { Err(error) }).boxed(),
                Ok(response) => {
                    let done = Arc::new(AtomicBool::new(false));
                    let seen = done.clone();
                    http::events(response)
                        .filter_map(move |next| {
                            let result = match next {
                                Ok(value) => event(&value).transpose(),
                                Err(error) => Some(Err(error)),
                            };
                            if matches!(result, Some(Ok(ProviderEvent::Completed { .. }) | Err(_)))
                            {
                                seen.store(true, Ordering::SeqCst);
                            }
                            futures::future::ready(result)
                        })
                        .chain(http::cut_short(done))
                        .boxed()
                }
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tools;

    #[test]
    fn the_request_keeps_nothing_at_openai_and_replays_the_conversation() {
        let request = ProviderRequest {
            model: "gpt-6-sol".into(),
            instructions: "be brief".into(),
            conversation: vec![
                json!({ "role": "user", "content": "hi" }),
                json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "e" }),
                json!({ "type": "function_call", "call_id": "c1", "name": "vehicle_list", "arguments": "{}" }),
                json!({ "type": "function_call_output", "call_id": "c1", "output": "{}" }),
            ],
            tools: tools(),
            max_output_tokens: 16_000,
            effort: None,
            continues: Some("resp_1".into()),
            cache_key: Some("chat-1".into()),
            input_from: None,
            turn: None,
        };
        let body = body(&request);
        assert_eq!(body["store"], false);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(body.get("previous_response_id").is_none(), "stateless");
        assert_eq!(body["input"].as_array().unwrap().len(), 4);
        assert_eq!(body["prompt_cache_key"], "chat-1");
        assert_eq!(body["max_output_tokens"], 16_000);
        assert_eq!(body["tools"][0]["name"], "vehicle_list");
        assert!(body.get("reasoning").is_none(), "the model's own effort");
        let chosen = super::body(&ProviderRequest {
            effort: Some("xhigh".into()),
            ..request
        });
        assert_eq!(chosen["reasoning"], json!({ "effort": "xhigh" }));
    }

    #[test]
    fn from_gpt_6_2_the_instructions_go_first_in_the_input_where_they_stay_cached() {
        let request = |model: &str| ProviderRequest {
            model: model.into(),
            instructions: "be brief".into(),
            conversation: vec![json!({ "role": "user", "content": "hi" })],
            tools: Vec::new(),
            max_output_tokens: 128_000,
            effort: None,
            continues: None,
            cache_key: None,
            input_from: None,
            turn: None,
        };
        for model in ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6.2-astra"] {
            let direct = direct_body(&request(model));
            assert!(direct.get("instructions").is_none(), "{model}");
            assert_eq!(
                direct["input"],
                json!([
                    { "role": "developer", "content": "be brief" },
                    { "role": "user", "content": "hi" },
                ]),
                "{model}"
            );
            // The hosted model replaces the instructions with its own.
            assert_eq!(body(&request(model))["instructions"], "be brief");
        }
        for model in ["gpt-6.1-sol", "gpt-6-sol", "gpt-6-luna", "gpt-6-astra"] {
            assert_eq!(
                direct_body(&request(model)),
                body(&request(model)),
                "{model}"
            );
        }
        assert!(instructions_in_input("gpt-6.10-sol") && instructions_in_input("gpt-7-sol"));
        assert!(!instructions_in_input("gpt-5.6-sol") && !instructions_in_input("claude-opus-5-5"));
    }

    #[test]
    fn stream_events_become_provider_events_with_cached_tokens() {
        assert_eq!(
            event(&json!({ "type": "response.output_text.delta", "delta": "Hi" })),
            Ok(Some(ProviderEvent::TextDelta("Hi".into())))
        );
        let call = json!({ "type": "response.output_item.done", "item": {
            "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "vehicle_list", "arguments": "{}" } });
        assert_eq!(
            event(&call),
            Ok(Some(ProviderEvent::ToolCall {
                call_id: "call_1".into(),
                name: "vehicle_list".into(),
                arguments: "{}".into()
            }))
        );
        let done = json!({ "type": "response.completed", "response": {
            "id": "resp_9",
            "output": [{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Hi" }] }],
            "usage": { "input_tokens": 5000, "input_tokens_details": { "cached_tokens": 4096 }, "output_tokens": 20 }
        } });
        let Ok(Some(ProviderEvent::Completed {
            response_id,
            output,
            usage,
            ..
        })) = event(&done)
        else {
            panic!("completed");
        };
        assert_eq!(response_id, "resp_9");
        assert_eq!(output.len(), 1);
        assert_eq!(usage.input_tokens, 904);
        assert_eq!(usage.cache_read_tokens, 4096);
        assert_eq!(usage.output_tokens, 20);
        assert_eq!(event(&json!({ "type": "response.created" })), Ok(None));
        let failed = json!({ "type": "response.failed", "response": { "error": { "code": "server_error", "message": "oops" } } });
        assert!(event(&failed).unwrap_err().retryable());
        let refused = json!({ "type": "response.failed", "response": { "error": { "code": "invalid_prompt", "message": "no" } } });
        assert_eq!(event(&refused), Err(ProviderError::Refused("no".into())));
    }

    #[test]
    fn a_response_cut_at_its_output_limit_keeps_only_its_whole_items() {
        let cut_call = json!({ "type": "function_call", "call_id": "cut", "name": "param_set",
            "arguments": "{\"name\":\"ATC_", "status": "incomplete" });
        assert_eq!(
            event(&json!({ "type": "response.output_item.done", "item": cut_call })),
            Ok(None),
            "a call still being written is never run"
        );
        let message = json!({ "type": "message", "role": "assistant", "status": "incomplete",
            "content": [{ "type": "output_text", "text": "Reading the gains" }] });
        let whole_call = json!({ "type": "function_call", "call_id": "whole", "name": "vehicle_list",
            "arguments": "{}", "status": "completed" });
        let reasoning = json!({ "type": "reasoning", "id": "rs_1", "encrypted_content": "e" });
        let incomplete = |output: Value, reason: &str| {
            event(&json!({ "type": "response.incomplete", "response": {
                "id": "resp_cut", "output": output, "incomplete_details": { "reason": reason },
                "usage": { "input_tokens": 10, "output_tokens": 128_000 } } }))
        };
        let Ok(Some(ProviderEvent::Completed { output, cut, .. })) = incomplete(
            json!([reasoning, message, whole_call, reasoning, cut_call]),
            "max_output_tokens",
        ) else {
            panic!("a cut response completes");
        };
        assert!(cut);
        assert_eq!(
            output,
            [reasoning, message, whole_call],
            "reasoning with nothing after it is left out"
        );
        assert!(matches!(
            incomplete(json!([]), "content_filter"),
            Err(ProviderError::Refused(_))
        ));
    }

    #[test]
    fn the_hosted_sockets_size_refusal_says_what_to_do() {
        let refused = json!({
            "type": "error",
            "error": { "message": "The AI request is too large.", "code": "uxduck-socket" }
        });
        assert_eq!(
            event(&refused),
            Err(ProviderError::Account(super::super::TOO_LARGE.into()))
        );
        let other = json!({
            "type": "error",
            "error": { "message": "Too many pending AI messages.", "code": "uxduck-socket" }
        });
        assert_eq!(
            event(&other),
            Err(ProviderError::Refused(
                "Too many pending AI messages.".into()
            ))
        );
    }

    #[test]
    fn the_hosted_budgets_refusal_over_the_socket_is_uxducks_own() {
        let message = "This request needs a $0.51 safety reservation. $0.49 remains in your $1.00 daily hosted AI budget.";
        let refused = json!({
            "type": "error",
            "error": { "message": message, "type": "uxduck", "code": "daily-cap" }
        });
        let error = event(&refused).unwrap_err();
        assert_eq!(
            error,
            ProviderError::Hosted {
                code: "daily-cap".into(),
                message: message.into()
            }
        );
        assert_eq!(error.to_string(), message);
        let provider = json!({
            "type": "error",
            "error": { "message": "Project does not have access to model", "type": "invalid_request_error", "code": "model_not_found" }
        });
        assert_eq!(
            event(&provider),
            Err(ProviderError::Refused(
                "Project does not have access to model".into()
            ))
        );
    }
}
