//! Daemon settings, storage and restarts on the wire (ADR-0007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ClosePolicy {
    KeepRunning,
    /// Quit after a short grace period, unless a keep-alive link or a
    /// headless job needs the daemon.
    Quit,
}

/// Whether the assistant sees through cameras.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AgentCameras {
    /// Each look is approved in the chat that asked for it.
    #[default]
    Ask,
    Always,
    Never,
}

/// What opening an autopilot log (`.bin` or `.ulg`) does (S457): Open a
/// log…, a file dropped on the window, or a file opened with UXDuck
/// Desktop. Settings › Logbook › "Opening an autopilot log".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AutopilotLogOpening {
    /// The Import dialog says what the log covers and asks.
    #[default]
    Ask,
    /// Imported into this computer's logs, then replayed with the flight
    /// it covers, else alone.
    Import,
    /// Opened as a replay where it is, without importing.
    Open,
}

/// What opening UXDuck from its app icon does; not MCP or login startup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LaunchAction {
    #[default]
    Window,
    Browser,
    MenuBar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StorageCategory {
    Tlogs,
    EventLog,
    Database,
    Backups,
    Logs,
    Plugins,
    Video,
    /// Downloaded simulator builds (S17, S18).
    Simulators,
    SimulatorLogs,
    SimulatorData,
    /// Parameter definition sets, downloaded and added (S67).
    Parameters,
    /// Copies of vehicles' files, by vehicle (S121).
    VehicleFiles,
    /// Optional demo footage, removed explicitly from the catalogue.
    DemoVideos,
}

/// Delete a category's files older than `days`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AutoDelete {
    pub category: StorageCategory,
    pub days: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PilotInputMethod {
    #[default]
    Automatic,
    ManualControl,
    RcChannelsOverride,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PilotInputSetting {
    pub vehicle_id: String,
    pub method: PilotInputMethod,
}

/// The daemon's settings; one entity, id `daemon`.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a choice the user makes"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    /// Absent on older daemons. This computer receives beta and stable releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_beta: Option<bool>,
    /// What happens when the last window closes, as set here or, when never
    /// set, on the command line.
    pub close_policy: ClosePolicy,
    /// Whether `closePolicy` was set here (otherwise it is the command
    /// line's).
    pub close_policy_set: bool,
    /// Age-based deletion policies; the simulator-log size budget is independent.
    pub auto_delete: Vec<AutoDelete>,
    /// Total simulator log budget in bytes; zero disables it. Absent on older hosts.
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator_log_max_bytes: Option<u64>,

    /// The desktop shell that registered itself; `uxduck open` starts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_path: Option<String>,
    /// Absent on older daemons, so a newer interface can ask for an update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_action: Option<LaunchAction>,
    /// Usage analytics (Settings > Data): on until switched off.
    pub usage_analytics: bool,
    /// Whether hosted chats may be kept to improve UXDuck AI. Off by default,
    /// independent of saving chats to the person's account.
    pub share_conversations: bool,
    /// Whether flight data may be shared, flight by flight.
    pub share_flight_data: bool,
    /// UDP ports UXDuck listens on for video besides its own (5600), added
    /// by hand.
    #[serde(default)]
    pub video_ports: Vec<u16>,
    /// When cameras are recorded.
    #[serde(default)]
    pub video_recording: crate::dto::video::RecordPolicy,
    /// How a camera that sends no IDR is re-encoded for live view.
    #[serde(default)]
    pub video_reencoder: crate::dto::video::Reencoder,
    /// Whether the assistant's `video/frame` may send a camera's pictures
    /// to its AI provider: asked each time, always, or never.
    #[serde(default)]
    pub agent_cameras: AgentCameras,
    /// The tray icon while UXDuck runs on a desktop.
    #[serde(default = "on")]
    pub show_in_menu_bar: bool,
    /// "Live sharing from this computer": while signed in, watch links can
    /// show its vehicles live while someone watches. Off, every link ends
    /// and nothing live leaves the computer.
    #[serde(default = "on")]
    pub live_sharing: bool,
    /// Legacy first selected network address (S97). Absent is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_address: Option<String>,
    /// All selected network addresses. Empty is off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_addresses: Vec<String>,
    /// Seconds a vehicle may go unsupervised before UXDuck stops its ground
    /// station heartbeat to it, so its own failsafe acts (S81).
    #[serde(default = "grace")]
    pub supervision_grace_s: u32,
    /// The MAVLink system id UXDuck sends as, 1 to 255; 255 by default. A
    /// vehicle's `SYSID_MYGCS` counts only this id's heartbeats.
    #[serde(default = "gcs_system_id")]
    pub gcs_system_id: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connection_order: Vec<String>,
    /// "Store flights and recordings in my account" (S82): off until the
    /// person turns it on.
    #[serde(default)]
    pub store_flights: bool,
    /// "Add every flight to my logbook" (C9).
    #[serde(default)]
    pub save_flights: bool,
    /// Uploads go on while a vehicle is armed (S82).
    #[serde(default = "on")]
    pub upload_while_armed: bool,
    /// A recording's segments go while it records; off, once it ends (S83).
    #[serde(default)]
    pub upload_video_while_flying: bool,
    /// "What to sync" (ADR-0046 B11): what goes with each synced flight.
    #[serde(default)]
    pub sync_content: SyncContent,
    /// "Wait for unmetered networks" (B12): telemetry logs and video wait
    /// while the connection is metered.
    #[serde(default = "on")]
    pub wait_for_unmetered: bool,
    /// "Add connections and cameras from your other computers" (FB-318): a
    /// connection or camera another computer of the account shares is added
    /// here when it first arrives. Off, it waits under From your account.
    #[serde(default = "on")]
    pub use_account_connections: bool,
    /// The answer to the Logbook's "Keep your flights in your account?"
    /// (B16), once on this computer; absent until answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_chosen: Option<SyncChosen>,
    /// "Save flights to" on this computer (S442), and the organisation it was
    /// chosen in. Absent, or for another organisation, the account's holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flights_to: Option<ChosenFlightsTo>,
    /// "Sync simulated flights" (B17), on a plan that takes them (B6).
    #[serde(default)]
    pub sync_simulated: bool,
    /// UXDuck opens at login (S108): as the system says when it was asked,
    /// else as last set here.
    #[serde(default)]
    pub start_at_login: bool,
    /// What the system says of opening at login, when UXDuck could ask it:
    /// on, off (perhaps switched off there), waiting for the person's OK in
    /// System Settings, or not possible here and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_item: Option<LoginItem>,
    /// A vehicle message this severe or more becomes a notification: 0
    /// emergency to 7 debug; 4, warnings, by default.
    #[serde(default = "warning")]
    pub message_notify_severity: u8,
    #[schemars(schema_with = "crate::safe::integer")]
    pub version: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pilot_input_methods: Vec<PilotInputSetting>,
    /// The last run's simulations start again when UXDuck starts; off, as
    /// it starts, they are removed.
    #[serde(default)]
    pub recreate_simulations: bool,
    /// Settings › Custom firmware › Simulator builds (S421, ADR-0044 F15):
    /// a person's own SITL executables on this computer, each named, in the
    /// order they were added. New simulation offers them. Empty when an
    /// older daemon left it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sim_builds: Vec<SimBuild>,
    /// Settings › Custom firmware › Physics models: a person's own JSON
    /// physics model files on this computer, each named, in the order they
    /// were added. New simulation offers them. Empty when an older daemon
    /// left it out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub physics_models: Vec<PhysicsModel>,
    /// Settings › Airspace (S174): traffic this near an armed vehicle,
    /// across, raises a warning. 2 km when an older daemon left it out.
    #[serde(default = "traffic_alert_m")]
    pub traffic_alert_m: u32,
    /// And this near up or down: 300 m when left out.
    #[serde(default = "traffic_alert_up_m")]
    pub traffic_alert_up_m: u32,
    /// Telemetry alarms: an armed vehicle with this share of its battery
    /// left or less raises "Battery low", as it does at the vehicle's own
    /// low-battery level. 0 is off; 20 when an older daemon left it out.
    #[serde(default = "battery_low_pct")]
    pub battery_low_pct: u8,
    /// And this share or less "Battery critical": 10 when left out.
    #[serde(default = "battery_critical_pct")]
    pub battery_critical_pct: u8,
    /// Settings › Controllers (S419): a controller that can rumble does,
    /// to confirm a hold and mark a refusal or a lost link. On when an
    /// older daemon left it out.
    #[serde(default = "controller_rumble")]
    pub controller_rumble: bool,
    /// Settings › Vehicles & connections (S297): a notice when a vehicle's
    /// companion computer runs an older UXDuck than this computer, once per
    /// version. On when an older daemon left it out.
    #[serde(default = "companion_update_notices")]
    pub companion_update_notices: bool,
    #[serde(default)]
    pub traffic_controls: TrafficControls,
    /// Settings › Terrain: the dataset the map reads and vehicles are
    /// answered from, unless one is chosen for a vehicle (S23).
    #[serde(default)]
    pub terrain_dataset: crate::dto::terrain::TerrainDataset,
    /// Datasets chosen for single vehicles (S119); the rest use the default.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vehicle_terrain_datasets: Vec<crate::dto::terrain::VehicleTerrainDataset>,
    /// Vehicles that never get terrain areas written to them (ADR-0051 A7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vehicles_without_terrain_areas: Vec<String>,
    /// Areas whose terrain is kept offline (S120), changed with
    /// `terrain/keepArea` and `terrain/removeArea`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terrain_areas: Vec<crate::dto::terrain::TerrainArea>,
    /// Settings › Logbook (S457): what opening a `.bin` or `.ulg` does.
    /// Ask when an older daemon left it out.
    #[serde(default)]
    pub autopilot_log_opening: AutopilotLogOpening,
    /// Settings › Logbook (S457): each imported log's original goes to the
    /// system Trash once its copy is checked. UXDuck Desktop moves it, on
    /// the computer the file is on. Off by default.
    #[serde(default)]
    pub trash_imported_logs: bool,
}

/// A setting with a stricter side (ADR-0068 M8, ADR-0013 P2, P3), which a
/// organisation's baseline or profile, or a computer's policy file, locks to that
/// side. Each is a switch whose stricter side is off: while it is locked
/// UXDuck holds it off and `settings/update` (`operator/update` for place
/// search) refuses turning it on. Every other setting can only have a
/// organisation's default.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum LockableSetting {
    /// [`Settings::usage_analytics`].
    UsageAnalytics,
    /// [`Settings::share_conversations`].
    ShareConversations,
    /// [`Settings::share_flight_data`].
    ShareFlightData,
    /// [`Settings::live_sharing`] (ADR-0048).
    LiveSharing,
    /// [`Settings::include_beta`].
    BetaReleases,
    /// Each operator's `placeSearch`.
    PlaceSearch,
}

/// A lockable setting as the protocol's `LOCKABLE_SETTINGS` and the
/// dashboard list it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LockableSettingInfo {
    pub id: LockableSetting,
    pub title: String,
    /// The field it locks: in [`Settings`], or in each operator.
    pub field: String,
    pub per_operator: bool,
    /// The side a lock holds it at.
    pub locked: bool,
}

impl LockableSetting {
    pub const ALL: [Self; 6] = [
        Self::UsageAnalytics,
        Self::ShareConversations,
        Self::ShareFlightData,
        Self::LiveSharing,
        Self::BetaReleases,
        Self::PlaceSearch,
    ];

    /// Its id in a policy file, the API's copy and `uxduck features`.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::UsageAnalytics => "usage-analytics",
            Self::ShareConversations => "share-conversations",
            Self::ShareFlightData => "share-flight-data",
            Self::LiveSharing => "live-sharing",
            Self::BetaReleases => "beta-releases",
            Self::PlaceSearch => "place-search",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::UsageAnalytics => "Usage analytics",
            Self::ShareConversations => "Sharing chats with UXDuck",
            Self::ShareFlightData => "Sharing flight data",
            Self::LiveSharing => "Live sharing from this computer",
            Self::BetaReleases => "Beta releases",
            Self::PlaceSearch => "Online place search",
        }
    }

    /// The field it locks, as the wire names it.
    #[must_use]
    pub const fn field(self) -> &'static str {
        match self {
            Self::UsageAnalytics => "usageAnalytics",
            Self::ShareConversations => "shareConversations",
            Self::ShareFlightData => "shareFlightData",
            Self::LiveSharing => "liveSharing",
            Self::BetaReleases => "includeBeta",
            Self::PlaceSearch => "placeSearch",
        }
    }

    /// Whether each operator has it, rather than the daemon's settings.
    #[must_use]
    pub const fn per_operator(self) -> bool {
        matches!(self, Self::PlaceSearch)
    }

    /// Its stricter side, which a lock holds it at.
    #[must_use]
    pub const fn stricter(self) -> bool {
        match self {
            Self::UsageAnalytics
            | Self::ShareConversations
            | Self::ShareFlightData
            | Self::LiveSharing
            | Self::BetaReleases
            | Self::PlaceSearch => false,
        }
    }

    #[must_use]
    pub fn info(self) -> LockableSettingInfo {
        LockableSettingInfo {
            id: self,
            title: self.title().to_owned(),
            field: self.field().to_owned(),
            per_operator: self.per_operator(),
            locked: self.stricter(),
        }
    }

    /// The setting with this id.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|setting| setting.id() == id)
    }
}

/// Every lockable setting: what `uxduck features` and the protocol's
/// `LOCKABLE_SETTINGS` list.
#[must_use]
pub fn lockable_settings() -> Vec<LockableSettingInfo> {
    LockableSetting::ALL
        .into_iter()
        .map(LockableSetting::info)
        .collect()
}

const fn on() -> bool {
    true
}

const fn grace() -> u32 {
    10
}

const fn gcs_system_id() -> u8 {
    255
}

const fn warning() -> u8 {
    4
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_beta: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_action: Option<LaunchAction>,
    /// Set one vehicle's pilot input method. Requires its controller released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pilot_input: Option<PilotInputSetting>,
    #[schemars(schema_with = "crate::safe::integer")]
    pub expected_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_policy: Option<ClosePolicy>,
    /// Replaces the whole list when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_delete: Option<Vec<AutoDelete>>,
    /// Total simulator log budget in bytes; zero disables it. Absent on older hosts.
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator_log_max_bytes: Option<u64>,

    /// The desktop shell registering itself; an empty string forgets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_analytics: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_conversations: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_flight_data: Option<bool>,
    /// Replaces the whole list when present. However many ports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_ports: Option<Vec<u16>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_recording: Option<crate::dto::video::RecordPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_reencoder: Option<crate::dto::video::Reencoder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_cameras: Option<AgentCameras>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_in_menu_bar: Option<bool>,
    /// Off ends this computer's watch links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_sharing: Option<bool>,
    /// One of this computer's addresses to also listen on, for phones and
    /// tablets on that network (S97); an empty string turns it off. Only
    /// from this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_address: Option<String>,
    /// Replaces the selected addresses; empty turns off all network listeners.
    /// Only from this computer. Cannot be combined with networkAddress.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_addresses: Option<Vec<String>>,
    /// 5 to 120.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervision_grace_s: Option<u32>,
    /// 1 to 255.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gcs_system_id: Option<u8>,
    /// Shared preference for all vehicles. Connections not listed follow in creation order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_flights: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_flights: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_while_armed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_video_while_flying: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_content: Option<SyncContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait_for_unmetered: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_account_connections: Option<bool>,
    /// The Logbook's question answered (ADR-0046 B16), by onboarding, an
    /// agent or MCP too: `automatic` turns on "Sync real flights
    /// automatically" (B8), `each` and `local` turn it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_chosen: Option<SyncChosen>,
    /// "Save flights to" (S442), for the account's organisation: flights that
    /// arm from now on. Refused for an account in none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flights_to: Option<FlightsTo>,
    /// "Sync simulated flights" (B17).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_simulated: Option<bool>,
    /// Registers UXDuck to start at login, or removes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at_login: Option<bool>,
    /// 0 to 7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_notify_severity: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recreate_simulations: Option<bool>,
    /// Replaces the whole list when present. However many builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sim_builds: Option<Vec<SimBuild>>,
    /// Replaces the whole list when present. However many models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physics_models: Option<Vec<PhysicsModel>>,
    /// 100 m to 20 km (S174).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_alert_m: Option<u32>,
    /// 30 m to 3 km (S174).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_alert_up_m: Option<u32>,
    /// 0 (off) to 90.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_low_pct: Option<u8>,
    /// 0 (off) to 90, below the low level when both are on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_critical_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_rumble: Option<bool>,
    /// What opening an autopilot log does (S457).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autopilot_log_opening: Option<AutopilotLogOpening>,
    /// Whether imported logs' originals go to the Trash (S457).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trash_imported_logs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_update_notices: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traffic_controls: Option<TrafficControls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain_dataset: Option<crate::dto::terrain::TerrainDataset>,
    /// Chooses one vehicle's dataset, or gives it back to the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_terrain: Option<crate::dto::terrain::VehicleTerrainDataset>,
    /// "Keep areas off this vehicle" on or off (ADR-0051 A7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_terrain_areas: Option<VehicleTerrainAreasChoice>,
}

/// Whether a vehicle gets terrain areas written to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VehicleTerrainAreasChoice {
    pub vehicle_id: String,
    /// Never writes areas to it while on.
    pub keep_off: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CategoryUsage {
    pub category: StorageCategory,
    #[schemars(schema_with = "crate::safe::integer")]
    pub bytes: u64,
    pub files: u32,
    /// Whether a policy may delete its old files.
    pub deletable: bool,
    /// Where its files are, as absolute paths: folders, or files in the
    /// data directory. Absent from older hosts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageRevealParams {
    /// Shows where this category keeps its files; absent shows the data
    /// directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<StorageCategory>,
    /// Shows a Log folder, by its id from `flights/found`, instead: one of
    /// QGroundControl's, Mission Planner's or a person's own. UXDuck
    /// Desktop only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_folder: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    pub data_dir: String,
    pub categories: Vec<CategoryUsage>,
    /// Native simulator logs, by simulation; absent on older hosts.
    #[serde(default)]
    pub simulator_logs: Vec<SimulatorLogUsage>,
    /// Free and total space on the data directory's disk, where known.
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_bytes: Option<u64>,
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<u64>,
    /// Flights waiting to be stored in the account (S82).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<UploadStatus>,
}

/// What is waiting to go to the account, and why it is not going, if it is not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UploadStatus {
    #[schemars(schema_with = "crate::safe::integer")]
    pub chunks: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What the account keeps of this person's, flights and recordings
    /// from all their computers, in bytes (S83); unknown until asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::safe::optional_integer")]
    pub stored_bytes: Option<u64>,
    /// What the account may keep, in bytes (ADR-0046 B4); unknown until asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::safe::optional_integer")]
    pub quota_bytes: Option<u64>,
    /// The account's camera and live recordings, in bytes, from all its
    /// computers; unknown until asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::safe::optional_integer")]
    pub video_bytes: Option<u64>,
    /// What the free plan keeps of video, apart from logs (ADR-0069 P2);
    /// none on a paid plan, where video counts against the quota.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "crate::safe::optional_integer")]
    pub video_quota_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<StoragePlan>,
    /// Whether camera recordings may go to the account (B4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_upload_video: Option<bool>,
    /// Whether simulated flights may be synced (B6).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub may_sync_simulated: Option<bool>,
    /// Why the account refused the last upload (B5); nothing more is sent
    /// until the plan or what it keeps changes, or someone signs in again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<SyncRefusal>,
    /// This computer's connection is metered (ADR-0046 B12), when the
    /// system says; telemetry logs and video wait while it is and "Wait
    /// for unmetered networks" is on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metered: Option<bool>,
}

/// What a synced flight takes to the account (ADR-0046 B11), each level
/// with everything before it.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum SyncContent {
    /// Its summary: times, height, modes, who flew.
    Summaries,
    /// Its telemetry log too.
    #[default]
    Logs,
    /// Its camera video too, on a plan that takes video.
    Video,
}

/// How this computer keeps its flights in the account (ADR-0046 B16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SyncChosen {
    /// "Sync automatically": each real flight as it ends.
    Automatic,
    /// "Choose each flight".
    Each,
    /// "Keep them on this computer".
    Local,
}

/// Where a person in an organisation saves their flights (S442).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FlightsTo {
    /// The organisation keeps them, also when the person leaves.
    Organization,
    /// Their own account.
    Personal,
}

/// "Save flights to" on this computer, in one organisation, by its id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChosenFlightsTo {
    pub organization: String,
    pub to: FlightsTo,
}

/// The account's storage plan (ADR-0046 B3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum StoragePlan {
    Free,
    Paid,
}

/// Why the account refused an upload (ADR-0046 B5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SyncRefusal {
    /// It would take the account past its quota.
    StorageFull,
    /// Video on a plan without it.
    Plan,
}

/// How often each of the daemon's tasks has woken since it started (S24),
/// so an idle daemon that is not idle can be traced to its cause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Wakeups {
    /// Microseconds since the Unix epoch when counting began.
    #[schemars(schema_with = "crate::safe::integer")]
    pub since_us: u64,
    /// Most first.
    pub tasks: Vec<TaskWakeups>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskWakeups {
    pub name: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub count: u64,
}

/// Which UXDuck answers and how it was built (S87): `daemon/about`, for the
/// About page and bug reports. The handshake is frozen, so build details
/// come here instead. UXDuck in the browser answers with its wasm build's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaemonAbout {
    /// Its version, as the handshake's `daemonVersion`.
    pub version: String,
    pub runs_in: crate::dto::initialize::RunsIn,
    pub protocol_version: u32,
    pub release_stage: crate::version::ReleaseStage,
    /// The commit it was built from, short; none when it was built outside
    /// a git checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// When it was built, as RFC 3339 in UTC; none when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
    /// The target it was built for, such as `aarch64-apple-darwin` or
    /// `wasm32-unknown-unknown`.
    pub target: String,
    /// Whether it is a development build (debug assertions on).
    #[serde(default)]
    pub dev: bool,
    /// Where it keeps its data; none in the browser, which keeps it in the
    /// page's storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_dir: Option<String>,
    /// The port it listens on for browsers; none in the browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Microseconds since it started.
    #[schemars(schema_with = "crate::safe::integer")]
    pub uptime_us: u64,
    /// Native Core usage, with owned simulation usage reported separately inside it.
    /// Absent in browser engines and older cores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_usage: Option<CoreProcessUsage>,
}

/// Native core's resident memory and interval CPU (100% is one core).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CoreProcessUsage {
    #[schemars(schema_with = "crate::safe::integer")]
    pub resident_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_core_count: Option<u32>,
    /// Absent until two samples, at least two seconds apart, are available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_window_ms: Option<u32>,
    /// Local native simulators owned by this core, including their guards and children.
    /// Absent in older cores; zero count means there are no native simulations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulations: Option<SimulationProcessUsage>,
}

/// Aggregate native simulation usage. Process identities never leave the host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulationProcessUsage {
    pub count: u32,
    #[schemars(schema_with = "crate::safe::integer")]
    pub resident_bytes: u64,
    /// Absent until every currently running process has an interval baseline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_window_ms: Option<u32>,
}

/// Restarts the daemon: a final checkpoint, then the same program starts
/// again in its place. Needs `confirm` while any vehicle is armed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaemonRestartParams {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirm: bool,
}

/// Opening UXDuck at login, as the system has it (S108, ADR-0025 D5).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginItem {
    pub state: LoginItemState,
    /// Why, in words: "Switched off in Task Manager › Startup apps.", or
    /// what makes it impossible.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LoginItemState {
    On,
    Off,
    /// macOS registered it but waits for the person to allow it in System
    /// Settings › General › Login Items.
    NeedsApproval,
    /// Not on this computer, such as a build not installed as an app.
    Unavailable,
}

/// Logs of one native simulation. Running simulations cannot be cleared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimulatorLogUsage {
    pub simulation_id: String,
    /// Its vehicle's name when still known to UXDuck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[schemars(schema_with = "crate::safe::integer")]
    pub bytes: u64,
    pub files: u32,
    pub running: bool,
}

const fn traffic_alert_m() -> u32 {
    2_000
}

const fn traffic_alert_up_m() -> u32 {
    300
}

const fn battery_low_pct() -> u8 {
    20
}

const fn battery_critical_pct() -> u8 {
    10
}

/// One of a person's own simulator builds (S421): its name and the path of
/// its executable on the computer running UXDuck. Kept, never run, until a
/// simulation starts from it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SimBuild {
    pub id: String,
    pub name: String,
    pub path: String,
}

/// One of a person's own physics models: its name and the path of its JSON
/// file on the computer running UXDuck. Kept as a path, never copied, until
/// a simulation starts with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PhysicsModel {
    pub id: String,
    pub name: String,
    pub path: String,
}

const fn controller_rumble() -> bool {
    true
}

const fn companion_update_notices() -> bool {
    true
}

/// Traffic choices are explicit and never depend on arming.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent operator-selected switches"
)]
pub struct TrafficControls {
    pub range_m: u32,
    pub limit_range: bool,
    pub height_m: u32,
    pub limit_height: bool,
    pub all_vehicles: bool,
    pub vehicle_ids: Vec<String>,
    pub device_location: bool,
    pub sites: Vec<TrafficSite>,
    pub always_label: bool,
    pub refresh_s: u32,
    pub alerts_enabled: bool,
}
impl Default for TrafficControls {
    fn default() -> Self {
        Self {
            range_m: 10_000,
            limit_range: true,
            height_m: 1_000,
            limit_height: true,
            all_vehicles: true,
            vehicle_ids: Vec::new(),
            device_location: false,
            sites: Vec::new(),
            always_label: false,
            refresh_s: 30,
            alerts_enabled: true,
        }
    }
}
/// A chosen fixed ground location; altitude is optional, in metres above sea level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrafficSite {
    pub id: String,
    pub name: String,
    pub latitude_e7: i32,
    pub longitude_e7: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<i32>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test")]
    use super::*;

    /// Each lockable setting is a switch on the wire, in the daemon's
    /// settings or each operator's, and declares its stricter side (M8).
    #[test]
    fn every_lockable_setting_names_a_switch_with_a_stricter_side() {
        let settings = serde_json::to_value(schemars::schema_for!(Settings)).unwrap();
        let operator =
            serde_json::to_value(schemars::schema_for!(crate::dto::operator::Operator)).unwrap();
        for setting in LockableSetting::ALL {
            let schema = if setting.per_operator() {
                &operator
            } else {
                &settings
            };
            let kind = &schema["properties"][setting.field()]["type"];
            let switch = kind == "boolean"
                || kind
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|k| k == "boolean"));
            assert!(
                switch,
                "{} names {}, not a switch",
                setting.id(),
                setting.field()
            );
            assert_eq!(LockableSetting::from_id(setting.id()), Some(setting));
            assert_eq!(serde_json::to_value(setting).unwrap(), setting.id());
            assert!(
                !setting.stricter(),
                "a lock never turns {} on",
                setting.id()
            );
        }
    }
}
