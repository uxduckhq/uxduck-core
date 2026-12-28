//! QGroundControl's patterns in a `.plan` file, its "complex items", read
//! with the items it flies for them (ADR-0029 P2, P11).
//!
//! A survey and a corridor scan are saved with their items, and
//! QGroundControl flies those until the pattern is changed. So does UXDuck
//! ([`KeptFor`]). A landing and a structure scan are saved as settings
//! only, so their items are made here as QGroundControl 5.1.5 makes them
//! when it uploads the plan.

use serde_json::{Value, json};
use uxduck_core::domain::plan::{
    KeptFor, LatLon, PatternShape, PlanFrame, PlanItem, PlanPattern, PlanVehicleType, SurveyStart,
    has_position,
};

use crate::plan_files::{number, place, qgc_altitude_mode, qgc_item, qgc_simple_item};
use crate::plan_patterns::{Local, MOST_ITEMS, PHOTO_EVERY, Point};

const WAYPOINT: u16 = 16;
const LAND: u16 = 21;
const LOITER_TO_ALTITUDE: u16 = 31;
const VTOL_LAND: u16 = 85;
const CHANGE_SPEED: u16 = 178;
const DO_LAND_START: u16 = 189;
/// `MAV_CMD_DO_SET_ROI_WPNEXT_OFFSET`: the camera held at a pitch and yaw
/// from the way to the next waypoint, in params 5 to 7.
const LOOK_BESIDE: u16 = 196;
const LOOK_AHEAD: u16 = 197;
/// `MAV_CMD_IMAGE_START_CAPTURE`: param3 photos, at a survey's stops.
const TAKE_PHOTOS: u16 = 2000;
const STOP_PHOTOS: u16 = 2001;
const STOP_VIDEO: u16 = 2501;

/// `MAV_FRAME_MISSION`: a command with no place.
const NO_PLACE: u8 = 2;

/// An item, and the `doJumpId` a Repeat from item in the file names it by.
pub(crate) type Named = (PlanItem, Option<u64>);

/// A complex item as UXDuck keeps it.
pub(crate) struct ReadPattern {
    pub items: Vec<Named>,
    /// UXDuck's own pattern for it, when it has one: `items` are its.
    pub pattern: Option<PlanPattern>,
    /// What the plan lost or has otherwise, each the end of a line that
    /// begins with the file's name.
    pub notes: Vec<String>,
}

/// The `doJumpId` of a file's item. Mission Planner writes 0 on every one,
/// which names none.
pub(crate) fn jump_id(item: &Value) -> Option<u64> {
    item.get("doJumpId")
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
}

/// Reads a complex item, or nothing when it does not say enough to fly it.
/// `patterns` are the plan's so far, so a new one gets an id of its own.
pub(crate) fn read(
    item: &Value,
    vehicle_type: Option<PlanVehicleType>,
    patterns: &[PlanPattern],
) -> Option<ReadPattern> {
    let kind = item.get("complexItemType").and_then(Value::as_str)?;
    match kind {
        "fwLandingPattern" => landing(
            item,
            LAND,
            vehicle_type == Some(PlanVehicleType::Plane),
            patterns,
        ),
        "vtolLandingPattern" => landing(
            item,
            VTOL_LAND,
            vehicle_type == Some(PlanVehicleType::Vtol),
            patterns,
        ),
        "StructureScan" => structure_scan(item),
        _ => transects(item, kind, patterns),
    }
}

/// A new pattern whose items came with it, or are to be made when `items`
/// is empty: then one stands in its place until they are.
fn kept(
    kind: &str,
    shape: PatternShape,
    frame: PlanFrame,
    mut items: Vec<Named>,
    patterns: &[PlanPattern],
) -> (PlanPattern, Vec<Named>) {
    let id = (1..=patterns.len() + 1)
        .map(|n| format!("{kind}-{n}"))
        .find(|id| patterns.iter().all(|p| &p.id != id))
        .unwrap_or_default();
    let frame = frame.mav_frame();
    let kept_for = (!items.is_empty()).then(|| KeptFor {
        shape: shape.clone(),
        frame: Some(frame),
    });
    if items.is_empty() {
        items.push((command(WAYPOINT, [None; 4]), None));
    }
    for (item, _) in &mut items {
        item.pattern = Some(id.clone());
    }
    let pattern = PlanPattern {
        id,
        shape,
        frame: Some(frame),
        kept_for,
    };
    (pattern, items)
}

/// A survey or a corridor scan, with the items it was saved with: the lanes,
/// camera commands and heights QGroundControl flies.
fn transects(item: &Value, kind: &str, patterns: &[PlanPattern]) -> Option<ReadPattern> {
    let saved = item
        .get("TransectStyleComplexItem")
        .and_then(|t| t.get("Items"))
        .and_then(Value::as_array);
    let mut items = Vec::new();
    let mut unread = Vec::new();
    for saved in saved.into_iter().flatten() {
        match qgc_simple_item(saved) {
            Ok(item) => items.push((item, jump_id(saved))),
            Err(reason) => unread.push(reason),
        }
    }
    let shape = match kind {
        "survey" => survey(item, &items),
        "CorridorScan" => corridor(item),
        _ => None,
    };
    let Some((shape, reference)) = shape else {
        saved?;
        let mut notes: Vec<String> = unread
            .iter()
            .map(|reason| format!("an item of the {kind} {reason}."))
            .collect();
        notes.push(became(kind, items.len()));
        return Some(ReadPattern {
            items,
            pattern: None,
            notes,
        });
    };
    let word = if kind == "survey" {
        "survey"
    } else {
        "corridor"
    };
    let mut notes: Vec<String> = camera_words(item)
        .map(|camera| {
            format!(
                "the {word}'s camera ({camera}) was left out. The lanes and photos worked out from it were kept."
            )
        })
        .into_iter()
        .collect();
    // So a plane has room to turn.
    if item.get("flyAlternateTransects").and_then(Value::as_bool) == Some(true) {
        notes.push(format!(
            "the {word} is set to fly every other lane first. Lanes UXDuck draws are flown in order."
        ));
    }
    if !unread.is_empty() {
        notes.push(format!(
            "{} of the {word}'s {} saved items could not be read, so UXDuck drew its lanes again. Check them before flying.",
            unread.len(),
            unread.len() + items.len()
        ));
        items.clear();
    }
    let frame = reference
        .or_else(|| {
            items
                .iter()
                .find(|(item, _)| has_position(item))
                .and_then(|(item, _)| PlanFrame::from_mav_frame(item.frame))
        })
        .unwrap_or_else(|| {
            notes.push(format!(
                "the {word} does not say what its height is measured from, so UXDuck reads it as above home. Check it before flying."
            ));
            PlanFrame::AboveHome
        });
    let (pattern, items) = kept(word, shape, frame, items, patterns);
    Some(ReadPattern {
        items,
        pattern: Some(pattern),
        notes,
    })
}

/// The camera a survey's or a corridor's lanes were worked out from, and how
/// far its photos overlap: "Sony UMC-R10C, 80% and 60% overlap". Nothing for
/// one whose lanes were typed.
fn camera_words(item: &Value) -> Option<String> {
    let camera = item
        .get("TransectStyleComplexItem")
        .and_then(|transect| transect.get("CameraCalc"));
    let (camera, [name, frontal, side]) = match camera {
        Some(camera) => (camera, ["CameraName", "FrontalOverlap", "SideOverlap"]),
        // Before 2018.
        None => (
            item.get("camera")?,
            ["name", "imageFrontalOverlap", "imageSideOverlap"],
        ),
    };
    let overlap = |key: &str| number(camera.get(key));
    Some(format!(
        "{}, {}% and {}% overlap",
        camera.get(name)?.as_str()?,
        overlap(frontal)?,
        overlap(side)?
    ))
}

fn became(kind: &str, count: usize) -> String {
    format!("the {kind} became its {count} items. It cannot be changed as a {kind} yet.")
}

/// A line or an area's points, all of them or nothing.
fn places(item: &Value, key: &str) -> Option<Vec<LatLon>> {
    item.get(key)?.as_array()?.iter().map(place).collect()
}

/// What a survey's and a corridor's lanes have in common.
struct Lanes {
    spacing_m: f64,
    altitude_m: f64,
    /// What the height is measured from, when the file says.
    reference: Option<PlanFrame>,
    turnaround_m: f64,
    crosshatch: bool,
    photo_every_m: Option<f64>,
}

/// The lanes of a file from 2018 or later. The spacing is the camera's side
/// footprint and the photos' the frontal one, which are the numbers typed
/// for a manual camera.
fn lanes(item: &Value) -> Option<Lanes> {
    let transect = item.get("TransectStyleComplexItem")?;
    let camera = transect.get("CameraCalc")?;
    let flag = |of: &Value, key: &str| of.get(key).and_then(Value::as_bool);
    // `DistanceMode` came with version 2 of the camera's section. Version 1
    // had two switches, and following the terrain was QGroundControl's own
    // sum of the ground and the height.
    let reference = match camera.get("DistanceMode") {
        Some(mode) => match mode.as_u64() {
            Some(1) => Some(PlanFrame::AboveHome),
            Some(2) => Some(PlanFrame::AboveSeaLevel),
            Some(3 | 4) => Some(PlanFrame::AboveTerrain),
            _ => None,
        },
        None if flag(transect, "FollowTerrain") == Some(true) => Some(PlanFrame::AboveTerrain),
        None => flag(camera, "DistanceToSurfaceRelative").map(|relative| {
            if relative {
                PlanFrame::AboveHome
            } else {
                PlanFrame::AboveSeaLevel
            }
        }),
    };
    Some(Lanes {
        spacing_m: number(camera.get("AdjustedFootprintSide")).filter(|m| *m > 0.0)?,
        altitude_m: number(camera.get("DistanceToSurface"))?,
        reference,
        turnaround_m: number(transect.get("TurnAroundDistance")).unwrap_or(0.0),
        crosshatch: flag(transect, "Refly90Degrees").unwrap_or(false),
        photo_every_m: number(camera.get("AdjustedFootprintFrontal")).filter(|m| *m > 0.0),
    })
}

/// A survey or a corridor as QGroundControl 5.1.5 saves one: its settings,
/// and the items it flies for it until it is changed there. `number` is the
/// first item's. Nothing for the other patterns: QGroundControl has no
/// orbit, and makes a landing's items itself, which need not be the plan's.
#[allow(clippy::too_many_lines, reason = "one item's keys, in order")]
pub(crate) fn write(
    pattern: &PlanPattern,
    frame: PlanFrame,
    items: &[PlanItem],
    number: usize,
) -> Option<Value> {
    let (kind, version, spacing_m, turnaround_m, altitude_m, photo_every_m) = match pattern.shape {
        PatternShape::Survey {
            spacing_m,
            turnaround_m,
            altitude_m,
            photo_every_m,
            ..
        } => (
            "survey",
            5,
            spacing_m,
            turnaround_m,
            altitude_m,
            photo_every_m,
        ),
        PatternShape::Corridor {
            spacing_m,
            turnaround_m,
            altitude_m,
            photo_every_m,
            ..
        } => (
            "CorridorScan",
            2,
            spacing_m,
            turnaround_m,
            altitude_m,
            photo_every_m,
        ),
        PatternShape::Orbit { .. } | PatternShape::Landing { .. } => return None,
    };
    let coordinate = |p: &LatLon| json!([p.latitude_deg, p.longitude_deg]);
    let coordinates = |points: &[LatLon]| points.iter().map(coordinate).collect::<Vec<_>>();
    let path: Vec<LatLon> = items
        .iter()
        .filter(|item| has_position(item))
        .map(|item| LatLon {
            latitude_deg: item.latitude_deg,
            longitude_deg: item.longitude_deg,
        })
        .collect();
    if path.len() < 2 {
        return None;
    }
    // Heights above terrain QGroundControl worked out are above sea level.
    let worked_out = frame == PlanFrame::AboveTerrain
        && items
            .iter()
            .filter(|item| has_position(item))
            .all(|item| PlanFrame::from_mav_frame(item.frame) == Some(PlanFrame::AboveSeaLevel));
    let runs = items
        .iter()
        .filter(|item| item.command == PHOTO_EVERY && item.params[0].is_some_and(|m| m > 0.0))
        .count();
    let stops = items
        .iter()
        .filter(|item| item.command == PHOTO_EVERY && item.params[0] == Some(0.0))
        .count();
    let mut transect = json!({
        "version": 2,
        "TurnAroundDistance": turnaround_m,
        // Stopped after each lane, the camera takes none in the turns.
        "CameraTriggerInTurnAround": runs == 0 || stops <= 1,
        "HoverAndCapture": items.iter().any(|item| item.command == TAKE_PHOTOS),
        "Refly90Degrees": matches!(pattern.shape, PatternShape::Survey { crosshatch: true, .. }),
        "CameraShots": photos(items),
        "CameraCalc": {
            "version": 2,
            "CameraName": "Manual (no camera specs)",
            "AdjustedFootprintSide": spacing_m,
            "AdjustedFootprintFrontal": photo_every_m.unwrap_or(0.0),
            "DistanceToSurface": altitude_m,
            "DistanceMode": if worked_out { 3 } else { qgc_altitude_mode(frame) },
        },
        "VisualTransectPoints": coordinates(&path),
        "Items": items
            .iter()
            .enumerate()
            .map(|(i, item)| qgc_item(item, number + i))
            .collect::<Vec<_>>(),
    });
    if worked_out {
        // How closely it follows the ground when drawn again: its defaults.
        transect["TerrainAdjustTolerance"] = json!(10);
        transect["TerrainAdjustMaxClimbRate"] = json!(0);
        transect["TerrainAdjustMaxDescentRate"] = json!(0);
    }
    let mut saved = json!({
        "type": "ComplexItem",
        "complexItemType": kind,
        "version": version,
        "TransectStyleComplexItem": transect,
    });
    match &pattern.shape {
        PatternShape::Survey {
            area,
            angle_deg,
            spacing_m,
            ..
        } => {
            saved["polygon"] = json!(coordinates(area));
            saved["angle"] = json!(angle_deg);
            saved["entryLocation"] = json!(survey_entry(area, *angle_deg, *spacing_m, &path));
            saved["flyAlternateTransects"] = json!(false);
            saved["splitConcavePolygons"] = json!(false);
        }
        PatternShape::Corridor { line, width_m, .. } => {
            saved["polyline"] = json!(coordinates(line));
            saved["CorridorWidth"] = json!(width_m);
            saved["EntryPoint"] = json!(corridor_entry(line, &path));
        }
        _ => return None,
    }
    Some(saved)
}

/// Which of QGroundControl's four ways to fly a survey's lanes a path is,
/// so it draws them from the same corner once the survey is changed there.
///
/// Its lanes are lines at the survey's angle, from the left of it to the
/// right. All go the way the first of them meets the area's sides in, in the
/// order the file has the sides. The numbers are that, the lanes from the
/// other side (1), each lane the other way (2), and both (3).
fn survey_entry(area: &[LatLon], angle_deg: f64, spacing_m: f64, path: &[LatLon]) -> u8 {
    let Some(local) = Local::around(area) else {
        return 0;
    };
    let corners: Vec<Point> = area.iter().map(|&p| local.to(p)).collect();
    let bounds = |of: fn(&Point) -> f64, points: &[Point]| {
        points
            .iter()
            .map(of)
            .fold((f64::MAX, f64::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            })
    };
    let ((west, east), (south, north)) = (bounds(|p| p.0, &corners), bounds(|p| p.1, &corners));
    let middle = (f64::midpoint(west, east), f64::midpoint(south, north));
    // It has an angle past a right angle as the opposite one.
    let angle_deg = match angle_deg {
        a if a > 90.0 => a - 180.0,
        a if a < -90.0 => a + 180.0,
        a => a,
    };
    let (sin, cos) = angle_deg.to_radians().sin_cos();
    // Along the lanes and across them, from the middle of the area.
    let turned = |(x, y): Point| {
        let (x, y) = (x - middle.0, y - middle.1);
        (x * sin + y * cos, x * cos - y * sin)
    };
    let corners: Vec<Point> = corners.into_iter().map(turned).collect();
    let (left, right) = bounds(|p| p.1, &corners);
    // Its lines start this far out, well past any corner.
    let out = (east - west).hypot(north - south) * 0.75;
    let line = |k: f64| k * spacing_m - out;
    let first = ((left + out) / spacing_m).floor() + 1.0;
    let several = line(first + 1.0) < right;
    let across = if several { line(first) } else { 0.0 };
    let meets: Vec<f64> = corners
        .iter()
        .zip(corners.iter().cycle().skip(1))
        .filter(|(a, b)| (a.1 < across) != (b.1 < across))
        .map(|(a, b)| a.0 + (across - a.1) / (b.1 - a.1) * (b.0 - a.0))
        .collect();
    // The two furthest apart, the first such pair as it compares them.
    let mut furthest = 0.0;
    let mut forward = true;
    for a in &meets {
        for b in &meets {
            if (b - a).abs() > furthest {
                (furthest, forward) = ((b - a).abs(), b > a);
            }
        }
    }
    let (Some(&from), Some(&to)) = (path.first(), path.get(1)) else {
        return 0;
    };
    let (from, to) = (turned(local.to(from)), turned(local.to(to)));
    let other_side = several && from.1 > f64::midpoint(left, right);
    let other_way = (to.0 > from.0) != forward;
    u8::from(other_side) + 2 * u8::from(other_way)
}

/// The same for a corridor. Its lanes go along the line, from the left of it
/// to the right.
fn corridor_entry(line: &[LatLon], path: &[LatLon]) -> u8 {
    let (Some(local), Some(&from)) = (Local::around(line), path.first()) else {
        return 0;
    };
    let from = local.to(from);
    let line: Vec<Point> = line.iter().map(|&p| local.to(p)).collect();
    if line.len() < 2 {
        return 0;
    }
    let away = |p: Point| (from.0 - p.0).hypot(from.1 - p.1);
    let (first, last) = (line[0], line[line.len() - 1]);
    let other_way = away(last) < away(first);
    // The leg it starts beside, in the line's own direction.
    let (a, b) = if other_way {
        (line[line.len() - 2], last)
    } else {
        (first, line[1])
    };
    let leg = (b.0 - a.0, b.1 - a.1);
    let aside = (leg.1 * (from.0 - a.0) - leg.0 * (from.1 - a.1)) / leg.0.hypot(leg.1);
    // One lane is on the line.
    let other_side = aside > 0.01;
    u8::from(other_side) + 2 * u8::from(other_way)
}

/// How many photos items take, as QGroundControl counts them for a survey:
/// one every so many metres of each run, and each at a stop.
fn photos(items: &[PlanItem]) -> u64 {
    let mut taken = 0.0;
    let (mut every_m, mut run_m) = (0.0, 0.0);
    let mut last: Option<LatLon> = None;
    for item in items {
        if has_position(item) {
            let here = LatLon {
                latitude_deg: item.latitude_deg,
                longitude_deg: item.longitude_deg,
            };
            if let Some(last) = last
                && let Some(local) = Local::around(&[last, here])
            {
                let ((x1, y1), (x2, y2)) = (local.to(last), local.to(here));
                run_m += (x2 - x1).hypot(y2 - y1);
            }
            last = Some(here);
        } else if item.command == PHOTO_EVERY {
            // Told again on each lane, the camera goes on as it was.
            let next = item.params[0].unwrap_or(0.0);
            if (next - every_m).abs() > f64::EPSILON {
                if every_m > 0.0 {
                    taken += (run_m / every_m).ceil();
                }
                (every_m, run_m) = (next, 0.0);
            }
        } else if item.command == TAKE_PHOTOS {
            taken += item.params[2].unwrap_or(1.0);
        }
    }
    if every_m > 0.0 {
        taken += (run_m / every_m).ceil();
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count of photos, at least 0"
    )]
    let taken = taken.max(0.0) as u64;
    taken
}

/// The lanes and angle of a survey QGroundControl saved before 2018
/// (versions 2 and 3), which has no items of its own.
fn older_lanes(item: &Value) -> Option<(Lanes, f64)> {
    let grid = item.get("grid")?;
    let lanes = Lanes {
        spacing_m: number(grid.get("spacing")).filter(|m| *m > 0.0)?,
        altitude_m: number(grid.get("altitude"))?,
        reference: grid
            .get("relativeAltitude")
            .and_then(Value::as_bool)
            .map(|relative| {
                if relative {
                    PlanFrame::AboveHome
                } else {
                    PlanFrame::AboveSeaLevel
                }
            }),
        turnaround_m: number(grid.get("turnAroundDistance")).unwrap_or(0.0),
        crosshatch: item
            .get("refly90Degrees")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        photo_every_m: number(item.get("cameraTriggerDistance")).filter(|m| *m > 0.0),
    };
    Some((lanes, number(grid.get("angle")).unwrap_or(0.0)))
}

fn survey(item: &Value, items: &[Named]) -> Option<(PatternShape, Option<PlanFrame>)> {
    let area = places(item, "polygon").filter(|area| area.len() >= 3)?;
    let (lanes, angle_deg) = match lanes(item) {
        Some(lanes) => (lanes, number(item.get("angle")).unwrap_or(0.0)),
        None => older_lanes(item)?,
    };
    // Changed, it still starts at the corner it was flown from.
    let start = items
        .iter()
        .find(|(item, _)| has_position(item))
        .and_then(|(first, _)| {
            corner_near(
                &area,
                LatLon {
                    latitude_deg: first.latitude_deg,
                    longitude_deg: first.longitude_deg,
                },
            )
        });
    Some((
        PatternShape::Survey {
            area,
            spacing_m: lanes.spacing_m,
            angle_deg,
            turnaround_m: lanes.turnaround_m,
            altitude_m: lanes.altitude_m,
            crosshatch: lanes.crosshatch,
            margin_m: 0.0,
            start,
            shortest: false,
            photo_every_m: lanes.photo_every_m,
        },
        lanes.reference,
    ))
}

/// The corner of an area's bounds a place is nearest.
fn corner_near(area: &[LatLon], at: LatLon) -> Option<SurveyStart> {
    let local = Local::around(area)?;
    let flat: Vec<Point> = area.iter().map(|&p| local.to(p)).collect();
    let middle = |of: fn(&Point) -> f64| {
        let (low, high) = flat
            .iter()
            .map(of)
            .fold((f64::MAX, f64::MIN), |(low, high), v| {
                (low.min(v), high.max(v))
            });
        f64::midpoint(low, high)
    };
    let (east, north) = local.to(at);
    Some(match (north >= middle(|p| p.1), east >= middle(|p| p.0)) {
        (true, false) => SurveyStart::NorthWest,
        (true, true) => SurveyStart::NorthEast,
        (false, true) => SurveyStart::SouthEast,
        (false, false) => SurveyStart::SouthWest,
    })
}

fn corridor(item: &Value) -> Option<(PatternShape, Option<PlanFrame>)> {
    let line = places(item, "polyline").filter(|line| line.len() >= 2)?;
    let lanes = lanes(item)?;
    Some((
        PatternShape::Corridor {
            line,
            width_m: number(item.get("CorridorWidth")).unwrap_or(lanes.spacing_m),
            spacing_m: lanes.spacing_m,
            turnaround_m: lanes.turnaround_m,
            altitude_m: lanes.altitude_m,
            photo_every_m: lanes.photo_every_m,
        },
        lanes.reference,
    ))
}

/// A command with no place, as QGroundControl makes one.
fn command(command: u16, params: [Option<f64>; 4]) -> PlanItem {
    PlanItem {
        command,
        frame: NO_PLACE,
        params,
        latitude_deg: 0.0,
        longitude_deg: 0.0,
        altitude_m: 0.0,
        autocontinue: true,
        pattern: None,
    }
}

fn placed(number: u16, frame: PlanFrame, params: [Option<f64>; 4], at: LatLon, m: f64) -> PlanItem {
    PlanItem {
        frame: frame.mav_frame(),
        latitude_deg: at.latitude_deg,
        longitude_deg: at.longitude_deg,
        altitude_m: m,
        ..command(number, params)
    }
}

/// A plane's or VTOL's landing, as `LandingComplexItem::appendMissionItems`
/// flies it: the landing sequence start, the approach speed and the camera
/// stopped where asked for, a loiter down to the approach's height or a
/// waypoint there, and the landing.
fn landing(
    item: &Value,
    land: u16,
    as_pattern: bool,
    patterns: &[PlanPattern],
) -> Option<ReadPattern> {
    let point = |key: &str| {
        let point = item.get(key)?;
        Some((place(point)?, number(point.get(2))?))
    };
    let flag = |key: &str| item.get(key).and_then(Value::as_bool);
    let (approach, approach_m) =
        point("landingApproachCoordinate").or_else(|| point("loiterCoordinate"))?;
    let (touchdown, touchdown_m) = point("landCoordinate")?;
    // Version 1 of a plane's says it for the loiter and the landing apart.
    let reference = |key: &str| {
        flag("altitudesAreRelative")
            .or_else(|| flag(key))
            .map(|relative| {
                if relative {
                    PlanFrame::AboveHome
                } else {
                    PlanFrame::AboveSeaLevel
                }
            })
    };
    let approach_frame = reference("loiterAltitudeRelative")?;
    let land_frame = reference("landAltitudeRelative")?;

    let mut items = vec![command(DO_LAND_START, [Some(0.0); 4])];
    if flag("useDoChangeSpeed").unwrap_or(false) {
        // An airspeed in whole metres a second, the throttle left alone.
        let speed = number(item.get("finalApproachSpeed"))?.trunc();
        items.push(command(
            CHANGE_SPEED,
            [Some(0.0), Some(speed), Some(-1.0), Some(0.0)],
        ));
    }
    if flag("stopTakingPhotos").unwrap_or(false) {
        items.push(command(PHOTO_EVERY, [Some(0.0); 4]));
        items.push(command(STOP_PHOTOS, [Some(0.0), None, None, None]));
    }
    if flag("stopVideoPhotos").unwrap_or(false) {
        items.push(command(STOP_VIDEO, [Some(0.0), None, None, None]));
    }
    items.push(if flag("useLoiterToAlt").unwrap_or(true) {
        let radius = number(item.get("loiterRadius"))?;
        let radius = if flag("loiterClockwise").unwrap_or(true) {
            radius
        } else {
            -radius
        };
        placed(
            LOITER_TO_ALTITUDE,
            approach_frame,
            [Some(1.0), Some(radius), Some(0.0), Some(1.0)],
            approach,
            approach_m,
        )
    } else {
        placed(
            WAYPOINT,
            approach_frame,
            [Some(0.0), Some(0.0), Some(0.0), None],
            approach,
            approach_m,
        )
    });
    let yaw = (land == LAND).then_some(0.0);
    items.push(placed(
        land,
        land_frame,
        [Some(0.0), Some(0.0), Some(0.0), yaw],
        touchdown,
        touchdown_m,
    ));
    let items: Vec<Named> = items.into_iter().map(|item| (item, None)).collect();
    if !as_pattern || approach_frame != land_frame {
        let notes = vec![became("landing", items.len())];
        return Some(ReadPattern {
            items,
            pattern: None,
            notes,
        });
    }
    let shape = PatternShape::Landing {
        touchdown,
        approach_from: approach,
        approach_altitude_m: approach_m,
        touchdown_altitude_m: touchdown_m,
    };
    let (pattern, items) = kept("landing", shape, land_frame, items, patterns);
    Some(ReadPattern {
        items,
        pattern: Some(pattern),
        notes: Vec::new(),
    })
}

/// A structure scan, as `StructureScanComplexItem::appendMissionItems`
/// flies it: in at the entrance height, the camera turned to the structure,
/// once round it at each layer with a photo every side footprint, and out.
/// Its heights are always above home.
fn structure_scan(item: &Value) -> Option<ReadPattern> {
    let camera = item.get("CameraCalc")?;
    let layer_m = number(camera.get("AdjustedFootprintFrontal"))?;
    let every_m = number(camera.get("AdjustedFootprintSide"))?;
    let away_m = number(camera.get("DistanceToSurface"))?;
    let entrance_m = number(item.get("EntranceAltitude"))?;
    let bottom_m = number(item.get("ScanBottomAlt"))?;
    let height_m = number(item.get("StructureHeight"))?;
    let pitch_deg = number(item.get("GimbalPitch"))?;
    let from_top = item.get("StartFromTop").and_then(Value::as_bool)?;
    let layers = number(item.get("Layers")).filter(|n| *n >= 1.0)?.trunc();
    let round = outside(&places(item, "polygon")?, away_m)?;
    #[allow(clippy::cast_precision_loss, reason = "a count of corners")]
    let count = layers * (round.len() + 3) as f64 + 4.0;
    #[allow(clippy::cast_precision_loss, reason = "a small constant")]
    if count > MOST_ITEMS as f64 {
        return Some(ReadPattern {
            items: Vec::new(),
            pattern: None,
            notes: vec![format!(
                "the structure scan would be {} items, more than the {} one mission carries, so it was left out.",
                crate::plan_patterns::grouped(count),
                crate::plan_patterns::grouped(MOST_ITEMS as f64)
            )],
        });
    }
    let through = |at: LatLon, m: f64| {
        let params = [Some(0.0), Some(0.0), Some(0.0), None];
        placed(WAYPOINT, PlanFrame::AboveHome, params, at, m)
    };
    let photos = |every_m: f64, at_once: f64| {
        command(
            PHOTO_EVERY,
            [Some(every_m), Some(0.0), Some(at_once), Some(0.0)],
        )
    };
    let entrance = *round.first()?;
    let mut items = vec![
        through(entrance, entrance_m),
        PlanItem {
            latitude_deg: pitch_deg,
            altitude_m: 90.0,
            ..command(LOOK_BESIDE, [Some(0.0); 4])
        },
    ];
    let (mut altitude_m, step_m) = if from_top {
        (height_m - layer_m / 2.0, -layer_m)
    } else {
        (bottom_m + layer_m / 2.0, layer_m)
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a whole number from 1, bounded with the items above"
    )]
    for _ in 0..layers as usize {
        for (i, &at) in round.iter().chain([&entrance]).enumerate() {
            items.push(through(at, altitude_m));
            if i == 0 {
                items.push(photos(every_m, 1.0));
            }
        }
        items.push(photos(0.0, 0.0));
        altitude_m += step_m;
    }
    items.push(command(LOOK_AHEAD, [Some(0.0); 4]));
    items.push(through(entrance, entrance_m));
    let notes = vec![became("structure scan", items.len())];
    Some(ReadPattern {
        items: items.into_iter().map(|item| (item, None)).collect(),
        pattern: None,
        notes,
    })
}

/// A shape's corners moved out by a distance: where the sides meet, each
/// moved that far.
fn outside(corners: &[LatLon], by_m: f64) -> Option<Vec<LatLon>> {
    let local = Local::around(corners)?;
    let mut flat: Vec<Point> = corners.iter().map(|&p| local.to(p)).collect();
    flat.dedup();
    if flat.len() > 1 && flat.first() == flat.last() {
        flat.pop();
    }
    if flat.len() < 3 {
        return None;
    }
    let next = |i: usize| flat[(i + 1) % flat.len()];
    let turning: f64 = (0..flat.len())
        .map(|i| (next(i).0 - flat[i].0) * (next(i).1 + flat[i].1))
        .sum();
    let out = if turning >= 0.0 { by_m } else { -by_m };
    // Each side: a point on it once moved, and its direction.
    let sides: Vec<(Point, Point)> = (0..flat.len())
        .map(|i| {
            let (from, to) = (flat[i], next(i));
            let (dx, dy) = (to.0 - from.0, to.1 - from.1);
            let length = dx.hypot(dy);
            let (dx, dy) = (dx / length, dy / length);
            ((from.0 - dy * out, from.1 + dx * out), (dx, dy))
        })
        .collect();
    Some(
        (0..flat.len())
            .map(|i| {
                let (p, d) = sides[(i + flat.len() - 1) % flat.len()];
                let (q, e) = sides[i];
                let across = d.0 * e.1 - d.1 * e.0;
                local.back(if across.abs() < 1e-9 {
                    // Two sides in one line meet at the corner itself, moved.
                    q
                } else {
                    let along = ((q.0 - p.0) * e.1 - (q.1 - p.1) * e.0) / across;
                    (p.0 + d.0 * along, p.1 + d.1 * along)
                })
            })
            .collect(),
    )
}
