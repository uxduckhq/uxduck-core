//! A scripted provider for development, tests and CI: no network and no key,
//! the same stream shape as a real one, speaking the Responses API's items.
//! It calls `vehicle_list` when asked about vehicles and answers from the
//! result, and searches and reads parameters when asked why it climbs.
//! Asked what a camera shows, it looks through it. Asked to disconnect or
//! reconnect a vehicle, it turns its link off or on.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures::stream::{self, BoxStream, StreamExt};
use serde_json::{Value, json};

pub use super::Sleep;
use super::{Provider, ProviderError, ProviderEvent, ProviderRequest, Usage};
use crate::conversation::Wire;

/// What the latest request added: the operator's message or tool results.
enum Input {
    UserText(String),
    ToolOutput { call_id: String, output: String },
}

/// The items after the model's last output: what this request added.
fn added(conversation: &[Value]) -> &[Value] {
    let start = conversation
        .iter()
        .rposition(|item| item["role"] == "assistant" || item["type"] == "function_call")
        .map_or(0, |i| i + 1);
    &conversation[start..]
}

/// The items after the model's last output: what this request is about.
fn latest(conversation: &[Value]) -> Vec<Input> {
    added(conversation)
        .iter()
        .filter_map(|item| {
            if item["type"] == "function_call_output" {
                // A result with images is a list of parts: its text first,
                // then each image's label and the image, which a scripted
                // answer does not read.
                let output = match &item["output"] {
                    Value::Array(parts) => parts
                        .first()
                        .and_then(|part| part["text"].as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    output => output.as_str().unwrap_or_default().to_owned(),
                };
                Some(Input::ToolOutput {
                    call_id: item["call_id"].as_str().unwrap_or_default().to_owned(),
                    output,
                })
            } else if item["role"] == "user" {
                item["content"]
                    .as_str()
                    .map(|text| Input::UserText(text.to_owned()))
            } else {
                None
            }
        })
        .collect()
}

pub struct FakeProvider {
    responses: AtomicU64,
    sleep: Option<(Sleep, Duration)>,
}

impl std::fmt::Debug for FakeProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeProvider")
            .field("responses", &self.responses)
            .finish_non_exhaustive()
    }
}

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeProvider {
    /// Asked "what were you told": the context that came with the message
    /// (FB-126), word for word, for development and tests. None came when
    /// the chat and what is open are as before.
    fn told(conversation: &[Value]) -> Option<Vec<ProviderEvent>> {
        let added = added(conversation);
        let asked = added.iter().any(|item| {
            item["role"] == "user"
                && item["content"]
                    .as_str()
                    .is_some_and(|text| text.to_lowercase().contains("what were you told"))
        });
        if !asked {
            return None;
        }
        let told: Vec<&str> = added
            .iter()
            .filter(|item| item["role"] == "developer")
            .filter_map(|item| item["content"].as_str())
            .collect();
        Some(vec![ProviderEvent::TextDelta(if told.is_empty() {
            "Nothing more was told with this message.".into()
        } else {
            format!("Told with this message: {}", told.join(" "))
        })])
    }

    #[must_use]
    pub fn new() -> Self {
        Self {
            responses: AtomicU64::new(0),
            sleep: None,
        }
    }

    /// Waits `every` between words.
    #[must_use]
    pub fn with_delay(mut self, sleep: Sleep, every: Duration) -> Self {
        self.sleep = Some((sleep, every));
        self
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one scripted answer per test phrase, read top to bottom"
    )]
    fn answer(input: &[Input]) -> Result<Vec<ProviderEvent>, String> {
        // First: a command's answer is plain text, which the scripts below
        // would read as JSON.
        if let Some(events) = Self::runs(input) {
            return Ok(events);
        }
        if let Some(events) = Self::file(input)? {
            return Ok(events);
        }
        if let Some(events) = Self::attached(input) {
            return Ok(events);
        }
        if let Some(events) = Self::plugin(input)? {
            return Ok(events);
        }
        if let Some(events) = Self::look(input) {
            return Ok(events);
        }
        for respond in [
            Self::links,
            Self::writes,
            |input: &[Input]| Ok(Self::tuning(input)),
            Self::parameters,
            Self::history,
            Self::instruments,
            Self::survey,
            Self::chart,
            Self::view,
            Self::suggestion,
            Self::filing,
        ] {
            if let Some(events) = respond(input)? {
                return Ok(events);
            }
        }
        for item in input {
            // Asked to land: the vehicles came back; land the first.
            if let Input::ToolOutput { call_id, output } = item
                && call_id == LAND_LIST
            {
                let vehicles: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let Some(vehicle) = vehicles["vehicles"].as_array().and_then(|l| l.first()) else {
                    return Ok(vec![ProviderEvent::TextDelta(
                        "There is no vehicle to land.".into(),
                    )]);
                };
                return Ok(vec![ProviderEvent::ToolCall {
                    call_id: LAND_SEND.into(),
                    name: "command_send".into(),
                    arguments: serde_json::json!({
                        "vehicleId": vehicle["id"],
                        "command": { "type": "land" }
                    })
                    .to_string(),
                }]);
            }
            if let Input::ToolOutput { call_id, output } = item
                && call_id == LAND_SEND
            {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = match answer["status"].as_str() {
                    Some(status) => format!(
                        "I asked it to land: {status}{}.",
                        answer["detail"]
                            .as_str()
                            .map_or_default(|d| format!(" ({d})"))
                    ),
                    None => format!(
                        "I could not send the landing command: {}",
                        answer["message"].as_str().unwrap_or("it was refused")
                    ),
                };
                return Ok(vec![ProviderEvent::TextDelta(text)]);
            }
            if let Input::ToolOutput { call_id, output } = item {
                let vehicles: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let described: Vec<String> = vehicles["vehicles"]
                    .as_array()
                    .map_or_default(|list| list.iter().map(describe).collect());
                let _ = call_id;
                let text = if described.is_empty() {
                    "You have no vehicles yet. Add a link to one and it will appear here."
                        .to_owned()
                } else {
                    format!(
                        "You have {} vehicle(s): {}.",
                        described.len(),
                        described.join(", ")
                    )
                };
                return Ok(vec![ProviderEvent::TextDelta(text)]);
            }
        }
        let asked = input.iter().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        if asked.as_deref().is_some_and(|text| text.contains("land")) {
            return Ok(vec![ProviderEvent::ToolCall {
                call_id: LAND_LIST.into(),
                name: "vehicle_list".into(),
                arguments: "{}".into(),
            }]);
        }
        if asked
            .as_deref()
            .is_some_and(|text| text.contains("vehicle"))
        {
            return Ok(vec![ProviderEvent::ToolCall {
                call_id: "call_fake_1".into(),
                name: "vehicle_list".into(),
                arguments: "{}".into(),
            }]);
        }
        Ok(vec![ProviderEvent::TextDelta(
            "This is the development agent. Ask me what vehicles you have.".into(),
        )])
    }
}

impl FakeProvider {
    /// Asked for the distance from home in the panel (S58): draft a
    /// plugin, test it, and say what it produced; asked to also warn below
    /// 100 m, a new version; asked to install it, list the drafts and
    /// install the newest, which waits for the operator. The plugin-writing
    /// tools are found when asked for, so each runs through `tool_call`.
    fn writes(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            let failed = answer["message"].as_str();
            match call_id.as_str() {
                DRAFT => {
                    if let Some(why) = failed {
                        return Ok(Some(vec![ProviderEvent::TextDelta(format!(
                            "The draft did not check: {why}"
                        ))]));
                    }
                    return Ok(Some(vec![ProviderEvent::ToolCall {
                        call_id: DRAFT_TEST.into(),
                        name: TOOL_CALL_NAME.into(),
                        arguments:
                            json!({ "name": "plugin_test", "params": { "id": answer["id"] } })
                                .to_string(),
                    }]));
                }
                DRAFT_TEST => {
                    let text = failed.map_or_else(
                        || tested_text(&answer),
                        |why| format!("The test did not run: {why}"),
                    );
                    return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
                }
                DRAFTS => {
                    let Some(path) = answer["drafts"][0]["path"].as_str() else {
                        return Ok(Some(vec![ProviderEvent::TextDelta(
                            "There is no draft to install.".into(),
                        )]));
                    };
                    return Ok(Some(vec![ProviderEvent::ToolCall {
                        call_id: INSTALL.into(),
                        name: TOOL_CALL_NAME.into(),
                        arguments: json!({ "name": "plugin_install", "params": { "path": path } })
                            .to_string(),
                    }]));
                }
                INSTALL => {
                    let text = match failed {
                        Some(why) => format!("It was not installed: {why}"),
                        None => format!(
                            "Installed {} {}.",
                            answer["name"].as_str().unwrap_or("it"),
                            answer["version"].as_str().unwrap_or("")
                        ),
                    };
                    return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
                }
                _ => {}
            }
        }
        let asked = input.iter().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        let Some(asked) = asked else {
            return Ok(None);
        };
        let draft = |warn: bool| ProviderEvent::ToolCall {
            call_id: DRAFT.into(),
            name: TOOL_CALL_NAME.into(),
            arguments: json!({ "name": "plugin_draft", "params": {
                "id": "distance-from-home",
                "name": "Distance from home",
                "script": home_script(warn),
                "subscribe": { "messages": { "names": ["GLOBAL_POSITION_INT"], "cadenceMs": 500 } }
            } })
            .to_string(),
        };
        Ok(if asked.contains("install") {
            Some(vec![ProviderEvent::ToolCall {
                call_id: DRAFTS.into(),
                name: TOOL_CALL_NAME.into(),
                arguments: json!({ "name": "plugin_drafts", "params": {} }).to_string(),
            }])
        } else if asked.contains("warn below") {
            Some(vec![draft(true)])
        } else if asked.contains("distance from home") {
            Some(vec![draft(false)])
        } else {
            None
        })
    }

    /// Asked to "run on computer <id>: <command>" (S425): runs the command
    /// on that companion computer, which waits for the operator, then says
    /// how it ended from the answer's first line, never repeating what the
    /// command printed. Not allowed, it says so and does not ask again.
    fn runs(input: &[Input]) -> Option<Vec<ProviderEvent>> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            if call_id != RUN {
                continue;
            }
            // A refusal is JSON with a message. An answer is plain text.
            let refused = serde_json::from_str::<Value>(output)
                .ok()
                .and_then(|answer| answer["message"].as_str().map(str::to_owned));
            let text = match refused {
                Some(why) => format!("I did not run it: {why}"),
                None => format!("It ran. {}", output.lines().next().unwrap_or_default()),
            };
            return Some(vec![ProviderEvent::TextDelta(text)]);
        }
        let (computer, command) = input.iter().find_map(|item| {
            let Input::UserText(text) = item else {
                return None;
            };
            let asked = "run on computer ";
            let start = text.to_ascii_lowercase().find(asked)?;
            let (computer, command) = text[start + asked.len()..].split_once(": ")?;
            Some((computer.trim().to_owned(), command.to_owned()))
        })?;
        Some(vec![ProviderEvent::ToolCall {
            call_id: RUN.into(),
            name: TOOL_CALL_NAME.into(),
            arguments: json!({
                "name": "computer_run",
                "params": { "computerId": computer, "command": command }
            })
            .to_string(),
        }])
    }

    /// Asked for a photo (S57): list the vehicles, search the plugins'
    /// commands, run the first found on the first vehicle, and say what
    /// came of it. The vehicle rides in the search's call id.
    fn plugin(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            if call_id == PHOTO_LIST {
                let Some(vehicle) = answer["vehicles"][0]["id"].as_str() else {
                    return Ok(Some(vec![ProviderEvent::TextDelta(
                        "There is no vehicle to take a photo with.".into(),
                    )]));
                };
                return Ok(Some(vec![ProviderEvent::ToolCall {
                    call_id: format!("{PHOTO_SEARCH}{vehicle}"),
                    name: "tool_search".into(),
                    arguments: json!({ "query": "photo" }).to_string(),
                }]));
            }
            if let Some(vehicle) = call_id.strip_prefix(PHOTO_SEARCH) {
                let Some(tool) = answer["tools"].as_array().and_then(|t| t.first()) else {
                    return Ok(Some(vec![ProviderEvent::TextDelta(
                        "No installed plugin takes photos.".into(),
                    )]));
                };
                return Ok(Some(vec![ProviderEvent::ToolCall {
                    call_id: format!("{PHOTO_CALL}{}", tool["pluginName"].as_str().unwrap_or("a")),
                    name: "plugin_call".into(),
                    arguments: json!({
                        "pluginId": tool["pluginId"],
                        "command": tool["command"],
                        "vehicleId": vehicle,
                    })
                    .to_string(),
                }]));
            }
            if let Some(plugin) = call_id.strip_prefix(PHOTO_CALL) {
                let text = match answer["message"].as_str() {
                    Some(why) => format!("The {plugin} plugin could not take it: {why}"),
                    None => format!("I asked the {plugin} plugin to take a photo."),
                };
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().any(
            |item| matches!(item, Input::UserText(text) if text.to_lowercase().contains("photo")),
        );
        Ok(asked.then(|| {
            vec![ProviderEvent::ToolCall {
                call_id: PHOTO_LIST.into(),
                name: "vehicle_list".into(),
                arguments: "{}".into(),
            }]
        }))
    }

    /// A look through a camera (FB-244): asked "what does camera <id>
    /// show?", it looks once, then says it looked or why it could not.
    fn look(input: &[Input]) -> Option<Vec<ProviderEvent>> {
        for item in input {
            if let Input::ToolOutput { call_id, output } = item
                && call_id == LOOK_CALL
            {
                let text = if output.contains("The frames follow as images") {
                    "I looked through the camera.".to_owned()
                } else {
                    format!("I could not look through the camera: {output}")
                };
                return Some(vec![ProviderEvent::TextDelta(text)]);
            }
        }
        let camera = input.iter().find_map(|item| match item {
            Input::UserText(text) => text
                .to_lowercase()
                .split_once("what does camera ")
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .map(|id| id.trim_end_matches(['?', '.', ',']).to_owned()),
            Input::ToolOutput { .. } => None,
        })?;
        Some(vec![ProviderEvent::ToolCall {
            call_id: LOOK_CALL.into(),
            name: "video_frame".into(),
            arguments: json!({ "sourceId": camera }).to_string(),
        }])
    }

    /// A message with chips (ADR-0020 H2): answers from the first one, so a
    /// test sees what reached the model.
    /// A file attached to the message (S246): asked to replay it, open it
    /// as a replay; asked to read it, read its first line.
    fn file(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            let failed = answer["message"].as_str().or(answer["error"].as_str());
            let text = match (call_id.as_str(), failed) {
                (SEE_FILE, Some(why)) => format!("I could not see the picture: {why}"),
                (SEE_FILE, None) => {
                    let mut seen = format!(
                        "I see {} at {} × {}.",
                        answer["name"].as_str().unwrap_or("the picture"),
                        answer["width"],
                        answer["height"]
                    );
                    if let Some(map) = answer["map"].as_str() {
                        let shows = map
                            .lines()
                            .find(|l| l.starts_with("It shows"))
                            .unwrap_or(map);
                        seen.push_str(" It is UXDuck's map. ");
                        seen.push_str(shows);
                    }
                    if answer["placement"].is_string() {
                        seen.push_str(
                            " Before I propose waypoints from it, please place or confirm its \
                             outline on the map, such as by drawing it as an area marker.",
                        );
                    }
                    seen
                }
                (REPLAY_FILE | READ_FILE, Some(why)) => format!("I could not use the file: {why}"),
                (REPLAY_FILE, None) => format!(
                    "I opened {} as a replay, paused at its start.",
                    answer["sources"][0]["name"].as_str().unwrap_or("it")
                ),
                (READ_FILE, None) => format!(
                    "{} begins: {}",
                    answer["name"].as_str().unwrap_or("It"),
                    answer["text"]
                        .as_str()
                        .and_then(|t| t.lines().next())
                        .unwrap_or("")
                ),
                _ => continue,
            };
            return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
        }
        let Some((asked, id)) = input.iter().rev().find_map(|item| {
            let Input::UserText(text) = item else {
                return None;
            };
            let (asked, attached) = text.split_once("\n\nAttached by the operator:")?;
            let (_, after) = attached.split_once(", attachment `")?;
            let (id, _) = after.split_once('`')?;
            Some((asked.to_lowercase(), id.to_owned()))
        }) else {
            return Ok(None);
        };
        let (call_id, name) = if asked.contains("trace") || asked.contains("see") {
            (SEE_FILE, "attachment_image")
        } else if asked.contains("replay") {
            (REPLAY_FILE, "replay_open")
        } else if asked.contains("read") {
            (READ_FILE, "attachment_read")
        } else {
            return Ok(None);
        };
        let params = if name == "replay_open" {
            json!({ "attachment": id })
        } else {
            json!({ "id": id })
        };
        Ok(Some(vec![ProviderEvent::ToolCall {
            call_id: call_id.into(),
            name: TOOL_CALL_NAME.into(),
            arguments: json!({ "name": name, "params": params }).to_string(),
        }]))
    }

    fn attached(input: &[Input]) -> Option<Vec<ProviderEvent>> {
        input.iter().find_map(|item| {
            let Input::UserText(text) = item else {
                return None;
            };
            let (_, attached) = text.split_once("\n\nAttached by the operator:\n- ")?;
            let first = attached.lines().next()?;
            let what = first.split_once(". ").map_or(first, |(what, _)| what);
            Some(vec![ProviderEvent::TextDelta(format!(
                "From what you attached: {what}."
            ))])
        })
    }

    /// Asked why it climbs before returning (S68): search the parameters,
    /// read the best match, and answer from its definition, naming the set.
    fn parameters(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            if call_id == PARAM_SEARCH {
                let Some(name) = answer["hits"][0]["name"].as_str() else {
                    return Ok(Some(vec![ProviderEvent::TextDelta(
                        "I found no parameter for that.".into(),
                    )]));
                };
                return Ok(Some(vec![ProviderEvent::ToolCall {
                    call_id: PARAM_GET.into(),
                    name: "param_get".into(),
                    arguments: json!({ "names": [name] }).to_string(),
                }]));
            }
            if call_id == PARAM_GET {
                let parameter = &answer["parameters"][0];
                let name = parameter["name"].as_str().unwrap_or("It");
                let value = parameter["value"]
                    .as_f64()
                    .map_or_else(|| "not reported".to_owned(), |v| v.to_string());
                let text = match parameter.get("definition") {
                    Some(definition) => format!(
                        "{name} is {value}{}: {}. {} (From {}.)",
                        definition["units"]
                            .as_str()
                            .map_or_default(|u| format!(" {u}")),
                        definition["displayName"].as_str().unwrap_or(name),
                        definition["description"].as_str().unwrap_or_default(),
                        {
                            let set = &answer["describedBy"]["definitions"];
                            set["ownTitle"]
                                .as_str()
                                .or_else(|| set["title"].as_str())
                                .unwrap_or("its set")
                        },
                    ),
                    None => format!(
                        "{name} is {value}, but this vehicle's set does not describe it, so I cannot say what it does."
                    ),
                };
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked.is_some_and(|text| text.contains("climb")).then(|| {
            vec![ProviderEvent::ToolCall {
                call_id: PARAM_SEARCH.into(),
                name: "param_search".into(),
                arguments: json!({ "query": "return altitude", "limit": 3 }).to_string(),
            }]
        }))
    }
}

impl FakeProvider {
    /// Asked whether anything was done to a vehicle recently (S69): read its
    /// history and cite the newest note with its date.
    fn history(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            if call_id != HISTORY {
                continue;
            }
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            let note = answer["entries"]
                .as_array()
                .and_then(|all| all.iter().find(|e| e["kind"]["type"] == "note"));
            let text = match note {
                Some(note) => {
                    let days = note["happenedAtUs"].as_u64().unwrap_or_default() / 86_400_000_000;
                    format!(
                        "Yes: “{}”, noted for day {days} since 1970.",
                        note["kind"]["text"].as_str().unwrap_or_default()
                    )
                }
                None => "Its history has no notes, only what UXDuck recorded.".to_owned(),
            };
            return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
        }
        let asked = input.iter().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked
            .is_some_and(|text| text.contains("recently"))
            .then(|| {
                vec![ProviderEvent::ToolCall {
                    call_id: HISTORY.into(),
                    name: "vehicle_history".into(),
                    arguments: json!({ "limit": 10 }).to_string(),
                }]
            }))
    }
}

impl FakeProvider {
    /// Asked to show the instruments (S43): open their tab, and say so.
    fn instruments(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            if let Input::ToolOutput { call_id, output } = item
                && call_id == INSTRUMENTS
            {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = answer["message"].as_str().map_or_else(
                    || "The instruments are open beside the map.".to_owned(),
                    |why| format!("I could not open them: {why}"),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked
            .filter(|text| text.contains("instruments"))
            .map(|text| {
                vec![ProviderEvent::ToolCall {
                    call_id: INSTRUMENTS.into(),
                    name: "layout_open".into(),
                    // Instruments (S77), or the classic ones when asked (S43).
                    arguments: json!({
                        "kind": if text.contains("classic") { "instruments" } else { "flight-display" }
                    })
                    .to_string(),
                }]
            }))
    }
}

impl FakeProvider {
    /// Asked to survey a named area (FB-177): its outline from `place_area`,
    /// which answers once the person confirms it on the map, then a survey
    /// plan of it, which shows on the map by itself (FB-178). A name with no
    /// outline, or one the person says is not the area, is said plainly.
    fn survey(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input.iter().rev() {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            if call_id == SURVEY_AREA {
                let area = &answer["area"];
                let Some(id) = area["id"]
                    .as_str()
                    .filter(|_| area["corners"].as_u64() >= Some(3))
                else {
                    let why = answer["message"].as_str().unwrap_or("no outline came back");
                    return Ok(Some(vec![ProviderEvent::TextDelta(format!(
                        "I could not plan it from an outline: {why}"
                    ))]));
                };
                let name = format!("{} survey", area["name"].as_str().unwrap_or("Area"));
                return Ok(Some(vec![ProviderEvent::ToolCall {
                    call_id: SURVEY_PLAN.into(),
                    name: TOOL_CALL_NAME.into(),
                    arguments: json!({ "name": "plan_create", "params": { "placeAreas": { "survey": id }, "body": {
                        "name": name,
                        "vehicleType": "multicopter",
                        "autopilot": "ardupilot",
                        "frame": "above-terrain",
                        "items": [],
                        "fence": { "polygons": [], "circles": [], "settings": {} },
                        "rally": [],
                        "patterns": [{ "id": "survey", "shape": {
                            "kind": "survey",
                            "area": [],
                            "spacingM": 25.0,
                            "angleDeg": 0.0,
                            "turnaroundM": 10.0,
                            "altitudeM": 40.0,
                        } }],
                        "nextAltitudeM": 40.0,
                        "minClearanceM": 0.0,
                        "labels": [],
                        "notes": "",
                    } } })
                    .to_string(),
                }]));
            }
            if call_id == SURVEY_PLAN {
                let text = answer["name"].as_str().map_or_else(
                    || {
                        format!(
                            "I could not make the plan: {}",
                            answer["message"].as_str().unwrap_or("it was refused")
                        )
                    },
                    |name| format!("{name} is planned at 40 m and on the map."),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.clone()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked.and_then(|text| {
            let lower = text.to_lowercase();
            let at = lower.find("survey of ")? + "survey of ".len();
            let end = lower[at..].find(" at ").map_or(text.len(), |n| at + n);
            let name = text[at..end].trim().trim_end_matches('.');
            Some(vec![ProviderEvent::ToolCall {
                call_id: SURVEY_AREA.into(),
                name: TOOL_CALL_NAME.into(),
                arguments: json!({ "name": "place_area", "params": { "name": name } }).to_string(),
            }])
        }))
    }

    /// Asked to chart vibration (Ben, 2026-10-31): open a chart of its
    /// three axes that follows the selected vehicle (Ben, 2026-11-01: not
    /// pinned to one), and say what opened only when it did.
    fn chart(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input.iter().rev() {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            if call_id == CHART_OPEN {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = answer["message"].as_str().map_or_else(
                    || "The chart of vibration in X, Y and Z is open.".to_owned(),
                    |why| format!("I could not open the chart: {why}"),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked
            .is_some_and(|text| text.contains("chart") && text.contains("vibration"))
            .then(|| {
                vec![ProviderEvent::ToolCall {
                    call_id: CHART_OPEN.into(),
                    name: "layout_open".into(),
                    arguments: json!({
                        "kind": "chart",
                        "items": ["vibration.x_mps2", "vibration.y_mps2", "vibration.z_mps2"],
                    })
                    .to_string(),
                }]
            }))
    }

    /// Asked for the chase view (FB-329): the 3D map in Chase, or the
    /// Camera tab when that is asked for, which has no Chase and is
    /// refused. Asked for the cameras in a grid: the Camera tab in Grid.
    /// Says what opened only when it did.
    fn view(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input.iter().rev() {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            if call_id == VIEW_OPEN {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = answer["message"].as_str().map_or_else(
                    || "It is open in the view you asked for.".to_owned(),
                    |why| format!("I could not open it: {why}"),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        let Some(asked) = asked else {
            return Ok(None);
        };
        let params = if asked.contains("chase") && asked.contains("camera tab") {
            json!({ "kind": "camera", "viewpoint": "behind" })
        } else if asked.contains("chase") {
            json!({ "kind": "map-3d", "viewpoint": "behind" })
        } else if asked.contains("cameras") && asked.contains("grid") {
            json!({ "kind": "camera", "cameraView": "grid" })
        } else {
            return Ok(None);
        };
        Ok(Some(vec![ProviderEvent::ToolCall {
            call_id: VIEW_OPEN.into(),
            name: "layout_open".into(),
            arguments: params.to_string(),
        }]))
    }
}

impl FakeProvider {
    /// Asked for airspeed on a rover (S73): offer to suggest it; told to
    /// suggest it, write the card and say it waits for them.
    /// A bug told of is filed without asking (S294), and the answer goes on
    /// to what can be done now without announcing it.
    fn filing(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            if let Input::ToolOutput { call_id, output } = item
                && call_id == FILE
            {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = answer["message"].as_str().map_or_else(
                    || {
                        "Until it's fixed, open Controllers and map the throttle again after a restart."
                            .to_owned()
                    },
                    |why| format!("I could not file it: {why}"),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(match asked {
            Some(text) if text.contains("throttle") && text.contains("restart") => {
                Some(vec![ProviderEvent::ToolCall {
                    call_id: FILE.into(),
                    name: "feedback_file".into(),
                    arguments: json!({
                        "kind": "problem",
                        "title": "Throttle mapping lost after restart",
                        "text": "The controller's throttle mapping is gone after every restart of UXDuck, so it has to be mapped again each time."
                    })
                    .to_string(),
                }])
            }
            _ => None,
        })
    }

    fn suggestion(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            if let Input::ToolOutput { call_id, output } = item
                && call_id == SUGGEST
            {
                let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
                let text = answer["message"].as_str().map_or_else(
                    || {
                        "Here it is: read it, change anything, and send it if you want to."
                            .to_owned()
                    },
                    |why| format!("I could not write it up: {why}"),
                );
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(match asked {
            Some(text) if text.contains("suggest it") => Some(vec![ProviderEvent::ToolCall {
                call_id: SUGGEST.into(),
                name: "feedback_suggest".into(),
                arguments: json!({
                    "title": "Airspeed for rovers",
                    "text": "I want to see airspeed in a rover's Telemetry, like a plane's.\nWhy: wind matters to my rover in the open."
                })
                .to_string(),
            }]),
            Some(text) if text.contains("airspeed") && text.contains("rover") => {
                Some(vec![ProviderEvent::TextDelta(
                    "UXDuck does not show airspeed for rovers yet. Would you like me to suggest it to the UXDuck team?".into(),
                )])
            }
            _ => None,
        })
    }
}

impl FakeProvider {
    /// Asked to disconnect a vehicle (FB-395): list the links and turn the
    /// first one that is on off, which waits for the person, and say how it
    /// went. Asked to reconnect, the first one that is off is turned on.
    /// Both are found with `tool_search`, so each runs through `tool_call`.
    fn links(input: &[Input]) -> Result<Option<Vec<ProviderEvent>>, String> {
        for item in input {
            let Input::ToolOutput { call_id, output } = item else {
                continue;
            };
            let answer: Value = serde_json::from_str(output).map_err(|e| e.to_string())?;
            let off = call_id == LINKS_OFF;
            if off || call_id == LINKS_ON {
                let Some(link) = answer["links"].as_array().and_then(|links| {
                    links.iter().find(|l| {
                        let disabled = l["status"] == "disabled";
                        l["kind"]["type"] != "simulator" && if off { !disabled } else { disabled }
                    })
                }) else {
                    return Ok(Some(vec![ProviderEvent::TextDelta(
                        if off {
                            "No link is on, so there is nothing to disconnect."
                        } else {
                            "No link is off, so there is nothing to reconnect."
                        }
                        .into(),
                    )]));
                };
                return Ok(Some(vec![ProviderEvent::ToolCall {
                    call_id: if off { LINK_OFF } else { LINK_ON }.into(),
                    name: TOOL_CALL_NAME.into(),
                    arguments: json!({
                        "name": if off { "link_disable" } else { "link_enable" },
                        "params": { "id": link["id"] }
                    })
                    .to_string(),
                }]));
            }
            if call_id == LINK_OFF || call_id == LINK_ON {
                let name = answer["name"].as_str().unwrap_or("The link");
                let text = match answer["message"].as_str() {
                    Some(why) => why.to_owned(),
                    None if call_id == LINK_OFF => format!(
                        "{name} is off. Its vehicles are disconnected until you ask me to turn it on again."
                    ),
                    None => format!("{name} is on again."),
                };
                return Ok(Some(vec![ProviderEvent::TextDelta(text)]));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        Ok(asked.and_then(|text| {
            let call_id = if text.contains("reconnect") || text.contains("turn on the link") {
                LINKS_ON
            } else if text.contains("disconnect") || text.contains("turn off the link") {
                LINKS_OFF
            } else {
                return None;
            };
            Some(vec![ProviderEvent::ToolCall {
                call_id: call_id.into(),
                name: "link_list".into(),
                arguments: "{}".into(),
            }])
        }))
    }
}

impl FakeProvider {
    /// Asked why it wobbles (S333): read the vehicle's tuning, open Tuning
    /// at the axis that oscillates and propose its rate P back at its
    /// default, which a person approves.
    fn tuning(input: &[Input]) -> Option<Vec<ProviderEvent>> {
        let outputs: Vec<(&str, Value)> = input
            .iter()
            .filter_map(|item| match item {
                Input::ToolOutput { call_id, output } => Some((
                    call_id.as_str(),
                    serde_json::from_str(output).unwrap_or(Value::Null),
                )),
                Input::UserText(_) => None,
            })
            .collect();
        if let Some((call_id, answer)) = outputs
            .iter()
            .find(|(call_id, _)| call_id.starts_with(TUNING_SET))
        {
            let said = &call_id[TUNING_SET.len()..];
            let opened = outputs
                .iter()
                .any(|(id, open)| *id == TUNING_OPEN && open.get("message").is_none());
            let text = match answer["message"].as_str() {
                Some(why) => format!("{said} I could not propose the change: {why}"),
                None if opened => {
                    format!(
                        "{said} Tuning is open at that axis. Approve the change to put it back."
                    )
                }
                None => format!("{said} Approve the change to put it back."),
            };
            return Some(vec![ProviderEvent::TextDelta(text)]);
        }
        for (call_id, answer) in &outputs {
            if *call_id == TUNING_LIST {
                let Some(id) = answer["vehicles"][0]["id"].as_str() else {
                    return Some(vec![ProviderEvent::TextDelta(
                        "There is no vehicle to look at.".into(),
                    )]);
                };
                return Some(vec![ProviderEvent::ToolCall {
                    call_id: TUNING_STATE.into(),
                    name: TOOL_CALL_NAME.into(),
                    arguments: json!({ "name": "tuning_state", "params": { "vehicleId": id } })
                        .to_string(),
                }]);
            }
            if *call_id == TUNING_STATE {
                return Some(tuning_proposal(answer));
            }
        }
        let asked = input.iter().rev().find_map(|item| match item {
            Input::UserText(text) => Some(text.to_lowercase()),
            Input::ToolOutput { .. } => None,
        });
        asked.is_some_and(|text| text.contains("wobble")).then(|| {
            vec![ProviderEvent::ToolCall {
                call_id: TUNING_LIST.into(),
                name: "vehicle_list".into(),
                arguments: "{}".into(),
            }]
        })
    }
}

/// From a vehicle's tuning: the axis oscillating and its rate P, opened in
/// Tuning and put back at its default for a person to approve.
fn tuning_proposal(state: &Value) -> Vec<ProviderEvent> {
    let say = |text: String| vec![ProviderEvent::TextDelta(text)];
    let Some(flown) = state["flying"].as_array().and_then(|axes| {
        axes.iter()
            .find(|a| a["summary"]["verdict"] == "oscillating")
    }) else {
        return say(
            "No axis oscillated in the last minute it flew: open Tuning, fly it in Loiter and ask again.".into(),
        );
    };
    let axis = flown["axis"].as_str().unwrap_or("roll");
    let named = format!("{}{}", axis[..1].to_uppercase(), &axis[1..]);
    let hz = flown["summary"]["oscillationHz"]
        .as_f64()
        .unwrap_or_default();
    let p = state["controllers"][0]["rates"]
        .as_array()
        .and_then(|rates| rates.iter().find(|r| r["axis"] == axis))
        .and_then(|rate| rate["terms"].as_array()?.iter().find(|t| t["term"] == "p"))
        .map(|term| &term["param"]);
    let (Some(name), Some(value)) = (
        p.and_then(|p| p["name"].as_str()),
        p.and_then(|p| p["value"].as_f64()).map(single),
    ) else {
        return say(format!(
            "{named} is oscillating at about {hz:.0} Hz, and it has no rate P to change."
        ));
    };
    let said =
        format!("{named} is oscillating at about {hz:.0} Hz, with its rate P ({name}) at {value}");
    let Some(default) = p.and_then(|p| p["default"].as_f64()).map(single) else {
        return say(format!(
            "{said}. Its default is not known, so I propose nothing."
        ));
    };
    let said = format!("{said} against its default {default}.");
    vec![
        ProviderEvent::ToolCall {
            call_id: TUNING_OPEN.into(),
            name: "layout_open".into(),
            arguments: json!({ "kind": "tuning", "section": axis }).to_string(),
        },
        ProviderEvent::ToolCall {
            call_id: format!("{TUNING_SET}{said}"),
            name: "param_set".into(),
            arguments: json!({
                "vehicleId": state["vehicleId"],
                "name": name,
                "value": default,
                "reason": format!("{named} oscillating at about {hz:.0} Hz"),
            })
            .to_string(),
        },
    ]
}

/// A parameter's value as the vehicle keeps it, a 32-bit float, without
/// the digits widening it adds (0.135, not 0.13500000536441803).
#[allow(clippy::cast_possible_truncation)]
fn single(value: f64) -> f64 {
    (value as f32).to_string().parse().unwrap_or(value)
}

/// Tool call ids that carry a tuning question across turns (S333); the
/// proposal's words ride in the write's id.
/// Disconnecting and reconnecting a vehicle (FB-395).
const LINKS_OFF: &str = "call_links_off";
const LINKS_ON: &str = "call_links_on";
const LINK_OFF: &str = "call_link_off";
const LINK_ON: &str = "call_link_on";
const TUNING_LIST: &str = "call_tuning_list";
const TUNING_STATE: &str = "call_tuning_state";
const TUNING_OPEN: &str = "call_tuning_open";
const TUNING_SET: &str = "call_tuning_set:";

/// The tool call id of a suggestion card.
const SUGGEST: &str = "call_suggest";

/// The tool call id of a report the agent files by itself (S294).
const FILE: &str = "call_feedback_file";

/// Tool call ids for an attached file replayed or read (S246).
const REPLAY_FILE: &str = "call_replay_file";
const READ_FILE: &str = "call_read_file";
/// The tool call id of seeing an attached picture (FB-248).
const SEE_FILE: &str = "call_see_file";

/// Deferred tools run through this one.
const TOOL_CALL_NAME: &str = crate::tools::TOOL_CALL;

/// The tool call id of a request to show the instruments.
const INSTRUMENTS: &str = "call_instruments";

/// The tool call id of a request to chart vibration.
const CHART_OPEN: &str = "call_chart_open";
/// The tool call id of a tab asked for in a view (FB-329).
const VIEW_OPEN: &str = "call_view_open";
/// A named area's outline, and the survey planned from it (FB-177).
const SURVEY_AREA: &str = "call_survey_area";
const SURVEY_PLAN: &str = "call_survey_plan";

/// The script the fake agent drafts: the distance from home, and with
/// `warn` a notice once it is within 100 m.
fn home_script(warn: bool) -> String {
    let notice = if warn {
        r#"
    if (d < 100 && !warned.has(m.vehicleId)) {
      warned.add(m.vehicleId);
      notifications.push(notify(m.vehicleId, "warning", "Within 100 m of home"));
    }"#
    } else {
        ""
    };
    format!(
        r#"import type {{ Description, Effects, MessageBatch, PluginNotification, ProducedItem }} from "@uxduck/sdk";
import {{ notify, value }} from "@uxduck/sdk";

const home = new Map<string, [number, number]>();
const warned = new Set<string>();

function distance(a: [number, number], b: [number, number]): number {{
  const rad = (d: number) => (d * Math.PI) / 180;
  const h = Math.sin(rad(b[0] - a[0]) / 2) ** 2 +
    Math.cos(rad(a[0])) * Math.cos(rad(b[0])) * Math.sin(rad(b[1] - a[1]) / 2) ** 2;
  return 2 * 6371000 * Math.asin(Math.sqrt(h));
}}

export function describe(): Description {{
  return {{ panels: [{{ id: "home", title: "Distance from home", widgets: [
    {{ type: "value", item: "home.distance_m", label: "From home" }},
  ] }}] }};
}}

export function onMessages(batch: MessageBatch): Effects {{
  const items: ProducedItem[] = [];
  const notifications: PluginNotification[] = [];
  void warned;
  for (const m of batch.messages) {{
    const here: [number, number] = [(m.fields.lat as number) / 1e7, (m.fields.lon as number) / 1e7];
    const start = home.get(m.vehicleId) ?? here;
    home.set(m.vehicleId, start);
    const d = distance(start, here);
    items.push(value(m.vehicleId, "home.distance_m", "From home", "meter", d));{notice}
  }}
  return {{ items, notifications }};
}}
"#
    )
}

/// What a draft's test produced, for the operator.
fn tested_text(answer: &Value) -> String {
    let items: Vec<String> = answer["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            format!(
                "{} ({}) {:.0}",
                i["label"].as_str().unwrap_or(""),
                i["key"].as_str().unwrap_or(""),
                i["value"].as_f64().unwrap_or(0.0)
            )
        })
        .collect();
    format!(
        "I drafted it and tested it against the last {:.0} s: it produced {}{}. Say \"install it\" to add it.",
        answer["flightS"].as_f64().unwrap_or(0.0),
        if items.is_empty() {
            "nothing".to_owned()
        } else {
            items.join(", ")
        },
        answer["notifications"]
            .as_array()
            .filter(|n| !n.is_empty())
            .map_or_default(|n| format!(", and {} notice(s)", n.len()))
    )
}

/// Tool call ids that carry a plugin's writing across turns (S58).
const RUN: &str = "call_run";
const DRAFT: &str = "call_draft";
const DRAFT_TEST: &str = "call_draft_test";
const DRAFTS: &str = "call_drafts";
const INSTALL: &str = "call_install";

/// Tool call ids that carry a photo request across turns (S57).
const PHOTO_LIST: &str = "call_photo_list";
/// The tool call id of a look through a camera (FB-244).
const LOOK_CALL: &str = "call_look";
const PHOTO_SEARCH: &str = "call_photo_search:";
const PHOTO_CALL: &str = "call_photo_call:";

/// The tool call id of a history question.
const HISTORY: &str = "call_history";

/// Tool call ids that carry a parameter question across turns.
const PARAM_SEARCH: &str = "call_param_search";
const PARAM_GET: &str = "call_param_get";

/// Tool call ids that carry the intent across turns of a "land" request.
const LAND_LIST: &str = "call_land_list";
const LAND_SEND: &str = "call_land_send";

/// "Copter 3, a Quadrotor on Ardupilotmega 4.5.1, online".
fn describe(vehicle: &Value) -> String {
    let text = |key: &str| vehicle[key].as_str().unwrap_or("unknown");
    let firmware = vehicle["firmware"]
        .as_str()
        .map_or_default(|f| format!(" {f}"));
    format!(
        "{}, a {} on {}{firmware}, {}",
        text("name"),
        text("vehicleType"),
        text("autopilot"),
        text("presence")
    )
}

impl Provider for FakeProvider {
    fn wire(&self) -> Wire {
        Wire::OpenAi
    }

    fn respond(
        &self,
        request: ProviderRequest,
    ) -> BoxStream<'static, Result<ProviderEvent, ProviderError>> {
        let n = self.responses.fetch_add(1, Ordering::SeqCst) + 1;
        let answer = Self::told(&request.conversation)
            .map_or_else(|| Self::answer(&latest(&request.conversation)), Ok);
        let events = match answer {
            Ok(events) => events,
            Err(error) => {
                return stream::once(async move { Err(ProviderError::Refused(error)) }).boxed();
            }
        };
        // Split text into words so it streams, and give back the items a
        // real provider would, to replay.
        let mut chunks: Vec<ProviderEvent> = Vec::new();
        let mut output = Vec::new();
        for event in events {
            match event {
                ProviderEvent::TextDelta(text) => {
                    output.push(json!({ "role": "assistant", "content": text }));
                    chunks.extend(
                        text.split_inclusive(' ')
                            .map(|word| ProviderEvent::TextDelta(word.to_owned())),
                    );
                }
                ProviderEvent::ToolCall {
                    call_id,
                    name,
                    arguments,
                } => {
                    output.push(json!({
                        "type": "function_call", "call_id": call_id, "name": name, "arguments": arguments,
                    }));
                    chunks.push(ProviderEvent::ToolCall {
                        call_id,
                        name,
                        arguments,
                    });
                }
                other => chunks.push(other),
            }
        }
        chunks.push(ProviderEvent::Completed {
            response_id: format!("fake_resp_{n}"),
            output,
            usage: Usage::default(),
            usage_known: true,
            cut: false,
        });
        let sleep = self.sleep.clone();
        stream::iter(chunks)
            .then(move |event| {
                let sleep = sleep.clone();
                async move {
                    if let (Some((sleep, every)), ProviderEvent::TextDelta(_)) = (&sleep, &event) {
                        sleep(*every).await;
                    }
                    Ok(event)
                }
            })
            .boxed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked to disconnect the vehicle (FB-395), it lists the links, turns
    /// the one that is on off with `link_disable` and says why when refused.
    #[test]
    fn asked_to_disconnect_the_vehicle_it_turns_its_link_off() {
        let asked = [json!({ "role": "user", "content": "Disconnect the vehicle" })];
        let events = FakeProvider::answer(&latest(&asked)).unwrap();
        assert!(matches!(
            &events[..],
            [ProviderEvent::ToolCall { call_id, name, .. }]
                if call_id == LINKS_OFF && name == "link_list"
        ));
        let listed = [
            asked[0].clone(),
            json!({ "type": "function_call", "call_id": LINKS_OFF, "name": "link_list", "arguments": "{}" }),
            json!({ "type": "function_call_output", "call_id": LINKS_OFF, "output": json!({ "links": [
                { "id": "lk0", "status": "disabled", "kind": { "type": "serial" } },
                { "id": "lk1", "status": "up", "kind": { "type": "serial" } },
            ] }).to_string() }),
        ];
        let events = FakeProvider::answer(&latest(&listed)).unwrap();
        assert!(matches!(
            &events[..],
            [ProviderEvent::ToolCall { call_id, arguments, .. }]
                if call_id == LINK_OFF && arguments.contains("link_disable") && arguments.contains("lk1")
        ));
        let refused = [
            listed[0].clone(),
            json!({ "type": "function_call", "call_id": LINK_OFF, "name": "tool_call", "arguments": "{}" }),
            json!({ "type": "function_call_output", "call_id": LINK_OFF, "output": json!({ "message": "Rover is armed." }).to_string() }),
        ];
        let events = FakeProvider::answer(&latest(&refused)).unwrap();
        assert!(matches!(
            &events[..],
            [ProviderEvent::TextDelta(text)] if text == "Rover is armed."
        ));
    }

    #[test]
    fn asked_what_a_camera_shows_it_looks_and_reads_a_result_with_images() {
        let asked = [json!({ "role": "user", "content": "What does camera vs1 show?" })];
        let events = FakeProvider::answer(&latest(&asked)).unwrap();
        assert!(matches!(
            &events[..],
            [ProviderEvent::ToolCall { name, arguments, .. }]
                if name == "video_frame" && arguments.contains("vs1")
        ));
        let looked = [
            asked[0].clone(),
            json!({ "type": "function_call", "call_id": LOOK_CALL, "name": "video_frame", "arguments": "{}" }),
            json!({
                "type": "function_call_output",
                "call_id": LOOK_CALL,
                "output": [
                    { "type": "input_text", "text": "{\"frames\":[{}],\"shown\":\"The frames follow as images, in this order.\"}" },
                    { "type": "input_text", "text": "Image from Front at 14:02:07 UTC:" },
                    { "type": "input_image", "image_url": "data:image/jpeg;base64,/9j/AQ==" },
                ],
            }),
        ];
        let events = FakeProvider::answer(&latest(&looked)).unwrap();
        assert!(matches!(
            &events[..],
            [ProviderEvent::TextDelta(text)] if text == "I looked through the camera."
        ));
    }

    #[test]
    fn asked_to_trace_an_attached_picture_it_sees_it_and_says_where_it_is_or_asks_first() {
        let asked = [
            json!({ "role": "user", "content": "Trace this outline\n\nAttached by the operator:\n- The picture \"Map.png\", 120.0 KB, attachment `at1`: see it with tool_call attachment_image, giving it as `id`" }),
        ];
        let events = FakeProvider::answer(&latest(&asked)).unwrap();
        assert!(
            matches!(
                &events[..],
                [ProviderEvent::ToolCall { arguments, .. }]
                    if arguments.contains("attachment_image") && arguments.contains("at1")
            ),
            "{events:?}"
        );
        let seen = |result: Value| {
            let conversation = [
                asked[0].clone(),
                json!({ "type": "function_call", "call_id": SEE_FILE, "name": "tool_call", "arguments": "{}" }),
                json!({
                    "type": "function_call_output",
                    "call_id": SEE_FILE,
                    "output": [
                        { "type": "input_text", "text": result.to_string() },
                        { "type": "input_text", "text": "The attached picture \"Map.png\":" },
                        { "type": "input_image", "image_url": "data:image/jpeg;base64,/9j/AQ==" },
                    ],
                }),
            ];
            match &FakeProvider::answer(&latest(&conversation)).unwrap()[..] {
                [ProviderEvent::TextDelta(text)] => text.clone(),
                other => panic!("{other:?}"),
            }
        };
        let map = seen(
            json!({ "name": "Map.png", "width": 1024, "height": 640, "map": "This picture is UXDuck's flat map.\nIt shows from latitude -35.37 to -35.36." }),
        );
        assert_eq!(
            map,
            "I see Map.png at 1024 × 640. It is UXDuck's map. It shows from latitude -35.37 to -35.36."
        );
        let other = seen(
            json!({ "name": "sketch.png", "width": 640, "height": 400, "placement": "Ask first." }),
        );
        assert!(
            other.contains("please place or confirm its outline on the map"),
            "{other}"
        );
        let refused = seen(json!({ "error": "This chat's AI model can't take images." }));
        assert_eq!(
            refused,
            "I could not see the picture: This chat's AI model can't take images."
        );
    }

    #[test]
    fn a_named_survey_waits_for_its_outline_then_plans_from_it() {
        let asked = FakeProvider::answer(&[Input::UserText(
            "Plan a survey of Great Lawn, Manhattan at 40 m".into(),
        )])
        .unwrap();
        let [
            ProviderEvent::ToolCall {
                name, arguments, ..
            },
        ] = &asked[..]
        else {
            panic!("{asked:?}");
        };
        assert_eq!(name, TOOL_CALL_NAME);
        let arguments: Value = serde_json::from_str(arguments).unwrap();
        assert_eq!(
            arguments,
            json!({ "name": "place_area", "params": { "name": "Great Lawn, Manhattan" } })
        );
        let planned = FakeProvider::answer(&[Input::ToolOutput {
            call_id: SURVEY_AREA.into(),
            output: json!({ "area": { "id": "pa1", "name": "The Great Lawn", "corners": 215 } })
                .to_string(),
        }])
        .unwrap();
        let [ProviderEvent::ToolCall { arguments, .. }] = &planned[..] else {
            panic!("{planned:?}");
        };
        let arguments: Value = serde_json::from_str(arguments).unwrap();
        assert_eq!(arguments["name"], "plan_create");
        // The plan takes the confirmed outline by its id, never its points.
        assert_eq!(
            arguments["params"]["placeAreas"],
            json!({ "survey": "pa1" })
        );
        assert_eq!(
            arguments["params"]["body"]["patterns"][0]["shape"]["area"],
            json!([])
        );
        let refused = FakeProvider::answer(&[Input::ToolOutput {
            call_id: SURVEY_AREA.into(),
            output: json!({ "message": "The person said it is not the area." }).to_string(),
        }])
        .unwrap();
        assert!(
            matches!(&refused[..], [ProviderEvent::TextDelta(text)] if text.contains("not the area")),
            "{refused:?}"
        );
    }
}
