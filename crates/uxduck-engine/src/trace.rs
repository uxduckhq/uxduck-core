//! The inspector tap: builds a `TraceFrame` for every frame in and out, with
//! sensitive values redacted before they leave the engine (ADR-0001).

use serde_json::{Map, Value};
use uxduck_contracts::dto::trace::{FrameKind, RequestId};

/// Object keys whose string values are never shown by the tap.
const SENSITIVE_KEYS: [&str; 15] = [
    "token",
    // A command an agent asks to run or ran on a vehicle's computer
    // (ADR-0065 T14), in an approval and in a run's record.
    "shellCommand",
    "shellCommandShown",
    // What opens a terminal's socket (ADR-0065 T4).
    "ticket",
    "followUpKey",
    // What adds to a person's own report, as `account/feedback` lists it.
    "addKey",
    "bootstrap",
    "session",
    "password",
    "secret",
    "apiKey",
    "authorization",
    "cookie",
    "code",
    "privateKey",
];

pub const REDACTED: &str = "[redacted]";

pub(crate) fn private_method(method: Option<&str>) -> bool {
    // A command an agent runs and what it printed, and the list of what
    // agents ran (ADR-0065 T14), beside where a person searched.
    matches!(
        method,
        Some(
            "place/search"
                | "place/locate"
                | "place/area"
                | "place/areas"
                | "place/areaAnswer"
                | "place/areasChanged"
                | "computer/run"
                | "computer/runs"
                | "share/list"
                | "share/create"
                | "share/access"
                | "share/track"
                | "share/readTrack"
                | "share/open"
                | "share/check"
                | "share/revoke"
        )
    )
}

pub(crate) fn hide_place_reply(payload: &mut Value) {
    if let Some(result) = payload.get_mut("result") {
        *result = Value::String(REDACTED.into());
    }
    if let Some(message) = payload.get_mut("error").and_then(|e| e.get_mut("message")) {
        *message = Value::String(REDACTED.into());
    }
}

/// Longest raw text kept from a frame that is not JSON.
const MAX_INVALID_CHARS: usize = 256;

/// Replaces the string values of sensitive keys, at any depth. Numbers are
/// kept, so a JSON-RPC error `code` stays visible.
#[must_use]
pub fn redact(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| {
                    let sensitive = SENSITIVE_KEYS.iter().any(|k| k.eq_ignore_ascii_case(key));
                    let value = if sensitive && value.is_string() {
                        Value::String(REDACTED.into())
                    } else {
                        redact(value)
                    };
                    (key.clone(), value)
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact).collect()),
        Value::String(text)
            if text.contains("/flight-shares/")
                || text.contains("\\flight-shares\\")
                || text.contains("sharedFlight=") =>
        {
            Value::String(REDACTED.into())
        }
        Value::String(text)
            if text
                .trim()
                .get(..7)
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("rtsp://"))
                || uxduck_core::domain::video::is_whep(text) =>
        {
            Value::String(uxduck_core::domain::video::redact(text.trim()))
        }
        other => other.clone(),
    }
}

/// What the tap reads from a frame before it is dispatched.
#[derive(Debug)]
pub struct Parsed {
    pub kind: FrameKind,
    pub method: Option<String>,
    pub id: Option<RequestId>,
    pub payload: Value,
}

#[must_use]
pub fn parse(text: &str) -> Parsed {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return Parsed {
            kind: FrameKind::Invalid,
            method: None,
            id: None,
            payload: Value::String(text.chars().take(MAX_INVALID_CHARS).collect()),
        };
    };
    classify(&value)
}

#[must_use]
pub fn classify(value: &Value) -> Parsed {
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let id = value
        .get("id")
        .and_then(|id| serde_json::from_value::<RequestId>(id.clone()).ok());
    let kind = if !value.is_object() {
        FrameKind::Invalid
    } else if method.is_some() {
        if value.get("id").is_some() {
            FrameKind::Request
        } else {
            FrameKind::Notification
        }
    } else if value.get("error").is_some() {
        FrameKind::Error
    } else if value.get("result").is_some() {
        FrameKind::Response
    } else {
        FrameKind::Invalid
    };
    let mut payload = redact(value);
    if private_method(method.as_deref()) {
        payload["params"] = Value::String(REDACTED.into());
    }
    // A command a terminal is opened to run is as private as what is typed
    // in one (ADR-0065 T9).
    if method.as_deref() == Some("terminal/open")
        && let Some(command) = payload
            .get_mut("params")
            .and_then(|params| params.get_mut("command"))
    {
        *command = Value::String(REDACTED.into());
    }
    Parsed {
        kind,
        method,
        id,
        payload,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn redacts_sensitive_strings_at_any_depth_but_keeps_error_codes() {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "token": "abc", "uiUrl": "http://127.0.0.1:45000/", "nested": [{ "Password": "x" }] },
            "error": { "code": -32601, "message": "nope" },
            "params": { "code": "123456" }
        });
        let redacted = redact(&frame);
        assert_eq!(redacted["result"]["token"], REDACTED);
        assert_eq!(redacted["result"]["nested"][0]["Password"], REDACTED);
        assert_eq!(redacted["result"]["uiUrl"], "http://127.0.0.1:45000/");
        assert_eq!(redacted["error"]["code"], -32601);
        assert_eq!(redacted["params"]["code"], REDACTED);
    }

    /// The key that adds to a person's own report, as `account/feedback`
    /// lists them, never reaches the inspector or a report's trace.
    #[test]
    fn a_reports_add_key_is_redacted() {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "result": { "reports": [{ "id": "r1", "addKey": "owner-follow-up-secret" }] }
        });
        let redacted = redact(&frame);
        assert_eq!(redacted["result"]["reports"][0]["addKey"], REDACTED);
        assert_eq!(redacted["result"]["reports"][0]["id"], "r1");
    }

    #[test]
    fn nested_camera_addresses_and_wifi_passwords_never_reach_diagnostics() {
        let input = json!({"urls":[" rtsp://admin:camera-secret@radio/front ","RTSP://user:backup-secret@cell/front","https://viewer:whep-secret@radio:8889/front/whep"],"wifi":{"ssid":"Field","password":"wifi-secret"}});
        let safe = redact(&input);
        assert_eq!(safe["urls"][0], "rtsp://admin@radio/front");
        assert_eq!(safe["urls"][2], "https://viewer@radio:8889/front/whep");
        assert!(!safe.to_string().contains("secret"));
        assert_eq!(safe["wifi"]["password"], REDACTED);
    }

    #[test]
    fn replay_capabilities_are_private_even_in_another_methods_text() {
        for method in ["share/access", "share/track", "share/readTrack"] {
            assert!(private_method(Some(method)));
        }
        let input = json!({"url":"https://app.example.org/?sharedFlight=share#key=private"});
        assert_eq!(redact(&input)["url"], REDACTED);
    }

    #[test]
    fn classifies_frames() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#).kind,
            FrameKind::Request
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","method":"cancel","params":{"id":1}}"#).kind,
            FrameKind::Notification
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).kind,
            FrameKind::Response
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"error":{}}"#).kind,
            FrameKind::Error
        );
        assert_eq!(parse("not json").kind, FrameKind::Invalid);
        assert_eq!(parse("[1,2]").kind, FrameKind::Invalid);
    }

    #[test]
    fn keeps_a_prefix_of_invalid_frames() {
        let long = "x".repeat(1000);
        let parsed = parse(&long);
        assert_eq!(parsed.payload.as_str().map(str::len), Some(256));
    }
}
