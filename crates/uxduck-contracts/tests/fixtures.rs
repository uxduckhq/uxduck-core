//! Every fixture deserialises into its DTO and serialises back to the same
//! JSON. The same files must pass the generated Valibot schemas
//! (`packages/protocol/src/fixtures.test.ts`).
//!
//! Names are `<method>.<part>[.<case>].json`, with `/` in the method written
//! as `_`: `request` is a `ClientRequest`, `notification` a
//! `ServerNotification` or `ClientNotification`, and `result` the method's
//! result type. Errors are `error.<kind>.json`, each an `ApiError`.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::needless_pass_by_value,
    reason = "test helpers"
)]

use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uxduck_contracts::dto::Empty;
use uxduck_contracts::dto::initialize::{
    Capability, ClientKind, InitializeParams, InitializeResult,
};
use uxduck_contracts::dto::link::{Link, SerialDetectResult, SerialListResult};
use uxduck_contracts::dto::operator::{Operator, OperatorListResult, OperatorProfile};
use uxduck_contracts::dto::pairing::{BootstrapToken, PairingListResult};
use uxduck_contracts::dto::state::StateSubscribeResult;
use uxduck_contracts::dto::telemetry::{TelemetrySubscribeResult, VehicleTelemetry};
use uxduck_contracts::dto::thread::{
    AgentConfig, Folder, Item, Thread, ThreadBulkResult, ThreadCancelParams,
};
use uxduck_contracts::dto::vehicle::{Vehicle, VehicleListResult};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::{ClientNotification, ClientRequest, ServerNotification};

fn dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn fixture(name: &str) -> Value {
    let path = dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn an_older_host_does_not_claim_survey_planning_support() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("surveyPlanning");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.survey_planning);
}

#[test]
fn an_older_host_does_not_claim_marker_shapes() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("markerShapes");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.marker_shapes);
}

#[test]
fn an_older_host_does_not_claim_raw_mission_numbers() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("rawMissionNumbers");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.raw_mission_numbers);
}

#[test]
fn an_older_host_does_not_claim_own_heights() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("ownHeights");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.own_heights);
}

#[test]
fn an_older_host_does_not_claim_terrain_polygons() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("terrainPolygons");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.terrain_polygons);
}

#[test]
fn an_older_host_does_not_claim_terrain_squares() {
    let mut value = fixture("initialize.result.json");
    value["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("terrainSquares");
    let hello: InitializeResult = serde_json::from_value(value).unwrap();
    assert!(!hello.capabilities.terrain_squares);
}

/// A page from before polygons (0.13 and earlier) keeps and sizes areas as
/// rectangles; they are refused, not kept as an area without corners.
#[test]
fn an_older_pages_rectangle_area_is_refused() {
    let rectangle = serde_json::json!({
        "name": "Snowdonia", "southDeg": 53.0, "westDeg": -4.3, "northDeg": 53.2, "eastDeg": -3.9,
    });
    for method in ["terrain/keepArea", "terrain/areaSize"] {
        let request = serde_json::json!({ "method": method, "params": rectangle });
        assert!(
            serde_json::from_value::<ClientRequest>(request).is_err(),
            "{method}"
        );
    }
}

#[test]
fn an_older_page_does_not_claim_marker_shapes() {
    let mut value = fixture("initialize.request.json");
    value["params"]["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("markerShapes");
    let hello: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(!hello.capabilities.marker_shapes);
}

#[test]
fn an_older_page_does_not_claim_replay_step_marks() {
    let mut value = fixture("initialize.request.json");
    value["params"]["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("replayStepMarks");
    let hello: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(!hello.capabilities.replay_step_marks);
}

#[test]
fn an_older_page_does_not_claim_to_show_shell_commands() {
    let mut value = fixture("initialize.request.json");
    let shows: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(shows.capabilities.shell_commands);
    value["params"]["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("shellCommands");
    let hello: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(!hello.capabilities.shell_commands);
}

/// So UXDuck sends it no `request/held`, which it would not act on.
#[test]
fn an_older_page_does_not_say_it_waits_for_held_requests() {
    let mut value = fixture("initialize.request.json");
    let waits: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(waits.capabilities.held_requests);
    value["params"]["capabilities"]
        .as_object_mut()
        .unwrap()
        .remove("heldRequests");
    let hello: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
    assert!(!hello.capabilities.held_requests);
}

#[test]
fn mission_read_and_replay_mark_capabilities_default_independently() {
    for mission in [None, Some(false), Some(true)] {
        for replay in [None, Some(false), Some(true)] {
            let mut value = fixture("initialize.request.json");
            let capabilities = value["params"]["capabilities"].as_object_mut().unwrap();
            for (name, flag) in [
                ("missionReadFloatBits", mission),
                ("replayStepMarks", replay),
            ] {
                capabilities.remove(name);
                if let Some(flag) = flag {
                    capabilities.insert(name.into(), flag.into());
                }
            }
            let hello: InitializeParams = serde_json::from_value(value["params"].clone()).unwrap();
            assert_eq!(
                hello.capabilities.mission_read_float_bits,
                mission == Some(true)
            );
            assert_eq!(hello.capabilities.replay_step_marks, replay == Some(true));
            let round_trip: InitializeParams =
                serde_json::from_value(serde_json::to_value(&hello).unwrap()).unwrap();
            assert_eq!(round_trip.capabilities, hello.capabilities);
        }
    }
}

#[test]
fn older_thread_contracts_do_not_claim_spoken_turn_support_or_item_cancellation() {
    let config: AgentConfig = serde_json::from_value(fixture("agent_config.result.json")).unwrap();
    assert!(!config.spoken_turns);
    let cancel: ThreadCancelParams =
        serde_json::from_value(fixture("thread_cancel.request.json")["params"].clone()).unwrap();
    assert!(cancel.item_id.is_none());
}

/// Deserialises, serialises and compares. A `.minimal` case omits optional
/// fields, which come back filled with their defaults, so it is compared after
/// one more round trip instead.
fn round_trip<T: DeserializeOwned + Serialize>(name: &str, json: &Value) {
    let value: T = serde_json::from_value(json.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    let back = serde_json::to_value(&value).unwrap_or_else(|e| panic!("{name}: {e}"));
    if name.contains(".minimal") {
        let again: T =
            serde_json::from_value(back.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            serde_json::to_value(&again).ok(),
            Some(back),
            "{name} does not survive a serde round trip"
        );
    } else {
        assert_eq!(&back, json, "{name} does not survive a serde round trip");
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per result type")]
fn check(name: &str) {
    let json = fixture(name);
    let mut parts = name.split('.');
    let (method, part) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    match (part, method) {
        ("request", _) => round_trip::<ClientRequest>(name, &json),
        ("notification", _) if json["method"] == "cancel" => {
            round_trip::<ClientNotification>(name, &json);
        }
        ("notification", _) => round_trip::<ServerNotification>(name, &json),
        (_, "error") => round_trip::<ApiError>(name, &json),
        ("result", "initialize") => round_trip::<InitializeResult>(name, &json),
        ("result", "pairing_list") => round_trip::<PairingListResult>(name, &json),
        ("result", "session_createBootstrap") => round_trip::<BootstrapToken>(name, &json),
        ("result", "folder_create" | "folder_update") => round_trip::<Folder>(name, &json),
        ("result", "thread_bulk") => round_trip::<ThreadBulkResult>(name, &json),
        ("result", "vehicle_list" | "vehicle_label") => {
            round_trip::<VehicleListResult>(name, &json);
        }
        ("result", "computer_cameras") => round_trip::<Vehicle>(name, &json),
        ("result", "computer_software") => {
            round_trip::<uxduck_contracts::dto::companion_software::ComputerSoftwareResult>(
                name, &json,
            );
        }
        ("result", "computer_installPlan") => {
            round_trip::<uxduck_contracts::dto::companion_software::InstallPlan>(name, &json);
        }
        (
            "result",
            "vehicle_get"
            | "vehicle_save"
            | "vehicle_size"
            | "vehicle_bookmarks"
            | "vehicle_dismiss"
            | "vehicle_traffic"
            | "vehicle_look"
            | "vehicle_colour"
            | "vehicle_simulated"
            | "vehicle_hide"
            | "vehicle_forgetConnection"
            | "vehicle_useConnection"
            | "vehicle_gripper"
            | "computer_add"
            | "computer_check"
            | "computer_connectivity"
            | "computer_install"
            | "computer_network"
            | "computer_remove"
            | "computer_rename"
            | "computer_route",
        ) => {
            round_trip::<Vehicle>(name, &json);
        }
        (
            "result",
            "link_add" | "link_enable" | "link_disable" | "link_update" | "link_setSigning"
            | "link_clearSigning",
        ) => {
            round_trip::<Link>(name, &json);
        }
        ("result", "link_signingKey") => {
            round_trip::<uxduck_contracts::dto::link::LinkSigningKey>(name, &json);
        }
        ("result", "serial_list") => round_trip::<SerialListResult>(name, &json),
        ("result", "serial_detectBaud") => round_trip::<SerialDetectResult>(name, &json),
        ("result", "vehicle_modelRead") => {
            round_trip::<uxduck_contracts::dto::vehicle::VehicleModelReadResult>(name, &json);
        }
        ("result", "gripper_status") => {
            round_trip::<uxduck_contracts::dto::gripper::GripperStatus>(name, &json);
        }
        ("result", "camera_list") => {
            round_trip::<uxduck_contracts::dto::camera::CameraListResult>(name, &json);
        }
        ("result", "camera_images") => {
            round_trip::<uxduck_contracts::dto::camera::CameraImagesResult>(name, &json);
        }
        ("result", "camera_settings" | "camera_definition_fetch") => {
            round_trip::<uxduck_contracts::dto::camera::CameraSettingsResult>(name, &json);
        }
        ("result", "gimbal_list") => {
            round_trip::<uxduck_contracts::dto::gimbal::GimbalListResult>(name, &json);
        }
        ("result", "terminal_open") => {
            round_trip::<uxduck_contracts::dto::terminal::TerminalOpenResult>(name, &json);
        }
        ("result", "computer_run") => {
            round_trip::<uxduck_contracts::dto::terminal::ComputerRunResult>(name, &json);
        }
        ("result", "computer_runs") => {
            round_trip::<uxduck_contracts::dto::terminal::ComputerRunsResult>(name, &json);
        }
        ("result", "computer_recordings") => {
            round_trip::<uxduck_contracts::dto::companion_cameras::ComputerRecordingsResult>(
                name, &json,
            );
        }
        // The last frame on a `/terminal` socket.
        ("result", "terminal_ended") => {
            round_trip::<uxduck_contracts::dto::terminal::TerminalEnded>(name, &json);
        }
        ("result", "link_list") => {
            round_trip::<uxduck_contracts::dto::link::LinkListResult>(name, &json);
        }
        ("result", "telemetry_calculate") => {
            round_trip::<uxduck_contracts::dto::telemetry::TelemetryCalculateResult>(name, &json);
        }
        ("result", "telemetry_window") => {
            round_trip::<uxduck_contracts::dto::telemetry_window::TelemetryWindowResult>(
                name, &json,
            );
        }
        ("result", "command_send" | "camera_command" | "gimbal_command") => {
            round_trip::<uxduck_contracts::dto::command::Receipt>(name, &json);
        }
        ("result", "command_list") => {
            round_trip::<uxduck_contracts::dto::command::CommandListResult>(name, &json);
        }
        ("result", "command_modes") => {
            round_trip::<uxduck_contracts::dto::command::ModeListResult>(name, &json);
        }
        ("result", "search_query") => {
            round_trip::<uxduck_contracts::dto::search::SearchResult>(name, &json);
        }
        ("result", "place_search") => {
            round_trip::<uxduck_contracts::dto::search::PlaceSearchResult>(name, &json);
        }
        ("result", "place_locate") => {
            round_trip::<uxduck_contracts::dto::search::PlaceLocateResult>(name, &json);
        }
        ("result", "place_area") => {
            round_trip::<uxduck_contracts::dto::search::PlaceAreaResult>(name, &json);
        }
        ("result", "place_areas") => {
            round_trip::<uxduck_contracts::dto::search::PlaceAreasResult>(name, &json);
        }
        ("result", "place_save" | "place_update") => {
            round_trip::<uxduck_contracts::dto::search::SavedPlace>(name, &json);
        }
        ("result", "marker_list") => {
            round_trip::<uxduck_contracts::dto::marker::MarkerListResult>(name, &json);
        }
        ("result", "marker_add" | "marker_update") => {
            round_trip::<uxduck_contracts::dto::marker::Marker>(name, &json);
        }
        (
            "result",
            "plan_get" | "plan_create" | "plan_update" | "plan_undo" | "plan_redo" | "plan_place"
            | "plan_acknowledge" | "sync_restore" | "plan_delete" | "plan_restore",
        ) => {
            round_trip::<uxduck_contracts::dto::plan::Plan>(name, &json);
        }
        ("result", "plan_list") => {
            round_trip::<uxduck_contracts::dto::plan::PlanListResult>(name, &json);
        }
        ("result", "plan_import") => {
            round_trip::<uxduck_contracts::dto::plan::PlanImportResult>(name, &json);
        }
        ("result", "plan_check") => {
            round_trip::<uxduck_contracts::dto::plan::PlanCheckResult>(name, &json);
        }
        ("result", "mission_restore") => {
            round_trip::<uxduck_contracts::dto::mission::MissionRestoreResult>(name, &json);
        }
        ("result", "mission_history") => {
            round_trip::<uxduck_contracts::dto::mission::MissionHistoryResult>(name, &json);
        }
        ("result", "plan_examples") => {
            round_trip::<uxduck_contracts::dto::plan::PlanExamplesResult>(name, &json);
        }
        ("result", "plan_upload") => {
            round_trip::<uxduck_contracts::dto::plan::PlanUploadResult>(name, &json);
        }
        ("result", "plan_simulate") => {
            round_trip::<uxduck_contracts::dto::operation::PlanSimulateResult>(name, &json);
        }
        ("result", "plan_simulateCheck") => {
            round_trip::<uxduck_contracts::dto::operation::PlanSimulateCheckResult>(name, &json);
        }
        ("result", "plan_export") => {
            round_trip::<uxduck_contracts::dto::plan::PlanExportResult>(name, &json);
        }
        ("result", "plugin_share" | "plugin_shared") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginShare>(name, &json);
        }
        ("result", "layout_open") => {
            round_trip::<uxduck_contracts::dto::operator::LayoutOpenResult>(name, &json);
        }
        ("result", "analytics_takeFlightTime") => {
            round_trip::<uxduck_contracts::dto::analytics::FlightTimeUsage>(name, &json);
        }
        ("result", "analytics_takeEngagement") => {
            round_trip::<uxduck_contracts::dto::analytics::EngagementUsage>(name, &json);
        }
        ("result", "analytics_engagedSimTime") => {
            round_trip::<uxduck_contracts::dto::analytics::EngagedSimTimeResult>(name, &json);
        }
        ("result", "vehicle_messages") => {
            round_trip::<uxduck_contracts::dto::messages::VehicleMessagesResult>(name, &json);
        }
        ("result", "update_status" | "update_check" | "update_install" | "update_later") => {
            round_trip::<uxduck_contracts::dto::update::AppUpdateStatus>(name, &json);
        }
        ("result", "tray_menu") => {
            round_trip::<uxduck_contracts::dto::tray::TrayMenu>(name, &json);
        }
        ("result", "daemon_stopPreview") => {
            round_trip::<uxduck_contracts::dto::app::StopPreview>(name, &json);
        }
        ("result", "app_open") => {
            round_trip::<uxduck_contracts::dto::app::AppOpenResult>(name, &json);
        }
        ("result", "desktopApp_status" | "desktopApp_choose" | "desktopApp_remove") => {
            round_trip::<uxduck_contracts::dto::app::DesktopAppStatus>(name, &json);
        }
        ("result", "app_focus") => {
            round_trip::<uxduck_contracts::dto::app::AppFocusResult>(name, &json);
        }
        ("result", "tray_activate") => {
            round_trip::<uxduck_contracts::dto::tray::TrayAction>(name, &json);
        }
        ("result", "feedback_screenshot") => {
            round_trip::<uxduck_contracts::dto::tray::FeedbackScreenshot>(name, &json);
        }
        ("result", "plugin_shares") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginSharesResult>(name, &json);
        }
        (
            "result",
            "plugin_install"
            | "plugin_allow"
            | "plugin_installShared"
            | "plugin_setEnabled"
            | "plugin_setChecksBlock",
        ) => {
            round_trip::<uxduck_contracts::dto::plugin::Plugin>(name, &json);
        }
        ("result", "plugin_draft") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginDraft>(name, &json);
        }
        ("result", "plugin_drafts") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginDraftsResult>(name, &json);
        }
        ("result", "plugin_test") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginTestResult>(name, &json);
        }
        ("result", "tool_search") => {
            round_trip::<uxduck_contracts::dto::plugin::ToolSearchResult>(name, &json);
        }
        ("result", "plugin_features") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginFeaturesResult>(name, &json);
        }
        ("result", "plugin_usage") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginUsageResult>(name, &json);
        }
        ("result", "plugin_items") => {
            round_trip::<uxduck_contracts::dto::plugin::PluginItemsResult>(name, &json);
        }
        ("result", "param_history") => {
            round_trip::<uxduck_contracts::dto::history::ParamHistoryResult>(name, &json);
        }
        ("result", "feedback_suggest") => {
            round_trip::<uxduck_contracts::dto::feedback::SuggestionCard>(name, &json);
        }
        ("result", "account_feedback") => {
            round_trip::<uxduck_contracts::dto::feedback::AccountFeedbackList>(name, &json);
        }
        ("result", "account_claimFeedback") => {
            round_trip::<uxduck_contracts::dto::feedback::ClaimFeedbackResult>(name, &json);
        }
        ("result", "feedback_file") => {
            round_trip::<uxduck_contracts::dto::feedback::FeedbackFiled>(name, &json);
        }
        ("result", "feedback_send" | "feedback_add") => {
            round_trip::<uxduck_contracts::dto::feedback::FeedbackSendResult>(name, &json);
        }
        ("bundle", "feedback") => {
            round_trip::<uxduck_contracts::dto::feedback::FeedbackBundle>(name, &json);
        }
        ("result", "settings_update" | "settings_get") => {
            round_trip::<uxduck_contracts::dto::settings::Settings>(name, &json);
        }
        ("result", "daemon_wakeups") => {
            round_trip::<uxduck_contracts::dto::settings::Wakeups>(name, &json);
        }
        (
            "result",
            "replay_open"
            | "replay_play"
            | "replay_pause"
            | "replay_restart"
            | "replay_speed"
            | "replay_seek"
            | "replay_close"
            | "replay_state"
            | "replay_save"
            | "replay_add"
            | "replay_nudge"
            | "replay_rename"
            | "replay_startTogether",
        ) => {
            round_trip::<uxduck_contracts::dto::replay::ReplayState>(name, &json);
        }
        ("result", "operation_list" | "operation_removeFlights") => {
            round_trip::<uxduck_contracts::dto::operation::OperationListResult>(name, &json);
        }
        ("result", "operation_create" | "operation_rename" | "operation_addFlights") => {
            round_trip::<uxduck_contracts::dto::operation::Operation>(name, &json);
        }
        ("result", "flights_found" | "flights_folder") => {
            round_trip::<uxduck_contracts::dto::replay::FoundFlightsResult>(name, &json);
        }
        ("result", "flight_addVideo" | "video_align") => {
            round_trip::<uxduck_contracts::dto::video::VideoRecording>(name, &json);
        }
        ("result", "flight_series") => {
            round_trip::<uxduck_contracts::dto::replay::FlightSeriesResult>(name, &json);
        }
        ("result", "replay_logFields") => {
            round_trip::<uxduck_contracts::dto::replay::ReplayLogFieldsResult>(name, &json);
        }
        ("result", "replay_motion") => {
            round_trip::<uxduck_contracts::dto::replay::ReplayMotionResult>(name, &json);
        }
        ("result", "logs_cards" | "logs_copyCard") => {
            round_trip::<uxduck_contracts::dto::replay::LogCardsResult>(name, &json);
        }
        ("result", "logs_inspect") => {
            round_trip::<uxduck_contracts::dto::replay::LogsInspectResult>(name, &json);
        }
        ("result", "logs_import") => {
            round_trip::<uxduck_contracts::dto::replay::LogsImportResult>(name, &json);
        }
        ("result", "traffic_status") => {
            round_trip::<uxduck_contracts::dto::traffic::TrafficStatus>(name, &json);
        }
        ("result", "location_status" | "location_start" | "location_stop") => {
            round_trip::<uxduck_contracts::dto::location::LocationStatus>(name, &json);
        }
        ("result", "interface_status" | "interface_check") => {
            round_trip::<uxduck_contracts::dto::interface::InterfaceStatus>(name, &json);
        }
        ("result", "features_get" | "client_preview") => {
            round_trip::<uxduck_contracts::dto::features::Features>(name, &json);
        }
        ("result", "account_preview") => {
            round_trip::<uxduck_contracts::dto::features::OrganizationPreview>(name, &json);
        }
        ("result", "daemon_about") => {
            round_trip::<uxduck_contracts::dto::settings::DaemonAbout>(name, &json);
        }
        ("result", "storage_usage" | "storage_clearSimulatorLogs") => {
            round_trip::<uxduck_contracts::dto::settings::StorageUsage>(name, &json);
        }
        (
            "result",
            "controller_claim"
            | "controller_setTarget"
            | "controller_takeOver"
            | "controller_keyboardStart",
        ) => {
            round_trip::<uxduck_contracts::dto::controller::Controller>(name, &json);
        }
        ("result", "controller_inputs") => {
            round_trip::<uxduck_contracts::dto::controller::ControllerInputsResult>(name, &json);
        }
        ("result", "mapping_update" | "mapping_create") => {
            round_trip::<uxduck_contracts::dto::controller::InputMapping>(name, &json);
        }
        ("result", "param_refresh") => {
            round_trip::<uxduck_contracts::dto::parameter::ParameterSet>(name, &json);
        }
        ("result", "param_set") => {
            round_trip::<uxduck_contracts::dto::parameter::ParamSetResult>(name, &json);
        }
        ("result", "param_definitions") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamDefinitionsResult>(
                name, &json,
            );
        }
        ("result", "param_definitions_list") => {
            round_trip::<uxduck_contracts::dto::param_definitions::DefinitionsListResult>(
                name, &json,
            );
        }
        ("result", "param_definitions_use") => {
            round_trip::<uxduck_contracts::dto::param_definitions::VehicleDefinitions>(name, &json);
        }
        ("result", "vehicle_history") => {
            round_trip::<uxduck_contracts::dto::history::VehicleHistoryResult>(name, &json);
        }
        ("result", "vehicle_addNote" | "vehicle_editNote" | "vehicle_deleteNote") => {
            round_trip::<uxduck_contracts::dto::history::HistoryEntry>(name, &json);
        }
        ("result", "video_devices") => {
            round_trip::<uxduck_contracts::dto::video::VideoDevicesResult>(name, &json);
        }
        ("result", "video_demos") => {
            round_trip::<uxduck_contracts::dto::video::VideoDemosResult>(name, &json);
        }
        ("result", "video_list") => {
            round_trip::<uxduck_contracts::dto::video::VideoListResult>(name, &json);
        }
        (
            "result",
            "video_assign"
            | "video_rename"
            | "video_track"
            | "video_addresses"
            | "video_internet"
            | "video_capture"
            | "video_capture_enable"
            | "video_enable"
            | "video_file"
            | "video_vehicleCamera"
            | "video_servedBy"
            | "video_recordWithOthers"
            | "video_recordWhere",
        ) => {
            round_trip::<uxduck_contracts::dto::video::VideoSource>(name, &json);
        }
        ("result", "find_start" | "find_vehicles") => {
            round_trip::<uxduck_contracts::dto::find::FindResult>(name, &json);
        }
        ("result", "video_frame") => {
            round_trip::<uxduck_contracts::dto::video::VideoFrameResult>(name, &json);
        }
        ("result", "video_photo") => {
            round_trip::<uxduck_contracts::dto::video::VideoPhoto>(name, &json);
        }
        ("result", "video_playback" | "video_photo_show") => {
            round_trip::<uxduck_contracts::dto::video::VideoPlaybackResult>(name, &json);
        }
        ("result", "video_photo_thumbnails") => {
            round_trip::<uxduck_contracts::dto::video::VideoPhotoThumbnailsResult>(name, &json);
        }
        ("result", "video_reveal" | "storage_reveal") => {
            round_trip::<uxduck_contracts::dto::video::VideoRevealResult>(name, &json);
        }
        ("result", "video_add") => {
            round_trip::<uxduck_contracts::dto::video::VideoAddResult>(name, &json);
        }
        ("result", "video_watch") => {
            round_trip::<uxduck_contracts::dto::video::VideoWatchResult>(name, &json);
        }
        ("result", "video_metadata_watch") => {
            round_trip::<uxduck_contracts::dto::video::VideoMetadataWatchResult>(name, &json);
        }
        ("result", "param_search") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamSearchResult>(name, &json);
        }
        ("result", "param_get") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamGetResult>(name, &json);
        }
        ("result", "param_list") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamListResult>(name, &json);
        }
        ("result", "flight_list") => {
            round_trip::<uxduck_contracts::dto::flight::FlightListResult>(name, &json);
        }
        ("result", "flight_keep" | "flight_end" | "flight_rename" | "flight_uploadLog") => {
            round_trip::<uxduck_contracts::dto::flight::Flight>(name, &json);
        }
        ("result", "flight_log") => {
            round_trip::<uxduck_contracts::dto::flight::FlightLogResult>(name, &json);
        }
        ("result", "flight_removal") => {
            round_trip::<uxduck_contracts::dto::flight::FlightRemovalResult>(name, &json);
        }
        ("result", "flight_offload") => {
            round_trip::<uxduck_contracts::dto::flight::FlightOffloadResult>(name, &json);
        }
        ("result", "param_sets") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamSetsResult>(name, &json);
        }
        ("result", "param_setSave" | "param_setRename") => {
            round_trip::<uxduck_contracts::dto::param_definitions::SavedParams>(name, &json);
        }
        ("result", "param_setApply") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamSetApplyResult>(
                name, &json,
            );
        }
        ("result", "param_setExport") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamSetExportResult>(
                name, &json,
            );
        }
        ("result", "tuning_response") => {
            round_trip::<uxduck_contracts::dto::tuning::TuningResponse>(name, &json);
        }
        ("result", "vehicle_connectionHistory") => {
            round_trip::<uxduck_contracts::dto::vehicle::VehicleConnectionHistory>(name, &json);
        }
        ("result", "tuning_live") => {
            round_trip::<uxduck_contracts::dto::tuning::TuningLiveResult>(name, &json);
        }
        ("result", "tuning_prepare") => {
            round_trip::<uxduck_contracts::dto::tuning::TuningPrepare>(name, &json);
        }
        ("result", "tuning_state") => {
            round_trip::<uxduck_contracts::dto::tuning::TuningState>(name, &json);
        }
        ("result", "param_diff") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamDiffResult>(name, &json);
        }
        ("result", "param_changes") => {
            round_trip::<uxduck_contracts::dto::param_definitions::ParamChangesResult>(name, &json);
        }
        ("result", "mavlink_inspect") => {
            round_trip::<uxduck_contracts::dto::inspect::MavlinkInspectResult>(name, &json);
        }
        ("result", "router_events") => {
            round_trip::<uxduck_contracts::dto::diagnostics::RouterEventsResult>(name, &json);
        }
        ("result", "link_diagnose") => {
            round_trip::<uxduck_contracts::dto::diagnostics::LinkDiagnoseResult>(name, &json);
        }
        ("result", "socket_inspect") => {
            round_trip::<uxduck_contracts::dto::diagnostics::SocketInspectResult>(name, &json);
        }
        ("result", "daemon_logs") => {
            round_trip::<uxduck_contracts::dto::diagnostics::DaemonLogsResult>(name, &json);
        }
        ("result", "mavlink_history") => {
            round_trip::<uxduck_contracts::dto::inspect::MavlinkHistoryResult>(name, &json);
        }
        ("result", "mavlink_dialects_list" | "mavlink_dialects_use") => {
            round_trip::<uxduck_contracts::dto::dialect::DialectsListResult>(name, &json);
        }
        ("result", "firmware_list") => {
            round_trip::<uxduck_contracts::dto::firmware_profile::FirmwareListResult>(name, &json);
        }
        ("result", "firmware_add" | "firmware_rename") => {
            round_trip::<uxduck_contracts::dto::firmware_profile::FirmwareProfile>(name, &json);
        }
        ("result", "mavlink_dialects_add" | "mavlink_dialects_bind") => {
            round_trip::<uxduck_contracts::dto::dialect::Dialect>(name, &json);
        }
        ("result", "param_definitions_add") => {
            round_trip::<uxduck_contracts::dto::param_definitions::OwnSet>(name, &json);
        }
        ("result", "mission_refresh") => {
            round_trip::<uxduck_contracts::dto::mission::Mission>(name, &json);
        }
        ("result", "mission_get") => {
            round_trip::<uxduck_contracts::dto::mission::MissionGetResult>(name, &json);
        }
        ("result", "mission_upload") => {
            round_trip::<uxduck_contracts::dto::mission::MissionUploadResult>(name, &json);
        }
        ("result", "client_displayList") => {
            round_trip::<uxduck_contracts::dto::client::DisplayClientsResult>(name, &json);
        }
        ("result", "client_displayPull") => {
            round_trip::<uxduck_contracts::dto::client::DisplaySnapshot>(name, &json);
        }
        ("result", "client_activity") => {
            round_trip::<uxduck_contracts::dto::client::ToolActivityResult>(name, &json);
        }
        ("result", "client_list") => {
            round_trip::<uxduck_contracts::dto::client::ClientListResult>(name, &json);
        }
        ("result", "network_status") => {
            round_trip::<uxduck_contracts::dto::network::NetworkStatus>(name, &json);
        }
        ("result", "client_setCapabilities") => {
            round_trip::<uxduck_contracts::dto::client::ClientRecord>(name, &json);
        }
        ("result", "approval_list") => {
            round_trip::<uxduck_contracts::dto::client::ApprovalListResult>(name, &json);
        }
        ("result", "approval_resolve") => {
            round_trip::<uxduck_contracts::dto::client::Approval>(name, &json);
        }
        ("result", "telemetry_subscribe") => round_trip::<TelemetrySubscribeResult>(name, &json),
        ("result", "telemetry_get") => round_trip::<VehicleTelemetry>(name, &json),
        ("result", "thread_create" | "thread_update") => round_trip::<Thread>(name, &json),
        ("result", "thread_send" | "thread_edit") => round_trip::<Item>(name, &json),
        ("result", "agent_config") => round_trip::<AgentConfig>(name, &json),
        ("result", "sim_binaries") => {
            round_trip::<uxduck_contracts::dto::sim::SimBinariesResult>(name, &json);
        }
        ("result", "sim_frames") => {
            round_trip::<uxduck_contracts::dto::sim::SimFramesResult>(name, &json);
        }
        ("result", "sim_inspect") => {
            round_trip::<uxduck_contracts::dto::sim::SimInspectResult>(name, &json);
        }
        ("result", "sim_inspectModel") => {
            round_trip::<uxduck_contracts::dto::sim::SimInspectModelResult>(name, &json);
        }
        ("result", "sim_ownBuild") => {
            round_trip::<uxduck_contracts::dto::sim::SimOwnBuildResult>(name, &json);
        }
        (
            "result",
            "sim_start" | "sim_restart" | "sim_pause" | "sim_update" | "sim_crash" | "sim_fault"
            | "snapshot_start",
        ) => {
            round_trip::<uxduck_contracts::dto::link::Link>(name, &json);
        }
        ("result", "sim_faults") => {
            round_trip::<uxduck_contracts::dto::sim::SimFaultsResult>(name, &json);
        }
        ("result", "sim_snapshot" | "snapshot_rename") => {
            round_trip::<uxduck_contracts::dto::sim::SimSnapshot>(name, &json);
        }
        ("result", "snapshot_list") => {
            round_trip::<uxduck_contracts::dto::sim::SnapshotListResult>(name, &json);
        }
        (
            "result",
            "account_get"
            | "account_verify"
            | "account_setUpdates"
            | "account_setUsername"
            | "account_setName"
            | "account_signOutSession"
            | "account_signOutOthers",
        ) => {
            round_trip::<uxduck_contracts::dto::account::AccountState>(name, &json);
        }
        ("result", "account_toolCredits") => {
            round_trip::<uxduck_contracts::dto::account::ToolCreditState>(name, &json);
        }
        ("result", "account_chatCredits") => {
            round_trip::<uxduck_contracts::dto::account::ChatCreditState>(name, &json);
        }
        ("result", "account_sessions") => {
            round_trip::<uxduck_contracts::dto::account::AccountSessions>(name, &json);
        }
        ("result", "account_flights") => {
            round_trip::<uxduck_contracts::dto::account::AccountFlights>(name, &json);
        }
        ("result", "share_list") => {
            round_trip::<uxduck_contracts::dto::share::ShareListResult>(name, &json);
        }
        ("result", "share_create" | "share_check" | "share_access" | "share_track") => {
            round_trip::<uxduck_contracts::dto::share::FlightShare>(name, &json);
        }
        ("result", "share_readTrack") => {
            round_trip::<uxduck_contracts::dto::share::ShareReadTrackResult>(name, &json);
        }
        ("result", "share_open") => {
            round_trip::<uxduck_contracts::dto::share::ShareOpenResult>(name, &json);
        }
        ("result", "share_revoke") => {
            round_trip::<uxduck_contracts::dto::share::ShareRevokeResult>(name, &json);
        }
        ("result", "account_recordings") => {
            round_trip::<uxduck_contracts::dto::account::AccountRecordings>(name, &json);
        }
        ("result", "account_deleteRecording" | "account_deleteOrganizationFlight") => {
            round_trip::<uxduck_contracts::dto::account::AccountRecordingDeleted>(name, &json);
        }
        ("result", "account_organizationFlights") => {
            round_trip::<uxduck_contracts::dto::account::OrganizationFlights>(name, &json);
        }
        ("result", "account_moveFlight") => {
            round_trip::<uxduck_contracts::dto::account::FlightMoved>(name, &json);
        }
        ("result", "account_versions") => {
            round_trip::<uxduck_contracts::dto::sync::AccountVersions>(name, &json);
        }
        ("result", "account_environment" | "account_setEnvironment") => {
            round_trip::<uxduck_contracts::dto::account::AccountEnvironmentState>(name, &json);
        }
        ("result", "thread_cancel") => {
            round_trip::<uxduck_contracts::dto::thread::ThreadCancelResult>(name, &json);
        }
        ("result", "thread_feedback") => {
            round_trip::<uxduck_contracts::dto::thread::ThreadFeedbackResult>(name, &json);
        }
        ("result", "attachment_begin") => {
            round_trip::<uxduck_contracts::dto::thread::AttachmentBeginResult>(name, &json);
        }
        ("result", "attachment_append") => {
            round_trip::<uxduck_contracts::dto::thread::AttachmentAppendResult>(name, &json);
        }
        ("result", "attachment_finish") => {
            round_trip::<uxduck_contracts::dto::thread::AttachedFile>(name, &json);
        }
        ("result", "attachment_read") => {
            round_trip::<uxduck_contracts::dto::thread::AttachmentReadResult>(name, &json);
        }
        ("result", "attachment_image") => {
            round_trip::<uxduck_contracts::dto::thread::AttachmentImageResult>(name, &json);
        }
        ("result", "files_list") => {
            round_trip::<uxduck_contracts::dto::files::FilesListResult>(name, &json);
        }
        ("result", "files_read") => {
            round_trip::<uxduck_contracts::dto::files::FilesReadResult>(name, &json);
        }
        (
            "result",
            "files_download" | "files_upload" | "files_pause" | "files_resume"
            | "computer_download",
        ) => {
            round_trip::<uxduck_contracts::dto::files::FileTransfer>(name, &json);
        }
        ("result", "files_save") => {
            round_trip::<uxduck_contracts::dto::files::FileSaveResult>(name, &json);
        }
        (
            "result",
            "preflight_state"
            | "preflight_configure"
            | "checklist_update"
            | "checklist_copy"
            | "checklist_tick"
            | "checklist_reset"
            | "checklist_finish"
            | "checklist_reopen",
        ) => {
            round_trip::<uxduck_contracts::dto::preflight::Preflight>(name, &json);
        }
        ("result", "checklist_runs") => {
            round_trip::<uxduck_contracts::dto::checklist::ChecklistRunsResult>(name, &json);
        }
        ("result", "checklist_export") => {
            round_trip::<uxduck_contracts::dto::checklist::ChecklistFile>(name, &json);
        }
        ("result", "setup_state") => {
            round_trip::<uxduck_contracts::dto::setup::SetupStateResult>(name, &json);
        }
        ("result", "setup_firmwareReleases") => {
            round_trip::<uxduck_contracts::dto::setup::SetupReleasesResult>(name, &json);
        }
        (
            "result",
            "setup_start" | "setup_cancel" | "setup_confirm" | "setup_spin" | "setup_firmware",
        ) => {
            round_trip::<uxduck_contracts::dto::setup::Setup>(name, &json);
        }
        ("result", "practice_list") => {
            round_trip::<uxduck_contracts::dto::practice::PracticeListResult>(name, &json);
        }
        ("result", "practice_start" | "practice_stop" | "practice_guide") => {
            round_trip::<uxduck_contracts::dto::practice::PracticeAttempt>(name, &json);
        }
        ("result", "practice_answer") => {
            round_trip::<uxduck_contracts::dto::practice::PracticeAnswerResult>(name, &json);
        }
        ("result", "terrain_at") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainAtResult>(name, &json);
        }
        ("result", "terrain_square") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainSquareResult>(name, &json);
        }
        ("result", "terrain_downloaded") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainDownloadedResult>(name, &json);
        }
        ("result", "terrain_check") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainCheckResult>(name, &json);
        }
        ("result", "terrain_status") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainStatusResult>(name, &json);
        }
        ("result", "terrain_vehicle" | "terrain_putArea") => {
            round_trip::<uxduck_contracts::dto::terrain::VehicleTerrainResult>(name, &json);
        }
        ("result", "terrain_areas") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainAreasResult>(name, &json);
        }
        ("result", "terrain_areaSize") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainAreaSize>(name, &json);
        }
        ("result", "terrain_keepArea") => {
            round_trip::<uxduck_contracts::dto::terrain::TerrainArea>(name, &json);
        }
        ("result", "practice_status") => {
            round_trip::<uxduck_contracts::dto::practice::PracticeStatusResult>(name, &json);
        }
        ("result", "watchLink_create") => {
            round_trip::<uxduck_contracts::dto::edge::WatchLinkCreateResult>(name, &json);
        }
        ("result", "watchLink_viewers") => {
            round_trip::<uxduck_contracts::dto::edge::WatchViewersResult>(name, &json);
        }
        ("result", "watchLink_list") => {
            round_trip::<uxduck_contracts::dto::edge::WatchLinkListResult>(name, &json);
        }
        ("result", "account_shared") => {
            round_trip::<uxduck_contracts::dto::account::SharedData>(name, &json);
        }
        ("result", "account_deleteShared") => {
            round_trip::<uxduck_contracts::dto::account::SharedDeleted>(name, &json);
        }
        ("result", "sync_get" | "sync_set" | "sync_activate") => {
            round_trip::<uxduck_contracts::dto::sync::SyncStatus>(name, &json);
        }
        ("result", "sim_catalogue") => {
            round_trip::<uxduck_contracts::dto::sim::SimCatalogueResult>(name, &json);
        }
        ("result", "sim_pictures") => {
            round_trip::<uxduck_contracts::dto::sim::SimPicturesResult>(name, &json);
        }
        ("result", "journal_import") => {
            round_trip::<uxduck_contracts::dto::journal::JournalImportResult>(name, &json);
        }
        ("result", "state_subscribe") => round_trip::<StateSubscribeResult>(name, &json),
        ("result", "operator_list") => round_trip::<OperatorListResult>(name, &json),
        ("result", "operator_profile") => round_trip::<OperatorProfile>(name, &json),
        ("result", "operator_create" | "operator_update" | "terms_accept") => {
            round_trip::<Operator>(name, &json);
        }
        (
            "result",
            "trace_subscribe"
            | "client_displayRegister"
            | "client_displayReply"
            | "pairing_approve"
            | "pairing_deny"
            | "operator_remove"
            | "client_setOperator"
            | "operator_switch"
            | "thread_queue"
            | "thread_retry"
            | "agent_connection"
            | "credentials_set"
            | "thread_delete"
            | "folder_delete"
            | "link_remove"
            | "controller_release"
            | "controller_navigate"
            | "controller_keyboardInput"
            | "controller_keyboardStop"
            | "gripper_hold"
            | "controller_forget"
            | "mapping_remove"
            | "controller_chooseMapping"
            | "daemon_restart"
            | "daemon_stop"
            | "client_visibility"
            | "desktopApp_download"
            | "place_remove"
            | "transfer_cancel"
            | "plugin_remove"
            | "plugin_command"
            | "client_select"
            | "client_forget"
            | "notification_acknowledge"
            | "notification_dismiss"
            | "analytics_track"
            | "analytics_feedback"
            | "analytics_activeTime"
            | "analytics_performance"
            | "analytics_alias"
            | "debug_panic"
            | "sim_stop"
            | "snapshot_delete"
            | "param_definitions_remove"
            | "param_setRemove"
            | "flight_remove"
            | "sim_download"
            | "sim_delete"
            | "account_signIn"
            | "account_signOut"
            | "vehicle_delete"
            | "video_unwatch"
            | "video_remove"
            | "video_record"
            | "video_recordAll"
            | "video_capture_settings"
            | "find_stop"
            | "plugin_unshare"
            | "watchLink_revoke"
            | "account_requestDeletion"
            | "account_setSource"
            | "files_remove"
            | "files_mkdir"
            | "files_rename"
            | "files_cancel"
            | "terrain_removeArea"
            | "tray_location"
            | "marker_remove"
            | "place_areaAnswer"
            | "marker_share"
            | "marker_unshare"
            | "mavlink_dialects_remove"
            | "firmware_remove"
            | "gimbal_watch"
            | "terminal_resize"
            | "terminal_close"
            | "serial_detectCancel",
        ) => {
            round_trip::<Empty>(name, &json);
        }
        _ => panic!("{name}: no DTO for this fixture; add it to check()"),
    }
}

#[test]
fn a_flight_share_cannot_choose_files_and_ground_time_is_opt_in() {
    let mut create = fixture("share_create.request.json");
    let ClientRequest::ShareCreate(params) = serde_json::from_value(create.clone()).unwrap() else {
        panic!("expected share/create")
    };
    assert!(!params.include_ground_log);
    create["params"]["paths"] = serde_json::json!(["/not/a/log"]);
    assert!(serde_json::from_value::<ClientRequest>(create).is_err());
}

#[test]
fn every_fixture_round_trips() {
    let mut names: Vec<String> = std::fs::read_dir(dir())
        .expect("fixtures directory")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| Path::new(name).extension().is_some_and(|ext| ext == "json"))
        .collect();
    names.sort();
    assert!(!names.is_empty());
    for name in &names {
        check(name);
    }
}

#[test]
fn every_method_has_a_request_and_a_result_fixture() {
    for method in ClientRequest::METHODS {
        let stem = method.replace('/', "_");
        for part in ["request", "result"] {
            let name = format!("{stem}.{part}.json");
            assert!(dir().join(&name).exists(), "missing fixture {name}");
        }
    }
}

#[test]
fn initialize_request_minimal_defaults_optional_capabilities() {
    let json = fixture("initialize.request.minimal.json");
    let ClientRequest::Initialize(params) = serde_json::from_value(json).expect("valid fixture")
    else {
        panic!("not initialize");
    };
    assert_eq!(params.client_info.kind, ClientKind::Agent);
    assert!(!params.capabilities.binary_channels);
    assert!(!params.capabilities.approvals);
    assert!(params.capabilities.opt_out_notifications.is_empty());
}

#[test]
fn initialize_result_grants_in_order() {
    let result: InitializeResult =
        serde_json::from_value(fixture("initialize.result.json")).expect("valid fixture");
    assert_eq!(
        result.granted,
        [
            Capability::Read,
            Capability::Control,
            Capability::Config,
            Capability::Approve,
            Capability::Location
        ]
    );
}

#[test]
fn unknown_method_is_rejected() {
    let json = serde_json::json!({ "method": "nope", "params": {} });
    assert!(serde_json::from_value::<ClientRequest>(json).is_err());
}

#[test]
fn methods_match_the_enum() {
    for method in ClientRequest::METHODS {
        let stem = method.replace('/', "_");
        let params = if dir().join(format!("{stem}.request.json")).exists() {
            fixture(&format!("{stem}.request.json"))["params"].clone()
        } else if method.starts_with("pairing/a") || method == "pairing/deny" {
            serde_json::json!({ "code": "123456" })
        } else if method == "initialize" {
            fixture("initialize.request.json")["params"].clone()
        } else {
            serde_json::json!({})
        };
        let parsed = serde_json::from_value::<ClientRequest>(
            serde_json::json!({ "method": method, "params": params }),
        );
        assert!(
            parsed.is_ok(),
            "{method} is listed in METHODS but not in the enum"
        );
    }
}

#[test]
fn update_required_error_fixture_carries_the_minimum() {
    let error: ApiError =
        serde_json::from_value(fixture("error.update-required.json")).expect("valid fixture");
    assert_eq!(error.kind(), ErrorKind::UpdateRequired);
    assert_eq!(error.code, ErrorKind::UpdateRequired.code());
}

/// Every telemetry item in the fixtures says its unit in its key (ADR-0006).
#[test]
fn telemetry_fixtures_name_their_units() {
    for entry in std::fs::read_dir(dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("telemetry_") {
            continue;
        }
        let json = fixture(&name);
        let mut items = Vec::new();
        collect_items(&json, &mut items);
        for item in items {
            let unit: uxduck_core::domain::telemetry::Unit =
                serde_json::from_value(item["unit"].clone()).unwrap();
            let key = item["key"].as_str().unwrap();
            assert!(
                uxduck_core::domain::telemetry::key_says_unit(key, unit),
                "{name}: {key} does not say {unit:?}"
            );
        }
    }
}

fn collect_items(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            if map.contains_key("key") && map.contains_key("unit") {
                out.push(value.clone());
            }
            for v in map.values() {
                collect_items(v, out);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| collect_items(v, out)),
        _ => {}
    }
}
