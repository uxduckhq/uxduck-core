//! Telemetry: the generic outputs producers write into (ADR-0006) and panels
//! and maps render. Contracts are SI with explicit frames (ADR-0001 units and
//! frames): metres, seconds, degrees, WGS84. Not journaled; it lives with the
//! vehicle's live record (ADR-0004).

use serde::{Deserialize, Serialize};

/// What an altitude is measured from. Shown next to every altitude. The
/// default, above home, is what an operator flies by until they choose
/// another in Settings (maintainer, 2026-10-05).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AltitudeFrame {
    /// Above mean sea level.
    Amsl,
    /// Above the WGS84 ellipsoid.
    Ellipsoid,
    /// Above the home position.
    #[default]
    AboveHome,
    /// Above the ground below the vehicle: the autopilot's terrain data
    /// (`TERRAIN_REPORT`), not a rangefinder.
    AboveGround,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Altitude {
    pub meters: f64,
    pub frame: AltitudeFrame,
}

/// Where a vehicle is, according to one source. The map draws every
/// estimate the same way and never knows which producer made it.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionEstimate {
    /// The producer: `fused` (the autopilot's estimate), `gps`, or a plugin's id.
    pub source: String,
    pub component_id: u8,
    pub latitude_deg: f64,
    pub longitude_deg: f64,
    /// The same altitude in each frame the source reports.
    pub altitudes: Vec<Altitude>,
    /// Direction of travel or of the nose, degrees from true north.
    pub heading_deg: Option<f64>,
    /// Direction of travel over the ground, degrees from true north; none
    /// when too slow to have one (S77's flight path marker).
    pub course_deg: Option<f64>,
    pub ground_speed_mps: Option<f64>,
    pub climb_mps: Option<f64>,
    pub horizontal_accuracy_m: Option<f64>,
    pub vertical_accuracy_m: Option<f64>,
    /// When the daemon received it.
    pub time_us: u64,
}

// Field by field, so `clone_from` keeps the room its source and altitudes
// have: a vehicle's latest telemetry takes each estimate again several
// times a second, and a long log's replay millions of times.
impl Clone for PositionEstimate {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            component_id: self.component_id,
            latitude_deg: self.latitude_deg,
            longitude_deg: self.longitude_deg,
            altitudes: self.altitudes.clone(),
            heading_deg: self.heading_deg,
            course_deg: self.course_deg,
            ground_speed_mps: self.ground_speed_mps,
            climb_mps: self.climb_mps,
            horizontal_accuracy_m: self.horizontal_accuracy_m,
            vertical_accuracy_m: self.vertical_accuracy_m,
            time_us: self.time_us,
        }
    }

    fn clone_from(&mut self, from: &Self) {
        let Self {
            source,
            component_id,
            latitude_deg,
            longitude_deg,
            altitudes,
            heading_deg,
            course_deg,
            ground_speed_mps,
            climb_mps,
            horizontal_accuracy_m,
            vertical_accuracy_m,
            time_us,
        } = from;
        self.source.clone_from(source);
        self.component_id = *component_id;
        self.latitude_deg = *latitude_deg;
        self.longitude_deg = *longitude_deg;
        self.altitudes.clone_from(altitudes);
        self.heading_deg = *heading_deg;
        self.course_deg = *course_deg;
        self.ground_speed_mps = *ground_speed_mps;
        self.climb_mps = *climb_mps;
        self.horizontal_accuracy_m = *horizontal_accuracy_m;
        self.vertical_accuracy_m = *vertical_accuracy_m;
        self.time_us = *time_us;
    }
}

/// The unit of a telemetry value. Presentation converts; contracts do not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unit {
    Meter,
    MeterPerSecond,
    Degree,
    DegreePerSecond,
    Volt,
    Ampere,
    Percent,
    /// Vibration (S72).
    MeterPerSecondSquared,
    /// Battery used (S72).
    MilliampHour,
    /// Temperatures (S72).
    DegreeCelsius,
    /// Durations, such as a stopwatch's (S101); shown as `m:ss`.
    Second,
    /// A moment (S104): seconds since 1970 in UTC, shown in the time zone
    /// of whoever looks.
    Time,
    Count,
    /// No unit: a ratio or a label.
    None,
}

impl Unit {
    /// What an item's key ends in for this unit (ADR-0006, "Telemetry item
    /// names"); counts and unitless values have none.
    #[must_use]
    pub const fn suffix(self) -> Option<&'static str> {
        match self {
            Self::Meter => Some("_m"),
            Self::MeterPerSecond => Some("_mps"),
            Self::Degree => Some("_deg"),
            Self::DegreePerSecond => Some("_degps"),
            Self::Volt => Some("_v"),
            Self::Ampere => Some("_a"),
            Self::Percent => Some("_pct"),
            Self::MeterPerSecondSquared => Some("_mps2"),
            Self::MilliampHour => Some("_mah"),
            Self::DegreeCelsius => Some("_degc"),
            Self::Second => Some("_s"),
            Self::Time => Some("_at"),
            Self::Count | Self::None => None,
        }
    }
}

const SUFFIXES: [&str; 12] = [
    "_m", "_mps", "_deg", "_degps", "_v", "_a", "_pct", "_mps2", "_mah", "_degc", "_s", "_at",
];

/// Whether a key says its unit as ADR-0006 asks: `group.name`, lower case
/// words joined by `_`, ending in the unit's suffix, or in none for a count
/// or a unitless value.
#[must_use]
pub fn key_says_unit(key: &str, unit: Unit) -> bool {
    let Some((group, name)) = key.split_once('.') else {
        return false;
    };
    let word = |w: &str| {
        !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    if !word(group) || !word(name) {
        return false;
    }
    match unit.suffix() {
        Some(suffix) => name.ends_with(suffix),
        None => !SUFFIXES.iter().any(|s| name.ends_with(s)),
    }
}

/// `flight.state` (S103): where the autopilot says the vehicle is, from
/// `MAV_LANDED_STATE` 1 to 4, in words.
pub const LANDED_STATES: [&str; 4] = ["On the ground", "In the air", "Taking off", "Landing"];

/// `vtol.state`: how a VTOL is flying, from `MAV_VTOL_STATE` 1 to 4, in
/// words.
pub const VTOL_STATES: [&str; 4] = [
    "Transition to forward flight",
    "Transition to hover",
    "Hover",
    "Forward flight",
];

/// Whether a `flight.state` says the vehicle is off the ground: taking off
/// and landing count as in the air. None for words that are not a state.
#[must_use]
pub fn off_the_ground(state: &str) -> Option<bool> {
    let at = LANDED_STATES.iter().position(|s| *s == state)?;
    Some(at != 0)
}

/// `rc.status`: what the autopilot says of its RC input, from
/// `MAV_SYS_STATUS_SENSOR_RC_RECEIVER` in `SYS_STATUS`. `ArduPilot` has a
/// receiver once it has had any RC input since it started, a ground
/// station's stick overrides included, and loses it in its RC failsafe.
pub const RC_RECEIVING: &str = "Receiving";
pub const RC_LOST: &str = "Signal lost";
pub const RC_NOT_SEEN: &str = "Not seen";

/// `airspeed.sensor` (FB-322): the airspeed sensor as
/// `MAV_SYS_STATUS_SENSOR_DIFFERENTIAL_PRESSURE` in `SYS_STATUS` says it is.
/// Anything but healthy marks the airspeed, which still shows its number.
pub const AIRSPEED_HEALTHY: &str = "Healthy";
pub const AIRSPEED_UNHEALTHY: &str = "Unhealthy";
pub const AIRSPEED_NOT_IN_USE: &str = "Not in use";
pub const AIRSPEED_NOT_FITTED: &str = "Not fitted";

/// A named value for panels.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryItem {
    /// Stable, such as `battery.voltage_v`.
    pub key: String,
    /// For people, such as "Battery".
    pub label: String,
    pub unit: Unit,
    /// A number, or absent when the item is text (such as the GPS fix).
    pub value: Option<f64>,
    pub text: Option<String>,
    pub source: String,
    pub component_id: u8,
    pub time_us: u64,
}

// Field by field, as [`PositionEstimate`] is: `clone_from` keeps the room
// its strings have.
impl Clone for TelemetryItem {
    fn clone(&self) -> Self {
        Self {
            key: self.key.clone(),
            label: self.label.clone(),
            unit: self.unit,
            value: self.value,
            text: self.text.clone(),
            source: self.source.clone(),
            component_id: self.component_id,
            time_us: self.time_us,
        }
    }

    fn clone_from(&mut self, from: &Self) {
        let Self {
            key,
            label,
            unit,
            value,
            text,
            source,
            component_id,
            time_us,
        } = from;
        self.key.clone_from(key);
        self.label.clone_from(label);
        self.unit = *unit;
        self.value = *value;
        self.text.clone_from(text);
        self.source.clone_from(source);
        self.component_id = *component_id;
        self.time_us = *time_us;
    }
}

/// A vehicle's latest telemetry: one estimate per source, one item per key.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleTelemetry {
    pub vehicle_id: String,
    pub positions: Vec<PositionEstimate>,
    pub items: Vec<TelemetryItem>,
}

impl VehicleTelemetry {
    /// Takes newer values from `update`, by source and by key.
    pub fn merge(&mut self, update: &Self) {
        for position in &update.positions {
            match self
                .positions
                .iter_mut()
                .find(|p| p.source == position.source && p.component_id == position.component_id)
            {
                Some(existing) => existing.clone_from(position),
                None => self.positions.push(position.clone()),
            }
        }
        for item in &update.items {
            match self
                .items
                .iter_mut()
                .find(|i| i.key == item.key && i.component_id == item.component_id)
            {
                Some(existing) => existing.clone_from(item),
                None => self.items.push(item.clone()),
            }
        }
    }

    /// As [`Self::merge`], taking the estimates and items themselves, so
    /// what a tick gathered goes out without a copy made of it.
    pub fn absorb(&mut self, positions: Vec<PositionEstimate>, items: Vec<TelemetryItem>) {
        if self.items.is_empty() {
            self.items.reserve(items.len());
        }
        for position in positions {
            match self
                .positions
                .iter_mut()
                .find(|p| p.source == position.source && p.component_id == position.component_id)
            {
                Some(existing) => *existing = position,
                None => self.positions.push(position),
            }
        }
        for item in items {
            match self
                .items
                .iter_mut()
                .find(|i| i.key == item.key && i.component_id == item.component_id)
            {
                Some(existing) => *existing = item,
                None => self.items.push(item),
            }
        }
    }
}

/// How the link to a vehicle is doing (S261, ADR-0004 2026-11-01): what the
/// data plane measures once a second, kept in memory beside the vehicle's
/// telemetry and never journaled.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkHealth {
    /// MAVLink's own ping, `TIMESYNC`: the median round trip of the
    /// replies to UXDuck's requests in the last few seconds, in
    /// milliseconds. Absent when there is none, with why.
    pub round_trip_ms: Option<f64>,
    /// Why there is no round trip.
    pub round_trip_missing: Option<RoundTripMissing>,
    /// Of the messages the vehicle sent in the last 10 s, the share lost on
    /// the way, from gaps in their sequence numbers, in percent. Absent
    /// when nothing was heard in that time.
    pub loss_percent: Option<f64>,
    /// Since the vehicle was last heard, any message, in milliseconds.
    pub age_ms: Option<u64>,
}

/// Why a vehicle has no round trip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoundTripMissing {
    /// Asked, and its first reply has not come yet.
    Waiting,
    /// Asked, and no reply in the last few seconds: it does not answer
    /// `TIMESYNC`, or the replies are lost.
    NoReply,
    /// Its link is read-only: UXDuck sends nothing on it.
    ReadOnly,
    /// Nobody supervises it, so its ground station heartbeat is withheld
    /// (S81), and so is the ping.
    Unsupervised,
    /// Its simulation is paused.
    Paused,
    /// UXDuck sends it nothing where it is heard.
    NotSent,
}

/// An onboard computer's clock against this computer's (S356, ADR-0049
/// amended 2026-11-13): what the data plane measures for each computer on a
/// vehicle, kept in memory beside its telemetry and never journaled.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputerClock {
    /// Its component id, 191 to 194.
    pub component_id: u8,
    /// Its clock less this computer's, in milliseconds: positive when it
    /// is ahead.
    pub offset_ms: f64,
    pub measured: ClockMeasured,
}

/// How a computer's clock was measured, and how far off it may be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClockMeasured {
    /// MAVLink's `TIMESYNC`: the reply with the shortest round trip of the
    /// last minute. The true offset is within `within_ms`, half that round
    /// trip, of `offset_ms`, whatever the delays each way.
    Timesync { within_ms: f64 },
    /// One way, from the time its `ONBOARD_COMPUTER_STATUS` says it was
    /// sent: the offset less the shortest delay on the way, so the true
    /// offset is `offset_ms` or ahead of it by that unknown delay.
    OneWay,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str, value: f64) -> TelemetryItem {
        TelemetryItem {
            key: key.into(),
            label: key.into(),
            unit: Unit::Volt,
            value: Some(value),
            text: None,
            source: "core".into(),
            component_id: 1,
            time_us: 0,
        }
    }

    #[test]
    fn merge_keeps_one_value_per_key() {
        let mut telemetry = VehicleTelemetry {
            vehicle_id: "v".into(),
            positions: vec![],
            items: vec![
                item("battery.voltage_v", 12.0),
                item("battery.current_a", 3.0),
            ],
        };
        telemetry.merge(&VehicleTelemetry {
            vehicle_id: "v".into(),
            positions: vec![],
            items: vec![item("battery.voltage_v", 11.5)],
        });
        assert_eq!(telemetry.items.len(), 2);
        assert_eq!(telemetry.items[0].value, Some(11.5));
    }
}
