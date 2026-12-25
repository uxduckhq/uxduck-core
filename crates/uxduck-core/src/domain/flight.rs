//! A flight (C8): arm to disarm, as UXDuck saw it, kept so a logbook can be
//! made from it. Landed but still armed does not end one; disarming does.

use serde::{Deserialize, Serialize};

/// How a flight ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlightEnd {
    /// Still armed.
    #[default]
    Open,
    /// It disarmed.
    Disarmed,
    /// UXDuck stopped while it was armed, ended when UXDuck last heard it;
    /// or its simulation was stopped or started again, ended then.
    Interrupted,
    /// Someone ended it while UXDuck could not hear the vehicle (`flight/end`),
    /// at when it was last heard. Never ended so by itself: a link can drop
    /// and come back (maintainer, 2026-10-24).
    ContactLost,
}

/// A flight's log sent to the account by itself, rather than with every
/// flight log while "Store flight logs and videos" is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlightLog {
    #[default]
    None,
    /// Asked for: on its way, cut from the connection's log here.
    Asked,
    /// In the account, as a recording named after the flight.
    Stored,
}

impl FlightLog {
    #[must_use]
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }
}

/// A mission a flight flew (C8). One mission can take several flights, a
/// battery swap apart: they share a run, and UXDuck asks about saving once
/// the run's mission is finished, not at each landing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightMission {
    /// The mission on the vehicle, by its content (`<vehicle>:<hash>`,
    /// S134), when UXDuck knew it: flights share a run only with the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission_id: Option<String>,
    /// The plan it was uploaded from, when UXDuck uploaded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_name: Option<String>,
    /// The vehicle said the mission was complete during this flight.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub completed: bool,
    /// The first flight of the run.
    pub run_id: String,
}

/// Whose a flight is (ADR-0041 G21, S442): its person's, or the organisation's
/// they saved it to. Decided as it arms.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FlightOwner {
    Personal,
    Organization { id: String, name: String },
}

/// Another connection a flight was heard on, and where its log was then.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightLink {
    pub link_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tlog: Option<FlightTlog>,
}

/// Where a flight's telemetry logs hold nothing from its vehicle (S460):
/// each stretch of its armed time longer than UXDuck takes a vehicle to be
/// lost, measured once over every connection it was heard on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryGaps {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<TelemetryGap>,
}

impl TelemetryGaps {
    /// The time the gaps add up to.
    #[must_use]
    pub fn missing_us(&self) -> u64 {
        self.gaps
            .iter()
            .map(|g| g.to_us.saturating_sub(g.from_us))
            .sum()
    }
}

/// One stretch with nothing from the vehicle: from the last record heard,
/// or the arming, to the next, or the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryGap {
    pub from_us: u64,
    pub to_us: u64,
}

/// Where a flight's log begins: the tlog's file name and the offset of its
/// first record after arming.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightTlog {
    pub file: String,
    pub offset: u64,
}

/// The parameters a flight armed with (C7): enough to tell later whether
/// two flights flew the same configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightParams {
    /// SHA-256 of every parameter, one `NAME=value` line each, by name.
    pub digest: String,
    pub count: u32,
}

/// Someone who acted on the vehicle during a flight, from their first
/// command or claim: each a part of the flight (handovers, maintainer
/// 2026-10-23).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightOperator {
    pub operator_id: String,
    pub name: String,
    pub from_us: u64,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact about the flight"
)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flight {
    pub id: String,
    pub vehicle_id: String,
    /// The vehicle's MAVLink system ID when it armed, absent for entries
    /// recorded before UXDuck kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_id: Option<u8>,
    /// The vehicle's name and type when it flew.
    pub vehicle_name: String,
    pub vehicle_type: String,
    /// A person's name for it, shown in the flight list and its replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A simulation's, by its link.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub simulated: bool,
    /// UXDuck first heard it already armed, so it began earlier.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seen_armed: bool,
    pub armed_at_us: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at_us: Option<u64>,
    #[serde(default)]
    pub end: FlightEnd,
    /// Time off the ground, for one that flies.
    #[serde(default)]
    pub air_us: u64,
    /// Time moving, for every vehicle: its ground speed above 0.5 m/s
    /// (FB-228). None for an entry recorded before UXDuck kept it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_height_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_speed_mps: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_start_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_end_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operators: Vec<FlightOperator>,
    /// Saved to the account (C9): flight data is off by default, so a
    /// flight goes to the account, and the logbook on every computer, only
    /// when someone keeps it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
    /// Recorded on this computer, rather than had from the account. Never
    /// sent: the account's copy says false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recorded_here: bool,
    /// Deleted from the account after it was saved; kept here, and not
    /// saved again (the account keeps its removal).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left_account: bool,
    /// While open: when UXDuck last heard the vehicle, if it has gone
    /// offline since. Cleared when it is heard again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_lost_at_us: Option<u64>,
    /// The connection it was heard on, for its flight log here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_id: Option<String>,
    /// The connection's tlog it began in and where (ADR-0039 R10), for its
    /// replay; absent for flights from before, found by the times in the
    /// files' names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tlog: Option<FlightTlog>,
    /// Where its log ended in that connection's tlogs, as it ended, so its
    /// size is its own (FB-148). Absent for one still armed, one ended
    /// when UXDuck stopped, and flights from before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tlog_end: Option<FlightTlog>,
    /// The other connections it was heard on while it flew (ADR-0039 R10,
    /// 2026-11-22), such as 4G beside a radio, each with where its log was
    /// when the flight first heard it there. Its replay merges what each
    /// brought, so a connection that dropped out leaves no gap.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_links: Vec<FlightLink>,
    /// Where its telemetry logs hold nothing from its vehicle (S460),
    /// measured once its logs here were read: as it ended, or the first
    /// time it was listed for one from before. Absent until then, and for
    /// one whose logs are not here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telemetry_gaps: Option<TelemetryGaps>,
    /// Its flight log in the account on its own (2026-10-24): asked for
    /// while "Store flight logs and videos" is off, then stored.
    #[serde(default, skip_serializing_if = "FlightLog::is_none")]
    pub log: FlightLog,
    /// Its camera video goes to the account with it (ADR-0046 B11): synced
    /// with "What to sync" at video, or its video added by hand.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sync_video: bool,
    /// The mission it flew, if it flew one (C8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mission: Option<FlightMission>,
    /// The parameters it armed with (C7), when UXDuck had them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<FlightParams>,
    /// Its checklist as it stood when it armed, and every override
    /// (S193, ADR-0038 K14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checklist: Option<crate::domain::checklist::ChecklistRecord>,
    /// Its `.uxflight` files on other disks (ADR-0062): written by Move or
    /// copy, or the file it was opened from. Paths on this computer, so
    /// never sent to the account.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<FlightCopy>,
    /// The autopilot's own log it was made from (S459): an arming that log
    /// records and no Logbook flight covered. A path on this computer, so
    /// never sent to the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autopilot_log: Option<FlightLogFile>,
    /// Whose it was to be when it armed (S442), while signed in to an
    /// account in an organisation. Sent beside the copy, never in it, so
    /// a UXDuck from before still takes the copy. None leaves it to the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<FlightOwner>,
    pub version: u64,
}

/// The autopilot log a Logbook entry was made from (S459).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightLogFile {
    pub path: String,
}

/// A flight's `.uxflight` file (ADR-0062).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlightCopy {
    pub path: String,
}
