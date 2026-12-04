//! Whether a vehicle's reported position is where it is (FB-313). `ArduPlane`
//! and Rover with no GPS fix still report a position, the one DCM reckons
//! from 0, 0 with its airspeed, so a vehicle on the bench is drawn off the
//! coast of Africa. A position counts with a 3D GPS fix, or when the EKF says
//! it has an absolute position of its own, from beacons or another source,
//! or while it dead-reckons through a short GPS loss; never by how far it is
//! from 0, 0, since someone may fly there. Arming, mode changes and the
//! commands that take a place still read every position the vehicle sends.
//! Set home where the vehicle is is refused without a usable position, and
//! the engine's own readers of where a vehicle is (photo geotags, terrain
//! checks, traffic, spoken readings, the preflight home check and a PX4
//! mission's take-off with no place) skip one that is not usable (UXD-345).

use uxduck_contracts::dto::telemetry::PositionEstimate as PositionDto;
use uxduck_core::domain::telemetry::{PositionEstimate, TelemetryItem, Unit, VehicleTelemetry};

use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};

use crate::Engine;
use crate::commands::Raise;
use crate::telemetry_alarms::{GPS_LOST_CLEAR_US, GPS_LOST_HOLD_US};

/// `GPS_FIX_TYPE_3D_FIX`: the least fix `ArduPilot` and PX4 navigate by.
const FIX_3D: f64 = 3.0;

/// One vehicle's no-fix notice: since when its position has not been
/// usable, or has been again, and the title it was said with.
#[derive(Debug, Default)]
pub(crate) struct NoFixWait {
    bad_since: Option<u64>,
    good_since: Option<u64>,
    said: Option<String>,
}

/// Whether a vehicle's position can be used, from its values by key: its
/// GPS's fix (`gps.fix_type`) and its EKF's own word (`ekf.position_abs`).
/// None while it has said neither, as a vehicle that sends no GPS or EKF
/// report does, so its position is shown as before.
#[must_use]
pub(crate) fn position_usable(value: impl Fn(&str) -> Option<f64>) -> Option<bool> {
    let fix = value("gps.fix_type");
    let ekf = value("ekf.position_abs");
    if fix.is_some_and(|fix| fix >= FIX_3D) || ekf == Some(1.0) {
        return Some(true);
    }
    (fix.is_some() || ekf.is_some()).then_some(false)
}

/// [`position_usable`] of what a vehicle has said so far.
#[must_use]
pub(crate) fn telemetry_position_usable(telemetry: &VehicleTelemetry) -> Option<bool> {
    position_usable(|key| {
        telemetry
            .items
            .iter()
            .find(|i| i.key == key)
            .and_then(|i| i.value)
    })
}

/// What a vehicle whose position is not usable lacks, to follow its name,
/// such as "has no GPS fix". None while its position is usable, or while it
/// has said nothing of its fix, so a reader goes on as before (UXD-345).
#[must_use]
pub(crate) fn no_fix(telemetry: &VehicleTelemetry) -> Option<String> {
    if telemetry_position_usable(telemetry) != Some(false) {
        return None;
    }
    let lacks = lacks(fix_of(telemetry));
    Some(format!("has {}{}", lacks[..1].to_lowercase(), &lacks[1..]))
}

/// What a vehicle whose position is not usable lacks, from its GPS's fix.
fn lacks(fix: Option<f64>) -> &'static str {
    match fix {
        Some(fix) if fix < 1.0 => "No GPS",
        Some(fix) if (2.0..FIX_3D).contains(&fix) => "Only a 2D GPS fix",
        _ => "No GPS fix",
    }
}

fn fix_of(telemetry: &VehicleTelemetry) -> Option<f64> {
    telemetry
        .items
        .iter()
        .find(|i| i.key == "gps.fix_type")
        .and_then(|i| i.value)
}

/// Marks positions, as the API gives them, not usable (FB-313), each with
/// why: `lacks` is what the vehicle lacked when it sent them.
pub(crate) fn mark_unusable<'a>(
    lacks: &str,
    positions: impl IntoIterator<Item = &'a mut PositionDto>,
) {
    let reason = format!("{lacks} and no EKF position, so this is not where the vehicle is");
    for position in positions {
        position.usable = Some(false);
        position.reason = Some(reason.clone());
    }
}

/// Marks a vehicle's positions, as the API gives them, not usable when they
/// are not (FB-313), each with why.
pub(crate) fn mark_positions(telemetry: &VehicleTelemetry, positions: &mut [PositionDto]) {
    if telemetry_position_usable(telemetry) == Some(false) {
        mark_unusable(lacks(fix_of(telemetry)), positions);
    }
}

impl Engine {
    /// `position.usable`, 1 or 0, for a vehicle that has reported a
    /// position, when this update changes it: in the same update as the
    /// positions it judges, so a reader never takes one before its verdict.
    pub(crate) fn position_usable_item(&self, update: &VehicleTelemetry) -> Option<TelemetryItem> {
        let latest = self.telemetry.get(&update.vehicle_id);
        let placed = update
            .positions
            .first()
            .or_else(|| latest.and_then(|t| t.positions.first()))?;
        let value = |key: &str| {
            update
                .items
                .iter()
                .find(|i| i.key == key)
                .or_else(|| latest.and_then(|t| t.items.iter().find(|i| i.key == key)))
                .and_then(|i| i.value)
        };
        let usable = if position_usable(value)? { 1.0 } else { 0.0 };
        if value("position.usable") == Some(usable) {
            return None;
        }
        Some(TelemetryItem {
            key: "position.usable".into(),
            label: "Position usable".into(),
            unit: Unit::None,
            value: Some(usable),
            text: None,
            source: "position".into(),
            component_id: placed.component_id,
            time_us: self.clock.now_us(),
        })
    }

    /// What the vehicle lacked when it sent this update's positions, when
    /// they are not where it is: kept with them in its recent history, so
    /// `telemetry/window` marks them as `telemetry/get` does.
    pub(crate) fn update_lacks(&self, update: &VehicleTelemetry) -> Option<&'static str> {
        if update.positions.is_empty() {
            return None;
        }
        let latest = self.telemetry.get(&update.vehicle_id);
        let value = |key: &str| {
            update
                .items
                .iter()
                .find(|i| i.key == key)
                .or_else(|| latest.and_then(|t| t.items.iter().find(|i| i.key == key)))
                .and_then(|i| i.value)
        };
        if position_usable(value)? {
            return None;
        }
        Some(lacks(value("gps.fix_type")))
    }

    /// What waits for a vehicle's fix, said on it while its position is not
    /// usable (UXD-345): its traffic alerts while they are on, and the
    /// terrain check under it while UXDuck has terrain. The lost fix holds
    /// as the GPS-lost alarm does before it is said, and is resolved once
    /// the position has been usable as long as that alarm takes to clear,
    /// so a fix that flickers says it once. Reviewed on every update, so
    /// turning alerts on or off, or terrain loading, is said on the next one.
    /// Info and transient: it is shown and not toned.
    pub(crate) fn review_no_fix_notice(&mut self, vehicle_id: &str) {
        let condition = format!("no-fix-waits:{vehicle_id}");
        let now = self.clock.now_us();
        let mut waiting = Vec::new();
        if self.state.settings.traffic_controls.alerts_enabled {
            waiting.push("traffic alerts");
        }
        if self.terrain.cache.is_some() {
            waiting.push("terrain checks");
        }
        let lacks = self.telemetry.get(vehicle_id).and_then(no_fix);
        let name = self.vehicle(vehicle_id).map(|v| v.name.clone());
        let watch = self.no_fix_waits.entry(vehicle_id.to_owned()).or_default();
        let (Some(lacks), Some(name)) = (lacks, name) else {
            watch.bad_since = None;
            let since = *watch.good_since.get_or_insert(now);
            if watch.said.is_some() && now.saturating_sub(since) >= GPS_LOST_CLEAR_US {
                watch.said = None;
                self.resolve(&condition);
            }
            return;
        };
        watch.good_since = None;
        let since = *watch.bad_since.get_or_insert(now);
        if now.saturating_sub(since) < GPS_LOST_HOLD_US {
            return;
        }
        if waiting.is_empty() {
            if watch.said.take().is_some() {
                self.resolve(&condition);
            }
            return;
        }
        let what = waiting.join(" and ");
        let title = format!(
            "{}{} for {name} wait for a GPS fix",
            what[..1].to_uppercase(),
            &what[1..]
        );
        if watch.said.as_ref() == Some(&title) {
            return;
        }
        watch.said = Some(title.clone());
        self.resolve(&condition);
        self.raise(Raise {
            severity: Severity::Info,
            kind: NotificationKind::Transient,
            subject: Subject::Vehicle {
                id: vehicle_id.to_owned(),
            },
            title,
            body: Some(format!(
                "{name} {lacks}, so the position it reports isn't where it is. They start again once it has a fix."
            )),
            actions: Vec::new(),
            condition: Some(condition),
            report: None,
        });
    }

    /// Keeps the vehicle's best position from this update, the fused one
    /// first, when it says where the vehicle is: what a watcher is shown
    /// while it has no fix.
    pub(crate) fn keep_placed_position(&mut self, update: &VehicleTelemetry) {
        let Some(best) = update
            .positions
            .iter()
            .find(|p| p.source == "fused")
            .or_else(|| update.positions.first())
        else {
            return;
        };
        let usable = self
            .telemetry
            .get(&update.vehicle_id)
            .and_then(telemetry_position_usable);
        if usable != Some(false) {
            self.placed_positions
                .insert(update.vehicle_id.clone(), best.clone());
        }
    }

    /// Where a watcher sees a vehicle whose position is not usable: its last
    /// usable place, with its height, speed, course and heading now, marked
    /// as not where it is now.
    pub(crate) fn placed_for_watchers(&self, telemetry: &VehicleTelemetry) -> Option<PositionDto> {
        let placed = self.placed_positions.get(&telemetry.vehicle_id)?;
        let mut shown: PositionEstimate = telemetry
            .positions
            .iter()
            .find(|p| p.source == "fused")
            .or_else(|| telemetry.positions.first())
            .unwrap_or(placed)
            .clone();
        shown.latitude_deg = placed.latitude_deg;
        shown.longitude_deg = placed.longitude_deg;
        shown.horizontal_accuracy_m = placed.horizontal_accuracy_m;
        let mut dto = PositionDto::from(&shown);
        dto.usable = Some(false);
        dto.reason = Some(format!(
            "{} and no EKF position now. Shown where it last had one",
            lacks(fix_of(telemetry))
        ));
        Some(dto)
    }
}
