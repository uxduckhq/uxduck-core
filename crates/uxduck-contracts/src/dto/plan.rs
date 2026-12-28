//! Plans on the wire (ADR-0029): missions saved in UXDuck for a vehicle
//! type, with a fence and rally points. The shapes match
//! `uxduck_core::domain::plan` field for field; `convert::plan` moves
//! between them through serde and a test keeps them equal.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a plan is for. Helicopters plan as multicopters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanVehicleType {
    #[default]
    Multicopter,
    Plane,
    Vtol,
    Rover,
    Boat,
    Submarine,
    Blimp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanAutopilot {
    #[default]
    Ardupilot,
    Px4,
}

/// The plan's one frame: above terrain (`MAV_FRAME` 10), above home (3) or
/// above sea level (0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanFrame {
    #[default]
    AboveTerrain,
    AboveHome,
    AboveSeaLevel,
}

/// One item as `MISSION_ITEM_INT` carries it. A `null` parameter is sent
/// as NaN: "no change" or the autopilot's default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanItem {
    /// `MAV_CMD`.
    pub command: u16,
    /// `MAV_FRAME`.
    pub frame: u8,
    pub params: [Option<f64>; 4],
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    pub altitude_m: f64,
    pub autocontinue: bool,
    /// The pattern that made it (P11): made again from the pattern when the
    /// plan is saved. Edit the pattern, not these items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
}

/// A survey, corridor, orbit or landing kept as its shape (ADR-0029 P11).
/// It makes every item its settings ask for, never part of them. One that
/// would make more than 65,535, the most MAVLink counts in one mission, is
/// refused with the count.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanPattern {
    pub id: String,
    pub shape: PatternShape,
    /// The `MAV_FRAME` its heights are in, when that is not the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u8>,
    /// What `shape` and `frame` were when its items came with it, in a plan
    /// file another ground station saved. While they are the same, the items
    /// stay as they came, with that ground station's lanes, camera commands
    /// and heights. Once either changes UXDuck makes the items from the
    /// shape, and this goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_for: Option<KeptFor>,
}

/// What a pattern was when its items came with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeptFor {
    pub shape: PatternShape,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PatternShape {
    /// Lanes across an area, back and forth.
    #[serde(rename_all = "camelCase")]
    Survey {
        area: Vec<LatLon>,
        /// Between lanes: above 0, and used as given.
        spacing_m: f64,
        /// The lanes' bearing, clockwise from north.
        angle_deg: f64,
        turnaround_m: f64,
        altitude_m: f64,
        #[serde(default)]
        crosshatch: bool,
        /// Kept from the area's edge and from the plan's exclusion zones,
        /// which the lanes stop short of and the flight goes round.
        #[serde(default)]
        margin_m: f64,
        /// Where the first lane starts; as drawn when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start: Option<SurveyStart>,
        /// UXDuck picks the angle with the fewest lanes, then the shortest
        /// flight, and keeps it in `angleDeg`.
        #[serde(default)]
        shortest: bool,
        /// A photo every so many metres flown, from the first lane to the
        /// last, turns included: above 0. None are taken when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        photo_every_m: Option<f64>,
    },
    /// Lanes along a line, `widthM` wide in all.
    #[serde(rename_all = "camelCase")]
    Corridor {
        line: Vec<LatLon>,
        width_m: f64,
        /// Between lanes: above 0, and used as given.
        spacing_m: f64,
        turnaround_m: f64,
        altitude_m: f64,
        /// As a survey's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        photo_every_m: Option<f64>,
    },
    /// Circles round a point at each height in turn.
    #[serde(rename_all = "camelCase")]
    Orbit {
        center: LatLon,
        radius_m: f64,
        turns: f64,
        heights_m: Vec<f64>,
        #[serde(default)]
        counter_clockwise: bool,
    },
    /// A landing sequence start, the approach and the landing.
    #[serde(rename_all = "camelCase")]
    Landing {
        touchdown: LatLon,
        approach_from: LatLon,
        approach_altitude_m: f64,
        /// The runway's height: 0 above terrain, or above a home on it.
        #[serde(default)]
        touchdown_altitude_m: f64,
    },
}

/// Where a survey's first lane starts: the lane end nearest a corner of
/// the area, or nearest the plan's home.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum SurveyStart {
    NorthWest,
    NorthEast,
    SouthEast,
    SouthWest,
    Home,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LatLon {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FencePolygon {
    /// Its own id in the plan (UXD-322), so a selection or a menu stays on
    /// it while the fences change. Given when it is saved, kept in the plan
    /// only and never sent to the vehicle. A plan saved before ids gets
    /// them when the daemon starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub inclusion: bool,
    pub points: Vec<LatLon>,
    /// What the person called it; kept in the plan only, never sent to the vehicle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FenceCircle {
    /// Its own id in the plan (UXD-322), so a selection or a menu stays on
    /// it while the fences change. Given when it is saved, kept in the plan
    /// only and never sent to the vehicle. A plan saved before ids gets
    /// them when the daemon starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub inclusion: bool,
    pub center: LatLon,
    pub radius_m: f64,
    /// What the person called it; kept in the plan only, never sent to the vehicle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FenceAction {
    Report,
    ReturnToLaunch,
    Land,
    Brake,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FenceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FenceAction>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Fence {
    pub polygons: Vec<FencePolygon>,
    pub circles: Vec<FenceCircle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_point: Option<LatLon>,
    pub settings: FenceSettings,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct RallyPoint {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    pub altitude_m: f64,
    /// The `MAV_FRAME` its height is in, when that is not the plan's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<u8>,
    /// What the person called it; kept in the plan only, never sent to the vehicle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Where an above-home plan expects to arm.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlannedHome {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_m: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanAuthor {
    #[default]
    Person,
    Agent,
}

/// What a plan holds: what a revision keeps and undo moves between.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanBody {
    pub name: String,
    pub vehicle_type: PlanVehicleType,
    pub autopilot: PlanAutopilot,
    pub frame: PlanFrame,
    pub items: Vec<PlanItem>,
    pub fence: Fence,
    pub rally: Vec<RallyPoint>,
    /// Surveys, corridors, orbits and landings (P11); their items are in
    /// `items`, tagged with their id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<PlanPattern>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_home: Option<PlannedHome>,
    /// The height the next waypoint added gets, in the plan's frame.
    pub next_altitude_m: f64,
    /// The minimum clearance over the ground the profile checks.
    pub min_clearance_m: f64,
    pub labels: Vec<String>,
    pub notes: String,
    /// The MAVLink dialects whose commands it offers, by id, beside those
    /// for every vehicle (ADR-0044 F14). A vehicle using others is told so
    /// when the plan is about to go to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialects: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Bounds {
    pub south_deg: f64,
    pub west_deg: f64,
    pub north_deg: f64,
    pub east_deg: f64,
}

/// An upload of the plan to a vehicle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpload {
    pub vehicle_id: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub plan_version: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub at_us: u64,
    pub verified: bool,
    /// The vehicle's mission version it became: a later one means the
    /// mission changed since.
    #[schemars(schema_with = "crate::safe::integer")]
    #[serde(default)]
    pub mission_version: u64,
}

/// A vehicle's copy of its mission (ADR-0029 P17): changed before it is
/// written, never listed with the plans.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VehicleCopy {
    pub vehicle_id: String,
    /// The vehicle's mission version the copy was made from.
    #[schemars(schema_with = "crate::safe::integer")]
    pub mission_version: u64,
    /// The plan the mission came from, which Save to plan writes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
}

/// A saved plan. Never uploaded by itself: it reaches a vehicle only when
/// someone uploads it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub id: String,
    #[serde(flatten)]
    pub body: PlanBody,
    /// The nearest place's name, looked up by the app when the plan moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_at: Option<LatLon>,
    /// Where its points are; absent while it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<Bounds>,
    pub made_by: PlanAuthor,
    #[schemars(schema_with = "crate::safe::integer")]
    pub created_at_us: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub changed_at_us: u64,
    /// Set while in Deleted; gone 30 days later.
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_at_us: Option<u64>,
    pub uploads: Vec<PlanUpload>,
    /// How many changes can be undone and redone: the last 200 at most,
    /// and fewer of a very large plan. Each is a whole copy of the plan, and
    /// together they are kept within what 200 changes of a plan of 5,000
    /// items hold.
    pub undo: u32,
    pub redo: u32,
    #[schemars(schema_with = "crate::safe::integer")]
    pub version: u64,
    /// Set on a vehicle's copy of its mission, which is not one of the
    /// library's plans.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_copy: Option<VehicleCopy>,
    /// Warnings a person chose to keep as is (FB-273), with `plan/acknowledge`.
    /// This computer's own, never sent to the account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acknowledged: Vec<PlanAcknowledgement>,
}

/// A warning kept as is. `plan/check` says it is acknowledged while what
/// it is about stays the same, and warns again once that changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanAcknowledgement {
    pub code: String,
    /// The item it was about when kept, numbered from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<u32>,
    /// What the warning was about when kept, as a digest.
    pub about: String,
}

/// `plan/create`: a new plan, at once, named "Untitled plan" unless named.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanCreateParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_type: Option<PlanVehicleType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autopilot: Option<PlanAutopilot>,
    /// A whole body to start from (an example, a copy); `name`,
    /// `vehicleType` and `autopilot` override its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<PlanBody>,
    /// Makes it a vehicle's copy of its mission (ADR-0029 P17), replacing
    /// any copy that vehicle already has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_copy: Option<VehicleCopy>,
    /// Outlines of named areas a person confirmed (FB-177), by the id of the
    /// survey pattern each becomes the area of, from `place/area`'s `id`.
    /// The survey's `area` is replaced by exactly the confirmed outline, so
    /// give it `[]`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub place_areas: std::collections::BTreeMap<String, String>,
}

/// `plan/update`: the plan's whole body as edited from `expectedVersion`.
/// Each update is one revision that undo can go back over.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanUpdateParams {
    pub id: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub expected_version: u64,
    pub body: PlanBody,
}

/// `plan/undo`, `plan/redo`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanStepParams {
    pub id: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub expected_version: u64,
    /// Back to the revision the plan had at this version (`plan/undo`
    /// only), counting each version since as one step. Undo, redo and a
    /// kept warning move the version too, so prefer `toBody`.
    #[schemars(schema_with = "crate::safe::optional_integer")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_version: Option<u64>,
    /// Back to the nearest kept revision with exactly this body, undone or
    /// redone to (`plan/undo` only): "Back to when I opened it". Refused
    /// when no kept revision has it. Takes the place of `toVersion`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_body: Option<PlanBody>,
}

/// `plan/place`: the nearest place's name, found by the app.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanPlaceParams {
    pub id: String,
    pub name: String,
    pub at: LatLon,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanListParams {
    /// Include plans in Deleted.
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanListResult {
    pub plans: Vec<Plan>,
}

/// A file's name and text, read by the app or the CLI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanFile {
    pub name: String,
    pub text: String,
}

/// `plan/import`: files read into one plan: a QGroundControl `.plan`,
/// Mission Planner's waypoint, fence and rally files (several at once),
/// ArduPilot's fence text, or KML.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanImportParams {
    pub files: Vec<PlanFile>,
    /// The type when the files do not say (the selected vehicle's).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_type: Option<PlanVehicleType>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanImportResult {
    pub plan: Plan,
    /// What could not be read, or the plan has otherwise than the files, one
    /// line each.
    pub skipped: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanExportFormat {
    /// One QGroundControl `.plan` with all three parts.
    #[default]
    Qgc,
    /// Mission Planner's waypoint, fence and rally files.
    MissionPlanner,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanExportParams {
    pub id: String,
    #[serde(default)]
    pub format: PlanExportFormat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanExportResult {
    pub files: Vec<PlanFile>,
    /// What the files leave out, or the other ground station does otherwise
    /// with them, one line each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `plan/upload`: a plan sent to a vehicle as its mission, then read back
/// and compared. Needs `control`; an agent's waits for approval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanUploadParams {
    pub plan_id: String,
    pub vehicle_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanUploadStatus {
    /// Read back the same, allowing for what the autopilot rounds.
    Verified,
    /// Accepted, but read back different: `notes` say how.
    Different,
    /// The vehicle refused it or stopped answering; it was read back.
    Failed,
    /// Cancelled; it was read back.
    Cancelled,
    /// Not sent: `detail` says why.
    NotSent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanUploadResult {
    pub status: PlanUploadStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What the autopilot changed or rounded: "Item 4's delay kept as 2 s".
    pub notes: Vec<String>,
    pub plan: Plan,
    pub mission: crate::dto::mission::Mission,
}

/// `plan/check`: a plan's problems (ADR-0029 P9), checked against the
/// terrain a vehicle would use when one is named.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanCheckParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanCheckSeverity {
    /// Stops an upload.
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanCheck {
    pub severity: PlanCheckSeverity,
    /// `below-ground`, `low-clearance`, `terrain-missing`, `outside-fence`,
    /// `home-outside-fence`, `fence-shape`, `command-unfit`, `no-take-off`,
    /// `no-end`, `no-landing-sequence`, `rally-outside-fence`, `high`,
    /// `above-ceiling`, `lands-early`, `home-nowhere`, `too-many-items`
    /// (more than MAVLink counts in one mission), `pattern-part` (a
    /// pattern holding fewer items than its settings make),
    /// `command-version` (one that only a later autopilot takes).
    pub code: String,
    /// The item it is about, numbered from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<u32>,
    pub message: String,
    /// What `plan/acknowledge` names it by. It changes when what the
    /// check is about changes, so an old one is refused. Absent from an
    /// earlier UXDuck's checks, which cannot be kept as is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// A warning a person kept as is (FB-273): still true, and still said,
    /// but no longer counted as a warning. Never set on an error.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub acknowledged: bool,
}

/// Something the plan does on purpose, said but not counted (FB-273):
/// `ends-loitering`, a plan that ends holding or circling at its last item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanNote {
    pub code: String,
    /// The item it is about, numbered from 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<u32>,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanCheckResult {
    pub checks: Vec<PlanCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<PlanNote>,
}

/// `plan/acknowledge`: keep one of a plan's warnings as is, or warn about
/// it again. The warning is found by its `id` among the plan's checks
/// against the named vehicle's terrain, as `plan/check` gives them. A
/// person's word: refused to an agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanAcknowledgeParams {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vehicle_id: Option<String>,
    /// The check's `id` from `plan/check`.
    pub check_id: String,
    /// True keeps it as is, false warns about it again.
    pub acknowledged: bool,
}

/// `plan/examples` (ADR-0029 P12): where to place the examples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanExamplesParams {
    pub at: LatLon,
    /// The way "forward" faces, clockwise from north; north when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_deg: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlanExamplesResult {
    /// One per vehicle type: multicopter, plane, VTOL, rover, boat, submarine, blimp.
    pub examples: Vec<PlanBody>,
}
