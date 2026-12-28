//! Plans in and out of files (ADR-0029 P2): QGroundControl's `.plan` and
//! Mission Planner's `.mission`, which is the same JSON, the
//! `QGC WPL 110` text both write (waypoints, fence and rally items),
//! Mission Planner's polygons, ArduPilot's older fence and rally text, and
//! KML polygons and lines. Formats are recognised by their contents, not
//! their names. Nothing that could not be read is dropped silently: each is
//! a line in [`Imported::skipped`].

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use uxduck_core::domain::plan::{
    Fence, FenceCircle, FencePolygon, LatLon, PatternShape, PlanAutopilot, PlanBody, PlanFrame,
    PlanItem, PlanPattern, PlanVehicleType, PlannedHome, RallyPoint, command_has_position,
};

use crate::plan_checks::Ground;
use crate::plan_patterns::{DO_JUMP, first_item_number};
use crate::plans::{above_sea_level, at_zero, give_places, px4_frame};
use crate::qgc_patterns::{self, Named, jump_id};

/// One file as given: its name (for the plan's name and messages) and text.
#[derive(Clone, Debug)]
pub struct PlanFile {
    pub name: String,
    pub text: String,
}

/// Files read into one plan.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    pub body: PlanBody,
    /// Whether the files said what the plan is for; if not, the caller's
    /// default (the selected vehicle's type) applies.
    pub vehicle_type_known: bool,
    /// What could not be read, one line each, naming the file.
    pub skipped: Vec<String>,
}

const MAV_CMD_NAV_FENCE_RETURN_POINT: u16 = 5000;
const MAV_CMD_NAV_FENCE_POLYGON_VERTEX_INCLUSION: u16 = 5001;
const MAV_CMD_NAV_FENCE_POLYGON_VERTEX_EXCLUSION: u16 = 5002;
const MAV_CMD_NAV_FENCE_CIRCLE_INCLUSION: u16 = 5003;
const MAV_CMD_NAV_FENCE_CIRCLE_EXCLUSION: u16 = 5004;
const MAV_CMD_NAV_RALLY_POINT: u16 = 5100;
/// `MAV_CMD_NAV_TAKEOFF` and `MAV_CMD_NAV_VTOL_TAKEOFF`.
const TAKE_OFFS: [u16; 2] = [22, 84];

/// Reads several files into one plan: a mission, a fence and rally points
/// may come in separate files (Mission Planner) or one (`.plan`).
///
/// # Errors
///
/// A file that is none of the formats above, or no files at all, with a
/// sentence naming the file.
pub fn import(files: &[PlanFile], default_type: PlanVehicleType) -> Result<Imported, String> {
    if files.is_empty() {
        return Err("No files to open.".into());
    }
    let mut parts = Parts::default();
    for file in files {
        read_file(file, &mut parts)?;
    }
    let vehicle_type_known = parts.vehicle_type.is_some();
    let vehicle_type = parts.vehicle_type.unwrap_or(default_type);
    let name = files
        .iter()
        .find(|file| !parts.items.is_empty() && file.name == parts.items_from)
        .unwrap_or(&files[0])
        .name
        .clone();
    let mut body = PlanBody::new(
        stem(&name),
        vehicle_type,
        parts.autopilot.unwrap_or_default(),
    );
    // The plan's frame is the one most of it uses; if they mix, each item,
    // pattern and rally point keeps its own (P4).
    if let Some(frame) = majority_frame(&parts.items, &parts.patterns) {
        body.frame = frame;
    }
    if let Some(altitude) = last_height(&parts.items, &parts.patterns, body.frame) {
        body.next_altitude_m = altitude;
    }
    let plans = body.frame.mav_frame();
    let own = |frame: Option<u8>| {
        frame
            .and_then(PlanFrame::from_mav_frame)
            .map(PlanFrame::mav_frame)
            .filter(|frame| *frame != plans)
    };
    for pattern in &mut parts.patterns {
        pattern.frame = own(pattern.frame);
        if let Some(kept) = &mut pattern.kept_for {
            kept.frame = own(kept.frame);
        }
    }
    for rally in &mut parts.rally {
        rally.frame = own(rally.frame);
    }
    // Lines from KML carry no usable height: they fly at the next height.
    // Those of a track or a path drawn on the ground are the ground's.
    let next = body.next_altitude_m;
    for item in &mut parts.items {
        if item.altitude_m.is_nan() {
            item.altitude_m = next;
        }
    }
    parts.line_heights_from.dedup();
    for name in parts.line_heights_from {
        parts.skipped.push(format!(
            "{name}: the heights on its line were left out. Its waypoints are all {next} m {}, so set them before flying.",
            PlanFrame::AboveTerrain.words()
        ));
    }
    body.items = parts.items;
    // Counted as the plan's autopilot counts, which any of the files may say.
    #[allow(clippy::cast_precision_loss, reason = "mission item numbers")]
    for (jump, target) in parts.jumps {
        body.items[jump].params[0] = Some(target as f64 + first_item_number(body.autopilot));
    }
    body.patterns = parts.patterns;
    body.fence = parts.fence;
    body.rally = parts.rally;
    body.planned_home = parts.home;
    add_surveys(&mut body, parts.areas, &mut parts.skipped);
    crate::plan_patterns::expand(&mut body);
    parts.skipped.extend(px4_at_zero(&parts.items_from, &body));
    Ok(Imported {
        body,
        vehicle_type_known,
        skipped: parts.skipped,
    })
}

/// What a file for PX4 has at 0°, 0°, where another program would send the
/// vehicle. Here it is an item without a place, which gets one when it goes
/// out (`give_places`).
fn px4_at_zero(name: &str, body: &PlanBody) -> Option<String> {
    if body.autopilot != PlanAutopilot::Px4 {
        return None;
    }
    let items = body.items.iter();
    let (at, why) = at_zero(items.map(|i| (i.command, i.latitude_deg, i.longitude_deg)))?;
    Some(format!(
        "{name}: item {} {why} UXDuck sets a real position when you upload or export the plan.",
        at + 1
    ))
}

#[derive(Default)]
struct Parts {
    items: Vec<PlanItem>,
    items_from: String,
    fence: Fence,
    rally: Vec<RallyPoint>,
    home: Option<PlannedHome>,
    vehicle_type: Option<PlanVehicleType>,
    autopilot: Option<PlanAutopilot>,
    patterns: Vec<PlanPattern>,
    /// Each Repeat from item, and the item it repeats from: places in `items`.
    jumps: Vec<(usize, usize)>,
    /// Areas drawn in Mission Planner, each with its file's name.
    areas: Vec<(String, Vec<LatLon>)>,
    /// The KML files with a line that has heights, once for each.
    line_heights_from: Vec<String>,
    skipped: Vec<String>,
}

fn read_file(file: &PlanFile, parts: &mut Parts) -> Result<(), String> {
    let text = file.text.trim_start_matches('\u{feff}');
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(text)
            .map_err(|error| format!("{} is not a plan file: {error}.", file.name))?;
        // Mission Planner writes the same JSON with no `fileType`.
        let items = value.get("mission").and_then(|m| m.get("items"));
        if value.get("fileType").and_then(Value::as_str) != Some("Plan")
            && !items.is_some_and(Value::is_array)
        {
            return Err(format!(
                "{} is JSON but not a QGroundControl or Mission Planner plan.",
                file.name
            ));
        }
        read_qgc_plan(&file.name, &value, parts);
        Ok(())
    } else if trimmed.starts_with("QGC WPL") {
        read_wpl(&file.name, text, parts);
        Ok(())
    } else if trimmed.starts_with('<') && trimmed.contains("<GridData") {
        Err(format!(
            "{} is a survey saved in Mission Planner's Survey (Grid) tool, which UXDuck cannot open. Press Accept there and save the waypoints, or save the area as a polygon, and open that file.",
            file.name
        ))
    } else if trimmed.starts_with('<') {
        read_kml(&file.name, text, parts)
    } else if trimmed
        .lines()
        .any(|line| line.trim_start().to_ascii_uppercase().starts_with("RALLY"))
    {
        read_rally_text(&file.name, text, parts);
        Ok(())
    } else if trimmed
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .all(|line| parse_lat_lon(line).is_some())
        && !trimmed.is_empty()
    {
        read_points(&file.name, text, parts)
    } else if file.name.to_ascii_lowercase().ends_with(".kmz") {
        Err(format!(
            "{} is a KMZ file: unzip it and open the .kml inside.",
            file.name
        ))
    } else {
        Err(format!(
            "{} is not a plan, waypoint, fence, rally or KML file UXDuck can read.",
            file.name
        ))
    }
}

fn stem(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    };
    if stem.trim().is_empty() {
        "Imported plan".into()
    } else {
        stem.trim().to_string()
    }
}

/// What most of a plan measures its heights from: an item with a place
/// counts once, and so does a pattern, however many items it has.
fn majority_frame(items: &[PlanItem], patterns: &[PlanPattern]) -> Option<PlanFrame> {
    let mut counts = [0usize; 3];
    let placed = items
        .iter()
        .filter(|item| item.pattern.is_none() && command_has_position(item.command))
        .map(|item| item.frame);
    for frame in placed.chain(patterns.iter().filter_map(|pattern| pattern.frame)) {
        match PlanFrame::from_mav_frame(frame) {
            Some(PlanFrame::AboveSeaLevel) => counts[0] += 1,
            Some(PlanFrame::AboveHome) => counts[1] += 1,
            Some(PlanFrame::AboveTerrain) => counts[2] += 1,
            None => {}
        }
    }
    let best = counts.iter().copied().max()?;
    if best == 0 {
        return None;
    }
    // Ties go to above home, then above terrain: the common cases.
    [1usize, 2, 0]
        .into_iter()
        .find(|&i| counts[i] == best)
        .map(|i| match i {
            0 => PlanFrame::AboveSeaLevel,
            1 => PlanFrame::AboveHome,
            _ => PlanFrame::AboveTerrain,
        })
}

/// The height the last waypoint or the last lanes fly at, of those measured
/// from what the plan is: a number from another reference would be another
/// height.
fn last_height(items: &[PlanItem], patterns: &[PlanPattern], frame: PlanFrame) -> Option<f64> {
    items.iter().rev().find_map(|item| {
        let (altitude_m, from) = match &item.pattern {
            None => (item.altitude_m, (item.command == 16).then_some(item.frame)?),
            Some(id) => {
                let pattern = patterns.iter().find(|pattern| &pattern.id == id)?;
                match &pattern.shape {
                    PatternShape::Survey { altitude_m, .. }
                    | PatternShape::Corridor { altitude_m, .. } => (*altitude_m, pattern.frame?),
                    _ => return None,
                }
            }
        };
        (PlanFrame::from_mav_frame(from) == Some(frame) && altitude_m > 0.0).then_some(altitude_m)
    })
}

/// Adds a file's items to the plan's. A Repeat from item names another by
/// the number the file gives it, so the item it means is found here.
fn add_items(name: &str, read: Vec<Named>, parts: &mut Parts) {
    if read.is_empty() {
        return;
    }
    parts.items_from = name.to_string();
    let start = parts.items.len();
    let mut places = HashMap::new();
    for (i, (_, number)) in read.iter().enumerate() {
        if let Some(number) = number {
            places.entry(*number).or_insert(start + i);
        }
    }
    for (item, _) in read {
        let at = parts.items.len();
        if item.command == DO_JUMP {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an item's number, read whole as the autopilots read it"
            )]
            let target = item.params[0].unwrap_or(0.0) as u64;
            match places.get(&target) {
                Some(&place) => parts.jumps.push((at, place)),
                None => parts.skipped.push(format!(
                    "{name}: item {} repeats from item {target}, which is not in the file. Choose the item again before flying.",
                    at + 1
                )),
            }
        }
        parts.items.push(item);
    }
}

/// A survey over each area drawn in Mission Planner, which saves its
/// corners and nothing else. Beside a mission an area is left out: that
/// mission most likely flies its lanes already.
fn add_surveys(body: &mut PlanBody, areas: Vec<(String, Vec<LatLon>)>, skipped: &mut Vec<String>) {
    let has_mission = !body.items.is_empty();
    // As a new survey starts in the plan editor: a plane needs room to turn.
    let turnaround_m = match body.vehicle_type {
        PlanVehicleType::Plane | PlanVehicleType::Vtol => 40.0,
        _ => 0.0,
    };
    let (spacing_m, altitude_m) = (20.0, body.next_altitude_m);
    for (name, area) in areas {
        if has_mission {
            skipped.push(format!(
                "{name}: the area was left out, as the other files have a mission already. Open it by itself to make a survey of it."
            ));
            continue;
        }
        let id = crate::plan_patterns::new_id(body, "survey");
        body.patterns.push(PlanPattern {
            id,
            shape: PatternShape::Survey {
                area,
                spacing_m,
                angle_deg: 0.0,
                turnaround_m,
                altitude_m,
                crosshatch: false,
                margin_m: 0.0,
                start: None,
                shortest: false,
                photo_every_m: None,
            },
            frame: None,
            kept_for: None,
        });
        skipped.push(format!(
            "{name}: the area became a survey with lanes {spacing_m} m apart, {altitude_m} m {}. The file has neither, so set them before flying.",
            body.frame.words()
        ));
    }
}

/// `MAV_TYPE` to a plan's vehicle type.
fn vehicle_type_from_mav_type(mav_type: i64) -> Option<PlanVehicleType> {
    Some(match mav_type {
        1 => PlanVehicleType::Plane,
        2 | 3 | 4 | 13 | 14 | 15 => PlanVehicleType::Multicopter,
        10 => PlanVehicleType::Rover,
        11 => PlanVehicleType::Boat,
        12 => PlanVehicleType::Submarine,
        7 => PlanVehicleType::Blimp,
        19..=22 => PlanVehicleType::Vtol,
        _ => return None,
    })
}

fn mav_type_for(vehicle_type: PlanVehicleType) -> i64 {
    match vehicle_type {
        PlanVehicleType::Multicopter => 2,
        PlanVehicleType::Plane => 1,
        PlanVehicleType::Vtol => 20,
        PlanVehicleType::Rover => 10,
        PlanVehicleType::Boat => 11,
        PlanVehicleType::Submarine => 12,
        PlanVehicleType::Blimp => 7,
    }
}

pub(crate) fn number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// A place as QGroundControl writes one: `[latitude, longitude]`, with a
/// height after them at times.
pub(crate) fn place(value: &Value) -> Option<LatLon> {
    let place = value.as_array()?;
    Some(LatLon {
        latitude_deg: number(place.first())?,
        longitude_deg: number(place.get(1))?,
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "one format's three parts, read in order"
)]
fn read_qgc_plan(name: &str, plan: &Value, parts: &mut Parts) {
    if let Some(mission) = plan.get("mission") {
        if let Some(t) = mission.get("vehicleType").and_then(Value::as_i64) {
            parts.vehicle_type = parts.vehicle_type.or(vehicle_type_from_mav_type(t));
        }
        match mission.get("firmwareType").and_then(Value::as_i64) {
            Some(3) => parts.autopilot = Some(PlanAutopilot::Ardupilot),
            Some(12) => parts.autopilot = Some(PlanAutopilot::Px4),
            _ => {}
        }
        if let Some(home) = mission.get("plannedHomePosition").and_then(Value::as_array)
            && let (Some(lat), Some(lon)) = (number(home.first()), number(home.get(1)))
            && !(lat == 0.0 && lon == 0.0)
        {
            parts.home = Some(PlannedHome {
                latitude_deg: lat,
                longitude_deg: lon,
                altitude_m: number(home.get(2)),
            });
        }
        let items = mission
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Mission Planner writes neither what an item is nor that the
        // mission goes on from it by itself, which on ArduPilot it does.
        let mission_planner =
            plan.get("groundStation").and_then(Value::as_str) == Some("MissionPlanner");
        let mut read: Vec<Named> = Vec::new();
        if mission_planner && let Some(frame) = one_frame(&items) {
            parts.skipped.push(format!(
                "{name}: every height in it says it is {}. Mission Planner saves that once for the whole file, from its altitude box, so a waypoint measured from something else has the wrong height here. Check them, or open the .waypoints file, which has each one's own.",
                frame.words()
            ));
        }
        for (index, item) in items.iter().enumerate() {
            let kind = item.get("type").and_then(Value::as_str);
            if kind == Some("ComplexItem") {
                let what = item
                    .get("complexItemType")
                    .and_then(Value::as_str)
                    .unwrap_or("pattern");
                match qgc_patterns::read(item, parts.vehicle_type, &parts.patterns) {
                    Some(pattern) => {
                        read.extend(pattern.items);
                        parts.patterns.extend(pattern.pattern);
                        parts
                            .skipped
                            .extend(pattern.notes.iter().map(|note| format!("{name}: {note}")));
                    }
                    None => parts
                        .skipped
                        .push(format!("{name}: a {what} could not be read.")),
                }
            } else if kind == Some("SimpleItem") || (kind.is_none() && mission_planner) {
                match qgc_simple_item(item) {
                    Ok(mut simple) => {
                        simple.autocontinue |= mission_planner;
                        // Home is 0, so a file that numbers none counts from 1.
                        let number = jump_id(item).or(u64::try_from(index + 1).ok());
                        read.push((simple, number));
                    }
                    Err(reason) => parts
                        .skipped
                        .push(format!("{name}: item {} {reason}.", index + 1)),
                }
            } else {
                parts
                    .skipped
                    .push(format!("{name}: item {} could not be read.", index + 1));
            }
        }
        add_items(name, read, parts);
    }
    if let Some(fence) = plan.get("geoFence") {
        // In an early QGroundControl's file a fence is one area, and has its
        // corners itself.
        let older = fence
            .get("polygon")
            .and_then(Value::as_array)
            .is_some_and(|corners| !corners.is_empty())
            .then_some(fence);
        for polygon in fence
            .get("polygons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .chain(older)
        {
            let points: Option<Vec<LatLon>> = polygon
                .get("polygon")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(place)
                .collect();
            let Some(points) = points else {
                parts.skipped.push(format!(
                    "{name}: a fence polygon has a corner that could not be read, so it was left out."
                ));
                continue;
            };
            if points.len() < 3 {
                parts.skipped.push(format!(
                    "{name}: a fence polygon with fewer than three corners."
                ));
                continue;
            }
            let inclusion = polygon
                .get("inclusion")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            parts.fence.polygons.push(FencePolygon {
                id: None,
                inclusion,
                points,
                name: None,
            });
        }
        for circle in fence
            .get("circles")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let inner = circle.get("circle").unwrap_or(circle);
            let center = inner.get("center").and_then(place);
            let radius = number(inner.get("radius"));
            match (center, radius) {
                (Some(center), Some(radius_m)) if radius_m > 0.0 => {
                    let inclusion = circle
                        .get("inclusion")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    parts.fence.circles.push(FenceCircle {
                        id: None,
                        inclusion,
                        center,
                        radius_m,
                        name: None,
                    });
                }
                _ => parts
                    .skipped
                    .push(format!("{name}: a fence circle could not be read.")),
            }
        }
        if let Some(point) = fence.get("breachReturn").and_then(Value::as_array)
            && let (Some(lat), Some(lon)) = (number(point.first()), number(point.get(1)))
            && !(lat == 0.0 && lon == 0.0)
        {
            parts.fence.return_point = Some(LatLon {
                latitude_deg: lat,
                longitude_deg: lon,
            });
            no_return_height(name, number(point.get(2)), &mut parts.skipped);
        }
    }
    if let Some(rally) = plan.get("rallyPoints") {
        for point in rally
            .get("points")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            // One with no height is not one at 0 m, where a vehicle would go.
            match (place(point), number(point.get(2))) {
                (Some(at), Some(altitude_m)) => parts.rally.push(RallyPoint {
                    latitude_deg: at.latitude_deg,
                    longitude_deg: at.longitude_deg,
                    altitude_m,
                    // QGroundControl's are always above home.
                    frame: Some(PlanFrame::AboveHome.mav_frame()),
                    name: None,
                }),
                _ => parts
                    .skipped
                    .push(format!("{name}: a rally point could not be read.")),
            }
        }
    }
}

/// What every height in a Mission Planner `.mission` file says it is measured
/// from. Mission Planner 1.3.83 writes what its altitude box shows into each
/// item, whatever the item's own is, and has no other place for that.
fn one_frame(items: &[Value]) -> Option<PlanFrame> {
    items
        .iter()
        .filter_map(|item| qgc_simple_item(item).ok())
        .find(|item| command_has_position(item.command))
        .and_then(|item| PlanFrame::from_mav_frame(item.frame))
}

/// A QGroundControl simple item, or why it was left out.
///
/// QGroundControl keeps an item's height in `Altitude` and how it is
/// measured in `AltitudeMode`: 1 above home, 2 above sea level, 3 above
/// terrain worked out by QGroundControl itself, 4 above terrain in the
/// vehicle's terrain frame, 5 not a height. An item in mode 3 is saved in the
/// sea-level frame with `params[6]` the sum QGroundControl made, or `null`
/// until it knew the ground, so it is read as its height above terrain in
/// the terrain frame instead. A positioned item never gets a height it did
/// not have.
pub(crate) fn qgc_simple_item(item: &Value) -> Result<PlanItem, String> {
    let unreadable = || "could not be read".to_string();
    let command = item
        .get("command")
        .and_then(Value::as_u64)
        .and_then(|command| u16::try_from(command).ok())
        .ok_or_else(unreadable)?;
    let mut frame = u8::try_from(item.get("frame").and_then(Value::as_u64).unwrap_or(3))
        .map_err(|_| unreadable())?;
    let mut params = item
        .get("params")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(unreadable)?;
    // An early QGroundControl kept an item's place and height beside its
    // other parameters, and the latest still opens those.
    if let Some(place) = item.get("coordinate").and_then(Value::as_array) {
        params.resize(4, Value::Null);
        params.extend(place.iter().cloned());
    }
    let param = |i: usize| number(params.get(i));
    let height = number(item.get("Altitude"));
    let mut altitude = param(6);
    match item.get("AltitudeMode").map(Value::as_u64) {
        None => {}
        Some(Some(1 | 2 | 4 | 5)) => altitude = altitude.or(height),
        Some(Some(3)) => {
            frame = PlanFrame::AboveTerrain.mav_frame();
            altitude = Some(height.ok_or_else(|| {
                "is above terrain but has no height, so it was left out".to_string()
            })?);
        }
        Some(_) => {
            return Err(
                "uses a QGroundControl altitude mode UXDuck cannot keep, so it was left out".into(),
            );
        }
    }
    if altitude.is_none() && command_has_position(command) {
        return Err("has no height, so it was left out".into());
    }
    Ok(PlanItem {
        command,
        frame,
        params: [param(0), param(1), param(2), param(3)],
        latitude_deg: param(4).unwrap_or(0.0),
        longitude_deg: param(5).unwrap_or(0.0),
        altitude_m: altitude.unwrap_or(0.0),
        autocontinue: item
            .get("autoContinue")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        pattern: None,
    })
}

/// A `QGC WPL 110` row.
struct WplRow {
    index: usize,
    item: PlanItem,
}

fn parse_wpl_rows(name: &str, text: &str, skipped: &mut Vec<String>) -> Vec<WplRow> {
    let mut rows = Vec::new();
    for (line_number, line) in text.lines().enumerate().skip(1) {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').map(str::trim).collect();
        let fields = if fields.len() >= 12 {
            fields
        } else {
            line.split_whitespace().collect()
        };
        let parsed = (|| {
            if fields.len() < 12 {
                return None;
            }
            let command = fields[3].parse().ok()?;
            let float = |i: usize| fields[i].parse::<f64>().ok();
            // "nan" is a setting left open.
            let param = |i: usize| float(i).map(|n| Some(n).filter(|n| n.is_finite()));
            // A command with no place can have one left open too.
            let place = |i: usize| {
                float(i).and_then(|n| {
                    if n.is_finite() {
                        Some(n)
                    } else {
                        (!command_has_position(command)).then_some(0.0)
                    }
                })
            };
            Some(WplRow {
                index: fields[0].parse().ok()?,
                item: PlanItem {
                    command,
                    frame: fields[2].parse().ok()?,
                    params: [param(4)?, param(5)?, param(6)?, param(7)?],
                    latitude_deg: place(8)?,
                    longitude_deg: place(9)?,
                    altitude_m: place(10)?,
                    autocontinue: fields[11] != "0",
                    pattern: None,
                },
            })
        })();
        match parsed {
            Some(row) => rows.push(row),
            None => skipped.push(format!(
                "{name}: line {} could not be read.",
                line_number + 1
            )),
        }
    }
    rows
}

fn read_wpl(name: &str, text: &str, parts: &mut Parts) {
    let rows = parse_wpl_rows(name, text, &mut parts.skipped);
    // Item 0 is home, as Mission Planner writes it, or its home left blank.
    // An early QGroundControl's version 120 has no home, and 0 is an item.
    let home_first = !text.trim_start().starts_with("QGC WPL 120");
    let is_fence =
        |c: u16| (MAV_CMD_NAV_FENCE_RETURN_POINT..=MAV_CMD_NAV_FENCE_CIRCLE_EXCLUSION).contains(&c);
    let mut mission: Vec<Named> = Vec::new();
    let mut fence_rows = Vec::new();
    for row in rows {
        if is_fence(row.item.command) {
            fence_rows.push(row.item);
        } else if row.item.command == MAV_CMD_NAV_RALLY_POINT {
            parts.rally.push(RallyPoint {
                latitude_deg: row.item.latitude_deg,
                longitude_deg: row.item.longitude_deg,
                altitude_m: row.item.altitude_m,
                frame: Some(row.item.frame),
                name: None,
            });
        } else if home_first && row.index == 0 && matches!(row.item.command, 0 | 16) {
            if !(row.item.latitude_deg == 0.0 && row.item.longitude_deg == 0.0) {
                parts.home = Some(PlannedHome {
                    latitude_deg: row.item.latitude_deg,
                    longitude_deg: row.item.longitude_deg,
                    altitude_m: Some(row.item.altitude_m),
                });
            }
        } else {
            mission.push((row.item, u64::try_from(row.index).ok()));
        }
    }
    read_fence_items(name, &fence_rows, &mut parts.fence, &mut parts.skipped);
    add_items(name, mission, parts);
}

/// Says that a fence's return point had a height. A plan has none for it, as
/// `ArduPilot` keeps only the place.
fn no_return_height(name: &str, height_m: Option<f64>, skipped: &mut Vec<String>) {
    if let Some(height_m) = height_m.filter(|m| *m != 0.0) {
        skipped.push(format!(
            "{name}: the fence's return point has a height, {height_m} m, which UXDuck leaves out. ArduPilot does not use it either. A plane returns at the height in its FENCE_RET_ALT parameter."
        ));
    }
}

/// Fence items as MAVLink carries them: a polygon is `param1` vertices of
/// the same kind in a row; circles carry their radius in `param1`.
fn read_fence_items(name: &str, items: &[PlanItem], fence: &mut Fence, skipped: &mut Vec<String>) {
    let mut i = 0;
    while i < items.len() {
        let item = &items[i];
        let at = LatLon {
            latitude_deg: item.latitude_deg,
            longitude_deg: item.longitude_deg,
        };
        match item.command {
            MAV_CMD_NAV_FENCE_RETURN_POINT => {
                fence.return_point = Some(at);
                no_return_height(name, Some(item.altitude_m), skipped);
                i += 1;
            }
            MAV_CMD_NAV_FENCE_CIRCLE_INCLUSION | MAV_CMD_NAV_FENCE_CIRCLE_EXCLUSION => {
                match item.params[0].filter(|r| *r > 0.0) {
                    Some(radius_m) => fence.circles.push(FenceCircle {
                        id: None,
                        inclusion: item.command == MAV_CMD_NAV_FENCE_CIRCLE_INCLUSION,
                        center: at,
                        radius_m,
                        name: None,
                    }),
                    None => skipped.push(format!("{name}: a fence circle with no radius.")),
                }
                i += 1;
            }
            command => {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a count of corners, at least 0"
                )]
                let count = item.params[0].map_or(0, |n| n.clamp(0.0, 1e6) as usize);
                let vertices: Vec<&PlanItem> = items[i..]
                    .iter()
                    .take(count.max(1))
                    .take_while(|v| v.command == command)
                    .collect();
                if count < 3 || vertices.len() != count {
                    skipped.push(format!(
                        "{name}: a fence polygon whose corners do not add up."
                    ));
                    i += vertices.len().max(1);
                    continue;
                }
                fence.polygons.push(FencePolygon {
                    id: None,
                    inclusion: command == MAV_CMD_NAV_FENCE_POLYGON_VERTEX_INCLUSION,
                    points: vertices
                        .iter()
                        .map(|v| LatLon {
                            latitude_deg: v.latitude_deg,
                            longitude_deg: v.longitude_deg,
                        })
                        .collect(),
                    name: None,
                });
                i += count;
            }
        }
    }
}

fn parse_lat_lon(line: &str) -> Option<(f64, f64)> {
    let mut fields = line.split_whitespace();
    let lat = fields.next()?.parse::<f64>().ok()?;
    let lon = fields.next()?.parse::<f64>().ok()?;
    (fields.next().is_none() && lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

/// Points, one to a line: Mission Planner's polygon, or ArduPilot's older
/// fence, whose first point is where a plane returns to. Both repeat the
/// polygon's first corner to close it, so where that is tells them apart. A
/// file that does not close goes by its name.
fn read_points(name: &str, text: &str, parts: &mut Parts) -> Result<(), String> {
    let points: Vec<LatLon> = text
        .lines()
        .filter_map(parse_lat_lon)
        .map(|(lat, lon)| LatLon {
            latitude_deg: lat,
            longitude_deg: lon,
        })
        .collect();
    let last = points.last();
    let closes_at = |i: usize| points.len() > i + 1 && points.get(i) == last;
    let area =
        !closes_at(1) && (closes_at(0) || name.trim_end().to_ascii_lowercase().ends_with(".poly"));
    let mut polygon = points[usize::from(!area).min(points.len())..].to_vec();
    if polygon.len() > 1 && polygon.first() == polygon.last() {
        polygon.pop();
    }
    if polygon.len() < 3 {
        return Err(format!(
            "{name} has too few points for {}.",
            if area { "an area" } else { "a fence" }
        ));
    }
    if area {
        parts.areas.push((name.to_string(), polygon));
        return Ok(());
    }
    parts.fence.return_point = Some(points[0]);
    parts.fence.polygons.push(FencePolygon {
        id: None,
        inclusion: true,
        points: polygon,
        name: None,
    });
    Ok(())
}

/// Mission Planner's older rally file: `RALLY lat lon alt …` lines.
fn read_rally_text(name: &str, text: &str, parts: &mut Parts) {
    for (line_number, line) in text.lines().enumerate() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields
            .first()
            .is_none_or(|f| !f.eq_ignore_ascii_case("RALLY"))
        {
            continue;
        }
        let float = |i: usize| {
            fields
                .get(i)
                .and_then(|f| f.parse::<f64>().ok())
                .filter(|n| n.is_finite())
        };
        match (float(1), float(2), float(3)) {
            (Some(lat), Some(lon), Some(alt)) => {
                parts.rally.push(RallyPoint {
                    latitude_deg: lat,
                    longitude_deg: lon,
                    altitude_m: alt,
                    // The older rally message has no other height.
                    frame: Some(PlanFrame::AboveHome.mav_frame()),
                    name: None,
                });
            }
            _ => parts.skipped.push(format!(
                "{name}: line {} could not be read.",
                line_number + 1
            )),
        }
    }
}

/// KML: polygons become inclusion fences, lines become waypoints at the
/// plan's next height. Coordinates are `lon,lat[,alt]`.
#[allow(clippy::too_many_lines, reason = "one arm per kind of element")]
fn read_kml(name: &str, text: &str, parts: &mut Parts) -> Result<(), String> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(text);
    let mut stack: Vec<String> = Vec::new();
    let mut found = false;
    let mut content = String::new();
    // The placemark's own name, for the fence area it holds.
    let mut placemark: Option<String> = None;
    loop {
        match reader.read_event() {
            Ok(Event::Start(tag)) => {
                let tag = tag.local_name().as_ref().to_owned();
                if tag == "Placemark" {
                    placemark = None;
                }
                if tag == "name" || tag == "coordinates" {
                    content.clear();
                }
                stack.push(tag);
            }
            Ok(Event::Text(raw)) => content.push_str(&raw.xml10_content()),
            Ok(Event::CData(raw)) => content.push_str(&raw.xml10_content()),
            Ok(Event::GeneralRef(raw)) => {
                let reference = format!("&{};", raw.as_ref());
                content.push_str(
                    &quick_xml::escape::unescape(&reference)
                        .map_err(|error| format!("{name} is not valid KML: {error}."))?,
                );
            }
            Ok(Event::End(_))
                if stack.last().is_some_and(|t| t == "name")
                    && stack.iter().rev().nth(1).is_some_and(|t| t == "Placemark") =>
            {
                let text = content.trim();
                placemark = (!text.is_empty()).then(|| text.to_string());
                content.clear();
                stack.pop();
            }
            Ok(Event::End(_)) if stack.last().is_some_and(|t| t == "coordinates") => {
                let KmlPoints {
                    points,
                    unread,
                    heights,
                } = kml_points(&content);
                if unread > 0 {
                    parts.skipped.push(format!(
                        "{name}: {unread} of the points in it could not be read."
                    ));
                }
                if stack.iter().any(|t| t == "innerBoundaryIs") {
                    parts
                        .skipped
                        .push(format!("{name}: a hole in a polygon was left out."));
                } else if stack.iter().any(|t| t == "Polygon") {
                    let mut points = points;
                    if points.len() > 3 && points.first() == points.last() {
                        points.pop();
                    }
                    if points.len() >= 3 {
                        parts.fence.polygons.push(FencePolygon {
                            id: None,
                            inclusion: true,
                            points,
                            name: placemark.clone(),
                        });
                        found = true;
                    } else {
                        parts
                            .skipped
                            .push(format!("{name}: a polygon with fewer than three corners."));
                    }
                } else if stack.iter().any(|t| t == "LineString") && points.len() < 2 {
                    parts
                        .skipped
                        .push(format!("{name}: a line with fewer than two points."));
                } else if stack.iter().any(|t| t == "LineString") {
                    if heights {
                        parts.line_heights_from.push(name.to_string());
                    }
                    parts.items_from = name.to_string();
                    parts.items.extend(points.into_iter().map(|p| PlanItem {
                        command: 16,
                        frame: PlanFrame::AboveTerrain.mav_frame(),
                        params: [Some(0.0), Some(0.0), Some(0.0), None],
                        latitude_deg: p.latitude_deg,
                        longitude_deg: p.longitude_deg,
                        altitude_m: f64::NAN,
                        autocontinue: true,
                        pattern: None,
                    }));
                    found = true;
                } else if stack.iter().any(|t| t == "Point") {
                    parts
                        .skipped
                        .push(format!("{name}: a single point was left out."));
                }
                content.clear();
                stack.pop();
            }
            Ok(Event::End(_)) => {
                stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(error) => return Err(format!("{name} is not valid KML: {error}.")),
            _ => {}
        }
    }
    if !found {
        return Err(format!("{name} has no polygon or line UXDuck can use."));
    }
    Ok(())
}

/// A KML `coordinates` element's points.
#[derive(Default)]
struct KmlPoints {
    points: Vec<LatLon>,
    /// How many could not be read.
    unread: usize,
    /// Whether any has a height.
    heights: bool,
}

fn kml_points(raw: &str) -> KmlPoints {
    let mut read = KmlPoints::default();
    for tuple in raw.split_whitespace() {
        let mut fields = tuple
            .split(',')
            .map(|field| field.parse::<f64>().ok().filter(|n| n.is_finite()));
        let (lon, lat, height) = (fields.next(), fields.next(), fields.next());
        if let (Some(Some(longitude_deg)), Some(Some(latitude_deg))) = (lon, lat) {
            read.points.push(LatLon {
                latitude_deg,
                longitude_deg,
            });
            read.heights |= height.flatten().is_some_and(|m| m != 0.0);
        } else {
            read.unread += 1;
        }
    }
    read
}

/// A file to save.
#[derive(Clone, Debug, PartialEq)]
pub struct ExportFile {
    pub name: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// One `.plan` with all three parts.
    Qgc,
    /// Mission Planner: `.waypoints`, and `.fen.waypoints`, `.rally.waypoints` when there is a fence or rally points.
    MissionPlanner,
}

fn file_safe(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "plan".into()
    } else {
        cleaned
    }
}

fn param_json(param: Option<f64>) -> Value {
    param.map_or(Value::Null, |p| json!(p))
}

/// A plan written as files.
#[derive(Clone, Debug, PartialEq)]
pub struct Exported {
    pub files: Vec<ExportFile>,
    /// What the files leave out, or the other ground station does otherwise
    /// with them, one line each.
    pub notes: Vec<String>,
}

/// Writes a plan as another ground station's files. `ground` answers how
/// high the ground is, for heights the format measures from elsewhere.
#[must_use]
pub fn export(body: &PlanBody, format: ExportFormat, ground: &mut Ground<'_>) -> Exported {
    let base = file_safe(&body.name);
    let mut notes = Vec::new();
    if !body.fence.is_empty()
        && (body.fence.settings.ceiling_m.is_some() || body.fence.settings.action.is_some())
    {
        notes.push(
            "The fence's ceiling and what happens at the fence are not in the file. They are the vehicle's parameters, so set them there."
                .into(),
        );
    }
    let sent = as_sent(body, format, ground, &mut notes);
    let files = match format {
        ExportFormat::Qgc => vec![ExportFile {
            name: format!("{base}.plan"),
            text: qgc_plan(body, &sent.items, ground, &mut notes),
        }],
        ExportFormat::MissionPlanner => {
            let mut files = vec![ExportFile {
                name: format!("{base}.waypoints"),
                text: wpl(body, &sent.items),
            }];
            if !body.fence.is_empty() {
                files.push(ExportFile {
                    name: format!("{base}.fen.waypoints"),
                    text: wpl(body, &fence_items(&body.fence)),
                });
            }
            if !body.rally.is_empty() {
                files.push(ExportFile {
                    name: format!("{base}.rally.waypoints"),
                    text: wpl(body, &rally_items(&sent)),
                });
            }
            if files.len() > 1 {
                notes.push(
                    "Mission Planner opens one file at a time. In its Plan screen, choose Mission, Fence or Rally over the map, then Load File. A fence opened under Mission becomes mission items."
                        .into(),
                );
            }
            files
        }
    };
    Exported { files, notes }
}

/// Where a file has the plan's home: its own, else its first point.
fn start(body: &PlanBody) -> Option<LatLon> {
    body.planned_home
        .map(|home| LatLon {
            latitude_deg: home.latitude_deg,
            longitude_deg: home.longitude_deg,
        })
        .or_else(|| body.points().first().copied())
}

/// The plan as its files have it. The other ground station sends the
/// vehicle what is in them, so what UXDuck does on an upload is done here:
/// PX4 takes no height above terrain, and flies an item without a place to
/// 0°, 0°. ArduPilot takes one as where the vehicle is. Mission Planner knows
/// that of every item, and QGroundControl of a take-off only.
fn as_sent(
    body: &PlanBody,
    format: ExportFormat,
    ground: &mut Ground<'_>,
    notes: &mut Vec<String>,
) -> PlanBody {
    let px4 = body.autopilot == PlanAutopilot::Px4;
    let mut sent = body.clone();
    sent.items = numbered_from_one(body);
    if format == ExportFormat::Qgc {
        // Its rally points are above home (`qgc_rally`).
        sent.rally.clear();
    }
    if px4 {
        let unknown = above_sea_level(&mut sent, ground);
        if let Some(first) = unknown.first() {
            let others = match unknown.len() - 1 {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            let then = if first.fetching {
                "Export it again in a moment, or"
            } else {
                "Instead,"
            };
            notes.push(format!(
                "This file cannot be uploaded to PX4, which needs the ground's height to fly above it. UXDuck does not know it at {}{others}. {then} measure the plan's heights from home.",
                first.at
            ));
        }
        for (item, planned) in sent.items.iter_mut().zip(&body.items) {
            if item.frame != planned.frame {
                item.altitude_m = (item.altitude_m * 100.0).round() / 100.0;
            }
            item.frame = px4_frame(item.command, item.frame);
        }
    }
    if px4 || format == ExportFormat::Qgc {
        let items = sent.items.iter_mut();
        let given = give_places(
            items.map(|i| (i.command, &mut i.latitude_deg, &mut i.longitude_deg)),
            if px4 { &[] } else { &TAKE_OFFS },
            start(body),
        );
        if let Err(at) = given {
            notes.push(format!(
                "Item {} has no place and the plan has no home, so it is at 0°, 0° in the file. Give the plan a home, then export it again.",
                at + 1
            ));
        }
    }
    sent
}

/// The plan's items as files number them, from 1 after home: a Repeat from
/// item in a PX4 plan counts from 0.
fn numbered_from_one(body: &PlanBody) -> Vec<PlanItem> {
    let shift = 1.0 - first_item_number(body.autopilot);
    let mut items = body.items.clone();
    for item in items.iter_mut().filter(|item| item.command == DO_JUMP) {
        item.params[0] = item.params[0].map(|target| target.trunc() + shift);
    }
    items
}

/// An item as QGroundControl writes one, with the number it is known by.
pub(crate) fn qgc_item(item: &PlanItem, number: usize) -> Value {
    json!({
        "type": "SimpleItem",
        "autoContinue": item.autocontinue,
        "command": item.command,
        "doJumpId": number,
        "frame": item.frame,
        "params": [
            param_json(item.params[0]), param_json(item.params[1]),
            param_json(item.params[2]), param_json(item.params[3]),
            item.latitude_deg, item.longitude_deg, item.altitude_m,
        ],
    })
}

/// How QGroundControl numbers what a height is measured from.
pub(crate) fn qgc_altitude_mode(frame: PlanFrame) -> u8 {
    match frame {
        PlanFrame::AboveHome => 1,
        PlanFrame::AboveSeaLevel => 2,
        PlanFrame::AboveTerrain => 4,
    }
}

/// The items of a `.plan`, from those to send ([`as_sent`]). A survey or a
/// corridor goes as QGroundControl's own, which can be changed there, with
/// the items UXDuck flies for it. One that a Repeat from item lands in goes
/// as its items, as QGroundControl looks for that item outside its surveys
/// only.
fn qgc_items(body: &PlanBody, items: &[PlanItem], notes: &mut Vec<String>) -> Vec<Value> {
    let px4 = body.autopilot == PlanAutopilot::Px4;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an item's number, 0 when it names none"
    )]
    let target = |item: &PlanItem| item.params[0].unwrap_or(0.0) as usize;
    let targets: HashSet<usize> = items
        .iter()
        .filter(|item| item.command == DO_JUMP)
        .map(target)
        .collect();
    let zones = body.fence.polygons.iter().any(|area| !area.inclusion)
        || body.fence.circles.iter().any(|circle| !circle.inclusion);
    let mut out = Vec::with_capacity(items.len());
    let mut at = 0;
    // Where the items of a pattern that goes as its items end.
    let mut items_until = 0;
    while let Some(item) = items.get(at) {
        let number = at + 1;
        let pattern = item
            .pattern
            .as_deref()
            .filter(|_| at >= items_until)
            .and_then(|id| body.patterns.iter().find(|pattern| pattern.id == id));
        if let Some(pattern) = pattern {
            let of = items[at..]
                .iter()
                .take_while(|next| next.pattern == item.pattern)
                .count();
            let made = &items[at..at + of];
            // The ground under one is not known, so no height PX4 takes is.
            let flown = !(px4 && made.iter().any(|item| matches!(item.frame, 10 | 11)));
            let whole = flown && !(number..number + of).any(|n| targets.contains(&n));
            let frame = pattern
                .frame
                .and_then(PlanFrame::from_mav_frame)
                .unwrap_or(body.frame);
            if whole && let Some(saved) = qgc_patterns::write(pattern, frame, made, number) {
                if let PatternShape::Survey { margin_m, .. } = pattern.shape
                    && (zones || margin_m > 0.0)
                {
                    notes.push(format!(
                        "QGroundControl flies {} as UXDuck drew it. If you change it there, QGroundControl draws lanes of its own, which keep no margin and go through exclusion zones.",
                        pattern.id
                    ));
                }
                out.push(saved);
                at += of;
                continue;
            }
            items_until = at + of;
        }
        at += 1;
        if item.command == DO_JUMP && !(1..=items.len()).contains(&target(item)) {
            // QGroundControl opens no file with one of these.
            notes.push(format!(
                "Item {number} repeats from an item the plan does not have, so it is not in the file."
            ));
            continue;
        }
        let mut written = qgc_item(item, number);
        if command_has_position(item.command)
            && let Some(frame) = PlanFrame::from_mav_frame(item.frame)
        {
            // Without these QGroundControl shows a height above terrain as
            // one above sea level.
            written["AltitudeMode"] = json!(qgc_altitude_mode(frame));
            written["Altitude"] = json!(item.altitude_m);
            written["AMSLAltAboveTerrain"] = Value::Null;
            let planned = &body.items[number - 1];
            if px4 && matches!(planned.frame, 10 | 11) && frame != PlanFrame::AboveHome {
                // For PX4 it has the height above terrain to show, and the
                // one above sea level to send. It does not work that out for
                // a file it opens, and without it uploads nothing.
                let worked_out = (frame == PlanFrame::AboveSeaLevel).then_some(item.altitude_m);
                written["AltitudeMode"] = json!(3);
                written["frame"] = json!(PlanFrame::AboveSeaLevel.mav_frame());
                written["Altitude"] = json!(planned.altitude_m);
                written["AMSLAltAboveTerrain"] = json!(worked_out);
                written["params"][6] = json!(worked_out);
            }
        }
        out.push(written);
    }
    out
}

/// What a plan's heights are all measured from, as QGroundControl numbers
/// it: 0 when they differ, so it lets each item have its own.
fn qgc_plan_altitude_mode(body: &PlanBody) -> u8 {
    let mut frames = body
        .items
        .iter()
        .filter(|item| command_has_position(item.command))
        .filter_map(|item| PlanFrame::from_mav_frame(item.frame));
    let first = frames.next().unwrap_or(body.frame);
    if frames.any(|frame| frame != first) {
        return 0;
    }
    match (first, body.autopilot) {
        (PlanFrame::AboveTerrain, PlanAutopilot::Px4) => 3,
        _ => qgc_altitude_mode(first),
    }
}

/// The plan's rally points as QGroundControl has them, each a height above
/// home. One whose height above home cannot be worked out is left out.
fn qgc_rally(body: &PlanBody, ground: &mut Ground<'_>, notes: &mut Vec<String>) -> Vec<Value> {
    let frame_of = |rally: &RallyPoint| {
        rally
            .frame
            .and_then(PlanFrame::from_mav_frame)
            .unwrap_or(body.frame)
    };
    // The ground there, as the vehicle arms on it, else what the plan says.
    let home_m = body
        .rally
        .iter()
        .any(|rally| frame_of(rally) != PlanFrame::AboveHome)
        .then(|| {
            let home = body.planned_home?;
            ground(LatLon {
                latitude_deg: home.latitude_deg,
                longitude_deg: home.longitude_deg,
            })
            .flatten()
            .or(home.altitude_m)
        })
        .flatten();
    let mut left_out = 0;
    let mut points = Vec::with_capacity(body.rally.len());
    for rally in &body.rally {
        let sea_level_m = match frame_of(rally) {
            PlanFrame::AboveHome => None,
            PlanFrame::AboveSeaLevel => Some(Some(rally.altitude_m)),
            PlanFrame::AboveTerrain => Some(
                ground(LatLon {
                    latitude_deg: rally.latitude_deg,
                    longitude_deg: rally.longitude_deg,
                })
                .flatten()
                .map(|there| there + rally.altitude_m),
            ),
        };
        let above_home_m = match sea_level_m {
            None => Some(rally.altitude_m),
            Some(height) => height
                .zip(home_m)
                .map(|(height, home)| ((height - home) * 100.0).round() / 100.0),
        };
        match above_home_m {
            Some(height) => points.push(json!([rally.latitude_deg, rally.longitude_deg, height])),
            None => left_out += 1,
        }
    }
    if left_out > 0 {
        notes.push(format!(
            "{left_out} of {} rally points {} not in the file. QGroundControl measures them from home, and UXDuck does not know the ground height there or at the plan's home. Export again when it does, or measure the plan's heights above home.",
            body.rally.len(),
            if left_out == 1 { "is" } else { "are" }
        ));
    }
    points
}

fn qgc_plan(
    body: &PlanBody,
    sent: &[PlanItem],
    ground: &mut Ground<'_>,
    notes: &mut Vec<String>,
) -> String {
    let home = start(body).unwrap_or(LatLon {
        latitude_deg: 0.0,
        longitude_deg: 0.0,
    });
    let home_m = body.planned_home.and_then(|home| home.altitude_m);
    let items = qgc_items(body, sent, notes);
    let rally = qgc_rally(body, ground, notes);
    let polygons: Vec<Value> = body
        .fence
        .polygons
        .iter()
        .map(|p| {
            json!({
                "inclusion": p.inclusion,
                "polygon": p.points.iter().map(|q| json!([q.latitude_deg, q.longitude_deg])).collect::<Vec<_>>(),
                "version": 1,
            })
        })
        .collect();
    let circles: Vec<Value> = body
        .fence
        .circles
        .iter()
        .map(|c| {
            json!({
                "circle": { "center": [c.center.latitude_deg, c.center.longitude_deg], "radius": c.radius_m },
                "inclusion": c.inclusion,
                "version": 1,
            })
        })
        .collect();
    let mut geo_fence = json!({ "circles": circles, "polygons": polygons, "version": 2 });
    if let Some(point) = body.fence.return_point {
        geo_fence["breachReturn"] = json!([point.latitude_deg, point.longitude_deg, 0]);
    }
    let plan = json!({
        "fileType": "Plan",
        "groundStation": "UXDuck",
        "version": 1,
        "mission": {
            "firmwareType": match body.autopilot { PlanAutopilot::Ardupilot => 3, PlanAutopilot::Px4 => 12 },
            "vehicleType": mav_type_for(body.vehicle_type),
            "globalPlanAltitudeMode": qgc_plan_altitude_mode(body),
            "plannedHomePosition": [home.latitude_deg, home.longitude_deg, home_m.unwrap_or(0.0)],
            "items": items,
            "version": 2,
        },
        "geoFence": geo_fence,
        "rallyPoints": {
            "points": rally,
            "version": 2,
        },
    });
    serde_json::to_string_pretty(&plan).unwrap_or_default() + "\n"
}

/// A row of Mission Planner's. A parameter left open is 0 for ArduPilot, as
/// an upload sends it. PX4 tells the two apart, and "NaN" is how Mission
/// Planner writes and reads it: it refuses a row with "nan".
fn wpl_row(index: usize, item: &PlanItem, autopilot: PlanAutopilot) -> String {
    let open = match autopilot {
        PlanAutopilot::Ardupilot => "0.00000000",
        PlanAutopilot::Px4 => "NaN",
    };
    let p = |i: usize| item.params[i].map_or_else(|| open.to_string(), |v| format!("{v:.8}"));
    format!(
        "{index}\t0\t{}\t{}\t{}\t{}\t{}\t{}\t{:.8}\t{:.8}\t{:.6}\t{}\n",
        item.frame,
        item.command,
        p(0),
        p(1),
        p(2),
        p(3),
        item.latitude_deg,
        item.longitude_deg,
        item.altitude_m,
        u8::from(item.autocontinue)
    )
}

/// Items in Mission Planner's format, home first. Its fence and rally files
/// have home too: Mission Planner leaves out the first row of each.
fn wpl(body: &PlanBody, items: &[PlanItem]) -> String {
    let mut text = String::from("QGC WPL 110\n");
    let home = start(body).unwrap_or(LatLon {
        latitude_deg: 0.0,
        longitude_deg: 0.0,
    });
    let home_alt = body.planned_home.and_then(|h| h.altitude_m).unwrap_or(0.0);
    let home_row = format!(
        "0\t1\t0\t16\t0\t0\t0\t0\t{:.8}\t{:.8}\t{home_alt:.6}\t1\n",
        home.latitude_deg, home.longitude_deg
    );
    text.push_str(&home_row);
    for (index, item) in items.iter().enumerate() {
        text += &wpl_row(index + 1, item, body.autopilot);
    }
    text
}

/// A fence item: `MAV_FRAME_GLOBAL`, as QGroundControl sends them and
/// ArduPilot reads them back; a fence vertex has no height.
fn point_item(command: u16, at: LatLon, param1: f64) -> PlanItem {
    PlanItem {
        command,
        frame: 0,
        params: [Some(param1), Some(0.0), Some(0.0), Some(0.0)],
        latitude_deg: at.latitude_deg,
        longitude_deg: at.longitude_deg,
        altitude_m: 0.0,
        autocontinue: false,
        pattern: None,
    }
}

/// The fence as MAVLink fence items.
#[must_use]
pub fn fence_items(fence: &Fence) -> Vec<PlanItem> {
    let mut items = Vec::new();
    if let Some(point) = fence.return_point {
        items.push(point_item(MAV_CMD_NAV_FENCE_RETURN_POINT, point, 0.0));
    }
    for polygon in &fence.polygons {
        let command = if polygon.inclusion {
            MAV_CMD_NAV_FENCE_POLYGON_VERTEX_INCLUSION
        } else {
            MAV_CMD_NAV_FENCE_POLYGON_VERTEX_EXCLUSION
        };
        items.extend(polygon.points.iter().map(|p| {
            point_item(
                command,
                *p,
                f64::from(u32::try_from(polygon.points.len()).unwrap_or(u32::MAX)),
            )
        }));
    }
    for circle in &fence.circles {
        let command = if circle.inclusion {
            MAV_CMD_NAV_FENCE_CIRCLE_INCLUSION
        } else {
            MAV_CMD_NAV_FENCE_CIRCLE_EXCLUSION
        };
        items.push(point_item(command, circle.center, circle.radius_m));
    }
    items
}

/// The plan's rally points as MAVLink rally items, each in its own frame or
/// the plan's (S128).
#[must_use]
pub fn rally_items(body: &PlanBody) -> Vec<PlanItem> {
    body.rally
        .iter()
        .map(|rally| PlanItem {
            command: MAV_CMD_NAV_RALLY_POINT,
            frame: rally.frame.unwrap_or_else(|| body.frame.mav_frame()),
            params: [Some(0.0); 4],
            latitude_deg: rally.latitude_deg,
            longitude_deg: rally.longitude_deg,
            altitude_m: rally.altitude_m,
            autocontinue: false,
            pattern: None,
        })
        .collect()
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    clippy::unreadable_literal,
    reason = "exact values from files in tests"
)]
mod tests {
    use uxduck_core::domain::plan::SurveyStart;

    use super::*;

    fn file(name: &str, text: &str) -> PlanFile {
        PlanFile {
            name: name.into(),
            text: text.into(),
        }
    }

    fn file_of(exported: &ExportFile) -> PlanFile {
        file(&exported.name, &exported.text)
    }

    const WPL: &str = "QGC WPL 110\n\
0\t1\t0\t16\t0\t0\t0\t0\t-35.363262\t149.165237\t584.000000\t1\n\
1\t0\t3\t22\t0.000000\t0.000000\t0.000000\t0.000000\t0.000000\t0.000000\t25.000000\t1\n\
2\t0\t10\t16\t0.000000\t0.000000\t0.000000\t0.000000\t-35.361\t149.163\t25.000000\t1\n\
3\t0\t10\t16\t0.000000\t0.000000\t0.000000\t0.000000\t-35.360\t149.164\t35.000000\t1\n\
4\t0\t3\t20\t0.000000\t0.000000\t0.000000\t0.000000\t0.000000\t0.000000\t0.000000\t1\n";

    #[test]
    fn mission_planner_waypoints_with_home() {
        let imported = import(&[file("Hill.waypoints", WPL)], PlanVehicleType::Plane).unwrap();
        let body = &imported.body;
        assert_eq!(body.name, "Hill");
        assert!(!imported.vehicle_type_known);
        assert_eq!(body.vehicle_type, PlanVehicleType::Plane);
        assert_eq!(body.items.len(), 4);
        assert_eq!(body.planned_home.unwrap().altitude_m, Some(584.0));
        assert_eq!(body.frame, PlanFrame::AboveTerrain);
        assert_eq!(body.next_altitude_m, 35.0);
        assert!(imported.skipped.is_empty());
    }

    const FENCE_WPL: &str = "QGC WPL 110\n\
0\t0\t3\t5000\t0\t0\t0\t0\t-35.36\t149.16\t0\t0\n\
1\t0\t3\t5001\t3\t0\t0\t0\t-35.35\t149.15\t0\t0\n\
2\t0\t3\t5001\t3\t0\t0\t0\t-35.37\t149.15\t0\t0\n\
3\t0\t3\t5001\t3\t0\t0\t0\t-35.37\t149.17\t0\t0\n\
4\t0\t3\t5004\t25\t0\t0\t0\t-35.36\t149.16\t0\t0\n";

    const RALLY_WPL: &str = "QGC WPL 110\n0\t0\t3\t5100\t0\t0\t0\t0\t-35.365\t149.161\t60\t0\n";

    #[test]
    fn three_mission_planner_files_become_one_plan() {
        let imported = import(
            &[
                file("Field.fen.waypoints", FENCE_WPL),
                file("Field.waypoints", WPL),
                file("Field.rally.waypoints", RALLY_WPL),
            ],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        let body = &imported.body;
        assert_eq!(body.name, "Field");
        assert_eq!(body.items.len(), 4);
        assert_eq!(body.fence.polygons.len(), 1);
        assert_eq!(body.fence.polygons[0].points.len(), 3);
        assert_eq!(body.fence.circles.len(), 1);
        assert!(!body.fence.circles[0].inclusion);
        assert!(body.fence.return_point.is_some());
        assert_eq!(body.rally.len(), 1);
    }

    /// A fence with a corner fewer, a rally point at 0 m or a line at
    /// another height is worse than none, so each says what happened to it.
    #[test]
    fn what_a_file_has_and_the_plan_does_not_is_said() {
        let opened = |name: &str, text: &str| {
            let read = import(&[file(name, text)], PlanVehicleType::Multicopter).unwrap();
            (read.body, read.skipped)
        };
        let plan = json!({
            "fileType": "Plan",
            "mission": { "items": [] },
            "geoFence": {
                "polygons": [
                    { "polygon": [[47.1, 8.1], [47.2, 8.1], [null, 8.2], [47.1, 8.2]] },
                    { "polygon": [[47.1, 8.1], [47.2, 8.1], [47.2, 8.2]] },
                ],
                "circles": [{ "circle": { "center": [null, 8.1], "radius": 60 } }],
            },
            "rallyPoints": { "points": [[47.1, 8.1, 30], [47.2, 8.2, null], [47.3, 8.3]] },
        });
        let (body, skipped) = opened("Field.plan", &plan.to_string());
        assert_eq!(
            skipped,
            [
                "Field.plan: a fence polygon has a corner that could not be read, so it was left out.",
                "Field.plan: a fence circle could not be read.",
                "Field.plan: a rally point could not be read.",
                "Field.plan: a rally point could not be read.",
            ]
        );
        assert_eq!(body.fence.polygons[0].points.len(), 3);
        assert_eq!(
            (body.fence.polygons.len(), body.fence.circles.len()),
            (1, 0)
        );
        assert_eq!(body.rally.len(), 1);

        // A decimal comma is not a setting left open, which "nan" is.
        let row = |command: u16, param1: &str, height: &str| {
            format!("1\t0\t3\t{command}\t{param1}\t0\t0\tnan\t47.1\t8.1\t{height}\t1\n")
        };
        let rows = |row: &str| opened("Box.waypoints", &format!("QGC WPL 110\n{row}"));
        for unreadable in [
            row(16, "0", "nan"),
            row(16, "2,5", "30"),
            row(206, "2,5", "0"),
        ] {
            let (body, skipped) = rows(&unreadable);
            assert!(body.items.is_empty(), "{unreadable}");
            assert_eq!(skipped, ["Box.waypoints: line 2 could not be read."]);
        }
        let (body, skipped) = rows(&row(206, "25", "nan"));
        assert_eq!(
            body.items[0].params,
            [Some(25.0), Some(0.0), Some(0.0), None]
        );
        assert_eq!((body.items[0].altitude_m, skipped.len()), (0.0, 0));

        let kml = |inside: &str| {
            opened(
                "Path.kml",
                &format!("<kml><Document>{inside}</Document></kml>"),
            )
        };
        let line = |points: &str| {
            format!(
                "<Placemark><LineString><coordinates>{points}</coordinates></LineString></Placemark>"
            )
        };
        let (body, skipped) =
            kml(&(line("8.1,47.1,512 8.2,47.2,530 8.3;47.3,540") + &line("8.4,47.4")));
        assert_eq!(body.items.len(), 2);
        assert!(body.items.iter().all(|item| item.altitude_m == 40.0));
        assert_eq!(
            skipped,
            [
                "Path.kml: 1 of the points in it could not be read.",
                "Path.kml: a line with fewer than two points.",
                "Path.kml: the heights on its line were left out. Its waypoints are all 40 m above terrain, so set them before flying.",
            ]
        );
        assert!(kml(&line("8.1,47.1,0 8.2,47.2,0")).1.is_empty());
        let corners = "<Polygon><outerBoundaryIs><LinearRing><coordinates>8.1,47.1 8.2,47.2</coordinates></LinearRing></outerBoundaryIs></Polygon>";
        let (_, skipped) = kml(&(corners.to_owned() + &line("8.1,47.1 8.2,47.2")));
        assert_eq!(
            skipped,
            ["Path.kml: a polygon with fewer than three corners."]
        );
    }

    /// An early QGroundControl kept a place and a height beside an item's
    /// other parameters, and one fence area. QGroundControl 5.1.5 opens such
    /// a plan, without its fence.
    #[test]
    fn a_plan_an_early_qgroundcontrol_saved_opens_whole() {
        let item = |command: u16, params: Value, coordinate: Value| {
            json!({
                "type": "SimpleItem", "autoContinue": true, "command": command,
                "frame": 3, "params": params, "coordinate": coordinate,
            })
        };
        let plan = |polygon: Value| {
            json!({
                "fileType": "Plan",
                "mission": { "firmwareType": 12, "vehicleType": 2, "items": [
                    item(22, json!([15, 0, 0, null]), json!([47.1, 8.1, 20])),
                    item(16, json!([0, 0, 0, null]), json!([47.2, 8.2, 35])),
                    item(206, json!([25, 0, 1, 0]), json!([0, 0, 0])),
                ] },
                "geoFence": { "polygon": polygon, "version": 1 },
                "rallyPoints": { "points": [], "version": 1 },
            })
            .to_string()
        };
        let area = plan(json!([[47.0, 8.0], [47.3, 8.0], [47.3, 8.3]]));
        let read = import(&[file("Old.plan", &area)], PlanVehicleType::Plane).unwrap();
        assert_eq!(read.skipped, [""; 0]);
        let items: Vec<_> = read
            .body
            .items
            .iter()
            .map(|i| (i.command, i.latitude_deg, i.longitude_deg, i.altitude_m))
            .collect();
        assert_eq!(
            items,
            [
                (22, 47.1, 8.1, 20.0),
                (16, 47.2, 8.2, 35.0),
                (206, 0.0, 0.0, 0.0),
            ]
        );
        assert_eq!(
            read.body.items[0].params,
            [Some(15.0), Some(0.0), Some(0.0), None]
        );
        assert_eq!(read.body.fence.polygons.len(), 1);
        assert!(read.body.fence.polygons[0].inclusion);
        assert_eq!(read.body.fence.polygons[0].points.len(), 3);
        // One with no fence has no corners, which is not a fence gone wrong.
        let none = plan(json!([]));
        let read = import(&[file("Old.plan", &none)], PlanVehicleType::Plane).unwrap();
        assert_eq!(read.skipped, [""; 0]);
        assert!(read.body.fence.is_empty());
    }

    /// An earlier UXDuck saved a PX4 plan's take-off so. QGroundControl sent
    /// it as it was, and PX4 flew there.
    #[test]
    fn a_px4_file_with_an_item_at_0_0_says_so() {
        let said = |firmware: u8| {
            let item = |command: u16, place: [f64; 2]| {
                json!({
                    "type": "SimpleItem", "autoContinue": true, "command": command, "frame": 3,
                    "params": [0, 0, 0, null, place[0], place[1], 30],
                })
            };
            let plan = json!({
                "fileType": "Plan",
                "mission": { "firmwareType": firmware, "vehicleType": 2, "items": [
                    item(22, [0.0, 0.0]), item(16, [47.2, 8.2]), item(20, [0.0, 0.0]),
                    item(21, [0.0, 0.0]),
                ] },
            });
            let files = [file("Ridge.plan", &plan.to_string())];
            import(&files, PlanVehicleType::Multicopter)
                .unwrap()
                .skipped
        };
        assert_eq!(
            said(12),
            [
                "Ridge.plan: item 1 is a take-off at 0°, 0°, and PX4 would fly there. 1 more item is there too. UXDuck sets a real position when you upload or export the plan."
            ]
        );
        // ArduPilot takes 0°, 0° as where it is.
        assert_eq!(said(3), [""; 0]);
    }

    /// Mission Planner's Survey (Grid) tool saves its settings and no lanes.
    #[test]
    fn a_survey_saved_in_mission_planners_grid_tool_says_what_to_save_instead() {
        let grid =
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<GridData><alt>100</alt></GridData>";
        let refused = import(&[file("Field.grid", grid)], PlanVehicleType::Plane).unwrap_err();
        assert!(
            refused.starts_with("Field.grid is a survey saved in Mission Planner's Survey (Grid)"),
            "{refused}"
        );
    }

    #[test]
    fn ardupilot_fence_text_closes_its_polygon() {
        let text = "-35.363720\t149.163651\n-35.358738\t149.165070\n-35.359295\t149.154434\n-35.372292\t149.157135\n-35.368290\t149.166809\n-35.358738\t149.165070\n";
        let imported = import(&[file("CMAC-fence.txt", text)], PlanVehicleType::Plane).unwrap();
        assert_eq!(imported.body.fence.polygons[0].points.len(), 4);
        assert_eq!(
            imported.body.fence.return_point.unwrap().latitude_deg,
            -35.363720
        );
    }

    const QGC: &str = r#"{
  "fileType": "Plan", "groundStation": "QGroundControl", "version": 1,
  "geoFence": {"circles": [{"circle": {"center": [47.39, 8.54], "radius": 120}, "inclusion": false, "version": 1}],
               "polygons": [{"inclusion": true, "polygon": [[47.40, 8.54], [47.39, 8.55], [47.38, 8.54]], "version": 1}], "version": 2},
  "mission": {"cruiseSpeed": 15, "firmwareType": 12, "hoverSpeed": 5, "vehicleType": 20, "version": 2,
              "plannedHomePosition": [47.3977, 8.5456, 488],
              "items": [
                {"type": "SimpleItem", "autoContinue": true, "command": 84, "doJumpId": 1, "frame": 3, "params": [0, 0, 0, null, 47.398, 8.546, 50]},
                {"type": "ComplexItem", "complexItemType": "survey", "TransectStyleComplexItem": {"Items": [
                  {"type": "SimpleItem", "autoContinue": true, "command": 16, "doJumpId": 2, "frame": 3, "params": [0, 0, 0, null, 47.399, 8.547, 50]},
                  {"type": "SimpleItem", "autoContinue": true, "command": 16, "doJumpId": 3, "frame": 3, "params": [0, 0, 0, null, 47.400, 8.548, 50]}
                ]}},
                {"type": "ComplexItem", "complexItemType": "StructureScan"}
              ]},
  "rallyPoints": {"points": [[47.39, 8.545, 30]], "version": 2}
}"#;

    #[test]
    fn qgroundcontrol_plan_with_a_survey() {
        let imported = import(&[file("Zurich.plan", QGC)], PlanVehicleType::Multicopter).unwrap();
        let body = &imported.body;
        assert!(imported.vehicle_type_known);
        assert_eq!(body.vehicle_type, PlanVehicleType::Vtol);
        assert_eq!(body.autopilot, PlanAutopilot::Px4);
        assert_eq!(body.items.len(), 3);
        assert_eq!(body.items[0].params[3], None);
        assert_eq!(body.fence.polygons.len(), 1);
        assert_eq!(body.fence.circles[0].radius_m, 120.0);
        assert_eq!(body.rally.len(), 1);
        assert_eq!(imported.skipped.len(), 2, "{:?}", imported.skipped);
        assert!(imported.skipped[0].contains("survey"));
        assert!(imported.skipped[1].contains("StructureScan"));
    }

    /// Items 1, 4, 6, 8 and 11 of QGroundControl's
    /// `test/plans/ArduPilotSITL-ArduCopter.plan`, an item 6 saved after
    /// QGroundControl knew the ground there, and two it cannot have written.
    const QGC_ALTITUDE_MODES: &str = r#"{
  "fileType": "Plan", "groundStation": "QGroundControl", "version": 1,
  "mission": {"version": 2, "firmwareType": 3, "vehicleType": 2, "globalPlanAltitudeMode": 0,
    "cruiseSpeed": 15, "hoverSpeed": 5, "plannedHomePosition": [-35.363261, 149.16523, 584.0],
    "items": [
      {"type": "SimpleItem", "command": 22, "frame": 3, "params": [0, 0, 0, null, -35.3605661, 149.16523, 30], "autoContinue": true, "doJumpId": 1, "AMSLAltAboveTerrain": null, "Altitude": 30, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.363261, 149.1982764, 734.0], "autoContinue": true, "doJumpId": 4, "AMSLAltAboveTerrain": null, "Altitude": 734.0, "AltitudeMode": 2},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.3902103, 149.1982764, null], "autoContinue": true, "doJumpId": 6, "AMSLAltAboveTerrain": null, "Altitude": 80, "AltitudeMode": 3},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.3902103, 149.1982764, 689.0], "autoContinue": true, "doJumpId": 7, "AMSLAltAboveTerrain": 689.0, "Altitude": 80, "AltitudeMode": 3},
      {"type": "SimpleItem", "command": 16, "frame": 10, "params": [0, 0, 0, null, -35.3902103, 149.1321836, 50], "autoContinue": true, "doJumpId": 8, "AMSLAltAboveTerrain": null, "Altitude": 50, "AltitudeMode": 4},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.37, 149.15, 100], "autoContinue": true, "doJumpId": 9, "AMSLAltAboveTerrain": null, "Altitude": 100, "AltitudeMode": 9},
      {"type": "SimpleItem", "command": 16, "frame": 3, "params": [0, 0, 0, null, -35.37, 149.16, null], "autoContinue": true, "doJumpId": 10},
      {"type": "SimpleItem", "command": 21, "frame": 3, "params": [0, 0, 0, null, -35.3605661, 149.16523, 0], "autoContinue": true, "doJumpId": 11, "AMSLAltAboveTerrain": null, "Altitude": 0, "AltitudeMode": 1}
    ]},
  "geoFence": {"version": 2, "polygons": [], "circles": []},
  "rallyPoints": {"version": 2, "points": []}
}"#;

    #[test]
    fn qgc_altitude_modes_keep_their_meaning() {
        let imported = import(
            &[file("ArduPilotSITL-ArduCopter.plan", QGC_ALTITUDE_MODES)],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        let heights: Vec<(u16, Option<PlanFrame>, f64)> = imported
            .body
            .items
            .iter()
            .map(|item| {
                (
                    item.command,
                    PlanFrame::from_mav_frame(item.frame),
                    item.altitude_m,
                )
            })
            .collect();
        assert_eq!(
            heights,
            [
                (22, Some(PlanFrame::AboveHome), 30.0),
                (16, Some(PlanFrame::AboveSeaLevel), 734.0),
                (16, Some(PlanFrame::AboveTerrain), 80.0),
                (16, Some(PlanFrame::AboveTerrain), 80.0),
                (16, Some(PlanFrame::AboveTerrain), 50.0),
                (21, Some(PlanFrame::AboveHome), 0.0),
            ]
        );
        assert_eq!(imported.body.frame, PlanFrame::AboveTerrain);
        assert_eq!(
            imported.skipped,
            [
                "ArduPilotSITL-ArduCopter.plan: item 6 uses a QGroundControl altitude mode UXDuck cannot keep, so it was left out.",
                "ArduPilotSITL-ArduCopter.plan: item 7 has no height, so it was left out.",
            ]
        );
        let mut over_terrain = imported.body.clone();
        over_terrain
            .items
            .retain(|item| item.frame != PlanFrame::AboveSeaLevel.mav_frame());
        let mut ground = |_: LatLon| Some(Some(609.0));
        let below: Vec<_> = crate::plan_checks::check(&over_terrain, &mut ground)
            .into_iter()
            .filter(|check| check.code == "below-ground")
            .collect();
        assert!(below.is_empty(), "{below:?}");
    }

    /// QGroundControl's `test/plans/ArduPilotSITL-ArduCopter.plan`, whole.
    const QGC_ARDUCOPTER_SITL: &str = r#"{
  "fileType": "Plan", "groundStation": "QGroundControl", "version": 1,
  "mission": {"version": 2, "firmwareType": 3, "vehicleType": 2, "globalPlanAltitudeMode": 0,
    "cruiseSpeed": 15, "hoverSpeed": 5, "plannedHomePosition": [-35.363261, 149.16523, 584.0],
    "items": [
      {"type": "SimpleItem", "command": 22, "frame": 3, "params": [0, 0, 0, null, -35.3605661, 149.16523, 30], "autoContinue": true, "doJumpId": 1, "AMSLAltAboveTerrain": null, "Altitude": 30, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 16, "frame": 3, "params": [0, 0, 0, null, -35.3497863, 149.1817532, 60], "autoContinue": true, "doJumpId": 2, "AMSLAltAboveTerrain": null, "Altitude": 60, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 178, "frame": 2, "params": [1, 10, -1, 0, 0, 0, 0], "autoContinue": true, "doJumpId": 3},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.363261, 149.1982764, 734.0], "autoContinue": true, "doJumpId": 4, "AMSLAltAboveTerrain": null, "Altitude": 734.0, "AltitudeMode": 2},
      {"type": "SimpleItem", "command": 201, "frame": 3, "params": [0, 0, 0, 0, -35.3902103, 149.1982764, 0], "autoContinue": true, "doJumpId": 5, "AMSLAltAboveTerrain": null, "Altitude": 0, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 16, "frame": 0, "params": [0, 0, 0, null, -35.3902103, 149.1982764, null], "autoContinue": true, "doJumpId": 6, "AMSLAltAboveTerrain": null, "Altitude": 80, "AltitudeMode": 3},
      {"type": "SimpleItem", "command": 19, "frame": 3, "params": [30, 0, 50, 0, -35.3902103, 149.16523, 100], "autoContinue": true, "doJumpId": 7, "AMSLAltAboveTerrain": null, "Altitude": 100, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 16, "frame": 10, "params": [0, 0, 0, null, -35.3902103, 149.1321836, 50], "autoContinue": true, "doJumpId": 8, "AMSLAltAboveTerrain": null, "Altitude": 50, "AltitudeMode": 4},
      {"type": "SimpleItem", "command": 82, "frame": 3, "params": [0, 0, 0, 0, -35.363261, 149.1321836, 70], "autoContinue": true, "doJumpId": 9, "AMSLAltAboveTerrain": null, "Altitude": 70, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 16, "frame": 3, "params": [0, 0, 0, null, -35.3408032, 149.143199, 15], "autoContinue": true, "doJumpId": 10, "AMSLAltAboveTerrain": null, "Altitude": 15, "AltitudeMode": 1},
      {"type": "SimpleItem", "command": 21, "frame": 3, "params": [0, 0, 0, null, -35.3605661, 149.16523, 0], "autoContinue": true, "doJumpId": 11, "AMSLAltAboveTerrain": null, "Altitude": 0, "AltitudeMode": 1}
    ]},
  "geoFence": {"version": 2, "polygons": [], "circles": []},
  "rallyPoints": {"version": 2, "points": []}
}"#;

    #[test]
    fn qgc_sitl_plan_has_nothing_below_the_ground_around_its_look_at() {
        let imported = import(
            &[file("ArduPilotSITL-ArduCopter.plan", QGC_ARDUCOPTER_SITL)],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        assert!(imported.skipped.is_empty(), "{:?}", imported.skipped);
        assert_eq!(imported.body.items[4].command, 201);
        // Rising from home's 584 m to about 611 m at the plan's south edge.
        let mut ground = |at: LatLon| {
            Some(Some(
                584.0 + (-35.363_261 - at.latitude_deg).max(0.0) * 1000.0,
            ))
        };
        let checks = crate::plan_checks::check(&imported.body, &mut ground);
        assert!(
            !checks
                .iter()
                .any(|check| check.severity == crate::plan_checks::Severity::Error),
            "{checks:?}"
        );
    }

    #[test]
    fn qgc_surveys_and_corridors_become_patterns() {
        let plan = r#"{"fileType": "Plan", "version": 1, "groundStation": "QGroundControl",
          "mission": {"version": 2, "firmwareType": 3, "vehicleType": 2, "cruiseSpeed": 15, "hoverSpeed": 5,
            "plannedHomePosition": [-35.3632, 149.1652, 584],
            "items": [
              {"type": "SimpleItem", "command": 22, "frame": 3, "params": [0,0,0,null,0,0,30], "autoContinue": true, "doJumpId": 1, "AMSLAltAboveTerrain": null, "Altitude": 30, "AltitudeMode": 1},
              {"type": "ComplexItem", "complexItemType": "survey", "version": 5, "angle": 0, "entryLocation": 0,
               "flyAlternateTransects": false, "splitConcavePolygons": false,
               "polygon": [[-35.3600, 149.1600], [-35.3600, 149.1622], [-35.3618, 149.1622], [-35.3618, 149.1600]],
               "TransectStyleComplexItem": {"version": 1, "TurnAroundDistance": 10, "Refly90Degrees": false,
                 "CameraTriggerInTurnAround": true, "FollowTerrain": false, "HoverAndCapture": false,
                 "CameraCalc": {"version": 1, "CameraName": "Manual (no camera specs)", "AdjustedFootprintSide": 25,
                   "AdjustedFootprintFrontal": 25, "DistanceToSurface": 60, "DistanceToSurfaceRelative": true},
                 "Items": [], "VisualTransectPoints": []}},
              {"type": "ComplexItem", "complexItemType": "CorridorScan", "version": 2, "CorridorWidth": 50, "EntryPoint": 0,
               "polyline": [[-35.3650, 149.1600], [-35.3650, 149.1650]],
               "TransectStyleComplexItem": {"version": 1, "TurnAroundDistance": 0, "Refly90Degrees": false,
                 "CameraCalc": {"version": 1, "CameraName": "Manual (no camera specs)", "AdjustedFootprintSide": 25,
                   "DistanceToSurface": 40, "DistanceToSurfaceRelative": true},
                 "Items": [], "VisualTransectPoints": []}},
              {"type": "SimpleItem", "command": 20, "frame": 2, "params": [0,0,0,0,0,0,0], "autoContinue": true, "doJumpId": 9}
            ]},
          "geoFence": {"version": 2, "polygons": [], "circles": []},
          "rallyPoints": {"version": 2, "points": []}}"#;
        let imported = import(&[file("Field.plan", plan)], PlanVehicleType::Multicopter).unwrap();
        let body = imported.body;
        assert!(imported.skipped.is_empty(), "{:?}", imported.skipped);
        assert_eq!(body.patterns.len(), 2);
        let PatternShape::Survey {
            spacing_m,
            turnaround_m,
            altitude_m,
            ref area,
            ..
        } = body.patterns[0].shape
        else {
            panic!("{:?}", body.patterns[0]);
        };
        assert_eq!(
            (spacing_m, turnaround_m, altitude_m, area.len()),
            (25.0, 10.0, 60.0, 4)
        );
        assert_eq!(body.patterns[1].id, "corridor-1");
        // Take-off, the survey's lanes, the corridor's two lanes, return.
        assert_eq!(body.items[0].command, 22);
        assert_eq!(body.items.last().unwrap().command, 20);
        let count = |id: &str, command: u16| {
            body.items
                .iter()
                .filter(|i| i.pattern.as_deref() == Some(id) && i.command == command)
                .count()
        };
        assert_eq!((count("survey-1", 16), count("corridor-1", 16)), (16, 4));
        // The survey's photos every 25 m, started on each of its lanes and
        // stopped at the end. The corridor has none.
        let photos: Vec<Option<f64>> = body
            .items
            .iter()
            .filter(|i| i.command == 206)
            .map(|i| i.params[0])
            .collect();
        assert_eq!(photos, [vec![Some(25.0); 8], vec![Some(0.0)]].concat());
        assert_eq!(count("survey-1", 206), 9);
        assert!(
            body.items
                .iter()
                .all(|i| i.latitude_deg != 0.0 || matches!(i.command, 20 | 22 | 206))
        );
    }

    #[test]
    fn kml_polygon_and_line() {
        let kml = r#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document>
          <Placemark><name> North &amp; south &#937; <![CDATA[<field>]]> </name><Polygon><outerBoundaryIs><LinearRing><coordinates>
            8.54,47.40,0 8.55,47.39,0 8.54,47.38,0 8.54,47.40,0
          </coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
          <Placemark><LineString><coordinates>8.50,47.30 8.51,47.31</coordinates></LineString></Placemark>
        </Document></kml>"#;
        let imported = import(&[file("Area.kml", kml)], PlanVehicleType::Multicopter).unwrap();
        assert_eq!(imported.body.fence.polygons[0].points.len(), 3);
        assert_eq!(
            imported.body.fence.polygons[0].name.as_deref(),
            Some("North & south Ω <field>")
        );
        assert_eq!(imported.body.items.len(), 2);
        assert_eq!(imported.body.items[1].latitude_deg, 47.31);
        assert_eq!(imported.body.items[1].altitude_m, 40.0);
    }

    #[test]
    fn unreadable_files_say_so() {
        assert!(
            import(
                &[file("notes.txt", "hello world")],
                PlanVehicleType::Multicopter
            )
            .is_err()
        );
        assert!(
            import(
                &[file("x.json", "{\"a\": 1}")],
                PlanVehicleType::Multicopter
            )
            .is_err()
        );
        assert!(import(&[], PlanVehicleType::Multicopter).is_err());
    }

    #[test]
    fn exports_read_back_the_same() {
        let imported = import(
            &[
                file("Field.fen.waypoints", FENCE_WPL),
                file("Field.waypoints", WPL),
                file("Field.rally.waypoints", RALLY_WPL),
            ],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        for format in [ExportFormat::Qgc, ExportFormat::MissionPlanner] {
            let files: Vec<PlanFile> = export(&imported.body, format, &mut |_| None)
                .files
                .into_iter()
                .map(|f| PlanFile {
                    name: f.name,
                    text: f.text,
                })
                .collect();
            let again = import(&files, PlanVehicleType::Multicopter).unwrap();
            assert_eq!(again.body.items, imported.body.items, "{format:?}");
            assert_eq!(
                again.body.fence.polygons, imported.body.fence.polygons,
                "{format:?}"
            );
            assert_eq!(
                again.body.fence.circles, imported.body.fence.circles,
                "{format:?}"
            );
            assert_eq!(again.body.rally, imported.body.rally, "{format:?}");
            assert_eq!(again.body.name, "Field", "{format:?}");
        }
    }

    macro_rules! qgc_saved {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../tests/fixtures/qgroundcontrol/", $name, ".plan")),
                include_str!(concat!(
                    "../tests/fixtures/qgroundcontrol/",
                    $name,
                    ".sent.json"
                )),
            )
        };
    }

    /// Plans QGroundControl 5.1.5 saved, and what it sent a vehicle for each.
    const QGC_SAVED: [(&str, &str, &str); 17] = [
        qgc_saved!("corridor"),
        qgc_saved!("fence-and-rally"),
        qgc_saved!("fixed-wing-landing"),
        qgc_saved!("fixed-wing-landing-all-options"),
        qgc_saved!("fixed-wing-landing-anticlockwise-speed-amsl"),
        qgc_saved!("fixed-wing-landing-no-loiter"),
        qgc_saved!("jump-after-survey"),
        qgc_saved!("structure-scan"),
        qgc_saved!("structure-scan-from-bottom"),
        qgc_saved!("survey-amsl"),
        qgc_saved!("survey-calc-above-terrain"),
        qgc_saved!("survey-hover-capture"),
        qgc_saved!("survey-mixed"),
        qgc_saved!("survey-relative"),
        qgc_saved!("survey-terrain-frame"),
        qgc_saved!("vtol-landing"),
        qgc_saved!("vtol-landing-no-loiter"),
    ];

    fn saved(name: &str) -> Imported {
        let (_, plan, _) = QGC_SAVED.iter().find(|(n, ..)| *n == name).unwrap();
        import(&[file("Field.plan", plan)], PlanVehicleType::Multicopter).unwrap()
    }

    /// That items are the ones QGroundControl sent, home left out.
    fn assert_sent(name: &str, items: &[PlanItem], sent: &Value) {
        let sent = &sent.as_array().unwrap()[1..];
        assert_eq!(items.len(), sent.len(), "{name}");
        for (i, (item, sent)) in items.iter().zip(sent).enumerate() {
            let number = |key: &str| sent[key].as_f64();
            let near = |ours: f64, key: &str, scale: f64, within: f64| {
                // A place QGroundControl leaves open is sent as the least
                // integer, and a height as NaN.
                let theirs = number(key).filter(|n| *n != f64::from(i32::MIN));
                let same = (ours - theirs.unwrap_or(0.0) / scale).abs() < within;
                assert!(
                    same,
                    "{name}, item {}: {key} {theirs:?}, ours {ours}",
                    i + 1
                );
            };
            assert_eq!(Some(f64::from(item.command)), number("command"), "{name}");
            assert_eq!(Some(f64::from(item.frame)), number("frame"), "{name}");
            for (param, key) in item
                .params
                .iter()
                .zip(["param1", "param2", "param3", "param4"])
            {
                assert_eq!(
                    param.is_some(),
                    number(key).is_some(),
                    "{name}: {key} {item:?}"
                );
                near(param.unwrap_or(0.0), key, 1.0, 1e-4);
            }
            // Degrees sent as integers, to 0.3 m of where QGroundControl put it.
            let (scale, within) = match PlanFrame::from_mav_frame(item.frame) {
                Some(_) => (1e7, 3e-6),
                None => (1.0, 1e-9),
            };
            near(item.latitude_deg, "x", scale, within);
            near(item.longitude_deg, "y", scale, within);
            near(item.altitude_m, "z", 1.0, 1e-3);
        }
    }

    #[test]
    fn a_plan_qgroundcontrol_saved_opens_as_the_mission_it_sends() {
        for (name, plan, sent) in QGC_SAVED {
            let imported =
                import(&[file("Field.plan", plan)], PlanVehicleType::Multicopter).unwrap();
            let sent: Value = serde_json::from_str(sent).unwrap();
            let mission = sent.get("mission").unwrap_or(&sent);
            assert_sent(name, &imported.body.items, mission);
            let said: Vec<&str> = imported.skipped.iter().map(String::as_str).collect();
            match name {
                "structure-scan" | "structure-scan-from-bottom" => assert_eq!(
                    said,
                    [
                        "Field.plan: the structure scan became its 18 items. It cannot be changed as a structure scan yet."
                    ]
                ),
                "fence-and-rally" => assert_eq!(
                    said,
                    [
                        "Field.plan: the fence's return point has a height, 45 m, which UXDuck leaves out. ArduPilot does not use it either. A plane returns at the height in its FENCE_RET_ALT parameter."
                    ]
                ),
                _ => assert!(said.is_empty(), "{name}: {said:?}"),
            }
        }
    }

    /// QGroundControl's rally points are above home in every plan, this one
    /// planned above sea level among them.
    #[test]
    fn qgroundcontrol_rally_points_stay_above_home() {
        let body = saved("fence-and-rally").body;
        assert_eq!(body.frame, PlanFrame::AboveSeaLevel);
        let heights: Vec<(f64, u8)> = rally_items(&body)
            .iter()
            .map(|item| (item.altitude_m, item.frame))
            .collect();
        assert_eq!(heights, [(25.0, 3), (35.0, 3)]);
    }

    /// Everything UXDuck writes for QGroundControl opens as the same plan.
    #[test]
    fn a_plan_qgroundcontrol_saved_survives_the_way_there_and_back() {
        for (name, plan, sent) in QGC_SAVED {
            let body = import(&[file("Field.plan", plan)], PlanVehicleType::Multicopter)
                .unwrap()
                .body;
            let exported = export(&body, ExportFormat::Qgc, &mut |_| None);
            assert!(exported.notes.is_empty(), "{name}: {:?}", exported.notes);
            let again = import(
                &[file("Field.plan", &exported.files[0].text)],
                PlanVehicleType::Multicopter,
            )
            .unwrap();
            let sent: Value = serde_json::from_str(sent).unwrap();
            assert_sent(
                name,
                &again.body.items,
                sent.get("mission").unwrap_or(&sent),
            );
            assert_eq!(again.body.fence, body.fence, "{name}");
            assert_eq!(again.body.rally, body.rally, "{name}");
            let surveys = |body: &PlanBody| {
                body.patterns
                    .iter()
                    .filter(|p| matches!(p.shape, PatternShape::Survey { .. }))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            assert_eq!(surveys(&again.body), surveys(&body), "{name}");
        }
    }

    const HOME: LatLon = LatLon {
        latitude_deg: -35.363261,
        longitude_deg: 149.16523,
    };

    fn step(command: u16, frame: u8, params: [Option<f64>; 4], at: LatLon, m: f64) -> PlanItem {
        PlanItem {
            command,
            frame,
            params,
            latitude_deg: at.latitude_deg,
            longitude_deg: at.longitude_deg,
            altitude_m: m,
            autocontinue: true,
            pattern: None,
        }
    }

    /// A plan as the app makes one: a take-off with no place, two waypoints,
    /// a repeat from the first and a return, all in the plan's frame.
    fn made(autopilot: PlanAutopilot, frame: PlanFrame) -> PlanBody {
        let mut body = PlanBody::new("Field".into(), PlanVehicleType::Multicopter, autopilot);
        body.frame = frame;
        body.planned_home = Some(PlannedHome {
            latitude_deg: HOME.latitude_deg,
            longitude_deg: HOME.longitude_deg,
            altitude_m: Some(584.0),
        });
        let nowhere = LatLon {
            latitude_deg: 0.0,
            longitude_deg: 0.0,
        };
        let at = |latitude_deg, longitude_deg| LatLon {
            latitude_deg,
            longitude_deg,
        };
        let (frame, open) = (frame.mav_frame(), [Some(0.0), Some(0.0), Some(0.0), None]);
        let repeat = [
            Some(1.0 + first_item_number(autopilot)),
            Some(2.0),
            Some(0.0),
            Some(0.0),
        ];
        body.items = vec![
            step(22, frame, open, nowhere, 40.0),
            step(16, frame, open, at(-35.3615, 149.163), 40.0),
            step(16, frame, open, at(-35.36, 149.166), 40.0),
            step(DO_JUMP, frame, repeat, nowhere, 0.0),
            step(20, frame, [Some(0.0); 4], nowhere, 0.0),
        ];
        body
    }

    /// A survey over a field with corners 1 km apart, from the north-west
    /// round, added after the plan's items.
    fn with_survey(mut body: PlanBody, start: Option<SurveyStart>, angle_deg: f64) -> PlanBody {
        let corner = |latitude_deg, longitude_deg| LatLon {
            latitude_deg,
            longitude_deg,
        };
        body.patterns.push(PlanPattern {
            id: "survey-1".into(),
            shape: PatternShape::Survey {
                area: vec![
                    corner(-35.358, 149.16),
                    corner(-35.358, 149.17),
                    corner(-35.368, 149.17),
                    corner(-35.368, 149.16),
                ],
                spacing_m: 100.0,
                angle_deg,
                turnaround_m: 0.0,
                altitude_m: 60.0,
                crosshatch: false,
                margin_m: 0.0,
                start,
                shortest: false,
                photo_every_m: Some(25.0),
            },
            frame: None,
            kept_for: None,
        });
        assert_eq!(crate::plan_patterns::expand(&mut body), None);
        body
    }

    /// The items of the `.plan` a body goes out as, and what is said of it.
    fn sent_to_qgc(body: &PlanBody, ground_m: Option<f64>) -> (Vec<Value>, Vec<String>) {
        let exported = export(body, ExportFormat::Qgc, &mut |_| ground_m.map(Some));
        let plan: Value = serde_json::from_str(&exported.files[0].text).unwrap();
        let items = plan["mission"]["items"].as_array().unwrap().clone();
        (items, exported.notes)
    }

    /// PX4 has no height above terrain. QGroundControl 5.1.5 keeps the one
    /// above sea level beside it, never works that out for a file it opens,
    /// and says "Plan is waiting on terrain data" to an upload without it.
    #[test]
    fn a_px4_plan_above_terrain_goes_out_with_its_heights_above_sea_level() {
        let body = with_survey(
            made(PlanAutopilot::Px4, PlanFrame::AboveTerrain),
            Some(SurveyStart::SouthWest),
            0.0,
        );
        let (items, notes) = sent_to_qgc(&body, Some(586.25));
        assert_eq!(notes, [""; 0]);
        for item in &items[1..3] {
            assert_eq!(item["AltitudeMode"], 3);
            assert_eq!(item["Altitude"], 40.0);
            assert_eq!(item["AMSLAltAboveTerrain"], 626.25);
            assert_eq!(item["params"][6], 626.25);
            assert_eq!(item["frame"], 0);
        }
        // One survey still, above terrain, with the lanes PX4 is sent.
        let survey = &items[5]["TransectStyleComplexItem"];
        assert_eq!(survey["CameraCalc"]["DistanceMode"], 3);
        assert_eq!(survey["CameraCalc"]["DistanceToSurface"], 60.0);
        assert_eq!(survey["Items"][0]["frame"], 0);
        assert_eq!(survey["Items"][0]["params"][6], 646.25);
        // Its own missions are the same, so it opens as the plan it was.
        let file = &export(&body, ExportFormat::Qgc, &mut |_| Some(Some(586.25))).files[0];
        let again = import(&[file_of(file)], PlanVehicleType::Plane).unwrap();
        assert_eq!(again.skipped, [""; 0]);
        assert_eq!(again.body.frame, PlanFrame::AboveTerrain);
        assert_eq!(again.body.items[1..3], body.items[1..3]);
        assert_eq!(again.body.patterns[0].shape, body.patterns[0].shape);
        // Mission Planner sends each as it is in the file too.
        let mission = export(&body, ExportFormat::MissionPlanner, &mut |_| {
            Some(Some(586.25))
        });
        let rows: Vec<&str> = mission.files[0].text.lines().collect();
        assert!(rows[3].starts_with("2\t0\t0\t16\t"), "{}", rows[3]);
        assert!(rows[3].ends_with("\t626.250000\t1"), "{}", rows[3]);
    }

    #[test]
    fn a_px4_plan_over_unknown_ground_says_it_cannot_be_uploaded() {
        let body = with_survey(made(PlanAutopilot::Px4, PlanFrame::AboveTerrain), None, 0.0);
        let points = body.items.iter().filter(|i| i.command == 16).count();
        let (items, notes) = sent_to_qgc(&body, None);
        assert_eq!(
            notes,
            [format!(
                "This file cannot be uploaded to PX4, which needs the ground's height to fly above it. UXDuck does not know it at item 2 and {} more. Export it again in a moment, or measure the plan's heights from home.",
                points - 1
            )]
        );
        assert_eq!(items[1]["Altitude"], 40.0);
        assert_eq!(items[1]["params"][6], Value::Null);
        // ArduPilot flies above terrain by itself, and needs nothing.
        let body = made(PlanAutopilot::Ardupilot, PlanFrame::AboveTerrain);
        let (items, notes) = sent_to_qgc(&body, None);
        assert_eq!(notes, [""; 0]);
        assert_eq!(items[1]["AltitudeMode"], 4);
        assert_eq!(
            (&items[1]["frame"], &items[1]["params"][6]),
            (&json!(10), &json!(40.0))
        );
    }

    /// PX4 flies to the place it is given, so 0°, 0° is off Africa. For
    /// ArduPilot QGroundControl has no place for a take-off, and draws it at
    /// home. Any other it would draw off Africa.
    #[test]
    fn an_item_without_a_place_goes_out_with_one() {
        let place = |item: &Value| (item["params"][4].clone(), item["params"][5].clone());
        let home = (json!(HOME.latitude_deg), json!(HOME.longitude_deg));
        let mut px4 = made(PlanAutopilot::Px4, PlanFrame::AboveHome);
        let (items, notes) = sent_to_qgc(&px4, None);
        assert_eq!(notes, [""; 0]);
        assert_eq!(place(&items[0]), home);
        // PX4 refuses a command with no place in a frame that has one.
        assert_eq!(
            (&items[3]["frame"], &items[4]["frame"]),
            (&json!(2), &json!(2))
        );
        let mission = export(&px4, ExportFormat::MissionPlanner, &mut |_| None);
        let take_off = mission.files[0].text.lines().nth(2).unwrap();
        assert!(
            take_off.contains("\t-35.36326100\t149.16523000\t"),
            "{take_off}"
        );

        let mut ardupilot = made(PlanAutopilot::Ardupilot, PlanFrame::AboveHome);
        let (items, _) = sent_to_qgc(&ardupilot, None);
        assert_eq!(place(&items[0]), (json!(0.0), json!(0.0)));
        // Any other has one on both: where the flight is by then.
        for body in [&mut px4, &mut ardupilot] {
            for command in [19, 21] {
                body.items[4].command = command;
                let (items, _) = sent_to_qgc(body, None);
                assert_eq!(place(&items[4]), place(&items[2]));
            }
        }
        // Mission Planner knows that 0°, 0° is where an ArduPilot is.
        let mission = export(&ardupilot, ExportFormat::MissionPlanner, &mut |_| None);
        let landing = mission.files[0].text.lines().nth(6).unwrap();
        assert!(landing.contains("\t0.00000000\t0.00000000\t"), "{landing}");
        // With no home and no other place there is none to give it.
        px4.planned_home = None;
        px4.items.truncate(1);
        let (_, notes) = sent_to_qgc(&px4, None);
        assert_eq!(
            notes,
            [
                "Item 1 has no place and the plan has no home, so it is at 0°, 0° in the file. Give the plan a home, then export it again."
            ]
        );
    }

    /// QGroundControl 5.1.5 starts this field, drawn from the north-west
    /// round, at 0 north-west, 1 north-east, 2 south-west and 3 south-east.
    #[test]
    fn a_survey_keeps_its_corner_once_changed_in_qgroundcontrol() {
        let entry = |start, angle_deg| {
            let body = with_survey(
                made(PlanAutopilot::Ardupilot, PlanFrame::AboveHome),
                Some(start),
                angle_deg,
            );
            sent_to_qgc(&body, None).0[5]["entryLocation"].clone()
        };
        for (start, number) in [
            (SurveyStart::NorthWest, 0),
            (SurveyStart::NorthEast, 1),
            (SurveyStart::SouthWest, 2),
            (SurveyStart::SouthEast, 3),
        ] {
            assert_eq!(entry(start, 0.0), number, "{start:?}");
            // The opposite angle has the same lanes.
            assert_eq!(entry(start, 180.0), number, "{start:?}");
        }
        // Each plan it saved comes back with the corner and photos it had.
        for (name, plan, _) in QGC_SAVED {
            let theirs: Value = serde_json::from_str(plan).unwrap();
            let theirs = theirs["mission"]["items"].as_array().unwrap();
            let (ours, _) = sent_to_qgc(&saved(name).body, None);
            for (ours, theirs) in ours.iter().zip(theirs) {
                for key in ["entryLocation", "EntryPoint"] {
                    assert_eq!(ours.get(key), theirs.get(key), "{name}");
                }
                let of = |item: &Value| item["TransectStyleComplexItem"]["CameraShots"].clone();
                // At stops it counts a photo fewer on each lane than it takes.
                if name != "survey-hover-capture" && ours["type"] == "ComplexItem" {
                    assert_eq!(of(ours), of(theirs), "{name}");
                }
            }
        }
    }

    /// A file counts items from 1, after home, whatever the autopilot. PX4
    /// counts its own from 0, so a number copied as it is names the next one.
    #[test]
    fn a_repeat_names_the_same_item_in_a_file_and_in_the_plan() {
        for autopilot in [PlanAutopilot::Ardupilot, PlanAutopilot::Px4] {
            let mut body = made(autopilot, PlanFrame::AboveHome);
            for (at, waypoint) in [(1, "the first waypoint"), (0, "the take-off")] {
                #[allow(clippy::cast_precision_loss, reason = "an item's number")]
                let named = |autopilot| Some(at as f64 + first_item_number(autopilot));
                body.items[3].params[0] = named(autopilot);
                let (items, notes) = sent_to_qgc(&body, None);
                assert_eq!(notes, [""; 0]);
                assert_eq!(
                    items[3]["params"][0].as_f64(),
                    items[at]["doJumpId"].as_f64(),
                    "{autopilot:?}, {waypoint}"
                );
                for format in [ExportFormat::Qgc, ExportFormat::MissionPlanner] {
                    let file = file_of(&export(&body, format, &mut |_| None).files[0]);
                    let again = import(&[file], PlanVehicleType::Multicopter).unwrap();
                    assert_eq!(again.skipped, [""; 0]);
                    // A waypoint file does not say which autopilot it is for.
                    assert_eq!(
                        again.body.items[3].params[0],
                        named(again.body.autopilot),
                        "{autopilot:?}, {format:?}, {waypoint}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_repeat_from_no_item_is_said_and_left_out_for_qgroundcontrol() {
        let mut body = made(PlanAutopilot::Px4, PlanFrame::AboveHome);
        body.items[3].params[0] = Some(40.0);
        let (items, notes) = sent_to_qgc(&body, None);
        assert_eq!(items.len(), 4);
        assert_eq!(
            notes,
            ["Item 4 repeats from an item the plan does not have, so it is not in the file."]
        );
        let text = WPL.replace("4\t0\t3\t20\t0.000000", "4\t0\t3\t177\t40.000000");
        let imported = import(&[file("Hill.waypoints", &text)], PlanVehicleType::Plane).unwrap();
        assert_eq!(imported.body.items.len(), 4);
        assert_eq!(
            imported.skipped,
            [
                "Hill.waypoints: item 4 repeats from item 40, which is not in the file. Choose the item again before flying."
            ]
        );
    }

    /// QGroundControl looks for the item a repeat names outside its surveys
    /// only, so a survey one lands in goes as its items.
    #[test]
    fn a_survey_a_repeat_lands_in_goes_out_as_its_items() {
        let mut body = with_survey(
            made(PlanAutopilot::Ardupilot, PlanFrame::AboveHome),
            None,
            0.0,
        );
        assert_eq!(sent_to_qgc(&body, None).0[5]["type"], "ComplexItem");
        body.items[3].params[0] = Some(8.0);
        let (items, _) = sent_to_qgc(&body, None);
        assert_eq!(items.len(), body.items.len());
        assert!(items.iter().all(|item| item["type"] == "SimpleItem"));
    }

    #[test]
    fn heights_from_different_places_each_go_out_as_they_are() {
        let mut body = made(PlanAutopilot::Ardupilot, PlanFrame::AboveHome);
        (body.items[1].frame, body.items[1].altitude_m) = (0, 650.0);
        body.items[2].frame = 10;
        let exported = export(&body, ExportFormat::Qgc, &mut |_| None);
        let plan: Value = serde_json::from_str(&exported.files[0].text).unwrap();
        assert_eq!(plan["mission"]["globalPlanAltitudeMode"], 0);
        let heights: Vec<Value> = plan["mission"]["items"].as_array().unwrap()[..3]
            .iter()
            .map(|item| json!([item["AltitudeMode"], item["frame"], item["Altitude"]]))
            .collect();
        assert_eq!(
            heights,
            [
                json!([1, 3, 40.0]),
                json!([2, 0, 650.0]),
                json!([4, 10, 40.0])
            ]
        );
        body.items[1].frame = 3;
        body.items[2].frame = 3;
        let exported = export(&body, ExportFormat::Qgc, &mut |_| None);
        let plan: Value = serde_json::from_str(&exported.files[0].text).unwrap();
        assert_eq!(plan["mission"]["globalPlanAltitudeMode"], 1);
    }

    /// QGroundControl measures a rally point from home whatever the plan is
    /// measured from, so a height copied as it is would be another height.
    #[test]
    fn rally_points_go_to_qgroundcontrol_as_heights_above_home() {
        let mut body = made(PlanAutopilot::Ardupilot, PlanFrame::AboveSeaLevel);
        let rally = |frame, altitude_m| RallyPoint {
            latitude_deg: -35.36,
            longitude_deg: 149.16,
            altitude_m,
            frame,
            name: None,
        };
        body.rally = vec![
            rally(None, 650.0),
            rally(Some(10), 30.0),
            rally(Some(3), 25.0),
        ];
        let heights = |home_m: Option<f64>, there_m: Option<f64>| {
            let mut ground = |at: LatLon| Some(if at == HOME { home_m } else { there_m });
            let exported = export(&body, ExportFormat::Qgc, &mut ground);
            let plan: Value = serde_json::from_str(&exported.files[0].text).unwrap();
            let points = plan["rallyPoints"]["points"].as_array().unwrap();
            let heights: Vec<f64> = points.iter().map(|p| p[2].as_f64().unwrap()).collect();
            (heights, exported.notes)
        };
        assert_eq!(
            heights(Some(580.0), Some(600.0)),
            (vec![70.0, 50.0, 25.0], vec![])
        );
        // Home's own height, 584 m, is what is left to measure from.
        assert_eq!(
            heights(None, None),
            (
                vec![66.0, 25.0],
                vec![
                    "1 of 3 rally points is not in the file. QGroundControl measures them from home, and UXDuck does not know the ground height there or at the plan's home. Export again when it does, or measure the plan's heights above home.".into()
                ]
            )
        );
        // Mission Planner has each point's own.
        let files = export(&body, ExportFormat::MissionPlanner, &mut |_| None).files;
        let again = import(&[file_of(&files[1])], PlanVehicleType::Plane).unwrap();
        let frames: Vec<Option<u8>> = rally_items(&again.body)
            .iter()
            .map(|item| Some(item.frame))
            .collect();
        assert_eq!(frames, [Some(0), Some(10), Some(3)]);
    }

    /// Mission Planner takes the first row of each file as home, so without
    /// one it lost a fence's first corner and the first rally point. It
    /// refuses a whole file with "nan" in it, and reads "NaN".
    #[test]
    fn mission_planner_files_have_a_home_row_and_no_nan_it_refuses() {
        let mut body = made(PlanAutopilot::Px4, PlanFrame::AboveHome);
        let fence = import(&[file("a.waypoints", FENCE_WPL)], PlanVehicleType::Plane).unwrap();
        body.fence = fence.body.fence;
        body.rally.push(RallyPoint {
            latitude_deg: -35.36,
            longitude_deg: 149.16,
            altitude_m: 30.0,
            frame: None,
            name: None,
        });
        let exported = export(&body, ExportFormat::MissionPlanner, &mut |_| None);
        let names: Vec<&str> = exported.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Field.waypoints",
                "Field.fen.waypoints",
                "Field.rally.waypoints"
            ]
        );
        assert_eq!(exported.notes.len(), 1, "{:?}", exported.notes);
        assert!(exported.notes[0].contains("choose Mission, Fence or Rally"));
        for (file, rows) in exported.files.iter().zip([5, 5, 1]) {
            let lines: Vec<&str> = file.text.lines().collect();
            assert_eq!(lines[0], "QGC WPL 110", "{}", file.name);
            assert!(lines[1].starts_with("0\t1\t0\t16\t"), "{}", file.name);
            assert_eq!(lines.len(), 2 + rows, "{}", file.name);
            assert!(!file.text.contains("nan"), "{}", file.name);
        }
        assert!(exported.files[0].text.contains("\tNaN\t"));
        body.autopilot = PlanAutopilot::Ardupilot;
        let exported = export(&body, ExportFormat::MissionPlanner, &mut |_| None);
        assert!(!exported.files[0].text.contains("NaN"));
    }

    macro_rules! mission_planner_saved {
        ($name:literal) => {
            file(
                concat!("Field-", $name),
                include_str!(concat!("../tests/fixtures/mission-planner/", $name)),
            )
        };
    }

    #[test]
    fn files_mission_planner_saved_open_with_everything_in_them() {
        let open = |files: &[PlanFile]| import(files, PlanVehicleType::Multicopter).unwrap();
        let heights = |body: &PlanBody| -> Vec<(u16, u8, f64)> {
            let items = body.items.iter();
            items.map(|i| (i.command, i.frame, i.altitude_m)).collect()
        };
        let mission = open(&[
            mission_planner_saved!("mission.waypoints"),
            mission_planner_saved!("fence.waypoints"),
            mission_planner_saved!("rally.waypoints"),
        ]);
        assert_eq!(mission.skipped, [""; 0]);
        assert_eq!(
            heights(&mission.body),
            [
                (22, 3, 30.0),
                (16, 3, 40.0),
                (16, 0, 650.0),
                (16, 10, 50.0),
                (20, 10, 0.0)
            ]
        );
        let fence = &mission.body.fence;
        let corners = |inclusion: bool| -> Vec<usize> {
            let areas = fence.polygons.iter().filter(|p| p.inclusion == inclusion);
            areas.map(|p| p.points.len()).collect()
        };
        assert_eq!((corners(true), corners(false)), (vec![4], vec![3]));
        assert_eq!(fence.return_point, None);
        assert_eq!(mission.body.rally.len(), 2);

        // The older files, whose rally heights are above home.
        let older = open(&[
            mission_planner_saved!("fence.fen"),
            mission_planner_saved!("rally.ral"),
        ]);
        assert_eq!(older.skipped, [""; 0]);
        assert_eq!(older.body.fence.polygons[0].points.len(), 4);
        assert!(older.body.fence.return_point.is_some());
        let rally: Vec<(f64, u8)> = rally_items(&older.body)
            .iter()
            .map(|item| (item.altitude_m, item.frame))
            .collect();
        assert_eq!(rally, [(45.0, 3), (55.0, 3)]);

        // A survey is loose waypoints there, with its camera commands.
        let survey = open(&[mission_planner_saved!("survey.waypoints")]);
        assert_eq!(survey.skipped, [""; 0]);
        let text = include_str!("../tests/fixtures/mission-planner/survey.waypoints");
        assert_eq!(survey.body.items.len(), text.lines().count() - 2);
        assert!(survey.body.items.iter().any(|item| item.command == 206));
    }

    /// It saves a take-off at 0°, 0°, which an ArduPilot flies from where it
    /// is and a PX4 would fly to.
    #[test]
    fn a_take_off_mission_planner_saved_goes_to_a_px4_with_a_place() {
        let opened = import(
            &[mission_planner_saved!("mission.waypoints")],
            PlanVehicleType::Multicopter,
        );
        let mut body = opened.unwrap().body;
        let take_off = &body.items[0];
        assert_eq!((take_off.latitude_deg, take_off.longitude_deg), (0.0, 0.0));
        let home = body.planned_home.unwrap();
        body.autopilot = PlanAutopilot::Px4;
        let (items, _) = sent_to_qgc(&body, Some(584.0));
        assert_eq!(
            (&items[0]["params"][4], &items[0]["params"][5]),
            (&json!(home.latitude_deg), &json!(home.longitude_deg))
        );
    }

    /// Its `.mission` file has one height reference for every item, so what
    /// it says cannot be trusted, and nothing in it tells.
    #[test]
    fn a_mission_planner_mission_file_opens_and_says_its_heights_may_be_wrong() {
        let imported = import(
            &[mission_planner_saved!("mission.mission")],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        let items = &imported.body.items;
        assert_eq!(items.len(), 5);
        assert!(items.iter().all(|item| item.autocontinue));
        assert_eq!((items[2].frame, items[2].altitude_m), (10, 650.0));
        assert_eq!(imported.body.planned_home.unwrap().altitude_m, Some(584.0));
        assert_eq!(imported.skipped.len(), 1, "{:?}", imported.skipped);
        assert!(
            imported.skipped[0].contains("every height in it says it is above terrain")
                && imported.skipped[0].contains(".waypoints file"),
            "{:?}",
            imported.skipped
        );
    }

    const AREA: &str = include_str!("../tests/fixtures/mission-planner/area.poly");

    #[test]
    fn a_mission_planner_area_opens_as_a_survey() {
        let imported = import(&[file("Field.poly", AREA)], PlanVehicleType::Plane).unwrap();
        let body = &imported.body;
        assert!(body.fence.is_empty(), "{:?}", body.fence);
        let PatternShape::Survey {
            area, turnaround_m, ..
        } = &body.patterns[0].shape
        else {
            panic!("{:?}", body.patterns);
        };
        assert_eq!((area.len(), *turnaround_m), (4, 40.0));
        assert!(!body.items.is_empty());
        assert_eq!(imported.skipped.len(), 1, "{:?}", imported.skipped);
        assert!(imported.skipped[0].contains("set them before flying"));

        // One that is not closed is what its name says it is.
        let open = AREA.trim_end().rsplit_once('\n').unwrap().0;
        for (name, surveys, fences) in [("Field.poly", 1, 0), ("Field.fen", 0, 1)] {
            let body = import(&[file(name, open)], PlanVehicleType::Plane)
                .unwrap()
                .body;
            assert_eq!(
                (body.patterns.len(), body.fence.polygons.len()),
                (surveys, fences),
                "{name}"
            );
        }

        // A mission beside it most likely flies its lanes already.
        let both = import(
            &[file("Hill.waypoints", WPL), file("Field.poly", AREA)],
            PlanVehicleType::Plane,
        )
        .unwrap();
        assert!(both.body.patterns.is_empty());
        assert_eq!(both.body.items.len(), 4);
        assert_eq!(
            both.skipped,
            [
                "Field.poly: the area was left out, as the other files have a mission already. Open it by itself to make a survey of it."
            ]
        );
    }

    #[test]
    fn a_fence_files_return_height_is_said_to_be_left_out() {
        let text = FENCE_WPL.replace(
            "5000\t0\t0\t0\t0\t-35.36\t149.16\t0",
            "5000\t0\t0\t0\t0\t-35.36\t149.16\t45",
        );
        let imported = import(&[file("a.waypoints", &text)], PlanVehicleType::Plane).unwrap();
        assert!(imported.body.fence.return_point.is_some());
        assert_eq!(imported.skipped.len(), 1, "{:?}", imported.skipped);
        assert!(
            imported.skipped[0].contains("a height, 45 m"),
            "{:?}",
            imported.skipped
        );
    }

    /// One of QGroundControl's own plans opened with its survey's camera
    /// changed, and the mission it sends for the plan as it was.
    fn opened_with(name: &str, change: impl FnOnce(&mut Value)) -> (Imported, Value) {
        let (_, plan, sent) = QGC_SAVED.iter().find(|(n, ..)| *n == name).unwrap();
        let mut plan: Value = serde_json::from_str(plan).unwrap();
        let survey = plan["mission"]["items"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|item| item["complexItemType"] == "survey")
            .unwrap();
        change(survey);
        let imported = import(
            &[file("Field.plan", &plan.to_string())],
            PlanVehicleType::Multicopter,
        )
        .unwrap();
        (imported, serde_json::from_str(sent).unwrap())
    }

    #[test]
    fn what_a_survey_is_set_to_and_uxduck_does_not_keep_is_said() {
        let (imported, sent) = opened_with("survey-relative", |survey| {
            let camera = &mut survey["TransectStyleComplexItem"]["CameraCalc"];
            camera["CameraName"] = json!("Sony UMC-R10C");
            camera["FrontalOverlap"] = json!(80);
            camera["SideOverlap"] = json!(60);
            survey["flyAlternateTransects"] = json!(true);
        });
        assert_eq!(
            imported.skipped,
            [
                "Field.plan: the survey's camera (Sony UMC-R10C, 80% and 60% overlap) was left out. The lanes and photos worked out from it were kept.",
                "Field.plan: the survey is set to fly every other lane first. Lanes UXDuck draws are flown in order.",
            ]
        );
        assert_sent("survey-relative", &imported.body.items, &sent);
    }

    /// Before QGroundControl 4.3 a survey said only whether its height is
    /// above home. One above sea level is not to become one above home.
    #[test]
    fn an_older_survey_keeps_what_its_height_is_from() {
        for (name, relative, frame) in [
            ("survey-amsl", false, PlanFrame::AboveSeaLevel),
            ("survey-relative", true, PlanFrame::AboveHome),
        ] {
            let (imported, sent) = opened_with(name, |survey| {
                let camera = &mut survey["TransectStyleComplexItem"]["CameraCalc"];
                assert!(camera["DistanceMode"].is_u64(), "{name}");
                camera
                    .as_object_mut()
                    .and_then(|camera| camera.remove("DistanceMode"));
                camera["DistanceToSurfaceRelative"] = json!(relative);
                camera["version"] = json!(1);
            });
            assert_eq!(imported.skipped, [""; 0], "{name}");
            assert_sent(name, &imported.body.items, &sent);
            let own = imported.body.patterns[0]
                .frame
                .and_then(PlanFrame::from_mav_frame);
            assert_eq!(own.unwrap_or(imported.body.frame), frame, "{name}");
        }
    }

    /// Reads every file in `UXDUCK_PLAN_SAMPLES` (files saved by
    /// QGroundControl, Mission Planner and ArduPilot's autotest, not kept in
    /// the repository): `UXDUCK_PLAN_SAMPLES=dir cargo test -p uxduck-engine
    /// plan_files -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs sample files on disk"]
    fn sample_files() {
        let dir = std::env::var("UXDUCK_PLAN_SAMPLES").expect("UXDUCK_PLAN_SAMPLES");
        let mut paths: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        paths.sort();
        for path in paths {
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            match import(
                &[PlanFile {
                    name: name.clone(),
                    text,
                }],
                PlanVehicleType::Multicopter,
            ) {
                Ok(i) => println!(
                    "{name}: {:?} {:?} {:?} items={} polygons={} circles={} rally={} home={} skipped={:?}",
                    i.body.vehicle_type,
                    i.body.autopilot,
                    i.body.frame,
                    i.body.items.len(),
                    i.body.fence.polygons.len(),
                    i.body.fence.circles.len(),
                    i.body.rally.len(),
                    i.body.planned_home.is_some(),
                    i.skipped
                ),
                Err(error) => println!("{name}: ERROR {error}"),
            }
        }
    }
}
