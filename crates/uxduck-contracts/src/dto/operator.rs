//! Operators on the wire (ADR-0005).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::telemetry::{AltitudeFrame, Unit};

/// The name of the operator the page makes for someone who has none, so
/// they never have to choose one (`DEFAULT_OPERATOR_NAME` in the web app).
/// A browser's work moving into an installed UXDuck that already has an
/// operator leaves this stand-in behind, or every move would add one.
pub const DEFAULT_OPERATOR_NAME: &str = "Operator";

/// The single units choice operators had before ADR-0036: now only a
/// summary of `quantityUnits` (metric when altitudes are in metres) for
/// apps that know only it. Show values by `quantityUnits`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum UnitSystem {
    Metric,
    Imperial,
}

/// Horizontal distances: short ones in the first unit, long ones in the
/// second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum DistanceUnit {
    /// Metres, then kilometres.
    Kilometers,
    /// Feet, then statute miles.
    Miles,
}

/// Altitudes and heights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AltitudeUnit {
    Meters,
    Feet,
}

/// Horizontal speeds: ground speed, airspeed, wind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SpeedUnit {
    MetersPerSecond,
    KilometersPerHour,
    Knots,
    MilesPerHour,
}

/// Climb and descent rates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum VerticalSpeedUnit {
    MetersPerSecond,
    FeetPerMinute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TemperatureUnit {
    Celsius,
    Fahrenheit,
}

/// The unit the operator reads each kind of quantity in (ADR-0036).
/// Presentation only: every value in a contract stays SI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct QuantityUnits {
    pub distance: DistanceUnit,
    pub altitude: AltitudeUnit,
    pub speed: SpeedUnit,
    pub vertical_speed: VerticalSpeedUnit,
    pub temperature: TemperatureUnit,
}

impl Default for QuantityUnits {
    fn default() -> Self {
        Self {
            distance: DistanceUnit::Kilometers,
            altitude: AltitudeUnit::Meters,
            speed: SpeedUnit::MetersPerSecond,
            vertical_speed: VerticalSpeedUnit::MetersPerSecond,
            temperature: TemperatureUnit::Celsius,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CoordinateFormat {
    Decimal,
    Dms,
    Mgrs,
    Utm,
}

/// The map an operator flies over: imagery, grey streets that follow the
/// theme, or terrain (hillshaded relief with contour lines).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Basemap {
    Imagery,
    Streets,
    Terrain,
}

/// What a tab shows: the focused vehicle's, or the pinned one's, unless it
/// follows no vehicle.
// Agents are sent these docs each turn, so they say what a tab is for. How
// the layout opens each, and the slices that made them, are noted below.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TabKind {
    /// The chat with its input. Closed by default and opened on request as
    /// the dock's left column; the one tab of its kind.
    Chat,
    /// Get started, one screen at a time, over the globe.
    // Opened in the drawer by default, or as a tab on request.
    Home,
    /// The vehicles on a flat map.
    Map,
    /// "3D map": the vehicles over terrain on a 3D globe.
    // Opened beside the map by the map's "3D" button, or from "+".
    // Layouts stored with a Map in 3D come back with a 3D map tab in its
    // place (kept out of the schema: agents are sent it each turn).
    #[serde(rename = "map-3d")]
    Map3d,
    /// A close view of the vehicle as a live model, without a map.
    VehicleView,
    /// Every vehicle with a position on a whole pixel globe.
    // The home view's pixel Earth as a tab of its own, centred, the chosen
    // vehicle faced. Pressing a vehicle chooses it; pressing a region sends
    // the map there.
    Globe,
    /// Readings, as tiles.
    // S65. Layouts stored with a `vehicle` tab come back with Telemetry and
    // Cockpit in its place.
    Telemetry,
    /// Cockpit: everything that acts on the vehicle.
    // S65.
    Control,
    /// The vehicle's own messages, every one, searchable.
    // S26.
    Messages,
    /// Files over MAVLink FTP.
    // S121.
    Files,
    /// Every vehicle and link.
    Vehicles,
    /// The vehicle's parameters.
    Parameters,
    /// The vehicle's mission.
    Mission,
    /// Gamepads: claims, targets and mappings.
    Controllers,
    /// "Instruments (classic)": as Mission Planner draws them.
    // S43.
    Instruments,
    /// "Instruments": speed, altitude and heading as numbers, a horizon,
    /// the flight path and a chip for each value outside its threshold.
    // S77.
    FlightDisplay,
    /// Notes and what UXDuck recorded.
    // S69.
    History,
    /// A real vehicle's video, or a simulated vehicle's 3D world.
    // S75, S38, S35. Layouts stored with a `3d` or `video` tab come back
    // with a Camera tab in its place.
    Camera,
    /// What to try first, for someone new: above the chat in the first-run
    /// layout, gone once closed.
    GetStarted,
    /// MAVLink traffic: the latest message of each type, both ways, with
    /// its rate and fields.
    Inspector,
    /// Follows no vehicle.
    // S87: the Settings page in the dock, from "+" or the page's "Open as
    // a tab".
    Settings,
    /// A plugin's panel. Follows a vehicle when its panel says so.
    // S101, S105: from "+", which panel is the tab's `panel`.
    Plugin,
    /// One telemetry item, large.
    // S105: which is the tab's `item`.
    Readout,
    /// Telemetry items over time.
    // S113: which, and over how long, is the tab's `chart`.
    Chart,
    /// Practice exercises.
    // S100, ADR-0024 X8.
    Practice,
    /// Follows no vehicle.
    // The Places page as a tab, from the page's "Open as a tab".
    Places,
    /// Follows no vehicle.
    // The Flights page as a tab.
    Flights,
    /// Every mission, not the vehicle's. Follows no vehicle.
    // The Missions page as a tab.
    Missions,
    /// The ground under a plan or a mission, with heights.
    // ADR-0029 P9.
    Profile,
    /// A rubber duck, turning: found only by typing "duck" in the command
    /// palette. Follows no vehicle.
    Duck,
    /// Other aircraft near the vehicles and their sources. Follows no
    /// vehicle.
    // S168, ADR-0034.
    Airspace,
    /// A row per procedure, such as calibrating the compasses.
    // S184, ADR-0037.
    Setup,
    /// The checklist with the other preflight checks.
    // S193, ADR-0038.
    Checklist,
    /// Feel, gains and snapshots.
    // S329.
    Tuning,
    /// A terminal on a companion computer. Follows no vehicle.
    // S423, ADR-0065 T6: which computer is the tab's `computer`. The page
    // that draws it opens the session, which ends with that page.
    Terminal,
}

/// One tab: what it shows and, when pinned, the vehicle it shows instead of
/// the selected one. Any number of tabs of a kind, the chat aside: there is
/// one chat, with the id `chat`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    /// Unique in the layout; up to 64 bytes.
    pub id: String,
    pub kind: TabKind,
    /// Pinned to this vehicle; none follows the selected vehicle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
    /// Unticked in the Layouts menu: kept in its place and not drawn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// The camera a Camera tab shows: a video source's id, or `3d` for a
    /// simulated vehicle's 3D world; none shows the vehicle's own. Up to 64
    /// bytes; dropped from other kinds of tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    /// How a Camera tab shows its vehicle's cameras; none chooses from how
    /// many there are and whether one was chosen. Dropped from other kinds
    /// of tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_view: Option<CameraView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_camera: Option<MapCameraOptions>,
    /// The panel a Plugin tab shows: `<plugin id>/<panel id>`, up to 64
    /// bytes; dropped from other kinds of tab (S101).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel: Option<String>,
    /// The item a Readout tab shows, such as `flight.air_s`, up to 64
    /// bytes; dropped from other kinds of tab (S105).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// An instruments tab draws over its vehicle's camera, the one its
    /// Camera tab would show (S93); dropped from other kinds of tab.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub camera_behind: bool,
    /// What a Chart tab draws (S113); dropped from other kinds of tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart: Option<ChartSpec>,
    /// The part a Tuning tab was last asked to show (S333); dropped from
    /// other kinds of tab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<TuningSection>,
    /// The companion computer a Terminal tab opens on: its id, up to 64
    /// bytes; dropped from other kinds of tab (S423).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub computer: Option<String>,
}

// A part of the Tuning tab; `roll`, `pitch` and `yaw` graph that axis. No
// doc comment: the agent's tools are sent with every turn, in 40 KB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TuningSection {
    Steps,
    Autotune,
    Roll,
    Pitch,
    Yaw,
    Feel,
    Gains,
}

/// How a Camera tab shows its vehicle's cameras (2026-10-30).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CameraView {
    /// One camera as large as the tab allows.
    Single,
    /// One camera large, the vehicle's others small under it.
    Focus,
    /// Every camera of the vehicle, the same size, fitted to the tab.
    Grid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct MapCameraOptions {
    pub viewpoint: MapViewpoint,
    pub following: bool,
    pub resume: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drag_to_pan: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MapViewpoint {
    Cockpit,
    Rear,
    Tail,
    Orbit,
    Behind,
    Below,
    Camera,
    Home,
    Above,
}

/// A Chart tab's series and time span (S113).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChartSpec {
    /// Any number, each item once.
    #[serde(default)]
    pub series: Vec<ChartSeries>,
    /// Seconds shown: 30, 60 or 300. None, or any other, is a minute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_s: Option<u16>,
}

/// One line on a chart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChartSeries {
    /// A telemetry item as a tile names it, such as `battery.voltage_v` or
    /// `mavlink.VFR_HUD.climb`; up to 64 bytes.
    pub item: String,
    /// Its slot, fixed when it was added: 0 to 7 are the eight series
    /// colours as solid lines, 8 to 15 the same dashed, then dotted, then
    /// dash and dot. Past 31 the looks repeat.
    #[serde(default)]
    pub colour: u8,
    /// Its line is not drawn.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
}

/// Which way a split lays out its children.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    /// Side by side.
    Row,
    /// One above the other.
    Column,
}

/// One part of the layout: a split into children, or a group of tabs with
/// one of them showing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum DockNode {
    Split {
        direction: Direction,
        children: Vec<DockChild>,
    },
    Group {
        tabs: Vec<Tab>,
        /// Index into `tabs`.
        active: usize,
    },
}

/// A child of a split and its share of the split, in thousandths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DockChild {
    pub size: u16,
    pub node: DockNode,
}

/// A named layout: any number of custom layouts plus the two built-in
/// views. A name of 1 to 40 characters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SavedLayout {
    pub id: String,
    pub name: String,
    pub dock: DockNode,
    /// Built-in view metadata, absent on a layout saved by the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<LayoutPreset>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutPresetKind {
    Simple,
    Advanced,
}

/// The version explicitly adopted, with its baseline for previews and resets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutPreset {
    pub kind: LayoutPresetKind,
    pub version: u32,
    pub base: DockNode,
}

/// Groups of tabs split in rows and columns, the chat one of the tabs.
/// Nothing floats over anything else. With the pane closed only the chat's
/// group shows. The daemon tidies what it is given: repeated tabs and empty
/// parts go, and the chat is put back if it is missing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub pane_open: bool,
    pub dock: DockNode,
    pub saved: Vec<SavedLayout>,
    /// Whether the person has moved, closed, added or hidden a tab; the
    /// daemon works it out from each change, and then never arranges the
    /// dock itself (S65).
    #[serde(default)]
    pub arranged: bool,
    /// Whether the dock opened on the flight layout for a first vehicle,
    /// which happens once. Set by the daemon.
    #[serde(default)]
    pub flight_opened: bool,
    /// The saved layout the person is on (S66): set by choosing or saving
    /// one, cleared by a reset, and dropped by the daemon when that layout
    /// is deleted. The dock may have changed since; the app compares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
}

/// The kinds of vehicle with their own default tiles (S65).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum VehicleClass {
    Plane,
    Copter,
    Airship,
    Rover,
    Boat,
    Sub,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RuleTest {
    Below,
    AtLeast,
    Equals,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RuleColour {
    Red,
    Amber,
    Green,
}

/// One colour rule; the first that matches fills the tile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ColourRule {
    pub test: RuleTest,
    pub value: f64,
    pub colour: RuleColour,
}

impl Eq for ColourRule {}

/// One tile of the Telemetry tab: a telemetry item, in the operator's units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    /// The telemetry item's key, such as `battery.remaining_pct`.
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<ColourRule>,
}

/// A telemetry layout (S65): the tiles a Telemetry tab shows. Any number,
/// of any number of tiles and rules. A name over 64 characters is refused,
/// never cut, and a tile's label is kept whole.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryLayout {
    pub id: String,
    pub name: String,
    /// The vehicle type it is the operator's own default for; none for one
    /// made to choose for particular vehicles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<VehicleClass>,
    pub tiles: Vec<Tile>,
}

/// A value the operator works out from telemetry with a formula (ADR-0056),
/// which UXDuck adds to every vehicle's telemetry as the item `key`. The
/// formula reads items by key in their contract units (`battery.voltage_v`
/// in volts, `speed.ground_mps` in m/s), with `+ - * / % ^`, comparisons
/// that are 1 or 0, brackets, `abs`, `min`, `max`, `avg`, `round(x, d)`,
/// `floor`, `ceil`, `sqrt`, `clamp(x, lo, hi)`, `if(test, a, b)` and
/// `param("NAME")` for a parameter, such as `speed.ground_mps * 3.6` in
/// km/h. It has no value while an item it reads has none. It cannot read
/// another calculated value. Try one with `telemetry/calculate` first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CalculatedItem {
    /// `custom.`, then up to 40 lowercase letters, digits and `_` ending in
    /// the unit's suffix (`custom.sag_v` for volts), or with no suffix for
    /// no unit or a count (`custom.power`). Kept when it is renamed.
    pub key: String,
    /// Its name, 1 to 48 characters, such as "Power".
    pub label: String,
    /// At most 400 characters, so that working it out cannot overrun the
    /// stack, reading at least one item.
    pub formula: String,
    /// The unit the formula's answer is in. One UXDuck knows is shown in
    /// the operator's units. `none` for anything else, with `unitText`.
    pub unit: Unit,
    /// A unit of the operator's own, up to 12 characters such as "km/h",
    /// shown as written and never converted. Only with `none` or `count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_text: Option<String>,
    /// How many decimals to show, 0 to 6; UXDuck's choice when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
}

/// The layout chosen for one vehicle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VehicleTelemetryChoice {
    pub vehicle_id: String,
    pub layout_id: String,
}

/// A group of parameters the operator tunes together, such as Hover tuning
/// (S74). A name of 1 to 40 characters, unique; any number of parameters,
/// each 1 to 16 characters of `A-Z`, `0-9` and `_`, in the order added.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ParameterGroup {
    pub name: String,
    pub parameters: Vec<String>,
}

/// A local named profile: preferences and layout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Operator {
    pub id: String,
    pub name: String,
    /// The old single units choice, a summary of `quantity_units` kept for
    /// older apps.
    pub units: UnitSystem,
    /// The unit for each kind of quantity (ADR-0036). An operator saved
    /// with only `units` has the ones that choice meant.
    #[serde(default)]
    pub quantity_units: QuantityUnits,
    pub coordinate_format: CoordinateFormat,
    /// The altitude the instruments show: above home unless chosen
    /// otherwise. Telemetry tiles name their own frame.
    #[serde(default)]
    pub altitude_frame: AltitudeFrame,
    pub layout: Layout,
    /// Whether place names typed in the input go to the geocoder.
    pub place_search: bool,
    pub basemap: Basemap,
    /// Shortcuts the operator changed. Actions not listed keep their default.
    pub shortcuts: Vec<ShortcutChange>,
    /// Actions whose confirmation the operator chose not to see again, by
    /// action id, such as `vehicle:take-off` (ADR-0020 A6).
    pub skipped_confirmations: Vec<String>,
    /// The operator's telemetry layouts (S65).
    #[serde(default)]
    pub telemetry_layouts: Vec<TelemetryLayout>,
    /// The layout chosen for each vehicle that has one.
    #[serde(default)]
    pub vehicle_telemetry: Vec<VehicleTelemetryChoice>,
    /// Values the operator works out from telemetry (ADR-0056), synced
    /// with them. UXDuck adds them to every vehicle's telemetry.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calculated_items: Vec<CalculatedItem>,
    /// Groups of parameters the operator tunes together, such as Hover
    /// tuning (S74), by name.
    #[serde(default)]
    pub parameter_groups: Vec<ParameterGroup>,
    /// MAVLink messages the operator pinned to the top of the inspector, as
    /// `received:HEARTBEAT` or `sent:COMMAND_LONG`.
    #[serde(default)]
    pub inspector_pinned: Vec<String>,
    /// The Cockpit tab's buttons per vehicle type, in the operator's order.
    /// A type not listed shows UXDuck's own.
    #[serde(default)]
    pub control_actions: Vec<ControlActions>,
    /// The marker that is this operator (ADR-0035 M12): "Distance from
    /// you" and the map's line to the selected vehicle measure from it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub me_marker_id: Option<String>,
    /// The language the operator reads UXDuck in (ADR-0071 L3): a language
    /// tag such as `de` or `nb-NO`. `null` until they choose one, when an
    /// app speaks the first of its browser's languages that it has, else
    /// English. An app that does not have the language says so and speaks
    /// English. What UXDuck sends over the API stays English.
    ///
    /// Always sent, `null` included, so an app knows that none is chosen
    /// from a UXDuck that predates languages, which sends nothing and
    /// leaves the app's own display document to say. It has no default in
    /// the schema for the same reason: a client must not read none chosen
    /// into an operator that said nothing.
    pub language: Option<String>,
    /// The operator's display settings as the app writes them (C1): a JSON
    /// document (`uxduck.operator-display/1`) with their display
    /// preferences and saved layouts, synced with the operator. None until
    /// the app first writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// What each of the operator's computers and browsers last had on
    /// screen, as the app writes it (`uxduck.operator-arrangements/1`),
    /// synced with the operator. None until the app first writes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangements: Option<String>,
    /// The verified account this operator last signed in as, recorded by
    /// UXDuck; read only. Switching to an operator of the account already
    /// signed in keeps the sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    /// The mapping this operator uses with each controller on each vehicle,
    /// recorded when they claim one with it or choose one with
    /// `controller/chooseMapping`; read only here. A claim without a
    /// mapping uses theirs for the vehicle, else the one they chose last for
    /// the controller, else the one the controller last used. A held
    /// controller moving to a vehicle with one of its own switches to it.
    #[serde(default)]
    pub controller_mappings: Vec<ControllerMapping>,
    /// The Terms of Service this operator last agreed to on this computer
    /// (ADR-0047); read only, recorded by `terms/accept`. UXDuck arms a
    /// real vehicle for them only while it is the current version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terms: Option<TermsAcceptance>,
    /// Bumped on every change. Send it back as `expectedVersion` when editing.
    #[schemars(schema_with = "crate::safe::integer")]
    pub version: u64,
}

/// An operator's agreement to the Terms of Service (ADR-0047).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TermsAcceptance {
    /// The terms version they agreed to, such as `2026-11-03`.
    pub version: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub accepted_at_ms: u64,
    /// The account signed in on this computer when they agreed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
}

/// Where a person agreed to the terms, kept with the account's record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum TermsContext {
    /// Before UXDuck armed a real vehicle for them.
    RealVehicle,
    /// Asked once of a signed-in account whose agreement is not current.
    Account,
}

/// The connection's operator agrees to the current Terms of Service, which
/// they were shown (ADR-0047). Only a person's interface may send it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TermsAcceptParams {
    /// The version they read; anything but the current one is refused.
    pub version: String,
    pub context: TermsContext,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorListResult {
    pub operators: Vec<Operator>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorCreateParams {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<UnitSystem>,
    /// The unit for each quantity; wins over `units` when both are given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_units: Option<QuantityUnits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate_format: Option<CoordinateFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_frame: Option<AltitudeFrame>,
}

/// Changes the fields given. Refused with `version-conflict` unless
/// `expectedVersion` is the current version.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorUpdateParams {
    pub id: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub expected_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Sets every quantity's unit to this system's (ADR-0036 U3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<UnitSystem>,
    /// The unit for each quantity; wins over `units` when both are given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_units: Option<QuantityUnits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coordinate_format: Option<CoordinateFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_frame: Option<AltitudeFrame>,
    /// The whole layout; panels change together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<Layout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_search: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basemap: Option<Basemap>,
    /// Every changed shortcut; replaces the ones saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<Vec<ShortcutChange>>,
    /// Every skipped confirmation; replaces the ones saved. Empty resets
    /// them all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_confirmations: Option<Vec<String>>,
    /// Every telemetry layout; replaces the ones saved (S65).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry_layouts: Option<Vec<TelemetryLayout>>,
    /// Every vehicle's chosen layout; replaces the ones saved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_telemetry: Option<Vec<VehicleTelemetryChoice>>,
    /// Every calculated value (ADR-0056); replaces the ones saved. A key
    /// another operator on this computer works out differently is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calculated_items: Option<Vec<CalculatedItem>>,
    /// Every parameter group; replaces the ones saved (S74).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parameter_groups: Option<Vec<ParameterGroup>>,
    /// Every pinned inspector message; replaces the ones saved. Each
    /// `received:` or `sent:` and a message name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inspector_pinned: Option<Vec<String>>,
    /// Every type's Cockpit tab buttons; replaces the ones saved. Each type
    /// once, by action id such as `vehicle:mode:guided`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_actions: Option<Vec<ControlActions>>,
    /// The operator's display document; replaces the one saved. A JSON
    /// object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// What each computer last had on screen; replaces the document saved.
    /// A JSON object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrangements: Option<String>,
    /// The marker that is this operator; `null` makes none.
    #[serde(
        default,
        deserialize_with = "crate::nullable::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub me_marker_id: Option<Option<String>>,
    /// The language the operator reads UXDuck in, as a language tag such
    /// as `de` or `nb-NO`; `null` makes it none chosen. A tag that is not
    /// well formed is refused. One this build of the app does not have is
    /// kept, and the app says so and speaks English.
    #[serde(
        default,
        deserialize_with = "crate::nullable::deserialize",
        skip_serializing_if = "Option::is_none"
    )]
    pub language: Option<Option<String>>,
}

/// The mapping an operator uses with one controller on one vehicle: by the
/// controller's id here, and its name, which finds the same kind of
/// controller on another computer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControllerMapping {
    pub controller_id: String,
    pub controller_name: String,
    /// The vehicle it is for. None for one chosen before any vehicle was,
    /// or before mappings were kept per vehicle: the one chosen last stands
    /// for a vehicle without its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
    pub mapping_id: String,
}

/// The Cockpit tab's buttons for one type of vehicle, in order, by action
/// id: `vehicle:arm` (arm or disarm), `vehicle:take-off`, `vehicle:rtl`,
/// `vehicle:land`, `vehicle:reboot` or `vehicle:mode:<mode in lower case>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ControlActions {
    pub class: VehicleClass,
    pub actions: Vec<String>,
    /// UXDuck's own buttons for the type when these were saved, so a
    /// default added later is shown and one taken away stays away. Absent
    /// for buttons saved before it was kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub known_defaults: Vec<String>,
}

/// One action's shortcut as the operator set it (ADR-0020 A4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShortcutChange {
    /// The action's id, such as `open-map`.
    pub action: String,
    /// A key such as `Alt+G`, or null where the operator cleared it.
    pub shortcut: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorRemoveParams {
    pub id: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub expected_version: u64,
}

/// Shows a tab of a kind in an operator's layout, as "+" does: the one
/// there, else a new one (S43). The operator is the chat's, else the one
/// given; with neither, the chat's window opens it in its own layout. A
/// tab given items is always a new one; one given only a vehicle shows the
/// tab of the kind already pinned to it, else a new one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutOpenParams {
    pub kind: TabKind,
    /// Pins the tab to this vehicle, only to show several vehicles at once.
    /// Leave it out: the tab then follows the selected vehicle, the chat's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
    /// What a `chart` (any number) or a `readout` (one) shows: `telemetry_get`
    /// keys, such as `vibration.x_mps2`. Without them it opens empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<TuningSection>,
    /// A saved plan to show on a `map` or `map-3d`, the map fitted to it
    /// (FB-178), without choosing a vehicle. It is shown read only until the
    /// person edits or hides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// The view a `map-3d` opens in, as its View menu: `behind` is Chase,
    /// `tail` Locked chase, `rear` Rear view, `below` Looking down,
    /// `camera` Drone camera, `home` From home, and `cockpit`, `orbit` and
    /// `above` are named as they are (FB-329).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewpoint: Option<MapViewpoint>,
    /// How a `camera` tab shows the vehicle's cameras (FB-329).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_view: Option<CameraView>,
    /// The chat asking; the agent's turns fill it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operator_id: Option<String>,
}

/// The operator whose layout now shows the tab; none when the chat's
/// window opens it in its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LayoutOpenResult {
    #[serde(default)]
    pub operator_id: Option<String>,
    pub kind: TabKind,
    /// What the new tab was given, as it will show it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chart: Option<ChartSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<TuningSection>,
    /// The plan shown on the map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewpoint: Option<MapViewpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_view: Option<CameraView>,
}

/// Which operator this connection acts as; journal entries name it.
/// `null` acts as nobody in particular.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientSetOperatorParams {
    pub operator_id: Option<String>,
}

/// Locally attributed activity; not inferred flight time or cloud ownership.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorProfileParams {
    pub id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OperatorProfile {
    pub operator: Operator,
    #[schemars(schema_with = "crate::safe::integer")]
    pub commands_requested: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub notes_written: u64,
    #[schemars(schema_with = "crate::safe::optional_integer")]
    pub last_active_us: Option<u64>,
}
