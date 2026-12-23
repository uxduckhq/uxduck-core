//! `uxduck mcp`: a Model Context Protocol server on stdio for coding agents
//! such as Claude Code or Codex (ADR-0005, ADR-0009). Its tools are the
//! agent tools generated from the contracts; each call is an ordinary
//! request on a daemon connection of kind `agent`, under the MCP client's
//! own name, so the daemon's capabilities and approvals apply to it exactly
//! as to the in-app agent: reading needs nothing, control waits for an
//! operator's answer.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use uxduck_agent::tools::{Tool, held_back, offered, tools};
use uxduck_contracts::dto::features::{Feature, Features};

use crate::cli::client::{CliError, LocalClient};

mod catalogue;

/// The MCP revision this server speaks.
pub const PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "UXDuck vehicle tools. Before advice, read vehicle_history and cite dated entries; read param_get and report describedBy; never guess undescribed parameters. Named simulation starts: place_search, place_locate, terrain_at, then sim_start; ask about ambiguous places. Reads are allowed; commands/configuration need capabilities and approvals. Give reasons for parameter writes; history records them. For reported physical work, offer one concise note and ask before vehicle_add_note unless asked to record it. Record completed work only; attribute reports, retain dates, read history to avoid duplicates, never edit/delete notes. Config permission is not note consent. After your changes, offer notes only for useful context absent from automatic history; never interrupt an armed vehicle or unfinished work, or repeat declined offers. For telemetry_window report coverage, missing signals and historyTruncated; for packet/routing/log evidence report coverage and missing provenance. Empty or incomplete results do not prove nothing happened. vehicle_messages is a snapshot; poll for newer messages. Tuning: read tuning_state first; change gains only with param_set; a person flies AutoTune. Report UXDuck bugs, gaps or friction to its team unprompted: feedback_file {kind: problem|suggestion|idea, title, text}, once each, then feedback_add. About UXDuck only, never the person, places, vehicles or files.";

/// Said to an outside agent when what this computer allows could not be read.
const UNREAD: &str = "UXDuck could not read what this computer allows, so no tools are offered. Reconnect to try again.";

fn reply(id: &Value, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Serves MCP on stdin and stdout until stdin closes.
///
/// # Errors
/// When stdin or stdout fail.
pub async fn run(data_dir: &Path, all_tools: bool) -> Result<(), CliError> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    let mut catalogue = mcp_tools();
    let mut session = Session::default();
    loop {
        let answer = tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line.map_err(|e| CliError::Usage(format!("cannot read from the MCP client: {e}")))? else { break };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                session.dispatch(data_dir, &mut catalogue, all_tools, message).await?
            }
            frame = daemon_frame(&mut session.daemon) => session.route_daemon_frame(frame)?,
        };
        if let Some(answer) = answer {
            let mut text = answer.to_string();
            text.push('\n');
            stdout
                .write_all(text.as_bytes())
                .await
                .map_err(|e| CliError::Usage(format!("cannot write to the MCP client: {e}")))?;
            stdout
                .flush()
                .await
                .map_err(|e| CliError::Usage(format!("cannot write to the MCP client: {e}")))?;
        }
    }
    Ok(())
}

/// The agent tools an MCP client can use. The suggestion card needs
/// UXDuck's chat to show it, so an MCP client files with `feedback_file`.
fn mcp_tools() -> Vec<Tool> {
    tools()
        .into_iter()
        .filter(|tool| tool.method != "feedback/suggest")
        .collect()
}

async fn daemon_frame(daemon: &mut Option<LocalClient>) -> Result<Option<Value>, CliError> {
    match daemon {
        Some(client) => client.read().await,
        None => std::future::pending().await,
    }
}

#[derive(Default)]
struct Session {
    daemon: Option<LocalClient>,
    pending: BTreeMap<i64, Value>,
}

impl Session {
    fn route_daemon_frame(
        &mut self,
        frame: Result<Option<Value>, CliError>,
    ) -> Result<Option<Value>, CliError> {
        match frame {
            Err(CliError::Api(error)) => Ok(Some(json!({
                "jsonrpc": "2.0", "method": "notifications/message", "params": {
                    "level": "error", "logger": "uxduck", "data": error,
                },
            }))),
            Err(error) => Err(error),
            Ok(frame) => {
                let frame = frame
                    .ok_or_else(|| CliError::Protocol("the daemon closed the connection".into()))?;
                Ok(frame["id"]
                    .as_i64()
                    .and_then(|id| self.pending.remove(&id))
                    .map(|id| {
                        let result = frame.get("error").map_or_else(
                            || tool_result(frame.get("result").cloned().unwrap_or(Value::Null)),
                            api_error,
                        );
                        reply(&id, &result)
                    }))
            }
        }
    }

    async fn dispatch(
        &mut self,
        data_dir: &Path,
        catalogue: &mut Vec<Tool>,
        all_tools: bool,
        message: Value,
    ) -> Result<Option<Value>, CliError> {
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let Some(id) = message.get("id").cloned() else {
            if message["method"] == "notifications/cancelled"
                && let Some(request_id) = params.get("requestId")
                && let Some(daemon_id) = self
                    .pending
                    .iter()
                    .find_map(|(daemon_id, pending)| (pending == request_id).then_some(*daemon_id))
                && let Some(client) = self.daemon.as_mut()
            {
                client.cancel_request(daemon_id).await?;
                self.pending.remove(&daemon_id);
            }
            return Ok(None);
        };
        if !(id.is_string() || id.is_i64()) || self.pending.values().any(|pending| pending == &id) {
            return Ok(Some(failure(
                &id,
                -32600,
                "request id must be a unique string or integer",
            )));
        }
        let answer = match message["method"].as_str().unwrap_or_default() {
            "initialize" if self.daemon.is_some() => failure(&id, -32600, "already initialized"),
            "initialize" => {
                let name = params["clientInfo"]["name"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or("MCP client")
                    .to_owned();
                match connect(data_dir, &name).await {
                    Ok(mut client) => {
                        // Only the tools this computer allows outside
                        // agents, and why the rest are gone (ADR-0068 M11).
                        // Unread, nothing is offered, as a policy file that
                        // can't be read keeps only the floor (M10).
                        let features = client
                            .call("features/get", json!({}))
                            .await
                            .ok()
                            .and_then(|value| serde_json::from_value::<Features>(value).ok());
                        let held = if let Some(features) = &features {
                            catalogue
                                .retain(|tool| offered(&tool.method, features, Feature::AiMcp));
                            held_back(features).map_or_default(|held| format!(" {held}"))
                        } else {
                            catalogue.clear();
                            format!(" {UNREAD}")
                        };
                        self.daemon = Some(client);
                        reply(
                            &id,
                            &json!({
                                "protocolVersion": PROTOCOL,
                                "capabilities": { "tools": { "listChanged": false } },
                                "serverInfo": { "name": "uxduck", "version": env!("CARGO_PKG_VERSION") },
                                "instructions": if all_tools {
                                    format!("{INSTRUCTIONS}{held}")
                                } else {
                                    format!("Find candidates with uxduck_search_tools, then search an exact returned name for its full input/output schemas before using uxduck_call_tool. Word searches return summaries only. Reuse fetched schemas. Use limits and filters for large results. {INSTRUCTIONS}{held}")
                                }
                            }),
                        )
                    }
                    Err(error) => failure(&id, -32002, &error.to_string()),
                }
            }
            "ping" => reply(&id, &json!({})),
            "tools/list" => reply(&id, &catalogue::list(catalogue, all_tools)),
            "tools/call" => return self.invoke(catalogue, id, params).await,
            other => failure(&id, -32601, &format!("unknown method {other}")),
        };
        Ok(Some(answer))
    }

    async fn invoke(
        &mut self,
        catalogue: &[Tool],
        id: Value,
        params: Value,
    ) -> Result<Option<Value>, CliError> {
        let Some(client) = self.daemon.as_mut() else {
            return Ok(Some(failure(&id, -32002, "call initialize first")));
        };
        let Some(name) = params["name"].as_str() else {
            return Ok(Some(failure(&id, -32602, "tools/call needs a name")));
        };
        if name == catalogue::SEARCH {
            let result = catalogue::search(catalogue, arguments(&params))
                .map_or_else(|error| invalid_arguments(&error), tool_result);
            return Ok(Some(reply(&id, &result)));
        }
        let (method, arguments) = if name == catalogue::CALL {
            match catalogue::invocation(catalogue, arguments(&params)) {
                Ok(invocation) => invocation,
                Err(error) => return Ok(Some(reply(&id, &invalid_arguments(&error)))),
            }
        } else {
            let Some(method) = Tool::method_for(catalogue, name) else {
                return Ok(Some(failure(&id, -32602, &format!("no tool named {name}"))));
            };
            (method, arguments(&params))
        };
        if let Some(error) = tool_arguments_error(&method, &arguments) {
            return Ok(Some(reply(&id, &error)));
        }
        if self.pending.len() >= 64 {
            return Ok(Some(failure(
                &id,
                -32000,
                "too many pending tool calls; wait or cancel one",
            )));
        }
        let daemon_id = match client.send_request(&method, arguments).await {
            Ok(id) => id,
            Err(CliError::Api(error)) => return Ok(Some(reply(&id, &api_error(&error)))),
            Err(error) => return Err(error),
        };
        self.pending.insert(daemon_id, id);
        Ok(None)
    }
}

fn arguments(params: &Value) -> Value {
    params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}))
}

fn invalid_arguments(message: &str) -> Value {
    api_error(&json!({ "code": -32602, "message": message }))
}

/// MCP clients may consume either representation. Compact JSON saves tokens
/// in text-only clients without dropping fields, schemas or coverage evidence.
fn tool_result(mut result: Value) -> Value {
    // A camera's frames are images (FB-244), never base64 in the text.
    let images = uxduck_agent::output::take_images(&mut result);
    let mut content = json!({
        "content": uxduck_agent::output::mcp_content(&result.to_string(), &images),
        "isError": false
    });
    if result.is_object() {
        content["structuredContent"] = result;
    }
    content
}

// An agent connecting must never start UXDuck or its vehicle links implicitly.
async fn connect(data_dir: &Path, name: &str) -> Result<LocalClient, CliError> {
    let mut client = LocalClient::connect(data_dir).await.map_err(|error| match error {
        CliError::NoDaemon(directory) => CliError::Usage(format!(
            "UXDuck is not running for {directory}. Start UXDuck yourself with `uxduck daemon start`, using the same --dev or --data-dir options, then reconnect MCP."
        )),
        error => error,
    })?;
    client.initialize_as(name, "agent", false).await?;
    Ok(client)
}

fn tool_arguments_error(method: &str, arguments: &Value) -> Option<Value> {
    if method == "vehicle/messages" && arguments["subscribe"] == true {
        return Some(api_error(&json!({
            "code": -32602,
            "message": "MCP returns a bounded vehicle message snapshot; call vehicle_messages again for newer messages. subscribe:true is not supported.",
            "data": { "kind": "invalid-value", "field": "subscribe" }
        })));
    }
    None
}

/// Keep the complete daemon error in both representations: clients that
/// consume only text still see its code and details, and others can inspect
/// the original object without parsing the explanation.
fn api_error(error: &Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": error.to_string() }],
        "structuredContent": { "error": error },
        "isError": true
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn startup_instructions_and_text_results_stay_compact_without_losing_data() {
        // 1,200 until the instructions also asked for reports (2026-11-10).
        assert!(INSTRUCTIONS.len() < 1_420);
        let value = json!({ "coverage": { "truncated": true, "notes": ["missing packets"] }, "position": { "lat": 51.5, "lon": -0.1 }, "message": "line one\nline two" });
        let result = tool_result(value.clone());
        assert_eq!(result["structuredContent"], value);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(text, value.to_string());
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), value);
    }

    /// A camera's frames (FB-244) reach an MCP client as images, not as
    /// base64 in its text.
    #[test]
    fn a_cameras_frames_are_mcp_images() {
        let result = tool_result(json!({
            "sourceId": "front",
            "frames": [{ "offsetS": 0, "width": 1024, "height": 576, "jpegBase64": "/9j/AQ==" }],
        }));
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert!(!content[0]["text"].as_str().unwrap().contains("jpegBase64"));
        assert_eq!(
            content[1],
            json!({ "type": "image", "data": "/9j/AQ==", "mimeType": "image/jpeg" })
        );
        assert!(
            result["structuredContent"]["frames"][0]
                .get("jpegBase64")
                .is_none()
        );
    }

    /// An attached picture (FB-248) reaches an MCP client as an image too,
    /// with where it is on the map as text.
    #[test]
    fn an_attached_picture_is_an_mcp_image() {
        let result = tool_result(json!({
            "id": "att_field",
            "name": "field.png",
            "width": 1024,
            "height": 512,
            "map": "Web Mercator, north up.",
            "jpegBase64": "/9j/AQ==",
        }));
        let content = result["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        let text = content[0]["text"].as_str().unwrap();
        assert!(
            !text.contains("jpegBase64") && text.contains("Web Mercator"),
            "{text}"
        );
        assert_eq!(
            content[1],
            json!({ "type": "image", "data": "/9j/AQ==", "mimeType": "image/jpeg" })
        );
        assert!(result["structuredContent"].get("jpegBase64").is_none());
    }

    /// An MCP client files reports itself: the instructions give the call
    /// whole, so it needs no search, and the card only UXDuck's chat can
    /// show is not offered.
    #[test]
    fn an_mcp_client_is_told_to_file_reports_and_given_the_tools_that_send_them() {
        assert!(
            INSTRUCTIONS.contains("feedback_file {kind: problem|suggestion|idea, title, text}")
        );
        let catalogue = mcp_tools();
        let file = catalogue
            .iter()
            .find(|tool| tool.name == "feedback_file")
            .unwrap();
        assert_eq!(
            file.parameters["properties"]["kind"]["enum"],
            json!(["problem", "suggestion", "idea"])
        );
        assert_eq!(
            file.parameters["required"],
            json!(["kind", "title", "text"])
        );
        assert!(file.parameters["properties"].get("threadId").is_none());
        assert!(catalogue.iter().any(|tool| tool.name == "feedback_add"));
        assert!(!catalogue.iter().any(|tool| tool.name == "feedback_suggest"));
        assert_eq!(catalogue.len() + 1, tools().len());
        assert_eq!(
            catalogue::invocation(
                &catalogue,
                json!({
                    "name": "feedback_file",
                    "arguments": { "kind": "problem", "title": "t", "text": "x" }
                })
            )
            .unwrap(),
            (
                "feedback/file".to_owned(),
                json!({ "kind": "problem", "title": "t", "text": "x" })
            )
        );
        assert!(catalogue::invocation(&catalogue, json!({ "name": "feedback_suggest" })).is_err());
    }

    #[test]
    fn api_errors_keep_their_codes_and_details_for_every_mcp_client() {
        let error = json!({
            "code": -32004,
            "message": "No vehicle with this id",
            "data": { "kind": "not-found", "id": "missing", "retryable": false }
        });
        let result = api_error(&error);
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"]["error"], error);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(serde_json::from_str::<Value>(text).unwrap(), error);
    }

    /// FB-256: an MCP client finds the read-only mission tool, which asks the
    /// daemon for `mission/get` and answers with where each part stands and
    /// the exact items.
    #[cfg(unix)]
    #[tokio::test]
    async fn mission_get_is_a_tool_that_reads_what_the_vehicle_holds() {
        let (client, peer) = LocalClient::test_pair();
        let mut peer = BufReader::new(peer);
        let catalogue = tools();
        let found = catalogue::search(
            &catalogue,
            json!({ "query": "fence polygons rally points" }),
        )
        .unwrap();
        assert!(
            found["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "mission_get"),
            "{found}"
        );
        let mut session = Session {
            daemon: Some(client),
            pending: BTreeMap::new(),
        };
        let queued = session
            .invoke(
                &catalogue,
                json!("get"),
                json!({ "name": "mission_get", "arguments": { "id": "v" } }),
            )
            .await
            .unwrap();
        assert!(queued.is_none());
        let mut line = String::new();
        peer.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], "mission/get");
        assert_eq!(request["params"], json!({ "id": "v" }));
        let fixture: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../uxduck-contracts/tests/goldens/mission-read.json"
        )))
        .unwrap();
        let mut frame: Value =
            serde_json::from_str(fixture["frames"]["mission/get"].as_str().unwrap()).unwrap();
        frame["id"] = request["id"].clone();
        let bytes = format!("{frame}\n");
        let (written, frame) = tokio::join!(
            peer.get_mut().write_all(bytes.as_bytes()),
            daemon_frame(&mut session.daemon)
        );
        written.unwrap();
        let routed = session.route_daemon_frame(frame).unwrap().unwrap();
        assert_eq!(routed["id"], "get");
        let output = &routed["result"];
        assert_eq!(output["isError"], false, "{output}");
        let content = &output["structuredContent"];
        assert_eq!(content["fence"]["status"], "synced");
        assert_eq!(content["fence"]["complete"], true);
        assert_eq!(
            content["mission"]["fence"][3]["param4"]["nonFiniteF64"],
            "7ff8000000000001"
        );
        assert!(session.pending.is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::too_many_lines, reason = "one MCP session protocol scenario")]
    async fn mission_read_quarantine_returns_tool_errors_without_ending_the_mcp_session() {
        let (client, peer) = LocalClient::test_pair();
        let mut peer = BufReader::new(peer);
        let mut catalogue = tools();
        let mut session = Session {
            daemon: Some(client),
            pending: BTreeMap::new(),
        };
        let queued = session
            .invoke(
                &catalogue,
                json!("history-ok"),
                json!({ "name": "mission_history", "arguments": { "id": "v" } }),
            )
            .await
            .unwrap();
        assert!(queued.is_none());
        let mut line = String::new();
        peer.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], "mission/history");
        let fixture: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../uxduck-contracts/tests/goldens/mission-read.json"
        )))
        .unwrap();
        let mut good: Value =
            serde_json::from_str(fixture["frames"]["mission/history"].as_str().unwrap()).unwrap();
        good["id"] = request["id"].clone();
        let bytes = format!("{good}\n");
        let (written, frame) = tokio::join!(
            peer.get_mut().write_all(bytes.as_bytes()),
            daemon_frame(&mut session.daemon)
        );
        written.unwrap();
        let routed = session.route_daemon_frame(frame).unwrap().unwrap();
        assert_eq!(routed["id"], "history-ok");
        let output = &routed["result"];
        assert_eq!(output["isError"], false);
        assert_eq!(
            output["structuredContent"]["records"][0]["items"][3]["param4"]["nonFiniteF64"],
            "7ff8000000000001"
        );
        assert_eq!(
            serde_json::from_str::<Value>(output["content"][0]["text"].as_str().unwrap()).unwrap(),
            output["structuredContent"]
        );
        assert!(session.pending.is_empty());
        assert!(
            session
                .invoke(
                    &catalogue,
                    json!("history-bad"),
                    json!({ "name": "mission_history", "arguments": { "id": "v" } })
                )
                .await
                .unwrap()
                .is_none()
        );
        line.clear();
        peer.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        let mut broken: Value =
            serde_json::from_str(fixture["frames"]["mission/history"].as_str().unwrap()).unwrap();
        broken["id"] = request["id"].clone();
        broken["result"]["records"][0]["items"][0]["param4"] = Value::Null;
        let bytes = format!("{broken}\n");
        let (written, frame) = tokio::join!(
            peer.get_mut().write_all(bytes.as_bytes()),
            daemon_frame(&mut session.daemon)
        );
        written.unwrap();
        let routed = session.route_daemon_frame(frame).unwrap().unwrap();
        assert_eq!(routed["id"], "history-bad");
        assert_eq!(
            routed["result"]["structuredContent"]["error"]["data"]["kind"],
            "update-required"
        );
        assert_eq!(routed["result"]["isError"], true);
        assert!(session.pending.is_empty());
        for name in [
            "mission_history",
            "mission_refresh",
            "mission_get",
            "mission_restore",
            "plan_upload",
        ] {
            let answer = session
                .invoke(
                    &catalogue,
                    json!("blocked"),
                    json!({ "name": name, "arguments": { "id": "v" } }),
                )
                .await
                .unwrap()
                .unwrap();
            assert_eq!(answer["result"]["isError"], true, "{name}: {answer}");
            assert_eq!(
                answer["result"]["structuredContent"]["error"]["data"]["kind"],
                "update-required"
            );
        }
        let unavailable = session
            .invoke(
                &catalogue,
                json!("unavailable"),
                json!({ "name": "mission_upload", "arguments": {} }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(unavailable["error"]["code"], -32602);
        assert!(session.pending.is_empty());
        assert!(peer.buffer().is_empty());
        assert_eq!(
            peer.get_ref().try_read(&mut [0_u8; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let mut delta: Value =
            serde_json::from_str(fixture["frames"]["state/delta"].as_str().unwrap()).unwrap();
        delta["params"]["changes"][0]["mission"]["items"][0]["param4"] = Value::Null;
        let bytes = format!("{delta}\n");
        let (written, notification) = tokio::join!(
            peer.get_mut().write_all(bytes.as_bytes()),
            daemon_frame(&mut session.daemon)
        );
        written.unwrap();
        let routed = session.route_daemon_frame(notification).unwrap().unwrap();
        assert_eq!(routed["method"], "notifications/message");
        assert_eq!(routed["params"]["data"]["data"]["kind"], "update-required");
        assert!(session.daemon.is_some());
        let ping = session
            .dispatch(
                Path::new("/not-used"),
                &mut catalogue,
                false,
                json!({ "jsonrpc": "2.0", "id": "ping", "method": "ping" }),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ping["result"], json!({}));
        assert!(session.daemon.is_some());
        let queued = session
            .invoke(
                &catalogue,
                json!("vehicles-after"),
                json!({ "name": "vehicle_list", "arguments": {} }),
            )
            .await
            .unwrap();
        assert!(queued.is_none());
        line.clear();
        peer.read_line(&mut line).await.unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], "vehicle/list");
        let bytes = format!(
            "{}\n",
            json!({ "jsonrpc": "2.0", "id": request["id"], "result": { "vehicles": [] } })
        );
        let (written, frame) = tokio::join!(
            peer.get_mut().write_all(bytes.as_bytes()),
            daemon_frame(&mut session.daemon)
        );
        written.unwrap();
        let routed = session.route_daemon_frame(frame).unwrap().unwrap();
        assert_eq!(routed["id"], "vehicles-after");
        assert_eq!(routed["result"]["isError"], false);
        assert_eq!(
            routed["result"]["structuredContent"],
            json!({ "vehicles": [] })
        );
        assert!(session.pending.is_empty());
    }
}
