//! The live view of one MAVLink network: the peer table, component addresses,
//! vehicle grouping and presence (ADR-0004). Logic over frames and time; the
//! caller supplies both and carries out the effects.

use std::collections::BTreeMap;
mod camera_settings;
mod routes;

use uxduck_core::domain::modes::AvailableMode;
use uxduck_core::domain::parameter::same_value;
use uxduck_core::domain::telemetry::{
    Altitude, AltitudeFrame, TelemetryItem, Unit, VehicleTelemetry,
};

use crate::decode::{Message, decode, firmware_commit, firmware_version};
use crate::files::{self, FtpClient};
use crate::framing::split;
use crate::identity::{provisional_vid, simulated_vid, uid_text, vid_from_uid};
use crate::producers::{Produced, Producer, core_producers, rc_rssi_pct};
use crate::sim::{Route, request_autopilot_version_frame, set_message_interval_frame};
use crate::transfers::{
    Failure, MissionDownload, MissionUpload, Out, Param, ParamDownload, ParamWrite, Step, Timing,
};

/// Parameter writes that arrive together go up as one file when there are
/// at least this many (S121, ADR-0027 F13); fewer go by `PARAM_SET`.
pub const PARAM_FILE_WRITES: usize = 8;

/// How far a vehicle's boot instant may move before it counts as a reboot:
/// link delay and clock drift stay well inside it.
const REBOOT_TOLERANCE_US: u64 = 5_000_000;

/// How often a vehicle that has not said its UID is still asked after the
/// first few times: one on a poor radio is told from the others once an
/// answer gets through.
const VERSION_STILL_ASKED_US: u64 = 30_000_000;

/// How long a vehicle heard where another is known is waited for to say
/// which it is before it is taken for one of its own, and how often it is
/// asked meanwhile.
const UNPLACED_US: u64 = 5_000_000;
const UNPLACED_ASKED_US: u64 = 1_000_000;

/// How far a vehicle's time since boot may move on across a silence for it
/// to count as paused rather than restarted.
const PAUSE_SLACK_MS: u32 = 5_000;
/// How far back `time_boot_ms` may go by reordering alone. Further back,
/// the autopilot restarted.
const REORDERING_MS: u32 = 1_000;
/// How long after its boot a PX4 may still be starting. It ignores requests
/// for its parameters until its start script has ended, or for 20 s from its
/// first MAVLink link (`mavlink_receiver.cpp`), which comes some seconds into
/// the script.
const PX4_STARTS_US: u64 = 40_000_000;

const MAV_CMD_NAV_TAKEOFF: u16 = 22;
const MAV_CMD_CONDITION_YAW: u16 = 115;
const MAV_CMD_DO_REPOSITION: u16 = 192;
const MAV_CMD_DO_SET_MODE: u16 = 176;
const MAV_FRAME_GLOBAL_INT: u8 = 5;
const MAV_FRAME_GLOBAL_RELATIVE_ALT_INT: u8 = 6;
const MAV_FRAME_GLOBAL_TERRAIN_ALT_INT: u8 = 11;
/// `AVAILABLE_MODES`: a vehicle's own list of modes, asked for by
/// `MAV_CMD_REQUEST_MESSAGE`.
const AVAILABLE_MODES: u32 = 435;
/// `MAV_CMD_RUN_PREARM_CHECKS`.
const RUN_PREARM_CHECKS: u16 = 401;

pub const RC_CHANNELS_HZ: u16 = 2;

/// Telemetry the daemon asks each autopilot to stream, as (message id,
/// interval in µs), when it first hears it on a link it may write to.
/// ArduPilot's Copter, Heli and Blimp stream nothing by default (every
/// `SRn_` rate is 0), so whatever the app needs from them has to be here.
pub const STREAM_RATES: [(u32, u32); 23] = [
    (33, 200_000),  // GLOBAL_POSITION_INT, 5 Hz
    (30, 100_000),  // ATTITUDE, 10 Hz
    (1, 1_000_000), // SYS_STATUS, 1 Hz
    (24, 500_000),  // GPS_RAW_INT, 2 Hz
    (74, 250_000),  // VFR_HUD, 4 Hz
    (65, 1_000_000 / RC_CHANNELS_HZ as u32),
    (36, 200_000),    // SERVO_OUTPUT_RAW, 5 Hz: surfaces and motors (S35)
    (42, 1_000_000),  // MISSION_CURRENT, 1 Hz: the item flown to (S34)
    (62, 500_000),    // NAV_CONTROLLER_OUTPUT, 2 Hz: distance to the waypoint (S43)
    (193, 1_000_000), // EKF_STATUS_REPORT, 1 Hz (S72)
    (241, 1_000_000), // VIBRATION, 1 Hz (S72)
    (147, 1_000_000), // BATTERY_STATUS, 1 Hz: battery used (S72)
    (137, 1_000_000),
    (245, 1_000_000),
    (136, 1_000_000), // TERRAIN_REPORT, 1 Hz: the height above terrain
    (87, 500_000),    // POSITION_TARGET_GLOBAL_INT, 2 Hz: where it is going
    (242, 5_000_000), // HOME_POSITION, every 5 s: otherwise only when it is set
    (49, 5_000_000),  // GPS_GLOBAL_ORIGIN, every 5 s, once it has an EKF origin
    (168, 1_000_000), // WIND, 1 Hz (S72)
    (132, 500_000),   // DISTANCE_SENSOR, 2 Hz: the rangefinder (S72)
    // TERRAIN_REQUEST (S118): ArduPilot asks a ground station for terrain
    // only on a channel streaming this, and itself at most every 2 s.
    (133, 1_000_000),
    // FENCE_STATUS, 1 Hz (S132): a breach, while the vehicle has a fence.
    (162, 1_000_000),
    // GIMBAL_DEVICE_ATTITUDE_STATUS, 1 Hz: where its camera points, for the
    // 3D map's Drone camera, while it has a gimbal (2026-10-18; 1 Hz to
    // spare a telemetry radio, maintainer).
    (285, 1_000_000),
];

/// PX4's estimator and wind, what ArduPilot sends as `EKF_STATUS_REPORT` and
/// `WIND`: asked of PX4 alone, as ArduPilot sends neither.
const PX4_STREAM_RATES: [(u32, u32); 2] = [
    (230, 1_000_000), // ESTIMATOR_STATUS, 1 Hz
    (231, 1_000_000), // WIND_COV, 1 Hz
];

/// Terrain's rows in `STREAM_RATES`: `TERRAIN_REPORT` and `TERRAIN_REQUEST`.
const TERRAIN_STREAMS: [u32; 2] = [136, 133];

/// Whether a vehicle's firmware can have terrain, by the type its heartbeat
/// gives. ArduPilot builds terrain into Plane, Copter and Sub. Rover (a
/// ground rover or a boat), Blimp (an airship) and the antenna tracker have
/// none, and Rover 4.6's simulator stops when asked to stream terrain
/// (FB-365). The type comes with the first heartbeat, before anything is
/// asked. `AUTOPILOT_VERSION`'s terrain capability comes later and follows
/// `TERRAIN_ENABLE`, so it would change what a plane or copter is asked.
fn has_terrain(mav_type: &str) -> bool {
    !matches!(
        mav_type,
        "GroundRover" | "SurfaceBoat" | "Airship" | "AntennaTracker"
    )
}

/// The rates asked of an autopilot: `STREAM_RATES`, without terrain for a
/// vehicle that has none, and for PX4 its own rows.
fn stream_rates(autopilot: &str, mav_type: &str) -> impl Iterator<Item = (u32, u32)> + use<> {
    let own: &[(u32, u32)] = if autopilot == "Px4" {
        &PX4_STREAM_RATES
    } else {
        &[]
    };
    let terrain = has_terrain(mav_type);
    STREAM_RATES
        .into_iter()
        .filter(move |(id, _)| terrain || !TERRAIN_STREAMS.contains(id))
        .chain(own.iter().copied())
}

/// A terrain report older than this no longer gives the fused position an
/// above-ground altitude: the stream stopped, or the data went.
const TERRAIN_FRESH_US: u64 = 5_000_000;
/// A log listing ends this long after the autopilot last said anything for
/// it. ArduPilot sends nothing while armed or while another ground station
/// downloads a log, and a lost request gets no answer either, so a listing
/// never waits longer than this for one.
pub const LOG_LIST_SILENT_US: u64 = 2_000_000;

/// The fused position's altitude above the ground, as an item.
const ABOVE_TERRAIN: &str = "altitude.above_terrain_m";

/// Heartbeat age after which a vehicle is `offline`, unless the daemon is
/// told otherwise: the time UXDuck takes a vehicle to be lost. A flight's
/// telemetry log silent for longer has a gap (S460).
pub const OFFLINE_AFTER_US: u64 = 15_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Heartbeat age after which a vehicle is `stale`.
    pub stale_after_us: u64,
    /// Heartbeat age after which a vehicle is `offline`.
    pub offline_after_us: u64,
    /// A peer silent this long is forgotten; its vehicles keep their last address.
    pub peer_expiry_us: u64,
    /// How often to ask again for `AUTOPILOT_VERSION`, and how many times.
    pub version_retry_us: u64,
    pub version_attempts: u8,
    /// How long to wait for a command's acknowledgement, and how many times
    /// to send it (the MAVLink command protocol).
    pub command_timeout_us: u64,
    pub command_attempts: u8,
    /// After a vehicle comes back online, how long to wait before judging
    /// its streams (ADR-0004 rate reconciliation).
    pub stream_settle_us: u64,
    /// The parameter and mission protocols.
    pub transfers: Timing,
    /// The system id UXDuck sends as, and the one replies are addressed
    /// to: a daemon setting, [`crate::GCS_SYSTEM_ID`] unless changed.
    pub gcs_system_id: u8,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            stale_after_us: 3_000_000,
            offline_after_us: OFFLINE_AFTER_US,
            peer_expiry_us: 300_000_000,
            version_retry_us: 3_000_000,
            version_attempts: 5,
            command_timeout_us: 1_500_000,
            command_attempts: 3,
            stream_settle_us: 2_000_000,
            transfers: Timing::default(),
            gcs_system_id: crate::GCS_SYSTEM_ID,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Online,
    Stale,
    Offline,
}

/// What the session knows about one vehicle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    /// The VID: derived from the UID once known, provisional before.
    pub id: String,
    /// Earlier ids of the same vehicle (a provisional id replaced by the derived one).
    pub aliases: Vec<String>,
    pub connections: Option<uxduck_core::domain::vehicle::VehicleConnections>,
    pub link_id: String,
    /// The link-level source, such as `192.168.1.20:14550`.
    pub peer: String,
    pub system_id: u8,
    pub component_ids: Vec<u8>,
    pub autopilot: String,
    pub vehicle_type: String,
    pub uid: Option<String>,
    pub firmware: Option<String>,
    /// The first 8 characters of its git hash, when it says.
    pub firmware_commit: Option<String>,
    pub presence: Presence,
    pub last_heartbeat_us: u64,
    /// From the heartbeat's base mode.
    pub armed: bool,
    /// The flight mode by name, when the vehicle type's modes are known.
    pub mode: Option<String>,
}

/// A command to carry out for the engine.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandOrder {
    pub receipt_id: String,
    pub vehicle_id: String,
    pub command: uxduck_core::domain::command::Command,
    pub force: bool,
}

/// How a command ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandOutcome {
    Accepted,
    /// The acknowledgement's result, in words.
    Rejected(String),
    Timeout,
    NotSent(String),
}

/// What the caller must do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    /// A vehicle appeared or changed in a way worth recording.
    Vehicle(Box<Observation>),
    /// A vehicle asked for terrain (`TERRAIN_REQUEST`, S118): the groups of
    /// a block of its grid it lacks. It asks again for what is still
    /// missing.
    TerrainRequest {
        vehicle_id: String,
        block: crate::terrain::Block,
        mask: u64,
    },
    /// Terrain answers that went to a vehicle (S310): the groups of a
    /// block sent in one go, by their bits.
    TerrainSent {
        vehicle_id: String,
        block: crate::terrain::Block,
        mask: u64,
    },
    /// A vehicle's answer to a `TERRAIN_CHECK` (S119): `Some(None)` when
    /// it has no terrain there, `None` when it did not answer.
    TerrainChecked {
        vehicle_id: String,
        lat: i32,
        lon: i32,
        height: Option<Option<f32>>,
    },
    /// A vehicle's logs as its autopilot lists them (`LOG_ENTRY`), for
    /// [`Session::list_logs`]: `(id, time_utc, size)` by id. Those that
    /// came, when it stopped answering before the last.
    LogsListed {
        vehicle_id: String,
        logs: Vec<(u16, u32, u32)>,
    },
    /// A vehicle listed its own modes (`AVAILABLE_MODES`), whole, and the
    /// list differs from the last one it gave.
    Modes {
        vehicle_id: String,
        modes: Vec<AvailableMode>,
    },
    /// What changed in a vehicle's telemetry since the last tick.
    Telemetry(VehicleTelemetry),
    /// Every rate controller sample since the last tick, uncoalesced
    /// (S330): the response graph needs them all.
    TuningSamples {
        vehicle_id: String,
        samples: Vec<uxduck_core::domain::tuning_response::Sample>,
    },
    /// An aircraft the vehicle's receiver heard (`ADSB_VEHICLE`, S168).
    Traffic {
        vehicle_id: String,
        report: uxduck_core::domain::traffic::TrafficReport,
    },
    /// A command ended.
    CommandDone {
        receipt_id: String,
        outcome: CommandOutcome,
        attempts: u8,
    },
    /// When the vehicle's autopilot last booted, in the caller's clock:
    /// once it is known (and the vehicle has its lasting id), and again
    /// after each reboot.
    Booted {
        vehicle_id: String,
        boot_instant_us: u64,
        /// Seen restarting in this session, rather than first heard.
        restarted: bool,
    },
    /// MAVLink's autopilot component took the vehicle over from the
    /// component it was found at (UXD-222). What was read before came from
    /// that component, so it is read again once the autopilot's boot is
    /// announced, as for a vehicle first heard.
    AutopilotChanged { vehicle_id: String },
    /// The vehicle's mission, fence or rally points changed on board, not
    /// by an upload of this session (S199): another ground station, a
    /// script. Told by `MISSION_CURRENT`'s mission count and plan ids.
    MissionChanged { vehicle_id: String },
    /// A parameter download ended. By MAVLink FTP each parameter's default
    /// comes too (S74); by the list, none do.
    Parameters {
        vehicle_id: String,
        result: Result<Vec<Param>, Failure>,
        defaults: BTreeMap<String, f32>,
    },
    /// What this session holds of the vehicle's RC calibration, which it
    /// encodes pilot input with: whether it has read it, not yet when it
    /// first hears the vehicle (a new connection, a daemon start) or the
    /// vehicle restarts, and why a rover's throttle calibration can't be
    /// used. Said whenever that changes, part way through a read too, and
    /// under each new id.
    RcCalibration {
        vehicle_id: String,
        read: bool,
        problem: Option<String>,
    },
    /// A parameter the vehicle reported outside a download: it changed
    /// it itself, another ground station did, or it answered a read.
    /// `station` when another ground station was heard lately.
    ParamValue {
        vehicle_id: String,
        param: Param,
        station: bool,
    },
    /// A file job's progress or end (S121): `event` is never
    /// `Parameters` or `ParamsWritten`, which become the effects above.
    File {
        vehicle_id: String,
        event: files::Event,
    },
    /// A parameter write ended: the value the vehicle now reports.
    ParamWritten {
        order_id: String,
        result: Result<Param, Failure>,
        attempts: u8,
    },
    /// A mission download ended.
    Mission {
        vehicle_id: String,
        result: Result<Vec<crate::decode::MissionItemInt>, Failure>,
    },
    /// A fence (1) or rally points (2) download ended (S128).
    MissionPart {
        vehicle_id: String,
        kind: u8,
        result: Result<Vec<crate::decode::MissionItemInt>, Failure>,
    },
    /// A mission upload ended.
    MissionUploaded {
        order_id: String,
        result: Result<(), Failure>,
    },
    /// How far a transfer has come (S127): sent as it goes, and when it
    /// asks again after a silence (`attempt` above 1).
    Progress {
        vehicle_id: String,
        transfer: TransferKind,
        done: u32,
        total: Option<u32>,
        attempt: u8,
    },
    /// Send these bytes to this peer on this link.
    Send {
        link_id: String,
        peer: String,
        bytes: Vec<u8>,
    },
    /// A message from the vehicle (`STATUSTEXT`), whole: the parts of a
    /// long one joined (S26).
    StatusText {
        vehicle_id: String,
        component_id: u8,
        /// `MAV_SEVERITY`: 0 emergency to 7 debug.
        severity: u8,
        text: String,
    },
    /// A PX4 vehicle's own parameter metadata, the text of its
    /// `parameters.json`, or why it gave none (ADR-0021 P12).
    ParameterMetadata {
        vehicle_id: String,
        result: Result<String, String>,
    },
    /// What PX4's latest health and arming report says about the mode it
    /// is in, each time that changes.
    ArmingChecks {
        vehicle_id: String,
        checks: crate::px4_events::ArmingChecks,
    },
    /// A compass calibration's progress or result (S184).
    MagCal { vehicle_id: String, report: MagCal },
    /// The vehicle's accelerometer calibration asks this ground station to
    /// hold it in a position (S186): `MAV_CMD_ACCELCAL_VEHICLE_POS`'s
    /// `ACCELCAL_VEHICLE_POS`, 1 to 6, or 16777215 for success and 16777216
    /// for failure, which `ArduPilot` repeats once a second until it
    /// restarts.
    AccelCalPosition { vehicle_id: String, position: u32 },
    /// A vehicle's camera named a video stream (S39).
    VideoStream {
        vehicle_id: String,
        component_id: u8,
        stream_id: u8,
        /// `VIDEO_STREAM_TYPE`.
        kind: u8,
        uri: String,
    },
    /// A camera of a vehicle as it is now known (S404): told when it is
    /// first heard, when it says what it is, when its streams change and
    /// when it goes or returns.
    Camera(Box<crate::camera::Observation>),
    /// A camera that was listed is no camera of its own: its autopilot was
    /// passing on a camera component's answer, or its address was let go.
    CameraRemoved {
        vehicle_id: String,
        component_id: u8,
        device_id: Option<u8>,
    },
    /// A gimbal of a vehicle as it is now known (S406): told when its
    /// manager says what it manages, when who holds it or what its yaw is
    /// held from changes, and when it goes or returns.
    Gimbal(Box<crate::gimbal::Observation>),
    /// A gimbal that was listed is at no address any more.
    GimbalRemoved {
        vehicle_id: String,
        component_id: u8,
        device_id: u8,
    },
    /// What a camera last said of its settings, its card and what it is
    /// capturing (S405): told when any of it changes.
    CameraState {
        vehicle_id: String,
        component_id: u8,
        device_id: Option<u8>,
        state: Box<crate::camera_control::State>,
    },
    /// A photo a camera said it took (S405), told once.
    CameraImage {
        vehicle_id: String,
        component_id: u8,
        device_id: Option<u8>,
        image: Box<crate::camera_control::Image>,
    },
    /// A command still waiting was answered `MAV_RESULT_IN_PROGRESS`
    /// (S405): the vehicle is working on it, this far in percent when it
    /// says. Its end comes as `CommandDone`.
    CommandProgress {
        receipt_id: String,
        progress: Option<u8>,
    },
    /// A camera's definition file as it was read over MAVLink FTP (S411):
    /// its bytes, not yet checked, or why there are none.
    CameraDefinition {
        vehicle_id: String,
        /// The camera's own component.
        component_id: u8,
        result: Result<Vec<u8>, String>,
    },
    /// The settings a camera gave as extended parameters (S411). `read`
    /// ends a read that was asked for: every value is in, or why not.
    CameraSettings {
        vehicle_id: String,
        component_id: u8,
        values: Vec<(String, crate::camera_params::Value)>,
        read: Option<Result<(), String>>,
    },
}

/// A long message's parts: link, peer, system, component and message id.
type TextKey = (String, String, u8, u8, u16);

/// A log listing under way: each entry's time and size by id, and when it
/// was asked or last answered.
type LogListing = (BTreeMap<u16, (u32, u32)>, u64);

/// The end of a download of one kind: the mission, or a part (S128).
fn part_effect(
    vehicle_id: String,
    kind: u8,
    result: Result<Vec<crate::decode::MissionItemInt>, Failure>,
) -> Effect {
    if kind == 0 {
        Effect::Mission { vehicle_id, result }
    } else {
        Effect::MissionPart {
            vehicle_id,
            kind,
            result,
        }
    }
}

/// A vehicle's compass calibration as it reports it (S184, ADR-0037 V5):
/// `MAG_CAL_PROGRESS` while a compass is being calibrated, then
/// `MAG_CAL_REPORT`, which `ArduPilot` repeats until it restarts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MagCal {
    Progress {
        compass_id: u8,
        /// The compasses being calibrated, a bit each.
        cal_mask: u8,
        /// `MAG_CAL_STATUS`.
        cal_status: u8,
        attempt: u8,
        completion_pct: u8,
        completion_mask: [u8; 10],
        direction: [f32; 3],
    },
    Report {
        compass_id: u8,
        cal_mask: u8,
        /// `MAG_CAL_STATUS`: 4 is success, 5 and on a failure.
        cal_status: u8,
        autosaved: bool,
        /// Milligauss, lower being better.
        fitness: f32,
        offsets: [f32; 3],
    },
}

/// `MAV_CMD_ACCELCAL_VEHICLE_POS` (S186): a vehicle asks for a position
/// with it, and the ground station answers with it.
const MAV_CMD_ACCELCAL_VEHICLE_POS: u16 = 42429;

/// `MAV_CMD_DO_START_MAG_CAL`: its progress and report are asked for with
/// it, since `ArduCopter` streams nothing it is not asked for.
const MAV_CMD_DO_START_MAG_CAL: u16 = 42424;
/// `MAV_CMD_DO_MOTOR_TEST` (S188): renewed every 0.5 s while a person holds
/// a motor's press. Each is sent once: a newer one replaces one still
/// waiting for its answer, and none is sent again, so a stop is never held
/// back by a renewal and a renewal never spins a motor after it was let go.
const MAV_CMD_DO_MOTOR_TEST: u16 = 209;
/// PX4's motor test, `MAV_CMD_ACTUATOR_TEST` (S191): renewed and sent the
/// same way.
const MAV_CMD_ACTUATOR_TEST: u16 = 310;

/// A motor test of either autopilot's kind.
const fn motor_test(command: u16) -> bool {
    command == MAV_CMD_DO_MOTOR_TEST || command == MAV_CMD_ACTUATOR_TEST
}
/// `MAG_CAL_PROGRESS` four times a second, and `MAG_CAL_REPORT` once.
const MAG_CAL_STREAMS: [(u32, u32); 2] = [(191, 250_000), (192, 1_000_000)];

/// Which transfer a progress report or a cancel is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferKind {
    Parameters,
    MissionDownload,
    MissionUpload,
}

fn as_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The receipt fence belongs to the operation, not its most recent retry.
#[derive(Clone, Debug)]
struct PendingTransfer<T> {
    issued_us: u64,
    protocol: T,
}

impl<T> PendingTransfer<T> {
    fn new(protocol: T, issued_us: u64) -> Self {
        Self {
            issued_us,
            protocol,
        }
    }
    fn accepts(&self, received_us: u64) -> bool {
        received_us >= self.issued_us
    }
}

/// A vehicle heard where one with a known UID was, and what is to be said
/// of it once it is known which vehicle it is.
#[derive(Clone, Debug)]
struct Unplaced {
    since_us: u64,
    said: Vec<Effect>,
}

#[derive(Clone, Debug)]
struct Vehicle {
    observation: Observation,
    autopilot_component: u8,
    /// Its heartbeat's `custom_mode`.
    custom_mode: u32,
    /// PX4's events, its latest health and arming report, and what was last
    /// said of it.
    px4_events: crate::px4_events::Events,
    arming: Option<crate::px4_events::Report>,
    arming_said: Option<crate::px4_events::ArmingChecks>,
    /// Where PX4 keeps its parameters' metadata, and reading it.
    px4_metadata: crate::px4_metadata::Metadata,
    version_requests: u8,
    last_request_us: u64,
    /// While another vehicle may be at its address, and until it says its
    /// UID again: what it was when it was last surely itself.
    doubted: Option<Box<Observation>>,
    /// Until it is known which vehicle it is, nothing is said of it.
    unplaced: Option<Unplaced>,
    /// Produced since the last tick; sent and cleared on the next.
    pending: Produced,
    /// When it last came online, for the stream settle window.
    online_since_us: u64,
    /// Each desired stream's state, by message id.
    streams: BTreeMap<u32, Stream>,
    /// When the autopilot booted, from `time_boot_ms`, and whether the
    /// caller has been told.
    boot_instant_us: Option<u64>,
    boot_announced: bool,
    /// The latest `time_boot_ms` heard: going back means a restart.
    last_time_boot_ms: u32,
    params: Option<PendingTransfer<ParamDownload>>,
    rc_input: crate::rc_input::RcInput,
    /// What `Effect::RcCalibration` last said, under which id.
    rc_said: Option<(String, bool, Option<String>)>,
    rc_overridden: [bool; 18],
    /// The sticks and button bits of the last `MANUAL_CONTROL` sent: held
    /// buttons (a gripper's, S263) must be let go by a frame of their own,
    /// since `ArduSub` keeps acting on the last bits it heard.
    manual_sent: Option<([i16; 4], u32)>,
    /// MAVLink FTP: the parameter file, tried before the list (S74), and
    /// the vehicle's files (S121).
    ftp: FtpClient,
    /// The parameters came by file, from ArduPilot: writes may go up as one.
    params_by_file: bool,
    /// Writes waiting for the next tick, to go together (ADR-0027 F13).
    batch: Vec<(String, Param)>,
    writes: Vec<PendingTransfer<ParamWrite>>,
    mission_download: Option<PendingTransfer<MissionDownload>>,
    mission_upload: Option<PendingTransfer<MissionUpload>>,
    /// Home's altitude above mean sea level, from `GLOBAL_POSITION_INT`,
    /// for PX4's take-off.
    home_amsl_m: Option<f32>,
    /// The latest fused position, retained across telemetry flushes, for a
    /// simulated submarine's explicit Go to heading.
    position: Option<(f64, f64, u64)>,
    heading: Option<(f64, u64)>,
    /// The terrain's height above mean sea level under the vehicle, from
    /// the latest `TERRAIN_REPORT` with data, and when it came.
    terrain: Option<(f64, u64)>,
    /// It has sent a `TERRAIN_REPORT`, so a fused position without a fresh
    /// terrain height has an unknown altitude above the ground.
    terrain_heard: bool,
    /// The modes it lists itself (`AVAILABLE_MODES`), once every one has come.
    modes: Vec<AvailableMode>,
    /// The ones heard so far of a list being sent, by index.
    modes_heard: BTreeMap<u8, AvailableMode>,
    /// `AVAILABLE_MODES_MONITOR`'s count of changes, as last heard.
    modes_seq: Option<u8>,
    /// `MISSION_CURRENT`'s mission count and plan ids, as last heard (S199).
    plan_ids: Option<[u32; 4]>,
    /// Where our own upload's effect on those is in being taken quietly.
    after_upload: AfterUpload,
    /// The response graph's samples since the last tick (S330).
    tuning: crate::tuning::Feed,
}

/// After an upload of ours, `MISSION_CURRENT` reports what it stored: its
/// count and ids are taken quietly until a second after the first one heard
/// since it ended, as the autopilot may take a moment to report them (S199).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum AfterUpload {
    #[default]
    Watching,
    Ended,
    QuietUntil(u64),
}

/// How long after our upload `MISSION_CURRENT` is still taken as its doing.
const AFTER_UPLOAD_QUIET_US: u64 = 1_000_000;

impl Vehicle {
    fn new(
        (link_id, peer, system_id): &(String, String, u8),
        component_id: u8,
        autopilot: &str,
        mav_type: &str,
        now_us: u64,
    ) -> Self {
        Self {
            observation: Observation {
                id: provisional_vid(link_id, peer, *system_id),
                aliases: Vec::new(),
                connections: None,
                link_id: link_id.clone(),
                peer: peer.clone(),
                system_id: *system_id,
                component_ids: vec![component_id],
                autopilot: autopilot.to_owned(),
                vehicle_type: mav_type.to_owned(),
                uid: None,
                firmware: None,
                firmware_commit: None,
                presence: Presence::Offline,
                last_heartbeat_us: now_us,
                armed: false,
                mode: None,
            },
            autopilot_component: component_id,
            custom_mode: 0,
            px4_events: crate::px4_events::Events::default(),
            arming: None,
            arming_said: None,
            px4_metadata: crate::px4_metadata::Metadata::default(),
            version_requests: 0,
            last_request_us: 0,
            doubted: None,
            unplaced: None,
            pending: Produced::default(),
            online_since_us: now_us,
            streams: stream_rates(autopilot, mav_type)
                .map(|(id, _)| (id, Stream::default()))
                .collect(),
            boot_instant_us: None,
            boot_announced: false,
            last_time_boot_ms: 0,
            params: None,
            rc_input: crate::rc_input::RcInput::default(),
            rc_said: None,
            rc_overridden: [false; 18],
            manual_sent: None,
            ftp: FtpClient::new(),
            params_by_file: false,
            batch: Vec::new(),
            writes: Vec::new(),
            mission_download: None,
            mission_upload: None,
            home_amsl_m: None,
            position: None,
            heading: None,
            terrain: None,
            terrain_heard: false,
            modes: Vec::new(),
            modes_heard: BTreeMap::new(),
            modes_seq: None,
            plan_ids: None,
            after_upload: AfterUpload::Watching,
            tuning: crate::tuning::Feed::default(),
        }
    }

    /// It restarted, or was lost and is heard again, so another vehicle may
    /// be at its address now: it is asked for its UID again (ADR-0004).
    fn doubt(&mut self) {
        if self.observation.uid.is_some() && self.doubted.is_none() {
            self.doubted = Some(Box::new(self.observation.clone()));
            self.version_requests = 0;
        }
    }

    /// It is heard where `known` was before the link was turned off, so it is
    /// that vehicle until it says otherwise: it is asked for its UID again.
    fn again(&mut self, known: Observation) {
        let seen = &mut self.observation;
        seen.id.clone_from(&known.id);
        seen.aliases.clone_from(&known.aliases);
        seen.uid.clone_from(&known.uid);
        seen.firmware.clone_from(&known.firmware);
        seen.firmware_commit.clone_from(&known.firmware_commit);
        self.doubted = Some(Box::new(known));
    }

    /// Whether it has still to say which vehicle it is.
    const fn unidentified(&self) -> bool {
        self.observation.uid.is_none() || self.doubted.is_some()
    }

    fn tuning_samples(&mut self) -> Option<Effect> {
        let samples = self.tuning.drain();
        let vehicle_id = self.observation.id.clone();
        (!samples.is_empty()).then_some(Effect::TuningSamples {
            vehicle_id,
            samples,
        })
    }

    /// Whether it is a PX4 that may not answer for its parameters yet.
    fn px4_starting(&self, now_us: u64) -> bool {
        self.observation.autopilot == "Px4"
            && self
                .boot_instant_us
                .is_some_and(|boot| now_us.saturating_sub(boot) < PX4_STARTS_US)
    }

    /// `ArduSub` ignores reposition's yaw: apply the heading separately.
    fn go_to_heading(
        &self,
        command: &uxduck_core::domain::command::Command,
        now_us: u64,
    ) -> Result<Option<(u16, crate::commands::Wire)>, &'static str> {
        use uxduck_core::domain::command::{Command, GoToHeading};
        let Command::GoTo {
            latitude_deg,
            longitude_deg,
            heading,
            ..
        } = command
        else {
            return Ok(None);
        };
        let current = || {
            self.heading
                .filter(|(_, at)| now_us.saturating_sub(*at) <= 5_000_000)
                .map(|(degrees, _)| degrees)
                .ok_or("a fresh heading is required to keep the current heading")
        };
        let degrees = match heading.unwrap_or(GoToHeading::FaceDestination) {
            GoToHeading::KeepCurrent => current()?,
            GoToHeading::Set { degrees } => degrees.rem_euclid(360.0),
            GoToHeading::FaceDestination => {
                let Some((lat, lon, _)) = self
                    .position
                    .filter(|(_, _, at)| now_us.saturating_sub(*at) <= 5_000_000)
                else {
                    return Err("a fresh fused position is required to face the destination");
                };
                match heading_to(lat, lon, *latitude_deg, *longitude_deg) {
                    Some(bearing) => f64::from(bearing),
                    // A depth-only move keeps the measured heading, including
                    // when an earlier yaw command was still turning the nose.
                    None => current()?,
                }
            }
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "a validated heading in degrees"
        )]
        let degrees = degrees as f32;
        Ok(Some((
            MAV_CMD_CONDITION_YAW,
            crate::commands::Wire::Long([degrees, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]),
        )))
    }

    /// Remembers the terrain's height under the vehicle from a
    /// `TERRAIN_REPORT`, or forgets it when the autopilot has no data for
    /// where it is.
    fn note_terrain(&mut self, message: &Message, now_us: u64) {
        if let &Message::TerrainReport {
            spacing,
            terrain_height,
            ..
        } = message
        {
            self.terrain_heard = true;
            self.terrain = (spacing > 0 && terrain_height.is_finite())
                .then(|| (f64::from(terrain_height), now_us));
        }
    }

    /// Gives each fused position produced since the last tick its altitude
    /// above the ground, from its altitude above mean sea level and the
    /// terrain under it, as ArduPilot's own height above terrain is worked
    /// out, while the terrain report is fresh. The same altitude is the
    /// item `altitude.above_terrain_m`, so it can be charted and read by
    /// key. Once the vehicle has sent terrain, a position without a fresh
    /// terrain height gives the item no value rather than an old one.
    fn add_above_ground(&mut self, now_us: u64) {
        if !self.terrain_heard {
            return;
        }
        let terrain_m = self
            .terrain
            .filter(|&(_, at_us)| now_us.saturating_sub(at_us) <= TERRAIN_FRESH_US)
            .map(|(metres, _)| metres);
        let Produced { positions, items } = &mut self.pending;
        for position in positions.iter_mut().filter(|p| p.source == "fused") {
            let done = items.iter().any(|i| {
                i.key == ABOVE_TERRAIN
                    && i.component_id == position.component_id
                    && i.time_us == position.time_us
            });
            if done
                || position
                    .altitudes
                    .iter()
                    .any(|a| a.frame == AltitudeFrame::AboveGround)
            {
                continue;
            }
            let Some(amsl) = position
                .altitudes
                .iter()
                .find(|a| a.frame == AltitudeFrame::Amsl)
                .map(|a| a.meters)
            else {
                continue;
            };
            let meters = terrain_m.map(|terrain| amsl - terrain);
            if let Some(meters) = meters {
                position.altitudes.push(Altitude {
                    meters,
                    frame: AltitudeFrame::AboveGround,
                });
            }
            items.push(TelemetryItem {
                key: ABOVE_TERRAIN.into(),
                label: "Altitude above terrain".into(),
                unit: Unit::Meter,
                value: meters,
                text: None,
                source: position.source.clone(),
                component_id: position.component_id,
                time_us: position.time_us,
            });
        }
    }
}

/// One row of the rate table for one vehicle (ADR-0004): desired state,
/// reconciled only while heartbeats arrive on time.
#[derive(Clone, Copy, Debug, Default)]
struct Stream {
    last_seen_us: Option<u64>,
    /// Requests sent since it was last seen.
    attempts: u8,
    next_try_us: u64,
    /// Given up until it is received or the vehicle next appears.
    unavailable: bool,
}

/// Minimum silence before recovering a stream: brief transport delays must
/// not repeatedly reset a rate that the autopilot already accepted.
const STREAM_SILENCE_US: u64 = 5_000_000;

/// Waits between re-requests of a missing stream after the first (which
/// comes after at least five seconds and three missed intervals); then it is
/// marked unavailable.
const STREAM_BACKOFF_US: [u64; 3] = [5_000_000, 15_000_000, 60_000_000];

/// Rows the autopilot sends only while it has one: a target while it has a
/// place to go, home and the EKF origin once they are set, wind once it can estimate it (a copter
/// needs an airspeed sensor or drag fusion), distances while a rangefinder
/// or proximity sensor is fitted and reading. Their silence says nothing
/// about the rate, so they are never asked for again on it. A terrain
/// request comes only while terrain is missing (S118), the fence's status
/// only while there is a fence (S132), a gimbal's attitude only while it has
/// one.
const SENT_WHILE_SET: [u32; 11] = [87, 242, 49, 168, 231, 132, 133, 162, 285, 137, 245];

#[derive(Clone, Debug)]
struct PendingCommand {
    order: CommandOrder,
    key: (String, String, u8),
    component: u8,
    command: u16,
    wire: crate::commands::Wire,
    attempts: u8,
    sent_us: u64,
    issued_us: u64,
    /// Go to on a simulated `ArduSub` needs a separate acknowledged yaw
    /// command: its `DO_REPOSITION` handler ignores the heading parameter.
    follow_up: Option<(u16, crate::commands::Wire)>,
    first_command: u16,
    completed_attempts: u8,
}

/// A PX4 mode change the vehicle accepted, waiting for a heartbeat in that
/// mode. PX4 accepts `DO_SET_MODE` and then, when it cannot fly the mode,
/// says so in a status text and stays where it was ("Switching to Offboard
/// is currently not available").
#[derive(Clone, Debug)]
struct ModeCheck {
    receipt_id: String,
    key: (String, String, u8),
    /// The mode asked for, and the one it was in when it accepted.
    wanted: u32,
    before: u32,
    attempts: u8,
    accepted_us: u64,
    /// Whether a heartbeat came after it accepted.
    heard: bool,
}

/// How long a PX4 mode change waits for a heartbeat in its mode before
/// it is judged by the mode the vehicle is in.
const MODE_CHECK_US: u64 = 3_000_000;

/// PX4's words when it will not switch to a mode it accepted.
fn px4_refusal(text: &str) -> bool {
    text.starts_with("Switching to") && text.contains("is currently not available")
}

/// The checks of a vehicle's mode changes answered by a heartbeat in
/// `custom_mode`.
fn modes_heard(
    checks: &mut Vec<ModeCheck>,
    key: &(String, String, u8),
    custom_mode: u32,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    checks.retain_mut(|check| {
        if check.key != *key {
            return true;
        }
        check.heard = true;
        if check.wanted != custom_mode {
            return true;
        }
        effects.push(Effect::CommandDone {
            receipt_id: check.receipt_id.clone(),
            outcome: CommandOutcome::Accepted,
            attempts: check.attempts,
        });
        false
    });
    effects
}

/// The component a camera's or a gimbal's command names: a camera that is
/// its own component and not one its autopilot speaks for (S405), or a
/// gimbal's manager (S406).
fn camera_component(command: &uxduck_core::domain::command::Command) -> Option<u8> {
    match command {
        uxduck_core::domain::command::Command::Camera { component_id, .. }
        | uxduck_core::domain::command::Command::Gimbal { component_id, .. } => *component_id,
        _ => None,
    }
}

/// What a parameter write is answered with when a newer write of the same
/// parameter replaces it before the vehicle confirms it (UXD-383).
const REPLACED_WRITE: &str = "Replaced by a newer write";

/// A newer motor test replaces one still waiting for its answer (S188):
/// the older is done, not sent again.
fn replace_motor_test(
    commands: &mut Vec<PendingCommand>,
    key: &(String, String, u8),
) -> Vec<Effect> {
    let mut effects = Vec::new();
    commands.retain(|p| {
        if p.key != *key || !motor_test(p.command) {
            return true;
        }
        effects.push(Effect::CommandDone {
            receipt_id: p.order.receipt_id.clone(),
            outcome: CommandOutcome::NotSent("a newer motor test replaced it".into()),
            attempts: p.attempts,
        });
        false
    });
    effects
}

/// PX4 reads a take-off's and a Go to's height above mean sea level,
/// whatever the frame says (PX4-Autopilot#10246), so a height above home is
/// sent above the sea, from the vehicle's home. A take-off's yaw and place
/// given as 0 would be used, so they are NaN. A Go to above the terrain,
/// which PX4 cannot follow, is not sent.
fn px4_heights(
    command: u16,
    wire: &mut crate::commands::Wire,
    home_amsl_m: Option<f32>,
) -> Result<(), &'static str> {
    use crate::commands::Wire;
    const HOME_UNKNOWN: &str = "its home altitude is not known yet";
    match wire {
        Wire::Long(params) if command == MAV_CMD_NAV_TAKEOFF => {
            params[6] += home_amsl_m.ok_or(HOME_UNKNOWN)?;
            params[3] = f32::NAN;
            params[4] = f32::NAN;
            params[5] = f32::NAN;
        }
        Wire::Int { frame, z, .. }
            if command == MAV_CMD_DO_REPOSITION || command == crate::commands::MAV_CMD_DO_ORBIT =>
        {
            match *frame {
                MAV_FRAME_GLOBAL_RELATIVE_ALT_INT => {
                    *z += home_amsl_m.ok_or(HOME_UNKNOWN)?;
                    *frame = MAV_FRAME_GLOBAL_INT;
                }
                MAV_FRAME_GLOBAL_TERRAIN_ALT_INT => {
                    return Err(
                        "PX4 cannot go to a height above the terrain. Give it above home or above sea level",
                    );
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(())
}

/// Initial great-circle bearing. A destination within one metre keeps the
/// existing heading, avoiding an arbitrary rotation for a depth-only Go to.
fn heading_to(lat: f64, lon: f64, target_lat: f64, target_lon: f64) -> Option<f32> {
    let (lat, target_lat) = (lat.to_radians(), target_lat.to_radians());
    let delta_lon = (target_lon - lon).to_radians();
    let a = ((target_lat - lat) / 2.0).sin().powi(2)
        + lat.cos() * target_lat.cos() * (delta_lon / 2.0).sin().powi(2);
    if 2.0 * 6_371_000.0 * a.clamp(0.0, 1.0).sqrt().asin() < 1.0 {
        return None;
    }
    let y = delta_lon.sin() * target_lat.cos();
    let x = lat.cos() * target_lat.sin() - lat.sin() * target_lat.cos() * delta_lon.cos();
    #[allow(clippy::cast_possible_truncation, reason = "a heading in degrees")]
    Some(y.atan2(x).to_degrees().rem_euclid(360.0) as f32)
}

#[derive(Clone, Debug, Default)]
pub struct Session {
    config: Config,
    routing: routes::Routing,
    /// Shared by a copy of the session (a replay's checkpoint): they keep
    /// nothing between messages.
    producers: Vec<std::sync::Arc<dyn Producer>>,
    commands: Vec<PendingCommand>,
    /// PX4 mode changes accepted and not yet seen in a heartbeat.
    mode_checks: Vec<ModeCheck>,
    /// PX4's last refusal of a mode, by vehicle: its words and when.
    refusals: BTreeMap<(String, String, u8), (String, u64)>,
    deferred_effects: Vec<Effect>,
    /// By `(link, peer, system id)`: one autopilot per address.
    vehicles: BTreeMap<(String, String, u8), Vehicle>,
    /// Last time each peer was heard, by `(link, peer)`.
    peers: BTreeMap<(String, String), u64>,
    sequence: u8,
    /// Camera components and autopilots, asked what cameras there are and
    /// for their video streams (S39, S404).
    cameras: crate::camera::Cameras,
    /// What was last said of each camera (`Effect::Camera`), by vehicle id,
    /// component and device id.
    cameras_said: BTreeMap<(String, u8, u8), crate::camera::Observation>,
    /// What was last said of each camera's state (`Effect::CameraState`),
    /// by vehicle id, component and device id.
    camera_states_said: BTreeMap<(String, u8, u8), crate::camera_control::State>,
    /// The settings cameras keep themselves, read and written as extended
    /// parameters (S411).
    camera_params: crate::camera_params::Params,
    /// The camera definition files being read over MAVLink FTP (S411).
    camera_files: crate::camera_file::Reads,
    /// Autopilots and components, asked what gimbals they manage (S406).
    gimbals: crate::gimbal::Gimbals,
    /// What was last said of each gimbal (`Effect::Gimbal`), by vehicle
    /// id, its manager's component and its device id.
    gimbals_said: BTreeMap<(String, u8, u8), crate::gimbal::Observation>,
    /// The vehicles whose gimbals someone is looking at: where they point
    /// is asked for ten times a second.
    gimbals_watched: std::collections::BTreeSet<String>,
    /// The gimbals still to be told to stop turning (S407), by vehicle
    /// id, manager's component and device id, and how many more times.
    gimbal_stops: BTreeMap<(String, u8, u8), u8>,
    /// Long messages being put together, by vehicle, component and id:
    /// their parts so far, and when the last came.
    texts: BTreeMap<TextKey, (BTreeMap<u8, String>, u64)>,
    /// Other ground stations heard, by `(link, peer, system id)`: when
    /// last. UXDuck's own heartbeat looped back counts too, as it cannot
    /// be told from another's with the same ids.
    stations: BTreeMap<(String, String, u8), u64>,
    /// Simulator links, whose vehicles take their ids from the link.
    simulated: std::collections::BTreeSet<String>,
    /// Serial links, where another vehicle is plugged in or switched on at
    /// the radio's other end with the same link, peer and system id.
    serial: std::collections::BTreeSet<String>,
    /// The vehicle lost at each serial address, or at any whose link was
    /// turned off, until the one heard there next is known.
    lost: BTreeMap<(String, String, u8), Vehicle>,
    /// The provisional ids of vehicles whose UID is known: another heard
    /// under one, at the same address, is not said to be that vehicle.
    known: std::collections::BTreeSet<String>,
    /// What waited for a vehicle now known (`Unplaced`), to be said next.
    placed: Vec<Effect>,
    /// Simulators' links that are paused (`sim/pause`).
    paused: std::collections::BTreeSet<String>,
    /// Terrain answers waiting to go, paced per vehicle (S118).
    terrain: crate::terrain::Outbox,
    /// Each link's telemetry radio as it last said in `RADIO_STATUS`: its
    /// signal, the remote radio's, its noise, the remote radio's, its free
    /// transmit buffer, and when.
    radios: BTreeMap<String, ([u8; 5], u64)>,
    /// `TERRAIN_CHECK`s waiting for their report (S119), by vehicle: the
    /// point and when it was asked.
    terrain_checks: BTreeMap<String, Vec<(i32, i32, u64)>>,
    /// Log listings under way, by vehicle: the entries so far by id, and
    /// when it was asked or last answered.
    log_lists: BTreeMap<String, LogListing>,
    /// Frames that were not whole frames or failed their checksum.
    pub dropped: u64,
    /// The peer and the address last read, kept so that reading a frame
    /// makes no new strings for them: a link's frames come from the same
    /// few places, thousands of times a second.
    reading: ((String, String), (String, String, u8)),
}

/// How long a ground station counts as there after its last heartbeat,
/// which comes once a second.
const STATION_US: u64 = 10_000_000;

/// A link's telemetry radio as it last said in `RADIO_STATUS`
/// ([`Session::radio`]). Each is absent while the radio does not say.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Radio {
    /// Its signal, as a share of the radio's own scale.
    pub rssi_percent: Option<f64>,
    /// The signal at the radio on the other end, the same way.
    pub remote_rssi_percent: Option<f64>,
    /// The noise it hears, on the same scale as its signal.
    pub noise_percent: Option<f64>,
    /// The noise the radio on the other end hears, the same way.
    pub remote_noise_percent: Option<f64>,
    /// How much of its transmit buffer is free, in percent: near 0, it is
    /// given more than it can send.
    pub buffer_free_percent: Option<f64>,
}

/// A telemetry radio reports `RADIO_STATUS` about once a second. One silent
/// this long, the time after which a vehicle not heard is not responding,
/// says nothing of the link now.
const RADIO_SILENT_US: u64 = 3_000_000;

impl Session {
    #[must_use]
    pub fn new(config: Config) -> Self {
        Self {
            config,
            producers: core_producers().into_iter().map(Into::into).collect(),
            ..Self::default()
        }
    }

    /// A link's telemetry radio and the radio at the other end, while it
    /// reports them (`RADIO_STATUS`, S72, and its noise and buffer
    /// 2026-11-22). Signal and noise are each a share of the radio's own
    /// scale (0 to 254), where a radio that says 255 does not know. One
    /// silent for [`RADIO_SILENT_US`] says nothing now.
    #[must_use]
    pub fn radio(&self, link_id: &str, now_us: u64) -> Radio {
        let Some(&([rssi, remrssi, noise, remnoise, txbuf], _)) = self
            .radios
            .get(link_id)
            .filter(|(_, at_us)| now_us.saturating_sub(*at_us) < RADIO_SILENT_US)
        else {
            return Radio::default();
        };
        let percent = |v: u8| (v != u8::MAX).then(|| f64::from(v) * 100.0 / 254.0);
        Radio {
            rssi_percent: percent(rssi),
            remote_rssi_percent: percent(remrssi),
            noise_percent: percent(noise),
            remote_noise_percent: percent(remnoise),
            buffer_free_percent: (txbuf <= 100).then(|| f64::from(txbuf)),
        }
    }

    /// The system id to send as from now on, and to take replies for.
    pub fn set_gcs_system_id(&mut self, id: u8) {
        self.config.gcs_system_id = id;
    }

    /// Marks a link as a simulator's: its vehicles are new vehicles, not
    /// whatever another simulation of the same build was.
    pub fn simulated(&mut self, link_id: &str) {
        self.simulated.insert(link_id.to_owned());
    }

    /// The earlier ids of the vehicles whose UID is known. One heard under
    /// such an id is at an address where that vehicle was, on the same port
    /// or radio with the same system id, and may be another: nothing is said
    /// of it until its UID or its time since boot shows which it is
    /// (maintainer, 2026-12-23).
    pub fn set_known(&mut self, ids: Vec<String>) {
        self.known = ids.into_iter().collect();
    }

    /// Pauses a simulator's link or lets it run again (`sim/pause`). A
    /// paused simulator sends nothing, which is not a lost vehicle: its
    /// vehicles keep their presence and nothing is asked of them again.
    /// Nothing is sent to it either ([`Session::is_paused`]), since it would
    /// read everything at once as it resumes. Resuming counts as a
    /// heartbeat and gives its streams time to come back before they are
    /// asked for.
    pub fn pause(&mut self, link_id: &str, paused: bool, now_us: u64) {
        if paused {
            self.paused.insert(link_id.to_owned());
            return;
        }
        if !self.paused.remove(link_id) {
            return;
        }
        self.cameras.resumed(link_id, now_us);
        self.gimbals.resumed(link_id, now_us);
        for vehicle in self
            .vehicles
            .values_mut()
            .filter(|v| v.observation.link_id == link_id)
        {
            if vehicle.observation.presence != Presence::Offline {
                vehicle.observation.last_heartbeat_us = now_us;
                vehicle.online_since_us = now_us;
            }
        }
    }

    /// Whether a link is a paused simulator's: nothing is sent on it.
    #[must_use]
    pub fn is_paused(&self, link_id: &str) -> bool {
        self.paused.contains(link_id)
    }

    /// A frame from a forward, which the session does not read otherwise:
    /// a ground station's heartbeat there means one may change parameters.
    pub fn forwarded(&mut self, link_id: &str, peer: &str, frame: &[u8], now_us: u64) {
        if crate::framing::header(frame).is_none_or(|h| h.message_id != 0) {
            return;
        }
        if let Some(decoded) = decode(frame)
            && let Message::Heartbeat { mav_type, .. } = decoded.message
            && mav_type == "Gcs"
        {
            let key = (link_id.to_owned(), peer.to_owned(), decoded.system_id);
            self.stations.insert(key, now_us);
        }
    }

    /// Whether another ground station was heard lately.
    fn station_heard(&self, now_us: u64) -> bool {
        self.stations
            .values()
            .any(|at| now_us.saturating_sub(*at) <= STATION_US)
    }

    /// Adds a producer after the core ones, as a plugin's estimator would be.
    pub fn add_producer(&mut self, producer: Box<dyn Producer>) {
        self.producers.push(producer.into());
    }

    /// Peers heard from within the expiry, by link.
    #[must_use]
    pub fn peers(&self, link_id: &str) -> Vec<String> {
        self.peers
            .keys()
            .filter(|(link, _)| link == link_id)
            .map(|(_, peer)| peer.clone())
            .collect()
    }

    fn next_sequence(&mut self) -> u8 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    /// Handles one datagram (or chunk) from `peer` on `link_id`.
    pub fn ingest(&mut self, link_id: &str, peer: &str, bytes: &[u8], now_us: u64) -> Vec<Effect> {
        self.ingest_received(link_id, peer, bytes, now_us, now_us)
    }

    /// Handles queued bytes without treating their receipt time as the present.
    /// Telemetry keeps its original timestamp; presence uses processing time.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of message")]
    pub fn ingest_received(
        &mut self,
        link_id: &str,
        peer: &str,
        bytes: &[u8],
        received_us: u64,
        processed_us: u64,
    ) -> Vec<Effect> {
        let (mut heard, mut address) = std::mem::take(&mut self.reading);
        heard.0.clear();
        heard.0.push_str(link_id);
        heard.1.clear();
        heard.1.push_str(peer);
        match self.peers.get_mut(&heard) {
            Some(at) => *at = received_us,
            None => {
                self.peers.insert(heard.clone(), received_us);
            }
        }
        let split = split(bytes);
        self.dropped += u64::from(split.junk > 0);
        let mut effects = Vec::new();
        for frame in split.frames {
            let Some(decoded) = decode(frame) else {
                self.dropped += 1;
                continue;
            };
            address.0.clone_from(&heard.0);
            address.1.clone_from(&heard.1);
            address.2 = decoded.system_id;
            let at_vehicle = self.companion_address(&address, decoded.component_id);
            let key = at_vehicle.as_ref().unwrap_or(&address);
            if let Some((system, component)) = decoded.mission_target
                && ((system != 0 && system != self.config.gcs_system_id)
                    || (component != 0 && component != crate::GCS_COMPONENT_ID)
                    || self
                        .vehicles
                        .get(key)
                        .is_none_or(|vehicle| vehicle.autopilot_component != decoded.component_id))
            {
                // A shared link may carry another ground station's transfer,
                // or mission traffic from a different on-board component.
                continue;
            }
            // A camera's definition file read from the camera itself is
            // answered by the camera, not by the autopilot (S411).
            if let Message::Ftp {
                target_system,
                payload,
                ..
            } = &decoded.message
                && let Some(read) = self.camera_file_answer(
                    key,
                    decoded.component_id,
                    *target_system,
                    payload,
                    (received_us, processed_us),
                )
            {
                effects.extend(read);
                continue;
            }
            if autopilots_own(&decoded.message)
                && self
                    .vehicles
                    .get(key)
                    .is_some_and(|vehicle| vehicle.autopilot_component != decoded.component_id)
            {
                // The vehicle's state comes from its autopilot alone
                // (UXD-222). Another component's copy, such as a gimbal's
                // ATTITUDE or an onboard computer's SYS_STATUS, stays in
                // the MAVLink inspector, which reads every frame.
                continue;
            }
            if let (Some(vehicle), Some(header)) =
                (self.vehicles.get_mut(key), crate::framing::header(frame))
                && let Some(stream) = vehicle.streams.get_mut(&header.message_id)
            {
                // Receiving it proves the stream is available again. Clear
                // the old retry deadline and exhausted state as well, so a
                // later interruption starts a fresh recovery cycle.
                *stream = Stream {
                    last_seen_us: Some(received_us),
                    ..Stream::default()
                };
            }
            if let Message::RadioStatus {
                txbuf,
                rssi,
                remrssi,
                noise,
                remnoise,
                ..
            } = decoded.message
            {
                self.terrain.radio_status(link_id, txbuf, received_us);
                self.radios.insert(
                    link_id.to_owned(),
                    ([rssi, remrssi, noise, remnoise, txbuf], received_us),
                );
            }
            let protocol = matches!(
                decoded.message,
                Message::Heartbeat { .. }
                    | Message::AutopilotVersion { .. }
                    | Message::CommandAck { .. }
                    | Message::ParamValue { .. }
                    | Message::Ftp { .. }
                    | Message::ComponentMetadata { .. }
                    | Message::MissionCount { .. }
                    | Message::MissionItem(_)
                    | Message::MissionRequest { .. }
                    | Message::MissionAck { .. }
                    | Message::LogEntry { .. }
                    | Message::ParamExtValue(_)
                    | Message::ParamExtAck(_)
            );
            if !protocol && !self.accept_telemetry(key, &decoded.message, received_us) {
                continue;
            }
            match decoded.message {
                Message::CommandAck {
                    command,
                    result,
                    target_system,
                    target_component,
                } => {
                    if target_system == self.config.gcs_system_id || target_system == 0 {
                        effects.extend(self.acknowledged(
                            key,
                            (decoded.system_id, decoded.component_id),
                            command,
                            result,
                            received_us,
                        ));
                    }
                    // A camera's answers, and a command still being worked
                    // on (S405).
                    effects.extend(self.camera_acknowledged(
                        key,
                        (decoded.system_id, decoded.component_id),
                        (command, result, crate::decode::ack_progress(frame)),
                        (target_system, target_component),
                        received_us,
                    ));
                }
                Message::Heartbeat {
                    mav_type,
                    autopilot,
                    base_mode,
                    custom_mode,
                    system_status,
                } => {
                    let an_autopilot = autopilot != "Invalid";
                    let beat = Beat {
                        mav_type,
                        autopilot,
                        armed: base_mode & 0x80 != 0,
                        custom_mode,
                    };
                    effects.extend(self.any_heartbeat(
                        key,
                        decoded.component_id,
                        &beat,
                        received_us,
                        processed_us,
                    ));
                    if an_autopilot && let Some(vehicle) = self.vehicles.get_mut(key) {
                        crate::producers::vehicle_state(
                            decoded.component_id,
                            &system_status,
                            received_us,
                            &mut vehicle.pending,
                        );
                    }
                }
                Message::AutopilotVersion {
                    uid,
                    uid2,
                    flight_sw_version,
                    flight_custom_version,
                } => effects.extend(self.version(
                    key,
                    (uid, uid2),
                    (flight_sw_version, flight_custom_version),
                    processed_us,
                )),
                message @ (Message::ParamValue { .. }
                | Message::Ftp { .. }
                | Message::MissionCount { .. }
                | Message::MissionItem(_)
                | Message::MissionRequest { .. }
                | Message::MissionAck { .. }) => {
                    effects.extend(self.transfer(key, message, received_us, processed_us));
                }
                Message::LogEntry {
                    id,
                    last_log_num,
                    time_utc,
                    size,
                    ..
                } => effects.extend(self.log_entry(
                    key,
                    id,
                    last_log_num,
                    (time_utc, size),
                    received_us,
                )),
                Message::ComponentMetadata { uri } => {
                    effects.extend(self.component_metadata(
                        key,
                        decoded.component_id,
                        &uri,
                        processed_us,
                    ));
                }
                Message::VideoStream(stream) => {
                    effects.extend(self.video_stream(key, decoded.component_id, *stream));
                }
                Message::ParamExtValue(said) => {
                    self.camera_setting_said(key, decoded.component_id, *said, received_us);
                }
                Message::ParamExtAck(acked) => {
                    effects.extend(self.camera_setting_acked(
                        key,
                        decoded.component_id,
                        *acked,
                        received_us,
                    ));
                }
                Message::VideoStreamStatus(status) => {
                    self.cameras.stream_status(
                        &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                        status,
                    );
                }
                Message::CameraInformation(information) => {
                    self.cameras.information(
                        &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                        *information,
                    );
                    // A camera that has streams is asked for them now.
                    effects.extend(self.ask_cameras(received_us));
                }
                Message::GimbalManagerInformation(information) => {
                    self.gimbals.information(
                        &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                        information,
                        received_us,
                    );
                    // A manager is asked at once to say who is in control.
                    effects.extend(self.ask_gimbals(received_us));
                }
                Message::GimbalManagerStatus(status) => self.gimbals.status(
                    &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                    status,
                    received_us,
                ),
                Message::CameraSettings(said) => self.cameras.settings(
                    &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                    said,
                    received_us,
                ),
                Message::StorageInformation(said) => self.cameras.storage(
                    &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                    *said,
                    received_us,
                ),
                Message::CameraCaptureStatus(said) => self.cameras.capture_status(
                    &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                    said,
                    received_us,
                ),
                Message::CameraImageCaptured(said) => self.cameras.image(
                    &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                    *said,
                    received_us,
                ),
                Message::Event {
                    id,
                    sequence,
                    log_levels,
                    arguments,
                } => effects.extend(self.px4_event(key, id, sequence, log_levels, arguments)),
                message @ Message::StatusText { .. } => {
                    effects.extend(self.status_text(
                        key,
                        decoded.component_id,
                        message,
                        received_us,
                    ));
                }
                Message::AvailableModes {
                    number_modes,
                    mode_index,
                    custom_mode,
                    properties,
                    name,
                } => {
                    let mode = AvailableMode::new(custom_mode, &name, properties);
                    effects.extend(self.available_mode(key, number_modes, mode_index, mode));
                }
                Message::AvailableModesMonitor { seq } => {
                    effects.extend(self.modes_changed(key, seq));
                }
                // Answered by the engine from UXDuck's own terrain (S118).
                Message::TerrainRequest {
                    lat,
                    lon,
                    grid_spacing,
                    mask,
                } => {
                    if let Some(vehicle) = self.vehicles.get(key) {
                        effects.push(Effect::TerrainRequest {
                            vehicle_id: vehicle.observation.id.clone(),
                            block: crate::terrain::Block {
                                lat,
                                lon,
                                spacing: grid_spacing,
                            },
                            mask,
                        });
                    }
                }
                Message::Other { .. } => {}
                // Asked by the vehicle (S186): ArduPilot sends it to no one
                // in particular (target 0) on the link of the ground station
                // that started the calibration.
                Message::CommandLong {
                    target_system,
                    command: MAV_CMD_ACCELCAL_VEHICLE_POS,
                    param1,
                    ..
                } if target_system == self.config.gcs_system_id || target_system == 0 => {
                    if let Some(vehicle) = self.vehicles.get(key)
                        && vehicle.autopilot_component == decoded.component_id
                        && param1.is_finite()
                        && param1 >= 0.0
                    {
                        #[allow(
                            clippy::cast_possible_truncation,
                            clippy::cast_sign_loss,
                            reason = "a position number, exact in a float up to 2^24"
                        )]
                        let position = param1.round() as u32;
                        effects.push(Effect::AccelCalPosition {
                            vehicle_id: vehicle.observation.id.clone(),
                            position,
                        });
                    }
                }
                Message::MagCalProgress {
                    compass_id,
                    cal_mask,
                    cal_status,
                    attempt,
                    completion_pct,
                    completion_mask,
                    direction,
                } => {
                    if let Some(vehicle) = self.vehicles.get(key) {
                        effects.push(Effect::MagCal {
                            vehicle_id: vehicle.observation.id.clone(),
                            report: MagCal::Progress {
                                compass_id,
                                cal_mask,
                                cal_status,
                                attempt,
                                completion_pct,
                                completion_mask,
                                direction,
                            },
                        });
                    }
                }
                Message::MagCalReport {
                    compass_id,
                    cal_mask,
                    cal_status,
                    autosaved,
                    fitness,
                    offsets,
                } => {
                    if let Some(vehicle) = self.vehicles.get(key) {
                        effects.push(Effect::MagCal {
                            vehicle_id: vehicle.observation.id.clone(),
                            report: MagCal::Report {
                                compass_id,
                                cal_mask,
                                cal_status,
                                autosaved,
                                fitness,
                                offsets,
                            },
                        });
                    }
                }
                ref message @ Message::AdsbVehicle { .. } => {
                    if let (Some(vehicle), Some(report)) = (
                        self.vehicles.get(key),
                        crate::traffic::report(message, received_us),
                    ) {
                        effects.push(Effect::Traffic {
                            vehicle_id: vehicle.observation.id.clone(),
                            report,
                        });
                    }
                }
                Message::TerrainReport {
                    lat,
                    lon,
                    spacing,
                    terrain_height,
                    ..
                } if self.checked(key, lat, lon) => {
                    // The answer to a check is not the ground under it.
                    let vehicle_id = self.vehicles.get(key).map(|v| v.observation.id.clone());
                    if let Some(vehicle_id) = vehicle_id {
                        effects.push(Effect::TerrainChecked {
                            vehicle_id,
                            lat,
                            lon,
                            height: Some(
                                (spacing > 0 && terrain_height.is_finite())
                                    .then_some(terrain_height),
                            ),
                        });
                    }
                }
                message => {
                    if let Message::Attitude { time_boot_ms, .. }
                    | Message::AttitudeQuaternion { time_boot_ms, .. }
                    | Message::GlobalPositionInt { time_boot_ms, .. } = message
                    {
                        effects.extend(self.boot_time(key, time_boot_ms, received_us));
                    }
                    if let Message::MissionCurrent {
                        state,
                        total,
                        mission_id,
                        fence_id,
                        rally_id,
                        ..
                    } = message
                    {
                        let ids = [u32::from(total), mission_id, fence_id, rally_id];
                        effects.extend(self.plan_ids(
                            key,
                            decoded.component_id,
                            ids,
                            state,
                            received_us,
                        ));
                    }
                    if let Message::Attitude { yaw, .. } = message
                        && yaw.is_finite()
                        && let Some(vehicle) = self.vehicles.get_mut(key)
                    {
                        vehicle.heading =
                            Some((f64::from(yaw).to_degrees().rem_euclid(360.0), received_us));
                    }
                    // What a camera tracks and its thermal range are
                    // telemetry, made below. Here they say what to ask the
                    // camera for next (ADR-0063 Y5).
                    match message {
                        Message::CameraTrackingImage(said) => {
                            effects.extend(self.camera_tracking_said(
                                key,
                                decoded.component_id,
                                (said.status, true),
                                received_us,
                            ));
                        }
                        Message::CameraTrackingGeo(said) => {
                            effects.extend(self.camera_tracking_said(
                                key,
                                decoded.component_id,
                                (said.status, false),
                                received_us,
                            ));
                        }
                        Message::CameraThermalRange(_) => self.cameras.thermal_range_said(
                            &(key.0.clone(), key.1.clone(), key.2, decoded.component_id),
                            received_us,
                        ),
                        _ => {}
                    }
                    if let Message::GimbalAttitude { flags, q } = message {
                        // What its yaw is held from, for its gimbal (S406).
                        let from = (key.0.clone(), key.1.clone(), key.2, decoded.component_id);
                        let gimbal_device_id = crate::gimbal::attitude_device_id(frame);
                        self.gimbals.attitude(
                            &from,
                            crate::gimbal::Attitude {
                                flags,
                                q,
                                gimbal_device_id,
                            },
                        );
                        // What the device says is wrong with it.
                        self.gimbals.failures(
                            &from,
                            gimbal_device_id,
                            crate::gimbal::attitude_failure_flags(frame),
                        );
                    }
                    self.note_home(key, &message, received_us);
                    if let Some(vehicle) = self.vehicles.get_mut(key) {
                        vehicle.note_terrain(&message, received_us);
                        vehicle.tuning.take(&message, received_us);
                        let message = autopilots_battery_level(
                            message,
                            decoded.component_id == vehicle.autopilot_component,
                        );
                        let produced = vehicle.pending.items.len();
                        for producer in &self.producers {
                            producer.consume(
                                decoded.component_id,
                                &message,
                                received_us,
                                &mut vehicle.pending,
                            );
                        }
                        let rssi = vehicle.pending.items[produced..]
                            .iter()
                            .find(|item| item.key == "rc.rssi")
                            .map(|raw| rc_rssi_pct(&vehicle.observation.autopilot, raw));
                        vehicle.pending.items.extend(rssi);
                        vehicle.add_above_ground(received_us);
                    }
                }
            }
        }
        self.reading = (heard, address);
        effects.extend(self.rc_calibrations());
        let mut effects = self.reconcile(effects, processed_us);
        // After the vehicles, so that a camera's vehicle is known first.
        effects.extend(self.cameras_changed());
        effects.extend(self.camera_states());
        effects.extend(self.camera_settings_said());
        effects.extend(self.gimbals_changed());
        self.known_only(effects)
    }

    /// What is said of a vehicle that has still to say which it is waits
    /// with it. What waited for one now known goes after the rest.
    fn known_only(&mut self, effects: Vec<Effect>) -> Vec<Effect> {
        if self.placed.is_empty() && self.vehicles.values().all(|v| v.unplaced.is_none()) {
            return effects;
        }
        let mut ready = Vec::with_capacity(effects.len());
        for mut effect in effects {
            let waiting = said_of(&mut effect).and_then(|id| {
                self.vehicles
                    .values_mut()
                    .find(|v| v.observation.id == *id)
                    .and_then(|v| v.unplaced.as_mut())
            });
            match waiting {
                Some(unplaced) => unplaced.said.push(effect),
                None => ready.push(effect),
            }
        }
        ready.append(&mut self.placed);
        ready
    }

    /// Says what each camera now is, where that or its vehicle's id
    /// changed (`Effect::Camera`), and which is no longer a camera of its
    /// own (`Effect::CameraRemoved`). A camera heard at two addresses of
    /// one vehicle is one camera.
    fn cameras_changed(&mut self) -> Vec<Effect> {
        use std::collections::btree_map::Entry;

        if !self.cameras.take_changed() {
            return Vec::new();
        }
        let mut now: BTreeMap<(String, u8, u8), crate::camera::Observation> = BTreeMap::new();
        for (key, device, heard, information, streams) in self.cameras.listed() {
            let Some(vehicle) = self.vehicles.get(&(key.0.clone(), key.1.clone(), key.2)) else {
                continue;
            };
            let seen = crate::camera::Observation {
                vehicle_id: vehicle.observation.id.clone(),
                component_id: key.3,
                device_id: (device != 0).then_some(device),
                // A camera of a vehicle that is not heard is gone with it.
                present: heard && vehicle.observation.presence != Presence::Offline,
                information: information.cloned(),
                streams,
            };
            match now.entry((seen.vehicle_id.clone(), key.3, device)) {
                Entry::Vacant(entry) => {
                    entry.insert(seen);
                }
                Entry::Occupied(mut entry) => {
                    if seen.better_than(entry.get()) {
                        entry.insert(seen);
                    }
                }
            }
        }
        let mut effects = Vec::new();
        let said = std::mem::take(&mut self.cameras_said);
        for (vehicle_id, component_id, device) in said.keys() {
            // A vehicle whose id changed takes its cameras with it: they
            // are told under its new id and nothing is removed.
            if !now.contains_key(&(vehicle_id.clone(), *component_id, *device))
                && self
                    .vehicles
                    .values()
                    .any(|vehicle| vehicle.observation.id == *vehicle_id)
            {
                effects.push(Effect::CameraRemoved {
                    vehicle_id: vehicle_id.clone(),
                    component_id: *component_id,
                    device_id: (*device != 0).then_some(*device),
                });
            }
        }
        for (key, seen) in &now {
            if said.get(key) != Some(seen) {
                effects.push(Effect::Camera(Box::new(seen.clone())));
            }
        }
        self.cameras_said = now;
        effects
    }

    /// Says what each gimbal now is, where that or its vehicle's id
    /// changed (`Effect::Gimbal`), and which is at no address any more
    /// (`Effect::GimbalRemoved`). A gimbal heard at two addresses of one
    /// vehicle is one gimbal.
    fn gimbals_changed(&mut self) -> Vec<Effect> {
        use std::collections::btree_map::Entry;

        if !self.gimbals.take_changed() {
            return Vec::new();
        }
        let ours = (self.config.gcs_system_id, crate::GCS_COMPONENT_ID);
        let seat = |seat: (u8, u8)| (seat != (0, 0)).then_some(seat);
        let mut now: BTreeMap<(String, u8, u8), crate::gimbal::Observation> = BTreeMap::new();
        for (key, listed) in self.gimbals.listed() {
            let Some(vehicle) = self.vehicles.get(&(key.0.clone(), key.1.clone(), key.2)) else {
                continue;
            };
            let seen = crate::gimbal::Observation {
                vehicle_id: vehicle.observation.id.clone(),
                component_id: key.3,
                device_id: listed.device_id,
                device_component_id: listed.device_component_id,
                device_silent_since_us: listed.device_silent_since_us,
                // A gimbal of a vehicle that is not heard is gone with it.
                present: listed.heard && vehicle.observation.presence != Presence::Offline,
                cap_flags: listed.cap_flags,
                limits: listed.limits,
                primary: listed.status.and_then(|status| seat(status.primary)),
                secondary: listed.status.and_then(|status| seat(status.secondary)),
                holder: crate::gimbal::holder(
                    listed.status,
                    ours,
                    (key.2, vehicle.autopilot_component),
                ),
                yaw_locked: listed.yaw_locked,
                retracted: listed.retracted,
                neutral: listed.neutral,
                failure_flags: listed.failure_flags,
            };
            match now.entry((seen.vehicle_id.clone(), key.3, listed.device_id)) {
                Entry::Vacant(entry) => {
                    entry.insert(seen);
                }
                Entry::Occupied(mut entry) => {
                    if seen.present && !entry.get().present {
                        entry.insert(seen);
                    }
                }
            }
        }
        let mut effects = Vec::new();
        let said = std::mem::take(&mut self.gimbals_said);
        for (vehicle_id, component_id, device_id) in said.keys() {
            // A vehicle whose id changed takes its gimbals with it: they
            // are told under its new id and nothing is removed.
            if !now.contains_key(&(vehicle_id.clone(), *component_id, *device_id))
                && self
                    .vehicles
                    .values()
                    .any(|vehicle| vehicle.observation.id == *vehicle_id)
            {
                effects.push(Effect::GimbalRemoved {
                    vehicle_id: vehicle_id.clone(),
                    component_id: *component_id,
                    device_id: *device_id,
                });
            }
        }
        for (key, seen) in &now {
            if said.get(key) != Some(seen) {
                effects.push(Effect::Gimbal(Box::new(seen.clone())));
            }
        }
        self.gimbals_said = now;
        effects
    }

    /// Whether someone is looking at where a vehicle's gimbals point: a
    /// Camera tab or the 3D map's Drone camera (S406). While one is, the
    /// gimbals' managers are asked for it ten times a second, and once a
    /// second otherwise.
    pub fn watch_gimbals(&mut self, vehicle_id: &str, watched: bool) {
        // A vehicle is the same under the id it had before its UID came,
        // so it is kept under one of its names only.
        let names: Vec<String> = self
            .vehicles
            .values()
            .find(|vehicle| {
                vehicle.observation.id == vehicle_id
                    || vehicle.observation.aliases.iter().any(|a| a == vehicle_id)
            })
            .map_or_default(|vehicle| {
                std::iter::once(&vehicle.observation.id)
                    .chain(&vehicle.observation.aliases)
                    .cloned()
                    .collect()
            });
        self.gimbals_watched
            .retain(|id| id != vehicle_id && !names.contains(id));
        if watched {
            self.gimbals_watched.insert(vehicle_id.to_owned());
        }
    }

    /// Where the gimbal a manager calls `device_id` last said it points:
    /// pitch and yaw in degrees, and whether the yaw is from north.
    #[must_use]
    pub fn gimbal_pointing(
        &self,
        manager: &crate::gimbal::Key,
        device_id: u8,
    ) -> Option<(f32, f32, bool)> {
        self.gimbals.pointing(manager, device_id)
    }

    /// Turns a gimbal at rates (S407): pitch then yaw in radians a second,
    /// up and right positive, to the gimbal's manager at the vehicle's
    /// current address. Sent on every pilot tick while a controller's
    /// inputs ask for it. The gimbal goes on turning at the last rates it
    /// heard, so whoever sends them ends with [`Session::gimbal_stop`].
    pub fn gimbal_rates(
        &mut self,
        vehicle_id: &str,
        component_id: u8,
        device_id: u8,
        rates: [f32; 2],
    ) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return Vec::new();
        };
        if let Some(vehicle) = self.vehicles.get(&key) {
            let id = vehicle.observation.id.clone();
            self.gimbal_stops.remove(&(id, component_id, device_id));
        }
        vec![self.gimbal_rates_to(key, component_id, device_id, rates)]
    }

    /// Tells a gimbal to stop turning (S407): zero rates, now and twice
    /// more as time goes on, since a zero rate is one message with no
    /// answer. Nothing is sent on a paused link, and a vehicle that is not
    /// heard is told again when it is: what is still owed waits for it.
    pub fn gimbal_stop(
        &mut self,
        vehicle_id: &str,
        component_id: u8,
        device_id: u8,
    ) -> Vec<Effect> {
        let Some(id) = self
            .vehicles
            .values()
            .find(|vehicle| {
                vehicle.observation.id == vehicle_id
                    || vehicle.observation.aliases.iter().any(|a| a == vehicle_id)
            })
            .map(|vehicle| vehicle.observation.id.clone())
        else {
            return Vec::new();
        };
        let gimbal = (id, component_id, device_id);
        // With no address now, as after a long silence, or on a paused
        // link, all of it waits.
        let Some(key) = self
            .find(vehicle_id)
            .filter(|key| !self.paused.contains(&key.0))
        else {
            self.gimbal_stops.insert(gimbal, crate::gimbal::STOP_SENDS);
            return Vec::new();
        };
        self.gimbal_stops
            .insert(gimbal, crate::gimbal::STOP_SENDS - 1);
        vec![self.gimbal_rates_to(key, component_id, device_id, [0.0; 2])]
    }

    /// The stops still owed to gimbals, one more each for the vehicles
    /// heard lately on a link that is not paused.
    fn gimbal_stops_due(&mut self, now_us: u64) -> Vec<Effect> {
        let owed: Vec<(String, u8, u8)> = self.gimbal_stops.keys().cloned().collect();
        let mut effects = Vec::new();
        for gimbal in owed {
            let Some(key) = self.find(&gimbal.0) else {
                // A vehicle with no address now is told when it has one
                // again. One that is no more is told nothing.
                if !self
                    .vehicles
                    .values()
                    .any(|vehicle| vehicle.observation.id == gimbal.0)
                {
                    self.gimbal_stops.remove(&gimbal);
                }
                continue;
            };
            let heard = self.vehicles.get(&key).is_some_and(|vehicle| {
                now_us.saturating_sub(vehicle.observation.last_heartbeat_us)
                    <= crate::gimbal::STOP_HEARD_US
            });
            if !heard || self.paused.contains(&key.0) {
                continue;
            }
            effects.push(self.gimbal_rates_to(key, gimbal.1, gimbal.2, [0.0; 2]));
            match self.gimbal_stops.get_mut(&gimbal) {
                Some(left) if *left > 1 => *left -= 1,
                _ => {
                    self.gimbal_stops.remove(&gimbal);
                }
            }
        }
        effects
    }

    fn gimbal_rates_to(
        &mut self,
        key: (String, String, u8),
        component_id: u8,
        device_id: u8,
        rates: [f32; 2],
    ) -> Effect {
        let manager = (key.0.clone(), key.1.clone(), key.2, component_id);
        let yaw_locked = self.gimbals.yaw_locked(&manager, device_id) == Some(true);
        // PX4's own manager takes rates in another message (S413).
        let frame = if self.px4_manages(&key, component_id) {
            crate::gimbal::px4_rates_frame
        } else {
            crate::gimbal::rates_frame
        };
        let sequence = self.next_sequence();
        let (link_id, peer, system_id) = key;
        Effect::Send {
            link_id,
            peer,
            bytes: frame(
                (self.config.gcs_system_id, crate::GCS_COMPONENT_ID, sequence),
                (system_id, component_id),
                device_id,
                rates,
                yaw_locked,
            ),
        }
    }

    /// Asks the autopilots and components that are due what gimbals they
    /// manage, who is in control of them and where they point. Nothing is
    /// asked of a vehicle that is not heard now, nor on a paused link.
    fn ask_gimbals(&mut self, now_us: u64) -> Vec<Effect> {
        use crate::gimbal::Request;

        let (config, gcs) = (self.config, self.config.gcs_system_id);
        let (vehicles, paused, watched) = (&self.vehicles, &self.paused, &self.gimbals_watched);
        let due = self.gimbals.requests(
            now_us,
            |(link, peer, system, _)| {
                !paused.contains(link)
                    && vehicles
                        .get(&(link.clone(), peer.clone(), *system))
                        .is_some_and(|vehicle| {
                            presence_at(config, vehicle.observation.last_heartbeat_us, now_us)
                                == Presence::Online
                        })
            },
            |(link, peer, system, _)| {
                vehicles
                    .get(&(link.clone(), peer.clone(), *system))
                    .is_some_and(|vehicle| {
                        watched.contains(&vehicle.observation.id)
                            || vehicle
                                .observation
                                .aliases
                                .iter()
                                .any(|alias| watched.contains(alias))
                    })
            },
        );
        due.into_iter()
            .map(|((link_id, peer, system, component), request)| {
                let sequence = self.next_sequence();
                let bytes = match request {
                    Request::Information => crate::sim::request_message_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        crate::gimbal::GIMBAL_MANAGER_INFORMATION,
                        0.0,
                    ),
                    Request::Interval(message, interval_us) => set_message_interval_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        message,
                        interval_us,
                    ),
                };
                Effect::Send {
                    link_id,
                    peer,
                    bytes,
                }
            })
            .collect()
    }

    /// Says what each camera last said of itself, where that or its
    /// vehicle's id changed (`Effect::CameraState`), and each photo
    /// described since (`Effect::CameraImage`).
    fn camera_states(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        let address = |key: &crate::camera::Key| (key.0.clone(), key.1.clone(), key.2);
        if self.cameras.take_control_changed() {
            let mut now = BTreeMap::new();
            for (key, device, state) in self.cameras.states() {
                let Some(vehicle) = self.vehicles.get(&address(key)) else {
                    continue;
                };
                now.entry((vehicle.observation.id.clone(), key.3, device))
                    .or_insert_with(|| state.clone());
            }
            for ((vehicle_id, component_id, device), state) in &now {
                // Only a camera that is listed has a state.
                let listed = (vehicle_id.clone(), *component_id, *device);
                if self.cameras_said.contains_key(&listed)
                    && self.camera_states_said.get(&listed) != Some(state)
                {
                    effects.push(Effect::CameraState {
                        vehicle_id: vehicle_id.clone(),
                        component_id: *component_id,
                        device_id: (*device != 0).then_some(*device),
                        state: Box::new(state.clone()),
                    });
                }
            }
            now.retain(|listed, _| self.cameras_said.contains_key(listed));
            self.camera_states_said = now;
        }
        for (key, device, image) in self.cameras.take_images() {
            let Some(vehicle) = self.vehicles.get(&address(&key)) else {
                continue;
            };
            effects.push(Effect::CameraImage {
                vehicle_id: vehicle.observation.id.clone(),
                component_id: key.3,
                device_id: (device != 0).then_some(device),
                image: Box::new(image),
            });
        }
        effects
    }

    /// A `COMMAND_ACK`, for the cameras (S405). An answer of in progress
    /// to a command still waiting is told with how far it is, from the
    /// component the command was sent to alone ([`Self::answered`]), as
    /// only that holds its retries off. A camera command that a camera
    /// accepted, whoever sent it, has what it changes read back.
    fn camera_acknowledged(
        &mut self,
        key: &(String, String, u8),
        (system, component): (u8, u8),
        (command, result, progress): (u16, u8, Option<u8>),
        (target_system, target_component): (u8, u8),
        now_us: u64,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        let ours = (target_system == self.config.gcs_system_id || target_system == 0)
            && (target_component == crate::GCS_COMPONENT_ID || target_component == 0);
        if result == 5
            && ours
            && let Some(index) = self.answered(key, (system, component), command, now_us)
        {
            effects.push(Effect::CommandProgress {
                receipt_id: self.commands[index].order.receipt_id.clone(),
                progress,
            });
        }
        self.cameras.acknowledged(
            &(key.0.clone(), key.1.clone(), key.2, component),
            command,
            result,
            now_us,
        );
        effects.extend(self.ask_cameras(now_us));
        effects
    }

    /// Says what each vehicle's RC calibration now is, where that or its
    /// id changed (`Effect::RcCalibration`).
    fn rc_calibrations(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        for (address, vehicle) in &mut self.vehicles {
            if self
                .routing
                .command
                .get(&vehicle.observation.id)
                .is_some_and(|selected| selected != address)
            {
                continue;
            }
            let changed = vehicle.rc_input.take_changed();
            let id = &vehicle.observation.id;
            if !changed
                && vehicle
                    .rc_said
                    .as_ref()
                    .is_some_and(|(said, ..)| said == id)
            {
                continue;
            }
            let read = vehicle.rc_input.ready();
            let problem = read
                .then(|| vehicle.rc_input.rover_throttle_problem())
                .flatten();
            let now = (id.clone(), read, problem);
            if vehicle.rc_said.as_ref() == Some(&now) {
                continue;
            }
            vehicle.rc_said = Some(now.clone());
            let (vehicle_id, read, problem) = now;
            effects.push(Effect::RcCalibration {
                vehicle_id,
                read,
                problem,
            });
        }
        effects
    }

    /// The autopilot at `key` has the UID of one heard earlier at another
    /// system id on the same link and peer: its system id changed (a
    /// parameter write, such as a snapshot's), so the old address is let
    /// go. Left, it would go stale and then offline under the same vehicle
    /// id while the vehicle flies on at its new address (ADR-0004: the
    /// address updates and the VID is kept by UID).
    fn moved(&mut self, key: &(String, String, u8)) {
        let Some(uid) = self
            .vehicles
            .get(key)
            .and_then(|v| v.observation.uid.clone())
        else {
            return;
        };
        let old: Vec<(String, String, u8)> = self
            .vehicles
            .iter()
            .filter(|(other, v)| {
                *other != key
                    && other.0 == key.0
                    && other.1 == key.1
                    && v.observation.uid.as_deref() == Some(uid.as_str())
            })
            .map(|(other, _)| other.clone())
            .collect();
        for address in old {
            self.let_go(&address, key);
        }
    }

    /// The autopilot heard at `key` is the one at `address`, which is let
    /// go: its other ids and its commands go with it.
    fn let_go(&mut self, address: &(String, String, u8), key: &(String, String, u8)) {
        let interrupted = self.interrupt_route(address);
        self.deferred_effects.extend(interrupted);
        let Some(gone) = self.vehicles.remove(address) else {
            return;
        };
        self.cameras
            .forget(|heard| (&heard.0, &heard.1, heard.2) == (&address.0, &address.1, address.2));
        if let Some(vehicle) = self.vehicles.get_mut(key) {
            for alias in gone.observation.aliases {
                if alias != vehicle.observation.id && !vehicle.observation.aliases.contains(&alias)
                {
                    vehicle.observation.aliases.push(alias);
                }
            }
        }
        // Pending operations stay bound to their original address. A new
        // route never grants another retry budget.
    }

    /// Takes the vehicle at `key` off its address, where another may be now:
    /// what was in progress with it ends, and it is offline there, with its
    /// cameras and gimbals, as it was when it was last surely itself.
    fn part(&mut self, key: &(String, String, u8), now_us: u64) -> Option<Vehicle> {
        let mut said = self.interrupt_route(key);
        let vehicle = self.vehicles.get_mut(key)?;
        if let Some(before) = vehicle.doubted.take() {
            vehicle.observation = *before;
        }
        let id = vehicle.observation.id.clone();
        let last_heard_us = std::mem::take(&mut vehicle.observation.last_heartbeat_us);
        vehicle.observation.presence = Presence::Offline;
        self.cameras.touch();
        self.gimbals.touch();
        said.extend(self.reconcile(Vec::new(), now_us));
        for effect in &mut said {
            if let Effect::Vehicle(seen) = effect
                && seen.id == id
            {
                seen.last_heartbeat_us = seen.last_heartbeat_us.max(last_heard_us);
            }
        }
        said.extend(self.cameras_changed());
        said.extend(self.gimbals_changed());
        self.routing.parted.extend(said);
        self.leave(key)
    }

    /// Forgets the vehicle at `key`, with its cameras and gimbals and the
    /// modes it was asked for.
    fn leave(&mut self, key: &(String, String, u8)) -> Option<Vehicle> {
        let here = |heard: &(String, String, u8, u8)| {
            (&heard.0, &heard.1, heard.2) == (&key.0, &key.1, key.2)
        };
        self.cameras.forget(here);
        self.forget_camera_settings(here);
        self.gimbals.forget(here);
        let checks = std::mem::take(&mut self.mode_checks);
        for check in checks {
            if check.key == *key {
                self.routing.parted.push(Effect::CommandDone {
                    receipt_id: check.receipt_id,
                    outcome: CommandOutcome::Timeout,
                    attempts: check.attempts,
                });
            } else {
                self.mode_checks.push(check);
            }
        }
        self.refusals.remove(key);
        self.vehicles.remove(key)
    }

    /// Another vehicle may be at `key` now, as the one there was lost or
    /// its time since boot is not its own. It is asked for its UID again. On
    /// a serial link, where another is plugged in or switched on at the
    /// radio's other end, it is no longer said to be the one known there,
    /// until what is heard shows that it is (maintainer, 2026-12-23).
    fn question(&mut self, key: &(String, String, u8), now_us: u64) {
        if self.serial.contains(&key.0) && self.shared(key) {
            if self.vehicles.get(key).is_some_and(|v| v.unplaced.is_none())
                && let Some(vehicle) = self.part(key, now_us)
            {
                self.lost.insert(key.clone(), vehicle);
            }
        } else if let Some(vehicle) = self.vehicles.get_mut(key) {
            vehicle.doubt();
        }
    }

    /// What is heard at `key` has the boot of the vehicle lost there, so it
    /// is that vehicle again, as it was: one in flight is back at once, even
    /// where a radio hardly carries what UXDuck asks. It is asked for its
    /// UID all the same.
    fn heard_again(&mut self, key: &(String, String, u8), now_us: u64) -> Vec<Effect> {
        let (Some(mut vehicle), Some(met)) = (self.lost.remove(key), self.vehicles.remove(key))
        else {
            return Vec::new();
        };
        let id = met.observation.id.clone();
        if met.unplaced.is_none()
            && id != vehicle.observation.id
            && !vehicle.observation.aliases.contains(&id)
        {
            vehicle.observation.aliases.push(id);
        }
        vehicle.unplaced = met.unplaced;
        vehicle.doubt();
        vehicle.version_requests = met.version_requests;
        vehicle.last_request_us = met.last_request_us;
        vehicle.online_since_us = now_us;
        vehicle.autopilot_component = met.autopilot_component;
        vehicle.custom_mode = met.custom_mode;
        let (seen, heard) = (&mut vehicle.observation, met.observation);
        seen.presence = heard.presence;
        seen.last_heartbeat_us = heard.last_heartbeat_us;
        seen.vehicle_type = heard.vehicle_type;
        seen.autopilot = heard.autopilot;
        seen.armed = heard.armed;
        seen.mode = heard.mode;
        self.vehicles.insert(key.clone(), vehicle);
        self.place(key)
    }

    /// Whether the address `key` is one where a vehicle with a UID is
    /// known, so that what is heard there may be that one or another.
    fn shared(&self, key: &(String, String, u8)) -> bool {
        !self.routing.replay
            && !self.simulated.contains(&key.0)
            && self.known.contains(&provisional_vid(&key.0, &key.1, key.2))
    }

    /// Which vehicle is at `key` is known now, so it is told, and its
    /// cameras again under the id it may have just taken, and then what was
    /// said of it meanwhile.
    fn place(&mut self, key: &(String, String, u8)) -> Vec<Effect> {
        self.cameras.touch();
        self.gimbals.touch();
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        for mut effect in vehicle.unplaced.take().map_or_default(|u| u.said) {
            if let Some(id) = said_of(&mut effect) {
                id.clone_from(&vehicle.observation.id);
            }
            self.placed.push(effect);
        }
        vec![Effect::Vehicle(Box::new(vehicle.observation.clone()))]
    }

    /// The vehicle at `key` has not said that it is the one known there, so
    /// it is one of its own, under an id no vehicle with a UID has gone by:
    /// the same id each time, so its record is kept.
    fn set_apart(&mut self, key: &(String, String, u8)) -> Vec<Effect> {
        if let Some(vehicle) = self.vehicles.get_mut(key) {
            vehicle.observation.id = apart(&self.known, &vehicle.observation.id);
        }
        self.place(key)
    }

    /// An autopilot heard again at another address on the same link under
    /// the same vehicle id, such as a simulator restarted behind a new UDP
    /// port, leaves its old address silent. That address is let go once it
    /// would turn stale, rather than report the vehicle stale and then
    /// offline while it is heard at the new one.
    fn let_go_of_silent_addresses(&mut self, now_us: u64) {
        let config = self.config;
        let online = |vehicle: &Vehicle| {
            presence_at(config, vehicle.observation.last_heartbeat_us, now_us) == Presence::Online
        };
        let silent: Vec<_> = self
            .vehicles
            .iter()
            .filter(|(_, v)| !self.paused.contains(&v.observation.link_id) && !online(v))
            .filter_map(|(address, v)| {
                self.vehicles
                    .iter()
                    .find(|(key, other)| {
                        *key != address
                            && key.0 == address.0
                            && other.observation.id == v.observation.id
                            && online(other)
                    })
                    .map(|(key, _)| (address.clone(), key.clone()))
            })
            .collect();
        for (address, key) in silent {
            self.let_go(&address, &key);
        }
    }

    /// Where an onboard computer that sends from its own address belongs
    /// (S295, ADR-0049 O6): `uxduck companion` sends straight to the ground
    /// station, not through the vehicle's address, so it is the one vehicle
    /// on the same link with its system id. Anything else keeps its address.
    fn companion_address(
        &self,
        key: &(String, String, u8),
        component_id: u8,
    ) -> Option<(String, String, u8)> {
        if self.vehicles.contains_key(key) || !crate::computer::COMPUTER_IDS.contains(&component_id)
        {
            return None;
        }
        let mut same = self
            .vehicles
            .keys()
            .filter(|(link, _, system)| *link == key.0 && *system == key.2);
        match (same.next(), same.next()) {
            (Some(vehicle), None) => Some(vehicle.clone()),
            _ => None,
        }
    }

    /// A component that is not an autopilot, such as a camera or a
    /// companion computer, joins the vehicle at its address.
    fn companion(&mut self, key: &(String, String, u8), component_id: u8) -> Option<Effect> {
        let vehicle = self.vehicles.get_mut(key)?;
        if vehicle.observation.component_ids.contains(&component_id) {
            return None;
        }
        vehicle.observation.component_ids.push(component_id);
        vehicle.observation.component_ids.sort_unstable();
        Some(Effect::Vehicle(Box::new(vehicle.observation.clone())))
    }

    /// A heartbeat: a vehicle's flight controller's, or something else's
    /// (UXD-222). Ground stations, including ourselves looped back, and the
    /// vehicle's other components are not vehicles. Only the vehicle's
    /// autopilot component says what the vehicle is: another flight
    /// controller's heartbeat at its address joins it as a component,
    /// except MAVLink's autopilot component (1), which takes over from one
    /// heard before it, such as an onboard computer that wrongly reports an
    /// autopilot. A vehicle never heard at component 1 keeps the one it was
    /// found at.
    fn any_heartbeat(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        beat: &Beat,
        now_us: u64,
        processed_us: u64,
    ) -> Vec<Effect> {
        // An ADS-B receiver's own heartbeat, on board or another system's,
        // is never a vehicle or one of its components (Ben, 2026-11-14).
        if beat.mav_type == "Adsb" {
            return Vec::new();
        }
        if !crate::autopilot::flight_controller(&beat.mav_type, &beat.autopilot, component_id) {
            return self.not_a_vehicle(key, component_id, &beat.mav_type, now_us);
        }
        let mut effects = Vec::new();
        let took_over = match self.vehicles.get(key).map(|v| v.autopilot_component) {
            None => false,
            Some(autopilot) if autopilot == component_id => false,
            Some(_) if component_id != crate::autopilot::AUTOPILOT_COMPONENT_ID => {
                return self.companion(key, component_id).into_iter().collect();
            }
            Some(_) => {
                effects.extend(self.take_over(key, component_id, now_us));
                true
            }
        };
        effects.extend(self.heartbeat(key, component_id, beat, now_us, processed_us));
        if took_over {
            // Asked as a new vehicle is, for what its own autopilot streams.
            let gcs = self.config.gcs_system_id;
            let sequence = self.next_sequence();
            if let Some(vehicle) = self.vehicles.get_mut(key) {
                vehicle.streams = stream_rates(
                    &vehicle.observation.autopilot,
                    &vehicle.observation.vehicle_type,
                )
                .map(|(id, _)| (id, Stream::default()))
                .collect();
                effects.extend(first_asks(vehicle, gcs, sequence));
            }
        }
        effects
    }

    /// MAVLink's autopilot component (1) takes the vehicle over from the
    /// component it was found at (UXD-222). Nothing that component was
    /// asked or said is the autopilot's: transfers and parameter writes in
    /// progress end, and its boot, events, modes and calibration are
    /// learned again from component 1, as after a restart.
    fn take_over(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        now_us: u64,
    ) -> Vec<Effect> {
        const CHANGED: &str = "the vehicle's autopilot changed";
        let changed = || Failure::Rejected(CHANGED.into());
        let mut effects = Vec::new();
        if self
            .vehicles
            .get(key)
            .is_some_and(|v| v.mission_download.is_some())
        {
            effects.extend(self.download_step(key, Some(Step::Failed(changed()))));
        }
        if self
            .vehicles
            .get(key)
            .is_some_and(|v| v.mission_upload.is_some())
        {
            effects.extend(self.upload_step(key, Some(Step::Failed(changed()))));
        }
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return effects;
        };
        let vehicle_id = vehicle.observation.id.clone();
        let mut parameters_ended = vehicle.params.take().is_some();
        if parameters_ended {
            effects.push(Effect::Parameters {
                vehicle_id: vehicle_id.clone(),
                result: Err(changed()),
                defaults: BTreeMap::new(),
            });
        }
        for write in std::mem::take(&mut vehicle.writes) {
            effects.push(Effect::ParamWritten {
                order_id: write.protocol.order_id.clone(),
                result: Err(changed()),
                attempts: write.protocol.attempts(),
            });
        }
        let mut unwritten: Vec<String> = std::mem::take(&mut vehicle.batch)
            .into_iter()
            .map(|(order_id, _)| order_id)
            .collect();
        for event in vehicle.ftp.interrupted(CHANGED, true) {
            match event {
                files::Event::Parameters(_) if parameters_ended => {}
                files::Event::Parameters(_) => {
                    parameters_ended = true;
                    effects.push(Effect::Parameters {
                        vehicle_id: vehicle_id.clone(),
                        result: Err(changed()),
                        defaults: BTreeMap::new(),
                    });
                }
                files::Event::ParamsWritten { writes, .. } => {
                    unwritten.extend(writes.into_iter().map(|(order_id, _)| order_id));
                }
                event if crate::px4_metadata::ours(&event) => {}
                event => effects.push(Effect::File {
                    vehicle_id: vehicle_id.clone(),
                    event,
                }),
            }
        }
        effects.extend(unwritten.into_iter().map(|order_id| Effect::ParamWritten {
            order_id,
            result: Err(changed()),
            attempts: 0,
        }));
        vehicle.autopilot_component = component_id;
        if vehicle.observation.uid.is_none() {
            vehicle.version_requests = 0;
        }
        vehicle.params_by_file = false;
        vehicle.boot_instant_us = None;
        vehicle.last_time_boot_ms = 0;
        vehicle.online_since_us = now_us;
        vehicle.position = None;
        vehicle.heading = None;
        vehicle.terrain = None;
        vehicle.home_amsl_m = None;
        vehicle.rc_input = crate::rc_input::RcInput::default();
        vehicle.rc_overridden = [false; 18];
        vehicle.manual_sent = None;
        vehicle.plan_ids = None;
        vehicle.after_upload = AfterUpload::Watching;
        vehicle.px4_events = crate::px4_events::Events::default();
        vehicle.px4_metadata = crate::px4_metadata::Metadata::default();
        vehicle.arming = None;
        vehicle.arming_said = None;
        vehicle.modes.clear();
        vehicle.modes_heard.clear();
        vehicle.modes_seq = None;
        vehicle.tuning = crate::tuning::Feed::default();
        vehicle.boot_announced = false;
        effects.push(Effect::AutopilotChanged { vehicle_id });
        effects
    }

    /// An `AUTOPILOT_VERSION`: the vehicle's UID and firmware.
    fn version(
        &mut self,
        key: &(String, String, u8),
        uids: (u64, [u8; 18]),
        versions: (u32, [u8; 8]),
        now_us: u64,
    ) -> Vec<Effect> {
        let simulation = self.simulated.contains(&key.0).then_some(key.0.as_str());
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        if simulation.is_none() && another(vehicle.observation.uid.as_deref(), uids) {
            // Another vehicle than the one known here (ADR-0004: identity
            // is the UID first). It is met as itself at its next heartbeat.
            self.part(key, now_us);
            self.lost.remove(key);
            return Vec::new();
        }
        vehicle.doubted = None;
        self.lost.remove(key);
        let earlier = vehicle.observation.id.clone();
        if !identify(vehicle, uids, versions, simulation) {
            return Vec::new();
        }
        if vehicle.unplaced.is_some() {
            if vehicle.observation.uid.is_none() {
                // It has none, which the one known here has.
                return self.set_apart(key);
            }
            // Nothing was said of it under its provisional id, which is
            // another's.
            vehicle.observation.aliases.clear();
        }
        if vehicle.observation.id != earlier {
            // Its boot is announced for its lasting id, even where it was
            // already announced for one that took long to say its UID.
            vehicle.boot_announced = false;
        }
        self.moved(key);
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        // PX4's arming report again, for the id it may have just taken.
        vehicle.arming_said = None;
        let arming = arming_said(vehicle);
        let mut effects = self.place(key);
        effects.extend(arming);
        effects
    }

    /// A heartbeat from something that is not a vehicle: ourselves looped
    /// back, another ground station, or a companion such as a camera.
    fn not_a_vehicle(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        mav_type: &str,
        now_us: u64,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if mav_type == "Gcs" {
            self.stations.insert(key.clone(), now_us);
        } else {
            effects.extend(self.companion(key, component_id));
            // Any component may manage a gimbal (S406).
            let kind = if mav_type == "Gimbal" {
                crate::gimbal::Kind::Gimbal
            } else {
                crate::gimbal::Kind::Other
            };
            self.gimbals.heartbeat(
                &(key.0.clone(), key.1.clone(), key.2, component_id),
                kind,
                now_us,
            );
            effects.extend(self.ask_gimbals(now_us));
        }
        if mav_type == "Camera" {
            let camera = (key.0.clone(), key.1.clone(), key.2, component_id);
            self.cameras.heartbeat(&camera, false, now_us);
            self.cameras.heard(camera);
            effects.extend(self.ask_cameras(now_us));
        }
        effects
    }

    /// One of PX4's events: a whole health and arming report says what it
    /// means for the mode the vehicle is in, and one with events lost on
    /// the way asks for them again.
    fn px4_event(
        &mut self,
        key: &(String, String, u8),
        id: u32,
        sequence: u16,
        log_levels: u8,
        arguments: [u8; 40],
    ) -> Vec<Effect> {
        let gcs = self.config.gcs_system_id;
        let frame_sequence = self.next_sequence();
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        if vehicle.observation.autopilot != "Px4" {
            return Vec::new();
        }
        match vehicle
            .px4_events
            .event(sequence, id, log_levels, arguments)
        {
            crate::px4_events::Heard::Nothing => Vec::new(),
            crate::px4_events::Heard::Report(report) => {
                vehicle.arming = Some(report);
                arming_said(vehicle).into_iter().collect()
            }
            crate::px4_events::Heard::Missing { first, last } => {
                let request = mavio::dialects::ardupilotmega::messages::RequestEvent {
                    target_system: vehicle.observation.system_id,
                    target_component: vehicle.autopilot_component,
                    first_sequence: first,
                    last_sequence: last,
                };
                vec![Effect::Send {
                    link_id: vehicle.observation.link_id.clone(),
                    peer: vehicle.observation.peer.clone(),
                    bytes: crate::sim::frame(
                        gcs,
                        crate::GCS_COMPONENT_ID,
                        frame_sequence,
                        &request,
                    ),
                }]
            }
        }
    }

    /// A camera's answer: one of its streams, for its vehicle.
    /// A message, or a part of a long one: whole messages come out; parts
    /// wait for the last (one shorter than its 50 bytes), or two seconds.
    fn status_text(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        message: Message,
        now_us: u64,
    ) -> Vec<Effect> {
        self.assemble_text(key, component_id, message, now_us)
            .map_or_else(Vec::new, |said| {
                let mut effects = Vec::new();
                if let Effect::StatusText { text, .. } = &said
                    && px4_refusal(text)
                    && self.is_px4(key)
                {
                    self.refusals.insert(key.clone(), (text.clone(), now_us));
                    self.mode_checks.retain(|check| {
                        if check.key != *key {
                            return true;
                        }
                        effects.push(Effect::CommandDone {
                            receipt_id: check.receipt_id.clone(),
                            outcome: CommandOutcome::Rejected(text.clone()),
                            attempts: check.attempts,
                        });
                        false
                    });
                }
                effects.insert(0, said);
                effects
            })
    }

    /// A status text, put together from its parts.
    fn assemble_text(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        message: Message,
        now_us: u64,
    ) -> Option<Effect> {
        const PARTS_US: u64 = 2_000_000;
        let Message::StatusText {
            severity,
            text,
            id,
            chunk_seq,
            full,
        } = message
        else {
            return None;
        };
        let vehicle_id = self.vehicles.get(key)?.observation.id.clone();
        self.texts
            .retain(|_, (_, at)| now_us.saturating_sub(*at) < PARTS_US);
        let text = if id == 0 {
            text
        } else {
            let part = (key.0.clone(), key.1.clone(), key.2, component_id, id);
            let (parts, at) = self.texts.entry(part.clone()).or_default();
            parts.insert(chunk_seq, text);
            *at = now_us;
            if full && parts.len() < 8 {
                return None;
            }
            let (parts, _) = self.texts.remove(&part)?;
            parts.into_values().collect()
        };
        let text = text.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        Some(Effect::StatusText {
            vehicle_id,
            component_id,
            severity: severity.min(7),
            text,
        })
    }

    fn video_stream(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        stream: crate::camera::Stream,
    ) -> Option<Effect> {
        let vehicle = self.vehicles.get(key)?;
        let (stream_id, kind, uri) = (stream.stream_id, stream.kind, stream.uri.clone());
        // An answer that names no stream, as ArduPilot gives for a camera
        // with none, ends the asking and is nobody's stream.
        self.cameras
            .stream(&(key.0.clone(), key.1.clone(), key.2, component_id), stream)
            .then(|| Effect::VideoStream {
                vehicle_id: vehicle.observation.id.clone(),
                component_id,
                stream_id,
                kind,
                uri,
            })
    }

    /// Asks the cameras and autopilots that are due what cameras there are,
    /// and for their video streams. Nothing is asked of a vehicle that is
    /// not heard now, as its version is not, nor on a paused link.
    fn ask_cameras(&mut self, now_us: u64) -> Vec<Effect> {
        use crate::camera::Request;

        let (config, gcs) = (self.config, self.config.gcs_system_id);
        let (vehicles, paused) = (&self.vehicles, &self.paused);
        let due = self.cameras.requests(now_us, |(link, peer, system, _)| {
            !paused.contains(link)
                && vehicles
                    .get(&(link.clone(), peer.clone(), *system))
                    .is_some_and(|vehicle| {
                        presence_at(config, vehicle.observation.last_heartbeat_us, now_us)
                            == Presence::Online
                    })
        });
        let mut effects: Vec<Effect> = due
            .into_iter()
            .map(|((link_id, peer, system, component), request)| {
                let sequence = self.next_sequence();
                let bytes = match request {
                    Request::Message(message) => crate::sim::request_message_frame(
                        gcs, system, component, sequence, message, 0.0,
                    ),
                    Request::Superseded(command) => crate::sim::command_long_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        command,
                        [request.first_parameter(), 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                        0,
                    ),
                };
                Effect::Send {
                    link_id,
                    peer,
                    bytes,
                }
            })
            .collect();
        effects.extend(self.read_cameras(now_us));
        effects.extend(self.watch_cameras(now_us));
        effects
    }

    /// A camera's tracking status (ADR-0063 Y5): one that starts or stops
    /// tracking has its status asked for, or no more, at once.
    fn camera_tracking_said(
        &mut self,
        key: &(String, String, u8),
        component: u8,
        (status, image): (u8, bool),
        now_us: u64,
    ) -> Vec<Effect> {
        let heard = (key.0.clone(), key.1.clone(), key.2, component);
        if self.cameras.tracking_said(&heard, status, image, now_us) {
            self.watch_cameras(now_us)
        } else {
            Vec::new()
        }
    }

    /// Asks the cameras for what they track and for their thermal range
    /// (ADR-0063 Y5), under the conditions of `ask_cameras`.
    fn watch_cameras(&mut self, now_us: u64) -> Vec<Effect> {
        use crate::camera_tracking::Ask;

        let (config, gcs) = (self.config, self.config.gcs_system_id);
        let (vehicles, paused) = (&self.vehicles, &self.paused);
        let due = self
            .cameras
            .watch_requests(now_us, |(link, peer, system, _)| {
                !paused.contains(link)
                    && vehicles
                        .get(&(link.clone(), peer.clone(), *system))
                        .is_some_and(|vehicle| {
                            presence_at(config, vehicle.observation.last_heartbeat_us, now_us)
                                == Presence::Online
                        })
            });
        due.into_iter()
            .map(|((link_id, peer, system, component), ask)| {
                let sequence = self.next_sequence();
                let bytes = match ask {
                    Ask::Message(id) => {
                        crate::sim::request_message_frame(gcs, system, component, sequence, id, 0.0)
                    }
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "ids and intervals fit f32 exactly enough"
                    )]
                    Ask::Every {
                        message,
                        interval_us,
                    } => crate::sim::command_long_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        crate::camera_control::SET_MESSAGE_INTERVAL,
                        [
                            message as f32,
                            // Below zero stops it.
                            interval_us.map_or(-1.0, |us| us as f32),
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                            0.0,
                        ],
                        0,
                    ),
                };
                Effect::Send {
                    link_id,
                    peer,
                    bytes,
                }
            })
            .collect()
    }

    /// Asks the cameras that can be worked for what they say of
    /// themselves (S405), under the conditions of `ask_cameras`.
    fn read_cameras(&mut self, now_us: u64) -> Vec<Effect> {
        use crate::camera_control::Send;

        let (config, gcs) = (self.config, self.config.gcs_system_id);
        let (vehicles, paused) = (&self.vehicles, &self.paused);
        let due = self.cameras.control_requests(
            now_us,
            config.stale_after_us,
            |(link, peer, system, _)| {
                !paused.contains(link)
                    && vehicles
                        .get(&(link.clone(), peer.clone(), *system))
                        .is_some_and(|vehicle| {
                            presence_at(config, vehicle.observation.last_heartbeat_us, now_us)
                                == Presence::Online
                        })
            },
        );
        due.into_iter()
            .map(|((link_id, peer, system, component), send)| {
                let sequence = self.next_sequence();
                let bytes = match send {
                    Send::Message { id, param2 } => crate::sim::request_message_frame(
                        gcs, system, component, sequence, id, param2,
                    ),
                    Send::Superseded { command, params } => crate::sim::command_long_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        command,
                        [params[0], params[1], 0.0, 0.0, 0.0, 0.0, 0.0],
                        0,
                    ),
                    Send::Interval {
                        message,
                        interval_us,
                    } => set_message_interval_frame(
                        gcs,
                        system,
                        component,
                        sequence,
                        message,
                        interval_us,
                    ),
                };
                Effect::Send {
                    link_id,
                    peer,
                    bytes,
                }
            })
            .collect()
    }

    /// A parameter or mission protocol message from a vehicle.
    fn transfer(
        &mut self,
        key: &(String, String, u8),
        message: Message,
        received_us: u64,
        processed_us: u64,
    ) -> Vec<Effect> {
        match message {
            Message::ParamValue {
                name,
                value,
                param_type,
                count,
                index,
            } => {
                // PX4 sends an integer's bits, not its number.
                let value = if self.is_px4(key) {
                    crate::transfers::from_bytewise(value, param_type)
                } else {
                    value
                };
                let param = Param {
                    name,
                    value,
                    kind: param_type,
                };
                self.param_value(key, param, count, index, received_us)
            }
            // An answer to our FTP (S74, S121).
            Message::Ftp {
                target_system,
                payload,
                ..
            } if target_system == self.config.gcs_system_id => {
                let answer = crate::transfers::ftp::read(&payload);
                let Some(output) = self
                    .vehicles
                    .get_mut(key)
                    .map(|v| v.ftp.answer(&answer, received_us, processed_us))
                else {
                    return Vec::new();
                };
                self.ftp_output(key, output, processed_us)
            }
            Message::MissionCount {
                count,
                mission_type,
            } => {
                let step = self
                    .downloading(key)
                    .filter(|p| p.accepts(received_us) && p.protocol.kind == mission_type)
                    .map(|p| p.protocol.count(count, processed_us));
                self.download_step(key, step)
            }
            Message::MissionItem(item) => {
                let kind = item.mission_type;
                let step = self
                    .downloading(key)
                    .filter(|p| p.accepts(received_us) && p.protocol.kind == kind)
                    .map(|p| p.protocol.item(item, processed_us));
                self.download_step(key, step)
            }
            Message::MissionRequest { seq, mission_type } => {
                let step = self
                    .uploading(key)
                    .filter(|p| p.accepts(received_us) && p.protocol.kind == mission_type)
                    .map(|p| p.protocol.request(seq, processed_us));
                self.upload_step(key, step)
            }
            Message::MissionAck {
                result,
                mission_type,
            } => {
                // ArduPilot NACKs a duplicate item with INVALID_SEQUENCE
                // while continuing to request the next one. Aborting here
                // leaves a partial mission on the vehicle. Keep the existing
                // retry deadline: no next request still fails by timeout.
                if result == 13
                    && self.vehicles.get(key).is_some_and(|vehicle| {
                        vehicle.mission_upload.is_some()
                            && vehicle
                                .observation
                                .autopilot
                                .eq_ignore_ascii_case("ardupilotmega")
                    })
                {
                    return Vec::new();
                }
                let step = self
                    .uploading(key)
                    .filter(|p| p.accepts(received_us) && p.protocol.kind == mission_type)
                    .map(|p| p.protocol.ack(result));
                if step.is_some() {
                    self.upload_step(key, step)
                } else {
                    let step = self
                        .downloading(key)
                        .filter(|p| {
                            result != 0 && p.accepts(received_us) && p.protocol.kind == mission_type
                        })
                        .map(|_| {
                            Step::Failed(Failure::Rejected(
                                crate::transfers::mission_result_text(result).to_owned(),
                            ))
                        });
                    self.download_step(key, step)
                }
            }
            _ => Vec::new(),
        }
    }

    /// One mode of a vehicle's own list. Once every index has come, the
    /// list goes to the engine, when it differs from the last one sent.
    fn available_mode(
        &mut self,
        key: &(String, String, u8),
        number_modes: u8,
        mode_index: u8,
        mode: AvailableMode,
    ) -> Vec<Effect> {
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        if number_modes == 0 || mode_index == 0 || mode_index > number_modes {
            return Vec::new();
        }
        vehicle.modes_heard.insert(mode_index, mode);
        if vehicle.modes_heard.len() < usize::from(number_modes) {
            return Vec::new();
        }
        let modes: Vec<AvailableMode> = std::mem::take(&mut vehicle.modes_heard)
            .into_values()
            .collect();
        if modes == vehicle.modes {
            return Vec::new();
        }
        vehicle.modes.clone_from(&modes);
        vec![Effect::Modes {
            vehicle_id: vehicle.observation.id.clone(),
            modes,
        }]
    }

    /// `MISSION_CURRENT`'s mission count and plan ids (S199): a change not
    /// of our own upload's making means the vehicle holds something else
    /// now. The first heard is only noted, as the mission is read at boot.
    /// ArduPilot sends no ids, so only a change in its count is seen.
    fn plan_ids(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        ids: [u32; 4],
        state: u8,
        received_us: u64,
    ) -> Vec<Effect> {
        // All zero with an unknown state: sent without its extension fields
        // (MAVLink 1, an older autopilot), which says nothing.
        if ids == [0; 4] && state == 0 {
            return Vec::new();
        }
        let Some(vehicle) = self
            .vehicles
            .get_mut(key)
            .filter(|v| v.autopilot_component == component_id)
        else {
            return Vec::new();
        };
        let ours = vehicle.mission_upload.is_some()
            || match vehicle.after_upload {
                AfterUpload::Watching => false,
                AfterUpload::Ended => {
                    vehicle.after_upload =
                        AfterUpload::QuietUntil(received_us + AFTER_UPLOAD_QUIET_US);
                    true
                }
                AfterUpload::QuietUntil(until) => {
                    if received_us >= until {
                        vehicle.after_upload = AfterUpload::Watching;
                    }
                    true
                }
            };
        let before = vehicle.plan_ids.replace(ids);
        if ours || before.is_none_or(|before| before == ids) {
            return Vec::new();
        }
        vec![Effect::MissionChanged {
            vehicle_id: vehicle.observation.id.clone(),
        }]
    }

    /// The vehicle says its list of modes changed (`Q_ENABLE` set, a script
    /// loaded): ask for it again. The first count heard is only noted, as
    /// the list was asked for with the first heartbeat.
    fn modes_changed(&mut self, key: &(String, String, u8), seq: u8) -> Vec<Effect> {
        let gcs = self.config.gcs_system_id;
        let sequence = self.next_sequence();
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        if vehicle.modes_seq == Some(seq) {
            return Vec::new();
        }
        let first = vehicle.modes_seq.is_none();
        vehicle.modes_seq = Some(seq);
        vehicle.modes_heard.clear();
        if first {
            return Vec::new();
        }
        vec![Effect::Send {
            link_id: vehicle.observation.link_id.clone(),
            peer: vehicle.observation.peer.clone(),
            bytes: crate::sim::request_message_frame(
                gcs,
                vehicle.observation.system_id,
                vehicle.autopilot_component,
                sequence,
                AVAILABLE_MODES,
                0.0,
            ),
        }]
    }

    /// Which vehicle a flight controller's heartbeat from `key` is of. One
    /// lost and heard again may be another (`question`). One first heard may
    /// be another than the vehicle known at that address (`shared`), unless
    /// it was there in this run, before its link was turned off: then only a
    /// serial link's may be, as after a silence. Returns whether it is new.
    fn meet(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        beat: &Beat,
        now_us: u64,
        processed_us: u64,
    ) -> bool {
        if let Some(vehicle) = self.vehicles.get(key) {
            if vehicle.observation.presence != Presence::Offline
                || presence_at(self.config, now_us, processed_us) == Presence::Offline
            {
                return false;
            }
            self.question(key, processed_us);
            if self.vehicles.contains_key(key) {
                return false;
            }
        }
        let mut met = Vehicle::new(key, component_id, &beat.autopilot, &beat.mav_type, now_us);
        let before = (!self.serial.contains(&key.0))
            .then(|| self.lost.remove(key))
            .flatten();
        if let Some(before) = before {
            met.again(before.observation);
        } else if self.shared(key) {
            met.unplaced = Some(Unplaced {
                since_us: processed_us,
                said: Vec::new(),
            });
        }
        self.vehicles.insert(key.clone(), met);
        true
    }

    fn heartbeat(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        beat: &Beat,
        now_us: u64,
        processed_us: u64,
    ) -> Vec<Effect> {
        let gcs = self.config.gcs_system_id;
        let Beat {
            mav_type,
            autopilot,
            armed,
            custom_mode,
        } = beat;
        let (mav_type, autopilot, armed) = (mav_type.clone(), autopilot.clone(), *armed);
        let table_mode = crate::modes::Family::for_vehicle(&autopilot, &mav_type)
            .and_then(|family| family.name(*custom_mode))
            .map(str::to_owned);
        let mut effects = Vec::new();
        let sequence = self.next_sequence();
        let new = self.meet(key, component_id, beat, now_us, processed_us);
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return effects;
        };
        if vehicle.observation.vehicle_type != mav_type
            || vehicle.observation.autopilot != autopilot
        {
            vehicle.doubt();
        }
        // The table's name, else the vehicle's own for a mode it listed (a
        // scripted one).
        let mode = table_mode.or_else(|| {
            crate::modes::Family::listed_name(&vehicle.modes, *custom_mode).map(str::to_owned)
        });
        vehicle.observation.last_heartbeat_us = vehicle.observation.last_heartbeat_us.max(now_us);
        let presence = presence_at(
            self.config,
            vehicle.observation.last_heartbeat_us,
            processed_us,
        );
        if presence == Presence::Online && vehicle.observation.presence != Presence::Online {
            // Back after a silence: its streams get a settle window before
            // they are judged.
            vehicle.online_since_us = now_us;
        }
        let mut changed = new || vehicle.observation.presence != presence;
        if changed {
            // Its cameras and gimbals come and go with it.
            self.cameras.touch();
            self.gimbals.touch();
        }
        vehicle.observation.presence = presence;
        if vehicle.observation.vehicle_type != mav_type
            || vehicle.observation.autopilot != autopilot
        {
            vehicle.observation.vehicle_type = mav_type;
            vehicle.observation.autopilot = autopilot;
            changed = true;
        }
        if !vehicle.observation.component_ids.contains(&component_id) {
            vehicle.observation.component_ids.push(component_id);
            vehicle.observation.component_ids.sort_unstable();
            changed = true;
        }
        if vehicle.observation.armed != armed || vehicle.observation.mode != mode {
            vehicle.observation.armed = armed;
            vehicle.observation.mode = mode;
            changed = true;
        }
        if changed {
            effects.push(Effect::Vehicle(Box::new(vehicle.observation.clone())));
        }
        vehicle.custom_mode = *custom_mode;
        effects.extend(arming_said(vehicle));
        effects.extend(modes_heard(&mut self.mode_checks, key, *custom_mode));
        if new {
            effects.extend(first_asks(vehicle, gcs, sequence));
        }
        // An autopilot may speak for cameras attached to it (S404).
        self.cameras.heartbeat(
            &(key.0.clone(), key.1.clone(), key.2, component_id),
            true,
            now_us,
        );
        let asked_lately = vehicle.doubted.is_some()
            && now_us.saturating_sub(vehicle.last_request_us) < self.config.version_retry_us;
        if vehicle.unidentified() && vehicle.version_requests == 0 && !asked_lately {
            vehicle.version_requests = 1;
            vehicle.last_request_us = now_us;
            effects.push(Effect::Send {
                link_id: vehicle.observation.link_id.clone(),
                peer: vehicle.observation.peer.clone(),
                bytes: request_autopilot_version_frame(
                    gcs,
                    vehicle.observation.system_id,
                    vehicle.autopilot_component,
                    sequence,
                ),
            });
        }
        // An autopilot may manage gimbals too (S406).
        self.gimbals.heartbeat(
            &(key.0.clone(), key.1.clone(), key.2, component_id),
            crate::gimbal::Kind::Autopilot,
            now_us,
        );
        // Asked at its first heartbeat, and again when it is back.
        effects.extend(self.ask_cameras(now_us));
        effects.extend(self.ask_gimbals(now_us));
        effects
    }

    /// Advances time: presence transitions, peer expiry and version retries.
    #[allow(
        clippy::too_many_lines,
        reason = "ordered session timer phases with a single routing reconciliation"
    )]
    pub fn tick(&mut self, now_us: u64) -> Vec<Effect> {
        let config = self.config;
        self.peers
            .retain(|_, last| now_us.saturating_sub(*last) <= config.peer_expiry_us);
        self.let_go_of_silent_addresses(now_us);
        let mut effects = Vec::new();
        let unsaid: Vec<_> = self
            .vehicles
            .iter()
            .filter(|(_, v)| {
                v.unplaced
                    .as_ref()
                    .is_some_and(|u| now_us.saturating_sub(u.since_us) >= UNPLACED_US)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in unsaid {
            effects.extend(self.set_apart(&key));
        }
        let paused = &self.paused;
        self.cameras
            .silent(now_us, config.offline_after_us, |link| {
                paused.contains(link)
            });
        effects.extend(self.ask_cameras(now_us));
        let paused = &self.paused;
        // A gimbal device counts as quiet at the heartbeat age at which a
        // vehicle counts as stale, and as gone at the age at which one
        // counts as offline.
        self.gimbals.silent(
            now_us,
            config.stale_after_us,
            config.offline_after_us,
            |link| paused.contains(link),
        );
        effects.extend(self.ask_gimbals(now_us));
        effects.extend(self.gimbal_stops_due(now_us));
        let mut sends = Vec::new();
        let mut stream_requests = Vec::new();
        for (address, vehicle) in &mut self.vehicles {
            // A paused simulator's vehicle stays as it was until it resumes.
            let paused = self.paused.contains(&vehicle.observation.link_id);
            let presence = if paused {
                vehicle.observation.presence
            } else {
                presence_at(config, vehicle.observation.last_heartbeat_us, now_us)
            };
            if presence != vehicle.observation.presence {
                vehicle.observation.presence = presence;
                self.cameras.touch();
                self.gimbals.touch();
                effects.push(Effect::Vehicle(Box::new(vehicle.observation.clone())));
            }
            let produced = std::mem::take(&mut vehicle.pending);
            if self
                .routing
                .telemetry
                .get(&vehicle.observation.id)
                .is_none_or(|selected| selected == address)
                && (!produced.positions.is_empty() || !produced.items.is_empty())
            {
                let mut telemetry = VehicleTelemetry {
                    vehicle_id: vehicle.observation.id.clone(),
                    ..VehicleTelemetry::default()
                };
                // Newest wins: several frames of one kind in a tick coalesce.
                telemetry.absorb(produced.positions, produced.items);
                effects.push(Effect::Telemetry(telemetry));
            }
            effects.extend(vehicle.tuning_samples());
            let every_us = if vehicle.unplaced.is_some() {
                UNPLACED_ASKED_US
            } else if vehicle.version_requests < config.version_attempts {
                config.version_retry_us
            } else {
                VERSION_STILL_ASKED_US
            };
            let retry = vehicle.unidentified()
                && !paused
                && presence == Presence::Online
                && now_us.saturating_sub(vehicle.last_request_us) >= every_us;
            if retry {
                vehicle.version_requests = vehicle.version_requests.saturating_add(1);
                vehicle.last_request_us = now_us;
                sends.push((
                    vehicle.observation.link_id.clone(),
                    vehicle.observation.peer.clone(),
                    vehicle.observation.system_id,
                    vehicle.autopilot_component,
                ));
            }
            if presence == Presence::Online && !paused {
                for (message_id, interval_us) in missing_streams(vehicle, &config, now_us) {
                    stream_requests.push((
                        vehicle.observation.link_id.clone(),
                        vehicle.observation.peer.clone(),
                        vehicle.observation.system_id,
                        vehicle.autopilot_component,
                        message_id,
                        interval_us,
                    ));
                }
            }
        }
        for (link_id, peer, system_id, component) in sends {
            let sequence = self.next_sequence();
            effects.push(Effect::Send {
                link_id,
                peer,
                bytes: request_autopilot_version_frame(
                    config.gcs_system_id,
                    system_id,
                    component,
                    sequence,
                ),
            });
        }
        for (link_id, peer, system_id, component, message_id, interval_us) in stream_requests {
            let sequence = self.next_sequence();
            effects.push(Effect::Send {
                link_id,
                peer,
                bytes: set_message_interval_frame(
                    config.gcs_system_id,
                    system_id,
                    component,
                    sequence,
                    message_id,
                    interval_us,
                ),
            });
        }
        effects = self.reconcile(effects, now_us);
        effects.extend(self.retry_commands(now_us));
        effects.extend(self.expire_mode_checks(now_us));
        effects.extend(self.tick_transfers(now_us));
        effects.extend(self.send_terrain(now_us));
        effects.extend(self.unanswered_checks(now_us));
        effects.extend(self.unanswered_log_lists(now_us));
        effects.extend(self.rc_calibrations());
        effects.extend(self.cameras_changed());
        effects.extend(self.tick_camera_settings(now_us));
        effects.extend(self.gimbals_changed());
        self.known_only(effects)
    }

    /// Asks a vehicle for its own terrain height at a point
    /// (`TERRAIN_CHECK`, S119). Its `TERRAIN_REPORT` for that point comes
    /// back as [`Effect::TerrainChecked`]; none within five seconds, as
    /// one with no reply.
    pub fn terrain_check(
        &mut self,
        vehicle_id: &str,
        lat: i32,
        lon: i32,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![Effect::TerrainChecked {
                vehicle_id: vehicle_id.to_owned(),
                lat,
                lon,
                height: None,
            }];
        };
        // Its own id, which reports carry, even when asked by an alias.
        let id = self
            .vehicles
            .get(&key)
            .map_or_else(|| vehicle_id.to_owned(), |v| v.observation.id.clone());
        let (link_id, peer, _) = key;
        self.terrain_checks
            .entry(id)
            .or_default()
            .push((lat, lon, now_us));
        let sequence = self.next_sequence();
        vec![Effect::Send {
            link_id,
            peer,
            bytes: crate::sim::terrain_check_frame(self.config.gcs_system_id, sequence, lat, lon),
        }]
    }

    /// Whether a report at this point answers a check asked of this
    /// vehicle; the check is done if so.
    fn checked(&mut self, key: &(String, String, u8), lat: i32, lon: i32) -> bool {
        let Some(vehicle) = self.vehicles.get(key) else {
            return false;
        };
        let Some(checks) = self.terrain_checks.get_mut(&vehicle.observation.id) else {
            return false;
        };
        let Some(at) = checks.iter().position(|&(a, b, _)| a == lat && b == lon) else {
            return false;
        };
        checks.remove(at);
        true
    }

    /// Checks with no report within five seconds.
    fn unanswered_checks(&mut self, now_us: u64) -> Vec<Effect> {
        let mut effects = Vec::new();
        for (vehicle_id, checks) in &mut self.terrain_checks {
            checks.retain(|&(lat, lon, asked_us)| {
                let late = now_us.saturating_sub(asked_us) > 5_000_000;
                if late {
                    effects.push(Effect::TerrainChecked {
                        vehicle_id: vehicle_id.clone(),
                        lat,
                        lon,
                        height: None,
                    });
                }
                !late
            });
        }
        self.terrain_checks.retain(|_, c| !c.is_empty());
        effects
    }

    /// Asks a vehicle's autopilot for the list of its logs
    /// (`LOG_REQUEST_LIST`). The entries come back together as
    /// [`Effect::LogsListed`], when the last has come or none has for
    /// [`LOG_LIST_SILENT_US`]. Asked again while a listing is under way,
    /// that listing answers both, as ArduPilot lists to one asker at a time.
    pub fn list_logs(&mut self, vehicle_id: &str, now_us: u64) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![Effect::LogsListed {
                vehicle_id: vehicle_id.to_owned(),
                logs: Vec::new(),
            }];
        };
        let Some(vehicle) = self.vehicles.get(&key) else {
            return Vec::new();
        };
        let (id, component) = (vehicle.observation.id.clone(), vehicle.autopilot_component);
        if self.log_lists.contains_key(&id) {
            return Vec::new();
        }
        self.log_lists.insert(id, (BTreeMap::new(), now_us));
        let (link_id, peer, system_id) = key;
        let sequence = self.next_sequence();
        vec![Effect::Send {
            link_id,
            peer,
            bytes: crate::sim::log_request_list_frame(
                self.config.gcs_system_id,
                system_id,
                component,
                sequence,
            ),
        }]
    }

    /// One `LOG_ENTRY` of a listing; the listing is done at its last.
    fn log_entry(
        &mut self,
        key: &(String, String, u8),
        id: u16,
        last: u16,
        entry: (u32, u32),
        received_us: u64,
    ) -> Vec<Effect> {
        let Some(vehicle_id) = self.vehicles.get(key).map(|v| v.observation.id.clone()) else {
            return Vec::new();
        };
        let Some((logs, heard_us)) = self.log_lists.get_mut(&vehicle_id) else {
            return Vec::new();
        };
        // An autopilot with no logs lists one entry, numbered 0.
        if id > 0 {
            logs.insert(id, entry);
        }
        *heard_us = received_us;
        if id < last {
            return Vec::new();
        }
        let (logs, _) = self.log_lists.remove(&vehicle_id).unwrap_or_default();
        vec![Effect::LogsListed {
            vehicle_id,
            logs: logs
                .into_iter()
                .map(|(id, (time, size))| (id, time, size))
                .collect(),
        }]
    }

    /// Listings whose autopilot has said nothing for [`LOG_LIST_SILENT_US`]:
    /// done with what came.
    fn unanswered_log_lists(&mut self, now_us: u64) -> Vec<Effect> {
        let silent: Vec<String> = self
            .log_lists
            .iter()
            .filter(|(_, (_, heard_us))| now_us.saturating_sub(*heard_us) > LOG_LIST_SILENT_US)
            .map(|(id, _)| id.clone())
            .collect();
        silent
            .into_iter()
            .filter_map(|vehicle_id| {
                let (logs, _) = self.log_lists.remove(&vehicle_id)?;
                Some(Effect::LogsListed {
                    vehicle_id,
                    logs: logs
                        .into_iter()
                        .map(|(id, (time, size))| (id, time, size))
                        .collect(),
                })
            })
            .collect()
    }

    /// Queues a block's terrain answers for a vehicle (S118), keeping
    /// those queued for it only if `mask`, its latest request, still asks
    /// for them; the tick sends them at `pace`, moved by the vehicle's
    /// link's telemetry radio.
    pub fn terrain_data(
        &mut self,
        vehicle_id: &str,
        block: crate::terrain::Block,
        groups: Vec<crate::terrain::Group>,
        mask: u64,
        pace: crate::terrain::Pace,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some((link_id, _, _)) = self.find(vehicle_id) else {
            self.terrain.forget(vehicle_id);
            return Vec::new();
        };
        self.terrain
            .queue(vehicle_id, &link_id, block, groups, mask, pace, now_us);
        self.send_terrain(now_us)
    }

    /// The terrain answers due now, to each vehicle's current address. A
    /// read-only link's transport drops them, as it drops every send.
    fn send_terrain(&mut self, now_us: u64) -> Vec<Effect> {
        let mut effects = Vec::new();
        let mut sent: Vec<(String, crate::terrain::Block, u64)> = Vec::new();
        for (vehicle_id, block, group) in self.terrain.due(now_us) {
            let Some((link_id, peer, _)) = self.find(&vehicle_id) else {
                self.terrain.forget(&vehicle_id);
                continue;
            };
            match sent
                .iter_mut()
                .find(|(v, b, _)| *v == vehicle_id && *b == block)
            {
                Some((_, _, mask)) => *mask |= 1 << group.gridbit,
                None => sent.push((vehicle_id.clone(), block, 1 << group.gridbit)),
            }
            let sequence = self.next_sequence();
            effects.push(Effect::Send {
                link_id,
                peer,
                bytes: crate::sim::terrain_data_frame(
                    self.config.gcs_system_id,
                    sequence,
                    block,
                    group,
                ),
            });
        }
        effects.extend(
            sent.into_iter()
                .map(|(vehicle_id, block, mask)| Effect::TerrainSent {
                    vehicle_id,
                    block,
                    mask,
                }),
        );
        effects
    }

    /// Sends a command to a vehicle's current address and waits for its
    /// acknowledgement, retrying (`tick`) and giving up after the last try.
    /// A vehicle with no address is `NotSent` at once.
    pub fn command(&mut self, order: CommandOrder, now_us: u64) -> Vec<Effect> {
        // One of a camera's own settings is an extended parameter, not a
        // command (S411).
        if camera_settings::is_setting(&order.command) {
            return self.write_camera_setting(order, now_us);
        }
        self.send_command(order, now_us)
    }

    fn send_command(&mut self, order: CommandOrder, now_us: u64) -> Vec<Effect> {
        let not_sent = |order: CommandOrder, reason: &str| {
            vec![Effect::CommandDone {
                receipt_id: order.receipt_id,
                outcome: CommandOutcome::NotSent(reason.into()),
                attempts: 0,
            }]
        };
        let Some((key, vehicle)) = self
            .command_address(&order.vehicle_id)
            .and_then(|key| self.vehicles.get_key_value(&key))
        else {
            return not_sent(order, "this vehicle has no address in this session");
        };
        let family = crate::modes::Family::for_vehicle(
            &vehicle.observation.autopilot,
            &vehicle.observation.vehicle_type,
        );
        let (command, mut wire) = match crate::commands::encode_listed(
            &order.command,
            family,
            &vehicle.modes,
            order.force,
        ) {
            Ok(encoded) => encoded,
            Err(reason) => return not_sent(order, &reason),
        };
        if family == Some(crate::modes::Family::Px4)
            && let Err(why) = px4_heights(command, &mut wire, vehicle.home_amsl_m)
        {
            return not_sent(order, why);
        }
        let follow_up = if family == Some(crate::modes::Family::Sub)
            && (self.simulated.contains(&key.0)
                || matches!(
                    &order.command,
                    uxduck_core::domain::command::Command::GoTo {
                        heading: Some(_),
                        ..
                    }
                )) {
            match vehicle.go_to_heading(&order.command, now_us) {
                Ok(heading) => heading,
                Err(why) => return not_sent(order, why),
            }
        } else {
            None
        };
        // A camera's command goes to the camera: its own component, or its
        // autopilot's for a camera the autopilot speaks for (S405).
        // A gimbal's goes to its manager, which may be the gimbal itself
        // (S406).
        let component = camera_component(&order.command).unwrap_or(vehicle.autopilot_component);
        if let Err(why) = self.keep_gimbal_pointing(&order.command, key, component, &mut wire) {
            return not_sent(order, why);
        }
        self.gimbal_for_px4(&order.command, key, component, &mut wire);
        // A motor test replaces its own kind still waiting (S188).
        let mut effects = if motor_test(command) {
            replace_motor_test(&mut self.commands, key)
        } else {
            Vec::new()
        };
        // One command of a kind at a time per vehicle: an ack cannot say
        // which of two identical commands it answers.
        if self.commands.iter().any(|p| {
            p.key == *key
                && (p.command == command
                    || p.first_command == command
                    || p.follow_up.is_some_and(|(next, _)| next == command)
                    || follow_up.is_some_and(|(next, _)| next == p.command))
        }) {
            return not_sent(order, "the same command is still waiting for its answer");
        }
        let key = key.clone();
        self.address_camera(&order.command, &key, component, &mut wire);
        self.number_photo(&order.command, &key, component, &mut wire);
        let pending = PendingCommand {
            order,
            key: key.clone(),
            component,
            command,
            wire,
            attempts: 0,
            sent_us: now_us,
            issued_us: now_us,
            follow_up,
            first_command: command,
            completed_attempts: 0,
        };
        // A mode change or disarm takes over from any
        // queued automatic heading. Do not rotate later after that takeover.
        let takes_over = matches!(
            pending.order.command,
            uxduck_core::domain::command::Command::SetMode { .. }
                | uxduck_core::domain::command::Command::Disarm
                | uxduck_core::domain::command::Command::Rtl
                | uxduck_core::domain::command::Command::Land
        );
        if takes_over {
            effects.extend(self.cancel_heading(&pending.key));
        }
        if command == MAV_CMD_DO_START_MAG_CAL {
            effects.extend(self.mag_cal_streams(&pending.key, pending.component));
        }
        self.commands.push(pending);
        let index = self.commands.len() - 1;
        effects.push(self.transmit(index, now_us));
        effects
    }

    /// A gimbal told only what to hold its yaw from keeps the pitch and
    /// yaw it has now (S406): they are put into its command.
    fn keep_gimbal_pointing(
        &self,
        command: &uxduck_core::domain::command::Command,
        key: &(String, String, u8),
        component: u8,
        wire: &mut crate::commands::Wire,
    ) -> Result<(), &'static str> {
        let uxduck_core::domain::command::Command::Gimbal {
            device_id, action, ..
        } = command
        else {
            return Ok(());
        };
        let manager = (key.0.clone(), key.1.clone(), key.2, component);
        #[allow(clippy::cast_possible_truncation, reason = "a heading in degrees")]
        let heading = self
            .vehicles
            .get(key)
            .and_then(|vehicle| vehicle.heading)
            .map(|(degrees, _)| degrees as f32);
        let pointing = self.gimbals.pointing(&manager, device_id.unwrap_or(0));
        crate::gimbal::keep_pointing(action, wire, pointing, heading)
    }

    /// Whether this component is a PX4's own gimbal manager, which is the
    /// autopilot itself (S413). A gimbal that manages itself on a PX4 is
    /// not, and neither is ArduPilot.
    fn px4_manages(&self, key: &(String, String, u8), component: u8) -> bool {
        self.vehicles.get(key).is_some_and(|vehicle| {
            component == vehicle.autopilot_component
                && crate::modes::Family::for_vehicle(
                    &vehicle.observation.autopilot,
                    &vehicle.observation.vehicle_type,
                ) == Some(crate::modes::Family::Px4)
        })
    }

    /// PX4's own manager takes control and a movement's flags its own way
    /// (S413): its command is changed to what it accepts.
    fn gimbal_for_px4(
        &self,
        command: &uxduck_core::domain::command::Command,
        key: &(String, String, u8),
        component: u8,
        wire: &mut crate::commands::Wire,
    ) {
        if let uxduck_core::domain::command::Command::Gimbal { action, .. } = command
            && self.px4_manages(key, component)
        {
            let ours = (self.config.gcs_system_id, crate::GCS_COMPONENT_ID);
            crate::gimbal::for_px4(action, wire, ours);
        }
    }

    /// A camera its autopilot did not number is named as the autopilot can
    /// be sure to take it (S409).
    fn address_camera(
        &self,
        command: &uxduck_core::domain::command::Command,
        key: &(String, String, u8),
        component: u8,
        wire: &mut crate::commands::Wire,
    ) {
        let uxduck_core::domain::command::Command::Camera {
            device_id: Some(device),
            action,
            ..
        } = command
        else {
            return;
        };
        let crate::commands::Wire::Long(params) = wire else {
            return;
        };
        let heard = (key.0.clone(), key.1.clone(), key.2, component);
        let addressed = self.cameras.addressed(&heard, *device);
        if addressed != *device
            && let Some((_, renamed)) = crate::camera_control::encode(action, addressed, 0)
        {
            *params = renamed;
        }
    }

    /// One photo is numbered, so that the command sent again when its
    /// acknowledgement is lost is not a second photo (S405).
    fn number_photo(
        &mut self,
        command: &uxduck_core::domain::command::Command,
        key: &(String, String, u8),
        component: u8,
        wire: &mut crate::commands::Wire,
    ) {
        let uxduck_core::domain::command::Command::Camera {
            device_id,
            action: uxduck_core::domain::camera::CameraAction::TakePhoto,
            ..
        } = command
        else {
            return;
        };
        let crate::commands::Wire::Long(params) = wire else {
            return;
        };
        let heard = (key.0.clone(), key.1.clone(), key.2, component);
        #[allow(clippy::cast_precision_loss, reason = "a count of photos")]
        let number = self.cameras.photo_sequence(&heard, device_id.unwrap_or(0)) as f32;
        params[3] = number;
    }

    /// Asks for a compass calibration's progress and report (S184), before
    /// the command that starts it so none is missed.
    fn mag_cal_streams(&mut self, key: &(String, String, u8), component: u8) -> Vec<Effect> {
        let (link_id, peer, system_id) = key;
        let gcs = self.config.gcs_system_id;
        MAG_CAL_STREAMS
            .iter()
            .map(|&(message_id, interval_us)| Effect::Send {
                link_id: link_id.clone(),
                peer: peer.clone(),
                bytes: set_message_interval_frame(
                    gcs,
                    *system_id,
                    component,
                    self.next_sequence(),
                    message_id,
                    interval_us,
                ),
            })
            .collect()
    }

    /// Cancel the automatic heading when an explicit mode or disarm command
    /// takes over. The destination may already have been accepted.
    fn cancel_heading(&mut self, key: &(String, String, u8)) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.commands.retain_mut(|previous| {
            if previous.key != *key {
                return true;
            }
            previous.follow_up = None;
            if previous.completed_attempts == 0 {
                return true;
            }
            effects.push(Effect::CommandDone {
                receipt_id: previous.order.receipt_id.clone(),
                outcome: CommandOutcome::NotSent(
                    "destination accepted. Heading superseded by another command".into(),
                ),
                attempts: previous
                    .completed_attempts
                    .saturating_add(previous.attempts),
            });
            false
        });
        effects
    }

    fn transmit(&mut self, index: usize, now_us: u64) -> Effect {
        let sequence = self.next_sequence();
        let gcs = self.config.gcs_system_id;
        let pending = &mut self.commands[index];
        let confirmation = pending.attempts;
        pending.attempts += 1;
        pending.sent_us = now_us;
        let (link_id, peer, system_id) = pending.key.clone();
        let bytes = match pending.wire {
            crate::commands::Wire::Long(params) => crate::sim::command_long_frame(
                gcs,
                system_id,
                pending.component,
                sequence,
                pending.command,
                params,
                confirmation,
            ),
            crate::commands::Wire::Int {
                frame,
                params,
                x,
                y,
                z,
            } => crate::sim::command_int_frame(
                gcs,
                system_id,
                pending.component,
                sequence,
                pending.command,
                crate::sim::IntPlace {
                    frame,
                    params,
                    x,
                    y,
                    z,
                },
            ),
        };
        Effect::Send {
            link_id,
            peer,
            bytes,
        }
    }

    /// The pending command an ack answers. An ack answers one only when it
    /// comes from the system and component the command was sent to.
    /// Commands go to the vehicle's autopilot component, so a gimbal's or a
    /// camera's ack of the same command id, or its `IN_PROGRESS`, is not
    /// the autopilot's answer: the command keeps waiting and retrying as if
    /// nothing came. A camera's own command goes to the camera (S405), and
    /// the autopilot's ack of the same command id is not the camera's
    /// answer either. A command sent to component 0 goes there only because
    /// the autopilot is heard at 0, and only its ack from 0 answers it,
    /// never another component's.
    fn answered(
        &self,
        key: &(String, String, u8),
        (system, component): (u8, u8),
        command: u16,
        now_us: u64,
    ) -> Option<usize> {
        self.commands.iter().position(|p| {
            p.key == *key
                && p.key.2 == system
                && p.component == component
                && p.command == command
                && now_us >= p.issued_us
        })
    }

    fn acknowledged(
        &mut self,
        key: &(String, String, u8),
        (system, component): (u8, u8),
        command: u16,
        result: u8,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(index) = self.answered(key, (system, component), command, now_us) else {
            return Vec::new();
        };
        // In progress: the vehicle is working on it; keep waiting.
        if result == 5 {
            self.commands[index].sent_us = self.commands[index].sent_us.max(now_us);
            return Vec::new();
        }
        if result == 0
            && let Some((command, wire)) = self.commands[index].follow_up.take()
        {
            let pending = &mut self.commands[index];
            pending.completed_attempts = pending.attempts;
            pending.attempts = 0;
            pending.command = command;
            pending.wire = wire;
            pending.issued_us = now_us;
            return vec![self.transmit(index, now_us)];
        }
        let pending = self.commands.remove(index);
        if result == 0
            && let Some(effects) = self.check_px4_mode(key, &pending, now_us)
        {
            return effects;
        }
        vec![Effect::CommandDone {
            receipt_id: pending.order.receipt_id,
            outcome: if result == 0 {
                CommandOutcome::Accepted
            } else {
                let reason = crate::commands::result_text(result);
                CommandOutcome::Rejected(if pending.completed_attempts > 0 {
                    format!("destination accepted. Heading refused: {reason}")
                } else {
                    reason.into()
                })
            },
            attempts: pending.completed_attempts.saturating_add(pending.attempts),
        }]
    }

    /// A PX4 mode change it accepted: done when it is in the mode already,
    /// refused when it has just said it cannot fly it, else waiting for a
    /// heartbeat in the mode ([`ModeCheck`]). None for anything else.
    fn check_px4_mode(
        &mut self,
        key: &(String, String, u8),
        pending: &PendingCommand,
        now_us: u64,
    ) -> Option<Vec<Effect>> {
        let crate::commands::Wire::Long(params) = pending.wire else {
            return None;
        };
        if pending.command != MAV_CMD_DO_SET_MODE || !self.is_px4(key) {
            return None;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "PX4's main and sub modes are small"
        )]
        let wanted = (params[1] as u32) << 16 | (params[2] as u32) << 24;
        let before = self.vehicles.get(key)?.custom_mode;
        let attempts = pending.completed_attempts.saturating_add(pending.attempts);
        let done = |outcome| {
            vec![Effect::CommandDone {
                receipt_id: pending.order.receipt_id.clone(),
                outcome,
                attempts,
            }]
        };
        // A newer change answers for an older one still waiting.
        let mut effects: Vec<Effect> = Vec::new();
        self.mode_checks.retain(|check| {
            if check.key != *key {
                return true;
            }
            effects.push(Effect::CommandDone {
                receipt_id: check.receipt_id.clone(),
                outcome: CommandOutcome::Accepted,
                attempts: check.attempts,
            });
            false
        });
        if before == wanted {
            effects.extend(done(CommandOutcome::Accepted));
            return Some(effects);
        }
        if self
            .refusals
            .get(key)
            .is_some_and(|(_, at)| *at >= pending.issued_us)
            && let Some((text, _)) = self.refusals.remove(key)
        {
            effects.extend(done(CommandOutcome::Rejected(text)));
            return Some(effects);
        }
        self.mode_checks.push(ModeCheck {
            receipt_id: pending.order.receipt_id.clone(),
            key: key.clone(),
            wanted,
            before,
            attempts,
            accepted_us: now_us,
            heard: false,
        });
        Some(effects)
    }

    /// Mode changes whose heartbeat never came: refused when the vehicle is
    /// still in the mode it was in, else taken as done (it may have
    /// switched and moved on, or nothing was heard).
    fn expire_mode_checks(&mut self, now_us: u64) -> Vec<Effect> {
        let vehicles = &self.vehicles;
        let mut effects = Vec::new();
        self.mode_checks.retain(|check| {
            if now_us.saturating_sub(check.accepted_us) < MODE_CHECK_US {
                return true;
            }
            let vehicle = vehicles.get(&check.key);
            let stayed = check.heard && vehicle.is_some_and(|v| v.custom_mode == check.before);
            effects.push(Effect::CommandDone {
                receipt_id: check.receipt_id.clone(),
                outcome: if stayed {
                    CommandOutcome::Rejected(format!(
                        "It stayed in {}",
                        vehicle
                            .and_then(|v| v.observation.mode.clone())
                            .unwrap_or_else(|| "its mode".into())
                    ))
                } else {
                    CommandOutcome::Accepted
                },
                attempts: check.attempts,
            });
            false
        });
        effects
    }

    fn retry_commands(&mut self, now_us: u64) -> Vec<Effect> {
        let config = self.config;
        let mut effects = Vec::new();
        let mut index = 0;
        while index < self.commands.len() {
            let pending = &self.commands[index];
            // A motor test is sent once (S188).
            let attempts = if motor_test(pending.command) {
                1
            } else {
                config.command_attempts
            };
            if now_us.saturating_sub(pending.sent_us) < config.command_timeout_us {
                index += 1;
            } else if pending.attempts < attempts {
                effects.push(self.transmit(index, now_us));
                index += 1;
            } else {
                let pending = self.commands.remove(index);
                effects.push(Effect::CommandDone {
                    receipt_id: pending.order.receipt_id,
                    outcome: if pending.completed_attempts > 0 {
                        CommandOutcome::Rejected(
                            "destination accepted. Heading command timed out".into(),
                        )
                    } else {
                        CommandOutcome::Timeout
                    },
                    attempts: pending.completed_attempts.saturating_add(pending.attempts),
                });
            }
        }
        effects
    }

    /// Frames what a protocol wants sent, to the vehicle's autopilot.
    fn outgoing(&mut self, key: &(String, String, u8), outs: Vec<Out>) -> Vec<Effect> {
        let Some(component) = self.vehicles.get(key).map(|v| v.autopilot_component) else {
            return Vec::new();
        };
        let (link_id, peer, system_id) = key.clone();
        let gcs = self.config.gcs_system_id;
        let route = Route::to_vehicle(gcs, system_id, component);
        let px4 = self.is_px4(key);
        outs.into_iter()
            .map(|out| {
                let sequence = self.next_sequence();
                let bytes = match out {
                    Out::ParamRequestList => {
                        crate::sim::param_request_list_frame(gcs, system_id, component, sequence)
                    }
                    Out::ParamRequestRead(index) => crate::sim::param_request_read_frame(
                        gcs, system_id, component, sequence, index,
                    ),
                    Out::ParamSet(param) => crate::sim::param_set_frame(
                        gcs,
                        system_id,
                        component,
                        sequence,
                        &param.name,
                        if px4 {
                            crate::transfers::to_bytewise(param.value, param.kind)
                        } else {
                            param.value
                        },
                        param.kind,
                    ),
                    Out::Ftp(request) => crate::sim::ftp_frame(
                        (gcs, crate::GCS_COMPONENT_ID),
                        (system_id, component),
                        sequence,
                        crate::transfers::ftp::payload(&request),
                    ),
                    Out::MissionRequestList(kind) => crate::sim::mission_request_list_frame(
                        gcs, system_id, component, sequence, kind,
                    ),
                    Out::MissionCount(count, kind) => {
                        crate::sim::mission_count_frame(route, sequence, count, kind)
                    }
                    Out::MissionRequest(seq, kind) => {
                        crate::sim::mission_request_frame(route, sequence, seq, kind)
                    }
                    Out::MissionItem(item) => {
                        crate::sim::mission_item_frame(route, sequence, &item)
                    }
                    Out::MissionAck(result, kind) => {
                        crate::sim::mission_ack_frame(route, sequence, result, kind)
                    }
                };
                Effect::Send {
                    link_id: link_id.clone(),
                    peer: peer.clone(),
                    bytes,
                }
            })
            .collect()
    }

    fn find(&self, vehicle_id: &str) -> Option<(String, String, u8)> {
        if self.routing.replay {
            return self
                .vehicles
                .iter()
                .find(|(_, v)| {
                    v.observation.id == vehicle_id
                        || v.observation.aliases.iter().any(|a| a == vehicle_id)
                })
                .map(|(key, _)| key.clone());
        }
        let id = self
            .vehicles
            .values()
            .find(|v| {
                v.observation.id == vehicle_id
                    || v.observation.aliases.iter().any(|a| a == vehicle_id)
            })?
            .observation
            .id
            .as_str();
        self.routing.command.get(id).cloned()
    }

    /// Starts downloading every parameter. A download already running
    /// starts again.
    pub fn download_parameters(&mut self, vehicle_id: &str, now_us: u64) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![Effect::Parameters {
                vehicle_id: vehicle_id.to_owned(),
                result: Err(Failure::NotSent(
                    "this vehicle has no address in this session".into(),
                )),
                defaults: BTreeMap::new(),
            }];
        };
        // By FTP first, with defaults; the list if that is refused.
        let Some(output) = self.vehicles.get_mut(&key).map(|vehicle| {
            vehicle.params = None;
            vehicle.ftp.parameters(now_us)
        }) else {
            return Vec::new();
        };
        self.ftp_output(&key, output, now_us)
    }

    /// FTP gave up: the list instead, which every autopilot has.
    fn parameters_by_list(&mut self, key: &(String, String, u8), now_us: u64) -> Vec<Effect> {
        let (download, outs) = ParamDownload::start(now_us);
        if let Some(vehicle) = self.vehicles.get_mut(key) {
            vehicle.params_by_file = false;
            vehicle.params = Some(PendingTransfer::new(download, now_us));
        }
        self.outgoing(key, outs)
    }

    /// A file job for a vehicle (S121), answered by `Effect::File` events
    /// under `id`, the last of them `Done`.
    pub fn file(&mut self, vehicle_id: &str, id: &str, op: files::Op, now_us: u64) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![Effect::File {
                vehicle_id: vehicle_id.to_owned(),
                event: files::Event::Done {
                    id: id.to_owned(),
                    result: Err(Failure::NotSent(
                        "this vehicle has no address in this session".into(),
                    )),
                },
            }];
        };
        let Some(output) = self
            .vehicles
            .get_mut(&key)
            .map(|vehicle| vehicle.ftp.file(id, op, now_us))
        else {
            return Vec::new();
        };
        self.ftp_output(&key, output, now_us)
    }

    /// Stops a file job without reporting it; a file open on the vehicle
    /// is closed.
    pub fn cancel_file(&mut self, vehicle_id: &str, id: &str, now_us: u64) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return Vec::new();
        };
        let Some(output) = self
            .vehicles
            .get_mut(&key)
            .map(|vehicle| vehicle.ftp.cancel(id, now_us))
        else {
            return Vec::new();
        };
        self.ftp_output(&key, output, now_us)
    }

    /// What the FTP client decided: requests to send, and what they mean.
    fn ftp_output(
        &mut self,
        key: &(String, String, u8),
        output: files::Output,
        now_us: u64,
    ) -> Vec<Effect> {
        let mut effects = self.outgoing(key, output.send.into_iter().map(Out::Ftp).collect());
        for event in output.events {
            effects.extend(self.ftp_event(key, event, now_us));
        }
        effects
    }

    fn ftp_event(
        &mut self,
        key: &(String, String, u8),
        event: files::Event,
        now_us: u64,
    ) -> Vec<Effect> {
        if crate::px4_metadata::ours(&event) {
            return self.metadata_read(key, event, now_us);
        }
        // A camera's definition file that its autopilot keeps (S411).
        if crate::camera_file::ours(&event) {
            let Some(component) = self.vehicles.get(key).map(|v| v.autopilot_component) else {
                return Vec::new();
            };
            let heard = (key.0.clone(), key.1.clone(), key.2, component);
            return self.camera_file_event(&heard, event, now_us);
        }
        let ardupilot = !self.is_px4(key);
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let vehicle_id = vehicle.observation.id.clone();
        match event {
            files::Event::Parameters(Ok(all)) => {
                vehicle.params_by_file = ardupilot;
                vehicle.rc_input.downloaded(all.iter().map(|(p, _)| p));
                let defaults = all
                    .iter()
                    .filter_map(|(param, default)| default.map(|d| (param.name.clone(), d)))
                    .collect();
                vec![Effect::Parameters {
                    vehicle_id,
                    result: Ok(all.into_iter().map(|(param, _)| param).collect()),
                    defaults,
                }]
            }
            // No FTP, or no parameter file: the list.
            files::Event::Parameters(Err(_)) => self.parameters_by_list(key, now_us),
            files::Event::ParamsWritten { writes, read_back } => {
                self.params_written(key, writes, read_back, now_us)
            }
            event => vec![Effect::File { vehicle_id, event }],
        }
    }

    /// Where PX4's autopilot keeps its general metadata (ADR-0021 P12).
    fn component_metadata(
        &mut self,
        key: &(String, String, u8),
        component_id: u8,
        uri: &str,
        now_us: u64,
    ) -> Vec<Effect> {
        let px4 = self.is_px4(key);
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        if !px4 || component_id != vehicle.autopilot_component {
            return Vec::new();
        }
        let next = vehicle.px4_metadata.located(uri);
        self.metadata_next(key, next, now_us)
    }

    /// The session's own read of PX4's metadata, going on.
    fn metadata_read(
        &mut self,
        key: &(String, String, u8),
        event: files::Event,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let next = match event {
            files::Event::Data { bytes, .. } if !vehicle.px4_metadata.data(&bytes) => {
                let output = vehicle.ftp.cancel(crate::px4_metadata::READ_ID, now_us);
                let next = vehicle.px4_metadata.done(Err("they are too large".into()));
                let mut effects = self.ftp_output(key, output, now_us);
                effects.extend(self.metadata_next(key, next, now_us));
                return effects;
            }
            files::Event::Done { result, .. } => vehicle
                .px4_metadata
                .done(result.map_err(|failure| failure.to_string())),
            _ => crate::px4_metadata::Next::Nothing,
        };
        self.metadata_next(key, next, now_us)
    }

    fn metadata_next(
        &mut self,
        key: &(String, String, u8),
        next: crate::px4_metadata::Next,
        now_us: u64,
    ) -> Vec<Effect> {
        use crate::px4_metadata::{COMPONENT_METADATA, Next, READ_ID};
        let gcs = self.config.gcs_system_id;
        let sequence = self.next_sequence();
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        match next {
            Next::Ask => vec![Effect::Send {
                link_id: vehicle.observation.link_id.clone(),
                peer: vehicle.observation.peer.clone(),
                bytes: crate::sim::request_message_frame(
                    gcs,
                    vehicle.observation.system_id,
                    vehicle.autopilot_component,
                    sequence,
                    COMPONENT_METADATA,
                    0.0,
                ),
            }],
            Next::Read(path) => {
                let output = vehicle
                    .ftp
                    .file(READ_ID, files::Op::Read { path, from: 0 }, now_us);
                self.ftp_output(key, output, now_us)
            }
            Next::Said(result) => vec![Effect::ParameterMetadata {
                vehicle_id: vehicle.observation.id.clone(),
                result,
            }],
            Next::Nothing => Vec::new(),
        }
    }

    /// Parameters written as one file, confirmed by reading the file back:
    /// each write is answered by the value read back. Any the read-back
    /// could not confirm go again by `PARAM_SET`, which ArduPilot answers
    /// one by one (ADR-0027 F13).
    fn params_written(
        &mut self,
        key: &(String, String, u8),
        writes: Vec<(String, Param)>,
        read_back: Result<Vec<crate::transfers::WithDefault>, String>,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let vehicle_id = vehicle.observation.id.clone();
        let Ok(all) = read_back else {
            vehicle.params_by_file = false;
            return writes
                .into_iter()
                .flat_map(|(order_id, param)| self.write_by_message(key, order_id, param, now_us))
                .collect();
        };
        vehicle.rc_input.downloaded(all.iter().map(|(p, _)| p));
        let held: BTreeMap<&str, &Param> = all.iter().map(|(p, _)| (p.name.as_str(), p)).collect();
        let mut effects = Vec::new();
        let mut again = Vec::new();
        for (order_id, param) in writes {
            match held.get(param.name.as_str()) {
                Some(now) if same_value(f64::from(now.value), f64::from(param.value)) => {
                    effects.push(Effect::ParamWritten {
                        order_id,
                        result: Ok((*now).clone()),
                        attempts: 1,
                    });
                }
                Some(_) => again.push((order_id, param)),
                None => effects.push(Effect::ParamWritten {
                    order_id,
                    result: Err(Failure::Rejected(format!(
                        "the vehicle has no parameter {}",
                        param.name
                    ))),
                    attempts: 1,
                }),
            }
        }
        // Everything else it holds, with the defaults: other parameters
        // can change with the ones written.
        let defaults = all
            .iter()
            .filter_map(|(param, default)| default.map(|d| (param.name.clone(), d)))
            .collect();
        effects.push(Effect::Parameters {
            vehicle_id,
            result: Ok(all.into_iter().map(|(param, _)| param).collect()),
            defaults,
        });
        for (order_id, param) in again {
            effects.extend(self.write_by_message(key, order_id, param, now_us));
        }
        effects
    }

    /// Writes waiting since the last tick: one file when there are enough
    /// of them, `PARAM_SET` each otherwise.
    fn flush_batch(&mut self, key: &(String, String, u8), now_us: u64) -> Vec<Effect> {
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let batch = std::mem::take(&mut vehicle.batch);
        if batch.len() >= PARAM_FILE_WRITES && vehicle.params_by_file {
            let output = vehicle.ftp.write_parameters(batch, now_us);
            return self.ftp_output(key, output, now_us);
        }
        batch
            .into_iter()
            .flat_map(|(order_id, param)| self.write_by_message(key, order_id, param, now_us))
            .collect()
    }

    /// `PARAM_SET`, sent until the vehicle reports the parameter back.
    fn write_by_message(
        &mut self,
        key: &(String, String, u8),
        order_id: String,
        param: Param,
        now_us: u64,
    ) -> Vec<Effect> {
        let (write, outs) = ParamWrite::start(order_id, param, now_us);
        let mut effects = Vec::new();
        if let Some(vehicle) = self.vehicles.get_mut(key) {
            // A newer write of the same parameter replaces the older, whose
            // caller is answered now rather than left waiting (UXD-383).
            vehicle.writes.retain(|w| {
                if w.protocol.param.name != write.param.name {
                    return true;
                }
                effects.push(Effect::ParamWritten {
                    order_id: w.protocol.order_id.clone(),
                    result: Err(Failure::NotSent(REPLACED_WRITE.into())),
                    attempts: w.protocol.attempts(),
                });
                false
            });
            vehicle.writes.push(PendingTransfer::new(write, now_us));
        }
        effects.extend(self.outgoing(key, outs));
        effects
    }

    /// Sets a parameter, answered by `ParamWritten` with what the vehicle
    /// reports back. `by_file`: with the others asked for before the next
    /// tick, as one parameter file when there are enough (S121).
    pub fn set_parameter(
        &mut self,
        order_id: &str,
        vehicle_id: &str,
        param: Param,
        by_file: bool,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![Effect::ParamWritten {
                order_id: order_id.to_owned(),
                result: Err(Failure::NotSent(
                    "this vehicle has no address in this session".into(),
                )),
                attempts: 0,
            }];
        };
        // Asked for by file, on a vehicle that takes parameters that way, a
        // write waits for the next tick (a tenth of a second), so writes
        // made together go together: as one file when there are enough
        // (ADR-0027 F13). Others go at once.
        if let Some(vehicle) = self.vehicles.get_mut(&key)
            && by_file
            && vehicle.params_by_file
        {
            // A newer queued write of the same parameter replaces the
            // older, whose caller is answered now (UXD-383).
            let mut replaced = Vec::new();
            vehicle.batch.retain(|(queued_order, queued)| {
                if queued.name != param.name {
                    return true;
                }
                replaced.push(Effect::ParamWritten {
                    order_id: queued_order.clone(),
                    result: Err(Failure::NotSent(REPLACED_WRITE.into())),
                    attempts: 0,
                });
                false
            });
            vehicle.batch.push((order_id.to_owned(), param));
            return replaced;
        }
        self.write_by_message(&key, order_id.to_owned(), param, now_us)
    }

    /// Starts downloading the mission.
    pub fn download_mission(&mut self, vehicle_id: &str, now_us: u64) -> Vec<Effect> {
        self.download_mission_part(vehicle_id, 0, now_us)
    }

    /// Starts downloading one kind (S128): 0 the mission, 1 the fence, 2
    /// rally points; ends in `Mission` or `MissionPart`.
    pub fn download_mission_part(
        &mut self,
        vehicle_id: &str,
        kind: u8,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return vec![part_effect(
                vehicle_id.to_owned(),
                kind,
                Err(Failure::NotSent(
                    "this vehicle has no address in this session".into(),
                )),
            )];
        };
        let busy = self
            .vehicles
            .get(&key)
            .is_some_and(|v| v.mission_upload.is_some());
        if busy {
            return vec![part_effect(
                vehicle_id.to_owned(),
                kind,
                Err(Failure::NotSent("an upload is in progress".into())),
            )];
        }
        let (download, outs) = MissionDownload::start_kind(now_us, kind);
        if let Some(vehicle) = self.vehicles.get_mut(&key) {
            vehicle.mission_download = Some(PendingTransfer::new(download, now_us));
        }
        self.outgoing(&key, outs)
    }

    /// Uploads a mission, answered by `MissionUploaded`.
    pub fn upload_mission(
        &mut self,
        order_id: &str,
        vehicle_id: &str,
        items: Vec<crate::decode::MissionItemInt>,
        now_us: u64,
    ) -> Vec<Effect> {
        self.upload_mission_part(order_id, vehicle_id, items, 0, now_us)
    }

    /// Uploads one kind (S128): 0 the mission, 1 the fence, 2 rally points;
    /// answered by `MissionUploaded`.
    pub fn upload_mission_part(
        &mut self,
        order_id: &str,
        vehicle_id: &str,
        items: Vec<crate::decode::MissionItemInt>,
        kind: u8,
        now_us: u64,
    ) -> Vec<Effect> {
        let not_sent = |why: &str| {
            vec![Effect::MissionUploaded {
                order_id: order_id.to_owned(),
                result: Err(Failure::NotSent(why.to_owned())),
            }]
        };
        let Some(key) = self.find(vehicle_id) else {
            return not_sent("this vehicle has no address in this session");
        };
        let busy = self
            .vehicles
            .get(&key)
            .is_some_and(|v| v.mission_upload.is_some() || v.mission_download.is_some());
        if busy {
            return not_sent("another mission transfer is in progress");
        }
        let (upload, outs) = MissionUpload::start_kind(order_id.to_owned(), items, now_us, kind);
        if let Some(vehicle) = self.vehicles.get_mut(&key) {
            vehicle.mission_upload = Some(PendingTransfer::new(upload, now_us));
        }
        self.outgoing(&key, outs)
    }

    /// Stops a transfer (S127). A mission transfer is ended with the
    /// protocol's cancel (`MAV_MISSION_OPERATION_CANCELLED`); a parameter
    /// download stops asking and keeps nothing. Ends as the transfer
    /// would, with a `Rejected("cancelled")`.
    pub fn cancel_transfer(&mut self, vehicle_id: &str, transfer: TransferKind) -> Vec<Effect> {
        const CANCELLED: u8 = 15;
        let Some(key) = self.find(vehicle_id) else {
            return Vec::new();
        };
        let Some(vehicle) = self.vehicles.get_mut(&key) else {
            return Vec::new();
        };
        let cancelled = || Failure::Rejected("cancelled".into());
        let vehicle_id = vehicle.observation.id.clone();
        match transfer {
            TransferKind::Parameters => {
                if vehicle.params.take().is_none() {
                    return Vec::new();
                }
                vec![Effect::Parameters {
                    vehicle_id,
                    result: Err(cancelled()),
                    defaults: BTreeMap::new(),
                }]
            }
            TransferKind::MissionDownload => {
                let Some(download) = vehicle.mission_download.take() else {
                    return Vec::new();
                };
                let kind = download.protocol.kind;
                let mut effects = self.outgoing(&key, vec![Out::MissionAck(CANCELLED, kind)]);
                effects.push(part_effect(vehicle_id, kind, Err(cancelled())));
                effects
            }
            TransferKind::MissionUpload => {
                let Some(upload) = vehicle.mission_upload.take() else {
                    return Vec::new();
                };
                vehicle.after_upload = AfterUpload::Ended;
                let kind = upload.protocol.kind;
                let mut effects = self.outgoing(&key, vec![Out::MissionAck(CANCELLED, kind)]);
                effects.push(Effect::MissionUploaded {
                    order_id: upload.protocol.order_id,
                    result: Err(cancelled()),
                });
                effects
            }
        }
    }

    /// Remember the fused position and home's altitude above mean sea
    /// level, from the vehicle's altitudes above sea level and above home.
    fn note_home(&mut self, key: &(String, String, u8), message: &Message, now_us: u64) {
        if let Message::GlobalPositionInt {
            alt,
            relative_alt,
            lat,
            lon,
            ..
        } = *message
            && let Some(vehicle) = self.vehicles.get_mut(key)
        {
            #[allow(clippy::cast_precision_loss, reason = "millimetres")]
            let home_m = (i64::from(alt) - i64::from(relative_alt)) as f32 / 1000.0;
            vehicle.home_amsl_m = Some(home_m);
            if (-900_000_000..=900_000_000).contains(&lat)
                && (-1_800_000_000..=1_800_000_000).contains(&lon)
                && (lat != 0 || lon != 0)
            {
                vehicle.position = Some((f64::from(lat) / 1e7, f64::from(lon) / 1e7, now_us));
            }
        }
    }

    /// Whether the vehicle at this address runs PX4, which encodes
    /// parameters by their bits.
    fn is_px4(&self, key: &(String, String, u8)) -> bool {
        self.vehicles
            .get(key)
            .is_some_and(|v| v.observation.autopilot.eq_ignore_ascii_case("px4"))
    }

    fn param_value(
        &mut self,
        key: &(String, String, u8),
        param: Param,
        count: u16,
        index: u16,
        now_us: u64,
    ) -> Vec<Effect> {
        let station = self.station_heard(now_us);
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let vehicle_id = vehicle.observation.id.clone();
        vehicle.rc_input.note(&param);
        let mut effects = Vec::new();
        if let Some(position) = vehicle
            .writes
            .iter()
            .position(|w| w.protocol.param.name == param.name && w.accepts(now_us))
        {
            let write = vehicle.writes.remove(position);
            effects.push(Effect::ParamWritten {
                order_id: write.protocol.order_id.clone(),
                result: Ok(param.clone()),
                attempts: write.protocol.attempts(),
            });
        }
        let starting = vehicle.px4_starting(now_us);
        if let Some(download) = vehicle.params.as_mut() {
            if !download.accepts(now_us) {
                return effects;
            }
            let all = download
                .protocol
                .value(param.clone(), count, index, now_us, starting);
            if let Some(all) = all {
                vehicle.params = None;
                vehicle.rc_input.downloaded(all.iter());
                effects.push(Effect::Parameters {
                    vehicle_id,
                    result: Ok(all),
                    defaults: BTreeMap::new(),
                });
            } else if index != u16::MAX {
                let (received, total) = download.protocol.progress();
                effects.push(Effect::Progress {
                    vehicle_id,
                    transfer: TransferKind::Parameters,
                    done: as_u32(received),
                    total: total.map(u32::from),
                    attempt: download.protocol.attempt(),
                });
            }
            // Listed values wait for the end of the download; a single
            // one (a change) is reported now as well.
            if index != u16::MAX {
                return effects;
            }
        }
        effects.push(Effect::ParamValue {
            vehicle_id: vehicle.observation.id.clone(),
            param,
            station,
        });
        effects
    }

    fn downloading(
        &mut self,
        key: &(String, String, u8),
    ) -> Option<&mut PendingTransfer<MissionDownload>> {
        self.vehicles.get_mut(key)?.mission_download.as_mut()
    }

    fn uploading(
        &mut self,
        key: &(String, String, u8),
    ) -> Option<&mut PendingTransfer<MissionUpload>> {
        self.vehicles.get_mut(key)?.mission_upload.as_mut()
    }

    fn download_step(
        &mut self,
        key: &(String, String, u8),
        step: Option<Step<Vec<crate::decode::MissionItemInt>>>,
    ) -> Vec<Effect> {
        let Some(step) = step else {
            return Vec::new();
        };
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let vehicle_id = vehicle.observation.id.clone();
        match step {
            Step::Send(outs) => {
                let progress = vehicle
                    .mission_download
                    .as_ref()
                    .filter(|_| !outs.is_empty())
                    .map(|download| download.protocol.progress());
                let mut effects = self.outgoing(key, outs);
                if let Some((received, total, attempt)) = progress {
                    effects.push(Effect::Progress {
                        vehicle_id,
                        transfer: TransferKind::MissionDownload,
                        done: as_u32(received),
                        total: total.map(u32::from),
                        attempt,
                    });
                }
                effects
            }
            Step::Done(items) => {
                let kind = vehicle
                    .mission_download
                    .take()
                    .map_or(0, |d| d.protocol.kind);
                let mut effects = self.outgoing(key, vec![Out::MissionAck(0, kind)]);
                effects.push(part_effect(vehicle_id, kind, Ok(items)));
                effects
            }
            Step::Failed(failure) => {
                let kind = vehicle
                    .mission_download
                    .take()
                    .map_or(0, |d| d.protocol.kind);
                vec![part_effect(vehicle_id, kind, Err(failure))]
            }
        }
    }

    fn upload_step(&mut self, key: &(String, String, u8), step: Option<Step<()>>) -> Vec<Effect> {
        let Some(step) = step else {
            return Vec::new();
        };
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        match step {
            Step::Send(outs) => {
                let vehicle_id = vehicle.observation.id.clone();
                let progress = vehicle
                    .mission_upload
                    .as_ref()
                    .filter(|_| !outs.is_empty())
                    .map(|upload| upload.protocol.progress());
                let mut effects = self.outgoing(key, outs);
                if let Some((sent, total, attempt)) = progress {
                    effects.push(Effect::Progress {
                        vehicle_id,
                        transfer: TransferKind::MissionUpload,
                        done: as_u32(sent),
                        total: Some(as_u32(total)),
                        attempt,
                    });
                }
                effects
            }
            Step::Done(()) | Step::Failed(_) => {
                let result = match step {
                    Step::Failed(failure) => Err(failure),
                    _ => Ok(()),
                };
                vehicle.after_upload = AfterUpload::Ended;
                vehicle
                    .mission_upload
                    .take()
                    .map(|upload| Effect::MissionUploaded {
                        order_id: upload.protocol.order_id,
                        result,
                    })
                    .into_iter()
                    .collect()
            }
        }
    }

    /// Tracks the boot instant from `time_boot_ms`. A later instant means
    /// the autopilot restarted (ADR-0004 reboot detection): the whole
    /// stream table is sent again and the caller told, and transfers in
    /// flight are abandoned.
    fn boot_time(
        &mut self,
        key: &(String, String, u8),
        time_boot_ms: u32,
        now_us: u64,
    ) -> Vec<Effect> {
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        let estimate = now_us.saturating_sub(u64::from(time_boot_ms) * 1000);
        if vehicle.observation.uid.is_none()
            && self.lost.get(key).is_some_and(|lost| {
                time_boot_ms.saturating_add(REORDERING_MS) >= lost.last_time_boot_ms
                    && lost
                        .boot_instant_us
                        .is_some_and(|known| estimate.abs_diff(known) <= REBOOT_TOLERANCE_US)
            })
        {
            return self.heard_again(key, now_us);
        }
        // Back by more than reordering explains: it restarted, however soon
        // after its last boot.
        let went_back = time_boot_ms.saturating_add(REORDERING_MS) < vehicle.last_time_boot_ms;
        // Its time since boot carrying on from where it was, however long
        // since it was last heard: it was paused, not restarted. A simulator
        // stops while the computer sleeps, or while its browser tab is in
        // the background, and the computer's clock does not (maintainer,
        // 2026-10-03: noise on waking). A restart that happened to come back
        // within seconds of its old time since boot is taken for one too.
        let carried_on =
            !went_back && time_boot_ms.saturating_sub(vehicle.last_time_boot_ms) < PAUSE_SLACK_MS;
        let restarted = vehicle.boot_instant_us.is_some_and(|known| {
            went_back || (estimate > known + REBOOT_TOLERANCE_US && !carried_on)
        });
        // On for longer than delay explains: it is not the one known here.
        let longer_on = vehicle
            .boot_instant_us
            .is_some_and(|known| estimate + REBOOT_TOLERANCE_US < known);
        if restarted || longer_on {
            self.question(key, now_us);
        }
        let Some(vehicle) = self.vehicles.get_mut(key) else {
            return Vec::new();
        };
        vehicle.last_time_boot_ms = time_boot_ms;
        match vehicle.boot_instant_us {
            None => {
                vehicle.boot_instant_us = Some(estimate);
                Vec::new()
            }
            // Delay only makes an estimate later, so the earliest is best.
            Some(known) if estimate < known && !restarted => {
                vehicle.boot_instant_us = Some(estimate);
                Vec::new()
            }
            // Paused: its boot moves on by the pause.
            Some(known) if estimate > known + REBOOT_TOLERANCE_US && !restarted => {
                vehicle.boot_instant_us = Some(estimate);
                Vec::new()
            }
            Some(_) if restarted => {
                vehicle.boot_instant_us = Some(estimate);
                vehicle.position = None;
                vehicle.heading = None;
                vehicle.params = None;
                vehicle.rc_input = crate::rc_input::RcInput::default();
                vehicle.rc_overridden = [false; 18];
                vehicle.manual_sent = None;
                let lost_files = vehicle.ftp.restarted();
                vehicle.mission_download = None;
                // Read again after a restart anyway: what it reports now is
                // a new baseline.
                vehicle.plan_ids = None;
                vehicle.after_upload = AfterUpload::Watching;
                // Its events count again from the start, and its metadata
                // may be another firmware's.
                vehicle.px4_events = crate::px4_events::Events::default();
                vehicle.px4_metadata = crate::px4_metadata::Metadata::default();
                for stream in vehicle.streams.values_mut() {
                    *stream = Stream::default();
                }
                vehicle.online_since_us = now_us;
                let mut effects = Vec::new();
                if let Some(upload) = vehicle.mission_upload.take() {
                    effects.push(Effect::MissionUploaded {
                        order_id: upload.protocol.order_id,
                        result: Err(Failure::Rejected("the vehicle restarted".into())),
                    });
                }
                let vehicle_id = vehicle.observation.id.clone();
                for event in lost_files {
                    match event {
                        // Sent again by PARAM_SET once the tick comes.
                        files::Event::ParamsWritten { writes, .. } => vehicle.batch.extend(writes),
                        event if crate::px4_metadata::ours(&event) => {}
                        event => effects.push(Effect::File {
                            vehicle_id: vehicle_id.clone(),
                            event,
                        }),
                    }
                }
                if vehicle.boot_announced {
                    effects.push(Effect::Booted {
                        vehicle_id: vehicle.observation.id.clone(),
                        boot_instant_us: estimate,
                        restarted: true,
                    });
                }
                effects.extend(self.ask_streams(key));
                effects
            }
            Some(_) => Vec::new(),
        }
    }

    /// Asks the vehicle at `key` for its whole stream table, which it
    /// forgot as it restarted.
    fn ask_streams(&mut self, key: &(String, String, u8)) -> Vec<Effect> {
        let gcs = self.config.gcs_system_id;
        let Some(vehicle) = self.vehicles.get(key) else {
            return Vec::new();
        };
        let (link_id, peer, system_id) = key;
        let component = vehicle.autopilot_component;
        let rates: Vec<_> = stream_rates(
            &vehicle.observation.autopilot,
            &vehicle.observation.vehicle_type,
        )
        .collect();
        rates
            .into_iter()
            .map(|(message_id, interval_us)| Effect::Send {
                link_id: link_id.clone(),
                peer: peer.clone(),
                bytes: set_message_interval_frame(
                    gcs,
                    *system_id,
                    component,
                    self.next_sequence(),
                    message_id,
                    interval_us,
                ),
            })
            .collect()
    }

    /// The protocols' timeouts, and the first announcement of each
    /// vehicle's boot once it has its lasting id.
    fn tick_transfers(&mut self, now_us: u64) -> Vec<Effect> {
        let timing = self.config.transfers;
        let attempts = self.config.version_attempts;
        let keys: Vec<(String, String, u8)> = self.vehicles.keys().cloned().collect();
        let mut effects = Vec::new();
        for key in keys {
            let Some(vehicle) = self.vehicles.get_mut(&key) else {
                continue;
            };
            let vehicle_id = vehicle.observation.id.clone();
            let identified =
                vehicle.observation.uid.is_some() || vehicle.version_requests >= attempts;
            if !vehicle.boot_announced
                && identified
                && let Some(boot_instant_us) = vehicle.boot_instant_us
            {
                vehicle.boot_announced = true;
                effects.push(Effect::Booted {
                    vehicle_id: vehicle_id.clone(),
                    boot_instant_us,
                    restarted: false,
                });
            }
            let metadata = (identified && vehicle.observation.autopilot == "Px4")
                .then(|| vehicle.px4_metadata.tick(now_us));
            let mut outs = Vec::new();
            let ftp = vehicle.ftp.tick(now_us, &timing);
            let batched = !vehicle.batch.is_empty();
            let starting = vehicle.px4_starting(now_us);
            if let Some(download) = vehicle.params.as_mut() {
                match download.protocol.tick(now_us, &timing, starting) {
                    Step::Send(more) => {
                        if !more.is_empty() {
                            let (received, total) = download.protocol.progress();
                            effects.push(Effect::Progress {
                                vehicle_id: vehicle_id.clone(),
                                transfer: TransferKind::Parameters,
                                done: as_u32(received),
                                total: total.map(u32::from),
                                attempt: download.protocol.attempt(),
                            });
                        }
                        outs.extend(more);
                    }
                    Step::Done(_) => {}
                    Step::Failed(failure) => {
                        vehicle.params = None;
                        effects.push(Effect::Parameters {
                            vehicle_id: vehicle_id.clone(),
                            result: Err(failure),
                            defaults: BTreeMap::new(),
                        });
                    }
                }
            }
            let mut index = 0;
            while index < vehicle.writes.len() {
                match vehicle.writes[index].protocol.tick(now_us, &timing) {
                    Step::Send(more) => {
                        outs.extend(more);
                        index += 1;
                    }
                    Step::Done(()) | Step::Failed(_) => {
                        let write = vehicle.writes.remove(index);
                        effects.push(Effect::ParamWritten {
                            order_id: write.protocol.order_id.clone(),
                            result: Err(Failure::Timeout),
                            attempts: write.protocol.attempts(),
                        });
                    }
                }
            }
            effects.extend(self.outgoing(&key, outs));
            effects.extend(self.ftp_output(&key, ftp, now_us));
            if batched {
                effects.extend(self.flush_batch(&key, now_us));
            }
            let step = self
                .downloading(&key)
                .map(|d| d.protocol.tick(now_us, &timing));
            effects.extend(self.download_step(&key, step));
            let step = self
                .uploading(&key)
                .map(|u| u.protocol.tick(now_us, &timing));
            effects.extend(self.upload_step(&key, step));
            if let Some(next) = metadata {
                effects.extend(self.metadata_next(&key, next, now_us));
            }
        }
        effects
    }

    /// Normalized pilot inputs to the vehicle's current address. ArduPilot
    /// aircraft, Rover and Blimp use calibrated RC overrides; PX4 and Sub
    /// retain their firmware's `MANUAL_CONTROL` semantics.
    pub fn manual_control(&mut self, vehicle_id: &str, sticks: [i16; 4]) -> Vec<Effect> {
        self.pilot_control(vehicle_id, sticks, &[])
    }

    pub fn pilot_control(
        &mut self,
        vehicle_id: &str,
        sticks: [i16; 4],
        auxiliary: &[(u8, i16)],
    ) -> Vec<Effect> {
        self.pilot_control_with_method(
            vehicle_id,
            sticks,
            auxiliary,
            uxduck_core::domain::settings::PilotInputMethod::Automatic,
            0,
        )
    }

    /// As `pilot_control`, by the chosen method, with `MANUAL_CONTROL`
    /// button bits (`buttons` 0 to 15, then `buttons2`). Buttons go only
    /// in `MANUAL_CONTROL`: none is sent where RC overrides carry the input.
    pub fn pilot_control_with_method(
        &mut self,
        vehicle_id: &str,
        sticks: [i16; 4],
        auxiliary: &[(u8, i16)],
        method: uxduck_core::domain::settings::PilotInputMethod,
        buttons: u32,
    ) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return Vec::new();
        };
        let vehicle = &self.vehicles[&key];
        let family = crate::modes::Family::for_vehicle(
            &vehicle.observation.autopilot,
            &vehicle.observation.vehicle_type,
        );
        if method == uxduck_core::domain::settings::PilotInputMethod::ManualControl
            && family == Some(crate::modes::Family::Blimp)
        {
            return self.release_control(vehicle_id);
        }
        let channels = match (method.effective(family), family) {
            (uxduck_core::domain::settings::PilotInputMethod::RcChannelsOverride, Some(family)) => {
                if !vehicle.rc_input.ready() {
                    // Persisted engine parameters can be current after a daemon
                    // restart while this new wire session has no calibration.
                    if !vehicle.ftp.reading_parameters() && vehicle.params.is_none() {
                        let now_us = vehicle.observation.last_heartbeat_us;
                        return self.download_parameters(vehicle_id, now_us);
                    }
                    return Vec::new();
                }
                let Some(channels) = vehicle.rc_input.channels(family, sticks, auxiliary) else {
                    return self.release_control(vehicle_id);
                };
                Some(channels)
            }
            (uxduck_core::domain::settings::PilotInputMethod::RcChannelsOverride, None) => {
                return self.release_control(vehicle_id);
            }
            _ if !auxiliary.is_empty() => return Vec::new(),
            _ => None,
        };
        // ArduRover turns `MANUAL_CONTROL`'s z into its throttle channel's
        // PWM across min to max and stops at that channel's trim: without
        // the calibration nothing is sent, as with RC overrides, and none
        // is assumed.
        let rover_z = if channels.is_none() && family == Some(crate::modes::Family::Rover) {
            if !vehicle.rc_input.ready() {
                if !vehicle.ftp.reading_parameters() && vehicle.params.is_none() {
                    let now_us = vehicle.observation.last_heartbeat_us;
                    return self.download_parameters(vehicle_id, now_us);
                }
                return Vec::new();
            }
            let Some(z) = vehicle.rc_input.rover_manual_z(sticks[2]) else {
                return self.release_control(vehicle_id);
            };
            Some(z)
        } else {
            None
        };
        let component = vehicle.autopilot_component;
        let Some(vehicle) = self.vehicles.get_mut(&key) else {
            return Vec::new();
        };
        if let Some(channels) = channels.filter(|_| family != Some(crate::modes::Family::Px4)) {
            for (active, value) in vehicle.rc_overridden.iter_mut().zip(channels) {
                *active |= value != u16::MAX;
            }
        }
        let sticks = match rover_z {
            Some(z) => [sticks[0], sticks[1], z, sticks[3]],
            None => sticks,
        };
        if channels.is_none() {
            vehicle.manual_sent = Some((sticks, buttons));
        }
        let sequence = self.next_sequence();
        let (link_id, peer, system_id) = key;
        let bytes = if let Some(channels) = channels {
            crate::sim::rc_override_frame(
                self.config.gcs_system_id,
                system_id,
                component,
                sequence,
                channels,
            )
        } else {
            crate::sim::manual_control_frame(
                self.config.gcs_system_id,
                system_id,
                sequence,
                sticks,
                buttons,
            )
        };
        vec![Effect::Send {
            link_id,
            peer,
            bytes,
        }]
    }

    /// Return only channels UXDuck has overridden to the receiver on release,
    /// unplug or target change. Extension channels use a different sentinel.
    /// A `MANUAL_CONTROL` sent with buttons held is followed by one with the
    /// same sticks and none, so a held gripper stops while the link lasts.
    pub fn release_control(&mut self, vehicle_id: &str) -> Vec<Effect> {
        let Some(key) = self.find(vehicle_id) else {
            return Vec::new();
        };
        let Some(vehicle) = self.vehicles.get_mut(&key) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        if let Some((sticks, buttons)) = vehicle.manual_sent.take()
            && buttons != 0
        {
            let (link_id, peer, system_id) = key.clone();
            let sequence = self.next_sequence();
            effects.push(Effect::Send {
                link_id,
                peer,
                bytes: crate::sim::manual_control_frame(
                    self.config.gcs_system_id,
                    system_id,
                    sequence,
                    sticks,
                    0,
                ),
            });
        }
        let Some(vehicle) = self.vehicles.get_mut(&key) else {
            return effects;
        };
        if !vehicle.rc_overridden.iter().any(|active| *active) {
            return effects;
        }
        let mut channels = [u16::MAX; 18];
        for (index, active) in vehicle.rc_overridden.iter_mut().enumerate() {
            if *active {
                channels[index] = if index < 8 { 0 } else { u16::MAX - 1 };
            }
            *active = false;
        }
        let component = vehicle.autopilot_component;
        let sequence = self.next_sequence();
        let (link_id, peer, system_id) = key;
        effects.push(Effect::Send {
            link_id,
            peer,
            bytes: crate::sim::rc_override_frame(
                self.config.gcs_system_id,
                system_id,
                component,
                sequence,
                channels,
            ),
        });
        effects
    }

    /// A frame for a vehicle's current address, made with the next sequence
    /// number: a plugin's message by name (S54). `make` gets the vehicle's
    /// system id and the sequence. Nothing if it has no address.
    pub fn send_to(
        &mut self,
        vehicle_id: &str,
        make: impl FnOnce(u8, u8) -> Vec<u8>,
    ) -> Vec<Effect> {
        let Some((link_id, peer, system_id)) = self.find(vehicle_id) else {
            return Vec::new();
        };
        let sequence = self.next_sequence();
        vec![Effect::Send {
            link_id,
            peer,
            bytes: make(system_id, sequence),
        }]
    }

    /// A health probe has an explicit route and must never look up the VID again.
    pub fn send_address(
        &mut self,
        address: &(String, String, u8),
        make: impl FnOnce(u8, u8) -> Vec<u8>,
    ) -> Vec<Effect> {
        let sequence = self.next_sequence();
        vec![Effect::Send {
            link_id: address.0.clone(),
            peer: address.1.clone(),
            bytes: make(address.2, sequence),
        }]
    }

    /// The VID of the vehicle at this address, if one is known. One that has
    /// still to say which it is, where another was, is not.
    #[must_use]
    pub fn vehicle_at(&self, link_id: &str, peer: &str, system_id: u8) -> Option<&str> {
        self.vehicles
            .get(&(link_id.to_owned(), peer.to_owned(), system_id))
            .filter(|v| v.unplaced.is_none())
            .map(|v| v.observation.id.as_str())
    }

    /// The VID of the vehicle a frame from this sender belongs to: the one
    /// at its address, or, for an onboard computer that sends from an
    /// address of its own, the one vehicle on its link with its system id
    /// (S295, S356).
    #[must_use]
    pub fn vehicle_of(
        &self,
        link_id: &str,
        peer: &str,
        system_id: u8,
        component_id: u8,
    ) -> Option<&str> {
        let address = (link_id.to_owned(), peer.to_owned(), system_id);
        let at_vehicle = self.companion_address(&address, component_id);
        self.vehicles
            .get(at_vehicle.as_ref().unwrap_or(&address))
            .filter(|v| v.unplaced.is_none())
            .map(|v| v.observation.id.as_str())
    }

    /// The system id and VID of each vehicle at this link and peer.
    pub fn vehicles_at_peer<'a>(
        &'a self,
        link_id: &str,
        peer: &str,
    ) -> impl Iterator<Item = (u8, &'a str)> + 'a {
        let (link_id, peer) = (link_id.to_owned(), peer.to_owned());
        self.vehicles
            .range((link_id.clone(), peer.clone(), 0)..=(link_id, peer, u8::MAX))
            .filter(|(_, v)| v.unplaced.is_none())
            .map(|((_, _, system_id), v)| (*system_id, v.observation.id.as_str()))
    }

    /// Each known vehicle's address (link, peer and system id) and its VID.
    pub fn addresses(&self) -> impl Iterator<Item = (&(String, String, u8), &str)> {
        self.vehicles
            .iter()
            .filter(|(_, v)| v.unplaced.is_none())
            .map(|(address, v)| (address, v.observation.id.as_str()))
    }

    /// Where each vehicle is reached now, for traffic to it.
    #[must_use]
    pub fn all_routes(&self) -> Vec<crate::router::VehicleRoute> {
        self.vehicles
            .values()
            .map(|v| crate::router::VehicleRoute {
                vehicle_id: v.observation.id.clone(),
                link_id: v.observation.link_id.clone(),
                peer: v.observation.peer.clone(),
            })
            .collect()
    }

    /// The router forwards a vehicle-directed frame to only one selected path.
    #[must_use]
    pub fn routes(&self) -> Vec<crate::router::VehicleRoute> {
        self.routing
            .command
            .iter()
            .map(|(id, key)| crate::router::VehicleRoute {
                vehicle_id: id.clone(),
                link_id: key.0.clone(),
                peer: key.1.clone(),
            })
            .collect()
    }

    /// Whether `tick` has work: pending telemetry, a vehicle not yet offline,
    /// or a command or transfer in flight. With none, the data plane stops its
    /// timer, so an idle daemon does not wake (S24). Peers expire at the next tick
    /// whenever that is, which only matters once frames arrive again.
    #[must_use]
    pub fn needs_tick(&self) -> bool {
        !self.commands.is_empty()
            || !self.terrain.is_empty()
            || !self.terrain_checks.is_empty()
            || !self.log_lists.is_empty()
            // A camera or a gimbal heard is found gone only as time goes on.
            || self.cameras.any_heard()
            || self.gimbals.any_heard()
            || self.camera_params.waiting()
            || self.camera_files.any()
            || self.vehicles.values().any(|v| {
                v.observation.presence != Presence::Offline
                    || !v.pending.items.is_empty()
                    || !v.pending.positions.is_empty()
                    || v.params.is_some()
                    || v.ftp.busy()
                    || !v.batch.is_empty()
                    || !v.writes.is_empty()
                    || v.mission_download.is_some()
                    || v.mission_upload.is_some()
            })
    }

    /// Whether any vehicle is online (the wake lock).
    #[must_use]
    pub fn any_online(&self) -> bool {
        self.vehicles
            .values()
            .any(|v| v.observation.presence == Presence::Online)
    }

    /// Forgets every vehicle on a link that closed, but for which identified
    /// one was at which address: the link may only be turned off, and the
    /// vehicle heard on it again. A simulator's starts afresh.
    pub fn close_link(&mut self, link_id: &str) {
        let mut lost = std::mem::take(&mut self.lost);
        if !self.simulated.contains(link_id) {
            for (key, vehicle) in &self.vehicles {
                if key.0 == link_id && vehicle.observation.uid.is_some() {
                    let mut vehicle = vehicle.clone();
                    if let Some(before) = vehicle.doubted.take() {
                        vehicle.observation = *before;
                    }
                    lost.insert(key.clone(), vehicle);
                }
            }
        }
        self.remove_link(link_id);
        self.lost = lost;
    }

    /// Forgets every vehicle on a link, as removing the link does.
    pub fn remove_link(&mut self, link_id: &str) -> Vec<String> {
        let gone: Vec<(String, String, u8)> = self
            .vehicles
            .keys()
            .filter(|(link, _, _)| link == link_id)
            .cloned()
            .collect();
        let mut ids = Vec::new();
        for key in gone {
            if let Some(vehicle) = self.vehicles.remove(&key) {
                ids.push(vehicle.observation.id);
            }
        }
        self.cameras.forget(|heard| heard.0 == link_id);
        self.forget_camera_settings(|heard| heard.0 == link_id);
        self.cameras_said
            .retain(|(vehicle_id, ..), _| !ids.contains(vehicle_id));
        self.camera_states_said
            .retain(|(vehicle_id, ..), _| !ids.contains(vehicle_id));
        self.gimbals.forget(|heard| heard.0 == link_id);
        self.gimbals_said
            .retain(|(vehicle_id, ..), _| !ids.contains(vehicle_id));
        self.gimbals_watched.retain(|id| !ids.contains(id));
        self.peers.retain(|(link, _), _| link != link_id);
        self.stations.retain(|(link, _, _), _| link != link_id);
        self.simulated.remove(link_id);
        self.serial.remove(link_id);
        self.lost.retain(|key, _| key.0 != link_id);
        self.paused.remove(link_id);
        self.routing.command.retain(|_, key| key.0 != link_id);
        self.routing.telemetry.retain(|_, key| key.0 != link_id);
        self.transport_peer_send_health(link_id, std::collections::BTreeSet::new());
        ids
    }
}

/// What PX4's latest report says about the mode the vehicle is in, when
/// that is news.
fn arming_said(vehicle: &mut Vehicle) -> Option<Effect> {
    let checks = vehicle
        .arming
        .as_ref()?
        .for_mode(vehicle.custom_mode, vehicle.observation.mode.clone());
    if vehicle.arming_said.as_ref() == Some(&checks) {
        return None;
    }
    vehicle.arming_said = Some(checks.clone());
    Some(Effect::ArmingChecks {
        vehicle_id: vehicle.observation.id.clone(),
        checks,
    })
}

/// What a vehicle is asked once, when it first appears: the whole stream
/// table (after that only rows that go missing, see `reconcile_streams`),
/// its own list of modes for the command list (ArduPilot 4.6 and PX4 1.15
/// onwards answer, older firmware says nothing and the table serves), and on
/// PX4 to run its arming checks, which it then reports
/// (`MAV_CMD_RUN_PREARM_CHECKS`).
fn first_asks(vehicle: &Vehicle, gcs: u8, sequence: u8) -> Vec<Effect> {
    let observation = &vehicle.observation;
    let (system, component) = (observation.system_id, vehicle.autopilot_component);
    let mut frames: Vec<_> = stream_rates(&observation.autopilot, &observation.vehicle_type)
        .map(|(message_id, interval_us)| {
            set_message_interval_frame(gcs, system, component, sequence, message_id, interval_us)
        })
        .collect();
    frames.push(crate::sim::request_message_frame(
        gcs,
        system,
        component,
        sequence,
        AVAILABLE_MODES,
        0.0,
    ));
    if observation.autopilot == "Px4" {
        frames.push(crate::sim::command_long_frame(
            gcs,
            system,
            component,
            sequence,
            RUN_PREARM_CHECKS,
            [0.0; 7],
            0,
        ));
    }
    frames
        .into_iter()
        .map(|bytes| Effect::Send {
            link_id: observation.link_id.clone(),
            peer: observation.peer.clone(),
            bytes,
        })
        .collect()
}

/// Messages that say what the vehicle itself is doing, read only from its
/// autopilot (UXD-222): its identity, modes, parameters and files, and the
/// state the vehicle's tiles, reboot detection and stream checks use. Other
/// components' messages, such as a gimbal's attitude, a camera's streams,
/// a battery's status, a rangefinder's distance or a radio's status, are
/// still read from whichever component sends them.
const fn autopilots_own(message: &Message) -> bool {
    matches!(
        message,
        Message::AutopilotVersion { .. }
            | Message::AvailableModes { .. }
            | Message::AvailableModesMonitor { .. }
            | Message::Event { .. }
            | Message::ParamValue { .. }
            | Message::Ftp { .. }
            | Message::SysStatus { .. }
            | Message::RcChannels { .. }
            | Message::ExtendedSysState { .. }
            | Message::GlobalPositionInt { .. }
            | Message::GpsRawInt { .. }
            | Message::GpsGlobalOrigin { .. }
            | Message::HomePosition { .. }
            | Message::Attitude { .. }
            | Message::AttitudeQuaternion { .. }
            | Message::AttitudeTarget { .. }
            | Message::PidTuning { .. }
            | Message::VfrHud { .. }
            | Message::ServoOutputs { .. }
            | Message::MissionCurrent { .. }
            | Message::MissionItemReached { .. }
            | Message::NavControllerOutput { .. }
            | Message::PositionTarget { .. }
            | Message::EkfStatus { .. }
            | Message::EstimatorStatus { .. }
            | Message::FenceStatus { .. }
            | Message::Vibration { .. }
            | Message::Wind { .. }
            | Message::AirspeedAutocal { .. }
            | Message::Rangefinder { .. }
            | Message::TerrainRequest { .. }
            | Message::TerrainReport { .. }
            | Message::MagCalProgress { .. }
            | Message::MagCalReport { .. }
    )
}

/// A battery's level is its autopilot's to say (UXD-222, UXD-253). Another
/// component's `BATTERY_STATUS`, such as a smart battery's bridge or an
/// onboard computer's, keeps its readings but not its charge state or
/// faults, which would otherwise raise or clear the vehicle's battery
/// alert. The MAVLink inspector still reads every frame.
fn autopilots_battery_level(message: Message, from_autopilot: bool) -> Message {
    match message {
        Message::BatteryStatus {
            id,
            consumed_mah,
            cells_mv,
            cells_ext_mv,
            temperature_cdeg,
            ..
        } if !from_autopilot => Message::BatteryStatus {
            id,
            consumed_mah,
            cells_mv,
            cells_ext_mv,
            temperature_cdeg,
            charge_state: 0,
            faults: 0,
        },
        message => message,
    }
}

/// What a heartbeat says about the vehicle.
struct Beat {
    mav_type: String,
    autopilot: String,
    armed: bool,
    custom_mode: u32,
}

/// Presence has the same age thresholds at ingestion and on a timer tick.
fn presence_at(config: Config, heartbeat_us: u64, now_us: u64) -> Presence {
    let age = now_us.saturating_sub(heartbeat_us);
    if age <= config.stale_after_us {
        Presence::Online
    } else if age <= config.offline_after_us {
        Presence::Stale
    } else {
        Presence::Offline
    }
}

/// After the vehicle has been online for the settle window, request only
/// rows missing for at least five seconds and three of their intervals,
/// with backoff, and never past the last attempt.
fn missing_streams(vehicle: &mut Vehicle, config: &Config, now_us: u64) -> Vec<(u32, u32)> {
    if now_us.saturating_sub(vehicle.online_since_us) < config.stream_settle_us {
        return Vec::new();
    }
    let mut missing = Vec::new();
    for (message_id, interval_us) in stream_rates(
        &vehicle.observation.autopilot,
        &vehicle.observation.vehicle_type,
    ) {
        if SENT_WHILE_SET.contains(&message_id) {
            continue;
        }
        let Some(stream) = vehicle.streams.get_mut(&message_id) else {
            continue;
        };
        let since = stream.last_seen_us.map_or(vehicle.online_since_us, |seen| {
            seen.max(vehicle.online_since_us)
        });
        let timeout = STREAM_SILENCE_US.max(3 * u64::from(interval_us));
        let late = now_us.saturating_sub(since) > timeout;
        if stream.unavailable || !late || now_us < stream.next_try_us {
            continue;
        }
        let Some(wait) = STREAM_BACKOFF_US.get(usize::from(stream.attempts)) else {
            stream.unavailable = true;
            continue;
        };
        stream.attempts += 1;
        stream.next_try_us = now_us + wait;
        missing.push((message_id, interval_us));
    }
    missing
}

/// Whether an `AUTOPILOT_VERSION` is of another autopilot than the one with
/// this UID. One that now says its longer UID as well, as newer firmware
/// may, is still the same by its short one.
fn another(known: Option<&str>, (uid, uid2): (u64, [u8; 18])) -> bool {
    known.is_some_and(|known| {
        uid_text(uid, uid2).as_deref() != Some(known)
            && uid_text(uid, [0; 18]).as_deref() != Some(known)
    })
}

/// An id for a vehicle heard under `provisional` that is not the one known
/// by it, which no vehicle with a UID has gone by either.
fn apart(known: &std::collections::BTreeSet<String>, provisional: &str) -> String {
    let mut id = crate::identity::apart_vid(provisional);
    while known.contains(&id) {
        id = crate::identity::apart_vid(&id);
    }
    id
}

/// The id of the vehicle an effect says something of, but for the vehicle
/// itself, which `reconcile` tells.
fn said_of(effect: &mut Effect) -> Option<&mut String> {
    match effect {
        Effect::Telemetry(update) => Some(&mut update.vehicle_id),
        Effect::Camera(seen) => Some(&mut seen.vehicle_id),
        Effect::Gimbal(seen) => Some(&mut seen.vehicle_id),
        Effect::TerrainRequest { vehicle_id, .. }
        | Effect::TerrainSent { vehicle_id, .. }
        | Effect::TerrainChecked { vehicle_id, .. }
        | Effect::LogsListed { vehicle_id, .. }
        | Effect::Modes { vehicle_id, .. }
        | Effect::TuningSamples { vehicle_id, .. }
        | Effect::Traffic { vehicle_id, .. }
        | Effect::Booted { vehicle_id, .. }
        | Effect::AutopilotChanged { vehicle_id }
        | Effect::MissionChanged { vehicle_id }
        | Effect::Parameters { vehicle_id, .. }
        | Effect::RcCalibration { vehicle_id, .. }
        | Effect::ParamValue { vehicle_id, .. }
        | Effect::File { vehicle_id, .. }
        | Effect::Mission { vehicle_id, .. }
        | Effect::MissionPart { vehicle_id, .. }
        | Effect::Progress { vehicle_id, .. }
        | Effect::StatusText { vehicle_id, .. }
        | Effect::ParameterMetadata { vehicle_id, .. }
        | Effect::ArmingChecks { vehicle_id, .. }
        | Effect::MagCal { vehicle_id, .. }
        | Effect::AccelCalPosition { vehicle_id, .. }
        | Effect::VideoStream { vehicle_id, .. }
        | Effect::CameraRemoved { vehicle_id, .. }
        | Effect::GimbalRemoved { vehicle_id, .. }
        | Effect::CameraState { vehicle_id, .. }
        | Effect::CameraImage { vehicle_id, .. }
        | Effect::CameraDefinition { vehicle_id, .. }
        | Effect::CameraSettings { vehicle_id, .. } => Some(vehicle_id),
        Effect::Vehicle(_)
        | Effect::Send { .. }
        | Effect::CommandDone { .. }
        | Effect::CommandProgress { .. }
        | Effect::ParamWritten { .. }
        | Effect::MissionUploaded { .. } => None,
    }
}

/// Applies an `AUTOPILOT_VERSION`: the UID gives the vehicle its lasting id,
/// within its simulation for a simulated one, and the provisional id
/// becomes an alias. True if anything changed.
fn identify(
    vehicle: &mut Vehicle,
    (uid, uid2): (u64, [u8; 18]),
    version: (u32, [u8; 8]),
    simulation: Option<&str>,
) -> bool {
    let (flight_sw_version, flight_custom_version) = version;
    let firmware = Some(firmware_version(flight_sw_version));
    let commit = firmware_commit(flight_custom_version);
    let mut changed =
        vehicle.observation.firmware != firmware || vehicle.observation.firmware_commit != commit;
    vehicle.observation.firmware = firmware;
    vehicle.observation.firmware_commit = commit;
    if vehicle.observation.uid.is_none()
        && let (Some(text), Some(id)) = (
            uid_text(uid, uid2),
            simulation.map_or_else(
                || vid_from_uid(uid, uid2),
                |link| simulated_vid(link, uid, uid2),
            ),
        )
    {
        vehicle.observation.uid = Some(text);
        if id != vehicle.observation.id {
            let old = std::mem::replace(&mut vehicle.observation.id, id);
            vehicle.observation.aliases.push(old);
        }
        changed = true;
    }
    changed
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact small integers sent as floats")]
mod tests {
    use super::*;
    use crate::sim::{
        FakeVehicle, gcs_heartbeat_frame, heartbeat_frame, status_text_frame, terrain_request_frame,
    };
    use std::collections::BTreeSet;
    use uxduck_core::domain::command::Command;

    fn vehicles(effects: &[Effect]) -> Vec<&Observation> {
        effects
            .iter()
            .filter_map(|e| {
                if let Effect::Vehicle(v) = e {
                    Some(&**v)
                } else {
                    None
                }
            })
            .collect()
    }

    fn sends(effects: &[Effect]) -> Vec<&[u8]> {
        effects
            .iter()
            .filter_map(|e| {
                if let Effect::Send { bytes, .. } = e {
                    Some(bytes.as_slice())
                } else {
                    None
                }
            })
            .collect()
    }

    /// Sends that are `MAV_CMD` commands, as (command, param1).
    fn commands(effects: &[Effect]) -> Vec<(u16, f32)> {
        sends(effects)
            .into_iter()
            .filter_map(|bytes| match decode(bytes)?.message {
                Message::CommandLong {
                    command, param1, ..
                } => Some((command, param1)),
                _ => None,
            })
            .collect()
    }

    fn version_requests(effects: &[Effect]) -> usize {
        commands(effects)
            .iter()
            .filter(|(command, param1)| *command == 512 && (*param1 - 148.0).abs() < 0.5)
            .count()
    }

    const PEER: &str = "127.0.0.1:5760";

    #[test]
    fn a_heartbeat_makes_a_vehicle_that_asks_for_its_uid_and_takes_the_derived_id() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let first = vehicles(&effects);
        assert_eq!(first.len(), 1);
        assert_eq!(
            (
                first[0].system_id,
                first[0].presence,
                first[0].uid.as_deref()
            ),
            (1, Presence::Online, None)
        );
        let provisional = first[0].id.clone();

        assert_eq!(
            version_requests(&effects),
            1,
            "AUTOPILOT_VERSION is requested once"
        );
        let reply: Vec<Vec<u8>> = sends(&effects)
            .into_iter()
            .flat_map(|bytes| fake.answer(bytes))
            .collect();
        assert_eq!(reply.len(), 1, "only the version request is answered");
        let effects = session.ingest("l1", PEER, &reply[0], 2_000);
        let identified = vehicles(&effects)[0];
        assert_eq!(
            identified.id,
            vid_from_uid(0xABCD, [0; 18]).unwrap_or_default()
        );
        assert_eq!(identified.aliases, [provisional]);
        assert_eq!(identified.firmware.as_deref(), Some("4.5.1"));
        assert_eq!(identified.firmware_commit, None, "the fake sent no hash");
        assert!(
            session
                .ingest("l1", PEER, &fake.heartbeat(), 3_000)
                .is_empty(),
            "nothing new to say"
        );
    }

    #[test]
    fn a_vehicle_lists_its_own_modes_and_a_scripted_one_goes_by_its_name() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.modes = vec![
            AvailableMode::new(5, "LOITER", 0),
            AvailableMode::new(100, "Survey", 0),
        ];
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let reply: Vec<Vec<u8>> = sends(&effects)
            .into_iter()
            .flat_map(|bytes| fake.answer(bytes))
            .collect();
        assert_eq!(reply.len(), 3, "the version, then one frame per mode");
        let effects: Vec<Effect> = reply
            .iter()
            .flat_map(|bytes| session.ingest("l1", PEER, bytes, 2_000))
            .collect();
        let listed = effects
            .iter()
            .find_map(|e| match e {
                Effect::Modes { modes, .. } => Some(modes.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no list in {effects:?}"));
        assert_eq!(
            listed.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
            ["LOITER", "Survey"]
        );
        // The list again says nothing new.
        let again: Vec<Vec<u8>> = fake.answer(&crate::sim::request_message_frame(
            crate::GCS_SYSTEM_ID,
            1,
            1,
            9,
            435,
            0.0,
        ));
        assert!(
            again
                .iter()
                .flat_map(|bytes| session.ingest("l1", PEER, bytes, 3_000))
                .all(|e| !matches!(e, Effect::Modes { .. }))
        );
        // The scripted mode is named from the list, and set by that name.
        fake.mode = 100;
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 4_000);
        assert_eq!(vehicles(&effects)[0].mode.as_deref(), Some("Survey"));
        let id = vehicles(&effects)[0].id.clone();
        fake.mode = 0;
        let order = CommandOrder {
            receipt_id: "r1".into(),
            vehicle_id: id,
            command: Command::SetMode {
                mode: "survey".into(),
            },
            force: false,
        };
        for bytes in sends(&session.command(order, 5_000)) {
            fake.answer(bytes);
        }
        assert_eq!(fake.mode, 100);
        // A changed list is asked for again, but not the first count heard.
        let first = session.ingest(
            "l1",
            PEER,
            &crate::sim::available_modes_monitor_frame(1, 1, 20, 1),
            6_000,
        );
        assert!(sends(&first).is_empty());
        let changed = session.ingest(
            "l1",
            PEER,
            &crate::sim::available_modes_monitor_frame(1, 1, 21, 2),
            7_000,
        );
        assert_eq!(sends(&changed).len(), 1, "asked again");
    }

    #[test]
    fn a_compass_calibration_asks_for_its_progress_and_reports_it() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.add_compasses(2, false);
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let id = vehicles(&effects)[0].id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        // Not calibrated: it says so, and will not arm.
        let said: Vec<String> = fake
            .status_texts(2.0)
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 2_000))
            .filter_map(|effect| match effect {
                Effect::StatusText { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(said, ["PreArm: Compass not calibrated"]);
        let order = CommandOrder {
            receipt_id: "r1".into(),
            vehicle_id: id.clone(),
            command: Command::Long {
                command: 42424,
                params: vec![0.0, 0.0, 1.0, 0.0, 0.0],
            },
            force: false,
        };
        let sent = session.command(order, 3_000);
        // Its progress and report are asked for along with it.
        assert_eq!(sends(&sent).len(), 3);
        let mut replies = Vec::new();
        for bytes in sends(&sent) {
            replies.extend(fake.answer(bytes));
        }
        let acked: Vec<Effect> = replies
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 3_100))
            .collect();
        assert!(acked.iter().any(|e| matches!(
            e,
            Effect::CommandDone {
                outcome: CommandOutcome::Accepted,
                ..
            }
        )));
        let reported = |session: &mut Session, fake: &mut FakeVehicle, t_s: f64| -> Vec<MagCal> {
            fake.telemetry(t_s)
                .iter()
                .flat_map(|frame| session.ingest("l1", PEER, frame, 4_000))
                .filter_map(|effect| match effect {
                    Effect::MagCal { vehicle_id, report } if vehicle_id == id => Some(report),
                    _ => None,
                })
                .collect()
        };
        let halfway = reported(&mut session, &mut fake, 5.0);
        assert_eq!(halfway.len(), 2, "one progress per compass: {halfway:?}");
        assert!(matches!(
            halfway[0],
            MagCal::Progress {
                compass_id: 0,
                cal_mask: 3,
                completion_pct: 50,
                ..
            }
        ));
        let done = reported(&mut session, &mut fake, 14.0);
        let results: Vec<(u8, u8)> = done
            .iter()
            .filter_map(|r| match r {
                MagCal::Report {
                    compass_id,
                    cal_status,
                    ..
                } => Some((*compass_id, *cal_status)),
                MagCal::Progress { .. } => None,
            })
            .collect();
        assert_eq!(results, [(0, 4), (1, 4)]);
        // Calibrated, it needs a restart, and arms once restarted.
        assert_eq!(
            fake.compasses.as_ref().map(|c| c.restart_needed),
            Some(true)
        );
        fake.reboot();
        assert!(fake.compasses.as_ref().is_some_and(|c| c.calibrated));
        let offset = fake
            .parameters
            .iter()
            .find(|p| p.0 == "COMPASS_OFS2_X")
            .map(|p| p.1);
        assert_eq!(offset, Some(22.5));
    }

    #[test]
    fn a_compass_calibration_from_a_heading_is_answered_at_once() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.add_compasses(2, false);
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let id = vehicles(&effects)[0].id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        let send = |session: &mut Session,
                    fake: &mut FakeVehicle,
                    receipt: &str,
                    params: Vec<f32>,
                    at_us: u64|
         -> Vec<Effect> {
            let order = CommandOrder {
                receipt_id: receipt.into(),
                vehicle_id: id.clone(),
                command: Command::Long {
                    command: 42006,
                    params,
                },
                force: false,
            };
            let sent = session.command(order, at_us);
            // Nothing streams for it: one command.
            assert_eq!(sends(&sent).len(), 1);
            let replies: Vec<Vec<u8>> = sends(&sent)
                .into_iter()
                .flat_map(|bytes| fake.answer(bytes))
                .collect();
            replies
                .iter()
                .flat_map(|frame| session.ingest("l1", PEER, frame, at_us + 100))
                .collect()
        };
        let outcome = |effects: &[Effect]| {
            effects.iter().find_map(|e| match e {
                Effect::CommandDone { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
        };
        let said = |effects: &[Effect]| -> Vec<String> {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::StatusText { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        // No fix and no position: refused, and it says why.
        fake.gps_lost_from_s = Some(0.0);
        let refused = send(
            &mut session,
            &mut fake,
            "r1",
            vec![270.0, 0.0, 0.0, 0.0],
            2_000,
        );
        assert!(
            matches!(outcome(&refused), Some(CommandOutcome::Rejected(why)) if why == "Failed")
        );
        assert_eq!(said(&refused), ["Mag: no position available"]);
        assert!(fake.compasses.as_ref().is_some_and(|c| !c.calibrated));
        // Its position given: calibrated and in use, with no restart.
        let given = send(
            &mut session,
            &mut fake,
            "r2",
            vec![270.0, 0.0, -35.363_26, 149.165_23],
            3_000,
        );
        assert_eq!(outcome(&given), Some(CommandOutcome::Accepted));
        assert!(said(&given).is_empty());
        let compasses = fake.compasses.clone().unwrap_or_default();
        assert!(compasses.calibrated && !compasses.restart_needed);
        // It now reports the heading it was given.
        fake.streams_on_request = false;
        let heading = fake.telemetry(5.0).iter().find_map(|frame| {
            match crate::decode::decode(frame).map(|d| d.message) {
                Some(crate::decode::Message::VfrHud { heading, .. }) => Some(heading),
                _ => None,
            }
        });
        assert_eq!(heading, Some(270));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one calibration from start to end")]
    fn the_vehicle_asks_for_each_accelerometer_position_and_takes_the_answer() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.add_accel(false);
        fake.streams_on_request = false;
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let id = vehicles(&effects)[0].id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        let said = |frames: &[Vec<u8>], session: &mut Session, at_us: u64| -> Vec<Effect> {
            frames
                .iter()
                .flat_map(|frame| session.ingest("l1", PEER, frame, at_us))
                .collect()
        };
        let command = |session: &mut Session,
                       fake: &mut FakeVehicle,
                       receipt: &str,
                       command: u16,
                       params: Vec<f32>,
                       at_us: u64|
         -> Vec<Effect> {
            let order = CommandOrder {
                receipt_id: receipt.into(),
                vehicle_id: id.clone(),
                command: Command::Long { command, params },
                force: false,
            };
            let replies: Vec<Vec<u8>> = sends(&session.command(order, at_us))
                .into_iter()
                .flat_map(|bytes| fake.answer(bytes))
                .collect();
            replies
                .iter()
                .flat_map(|frame| session.ingest("l1", PEER, frame, at_us + 100))
                .collect()
        };
        let accepted = |effects: &[Effect]| {
            effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::CommandDone {
                        outcome: CommandOutcome::Accepted,
                        ..
                    }
                )
            })
        };
        let asked = |effects: &[Effect]| -> Vec<u32> {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::AccelCalPosition {
                        vehicle_id,
                        position,
                    } if *vehicle_id == id => Some(*position),
                    _ => None,
                })
                .collect()
        };
        let started = command(
            &mut session,
            &mut fake,
            "r0",
            241,
            vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            2_000,
        );
        assert!(accepted(&started));
        let mut t = 3.0;
        for position in 1..=6u32 {
            let frames = fake.telemetry(t);
            let effects = said(&frames, &mut session, 3_000);
            assert_eq!(asked(&effects), [position]);
            #[allow(clippy::cast_precision_loss, reason = "1 to 6")]
            let answer = vec![position as f32];
            let taken = command(
                &mut session,
                &mut fake,
                &format!("r{position}"),
                42429,
                answer,
                4_000,
            );
            assert!(accepted(&taken), "position {position}");
            t += 1.5;
        }
        let frames = fake.telemetry(t);
        let ended: Vec<String> = said(&frames, &mut session, 5_000)
            .into_iter()
            .filter_map(|e| match e {
                Effect::StatusText { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(ended, ["Calibration successful"]);
        let frames = fake.telemetry(t + 1.0);
        assert_eq!(
            asked(&said(&frames, &mut session, 6_000)),
            [crate::fake_accel::ACCELCAL_SUCCESS]
        );
        // Level: answered at once, saying the trim first.
        let levelled = command(
            &mut session,
            &mut fake,
            "r9",
            241,
            vec![0.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0],
            7_000,
        );
        assert!(accepted(&levelled));
        assert!(
            levelled.iter().any(
                |e| matches!(e, Effect::StatusText { text, .. } if text.starts_with("Trim OK"))
            )
        );
    }

    #[test]
    fn a_failure_past_the_dialects_enum_is_reported() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.add_compasses(2, false);
        if let Some(compasses) = &mut fake.compasses {
            compasses.fails_with = Some(9);
        }
        fake.streams_on_request = false;
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let id = vehicles(&effects)[0].id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        let order = CommandOrder {
            receipt_id: "r1".into(),
            vehicle_id: id.clone(),
            command: Command::Long {
                command: 42424,
                params: vec![0.0, 0.0, 1.0, 0.0, 0.0],
            },
            force: false,
        };
        for bytes in sends(&session.command(order, 2_000)) {
            fake.answer(bytes);
        }
        let results: Vec<(u8, u8)> = fake
            .telemetry(14.0)
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 3_000))
            .filter_map(|effect| match effect {
                Effect::MagCal {
                    report:
                        MagCal::Report {
                            compass_id,
                            cal_status,
                            ..
                        },
                    ..
                } => Some((compass_id, cal_status)),
                _ => None,
            })
            .collect();
        assert_eq!(results, [(0, 4), (1, 9)]);
    }

    #[test]
    fn a_vehicles_messages_come_whole_and_a_long_one_in_one_piece() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.startup_burst = true;
        session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let mut said = Vec::new();
        for frame in fake.status_texts(2.0) {
            for effect in session.ingest("l1", PEER, &frame, 2_000) {
                if let Effect::StatusText { severity, text, .. } = effect {
                    said.push((severity, text));
                }
            }
        }
        assert_eq!(said.len(), 9, "eight whole and one in two parts: {said:?}");
        assert!(said.contains(&(4, "Compass not calibrated".into())));
        assert_eq!(
            said.last().unwrap().1,
            "EKF3 IMU0 initialised; waiting for a good GPS position before the origin is set"
        );
        // Nothing from a vehicle the session has not heard.
        let stranger = status_text_frame(9, 0, 4, "Who?", (0, 0));
        assert!(
            session
                .ingest("l1", PEER, &stranger, 3_000)
                .iter()
                .all(|e| !matches!(e, Effect::StatusText { .. }))
        );
    }

    #[test]
    fn the_version_brings_the_commit_it_was_built_from() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.flight_sw_version = 0x0405_0800;
        fake.commit = *b"2A3DC4B7";
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let reply: Vec<Vec<u8>> = sends(&effects)
            .into_iter()
            .flat_map(|bytes| fake.answer(bytes))
            .collect();
        let effects = session.ingest("l1", PEER, &reply[0], 2_000);
        let identified = vehicles(&effects)[0];
        assert_eq!(identified.firmware.as_deref(), Some("4.5.8"));
        assert_eq!(identified.firmware_commit.as_deref(), Some("2a3dc4b7"));
    }

    #[test]
    fn the_tick_is_needed_only_while_a_vehicle_is_heard() {
        let mut session = Session::new(Config {
            stale_after_us: 100,
            offline_after_us: 200,
            ..Config::default()
        });
        assert!(!session.needs_tick(), "no vehicles: nothing to tick");
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        assert!(session.needs_tick(), "an online vehicle is ticked");
        session.tick(1_150);
        assert!(session.needs_tick(), "and a stale one");
        session.tick(1_300);
        assert!(!session.needs_tick(), "an offline one is not");
        session.ingest("l1", PEER, &fake.heartbeat(), 2_000);
        assert!(session.needs_tick(), "until it is heard again");
    }

    #[test]
    fn presence_goes_stale_then_offline_and_back() {
        let mut session = Session::new(Config {
            stale_after_us: 100,
            offline_after_us: 1_000,
            ..Config::default()
        });
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        assert!(vehicles(&session.tick(50)).is_empty());
        assert_eq!(vehicles(&session.tick(200))[0].presence, Presence::Stale);
        assert_eq!(
            vehicles(&session.tick(2_000))[0].presence,
            Presence::Offline
        );
        let back = session.ingest("l1", PEER, &heartbeat_frame(1, 1, 1), 2_100);
        assert_eq!(vehicles(&back)[0].presence, Presence::Online);
    }

    /// A simulated vehicle's system id changed by a parameter write (a
    /// snapshot's `MAV_SYSID`): the same autopilot at a new address on the
    /// same peer. The old address is let go once the UID says so, so it
    /// does not report the vehicle stale and then offline while it flies.
    #[test]
    fn a_vehicle_whose_system_id_changes_moves_to_its_new_address() {
        let mut fake = FakeVehicle::new(2, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        assert_eq!(session.vehicle_at("l1", PEER, 2), Some(vid.as_str()));

        fake.system_id = 1;
        let heard = session.ingest("l1", PEER, &fake.heartbeat(), 500_000);
        let rest = converse(&mut session, &mut fake, heard, 500_000);
        let moved = vehicles(&rest);
        let last = moved.last().expect("identified at its new address");
        assert_eq!((last.id.as_str(), last.system_id), (vid.as_str(), 1));
        assert_eq!(session.vehicle_at("l1", PEER, 1), Some(vid.as_str()));
        assert_eq!(
            session.vehicle_at("l1", PEER, 2),
            None,
            "the old address is gone"
        );

        // Heartbeats keep coming at the new address only: nothing goes stale.
        for second in 1..30_u64 {
            let now = second * 1_000_000;
            session.ingest("l1", PEER, &fake.heartbeat(), now);
            let changes = session.tick(now);
            assert!(
                vehicles(&changes)
                    .iter()
                    .all(|v| v.presence == Presence::Online),
                "{changes:?}"
            );
        }
    }

    /// A simulator restarted behind another UDP port: the same autopilot
    /// at a new peer on the same link. The old address, now silent, is let
    /// go instead of reporting the vehicle stale and then offline while it
    /// is heard at the new one.
    #[test]
    fn a_vehicle_heard_from_a_new_port_stays_online() {
        const NEW_PEER: &str = "127.0.0.1:5761";
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);

        let mut pending = session.ingest("l1", NEW_PEER, &fake.heartbeat(), 1_000_000);
        while !pending.is_empty() {
            let mut next = Vec::new();
            for effect in pending {
                if let Effect::Send { bytes, .. } = effect {
                    for reply in fake.answer(&bytes) {
                        next.extend(session.ingest("l1", NEW_PEER, &reply, 1_000_000));
                    }
                }
            }
            pending = next;
        }
        assert_eq!(session.vehicle_at("l1", NEW_PEER, 1), Some(vid.as_str()));

        for second in 2..30_u64 {
            let now = second * 1_000_000;
            session.ingest("l1", NEW_PEER, &fake.heartbeat(), now);
            let changes = session.tick(now);
            assert!(
                vehicles(&changes)
                    .iter()
                    .all(|v| v.presence == Presence::Online && v.peer == NEW_PEER),
                "{changes:?}"
            );
        }
        assert_eq!(
            session.vehicle_at("l1", PEER, 1),
            None,
            "the old address is gone"
        );
    }

    #[test]
    fn a_paused_simulator_keeps_its_vehicle_until_it_resumes() {
        let mut session = Session::new(Config {
            stale_after_us: 100,
            offline_after_us: 1_000,
            ..Config::default()
        });
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        session.pause("l1", true, 50);
        assert!(session.is_paused("l1"));
        // Silent for far longer than the vehicle would be offline, and
        // nothing asked of it.
        let quiet = session.tick(60_000);
        assert!(
            vehicles(&quiet).is_empty(),
            "no presence change while paused"
        );
        assert!(
            !quiet.iter().any(|e| matches!(e, Effect::Send { .. })),
            "nothing sent to a paused simulator"
        );
        session.pause("l1", false, 60_000);
        assert!(!session.is_paused("l1"));
        assert!(
            vehicles(&session.tick(60_050)).is_empty(),
            "online on resuming"
        );
        assert_eq!(
            vehicles(&session.tick(60_200))[0].presence,
            Presence::Stale,
            "silence after resuming counts again"
        );
    }

    #[test]
    fn queued_heartbeats_after_sleep_do_not_flash_online() {
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 1_000_000);
        let wake = 421_000_000;
        assert_eq!(vehicles(&session.tick(wake))[0].presence, Presence::Offline);
        // The captured failure: old heartbeats go through while the tick
        // uses wall time, repeatedly turning the vehicle online/offline.
        for sequence in 1..5 {
            let effects = session.ingest_received(
                "l1",
                PEER,
                &heartbeat_frame(1, 1, sequence),
                1_000_000 + u64::from(sequence) * 1_000_000,
                wake,
            );
            assert!(
                vehicles(&effects)
                    .iter()
                    .all(|v| v.presence == Presence::Offline)
            );
            assert!(vehicles(&session.tick(wake + 100_000)).is_empty());
        }
        let back = session.ingest_received("l1", PEER, &heartbeat_frame(1, 1, 5), wake, wake);
        assert_eq!(vehicles(&back)[0].presence, Presence::Online);
    }

    #[test]
    fn a_first_queued_heartbeat_is_discovered_with_its_actual_age() {
        for (delay, expected) in [
            (3_000_000, Presence::Online),
            (3_000_001, Presence::Stale),
            (15_000_000, Presence::Stale),
            (15_000_001, Presence::Offline),
        ] {
            let mut session = Session::new(Config::default());
            let effects =
                session.ingest_received("l1", PEER, &heartbeat_frame(1, 1, 0), 1, 1 + delay);
            assert_eq!(vehicles(&effects)[0].presence, expected);
            assert_eq!(vehicles(&effects)[0].last_heartbeat_us, 1);
            assert!(vehicles(&session.tick(1 + delay)).is_empty());
        }
    }

    #[test]
    fn queued_telemetry_flushes_even_when_every_vehicle_is_offline() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 1_000_000);
        let wake = 421_000_000;
        session.tick(wake);
        assert!(!session.needs_tick());
        session.ingest_received("l1", PEER, &fake.telemetry(0.0).concat(), 2_000_000, wake);
        assert!(
            session.needs_tick(),
            "old telemetry cannot accumulate without a flush"
        );
        let effects = session.tick(wake);
        let update = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::Telemetry(update) => Some(update),
                _ => None,
            })
            .expect("pending telemetry is flushed");
        assert!(update.items.iter().all(|item| item.time_us == 2_000_000));
        assert!(
            update
                .positions
                .iter()
                .all(|position| position.time_us == 2_000_000)
        );
        assert!(
            !session.needs_tick(),
            "the timer stops after the pending data is flushed"
        );
    }

    #[test]
    fn the_same_system_id_on_two_peers_is_two_vehicles() {
        let mut session = Session::new(Config::default());
        session.ingest("l1", "10.0.0.1:14550", &heartbeat_frame(1, 1, 0), 0);
        let effects = session.ingest("l1", "10.0.0.2:14550", &heartbeat_frame(1, 1, 0), 0);
        let second = vehicles(&effects)[0];
        assert_eq!(second.peer, "10.0.0.2:14550");
        assert_eq!(session.vehicles.len(), 2);
    }

    #[test]
    fn ground_stations_are_not_vehicles_and_terrain_requests_go_to_the_engine() {
        let mut session = Session::new(Config::default());
        assert!(
            session
                .ingest("l1", PEER, &gcs_heartbeat_frame(255, 190, 0), 0)
                .is_empty()
        );
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        let block = crate::terrain::Block {
            lat: 530_646_790,
            lon: -40_798_165,
            spacing: 100,
        };
        let frame = crate::sim::terrain_block_request_frame(1, 1, 2, block, 0b1011);
        let effects = session.ingest("l1", PEER, &frame, 10);
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::TerrainRequest { block: b, mask: 0b1011, .. }] if *b == block
            ),
            "{effects:?}"
        );
        // An empty request from a vehicle is still a request.
        let empty = session.ingest("l1", PEER, &terrain_request_frame(1, 1, 3), 20);
        assert!(matches!(
            empty.as_slice(),
            [Effect::TerrainRequest { mask: 0, .. }]
        ));
    }

    #[test]
    fn a_checks_report_is_matched_to_it_and_is_not_the_ground_under_the_vehicle() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 0);
        // The heartbeat's own state (`system.status`) goes out first.
        session.tick(1);
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let (lat, lon) = (-353_000_000, 1_491_000_000);
        let effects = session.terrain_check(&vehicle_id, lat, lon, 10);
        let [Effect::Send { bytes, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        // The fake vehicle answers with its fixed terrain, 580 m.
        let mut checked = Vec::new();
        for reply in fake.answer(bytes) {
            checked.extend(session.ingest("l1", PEER, &reply, 20));
        }
        assert!(
            matches!(
                checked.as_slice(),
                [Effect::TerrainChecked { lat: a, lon: b, height: Some(Some(h)), .. }]
                    if *a == lat && *b == lon && (*h - 580.0).abs() < 0.1
            ),
            "{checked:?}"
        );
        // Nothing went to the ground under it.
        assert!(
            session
                .tick(30)
                .iter()
                .all(|e| !matches!(e, Effect::Telemetry(_)))
        );
        // A check that gets no answer is reported as such after five seconds.
        session.terrain_check(&vehicle_id, lat + 1, lon, 100);
        let late = session.tick(6_000_000);
        assert!(
            late.iter()
                .any(|e| matches!(e, Effect::TerrainChecked { height: None, .. }))
        );
    }

    #[test]
    fn a_log_listing_comes_back_whole_or_with_what_came_before_the_autopilot_went_quiet() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 0);
        session.tick(1);
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let effects = session.list_logs(&vehicle_id, 10);
        let [Effect::Send { bytes, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        // Asked again while it lists, it is not asked twice.
        assert!(session.list_logs(&vehicle_id, 11).is_empty());
        let mut listed = Vec::new();
        for reply in fake.answer(bytes) {
            listed.extend(session.ingest("l1", PEER, &reply, 20));
        }
        let [Effect::LogsListed { logs, .. }] = listed.as_slice() else {
            panic!("{listed:?}");
        };
        let sizes: Vec<u32> = logs.iter().map(|&(_, _, size)| size).collect();
        assert_eq!(
            logs.iter().map(|&(id, ..)| id).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        assert_eq!(&sizes[..3], [3_000, 20_000, 60_000]);
        assert_eq!(logs[1].1 - logs[0].1, 3600, "an hour apart");
        // Done: no listing is left to end later.
        assert!(
            session
                .tick(3_000_000)
                .iter()
                .all(|e| !matches!(e, Effect::LogsListed { .. }))
        );
        // Armed, ArduPilot lists nothing: the listing ends empty once it
        // has been quiet long enough.
        fake.armed = true;
        let effects = session.list_logs(&vehicle_id, 4_000_000);
        let [Effect::Send { bytes, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        assert!(fake.answer(bytes).is_empty());
        assert!(
            session
                .tick(4_000_000 + LOG_LIST_SILENT_US)
                .iter()
                .all(|e| !matches!(e, Effect::LogsListed { .. }))
        );
        let quiet = session.tick(4_000_001 + LOG_LIST_SILENT_US);
        assert!(
            quiet
                .iter()
                .any(|e| matches!(e, Effect::LogsListed { logs, .. } if logs.is_empty())),
            "{quiet:?}"
        );
    }

    #[test]
    fn terrain_answers_go_to_the_vehicle_at_their_pace() {
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let block = crate::terrain::Block {
            lat: 530_646_790,
            lon: -40_798_165,
            spacing: 100,
        };
        let groups = (0..6)
            .map(|gridbit| crate::terrain::Group {
                gridbit,
                heights: [584; 16],
            })
            .collect();
        let sent = |effects: Vec<Effect>| {
            effects
                .into_iter()
                .filter(|e| {
                    matches!(e, Effect::Send { bytes, .. }
                    if crate::framing::header(bytes).is_some_and(|h| h.message_id == 134))
                })
                .count()
        };
        // One at once, then four a second, as a serial radio's pace.
        let pace = crate::terrain::Pace::Paced(4);
        assert_eq!(
            sent(session.terrain_data(&vehicle_id, block, groups, u64::MAX, pace, 100)),
            1
        );
        assert!(session.needs_tick());
        assert_eq!(sent(session.tick(600_100)), 2);
        assert_eq!(sent(session.tick(1_100_100)), 2);
        // The vehicle keeps its heartbeat while the paced transfer runs.
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 99), 5_000_000);
        // Each batch says which of the block's groups went.
        let effects = session.tick(5_000_000);
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::TerrainSent { block: b, mask: 0b10_0000, .. } if *b == block
            )),
            "{effects:?}"
        );
        assert_eq!(sent(effects), 1);
    }

    #[test]
    fn a_ground_radio_with_no_room_slows_terrain_on_its_link() {
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let block = crate::terrain::Block {
            lat: 530_646_790,
            lon: -40_798_165,
            spacing: 100,
        };
        let groups = (0..56)
            .map(|gridbit| crate::terrain::Group {
                gridbit,
                heights: [584; 16],
            })
            .collect();
        let sent = |effects: Vec<Effect>| {
            effects
                .into_iter()
                .filter(|e| {
                    matches!(e, Effect::Send { bytes, .. }
                    if crate::framing::header(bytes).is_some_and(|h| h.message_id == 134))
                })
                .count()
        };
        // A SiK ground radio reports as system 51: its buffer is all but full.
        let full = crate::sim::frame(
            51,
            68,
            0,
            &mavio::dialects::ardupilotmega::messages::RadioStatus {
                txbuf: 10,
                ..Default::default()
            },
        );
        session.ingest("l1", PEER, &full, 0);
        let pace = crate::terrain::Pace::Paced(12);
        let mut count = sent(session.terrain_data(&vehicle_id, block, groups, u64::MAX, pace, 0));
        for tick in 1..=10 {
            count += sent(session.tick(tick * 100_000));
        }
        assert!(count <= 7, "{count} in a second: half of twelve");
    }

    #[test]
    fn a_links_radio_is_its_last_radio_status_while_the_radio_reports() {
        let mut session = Session::new(Config::default());
        assert_eq!(session.radio("l1", 0), Radio::default());
        let status = |rssi, remrssi, noise, remnoise, txbuf| {
            crate::sim::frame(
                51,
                68,
                0,
                &mavio::dialects::ardupilotmega::messages::RadioStatus {
                    rssi,
                    remrssi,
                    noise,
                    remnoise,
                    txbuf,
                    ..Default::default()
                },
            )
        };
        session.ingest("l1", PEER, &status(127, 254, 0, 127, 80), 1_000_000);
        assert_eq!(
            session.radio("l1", 1_500_000),
            Radio {
                rssi_percent: Some(50.0),
                remote_rssi_percent: Some(100.0),
                noise_percent: Some(0.0),
                remote_noise_percent: Some(50.0),
                buffer_free_percent: Some(80.0),
            }
        );
        assert_eq!(session.radio("l2", 1_500_000), Radio::default());
        session.ingest(
            "l1",
            PEER,
            &status(254, u8::MAX, u8::MAX, 0, u8::MAX),
            2_000_000,
        );
        assert_eq!(
            session.radio("l1", 2_000_000),
            Radio {
                rssi_percent: Some(100.0),
                remote_noise_percent: Some(0.0),
                ..Radio::default()
            },
            "255 is a radio that does not know"
        );
        assert_eq!(
            session.radio("l1", 5_000_000),
            Radio::default(),
            "silent for 3 s, it says nothing now"
        );
    }

    #[test]
    fn a_change_is_another_ground_stations_only_while_one_is_heard() {
        const S: u64 = 1_000_000;
        let station = |effects: &[Effect]| {
            effects.iter().find_map(|e| match e {
                Effect::ParamValue { station, .. } => Some(*station),
                _ => None,
            })
        };
        let changed = |session: &mut Session, at: u64| {
            let frame = crate::sim::param_value_frame(1, 1, 0, "ARSPD_USE", 1.0, 9, 900, u16::MAX);
            station(&session.ingest("l1", PEER, &frame, at))
        };
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        assert_eq!(
            changed(&mut session, S),
            Some(false),
            "nobody else: the vehicle"
        );

        session.ingest(
            "l1",
            "10.0.0.9:14550",
            &gcs_heartbeat_frame(255, 190, 0),
            2 * S,
        );
        assert_eq!(changed(&mut session, 3 * S), Some(true));
        assert_eq!(changed(&mut session, 13 * S), Some(false), "gone quiet");

        // One behind a forward, whose frames the session does not read.
        session.forwarded(
            "fwd",
            "127.0.0.1:14550",
            &gcs_heartbeat_frame(255, 190, 1),
            20 * S,
        );
        assert_eq!(changed(&mut session, 21 * S), Some(true));
        session.remove_link("fwd");
        assert_eq!(changed(&mut session, 22 * S), Some(false));
    }

    #[test]
    fn a_simulated_vehicle_is_new_with_each_simulation() {
        let identified = |session: &mut Session, link: &str| {
            let mut fake = FakeVehicle::new(1, 0xABCD);
            let effects = session.ingest(link, PEER, &fake.heartbeat(), 1_000);
            let reply: Vec<Vec<u8>> = sends(&effects)
                .into_iter()
                .flat_map(|bytes| fake.answer(bytes))
                .collect();
            vehicles(&session.ingest(link, PEER, &reply[0], 2_000))[0].clone()
        };
        let mut session = Session::new(Config::default());
        session.simulated("sim-a");
        session.simulated("sim-b");
        let a = identified(&mut session, "sim-a");
        let b = identified(&mut session, "sim-b");
        let real = identified(&mut session, "serial");
        assert_eq!(
            a.id,
            simulated_vid("sim-a", 0xABCD, [0; 18]).unwrap_or_default()
        );
        assert_ne!(a.id, b.id, "every simulator of a build has one UID");
        assert_eq!(a.uid, b.uid);
        assert_eq!(real.id, vid_from_uid(0xABCD, [0; 18]).unwrap_or_default());
    }

    #[test]
    fn the_version_request_is_retried_a_few_times() {
        let mut session = Session::new(Config {
            version_retry_us: 10,
            version_attempts: 3,
            ..Config::default()
        });
        let mut sent = version_requests(&session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0));
        for t in 1..10u64 {
            session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), t * 10);
            sent += version_requests(&session.tick(t * 10));
        }
        assert_eq!(sent, 3);
    }

    #[test]
    fn default_receiver_and_health_streams_are_requested_without_setup() {
        let mut session = Session::new(Config::default());
        let effects = session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        assert!(sends(&effects).iter().any(|bytes| matches!(
            decode(bytes).map(|d| d.message),
            Some(Message::CommandLong {
                command: 511,
                param1: 65.0,
                param2: 500_000.0,
                ..
            })
        )));
        for message_id in [137.0, 245.0] {
            assert!(sends(&effects).iter().any(|bytes| matches!(
                decode(bytes).map(|d| d.message),
                Some(Message::CommandLong {
                    command: 511,
                    param1,
                    param2: 1_000_000.0,
                    ..
                }) if param1 == message_id
            )));
        }
    }

    #[test]
    fn brief_stream_gaps_do_not_reconfigure_rates() {
        let s = 1_000_000;
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, &mut fake, first, 0);

        // A fast stream arrives in batches once a second for twenty seconds.
        // These brief delays must not repeatedly reset its configured rate.
        for second in 0..20u64 {
            let now = second * s;
            session.ingest("l1", PEER, &fake.heartbeat(), now);
            #[allow(clippy::cast_precision_loss, reason = "test times are small")]
            let frames = fake.telemetry(second as f64).concat();
            session.ingest("l1", PEER, &frames, now);
            let effects = session.tick(now + 900_000);
            assert!(
                commands(&effects)
                    .iter()
                    .all(|(command, _)| *command != 511),
                "a 900 ms delay must not reconfigure streams: {effects:?}"
            );
        }
    }

    #[test]
    fn a_copter_is_asked_for_where_it_is_going_and_where_home_is() {
        // ArduCopter streams nothing it is not asked for, so without these
        // the map has no line to a GUIDED target and none home in RTL, and
        // there is no wind or rangefinder.
        let s = 1_000_000;
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), s);
        let asked: Vec<f32> = commands(&effects)
            .into_iter()
            .filter(|(command, _)| *command == 511)
            .map(|(_, message_id)| message_id)
            .collect();
        for (message_id, name) in [
            (87.0, "POSITION_TARGET_GLOBAL_INT"),
            (242.0, "HOME_POSITION"),
            (49.0, "GPS_GLOBAL_ORIGIN"),
            (168.0, "WIND"),
            (132.0, "DISTANCE_SENSOR"),
        ] {
            assert!(
                asked.contains(&message_id),
                "{name} is not asked for: {asked:?}"
            );
        }
    }

    /// PX4's `EVENT` (410), as its commander sends it.
    fn px4_event(sequence: u16, id: u32, log_levels: u8, arguments: &[u8]) -> Vec<u8> {
        let mut padded = [0u8; 40];
        padded[..arguments.len()].copy_from_slice(arguments);
        let message = mavio::dialects::ardupilotmega::messages::Event {
            id,
            sequence,
            log_levels,
            arguments: padded,
            ..mavio::dialects::ardupilotmega::messages::Event::default()
        };
        crate::sim::frame(1, 1, 0, &message)
    }

    /// A whole PX4 arming report from `first` on: the mode groups it can arm
    /// in, and no stick input (`check_modes_manual_control`).
    fn px4_report(first: u16, can_arm: u32) -> Vec<u8> {
        let mut summary = vec![0u8];
        summary.extend_from_slice(&[0; 8]);
        summary.extend_from_slice(&can_arm.to_le_bytes());
        let mut sticks = u32::MAX.to_le_bytes().to_vec();
        sticks.push(7);
        [
            px4_event(first, 27_825_120, 0x88, &summary),
            px4_event(first.wrapping_add(1), 17_231_145, 0x44, &sticks),
            px4_event(first.wrapping_add(2), 18_691_879, 0x88, &[0]),
        ]
        .concat()
    }

    fn arming_reports(effects: &[Effect]) -> Vec<(&str, &crate::px4_events::ArmingChecks)> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::ArmingChecks { vehicle_id, checks } => Some((vehicle_id.as_str(), checks)),
                _ => None,
            })
            .collect()
    }

    const PX4_HOLD: u32 = 4 << 16 | 3 << 24;

    #[test]
    fn a_px4_mode_change_waits_for_its_heartbeat_and_says_why_px4_refused() {
        const S: u64 = 1_000_000;
        const MISSION: u32 = 4 << 16 | 4 << 24;
        let mut session = Session::new(Config::default());
        session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 0, PX4_HOLD),
            0,
        );
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let send = |session: &mut Session, receipt: &str, mode: &str, at: u64| {
            session.command(
                CommandOrder {
                    receipt_id: receipt.into(),
                    vehicle_id: vid.clone(),
                    command: Command::SetMode { mode: mode.into() },
                    force: false,
                },
                at,
            );
        };
        let ack = |session: &mut Session, at: u64| {
            session.ingest(
                "l1",
                PEER,
                &crate::sim::command_ack_frame(1, 1, (0, 0), 0, MAV_CMD_DO_SET_MODE, 0),
                at,
            )
        };
        let said = |session: &mut Session, text: &str, at: u64| {
            session.ingest(
                "l1",
                PEER,
                &crate::sim::status_text_frame(1, 0, 2, text, (0, 0)),
                at,
            )
        };
        let beat = |session: &mut Session, mode: u32, at: u64| {
            session.ingest("l1", PEER, &crate::sim::px4_heartbeat_frame(1, 0, mode), at)
        };
        let done = |effects: &[Effect]| -> Vec<(String, CommandOutcome)> {
            effects
                .iter()
                .filter_map(|effect| match effect {
                    Effect::CommandDone {
                        receipt_id,
                        outcome,
                        ..
                    } => Some((receipt_id.clone(), outcome.clone())),
                    _ => None,
                })
                .collect()
        };

        // Accepted, and done once its heartbeat says Mission.
        send(&mut session, "mission", "Mission", S);
        assert!(done(&ack(&mut session, S + 100_000)).is_empty(), "not yet");
        assert_eq!(
            done(&beat(&mut session, MISSION, S + 600_000)),
            [("mission".into(), CommandOutcome::Accepted)]
        );

        // Accepted, then refused in PX4's words.
        send(&mut session, "offboard", "Offboard", 10 * S);
        assert!(done(&ack(&mut session, 10 * S + 100_000)).is_empty());
        let refusal = "Switching to Offboard is currently not available";
        assert_eq!(
            done(&said(&mut session, refusal, 10 * S + 150_000)),
            [("offboard".into(), CommandOutcome::Rejected(refusal.into()))]
        );

        // Its words may come before the acknowledgement.
        send(&mut session, "position", "Position", 20 * S);
        let refusal = "Switching to Position is currently not available";
        said(&mut session, refusal, 20 * S + 50_000);
        assert_eq!(
            done(&ack(&mut session, 20 * S + 100_000)),
            [("position".into(), CommandOutcome::Rejected(refusal.into()))]
        );

        // The next change straight after is not refused in those words.
        send(&mut session, "again", "Offboard", 20 * S + 200_000);
        assert!(done(&ack(&mut session, 20 * S + 250_000)).is_empty());
        let refusal = "Switching to Offboard is currently not available";
        assert_eq!(
            done(&said(&mut session, refusal, 20 * S + 300_000)),
            [("again".into(), CommandOutcome::Rejected(refusal.into()))]
        );

        // Nothing said, and its heartbeats stay in Mission: refused.
        send(&mut session, "altitude", "Altitude", 30 * S);
        ack(&mut session, 30 * S + 100_000);
        beat(&mut session, MISSION, 31 * S);
        assert!(done(&session.tick(32 * S)).is_empty(), "still waiting");
        assert_eq!(
            done(&session.tick(33 * S + 200_000)),
            [(
                "altitude".into(),
                CommandOutcome::Rejected("It stayed in Mission".into())
            )]
        );

        // No heartbeat came at all: accepted, as it said.
        send(&mut session, "hold", "Hold", 40 * S);
        ack(&mut session, 40 * S + 100_000);
        assert_eq!(
            done(&session.tick(43 * S + 200_000)),
            [("hold".into(), CommandOutcome::Accepted)]
        );
    }

    #[test]
    fn px4_reports_its_arming_checks_for_the_mode_it_is_in() {
        let mut session = Session::new(Config::default());
        let first = session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 0, PX4_HOLD),
            0,
        );
        assert!(
            commands(&first)
                .iter()
                .any(|(command, _)| *command == RUN_PREARM_CHECKS),
            "asked to report its checks now"
        );
        // Hold, not Position.
        let effects = session.ingest("l1", PEER, &px4_report(5, 16), 1_000);
        let heard = arming_reports(&effects);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].1.mode.as_deref(), Some("Hold"));
        assert_eq!(heard[0].1.can_arm, Some(true));
        assert_eq!(heard[0].1.checks.len(), 1);

        let again = session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 1, PX4_HOLD),
            2_000,
        );
        assert!(arming_reports(&again).is_empty(), "nothing new");
        let position = session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 2, 3 << 16),
            3_000,
        );
        let heard = arming_reports(&position);
        assert_eq!(heard.len(), 1, "{heard:?}");
        assert_eq!(heard[0].1.mode.as_deref(), Some("Position"));
        assert_eq!(heard[0].1.can_arm, Some(false));
    }

    #[test]
    fn px4_reports_again_under_its_lasting_id_and_after_a_restart() {
        let mut session = Session::new(Config::default());
        let first = session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 0, PX4_HOLD),
            0,
        );
        session.ingest("l1", PEER, &px4_report(5, 16), 1_000);

        // Its UID gives it its lasting id: the report again, under that id.
        let id_of = |effects: &[Effect]| {
            effects.iter().find_map(|effect| match effect {
                Effect::Vehicle(observation) => Some(observation.id.clone()),
                _ => None,
            })
        };
        let provisional = id_of(&first).unwrap();
        let identified = session.ingest(
            "l1",
            PEER,
            &crate::sim::autopilot_version_frame(1, 1, 0, 0xABCD, 0x010F_0000),
            1_500,
        );
        let lasting = id_of(&identified).unwrap();
        assert_ne!(lasting, provisional);
        let reported: Vec<&str> = arming_reports(&identified)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(reported, [lasting.as_str()]);

        // Restarted, it numbers its events from the start again.
        let attitude =
            |time_boot_ms| crate::sim::attitude_frame((1, 0), (0.0, 0.0, 0.0), time_boot_ms);
        session.ingest("l1", PEER, &attitude(50_000), 4_000);
        session.ingest("l1", PEER, &attitude(1_000), 5_000);
        // Nowhere it can arm, now.
        let effects = session.ingest("l1", PEER, &px4_report(5, 0), 6_000);
        let heard = arming_reports(&effects);
        assert_eq!(heard.len(), 1, "heard after the restart: {heard:?}");
        assert_eq!(heard[0].1.can_arm, Some(false));
    }

    #[test]
    fn px4_is_asked_for_its_estimator_and_wind_as_well() {
        let mut session = Session::new(Config::default());
        let first = session.ingest("l1", PEER, &crate::sim::px4_heartbeat_frame(1, 0, 0), 0);
        let asked: Vec<f32> = commands(&first)
            .into_iter()
            .filter(|(command, _)| *command == 511)
            .map(|(_, message_id)| message_id)
            .collect();
        assert_eq!(asked.len(), STREAM_RATES.len() + 2, "{asked:?}");
        assert!(asked.ends_with(&[230.0, 231.0]), "{asked:?}");
    }

    #[test]
    fn a_rover_or_boat_is_never_asked_for_terrain_and_a_plane_or_copter_still_is() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let terrain = [133, 136];
        let intervals = |effects: &[Effect]| -> Vec<(f64, f64)> {
            sends(effects)
                .into_iter()
                .filter_map(|bytes| match decode(bytes)?.message {
                    Message::CommandLong {
                        command: 511,
                        param1,
                        param2,
                        ..
                    } => Some((f64::from(param1), f64::from(param2))),
                    _ => None,
                })
                .collect()
        };
        let beat = |type_, component| {
            beat_of((1, component), type_, MavAutopilot::Ardupilotmega, false, 0)
        };
        let attitude =
            |time_boot_ms| crate::sim::attitude_frame((1, 0), (0.0, 0.0, 0.0), time_boot_ms);
        // What it is asked when first heard, when the autopilot takes over
        // from a component heard first, and when it restarts, and the rows
        // the session keeps for it.
        let asked = |type_| {
            let mut session = Session::new(Config::default());
            let first = intervals(&session.ingest("l1", PEER, &beat(type_, 1), 0));
            let kept: BTreeSet<u32> = session
                .vehicles
                .values()
                .flat_map(|vehicle| vehicle.streams.keys().copied())
                .collect();
            session.ingest("l1", PEER, &attitude(50_000), 1_000);
            let restarted = intervals(&session.ingest("l1", PEER, &attitude(1_000), 2_000));
            let mut session = Session::new(Config::default());
            session.ingest("l1", PEER, &beat(type_, 192), 0);
            let took_over = intervals(&session.ingest("l1", PEER, &beat(type_, 1), 10));
            (first, took_over, restarted, kept)
        };
        let table: Vec<(f64, f64)> = STREAM_RATES
            .iter()
            .map(|&(id, interval_us)| (f64::from(id), f64::from(interval_us)))
            .collect();
        let without_terrain: Vec<(f64, f64)> = STREAM_RATES
            .iter()
            .filter(|(id, _)| !terrain.contains(id))
            .map(|&(id, interval_us)| (f64::from(id), f64::from(interval_us)))
            .collect();
        for type_ in [MavType::GroundRover, MavType::SurfaceBoat] {
            let (first, took_over, restarted, kept) = asked(type_);
            assert_eq!(first, without_terrain, "{type_:?}");
            assert_eq!(took_over, without_terrain, "{type_:?} taken over");
            assert_eq!(restarted, without_terrain, "{type_:?} restarted");
            assert!(
                !kept.iter().any(|id| terrain.contains(id)),
                "{type_:?}: {kept:?}"
            );
        }
        for type_ in [
            MavType::FixedWing,
            MavType::VtolTiltrotor,
            MavType::Quadrotor,
            MavType::Helicopter,
        ] {
            let (first, took_over, restarted, kept) = asked(type_);
            assert_eq!(first, table, "{type_:?}");
            assert_eq!(took_over, table, "{type_:?} taken over");
            assert_eq!(restarted, table, "{type_:?} restarted");
            assert_eq!(
                kept,
                STREAM_RATES.iter().map(|(id, _)| *id).collect(),
                "{type_:?}"
            );
        }
    }

    #[test]
    fn stream_rates_are_reconciled_only_while_heartbeats_arrive_with_backoff() {
        let s = 1_000_000;
        let mut session = Session::new(Config::default());
        let rates = |effects: &[Effect]| {
            commands(effects)
                .into_iter()
                .filter(|(command, _)| *command == 511)
                .map(|(_, message_id)| message_id)
                .collect::<Vec<f32>>()
        };
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        assert_eq!(
            rates(&first),
            [
                33.0, 30.0, 1.0, 24.0, 74.0, 65.0, 36.0, 42.0, 62.0, 193.0, 241.0, 147.0, 137.0,
                245.0, 136.0, 87.0, 242.0, 49.0, 168.0, 132.0, 133.0, 162.0, 285.0
            ],
            "the whole table once"
        );
        converse(&mut session, &mut fake, first, 0);

        // Heartbeats on time, and every stream but ATTITUDE (30) arriving.
        let mut asked = Vec::new();
        for tick in 1..=100u64 {
            let now = tick * s / 2;
            session.ingest("l1", PEER, &fake.heartbeat(), now);
            #[allow(clippy::cast_precision_loss, reason = "test times are small")]
            let frames: Vec<Vec<u8>> = fake
                .telemetry(now as f64 / 1e6)
                .into_iter()
                .filter(|f| crate::framing::header(f).is_some_and(|h| h.message_id != 30))
                .collect();
            session.ingest("l1", PEER, &frames.concat(), now);
            for id in rates(&session.tick(now)) {
                asked.push((now / s, id));
            }
        }
        // After five seconds of silence, then 5 and 15 s later; the 60 s wait
        // runs past this test; nothing else is asked for again.
        let times: Vec<u64> = asked.iter().map(|(t, _)| *t).collect();
        assert!(asked.iter().all(|(_, id)| *id == 30.0), "{asked:?}");
        assert_eq!(times.len(), 3, "{asked:?}");
        assert_eq!(times[0], 5, "wait past five seconds before recovering");
        assert_eq!(times[1] - times[0], 5);
        assert_eq!(times[2] - times[1], 15);

        // While the vehicle is stale nothing is asked for.
        let quiet = session.tick(60 * s);
        assert!(rates(&quiet).is_empty());
    }

    #[test]
    fn a_resumed_position_stream_can_be_recovered_after_another_interruption() {
        let s = 1_000_000;
        // Resume during the final backoff, and after the stream was marked
        // unavailable. Neither state should survive proof that it works.
        for resumed_at in [27u64, 90] {
            let mut session = Session::new(Config::default());
            let mut fake = FakeVehicle::new(1, 0xABCD);
            let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
            converse(&mut session, &mut fake, first, 0);
            let mut requests = 0;
            for second in 1..=resumed_at + 6 {
                let now = second * s;
                session.ingest("l1", PEER, &fake.heartbeat(), now);
                #[allow(clippy::cast_precision_loss, reason = "test times are small")]
                let frames: Vec<Vec<u8>> = fake
                    .telemetry(second as f64)
                    .into_iter()
                    .filter(|frame| {
                        second == resumed_at
                            || crate::framing::header(frame)
                                .is_some_and(|header| header.message_id != 33)
                    })
                    .collect();
                session.ingest("l1", PEER, &frames.concat(), now);
                let effects = session.tick(now);
                let requested = commands(&effects)
                    .iter()
                    .any(|(command, message_id)| *command == 511 && *message_id == 33.0);
                if second < resumed_at {
                    requests += usize::from(requested);
                }
                if second == resumed_at {
                    assert_eq!(requests, 3, "exhaust the first recovery attempts");
                    assert!(effects.iter().any(|effect| {
                        matches!(effect, Effect::Telemetry(update) if !update.positions.is_empty())
                    }));
                }
                if second == resumed_at + 5 {
                    assert!(!requested, "keep the five-second silence allowance");
                }
                if second == resumed_at + 6 {
                    assert!(requested, "recover again after resuming at {resumed_at}s");
                }
            }
        }
    }

    #[test]
    fn a_command_is_unicast_acknowledged_and_changes_what_the_heartbeat_says() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let order = |receipt: &str, command: Command| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: vid.clone(),
            command,
            force: false,
        };
        let sent = session.command(order("r1", Command::Arm), 10);
        let [
            Effect::Send {
                link_id,
                peer,
                bytes,
            },
        ] = sent.as_slice()
        else {
            panic!("{sent:?}");
        };
        assert_eq!(
            (link_id.as_str(), peer.as_str()),
            ("l1", PEER),
            "to its own peer"
        );
        let acks = fake.answer(bytes);
        let done = session.ingest("l1", PEER, &acks[0], 20);
        assert!(matches!(
            done.as_slice(),
            [Effect::CommandDone { receipt_id, outcome: CommandOutcome::Accepted, attempts: 1 }]
                if receipt_id == "r1"
        ));
        let seen = session.ingest("l1", PEER, &fake.heartbeat(), 30);
        let observed = vehicles(&seen);
        assert_eq!(
            (observed[0].armed, observed[0].mode.as_deref()),
            (true, Some("STABILIZE"))
        );

        let sent = session.command(
            order(
                "r2",
                Command::SetMode {
                    mode: "LOITER".into(),
                },
            ),
            40,
        );
        let Effect::Send { bytes, .. } = &sent[0] else {
            panic!()
        };
        session.ingest("l1", PEER, &fake.answer(bytes)[0], 50);
        let seen = session.ingest("l1", PEER, &fake.heartbeat(), 60);
        assert_eq!(vehicles(&seen)[0].mode.as_deref(), Some("LOITER"));
    }

    /// UXD-248: the target component of each `command` that `effects` send.
    fn command_targets(effects: &[Effect], command: u16) -> Vec<u8> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Send { bytes, .. } => Some(crate::framing::split(bytes).frames),
                _ => None,
            })
            .flatten()
            .filter_map(|frame| match decode(frame).map(|d| d.message) {
                Some(Message::CommandLong { command: sent, .. }) if sent == command => {
                    Some(if usize::from(frame[1]) > 31 {
                        frame[10 + 31]
                    } else {
                        0
                    })
                }
                _ => None,
            })
            .collect()
    }

    fn commands_done(effects: &[Effect]) -> Vec<(String, CommandOutcome, u8)> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::CommandDone {
                    receipt_id,
                    outcome,
                    attempts,
                } => Some((receipt_id.clone(), outcome.clone(), *attempts)),
                _ => None,
            })
            .collect()
    }

    /// UXD-248: a copter whose autopilot is heard at `component` of
    /// system 1, told to arm, which is sent to that component.
    fn arming_at(component: u8) -> Session {
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &crate::sim::heartbeat_frame(1, component, 0), 0);
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let sent = session.command(
            CommandOrder {
                receipt_id: "arm".into(),
                vehicle_id,
                command: Command::Arm,
                force: false,
            },
            10,
        );
        assert_eq!(command_targets(&sent, 400), [component]);
        session
    }

    fn arm_ack(session: &mut Session, from: (u8, u8), result: u8, at: u64) -> Vec<Effect> {
        session.ingest(
            "l1",
            PEER,
            &crate::sim::command_ack_frame(from.0, from.1, (255, 190), 0, 400, result),
            at,
        )
    }

    /// UXD-248: a gimbal's or a camera's ack of the same command id, accepted
    /// or refused, is not the autopilot's answer. The autopilot's own is.
    #[test]
    fn another_components_ack_does_not_answer_the_autopilots_command() {
        for component in [154, 100] {
            for result in [0, 4] {
                let mut session = arming_at(1);
                let other = arm_ack(&mut session, (1, component), result, 20);
                assert_eq!(commands_done(&other), [], "{component} said {result}");
                assert_eq!(
                    commands_done(&arm_ack(&mut session, (1, 1), 0, 30)),
                    [("arm".to_owned(), CommandOutcome::Accepted, 1)]
                );
            }
        }
    }

    /// UXD-248: an ack from another system on the same link, even from its
    /// component 1, is not the commanded vehicle's.
    #[test]
    fn another_systems_ack_does_not_answer_the_command() {
        let mut session = arming_at(1);
        assert_eq!(commands_done(&arm_ack(&mut session, (2, 1), 0, 20)), []);
        assert_eq!(
            commands_done(&arm_ack(&mut session, (1, 1), 0, 30)),
            [("arm".to_owned(), CommandOutcome::Accepted, 1)]
        );
    }

    /// UXD-248: a vehicle whose autopilot is heard at component 0 is sent
    /// its commands at 0, the broadcast component. Only the autopilot's ack
    /// answers one, never a gimbal's that heard the broadcast.
    #[test]
    fn a_command_sent_to_component_0_is_answered_by_the_autopilot_alone() {
        let mut session = arming_at(0);
        assert_eq!(commands_done(&arm_ack(&mut session, (1, 154), 0, 20)), []);
        assert_eq!(
            commands_done(&arm_ack(&mut session, (1, 0), 0, 30)),
            [("arm".to_owned(), CommandOutcome::Accepted, 1)]
        );
    }

    /// UXD-248: `IN_PROGRESS` from another component is not the autopilot
    /// working on the command. It is sent again and times out exactly as
    /// when nothing answers.
    #[test]
    fn another_components_in_progress_does_not_hold_off_the_retries() {
        let timeout = Config::default().command_timeout_us;
        let run = |progress_from: Option<u8>| {
            let mut session = arming_at(1);
            let (mut resent, mut done) = (Vec::new(), Vec::new());
            for step in 1..=4u64 {
                let at = 10 + step * timeout;
                if let Some(component) = progress_from {
                    done.extend(commands_done(&arm_ack(
                        &mut session,
                        (1, component),
                        5,
                        at - 1,
                    )));
                }
                let effects = session.tick(at);
                if !command_targets(&effects, 400).is_empty() {
                    resent.push(step);
                }
                done.extend(commands_done(&effects));
            }
            (resent, done)
        };
        let silent = run(None);
        assert_eq!(
            silent,
            (
                vec![1, 2],
                vec![("arm".to_owned(), CommandOutcome::Timeout, 3)]
            )
        );
        assert_eq!(run(Some(154)), silent);
        assert_eq!(
            run(Some(1)),
            (vec![], vec![]),
            "the autopilot's own holds them off"
        );
    }

    /// UXD-248: a PX4 mode change is judged after the autopilot's own ack,
    /// not a gimbal's of the same command id.
    #[test]
    fn a_px4_mode_change_waits_for_the_autopilots_own_ack() {
        let mut session = Session::new(Config::default());
        session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 0, PX4_HOLD),
            0,
        );
        let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        session.command(
            CommandOrder {
                receipt_id: "mission".into(),
                vehicle_id,
                command: Command::SetMode {
                    mode: "Mission".into(),
                },
                force: false,
            },
            10,
        );
        let ack = |session: &mut Session, component: u8, at: u64| {
            session.ingest(
                "l1",
                PEER,
                &crate::sim::command_ack_frame(1, component, (255, 190), 0, MAV_CMD_DO_SET_MODE, 0),
                at,
            )
        };
        assert_eq!(commands_done(&ack(&mut session, 154, 20)), []);
        assert!(session.mode_checks.is_empty(), "not accepted by a gimbal");
        assert_eq!(session.commands.len(), 1, "still waiting for the autopilot");
        assert_eq!(commands_done(&ack(&mut session, 1, 30)), []);
        assert_eq!(
            session.mode_checks.len(),
            1,
            "accepted, waiting for its heartbeat"
        );
        assert!(session.commands.is_empty());
    }

    fn submarine_go_to_fixture(simulated: bool) -> (Session, CommandOrder) {
        let mut session = Session::new(Config::default());
        if simulated {
            session.simulated.insert("l1".into());
        }
        session.ingest("l1", PEER, &crate::sim::heartbeat_frame(1, 1, 0), 1_000);
        let vehicle = session.vehicles.values_mut().next().unwrap();
        vehicle.observation.vehicle_type = "Submarine".into();
        vehicle.position = Some((37.763_932, -122.385_804, 1_000));
        vehicle.heading = Some((91.0, 1_000));
        let order = CommandOrder {
            receipt_id: "goto".into(),
            vehicle_id: vehicle.observation.id.clone(),
            command: Command::GoTo {
                latitude_deg: 37.765_026_5,
                longitude_deg: -122.384_205_6,
                altitude_m: -5.0,
                altitude_frame: AltitudeFrame::AboveHome,
                loiter_radius_m: None,
                heading: None,
            },
            force: false,
        };
        (session, order)
    }

    fn submarine_ack(session: &mut Session, command: u16, result: u8, at: u64) -> Vec<Effect> {
        session.ingest(
            "l1",
            PEER,
            &crate::sim::command_ack_frame(1, 1, (255, 190), 0, command, result),
            at,
        )
    }

    #[test]
    fn simulated_submarine_go_to_faces_the_target_after_the_destination_is_accepted() {
        let (mut session, order) = submarine_go_to_fixture(true);
        assert!(matches!(
            session.command(order.clone(), 2_000).as_slice(),
            [Effect::Send { .. }]
        ));
        let yaw = submarine_ack(&mut session, 192, 0, 3_000);
        let [Effect::Send { bytes, .. }] = yaw.as_slice() else {
            panic!("{yaw:?}")
        };
        let frames = crate::framing::split(bytes).frames;
        let Message::CommandLong {
            command,
            param1,
            param2,
            ..
        } = decode(frames[0]).unwrap().message
        else {
            panic!("not yaw")
        };
        assert_eq!(command, 115);
        assert!((param1 - 49.1).abs() < 0.5, "bearing {param1}");
        assert_eq!(param2, 0.0);
        assert_eq!(
            &bytes[18..26],
            &[0; 8],
            "absolute yaw with no forced direction"
        );
        // Keep the original command reserved while heading is pending.
        assert!(matches!(
            session.command(order, 3_100).as_slice(),
            [Effect::CommandDone {
                outcome: CommandOutcome::NotSent(_),
                ..
            }]
        ));
        assert!(
            matches!(submarine_ack(&mut session, 115, 0, 4_000).as_slice(),
            [Effect::CommandDone { receipt_id, outcome: CommandOutcome::Accepted, attempts: 2 }] if receipt_id == "goto")
        );
    }

    #[test]
    fn submarine_heading_choices_capture_current_yaw_and_validate_explicit_bearings() {
        use uxduck_core::domain::command::GoToHeading;
        for (heading, expected) in [
            (GoToHeading::FaceDestination, 49.1),
            (GoToHeading::KeepCurrent, 91.0),
            (GoToHeading::Set { degrees: 125.0 }, 125.0),
        ] {
            // Explicit heading choices also work on a real ArduSub; legacy
            // omitted headings keep the existing real-vehicle behavior.
            let (mut session, mut order) = submarine_go_to_fixture(false);
            if let Command::GoTo {
                heading: choice, ..
            } = &mut order.command
            {
                *choice = Some(heading);
            }
            let sent = session.command(order, 2_000);
            assert!(matches!(sent.as_slice(), [Effect::Send { .. }]), "{sent:?}");
            let yaw = submarine_ack(&mut session, 192, 0, 3_000);
            let [Effect::Send { bytes, .. }] = yaw.as_slice() else {
                panic!("{yaw:?}")
            };
            let frames = crate::framing::split(bytes).frames;
            let Message::CommandLong {
                command: 115,
                param1,
                ..
            } = decode(frames[0]).unwrap().message
            else {
                panic!("not yaw")
            };
            assert!((param1 - expected).abs() < 0.5, "{heading:?}: {param1}");
        }
        for degrees in [-1.0, 361.0, f64::NAN] {
            let (mut session, mut order) = submarine_go_to_fixture(true);
            if let Command::GoTo { heading, .. } = &mut order.command {
                *heading = Some(GoToHeading::Set { degrees });
            }
            assert!(matches!(session.command(order, 2_000).as_slice(),
                [Effect::CommandDone { outcome: CommandOutcome::NotSent(why), .. }] if why.contains("0 to 360")));
        }
        // Keeping a heading must never silently use an old target heading.
        let (mut session, mut order) = submarine_go_to_fixture(true);
        session.vehicles.values_mut().next().unwrap().heading = None;
        if let Command::GoTo { heading, .. } = &mut order.command {
            *heading = Some(GoToHeading::KeepCurrent);
        }
        assert!(matches!(session.command(order, 2_000).as_slice(),
            [Effect::CommandDone { outcome: CommandOutcome::NotSent(why), .. }] if why.contains("fresh heading")));
        // A depth-only default faces the captured heading, not a stale yaw target.
        let (mut session, mut order) = submarine_go_to_fixture(true);
        if let Command::GoTo {
            latitude_deg,
            longitude_deg,
            ..
        } = &mut order.command
        {
            *latitude_deg = 37.763_932;
            *longitude_deg = -122.385_804;
        }
        session.command(order, 2_000);
        let yaw = submarine_ack(&mut session, 192, 0, 3_000);
        let [Effect::Send { bytes, .. }] = yaw.as_slice() else {
            panic!("{yaw:?}")
        };
        let frames = crate::framing::split(bytes).frames;
        assert!(matches!(
            decode(frames[0]).unwrap().message,
            Message::CommandLong {
                command: 115,
                param1: 91.0,
                ..
            }
        ));
    }

    #[test]
    fn submarine_go_to_rejections_and_heading_timeouts_are_visible() {
        let (mut session, order) = submarine_go_to_fixture(true);
        session.command(order, 2_000);
        assert!(matches!(
            submarine_ack(&mut session, 192, 2, 3_000).as_slice(),
            [Effect::CommandDone {
                outcome: CommandOutcome::Rejected(_),
                attempts: 1,
                ..
            }]
        ));
        let (mut session, order) = submarine_go_to_fixture(true);
        session.command(order, 2_000);
        submarine_ack(&mut session, 192, 0, 3_000);
        assert!(
            matches!(submarine_ack(&mut session, 115, 2, 4_000).as_slice(),
            [Effect::CommandDone { outcome: CommandOutcome::Rejected(why), attempts: 2, .. }] if why.contains("destination accepted. Heading refused"))
        );
        let (mut session, order) = submarine_go_to_fixture(true);
        session.config.command_attempts = 1;
        session.command(order, 2_000);
        submarine_ack(&mut session, 192, 0, 3_000);
        let effects = session.tick(3_000 + session.config.command_timeout_us);
        assert!(effects.iter().any(|effect| matches!(effect,
            Effect::CommandDone { outcome: CommandOutcome::Rejected(why), attempts: 2, .. } if why.contains("Heading command timed out"))));
    }

    #[test]
    fn submarine_heading_requires_fresh_position_and_leaves_real_vehicles_alone() {
        for position in [None, Some((37.7, -122.4, 0))] {
            let (mut session, order) = submarine_go_to_fixture(true);
            session.vehicles.values_mut().next().unwrap().position = position;
            assert!(matches!(session.command(order, 6_000_000).as_slice(),
                [Effect::CommandDone { outcome: CommandOutcome::NotSent(why), .. }] if why.contains("fresh fused position")));
        }
        let (mut session, order) = submarine_go_to_fixture(false);
        session.vehicles.values_mut().next().unwrap().position = None;
        session.command(order, 2_000);
        assert!(matches!(
            submarine_ack(&mut session, 192, 0, 3_000).as_slice(),
            [Effect::CommandDone {
                outcome: CommandOutcome::Accepted,
                attempts: 1,
                ..
            }]
        ));
        assert_eq!(heading_to(37.7, -122.4, 37.7, -122.4), None);
        assert!((heading_to(0.0, 179.9, 0.0, -179.9).unwrap() - 90.0).abs() < 0.01);
    }

    #[test]
    fn a_disarm_cancels_a_simulated_submarines_pending_heading() {
        for yaw_sent in [false, true] {
            let (mut session, order) = submarine_go_to_fixture(true);
            session.command(order.clone(), 2_000);
            if yaw_sent {
                submarine_ack(&mut session, 192, 0, 3_000);
            }
            let disarm = CommandOrder {
                command: Command::Disarm,
                receipt_id: "stop".into(),
                ..order
            };
            session.command(disarm, 4_000);
            if yaw_sent {
                assert!(submarine_ack(&mut session, 115, 0, 5_000).is_empty());
                assert!(session.commands.iter().all(|p| p.command != 115));
            } else {
                assert!(matches!(
                    submarine_ack(&mut session, 192, 0, 5_000).as_slice(),
                    [Effect::CommandDone {
                        outcome: CommandOutcome::Accepted,
                        ..
                    }]
                ));
            }
        }
    }

    #[test]
    fn px4_takes_off_to_home_plus_the_height_and_shows_its_modes() {
        use crate::sim::{global_position_frame, px4_heartbeat_frame};
        let mut session = Session::new(Config::default());
        // AUTO.LOITER, as PX4 holds on the ground.
        let seen = session.ingest("l1", PEER, &px4_heartbeat_frame(1, 0, 0x0304_0000), 0);
        assert_eq!(vehicles(&seen)[0].mode.as_deref(), Some("Hold"));
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let take_off = |receipt: &str| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: vid.clone(),
            command: Command::take_off(20.0),
            force: false,
        };
        let refused = session.command(take_off("r1"), 10);
        assert!(matches!(
            refused.as_slice(),
            [Effect::CommandDone { outcome: CommandOutcome::NotSent(why), .. }] if why.contains("home")
        ));

        // On the ground 584 m above sea level.
        session.ingest("l1", PEER, &global_position_frame(1, 1, 584_000, 0), 20);
        let sent = session.command(take_off("r2"), 30);
        let [Effect::Send { bytes, .. }] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        let frames = crate::framing::split(bytes).frames;
        let Some(decoded) = decode(frames[0]) else {
            panic!("not a frame")
        };
        let Message::CommandLong {
            command, param7, ..
        } = decoded.message
        else {
            panic!("{:?}", decoded.message);
        };
        assert_eq!(command, 22);
        assert!((param7 - 604.0).abs() < 0.01, "{param7}");
    }

    #[test]
    fn px4_goes_to_a_height_above_home_as_one_above_the_sea() {
        use crate::sim::{global_position_frame, px4_heartbeat_frame};
        use uxduck_core::domain::telemetry::AltitudeFrame;
        let send = |home_known: bool, altitude_m: f64, altitude_frame: AltitudeFrame| {
            let mut session = Session::new(Config::default());
            session.ingest("l1", PEER, &px4_heartbeat_frame(1, 0, 0x0304_0000), 0);
            if home_known {
                // Home 584 m above the sea, the vehicle 20 m over it.
                session.ingest(
                    "l1",
                    PEER,
                    &global_position_frame(1, 1, 604_000, 20_000),
                    10,
                );
            }
            let vehicle_id = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
            let command = Command::GoTo {
                latitude_deg: -35.36,
                longitude_deg: 149.17,
                altitude_m,
                altitude_frame,
                loiter_radius_m: None,
                heading: None,
            };
            session.command(
                CommandOrder {
                    receipt_id: "r1".into(),
                    vehicle_id,
                    command,
                    force: false,
                },
                20,
            )
        };
        let not_sent = |effects: &[Effect], words: &str| {
            matches!(
                effects,
                [Effect::CommandDone { outcome: CommandOutcome::NotSent(why), .. }] if why.contains(words)
            )
        };
        let sent_as = |effects: &[Effect]| {
            let [Effect::Send { bytes, .. }] = effects else {
                panic!("{effects:?}");
            };
            let decoded = decode(crate::framing::split(bytes).frames[0]).expect("a frame");
            let Message::CommandInt {
                command, frame, z, ..
            } = decoded.message
            else {
                panic!("{:?}", decoded.message);
            };
            assert_eq!(command, 192);
            (frame, z)
        };
        let unknown = send(false, 30.0, AltitudeFrame::AboveHome);
        assert!(not_sent(&unknown, "home"), "{unknown:?}");
        let (frame, z) = sent_as(&send(true, 30.0, AltitudeFrame::AboveHome));
        assert_eq!(frame, 5);
        assert!((z - 614.0).abs() < 0.01, "{z}");
        let (frame, z) = sent_as(&send(true, 650.0, AltitudeFrame::Amsl));
        assert_eq!(frame, 5);
        assert!((z - 650.0).abs() < 0.01, "{z}");
        let terrain = send(true, 30.0, AltitudeFrame::AboveGround);
        assert!(not_sent(&terrain, "terrain"), "{terrain:?}");
    }

    #[test]
    fn a_place_above_the_sea_or_the_terrain_goes_in_its_frame_and_the_fake_vehicle_keeps_it() {
        use uxduck_core::domain::telemetry::AltitudeFrame;
        // Home is 584 m above the sea, the ground under it 4 m lower.
        for (frame, altitude_m, wire_frame, above_home_m) in [
            (AltitudeFrame::Amsl, 634.0, 5, 50.0),
            (AltitudeFrame::AboveGround, 24.0, 11, 20.0),
        ] {
            let mut session = Session::new(Config::default());
            let mut fake = FakeVehicle::new(1, 0xABCD);
            let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
            converse(&mut session, &mut fake, first, 0);
            let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
            let _ = fake.telemetry(10.0);
            let sent = session.command(
                CommandOrder {
                    receipt_id: "r1".into(),
                    vehicle_id: vid,
                    command: Command::GoTo {
                        latitude_deg: -35.36,
                        longitude_deg: 149.17,
                        altitude_m,
                        altitude_frame: frame,
                        loiter_radius_m: None,
                        heading: None,
                    },
                    force: false,
                },
                20_000_000,
            );
            let [Effect::Send { bytes, .. }] = sent.as_slice() else {
                panic!("{sent:?}");
            };
            let decoded = decode(crate::framing::split(bytes).frames[0]).expect("a frame");
            let Message::CommandInt {
                frame: sent_frame,
                z,
                ..
            } = decoded.message
            else {
                panic!("{:?}", decoded.message);
            };
            assert_eq!(sent_frame, wire_frame);
            assert!((f64::from(z) - altitude_m).abs() < 0.01, "{z}");
            assert_eq!(fake.answer(bytes).len(), 1);
            let height = fake
                .telemetry(200.0)
                .iter()
                .find_map(|frame| match decode(frame)?.message {
                    Message::GlobalPositionInt { relative_alt, .. } => {
                        Some(f64::from(relative_alt) / 1000.0)
                    }
                    _ => None,
                })
                .expect("a height");
            assert!((height - above_home_m).abs() < 0.1, "{frame:?}: {height}");
        }
    }

    #[test]
    fn a_place_goes_as_a_command_int_and_the_fake_vehicle_flies_there() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, &mut fake, first, 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let position = |fake: &mut FakeVehicle, t_s: f64| -> (f64, f64) {
            fake.telemetry(t_s)
                .iter()
                .find_map(|frame| match decode(frame)?.message {
                    Message::GlobalPositionInt { lat, lon, .. } => {
                        Some((f64::from(lat) / 1e7, f64::from(lon) / 1e7))
                    }
                    _ => None,
                })
                .expect("a position")
        };
        // Flying its circle when the place comes.
        let start = position(&mut fake, 10.0);
        let to = (-35.36, 149.17);
        let sent = session.command(
            CommandOrder {
                receipt_id: "r1".into(),
                vehicle_id: vid,
                command: Command::GoTo {
                    latitude_deg: to.0,
                    longitude_deg: to.1,
                    altitude_m: 30.0,
                    altitude_frame: uxduck_core::domain::telemetry::AltitudeFrame::AboveHome,
                    loiter_radius_m: None,
                    heading: None,
                },
                force: false,
            },
            20_000_000,
        );
        let [Effect::Send { bytes, .. }] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        let frames = crate::framing::split(bytes).frames;
        let decoded = decode(frames[0]).expect("a frame");
        let Message::CommandInt {
            command,
            frame,
            x,
            y,
            z,
            ..
        } = decoded.message
        else {
            panic!("{:?}", decoded.message);
        };
        assert_eq!(
            (command, frame, x, y),
            (192, 6, -353_600_000, 1_491_700_000)
        );
        assert!((z - 30.0).abs() < 0.01, "{z}");

        // The fake vehicle takes it, goes GUIDED, and the receipt is accepted.
        let replies = fake.answer(bytes);
        assert_eq!((replies.len(), fake.mode), (1, 4));
        let done = session.ingest("l1", PEER, &replies[0], 21_000_000);
        assert!(
            done.iter().any(|effect| matches!(
                effect,
                Effect::CommandDone {
                    outcome: CommandOutcome::Accepted,
                    ..
                }
            )),
            "{done:?}"
        );

        // Then it flies straight there and holds.
        let metres_to = |(lat, lon): (f64, f64)| {
            ((lat - to.0) * 111_320.0).hypot((lon - to.1) * 111_320.0 * to.0.to_radians().cos())
        };
        let on_the_way = position(&mut fake, 30.0);
        assert!(metres_to(on_the_way) < metres_to(start) - 100.0);
        let arrived = position(&mut fake, 200.0);
        assert!(metres_to(arrived) < 0.1, "{arrived:?}");
        assert_eq!(position(&mut fake, 260.0), arrived);
        // Sent to LOITER, it leaves the place.
        let loiter = crate::sim::command_long_frame(
            255,
            1,
            1,
            1,
            176,
            [1.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            0,
        );
        fake.answer(&loiter);
        assert_eq!(fake.mode, 5);
        assert!(metres_to(position(&mut fake, 261.0)) > 100.0);
    }

    #[test]
    fn a_refusal_a_timeout_and_a_vehicle_with_no_address() {
        let config = Config::default();
        let mut session = Session::new(config);
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.refuses_arm = true;
        session.ingest("l1", PEER, &fake.heartbeat(), 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let order = |receipt: &str| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: vid.clone(),
            command: Command::Arm,
            force: false,
        };
        let sent = session.command(order("r1"), 0);
        let Effect::Send { bytes, .. } = &sent[0] else {
            panic!()
        };
        let done = session.ingest("l1", PEER, &fake.answer(bytes)[0], 10);
        assert!(matches!(
            done.as_slice(),
            [Effect::CommandDone { outcome: CommandOutcome::Rejected(reason), .. }] if reason == "Denied"
        ));

        // Silence: sent three times in all, then a timeout.
        session.command(order("r2"), 100);
        let mut transmissions = 1;
        let mut outcome = None;
        for step in 1..=10u64 {
            for effect in session.tick(100 + step * config.command_timeout_us) {
                match effect {
                    Effect::Send { .. } => transmissions += 1,
                    Effect::CommandDone {
                        outcome: o,
                        attempts,
                        ..
                    } => outcome = Some((o, attempts)),
                    _ => {}
                }
            }
        }
        assert_eq!(transmissions, 3);
        assert_eq!(outcome, Some((CommandOutcome::Timeout, 3)));

        let nowhere = session.command(
            CommandOrder {
                receipt_id: "r3".into(),
                vehicle_id: "unknown".into(),
                command: Command::Rtl,
                force: false,
            },
            0,
        );
        assert!(matches!(
            nowhere.as_slice(),
            [Effect::CommandDone {
                outcome: CommandOutcome::NotSent(_),
                attempts: 0,
                ..
            }]
        ));
    }

    /// S188: a motor test is sent once, never again after its timeout, and
    /// a newer one (a renewal, or the stop) replaces one still waiting.
    #[test]
    fn a_motor_test_is_sent_once_and_replaced_by_a_newer_one() {
        let config = Config::default();
        let mut session = Session::new(config);
        let mut fake = FakeVehicle::new(1, 0xABCD);
        session.ingest("l1", PEER, &fake.heartbeat(), 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let order = |receipt: &str, throttle: f32| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: vid.clone(),
            command: Command::Long {
                command: 209,
                params: vec![1.0, 0.0, throttle, 1.0, 0.0, 1.0],
            },
            force: false,
        };
        let sent = session.command(order("spin", 5.0), 100);
        assert!(matches!(sent.as_slice(), [Effect::Send { .. }]));
        // The stop, while the spin waits for its answer: the spin is
        // dropped, the stop sent at once.
        let stop = session.command(order("stop", 0.0), 200);
        assert!(
            matches!(
                stop.as_slice(),
                [
                    Effect::CommandDone { receipt_id, outcome: CommandOutcome::NotSent(_), .. },
                    Effect::Send { .. },
                ] if receipt_id == "spin"
            ),
            "{stop:?}"
        );
        // Never sent again: one timeout, after one try.
        let mut transmissions = 0;
        let mut outcome = None;
        for step in 1..=10u64 {
            for effect in session.tick(200 + step * config.command_timeout_us) {
                match effect {
                    Effect::Send { .. } => transmissions += 1,
                    Effect::CommandDone {
                        receipt_id,
                        outcome: o,
                        attempts,
                    } => outcome = Some((receipt_id, o, attempts)),
                    _ => {}
                }
            }
        }
        assert_eq!(transmissions, 0);
        assert_eq!(
            outcome,
            Some(("stop".to_owned(), CommandOutcome::Timeout, 1))
        );
    }

    #[test]
    fn rc_receiver_rssi_reaches_telemetry_without_a_telemetry_modem() {
        use mavio::dialects::ardupilotmega::messages::RcChannels;

        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        for (at, rssi, expected, pct) in [
            (100, 127, Some(127.0), Some(50.0)),
            (200, 0, Some(0.0), Some(0.0)),
            (300, 100, Some(100.0), Some(39.0)),
            (400, 254, Some(254.0), Some(100.0)),
            (500, 255, None, None),
        ] {
            let frame = crate::sim::frame(
                1,
                1,
                0,
                &RcChannels {
                    chancount: 1,
                    chan1_raw: 1500,
                    rssi,
                    ..RcChannels::default()
                },
            );
            session.ingest("l1", PEER, &frame, at);
            let effects = session.tick(at);
            let telemetry = effects
                .iter()
                .find_map(|effect| match effect {
                    Effect::Telemetry(telemetry) => Some(telemetry),
                    _ => None,
                })
                .expect("receiver channels must produce telemetry");
            let signal = telemetry
                .items
                .iter()
                .find(|item| item.key == "rc.rssi")
                .expect("RC_CHANNELS.rssi must reach the header's receiver signal item");
            assert_eq!(signal.value, expected);
            assert_eq!(signal.unit, uxduck_core::domain::telemetry::Unit::None);
            let percent = telemetry
                .items
                .iter()
                .find(|item| item.key == "rc.rssi_pct")
                .expect("an ArduPilot receiver's RSSI must also come as a percentage (FB-212)");
            assert_eq!(percent.value, pct, "{rssi} of 254");
            assert_eq!(percent.unit, uxduck_core::domain::telemetry::Unit::Percent);
            assert!(
                telemetry
                    .items
                    .iter()
                    .any(|item| item.key == "rc.1" && item.value == Some(1500.0))
            );
            assert!(
                !telemetry
                    .items
                    .iter()
                    .any(|item| item.key == "link.rssi_pct"),
                "receiver RSSI must not impersonate a telemetry modem"
            );
        }
    }

    /// A battery's level comes from the vehicle's autopilot alone (UXD-222,
    /// UXD-253): a smart battery's bridge at another component id still
    /// reports its readings, but its charge state and faults are not the
    /// vehicle's.
    #[test]
    fn a_batterys_level_comes_from_the_autopilot_alone() {
        use mavio::dialects::ardupilotmega::enums::{MavBatteryChargeState, MavBatteryFault};
        use mavio::dialects::ardupilotmega::messages::BatteryStatus;

        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), 0);
        let status = |charge_state| BatteryStatus {
            current_consumed: 1234,
            charge_state,
            fault_bitmask: MavBatteryFault::from_bits_truncate(16),
            ..BatteryStatus::default()
        };
        let items = |session: &mut Session, component, charge_state, at| {
            let frame = crate::sim::frame(1, component, 0, &status(charge_state));
            session.ingest("l1", PEER, &frame, at);
            session
                .tick(at)
                .into_iter()
                .find_map(|effect| match effect {
                    Effect::Telemetry(telemetry) => Some(telemetry.items),
                    _ => None,
                })
                .unwrap_or_default()
        };
        let bridge = items(&mut session, 180, MavBatteryChargeState::Critical, 100);
        assert!(
            bridge
                .iter()
                .any(|i| i.key == "battery.consumed_mah" && i.value == Some(1234.0)),
            "its readings still count: {bridge:?}"
        );
        assert!(
            !bridge
                .iter()
                .any(|i| i.key == "battery.charge_state" || i.key == "battery.faults"),
            "not its level: {bridge:?}"
        );
        let autopilot = items(&mut session, 1, MavBatteryChargeState::Low, 200);
        let state = autopilot
            .iter()
            .find(|i| i.key == "battery.charge_state")
            .expect("the autopilot's level");
        assert_eq!(
            (state.value, state.text.as_deref()),
            (Some(2.0), Some("Low"))
        );
        assert!(autopilot.iter().any(|i| i.key == "battery.faults"
            && i.text.as_deref() == Some("Over temperature")));
    }

    #[test]
    fn every_rate_controller_sample_reaches_the_tick_uncoalesced() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, &mut fake, first, 0);
        session.tick(5);
        let rates = [0.1_f32, 0.2, 0.3];
        for (n, desired) in rates.into_iter().enumerate() {
            let sequence = u8::try_from(n).unwrap();
            let frame = crate::sim::pid_tuning_frame((1, sequence), 1, desired, desired / 2.0);
            session.ingest("l1", PEER, &frame, 10 + u64::from(sequence));
        }
        let samples: Vec<_> = session
            .tick(30)
            .into_iter()
            .filter_map(|e| match e {
                Effect::TuningSamples { samples, .. } => Some(samples),
                _ => None,
            })
            .flatten()
            .map(|s| (s.t_us, s.desired))
            .collect();
        let degrees = rates.map(|r| f64::from(r).to_degrees());
        assert_eq!(
            samples,
            [(10, degrees[0]), (11, degrees[1]), (12, degrees[2])]
        );
        assert!(
            !session
                .tick(40)
                .iter()
                .any(|e| matches!(e, Effect::TuningSamples { .. }))
        );
    }

    #[test]
    fn telemetry_is_produced_and_coalesced_per_tick() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, &mut fake, first, 0);
        assert!(
            session
                .ingest("l1", PEER, &fake.telemetry(0.0).concat(), 10)
                .is_empty(),
            "telemetry waits for the tick"
        );
        session.ingest("l1", PEER, &fake.telemetry(15.0).concat(), 20);
        let effects = session.tick(30);
        let telemetry: Vec<&VehicleTelemetry> = effects
            .iter()
            .filter_map(|e| {
                if let Effect::Telemetry(t) = e {
                    Some(t)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(telemetry.len(), 1);
        let t = telemetry[0];
        let sources: Vec<&str> = t.positions.iter().map(|p| p.source.as_str()).collect();
        assert_eq!(sources, ["fused", "gps"]);
        let fused = &t.positions[0];
        // A quarter of the way round: due east of home.
        assert!(
            (fused.latitude_deg - -35.363_261).abs() < 1e-5,
            "{}",
            fused.latitude_deg
        );
        assert!(fused.longitude_deg > 149.165_23);
        assert_eq!(
            fused.altitudes[1].frame,
            uxduck_core::domain::telemetry::AltitudeFrame::AboveHome
        );
        assert!((fused.altitudes[1].meters - 30.0).abs() < 1e-6);
        // The fake vehicle's terrain lies 4 m under home, so the fused
        // position gains a third altitude, above the ground.
        assert_eq!(fused.altitudes[2].frame, AltitudeFrame::AboveGround);
        assert!(
            (fused.altitudes[2].meters - 34.0).abs() < 1e-3,
            "{}",
            fused.altitudes[2].meters
        );
        assert!(
            (t.items.iter().find(|i| i.key == "terrain.altitude_msl_m"))
                .and_then(|i| i.value)
                .is_some_and(|v| (v - 580.0).abs() < 1e-3)
        );
        // Every frame of the fused position is an item too (FB-191).
        let altitude = |key: &str| {
            t.items
                .iter()
                .find(|i| i.key == key)
                .and_then(|i| i.value)
                .unwrap_or(f64::NAN)
        };
        assert!((altitude("altitude.relative_m") - 30.0).abs() < 1e-3);
        assert!((altitude("altitude.amsl_m") - fused.altitudes[0].meters).abs() < 1e-9);
        assert!((altitude("altitude.above_terrain_m") - 34.0).abs() < 1e-3);
        let heading = fused.heading_deg.unwrap_or_default();
        assert!((heading - 180.0).abs() < 0.1, "{heading}");
        let item = |key: &str| t.items.iter().find(|i| i.key == key).cloned();
        assert_eq!(item("gps.fix").and_then(|i| i.text).as_deref(), Some("3D"));
        assert_eq!(item("gps.satellites").and_then(|i| i.value), Some(14.0));
        // The autopilot's state from its heartbeat, for the failsafe alarm.
        assert_eq!(
            item("system.status").and_then(|i| i.text).as_deref(),
            Some("Standby")
        );
        assert!(
            item("battery.voltage_v")
                .and_then(|i| i.value)
                .is_some_and(|v| v > 12.0)
        );
        assert!(
            (item("attitude.roll_deg")
                .and_then(|i| i.value)
                .unwrap_or_default()
                - 12.0)
                .abs()
                < 0.01
        );
        assert_eq!(
            t.items
                .iter()
                .filter(|i| i.key == "throttle.output_pct")
                .count(),
            1,
            "two frames of one kind in a tick coalesce"
        );
        assert!(
            !session
                .tick(40)
                .iter()
                .any(|e| matches!(e, Effect::Telemetry(_))),
            "nothing new, nothing sent"
        );
    }

    /// Plays sends to the fake and its replies back until both are quiet;
    /// returns everything else that happened.
    #[test]
    fn the_altitude_above_terrain_item_has_no_value_without_fresh_terrain() {
        use mavio::dialects::ardupilotmega::messages::TerrainReport;

        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, &mut fake, first, 0);
        let (lat, lon) = (-353_632_610, 1_491_652_300);
        let position = |session: &mut Session, now_us: u64| {
            let frame =
                crate::sim::global_position_at_frame((1, 0), (lat, lon), (614_000, 30_000), 1000);
            session.ingest("l1", PEER, &frame, now_us);
        };
        let terrain = |session: &mut Session, spacing: u16, now_us: u64| {
            let report = TerrainReport {
                lat,
                lon,
                spacing,
                terrain_height: 580.0,
                current_height: 34.0,
                pending: 0,
                loaded: 56,
            };
            session.ingest("l1", PEER, &crate::sim::frame(1, 1, 0, &report), now_us);
        };
        // What one tick says: the altitude above sea level, and the altitude
        // above terrain as an item and as a frame of the fused position.
        let read = |session: &mut Session, now_us: u64| {
            let effects = session.tick(now_us);
            let t = effects
                .iter()
                .find_map(|e| match e {
                    Effect::Telemetry(t) => Some(t.clone()),
                    _ => None,
                })
                .unwrap();
            let item = |key: &str| t.items.iter().find(|i| i.key == key).cloned();
            let frame = t
                .positions
                .iter()
                .find(|p| p.source == "fused")
                .and_then(|p| {
                    p.altitudes
                        .iter()
                        .find(|a| a.frame == AltitudeFrame::AboveGround)
                })
                .map(|a| a.meters);
            (
                item("altitude.amsl_m").and_then(|i| i.value),
                item("altitude.above_terrain_m").map(|i| (i.value, i.label, i.unit)),
                frame,
            )
        };

        // A vehicle that never sent terrain has no such item at all.
        position(&mut session, 10);
        let (amsl, above, frame) = read(&mut session, 20);
        assert_eq!(amsl, Some(614.0));
        assert_eq!((above, frame), (None, None));

        terrain(&mut session, 100, 30);
        position(&mut session, 40);
        let (_, above, frame) = read(&mut session, 50);
        let label = "Altitude above terrain".to_owned();
        assert_eq!(above, Some((Some(34.0), label.clone(), Unit::Meter)));
        assert_eq!(frame, Some(34.0));

        // Five seconds on, the terrain is stale: unknown, not the old height.
        position(&mut session, 5_000_041);
        let (_, above, frame) = read(&mut session, 5_000_050);
        assert_eq!(above, Some((None, label.clone(), Unit::Meter)));
        assert_eq!(frame, None);

        // No terrain data where the vehicle is (spacing 0) is unknown too.
        terrain(&mut session, 0, 5_000_060);
        position(&mut session, 5_000_070);
        let (_, above, frame) = read(&mut session, 5_000_080);
        assert_eq!(above, Some((None, label, Unit::Meter)));
        assert_eq!(frame, None);
    }

    fn converse(
        session: &mut Session,
        fake: &mut FakeVehicle,
        effects: Vec<Effect>,
        now_us: u64,
    ) -> Vec<Effect> {
        let mut pending = effects;
        let mut rest = Vec::new();
        for _ in 0..10_000 {
            if pending.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for effect in pending {
                match effect {
                    Effect::Send { bytes, .. } => {
                        for reply in fake.answer(&bytes) {
                            next.extend(session.ingest("l1", PEER, &reply, now_us));
                        }
                    }
                    other => rest.push(other),
                }
            }
            pending = next;
        }
        rest
    }

    fn identified(fake: &mut FakeVehicle) -> (Session, String) {
        let mut session = Session::new(Config::default());
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        converse(&mut session, fake, first, 0);
        let vid = session
            .vehicle_at("l1", PEER, fake.system_id)
            .unwrap()
            .to_owned();
        (session, vid)
    }

    /// PX4 says where its general metadata is, which says where its
    /// parameters' is, each read by FTP and unpacked (ADR-0021 P12). One
    /// that never says is asked three times.
    #[test]
    fn a_px4_vehicle_gives_its_parameter_metadata_by_ftp() {
        let xz = |text: &str| {
            let mut out = Vec::new();
            lzma_rs::xz_compress(&mut text.as_bytes(), &mut out).unwrap();
            out
        };
        let parameters = r#"{"version": 1, "parameters": [{"name": "MPC_XY_CRUISE", "shortDesc": "Default horizontal velocity in autonomous modes", "group": "Multicopter Position Control", "category": "Standard", "type": "Float", "default": 5.0}]}"#;
        let said = |fake: &mut FakeVehicle| {
            let (mut session, vid) = identified(fake);
            let mut said = Vec::new();
            let mut asks = 0;
            for second in 1..40 {
                let now_us = second * 1_000_000;
                let effects = session.tick(now_us);
                asks += sends(&effects)
                    .iter()
                    .filter(|bytes| {
                        matches!(
                            decode(bytes).map(|d| d.message),
                            Some(Message::CommandLong { command: 512, param1, .. })
                                if (param1 - 397.0).abs() < f32::EPSILON
                        )
                    })
                    .count();
                for effect in converse(&mut session, fake, effects, now_us) {
                    if let Effect::ParameterMetadata { vehicle_id, result } = effect {
                        assert_eq!(vehicle_id, vid);
                        said.push(result);
                    }
                }
            }
            (said, asks)
        };
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.make_px4(false, true);
        fake.ftp = true;
        fake.files.files.insert(
            crate::sim::PX4_GENERAL_METADATA.into(),
            xz(r#"{"version": 1, "metadataTypes": [{"type": 1, "fileCrc": 1, "uri": "mftp://etc/extras/parameters.json.xz"}]}"#),
        );
        fake.files
            .files
            .insert("/etc/extras/parameters.json.xz".into(), xz(parameters));
        assert_eq!(said(&mut fake), (vec![Ok(parameters.to_owned())], 1));

        let mut silent = FakeVehicle::new(1, 0xABCD);
        silent.make_px4(false, true);
        assert_eq!(
            said(&mut silent),
            (vec![Err("it didn't say where they are".to_owned())], 3)
        );
    }

    /// PX4 answers no request for its parameters while its start script
    /// runs, and sends the ones the script changes by itself. It goes on
    /// being asked, until it must have started.
    #[test]
    fn a_px4_that_is_still_starting_is_asked_for_its_parameters_until_it_gives_them() {
        let px4 = || {
            let mut fake = FakeVehicle::new(1, 0xABCD);
            fake.make_px4(false, true);
            fake
        };
        // When the download ends, in seconds since the boot, and how, for a
        // PX4 heard from `heard` on that answers from `started` on.
        let ends = |heard: u32, started: Option<u32>| {
            let at = |s: u32| 100_000_000 + u64::from(s) * 1_000_000;
            let mut fake = px4();
            fake.starting = true;
            let mut session = Session::new(Config::default());
            let mut first = session.ingest("l1", PEER, &fake.heartbeat(), at(heard));
            let attitude = crate::sim::attitude_frame((1, 0), (0.0, 0.0, 0.0), heard * 1_000);
            first.extend(session.ingest("l1", PEER, &attitude, at(heard)));
            converse(&mut session, &mut fake, first, at(heard));
            let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
            let mut effects = session.download_parameters(&vid, at(heard));
            for s in heard..heard + 100 {
                fake.starting = started.is_none_or(|started| s < started);
                effects.extend(session.ingest("l1", PEER, &fake.heartbeat(), at(s)));
                for effect in converse(&mut session, &mut fake, effects, at(s)) {
                    if let Effect::Parameters { result, .. } = effect {
                        let names = |all: Vec<Param>| all.into_iter().map(|p| p.name).collect();
                        return (s, result.map(names));
                    }
                }
                if fake.starting {
                    // The last of the three in use so far.
                    let (name, kind) = ("SYS_AUTOSTART", crate::sim::INT32);
                    let own = crate::sim::param_value_frame(1, 1, 0, name, 0.0, kind, 3, 2);
                    session.ingest("l1", PEER, &own, at(s));
                }
                effects = session.tick(at(s + 1));
            }
            panic!("it is still being asked");
        };
        let every: Vec<String> = px4().parameters.into_iter().map(|p| p.0).collect();
        assert_eq!(ends(3, Some(25)), (25, Ok(every)));
        // One that never answers, and one that had started long ago.
        let few = || Failure::Rejected("received 1 of 3 parameters".into());
        assert_eq!(ends(3, None), (46, Err(few())));
        assert_eq!(ends(60, None), (72, Err(few())));
    }

    #[test]
    fn parameters_come_by_ftp_with_their_defaults() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        // Changed from its default before the download.
        let rtl = fake
            .parameters
            .iter()
            .position(|(n, _, _)| n == "RTL_ALT")
            .unwrap();
        fake.parameters[rtl].1 = 3000.0;
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        let done = converse(&mut session, &mut fake, started, 10);
        let Some(Effect::Parameters {
            result: Ok(all),
            defaults,
            ..
        }) = done.first()
        else {
            panic!("{done:?}");
        };
        assert_eq!(all.len(), crate::sim::FAKE_PARAMETERS.len());
        let value = |name: &str| all.iter().find(|p| p.name == name).unwrap().value;
        assert!((value("RTL_ALT") - 3000.0).abs() < f32::EPSILON);
        let default = crate::sim::FAKE_PARAMETERS
            .iter()
            .find(|(n, _, _)| *n == "RTL_ALT")
            .unwrap()
            .1;
        assert!((defaults["RTL_ALT"] - default).abs() < f32::EPSILON);
        assert_eq!(defaults.len(), all.len(), "every one with its default");
    }

    #[test]
    fn another_ground_station_id_is_sent_as_and_answered_to() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let mut session = Session::new(Config {
            gcs_system_id: 42,
            ..Config::default()
        });
        let first = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        assert!(
            sends(&first)
                .iter()
                .all(|bytes| decode(bytes).unwrap().system_id == 42),
            "everything goes from 42"
        );
        converse(&mut session, &mut fake, first, 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();

        // The fake answers 42, and the session takes the answer.
        let order = |receipt: &str| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: vid.clone(),
            command: Command::Arm,
            force: false,
        };
        let sent = session.command(order("r1"), 10);
        let [Effect::Send { bytes, .. }] = sent.as_slice() else {
            panic!("{sent:?}");
        };
        let acks = fake.answer(bytes);
        let Some(Message::CommandAck { target_system, .. }) = decode(&acks[0]).map(|d| d.message)
        else {
            panic!("not an ack");
        };
        assert_eq!(target_system, 42);
        let done = session.ingest("l1", PEER, &acks[0], 20);
        assert!(matches!(
            done.as_slice(),
            [Effect::CommandDone {
                outcome: CommandOutcome::Accepted,
                ..
            }]
        ));

        // An answer to 255, another ground station, is not ours.
        let sent = session.command(order("r2"), 30);
        let others = crate::sim::command_ack_frame(1, 1, (255, 190), 0, 400, 0);
        assert!(session.ingest("l1", PEER, &others, 40).is_empty());
        assert!(!sent.is_empty());

        // Parameters come by FTP, which checks who it is for.
        let started = session.download_parameters(&vid, 50);
        let done = converse(&mut session, &mut fake, started, 50);
        assert!(
            matches!(done.first(), Some(Effect::Parameters { result: Ok(_), .. })),
            "{done:?}"
        );

        // Changed while running, the next frame goes from the new id.
        session.set_gcs_system_id(7);
        let mode = CommandOrder {
            command: Command::SetMode {
                mode: "LOITER".into(),
            },
            ..order("r3")
        };
        let sent = session.command(mode, 60);
        let Some(Effect::Send { bytes, .. }) = sent.first() else {
            panic!("{sent:?}");
        };
        assert_eq!(decode(bytes).unwrap().system_id, 7);
    }

    #[test]
    fn the_parameter_file_comes_in_one_burst() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let file = fake.param_pck().len();
        assert!(
            file > fake.parameters.len() * 12,
            "longer than ArduPilot's estimate, {file} bytes"
        );
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        let done = converse(&mut session, &mut fake, started, 10);
        assert!(
            matches!(done.first(), Some(Effect::Parameters { result: Ok(_), .. })),
            "{done:?}"
        );
        // One burst brings it all, its end included; nothing read singly.
        assert_eq!((fake.files.bursts, fake.files.reads), (1, 0));
    }

    #[test]
    fn a_download_after_a_restart_comes_by_ftp_again() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        let done = converse(&mut session, &mut fake, started, 10);
        assert!(
            matches!(done.first(), Some(Effect::Parameters { result: Ok(_), .. })),
            "{done:?}"
        );
        fake.reboot();
        session.ingest("l1", PEER, &fake.heartbeat(), 5_000_000);
        let started = session.download_parameters(&vid, 5_000_000);
        let done = converse(&mut session, &mut fake, started, 5_000_000);
        assert!(
            matches!(done.first(), Some(Effect::Parameters { result: Ok(_), .. })),
            "second: {done:?}"
        );
    }

    #[test]
    fn a_param_pck_reads_back_as_written() {
        use crate::transfers::{encode_param_pck, parse_param_pck};
        // Enough parameters to cross a 512-byte block, names sharing prefixes.
        let params: Vec<_> = (0..80)
            .map(|i| {
                (
                    Param {
                        name: format!("WPNAV_PARAM_{i:02}"),
                        value: f32::from(u16::try_from(i).unwrap()) * 1.5,
                        kind: if i % 3 == 0 { 6 } else { 9 },
                    },
                    (i % 2 == 0).then_some(2.0),
                )
            })
            .collect();
        let back = parse_param_pck(&encode_param_pck(&params)).unwrap();
        assert_eq!(back.len(), params.len());
        for ((written, wdefault), (read, rdefault)) in params.iter().zip(&back) {
            assert_eq!(written.name, read.name);
            assert_eq!(written.kind, read.kind);
            assert!(
                (written.value.trunc() - read.value.trunc()).abs() < f32::EPSILON
                    || written.kind == 9
            );
            // A default where it differs; otherwise the value is its default.
            let expected = wdefault.filter(|d| (d - read.value).abs() > f32::EPSILON);
            assert_eq!(
                *rdefault,
                Some(expected.unwrap_or(read.value)),
                "{}",
                read.name
            );
        }
        assert!(parse_param_pck(&[0, 0, 0, 0, 0, 0]).is_err(), "not a pack");
    }

    #[test]
    fn parameters_download_through_a_lossy_link_and_a_write_is_confirmed() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.drops_every = Some(5);
        fake.ftp = false;
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        assert!(
            converse(&mut session, &mut fake, started, 10).is_empty(),
            "no FTP"
        );
        // FTP unanswered: sent three times, then the list, which arrives with gaps.
        let mut now = 10;
        for _ in 0..3 {
            now += 1_600_000;
            session.ingest("l1", PEER, &fake.heartbeat(), now);
            let tick = session.tick(now);
            let out = converse(&mut session, &mut fake, tick, now);
            assert!(!out.iter().any(|e| matches!(e, Effect::Parameters { .. })));
        }
        // After the gap, the missing ones are asked for by index.
        let tick = session.tick(now + 1_100_000);
        let done = converse(&mut session, &mut fake, tick, now + 1_100_000);
        let Some(Effect::Parameters {
            result: Ok(all), ..
        }) = done.iter().find(|e| matches!(e, Effect::Parameters { .. }))
        else {
            panic!("{done:?}");
        };
        assert_eq!(all.len(), crate::sim::FAKE_PARAMETERS.len());
        assert_eq!(all[1].name, "SYSID_THISMAV");

        let write = |name: &str, value: f32| Param {
            name: name.into(),
            value,
            kind: crate::sim::REAL32,
        };
        let sent = session.set_parameter("o1", &vid, write("WPNAV_SPEED", 750.0), false, 2_000_000);
        let done = converse(&mut session, &mut fake, sent, 2_000_000);
        assert!(
            matches!(
                done.as_slice(),
                [Effect::ParamWritten { order_id, result: Ok(p), attempts: 1 }, Effect::ParamValue { .. }]
                    if order_id == "o1" && p.value == 750.0
            ),
            "{done:?}"
        );
        // A read-only one comes back unchanged.
        let sent =
            session.set_parameter("o2", &vid, write("FORMAT_VERSION", 1.0), false, 3_000_000);
        let done = converse(&mut session, &mut fake, sent, 3_000_000);
        assert!(matches!(
            done.first(),
            Some(Effect::ParamWritten { result: Ok(p), .. }) if p.value == 120.0
        ));
        // Silence: three tries, then a timeout.
        fake.ignores_commands = true;
        let mut silent = FakeVehicle::new(1, 0xABCD);
        silent.parameters.clear();
        session.set_parameter("o3", &vid, write("RTL_ALT", 3000.0), false, 4_000_000);
        let mut outcome = None;
        for step in 1..=5u64 {
            for effect in session.tick(4_000_000 + step * 1_600_000) {
                if let Effect::ParamWritten {
                    result, attempts, ..
                } = effect
                {
                    outcome = Some((result, attempts));
                }
            }
        }
        assert_eq!(outcome, Some((Err(Failure::Timeout), 3)));
    }

    /// Every answer to a parameter write in `effects`, by its order.
    fn param_answers(effects: &[Effect]) -> Vec<(String, Result<f32, Failure>)> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::ParamWritten {
                    order_id, result, ..
                } => Some((order_id.clone(), result.clone().map(|p| p.value))),
                _ => None,
            })
            .collect()
    }

    fn real(name: &str, value: f32) -> Param {
        Param {
            name: name.into(),
            value,
            kind: crate::sim::REAL32,
        }
    }

    /// A write replaced by a newer write of the same parameter before the
    /// vehicle confirmed it is answered at once, and the newer one is
    /// confirmed as before (UXD-383). Each is answered once.
    #[test]
    fn a_replaced_parameter_write_is_answered_and_the_newer_one_confirms() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let (mut session, vid) = identified(&mut fake);
        // The first write's PARAM_SET goes unanswered.
        let first = session.set_parameter("o1", &vid, real("WPNAV_SPEED", 700.0), false, 1_000_000);
        assert!(param_answers(&first).is_empty(), "{first:?}");
        let second =
            session.set_parameter("o2", &vid, real("WPNAV_SPEED", 750.0), false, 1_200_000);
        assert_eq!(
            param_answers(&second),
            vec![(
                "o1".to_owned(),
                Err(Failure::NotSent("Replaced by a newer write".into()))
            )],
            "{second:?}"
        );
        assert!(
            second.iter().any(|e| matches!(e, Effect::Send { .. })),
            "the newer write is sent: {second:?}"
        );
        let sends = second
            .into_iter()
            .filter(|e| matches!(e, Effect::Send { .. }))
            .collect();
        let mut answers = param_answers(&converse(&mut session, &mut fake, sends, 1_200_000));
        for step in 1..=5u64 {
            answers.extend(param_answers(&session.tick(1_200_000 + step * 1_600_000)));
        }
        assert_eq!(answers, vec![("o2".to_owned(), Ok(750.0))]);
    }

    /// The vehicle's late answer to the replaced write changes nothing for
    /// its caller, who was answered once already (UXD-383). `PARAM_VALUE`
    /// names no write, so the first report after the newer write answers
    /// that one, as before.
    #[test]
    fn a_late_answer_to_a_replaced_parameter_write_answers_it_no_more() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let (mut session, vid) = identified(&mut fake);
        let count = u16::try_from(crate::sim::FAKE_PARAMETERS.len()).unwrap();
        session.set_parameter("o1", &vid, real("WPNAV_SPEED", 700.0), false, 1_000_000);
        let second =
            session.set_parameter("o2", &vid, real("WPNAV_SPEED", 750.0), false, 1_200_000);
        let mut answers = param_answers(&second);
        let old = crate::sim::param_value_frame(
            1,
            1,
            0,
            "WPNAV_SPEED",
            700.0,
            crate::sim::REAL32,
            count,
            0,
        );
        answers.extend(param_answers(&session.ingest("l1", PEER, &old, 1_300_000)));
        let new = crate::sim::param_value_frame(
            1,
            1,
            1,
            "WPNAV_SPEED",
            750.0,
            crate::sim::REAL32,
            count,
            0,
        );
        let reported = session.ingest("l1", PEER, &new, 1_400_000);
        assert!(
            reported
                .iter()
                .any(|e| matches!(e, Effect::ParamValue { param, .. } if param.value == 750.0)),
            "{reported:?}"
        );
        answers.extend(param_answers(&reported));
        for step in 1..=5u64 {
            answers.extend(param_answers(&session.tick(1_400_000 + step * 1_600_000)));
        }
        assert_eq!(
            answers,
            vec![
                (
                    "o1".to_owned(),
                    Err(Failure::NotSent("Replaced by a newer write".into()))
                ),
                ("o2".to_owned(), Ok(700.0)),
            ]
        );
    }

    /// A write waiting for the tick to go with others, replaced by a newer
    /// one of the same parameter, is answered at once, and only the newer
    /// one is sent and confirmed (UXD-383).
    #[test]
    fn a_replaced_queued_parameter_write_is_answered_and_the_newer_one_confirms() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        converse(&mut session, &mut fake, started, 10);
        let first = session.set_parameter("o1", &vid, real("WPNAV_SPEED", 700.0), true, 1_000_000);
        assert!(first.is_empty(), "it waits for the tick: {first:?}");
        let second = session.set_parameter("o2", &vid, real("WPNAV_SPEED", 750.0), true, 1_010_000);
        assert_eq!(
            param_answers(&second),
            vec![(
                "o1".to_owned(),
                Err(Failure::NotSent("Replaced by a newer write".into()))
            )],
            "{second:?}"
        );
        let tick = session.tick(1_100_000);
        let sent: Vec<Effect> = tick
            .iter()
            .filter(|e| matches!(e, Effect::Send { .. }))
            .cloned()
            .collect();
        let mut answers = param_answers(&tick);
        answers.extend(param_answers(&converse(
            &mut session,
            &mut fake,
            sent,
            1_100_000,
        )));
        for step in 1..=5u64 {
            answers.extend(param_answers(&session.tick(1_100_000 + step * 1_600_000)));
        }
        assert_eq!(answers, vec![("o2".to_owned(), Ok(750.0))]);
    }

    /// Parameters written together: they wait for the tick, and eight or
    /// more go up as one file.
    fn write_together(
        session: &mut Session,
        fake: &mut FakeVehicle,
        vid: &str,
        writes: &[(&str, f32, u8)],
        now_us: u64,
    ) -> Vec<Effect> {
        // Sent back to back, as the engine sends them, before any answer.
        let mut sent = Vec::new();
        for (i, (name, value, kind)) in writes.iter().enumerate() {
            let param = Param {
                name: (*name).into(),
                value: *value,
                kind: *kind,
            };
            sent.extend(session.set_parameter(&format!("o{i}"), vid, param, true, now_us));
        }
        let mut done = converse(session, fake, sent, now_us);
        let tick = session.tick(now_us + 100_000);
        done.extend(converse(session, fake, tick, now_us + 100_000));
        done
    }

    #[test]
    fn writes_made_together_go_up_as_one_file_and_are_read_back() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        converse(&mut session, &mut fake, started, 10);
        let writes: Vec<(&str, f32, u8)> = crate::sim::FAKE_PARAMETERS[3..14]
            .iter()
            .map(|(name, value, kind)| (*name, value + 1.0, *kind))
            .chain([("NOT_A_PARAMETER", 1.0, crate::sim::REAL32)])
            .collect();
        let done = write_together(&mut session, &mut fake, &vid, &writes, 1_000_000);
        let written: Vec<&Effect> = done
            .iter()
            .filter(|e| matches!(e, Effect::ParamWritten { .. }))
            .collect();
        assert_eq!(written.len(), writes.len(), "{done:?}");
        let confirmed = written
            .iter()
            .filter(|e| matches!(e, Effect::ParamWritten { result: Ok(_), .. }))
            .count();
        assert_eq!(confirmed, writes.len() - 1);
        assert!(done.iter().any(|e| matches!(
            e,
            Effect::ParamWritten { result: Err(Failure::Rejected(why)), .. }
                if why == "the vehicle has no parameter NOT_A_PARAMETER"
        )));
        // The read-back refreshes the whole set, defaults too.
        assert!(done.iter().any(|e| matches!(
            e,
            Effect::Parameters { result: Ok(all), defaults, .. }
                if all.len() == crate::sim::FAKE_PARAMETERS.len() && !defaults.is_empty()
        )));
        for (name, value, _) in &writes[..writes.len() - 1] {
            let held = fake.parameters.iter().find(|(n, _, _)| n == name).unwrap();
            assert!((held.1 - value).abs() < f32::EPSILON, "{name}");
        }
        // All twelve in one file, read back.
        assert_eq!(fake.files.param_uploads, 1);
        assert_eq!(fake.files.bursts, 2, "the download and the read-back");
    }

    #[test]
    fn a_few_writes_together_go_by_param_set() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        converse(&mut session, &mut fake, started, 10);
        let writes = [
            ("RTL_ALT", 2000.0, crate::sim::INT32),
            ("WPNAV_SPEED", 800.0, crate::sim::REAL32),
            ("LAND_SPEED", 40.0, crate::sim::INT16),
        ];
        let done = write_together(&mut session, &mut fake, &vid, &writes, 1_000_000);
        let values = done
            .iter()
            .filter(|e| matches!(e, Effect::ParamValue { .. }))
            .count();
        assert_eq!(values, 3, "each answered by PARAM_VALUE: {done:?}");
        assert_eq!(fake.files.bursts, 1, "no read-back");
        assert_eq!(fake.files.param_uploads, 0);
    }

    #[test]
    fn writes_not_asked_for_by_file_go_at_once() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        converse(&mut session, &mut fake, started, 10);
        let param = |name: &str| Param {
            name: name.into(),
            value: 1.0,
            kind: crate::sim::REAL32,
        };
        for (i, name) in ["WPNAV_SPEED", "WPNAV_ACCEL", "WPNAV_RADIUS"]
            .iter()
            .enumerate()
        {
            let sent = session.set_parameter(&format!("o{i}"), &vid, param(name), false, 20);
            assert!(!sent.is_empty(), "{name} sent at once");
        }
    }

    #[test]
    fn a_vehicle_without_parameters_by_file_gets_param_set_at_once() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let (mut session, vid) = identified(&mut fake);
        let param = |name: &str| Param {
            name: name.into(),
            value: 1.0,
            kind: crate::sim::REAL32,
        };
        let first = session.set_parameter("o1", &vid, param("WPNAV_SPEED"), true, 10);
        let second = session.set_parameter("o2", &vid, param("WPNAV_ACCEL"), true, 10);
        assert!(!first.is_empty() && !second.is_empty(), "both sent at once");
    }

    #[test]
    fn a_vehicles_files_are_listed_and_read_through_the_session() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.file(
            &vid,
            "l1",
            crate::files::Op::List {
                path: "/APM/LOGS".into(),
            },
            10,
        );
        let done = converse(&mut session, &mut fake, started, 10);
        // Four logs (the fourth a DataFlash log that reads, S212) and LASTLOG.TXT.
        assert!(done.iter().any(|e| matches!(
            e,
            Effect::File { event: crate::files::Event::Listed { entries, .. }, .. } if entries.len() == 5
        )), "{done:?}");
        let started = session.file(
            &vid,
            "r1",
            crate::files::Op::Read {
                path: "/APM/LOGS/00000002.BIN".into(),
                from: 0,
            },
            20,
        );
        let done = converse(&mut session, &mut fake, started, 20);
        let bytes: Vec<u8> = done
            .iter()
            .filter_map(|e| match e {
                Effect::File {
                    event: crate::files::Event::Data { bytes, .. },
                    ..
                } => Some(bytes.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(bytes, fake.files.files["/APM/LOGS/00000002.BIN"]);
        assert!(matches!(
            done.last(),
            Some(Effect::File {
                event: crate::files::Event::Done { result: Ok(()), .. },
                ..
            })
        ));
        let unknown = session.file(
            "nobody",
            "x",
            crate::files::Op::List { path: "/".into() },
            30,
        );
        assert!(matches!(
            unknown.as_slice(),
            [Effect::File {
                event: crate::files::Event::Done {
                    result: Err(Failure::NotSent(_)),
                    ..
                },
                ..
            }]
        ));
    }

    #[test]
    fn a_mission_goes_up_and_comes_back_down() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let item = |seq: u16, command: u16, z: f32| crate::decode::MissionItemInt {
            seq,
            frame: 3,
            command,
            current: false,
            autocontinue: true,
            params: [0.0; 4],
            x: -353_632_610,
            y: 1_491_652_300,
            z,
            mission_type: 0,
        };
        let plan = vec![
            item(0, 16, 0.0),
            item(1, 22, 20.0),
            item(2, 16, 30.0),
            item(3, 20, 0.0),
        ];
        // Progress as it goes (S127), apart from how each ends.
        let split = |effects: Vec<Effect>| -> (Vec<Effect>, Vec<Effect>) {
            effects
                .into_iter()
                .partition(|e| matches!(e, Effect::Progress { .. }))
        };
        let sent = session.upload_mission("u1", &vid, plan.clone(), 10);
        let (progress, done) = split(converse(&mut session, &mut fake, sent, 10));
        assert_eq!(
            done,
            [Effect::MissionUploaded {
                order_id: "u1".into(),
                result: Ok(())
            }]
        );
        assert!(
            matches!(
                progress.last(),
                Some(Effect::Progress {
                    transfer: TransferKind::MissionUpload,
                    done: 4,
                    total: Some(4),
                    attempt: 1,
                    ..
                })
            ),
            "{progress:?}"
        );
        assert_eq!(fake.mission, plan);
        let sent = session.download_mission(&vid, 20);
        let (progress, done) = split(converse(&mut session, &mut fake, sent, 20));
        assert!(
            matches!(done.as_slice(), [Effect::Mission { result: Ok(items), .. }] if *items == plan),
            "{done:?}"
        );
        assert!(progress.iter().any(|e| matches!(
            e,
            Effect::Progress {
                transfer: TransferKind::MissionDownload,
                done: 3,
                total: Some(4),
                ..
            }
        )));
        fake.mission_capacity = 2;
        let sent = session.upload_mission("u2", &vid, plan, 30);
        let (_, done) = split(converse(&mut session, &mut fake, sent, 30));
        assert!(matches!(
            done.as_slice(),
            [Effect::MissionUploaded { result: Err(Failure::Rejected(why)), .. }]
                if why == "No space for that many items"
        ));
    }

    #[test]
    fn a_fence_and_rally_points_go_up_and_come_back_as_their_own_kinds() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let corner = |seq: u16, x: i32, kind: u8, command: u16| crate::decode::MissionItemInt {
            seq,
            frame: 3,
            command,
            current: false,
            autocontinue: false,
            params: [3.0, 0.0, 0.0, 0.0],
            x,
            y: 1_491_652_300,
            z: 0.0,
            mission_type: kind,
        };
        let fence = vec![
            corner(0, -353_600_000, 1, 5001),
            corner(1, -353_700_000, 1, 5001),
            corner(2, -353_650_000, 1, 5001),
        ];
        let sent = session.upload_mission_part("f1", &vid, fence.clone(), 1, 10);
        let done: Vec<Effect> = converse(&mut session, &mut fake, sent, 10)
            .into_iter()
            .filter(|e| !matches!(e, Effect::Progress { .. }))
            .collect();
        assert_eq!(
            done,
            [Effect::MissionUploaded {
                order_id: "f1".into(),
                result: Ok(())
            }]
        );
        assert_eq!(fake.fence, fence);
        assert_eq!(fake.mission.len(), 1, "the mission is left as it was");
        let rally = vec![corner(0, -353_610_000, 2, 5100)];
        let sent = session.upload_mission_part("r1", &vid, rally.clone(), 2, 20);
        let _ = converse(&mut session, &mut fake, sent, 20);
        assert_eq!(fake.rally, rally);
        let sent = session.download_mission_part(&vid, 1, 30);
        let done: Vec<Effect> = converse(&mut session, &mut fake, sent, 30)
            .into_iter()
            .filter(|e| !matches!(e, Effect::Progress { .. }))
            .collect();
        assert!(
            matches!(done.as_slice(), [Effect::MissionPart { kind: 1, result: Ok(items), .. }] if *items == fence),
            "{done:?}"
        );
    }

    fn plan_item(seq: u16, kind: u8, command: u16) -> crate::decode::MissionItemInt {
        crate::decode::MissionItemInt {
            seq,
            frame: 3,
            command,
            current: false,
            autocontinue: true,
            params: [0.0; 4],
            x: -353_632_610 + i32::from(seq),
            y: 1_491_652_300,
            z: 20.0,
            mission_type: kind,
        }
    }

    fn mission_changed(effects: &[Effect]) -> bool {
        effects
            .iter()
            .any(|e| matches!(e, Effect::MissionChanged { .. }))
    }

    #[test]
    fn a_change_on_board_is_told_and_our_own_upload_is_not() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let heard = |session: &mut Session, fake: &mut FakeVehicle, at_s: u64| {
            session.ingest("l1", PEER, &fake.mission_current(), at_s * 1_000_000)
        };
        // The first is only noted: the mission is read at boot.
        assert!(!mission_changed(&heard(&mut session, &mut fake, 1)));
        assert!(!mission_changed(&heard(&mut session, &mut fake, 2)));
        // Our own upload moves the ids: taken quietly, up to a second after.
        let plan = vec![plan_item(0, 0, 16), plan_item(1, 0, 22)];
        let sent = session.upload_mission("u1", &vid, plan, 3_000_000);
        let done = converse(&mut session, &mut fake, sent, 3_000_000);
        assert!(
            done.iter()
                .any(|e| matches!(e, Effect::MissionUploaded { result: Ok(()), .. }))
        );
        for at_s in [3, 4, 5] {
            assert!(!mission_changed(&heard(&mut session, &mut fake, at_s)));
        }
        // Another ground station's fence.
        fake.replace_elsewhere(1, vec![plan_item(0, 1, 5001), plan_item(1, 1, 5001)]);
        assert_eq!(
            heard(&mut session, &mut fake, 6)
                .into_iter()
                .filter(|e| matches!(e, Effect::MissionChanged { .. }))
                .collect::<Vec<_>>(),
            [Effect::MissionChanged {
                vehicle_id: vid.clone()
            }]
        );
        // Told once.
        assert!(!mission_changed(&heard(&mut session, &mut fake, 7)));
        // Its mission, cleared elsewhere.
        fake.replace_elsewhere(0, vec![plan_item(0, 0, 16)]);
        assert!(mission_changed(&heard(&mut session, &mut fake, 8)));
        // A restart: what it reports next is only noted.
        fake.streams_on_request = false;
        let flown = |session: &mut Session, fake: &mut FakeVehicle, at_s: u32| {
            let mut effects = Vec::new();
            for frame in fake.telemetry(f64::from(at_s)) {
                if crate::framing::header(&frame).is_some_and(|h| h.message_id != 42) {
                    let at_us = u64::from(at_s) * 1_000_000;
                    effects.extend(session.ingest("l1", PEER, &frame, at_us));
                }
            }
            effects
        };
        let _ = flown(&mut session, &mut fake, 8);
        let _ = session.tick(8_000_000);
        fake.reboot();
        let after = flown(&mut session, &mut fake, 9);
        assert!(
            after.iter().any(|e| matches!(
                e,
                Effect::Booted {
                    restarted: true,
                    ..
                }
            )),
            "{after:?}"
        );
        fake.replace_elsewhere(2, vec![plan_item(0, 2, 5100)]);
        let restarted = session.ingest("l1", PEER, &fake.mission_current(), 9_500_000);
        assert!(!mission_changed(&restarted), "{restarted:?}");
    }

    #[test]
    fn without_plan_ids_only_a_new_mission_count_is_a_change() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.plan_ids = false;
        let (mut session, _) = identified(&mut fake);
        // No extension fields at all (MAVLink 1, an older autopilot): every
        // field after the item is zero, which says nothing.
        assert!(!mission_changed(&session.ingest(
            "l1",
            PEER,
            &fake.mission_current(),
            1_000_000
        )));
        fake.replace_elsewhere(0, vec![plan_item(0, 0, 16), plan_item(1, 0, 22)]);
        assert!(!mission_changed(&session.ingest(
            "l1",
            PEER,
            &fake.mission_current(),
            2_000_000
        )));
        // As ArduPilot sends it: a state, a count and no ids.
        fake.mission_state = 2;
        let heard = |session: &mut Session, fake: &mut FakeVehicle, at_s: u64| {
            session.ingest("l1", PEER, &fake.mission_current(), at_s * 1_000_000)
        };
        assert!(!mission_changed(&heard(&mut session, &mut fake, 3)));
        // The same count: nothing to tell it by.
        fake.replace_elsewhere(0, vec![plan_item(0, 0, 16), plan_item(5, 0, 16)]);
        fake.replace_elsewhere(1, vec![plan_item(0, 1, 5001)]);
        assert!(!mission_changed(&heard(&mut session, &mut fake, 4)));
        // A new count is a change.
        fake.replace_elsewhere(
            0,
            vec![
                plan_item(0, 0, 16),
                plan_item(1, 0, 22),
                plan_item(2, 0, 16),
            ],
        );
        assert!(mission_changed(&heard(&mut session, &mut fake, 5)));
    }

    #[test]
    fn a_mission_transfer_is_cancelled_with_the_protocol_s_cancel() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let item = |seq: u16| crate::decode::MissionItemInt {
            seq,
            frame: 3,
            command: 16,
            current: false,
            autocontinue: true,
            params: [0.0; 4],
            x: -353_632_610,
            y: 1_491_652_300,
            z: 30.0,
            mission_type: 0,
        };
        // Started, but the vehicle has not answered yet.
        let _ = session.upload_mission("u1", &vid, vec![item(0), item(1)], 10);
        let cancelled = session.cancel_transfer(&vid, TransferKind::MissionUpload);
        assert!(cancelled.iter().any(|e| matches!(e, Effect::Send { .. })));
        assert!(cancelled.iter().any(|e| matches!(
            e,
            Effect::MissionUploaded { order_id, result: Err(Failure::Rejected(why)) }
                if order_id == "u1" && why == "cancelled"
        )));
        // Nothing left to cancel; a download may start now.
        assert!(
            session
                .cancel_transfer(&vid, TransferKind::MissionUpload)
                .is_empty()
        );
        assert!(
            session
                .cancel_transfer(&vid, TransferKind::Parameters)
                .is_empty()
        );
    }

    /// A vehicle on since `on`, heard once a second: its heartbeat, its
    /// telemetry and its answers. Returns what was said.
    fn heard_for(
        session: &mut Session,
        fake: &mut FakeVehicle,
        seconds: std::ops::Range<u32>,
        on: u32,
    ) -> Vec<Effect> {
        fake.streams_on_request = false;
        let mut said = Vec::new();
        for second in seconds {
            let now = u64::from(second) * 1_000_000;
            let telemetry = fake.telemetry(f64::from(second - on)).concat();
            let mut heard = session.ingest("l1", PEER, &fake.heartbeat(), now);
            heard.extend(session.ingest("l1", PEER, &telemetry, now));
            heard.extend(session.tick(now));
            said.extend(converse(session, fake, heard, now));
        }
        said
    }

    /// A vehicle identified on a serial link, as UXDuck then knows it.
    fn on_serial(fake: &mut FakeVehicle) -> (Session, String) {
        let (mut session, id) = identified(fake);
        session.serial.insert("l1".into());
        session.set_known(vec![provisional_vid("l1", PEER, 1)]);
        (session, id)
    }

    /// The vehicles anything was said of, but that one is offline.
    fn told_of(said: &[Effect]) -> BTreeSet<String> {
        said.iter()
            .cloned()
            .filter_map(|mut effect| match &mut effect {
                Effect::Vehicle(v) => (v.presence != Presence::Offline).then(|| v.id.clone()),
                effect => said_of(effect).cloned(),
            })
            .collect()
    }

    /// How each vehicle was last said to be.
    fn left(said: &[Effect]) -> BTreeMap<String, Presence> {
        vehicles(said)
            .into_iter()
            .map(|v| (v.id.clone(), v.presence))
            .collect()
    }

    fn vid(uid: u64) -> String {
        vid_from_uid(uid, [0; 18]).unwrap()
    }

    /// Another vehicle plugged in where one was, with the same system id,
    /// without UXDuck restarting: the port closes and opens again, and the
    /// one heard there now is asked who it is (maintainer, 2026-12-23).
    #[test]
    fn another_vehicle_on_a_reopened_link_is_heard_as_itself() {
        let (mut session, a) = identified(&mut FakeVehicle::new(1, 0xAAAA));
        session.transport_lost("l1", 10_000_000);
        session.transport_restored("l1");
        let said = heard_for(&mut session, &mut FakeVehicle::new(1, 0xBBBB), 20..23, 15);
        let b = vid(0xBBBB);
        assert_eq!(session.vehicle_at("l1", PEER, 1), Some(b.as_str()));
        let left = left(&said);
        assert_eq!(left.get(&b), Some(&Presence::Online));
        assert_eq!(left.get(&a), Some(&Presence::Offline), "not left online");
    }

    /// The same over a radio, whose port stays open: the first vehicle is
    /// switched off and the second on, seen in its time since boot.
    #[test]
    fn another_vehicle_on_the_same_radio_is_heard_as_itself() {
        let mut first = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = identified(&mut first);
        heard_for(&mut session, &mut first, 1..60, 0);
        let said = heard_for(&mut session, &mut FakeVehicle::new(1, 0xBBBB), 65..68, 64);
        let b = vid(0xBBBB);
        assert_eq!(session.vehicle_at("l1", PEER, 1), Some(b.as_str()));
        let left = left(&said);
        assert_eq!(left.get(&b), Some(&Presence::Online));
        assert_eq!(left.get(&a), Some(&Presence::Offline));
    }

    /// On a serial link nothing the second vehicle sends is said of the
    /// first, however it was swapped: the port reopened, the first lost for
    /// long, or the second switched on within seconds, on for less time or
    /// for longer.
    #[test]
    fn another_vehicle_on_a_serial_link_is_never_said_to_be_the_first() {
        for (from, on, reopened) in [
            (65, 60, true),
            (90, 85, false),
            (62, 61, false),
            (62, 0, false),
        ] {
            let mut first = FakeVehicle::new(1, 0xAAAA);
            let (mut session, a) = on_serial(&mut first);
            heard_for(&mut session, &mut first, 30..60, 25);
            let mut before = Vec::new();
            for second in 60..from {
                before.extend(session.tick(u64::from(second) * 1_000_000));
            }
            if reopened {
                before.extend(session.transport_lost("l1", 64_000_000));
                session.transport_restored("l1");
            }
            let mut other = FakeVehicle::new(1, 0xBBBB);
            let said = heard_for(&mut session, &mut other, from..from + 3, on);
            let b = vid(0xBBBB);
            let case = format!("heard from {from} s, on since {on} s: {said:?}");
            assert_eq!(told_of(&said), BTreeSet::from([b.clone()]), "{case}");
            before.extend(said.iter().cloned());
            assert_eq!(
                left(&before),
                BTreeMap::from([
                    (a.clone(), Presence::Offline),
                    (b.clone(), Presence::Online)
                ]),
                "{case}"
            );
            assert!(
                vehicles(&said)
                    .iter()
                    .all(|v| v.id != b || v.aliases.is_empty()),
                "nor does it take the first one's earlier id: {case}"
            );
            // The first, plugged in again, is itself.
            session.transport_lost("l1", 100_000_000);
            session.transport_restored("l1");
            let said = heard_for(&mut session, &mut first, 110..113, 25);
            assert_eq!(told_of(&said), BTreeSet::from([a]), "{case}");
        }
    }

    /// A vehicle in flight, lost over a serial radio and heard again, is
    /// back by its time since boot alone: what UXDuck asks it may not get
    /// through.
    #[test]
    fn a_vehicle_lost_on_a_serial_link_is_back_by_its_time_since_boot() {
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = on_serial(&mut fake);
        heard_for(&mut session, &mut fake, 1..60, 0);
        let lost = session.tick(90_000_000);
        assert_eq!(left(&lost).get(&a), Some(&Presence::Offline));
        fake.answers_version = false;
        let back = heard_for(&mut session, &mut fake, 100..102, 0);
        assert_eq!(told_of(&back), BTreeSet::from([a.clone()]));
        assert_eq!(left(&back).get(&a), Some(&Presence::Online));
        assert!(
            !back.iter().any(|e| matches!(e, Effect::Booted { .. })),
            "it has not restarted: {back:?}"
        );
    }

    /// One that restarts on a serial radio is itself again once its UID
    /// says so, with its new boot.
    #[test]
    fn a_vehicle_that_restarts_on_a_serial_link_is_itself_again() {
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = on_serial(&mut fake);
        heard_for(&mut session, &mut fake, 1..60, 0);
        let said = heard_for(&mut session, &mut fake, 66..70, 64);
        assert_eq!(told_of(&said), BTreeSet::from([a.clone()]));
        assert_eq!(left(&said).get(&a), Some(&Presence::Online));
        let boots: Vec<u64> = said
            .iter()
            .filter_map(|e| match e {
                Effect::Booted {
                    boot_instant_us, ..
                } => Some(*boot_instant_us),
                _ => None,
            })
            .collect();
        assert_eq!(boots, [64_000_000], "{said:?}");
    }

    /// UXDuck started again, and heard at the address of a vehicle it knows
    /// is one that has not said its UID yet: nothing is said of it until it
    /// does, and then all of it, as itself.
    #[test]
    fn a_vehicle_at_a_known_ones_address_is_told_of_once_its_uid_arrives() {
        let provisional = provisional_vid("l1", PEER, 1);
        for uid in [0xAAAA, 0xBBBB] {
            let mut session = Session::new(Config::default());
            session.set_known(vec![provisional.clone()]);
            let mut fake = FakeVehicle::new(1, uid);
            let mut heard = session.ingest("l1", PEER, &fake.heartbeat(), 0);
            let text = status_text_frame(1, 7, 4, "EKF3 is using GPS", (0, 0));
            heard.extend(session.ingest("l1", PEER, &text, 0));
            assert_eq!(told_of(&heard), BTreeSet::new(), "{heard:?}");
            assert_eq!(session.vehicle_at("l1", PEER, 1), None);
            let said = converse(&mut session, &mut fake, heard, 0);
            assert_eq!(told_of(&said), BTreeSet::from([vid(uid)]));
            assert!(vehicles(&said).iter().all(|v| v.aliases.is_empty()));
            let at = |wanted: fn(&Effect) -> bool| said.iter().position(wanted);
            let vehicle = at(|e| matches!(e, Effect::Vehicle(_)));
            let text =
                at(|e| matches!(e, Effect::StatusText { text, .. } if text == "EKF3 is using GPS"));
            assert!(
                vehicle.is_some() && vehicle < text,
                "the vehicle, then what it said before: {said:?}"
            );
        }
    }

    /// One that never says its UID is not the vehicle known there. It is
    /// told of after a few seconds under an id of its own, the same each
    /// time, and is asked again now and then: an answer may get through
    /// later. The known one, plugged in again, does not take its record.
    #[test]
    fn a_vehicle_that_never_says_its_uid_is_one_of_its_own() {
        let provisional = provisional_vid("l1", PEER, 1);
        let own = crate::identity::apart_vid(&provisional);
        assert_ne!(own, provisional);
        let mut session = Session::new(Config::default());
        session.serial.insert("l1".into());
        session.set_known(vec![provisional]);
        let (mut asked, mut told) = (Vec::new(), None);
        for second in 0..70_u64 {
            let now = second * 1_000_000;
            let mut heard = session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), now);
            heard.extend(session.tick(now));
            if version_requests(&heard) > 0 {
                asked.push(second);
            }
            if let Some(seen) = vehicles(&heard).first() {
                assert_eq!((&seen.id, &seen.uid), (&own, &None));
                assert!(seen.aliases.is_empty());
                told.get_or_insert(second);
            }
        }
        assert_eq!(told, Some(5));
        assert_eq!(asked, [0, 1, 2, 3, 4, 34, 64]);

        session.transport_lost("l1", 80_000_000);
        session.transport_restored("l1");
        let said = heard_for(&mut session, &mut FakeVehicle::new(1, 0xAAAA), 90..93, 85);
        assert_eq!(told_of(&said), BTreeSet::from([vid(0xAAAA)]));
        assert!(vehicles(&said).iter().all(|v| v.aliases.is_empty()));
    }

    /// One that answers without a UID is told of at once: the vehicle known
    /// there has one.
    #[test]
    fn a_vehicle_that_answers_without_a_uid_is_one_of_its_own() {
        let provisional = provisional_vid("l1", PEER, 1);
        let mut session = Session::new(Config::default());
        session.set_known(vec![provisional.clone()]);
        let said = heard_for(&mut session, &mut FakeVehicle::new(1, 0), 0..1, 0);
        assert_eq!(
            told_of(&said),
            BTreeSet::from([crate::identity::apart_vid(&provisional)])
        );
    }

    /// One slow to say its UID was told of under an id of its own by then,
    /// which goes with it, and is not given to another after it.
    #[test]
    fn a_vehicle_slow_to_say_its_uid_takes_the_id_it_had_until_then() {
        let provisional = provisional_vid("l1", PEER, 1);
        let own = crate::identity::apart_vid(&provisional);
        let mut session = Session::new(Config::default());
        session.serial.insert("l1".into());
        session.set_known(vec![provisional.clone()]);
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        fake.answers_version = false;
        let said = heard_for(&mut session, &mut fake, 0..10, 0);
        assert_eq!(told_of(&said), BTreeSet::from([own.clone()]));
        fake.answers_version = true;
        let said = heard_for(&mut session, &mut fake, 10..40, 0);
        let last = vehicles(&said)
            .last()
            .map(|v| (v.id.clone(), v.aliases.clone()));
        assert_eq!(last, Some((vid(0xAAAA), vec![own.clone()])));
        assert!(
            said.iter().any(
                |e| matches!(e, Effect::Booted { vehicle_id, .. } if *vehicle_id == vid(0xAAAA))
            ),
            "its boot is announced for its lasting id"
        );

        session.set_known(vec![provisional, own.clone()]);
        session.transport_lost("l1", 50_000_000);
        session.transport_restored("l1");
        let mut other = FakeVehicle::new(1, 0xBBBB);
        other.answers_version = false;
        let said = heard_for(&mut session, &mut other, 60..70, 58);
        assert_eq!(
            told_of(&said),
            BTreeSet::from([crate::identity::apart_vid(&own)])
        );
    }

    /// Turns the link off and on again.
    fn turn_off_and_on(session: &mut Session, at_s: u64) {
        let serial = session.serial.contains("l1");
        session.transport_lost("l1", at_s * 1_000_000);
        session.close_link("l1");
        assert_eq!(session.vehicle_at("l1", PEER, 1), None);
        if serial {
            session.serial.insert("l1".into());
        }
        session.transport_restored("l1");
    }

    /// A link turned off and on again is as one gone silent: its vehicle is
    /// itself at its first heartbeat, even where UXDuck may not ask, and
    /// another there is itself once it says so.
    #[test]
    fn a_vehicle_on_a_link_turned_off_and_on_is_itself() {
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = identified(&mut fake);
        session.set_known(vec![provisional_vid("l1", PEER, 1)]);
        turn_off_and_on(&mut session, 10);
        let heard = session.ingest("l1", PEER, &fake.heartbeat(), 60_000_000);
        assert_eq!(told_of(&heard), BTreeSet::from([a.clone()]));
        assert_eq!(left(&heard).get(&a), Some(&Presence::Online));
        assert_eq!(version_requests(&heard), 1, "asked all the same");

        turn_off_and_on(&mut session, 70);
        let said = heard_for(&mut session, &mut FakeVehicle::new(1, 0xBBBB), 80..83, 75);
        assert_eq!(
            left(&said),
            BTreeMap::from([(a, Presence::Offline), (vid(0xBBBB), Presence::Online)])
        );
    }

    /// On a serial link it has to show that it is that vehicle, which its
    /// time since boot does where UXDuck may not ask, and nothing another
    /// sends is said of it.
    #[test]
    fn a_vehicle_on_a_serial_link_turned_off_and_on_shows_which_it_is() {
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = on_serial(&mut fake);
        heard_for(&mut session, &mut fake, 1..60, 0);
        turn_off_and_on(&mut session, 60);
        fake.answers_version = false;
        let heard = session.ingest("l1", PEER, &fake.heartbeat(), 90_000_000);
        assert_eq!(told_of(&heard), BTreeSet::new(), "{heard:?}");
        let said = heard_for(&mut session, &mut fake, 90..92, 0);
        assert_eq!(told_of(&said), BTreeSet::from([a]));

        turn_off_and_on(&mut session, 100);
        let said = heard_for(
            &mut session,
            &mut FakeVehicle::new(1, 0xBBBB),
            110..113,
            108,
        );
        assert_eq!(told_of(&said), BTreeSet::from([vid(0xBBBB)]));
    }

    /// What a person sends a vehicle that has gone silent goes to where it
    /// was last heard, but never to another heard there since, by any id the
    /// first has had, and what still waited for an answer is not tried again.
    #[test]
    fn a_command_for_the_vehicle_that_was_there_is_not_sent_to_another() {
        let mut fake = FakeVehicle::new(1, 0xAAAA);
        let (mut session, a) = on_serial(&mut fake);
        let provisional = provisional_vid("l1", PEER, 1);
        let own = crate::identity::apart_vid(&provisional);
        let rtl = |vehicle_id: &str| CommandOrder {
            receipt_id: "r1".into(),
            vehicle_id: vehicle_id.to_owned(),
            command: Command::Rtl,
            force: false,
        };
        let returns = |effects: &[Effect]| {
            let sent = commands(effects);
            sent.iter().filter(|(command, _)| *command == 20).count()
        };
        session.tick(60_000_000);
        assert_eq!(returns(&session.command(rtl(&a), 60_000_000)), 1);

        let mut after_a_restart = Session::new(Config::default());
        after_a_restart.set_known(vec![provisional.clone()]);
        for (mut session, waiting) in [(session, 1), (after_a_restart, 0)] {
            let mut heard = Vec::new();
            for second in 61..70 {
                let now = second * 1_000_000;
                heard.extend(session.ingest("l1", PEER, &heartbeat_frame(1, 1, 0), now));
                heard.extend(session.tick(now));
                for id in [&a, &provisional] {
                    let refused = session.command(rtl(id), now);
                    assert!(
                        matches!(
                            refused.as_slice(),
                            [Effect::CommandDone {
                                outcome: CommandOutcome::NotSent(_),
                                ..
                            }]
                        ),
                        "{id} at {second} s: {refused:?}"
                    );
                }
            }
            assert_eq!(returns(&heard), 0, "{heard:?}");
            assert_eq!(commands_done(&heard).len(), waiting, "{heard:?}");
            assert_eq!(returns(&session.command(rtl(&own), 70_000_000)), 1);
        }
    }

    /// A simulator's link runs one vehicle, which is itself at once, and
    /// another once it is started again.
    #[test]
    fn a_simulated_vehicle_is_not_waited_for() {
        let provisional = provisional_vid("l1", PEER, 1);
        let mut fake = FakeVehicle::new(1, 1);
        let mut session = Session::new(Config::default());
        session.set_known(vec![provisional.clone()]);
        for start in [0, 60_000_000] {
            session.simulated("l1");
            let heard = session.ingest("l1", PEER, &fake.heartbeat(), start);
            assert!(vehicles(&heard).iter().any(|v| v.id == provisional));
            converse(&mut session, &mut fake, heard, start);
            assert_ne!(session.vehicle_at("l1", PEER, 1), Some(&*provisional));
            session.close_link("l1");
        }
    }

    #[test]
    fn a_reboot_is_seen_in_time_since_boot_and_announced_after_identity() {
        let s = 1_000_000;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        // Streaming on through the restart, as a vehicle with its own
        // `SRn_` rates does; a copter is asked again (below).
        fake.streams_on_request = false;
        let (mut session, vid) = identified(&mut fake);
        let booted = |effects: &[Effect]| {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::Booted {
                        boot_instant_us, ..
                    } => Some(*boot_instant_us),
                    _ => None,
                })
                .collect::<Vec<u64>>()
        };
        // Ten seconds into its run, as the daemon first hears it.
        session.ingest("l1", PEER, &fake.telemetry(10.0).concat(), 100 * s);
        let first = session.tick(100 * s);
        assert_eq!(booted(&first), [90 * s], "announced once identified");
        session.ingest("l1", PEER, &fake.telemetry(12.0).concat(), 102 * s);
        assert!(booted(&session.tick(102 * s)).is_empty(), "same boot");

        fake.reboot();
        let after = session.ingest("l1", PEER, &fake.telemetry(13.0).concat(), 103 * s);
        assert_eq!(booted(&after), [102 * s]);
        let rates = commands(&after)
            .iter()
            .filter(|(command, _)| *command == 511)
            .count();
        assert_eq!(rates, STREAM_RATES.len(), "the whole rate table again");
        let _ = vid;
    }

    #[test]
    fn a_copter_that_restarts_forgets_its_rates_and_is_asked_again() {
        // ArduPilot keeps message intervals in memory only, and a copter's
        // own rates are all 0: after a restart it streams nothing. The
        // silence brings back the reconciled rows, their time since boot
        // shows the restart, and that brings back the whole table, the rows
        // sent only while set (wind, the rangefinder) too.
        let s = 1_000_000;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, _) = identified(&mut fake);
        let mut restarted = false;
        let mut keys = std::collections::BTreeSet::new();
        for tick in 1..=120u64 {
            let now = tick * s / 2;
            if tick == 60 {
                fake.reboot();
                keys.clear();
            }
            #[allow(clippy::cast_precision_loss, reason = "test times are small")]
            let frames = fake.telemetry(now as f64 / 1e6).concat();
            let mut effects = session.ingest("l1", PEER, &fake.heartbeat(), now);
            effects.extend(session.ingest("l1", PEER, &frames, now));
            effects.extend(session.tick(now));
            for effect in converse(&mut session, &mut fake, effects, now) {
                match effect {
                    Effect::Booted {
                        restarted: true, ..
                    } => restarted = true,
                    Effect::Telemetry(t) => keys.extend(t.items.into_iter().map(|i| i.key)),
                    _ => {}
                }
            }
        }
        assert!(restarted, "the restart is seen");
        for key in [
            "attitude.roll_deg",
            "wind.speed_mps",
            "rangefinder.distance_m",
        ] {
            assert!(keys.contains(key), "{key} not back: {keys:?}");
        }
    }

    #[test]
    fn a_vehicle_paused_while_the_computer_slept_has_not_restarted() {
        let s = 1_000_000;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.streams_on_request = false;
        let (mut session, _) = identified(&mut fake);
        let booted =
            |effects: &[Effect]| effects.iter().any(|e| matches!(e, Effect::Booted { .. }));
        session.ingest("l1", PEER, &fake.telemetry(10.0).concat(), 100 * s);
        assert!(booted(&session.tick(100 * s)));
        // An hour asleep: the simulator stopped with the computer, so its
        // time since boot carries on from 10 s.
        let woke = session.ingest("l1", PEER, &fake.telemetry(10.5).concat(), 3_700 * s);
        assert!(!booted(&woke), "paused, not restarted");
        assert!(!booted(&session.tick(3_700 * s)));
        // It goes on from its new boot instant, and a real restart is still seen.
        session.ingest("l1", PEER, &fake.telemetry(12.0).concat(), 3_701 * s);
        assert!(!booted(&session.tick(3_701 * s)));
        fake.reboot();
        assert!(booted(&session.ingest(
            "l1",
            PEER,
            &fake.telemetry(1.0).concat(),
            3_702 * s
        )));
    }

    #[test]
    fn manual_control_reaches_the_vehicle_and_its_absence_is_a_failsafe() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let _ = fake.telemetry(1.0);
        let download = session.download_parameters(&vid, 0);
        converse(&mut session, &mut fake, download, 1);
        let sent = session.manual_control(&vid, [100, -200, 500, 0]);
        converse(&mut session, &mut fake, sent, 10);
        assert_eq!(fake.manual, Some([100, -200, 500, 0]));
        assert!(session.manual_control("nobody", [0; 4]).is_empty());
        let _ = fake.telemetry(2.0);
        assert_eq!(fake.mode, 0, "still flown");
        let _ = fake.telemetry(1.0 + crate::sim::FAILSAFE_S + 0.1);
        assert_eq!(fake.mode, 6, "RTL once the sticks go quiet");
    }

    #[test]
    fn rc_overrides_include_auxiliary_and_release_only_our_channels() {
        let mut fake = FakeVehicle::new(1, 0xABC);
        let (mut session, vid) = identified(&mut fake);
        let download = session.download_parameters(&vid, 0);
        converse(&mut session, &mut fake, download, 1);
        let sent = session.pilot_control(&vid, [1000, -1000, 500, 1000], &[(5, -1000), (9, 1000)]);
        let [Effect::Send { bytes, .. }] = sent.as_slice() else {
            panic!("no pilot frame");
        };
        let message = decode(bytes).unwrap();
        assert_eq!(message.system_id, crate::GCS_SYSTEM_ID);
        let Message::RcChannelsOverride { target, channels } = message.message else {
            panic!("wrong pilot message");
        };
        assert_eq!(target, 1);
        assert_eq!(
            &channels[..9],
            &[1000, 1000, 1500, 2000, 1000, 65535, 65535, 65535, 2000]
        );
        let released = session.release_control(&vid);
        let [Effect::Send { bytes, .. }] = released.as_slice() else {
            panic!("no release");
        };
        let Message::RcChannelsOverride { channels, .. } = decode(bytes).unwrap().message else {
            panic!("wrong release");
        };
        assert_eq!(&channels[..9], &[0, 0, 0, 0, 0, 65535, 65535, 65535, 65534]);
        assert!(session.release_control(&vid).is_empty());
    }

    #[test]
    fn a_new_control_session_downloads_calibration_before_emitting_pwm() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let first = session.manual_control(&vid, [0, 0, 500, 0]);
        assert!(!first.iter().any(|effect| matches!(effect, Effect::Send {bytes,..} if matches!(decode(bytes).map(|d|d.message),Some(Message::RcChannelsOverride {..})))));
        converse(&mut session, &mut fake, first, 1);
        let calibrated = session.manual_control(&vid, [0, 0, 500, 0]);
        assert!(calibrated.iter().any(|effect| matches!(effect, Effect::Send {bytes,..} if matches!(decode(bytes).map(|d|d.message),Some(Message::RcChannelsOverride {..})))));
    }

    /// A radio calibration's values reach the overrides as the vehicle
    /// echoes them (S187, ADR-0005): a controller driving the vehicle, or
    /// one starting later, scales its sticks by the new ranges.
    #[test]
    fn written_rc_ranges_rescale_the_overrides_at_once() {
        let mut fake = FakeVehicle::new(1, 0xABC);
        fake.add_radio(false);
        let (mut session, vid) = identified(&mut fake);
        let download = session.download_parameters(&vid, 0);
        converse(&mut session, &mut fake, download, 1);
        let roll = |session: &mut Session| {
            let sent = session.pilot_control(&vid, [0, -1000, 0, 0], &[]);
            let [Effect::Send { bytes, .. }] = sent.as_slice() else {
                panic!("no pilot frame");
            };
            let Message::RcChannelsOverride { channels, .. } = decode(bytes).unwrap().message
            else {
                panic!("wrong pilot message");
            };
            channels[0]
        };
        // ArduPilot's defaults first.
        assert_eq!(roll(&mut session), 1100);
        for (n, (name, value)) in [("RC1_MIN", 1004.0), ("RC1_TRIM", 1498.0)]
            .into_iter()
            .enumerate()
        {
            let write = session.set_parameter(
                &format!("w{n}"),
                &vid,
                Param {
                    name: name.into(),
                    value,
                    kind: crate::sim::INT16,
                },
                false,
                2 + n as u64,
            );
            converse(&mut session, &mut fake, write, 2 + n as u64);
        }
        assert_eq!(roll(&mut session), 1004);
    }

    /// `RC_CHANNELS` is telemetry, `rc.1` and on, for the radio's bars
    /// (S187); unused channels are left out.
    #[test]
    fn the_radio_channels_are_telemetry() {
        let mut fake = FakeVehicle::new(1, 0xABC);
        fake.add_radio(false);
        let (mut session, vid) = identified(&mut fake);
        let mut effects = session.ingest("l1", PEER, &fake.telemetry(1.0).concat(), 1_000_000);
        effects.extend(session.tick(1_000_000));
        let items: Vec<(String, f64)> = effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Telemetry(update) if update.vehicle_id == vid => Some(update),
                _ => None,
            })
            .flat_map(|update| update.items.iter())
            .filter(|item| item.key.starts_with("rc."))
            .map(|item| (item.key.clone(), item.value.unwrap_or_default()))
            .collect();
        assert_eq!(items.len(), 12, "{items:?}");
        assert!(items.contains(&("rc.rssi".into(), 200.0)));
        assert!(items.contains(&("rc.channels".into(), 8.0)));
        assert!(items.contains(&("rc.rssi_pct".into(), 79.0)));
        assert!(items.contains(&("rc.3".into(), 1000.0)));
        assert!(items.iter().any(|(key, _)| key == "rc.status"));
    }

    #[test]
    fn baseline_receiver_stream_does_not_start_the_calibration_script() {
        let mut fake = FakeVehicle::new(1, 0xABC);
        fake.add_radio(false);
        let _ = identified(&mut fake);
        let channels = fake
            .telemetry(10.0)
            .into_iter()
            .find_map(|frame| match decode(&frame).map(|d| d.message) {
                Some(Message::RcChannels { channels, .. }) => Some(channels),
                _ => None,
            })
            .expect("requested RC channels");
        assert_eq!(&channels[..8], &crate::fake_radio::CENTRED);
    }

    /// The gripper's held buttons (S263) ride in `MANUAL_CONTROL` beside the
    /// sticks, and a released control sends one frame letting them go.
    #[test]
    fn held_buttons_travel_with_the_sticks_and_are_let_go_on_release() {
        use uxduck_core::domain::settings::PilotInputMethod::Automatic;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let key = session.find(&vid).unwrap();
        session
            .vehicles
            .get_mut(&key)
            .unwrap()
            .observation
            .vehicle_type = "Submarine".into();
        let frame = |effects: &[Effect]| match effects {
            [Effect::Send { bytes, .. }] => match decode(bytes).unwrap().message {
                Message::ManualControl {
                    target,
                    sticks,
                    buttons,
                } => (target, sticks, buttons),
                other => panic!("not MANUAL_CONTROL: {other:?}"),
            },
            other => panic!("one frame expected, got {}", other.len()),
        };
        let held =
            session.pilot_control_with_method(&vid, [300, -200, 650, 40], &[], Automatic, 1 << 15);
        assert_eq!(frame(&held), (1, [300, -200, 650, 40], 1 << 15));
        let high =
            session.pilot_control_with_method(&vid, [300, -200, 650, 40], &[], Automatic, 1 << 16);
        assert_eq!(frame(&high).2, 1 << 16, "slots 16 to 31 go in buttons2");
        assert_eq!(
            frame(&session.release_control(&vid)),
            (1, [300, -200, 650, 40], 0)
        );
        assert!(session.release_control(&vid).is_empty(), "let go once");
        let none = session.pilot_control_with_method(&vid, [0, 0, 500, 0], &[], Automatic, 0);
        assert_eq!(frame(&none).2, 0);
        assert!(
            session.release_control(&vid).is_empty(),
            "nothing held, nothing sent"
        );
    }

    fn rc_params(values: &[(&str, f32)]) -> Vec<Param> {
        values
            .iter()
            .map(|(name, value)| Param {
                name: (*name).into(),
                value: *value,
                kind: crate::sim::INT16,
            })
            .collect()
    }

    /// `ArduRover`'s PWM for `MANUAL_CONTROL`'s z on its throttle channel,
    /// truncated as `GCS_MAVLINK::manual_override` does (Rover 4.5 to 4.7).
    #[allow(clippy::cast_possible_truncation, reason = "as the C++ truncates")]
    fn ardurover_pwm(z: i16, min: i32, max: i32) -> i32 {
        (f64::from(min) + f64::from((max - min) * (i32::from(z) + 1000)) / 2000.0) as i32
    }

    /// An `ArduPilot` rover on `MANUAL_CONTROL` drives nothing until its
    /// throttle calibration is known, asking for its parameters instead,
    /// and nothing while it is missing or unusable; then the middle goes
    /// out at the trim of the channel `RCMAP_THROTTLE` names, following the
    /// vehicle's parameters as they change.
    #[test]
    fn a_rover_s_manual_control_waits_for_its_throttle_calibration_and_follows_it() {
        use uxduck_core::domain::settings::PilotInputMethod::ManualControl;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let key = session.find(&vid).unwrap();
        session
            .vehicles
            .get_mut(&key)
            .unwrap()
            .observation
            .vehicle_type = "GroundRover".into();
        let middle = |session: &mut Session| {
            let sent =
                session.pilot_control_with_method(&vid, [0, 0, 500, 0], &[], ManualControl, 0);
            let z = sends(&sent)
                .iter()
                .find_map(|bytes| match decode(bytes)?.message {
                    Message::ManualControl { sticks, .. } => Some(sticks[2]),
                    _ => None,
                });
            (sent, z)
        };
        let (asked, z) = middle(&mut session);
        assert_eq!(z, None, "nothing driven before the calibration");
        assert!(!sends(&asked).is_empty(), "its parameters are asked for");
        assert!(middle(&mut session).0.is_empty(), "asked once");
        // This vehicle has no RC parameters: still nothing, and no asking
        // again.
        converse(&mut session, &mut fake, asked, 1);
        let (missing, z) = middle(&mut session);
        assert_eq!(z, None);
        assert!(sends(&missing).is_empty(), "{missing:?}");
        let report = |session: &mut Session, name: &str, value: f32| {
            session.ingest(
                "l1",
                PEER,
                &crate::sim::param_value_frame(1, 1, 0, name, value, crate::sim::INT16, 1, 0),
                2,
            );
        };
        for (name, value) in [
            ("RC3_MIN", 1100.0),
            ("RC3_TRIM", 1700.0),
            ("RC3_MAX", 1900.0),
            ("RC2_MIN", 982.0),
            ("RC2_TRIM", 1310.0),
            ("RC2_MAX", 2006.0),
            ("RCMAP_THROTTLE", 2.0),
        ] {
            report(&mut session, name, value);
        }
        let pwm = |session: &mut Session, [min, max]: [i32; 2]| {
            middle(session).1.map(|z| ardurover_pwm(z, min, max))
        };
        assert_eq!(
            pwm(&mut session, [982, 2006]),
            Some(1310),
            "channel 2's trim"
        );
        report(&mut session, "RC2_TRIM", 1500.0);
        assert_eq!(pwm(&mut session, [982, 2006]), Some(1500), "a new trim");
        report(&mut session, "RC2_TRIM", 2100.0);
        assert_eq!(middle(&mut session).1, None, "a trim outside its range");
        report(&mut session, "RCMAP_THROTTLE", 3.0);
        assert_eq!(
            pwm(&mut session, [1100, 1900]),
            Some(1700),
            "channel 3's trim"
        );
    }

    /// The session says whether it holds the RC calibration it encodes
    /// pilot input with, so kept parameters are never taken for it: not for
    /// a vehicle it has just met, again when its link was closed and it is
    /// heard again, before any boot is reported, and after a restart; yes
    /// once a parameter read lands.
    #[test]
    fn the_session_says_whether_it_has_read_the_rc_calibration() {
        let s = 1_000_000;
        let said = |effects: &[Effect]| {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::RcCalibration {
                        vehicle_id, read, ..
                    } => Some((vehicle_id.clone(), *read)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.streams_on_request = false;
        let mut session = Session::new(Config::default());
        let met = session.ingest("l1", PEER, &fake.heartbeat(), 0);
        let first = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        assert_eq!(said(&met), [(first.clone(), false)], "met");
        let identified = converse(&mut session, &mut fake, met, 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        assert_ne!(first, vid);
        assert_eq!(
            said(&identified),
            [(first, false), (vid.clone(), false)],
            "said again under its lasting id"
        );
        let started = session.download_parameters(&vid, s);
        let done = converse(&mut session, &mut fake, started, s);
        assert_eq!(said(&done), [(vid.clone(), true)], "read");

        session.remove_link("l1");
        let again = session.ingest("l1", PEER, &fake.heartbeat(), 2 * s);
        let met_again = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        assert_eq!(said(&again), [(met_again.clone(), false)], "heard again");
        let identified = converse(&mut session, &mut fake, again, 2 * s);
        assert_eq!(
            said(&identified),
            [(met_again, false), (vid.clone(), false)],
            "identified again"
        );
        let started = session.download_parameters(&vid, 3 * s);
        let done = converse(&mut session, &mut fake, started, 3 * s);
        assert_eq!(said(&done), [(vid.clone(), true)], "read again");

        session.ingest("l1", PEER, &fake.telemetry(10.0).concat(), 100 * s);
        assert!(said(&session.tick(100 * s)).is_empty(), "booted");
        fake.reboot();
        let after = session.ingest("l1", PEER, &fake.telemetry(13.0).concat(), 103 * s);
        assert_eq!(said(&after), [(vid, false)], "restarted");
    }

    /// What the session says follows the RC parameters it holds, not only
    /// reads that complete: a refresh that breaks a rover's throttle
    /// calibration part way, which the engine hears nothing else of, says so
    /// at once, and its timeout leaves that said while `MANUAL_CONTROL` is
    /// withheld.
    #[test]
    fn a_refresh_that_breaks_the_calibration_part_way_says_so() {
        let s = 1_000_000;
        let said = |effects: &[Effect]| {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::RcCalibration {
                        vehicle_id,
                        read,
                        problem,
                    } => Some((vehicle_id.clone(), *read, problem.clone())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.streams_on_request = false;
        let (mut session, vid) = identified(&mut fake);
        let key = session.find(&vid).unwrap();
        session.vehicles.get_mut(&key).unwrap().rc_input.downloaded(
            rc_params(&[
                ("RCMAP_THROTTLE", 3.0),
                ("RC3_MIN", 1100.0),
                ("RC3_TRIM", 1500.0),
                ("RC3_MAX", 1900.0),
            ])
            .iter(),
        );
        assert_eq!(said(&session.tick(s)), [(vid.clone(), true, None)], "read");

        let _asked = session.parameters_by_list(&key, s);
        let frame =
            crate::sim::param_value_frame(1, 1, 0, "RC3_TRIM", 2100.0, crate::sim::INT16, 300, 0);
        let part = session.ingest("l1", PEER, &frame, s);
        assert_eq!(
            said(&part),
            [(
                vid.clone(),
                true,
                Some("RC3_TRIM 2100 is outside RC3_MIN to RC3_MAX".into())
            )],
            "{part:?}"
        );
        assert!(
            !part
                .iter()
                .any(|e| matches!(e, Effect::ParamValue { .. } | Effect::Parameters { .. })),
            "nothing else of it reaches the engine: {part:?}"
        );
        let mut ended = Vec::new();
        for t in 2..60 {
            ended.extend(session.ingest("l1", PEER, &fake.heartbeat(), t * s));
            ended.extend(session.tick(t * s));
        }
        assert!(
            ended
                .iter()
                .any(|e| matches!(e, Effect::Parameters { result: Err(_), .. })),
            "the refresh timed out: {ended:?}"
        );
        assert!(said(&ended).is_empty(), "still as said: {ended:?}");
        assert_eq!(session.vehicles[&key].rc_input.rover_manual_z(500), None);
    }

    /// `ArduRover` reads `MANUAL_CONTROL`'s z as -1000 to 1000 across its
    /// throttle channel's range, so with the trim mid-range a rover or boat
    /// stops at 0 and reverses with the throttle low; Copter,
    /// Plane and Sub keep 0 to 1000.
    #[test]
    fn rovers_and_boats_get_throttle_centred_on_stop() {
        use uxduck_core::domain::settings::PilotInputMethod::ManualControl;
        for (kind, low, middle, high) in [
            ("GroundRover", -1000, 0, 1000),
            ("SurfaceBoat", -1000, 0, 1000),
            ("Quadrotor", 0, 500, 1000),
            ("Submarine", 0, 500, 1000),
        ] {
            let mut fake = FakeVehicle::new(1, 0xABCD);
            let (mut session, vid) = identified(&mut fake);
            let key = session.find(&vid).unwrap();
            session
                .vehicles
                .get_mut(&key)
                .unwrap()
                .observation
                .vehicle_type = kind.into();
            session.vehicles.get_mut(&key).unwrap().rc_input.downloaded(
                rc_params(&[
                    ("RCMAP_THROTTLE", 3.0),
                    ("RC3_MIN", 1000.0),
                    ("RC3_TRIM", 1500.0),
                    ("RC3_MAX", 2000.0),
                ])
                .iter(),
            );
            let z = |session: &mut Session, throttle: i16, buttons: u32| {
                let sent = session.pilot_control_with_method(
                    &vid,
                    [0, 0, throttle, 0],
                    &[],
                    ManualControl,
                    buttons,
                );
                let [Effect::Send { bytes, .. }] = sent.as_slice() else {
                    panic!("{kind}: one frame expected");
                };
                let Message::ManualControl { sticks, .. } = decode(bytes).unwrap().message else {
                    panic!("{kind}: not MANUAL_CONTROL");
                };
                sticks[2]
            };
            assert_eq!(z(&mut session, 0, 0), low, "{kind} low");
            assert_eq!(z(&mut session, 500, 0), middle, "{kind} middle");
            assert_eq!(z(&mut session, 1000, 1), high, "{kind} high");
            // The frame letting buttons go repeats what was sent.
            let released = session.release_control(&vid);
            let [Effect::Send { bytes, .. }] = released.as_slice() else {
                panic!("{kind}: no release frame");
            };
            let Message::ManualControl { sticks, .. } = decode(bytes).unwrap().message else {
                panic!("{kind}: release not MANUAL_CONTROL");
            };
            assert_eq!(sticks[2], high, "{kind} release");
        }
    }

    #[test]
    fn rc_override_vehicles_never_carry_buttons() {
        use uxduck_core::domain::settings::PilotInputMethod::RcChannelsOverride;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.parameters.extend(
            [
                ("RC_MAP_ROLL", 1.0),
                ("RC_MAP_PITCH", 2.0),
                ("RC_MAP_THROTTLE", 3.0),
                ("RC_MAP_YAW", 4.0),
            ]
            .map(|(name, value)| (name.into(), value, crate::sim::REAL32)),
        );
        let (mut session, vid) = identified(&mut fake);
        let download = session.download_parameters(&vid, 0);
        converse(&mut session, &mut fake, download, 1);
        let sent =
            session.pilot_control_with_method(&vid, [0, 0, 500, 0], &[], RcChannelsOverride, 1);
        assert!(sends(&sent).iter().all(|bytes| !matches!(
            decode(bytes).unwrap().message,
            Message::ManualControl { .. }
        )));
        let released = session.release_control(&vid);
        assert!(sends(&released).iter().all(|bytes| !matches!(
            decode(bytes).unwrap().message,
            Message::ManualControl { .. }
        )));
    }

    #[test]
    fn px4_keeps_normalized_manual_control() {
        let mut session = Session::new(Config::default());
        session.ingest("l1", PEER, &crate::sim::px4_heartbeat_frame(1, 0, 0), 0);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let sent = session.manual_control(&vid, [10, 20, 500, 30]);
        let [Effect::Send { bytes, .. }] = sent.as_slice() else {
            panic!("no pilot frame");
        };
        assert!(matches!(
            decode(bytes).unwrap().message,
            Message::ManualControl {
                sticks: [10, 20, 500, 30],
                ..
            }
        ));
    }

    #[test]
    fn pilot_method_selects_the_wire_protocol_for_each_firmware_and_releases_rc() {
        use uxduck_core::domain::settings::PilotInputMethod::{
            Automatic, ManualControl, RcChannelsOverride,
        };
        for (autopilot, kind, default_manual) in [
            ("Ardupilotmega", "Quadrotor", false),
            ("Ardupilotmega", "FixedWing", false),
            ("Ardupilotmega", "GroundRover", false),
            ("Ardupilotmega", "SurfaceBoat", false),
            ("Ardupilotmega", "Submarine", true),
            ("Ardupilotmega", "Airship", false),
            ("Px4", "Quadrotor", true),
        ] {
            for method in [Automatic, ManualControl, RcChannelsOverride] {
                let mut fake = FakeVehicle::new(1, 0xABCD);
                // ArduRover's MANUAL_CONTROL needs its throttle calibration,
                // which every ArduPilot reports.
                fake.parameters.extend(
                    [
                        ("RC_MAP_ROLL", 1.0),
                        ("RC_MAP_PITCH", 2.0),
                        ("RC_MAP_THROTTLE", 3.0),
                        ("RC_MAP_YAW", 4.0),
                        ("RCMAP_THROTTLE", 3.0),
                        ("RC3_MIN", 1000.0),
                        ("RC3_TRIM", 1500.0),
                        ("RC3_MAX", 2000.0),
                    ]
                    .map(|(name, value)| (name.into(), value, crate::sim::REAL32)),
                );
                let (mut session, vid) = identified(&mut fake);
                let download = session.download_parameters(&vid, 0);
                converse(&mut session, &mut fake, download, 1);
                let key = session.find(&vid).unwrap();
                let observation = &mut session.vehicles.get_mut(&key).unwrap().observation;
                observation.autopilot = autopilot.into();
                observation.vehicle_type = kind.into();
                let sent = session.pilot_control_with_method(
                    &vid,
                    [1000, -1000, 500, 1000],
                    &[],
                    method,
                    0,
                );
                if kind == "Airship" && method == ManualControl {
                    assert!(sent.is_empty());
                    continue;
                }
                let [Effect::Send { bytes, .. }] = sent.as_slice() else {
                    panic!("{autopilot}/{kind}/{method:?}: {sent:?}");
                };
                let manual = method == ManualControl || (method == Automatic && default_manual);
                let decoded = decode(bytes).unwrap().message;
                assert_eq!(
                    matches!(decoded, Message::ManualControl { .. }),
                    manual,
                    "{autopilot}/{kind}/{method:?}"
                );
                if manual {
                    assert!(session.release_control(&vid).is_empty());
                } else {
                    let Message::RcChannelsOverride { channels, .. } = decoded else {
                        panic!("wrong wire protocol");
                    };
                    if kind == "Submarine" {
                        assert_eq!(&channels[..6], &[65535, 65535, 1500, 2000, 2000, 1000]);
                    }
                    if autopilot == "Px4" {
                        assert_eq!(&channels[..5], &[1000, 2000, 1500, 2000, 0]);
                        assert!(
                            session.release_control(&vid).is_empty(),
                            "PX4 stops publishing; no ArduPilot release sentinel"
                        );
                    } else {
                        let released = session.release_control(&vid);
                        assert_eq!(released.len(), 1);
                        assert!(session.release_control(&vid).is_empty());
                    }
                }
            }
        }
    }

    #[test]
    fn junk_is_counted_not_fatal() {
        let mut session = Session::new(Config::default());
        assert!(session.ingest("l1", PEER, &[1, 2, 3], 0).is_empty());
        assert_eq!(session.dropped, 1);
        assert_eq!(session.peers("l1"), [PEER]);
        assert_eq!(session.remove_link("l1").len(), 0);
    }

    #[test]
    fn a_camera_is_asked_for_its_streams_and_its_answer_names_the_vehicle() {
        let mut session = Session::new(Config::default());
        let mut vehicle = crate::sim::FakeVehicle::new(1, 0x1234);
        vehicle.payload = Some(
            crate::payload::Payload::new(1)
                .with_camera(Some("rtsp://192.168.144.25:8554/main".into())),
        );
        let heartbeat = vehicle.heartbeat();
        session.ingest("l1", PEER, &heartbeat, 0);
        let camera = vehicle.payload_heartbeats().remove(0);
        let effects = session.ingest("l1", PEER, &camera, 10);
        let asks: Vec<&Vec<u8>> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Send { bytes, .. } => Some(bytes),
                _ => None,
            })
            .filter(|bytes| {
                matches!(
                    crate::decode::decode(bytes).map(|d| d.message),
                    Some(Message::CommandLong { command: 512, param1, .. }) if (param1 - 269.0).abs() < 0.5
                )
            })
            .collect();
        assert_eq!(asks.len(), 1);
        let mut streams = Vec::new();
        for reply in vehicle.answer(asks[0]) {
            for effect in session.ingest("l1", PEER, &reply, 20) {
                if let Effect::VideoStream {
                    uri, component_id, ..
                } = effect
                {
                    streams.push((uri, component_id));
                }
            }
        }
        assert_eq!(
            streams,
            [("rtsp://192.168.144.25:8554/main".to_owned(), 100)]
        );
        // Answered: not asked again.
        let later = session.tick(10_000_000);
        assert!(!later.iter().any(|e| matches!(e, Effect::Send { bytes, .. }
            if matches!(crate::decode::decode(bytes).map(|d| d.message),
                Some(Message::CommandLong { command: 512, param1, .. }) if (param1 - 269.0).abs() < 0.5))));
    }

    /// The cameras told among some effects, in order.
    fn cameras_told(effects: &[Effect]) -> Vec<&crate::camera::Observation> {
        effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Camera(seen) => Some(&**seen),
                _ => None,
            })
            .collect()
    }

    /// One second of a fake vehicle: its heartbeat and its payload's reach
    /// the session, time is told, and the vehicle answers what the session
    /// sends until neither says more. Returns what the session made of it,
    /// but for what it sent.
    fn a_second(session: &mut Session, vehicle: &mut FakeVehicle, second: u64) -> Vec<Effect> {
        let now_us = second * 1_000_000;
        let mut frames = vec![vehicle.heartbeat()];
        frames.extend(vehicle.payload_heartbeats());
        let mut effects: Vec<Effect> = frames
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, now_us))
            .collect();
        effects.extend(session.tick(now_us));
        converse(session, vehicle, effects, now_us)
    }

    // S404's demo, without the screen: the simulated camera says what it
    // is, goes silent, is marked gone, and is identified again.
    #[test]
    fn a_fake_vehicles_camera_is_identified_marked_gone_and_identified_again() {
        let mut session = Session::new(Config::default());
        let mut vehicle = FakeVehicle::new(1, 0x1234);
        vehicle.payload = Some(
            crate::payload::Payload::new(1)
                .with_camera(Some("udp://127.0.0.1:5600".into()))
                .with_gimbal(crate::payload::ManagedBy::Itself),
        );
        let mut made = Vec::new();
        for second in 0..3 {
            made.extend(a_second(&mut session, &mut vehicle, second));
        }
        let told = cameras_told(&made);
        assert!(
            told.iter().all(|camera| camera.component_id == 100),
            "its gimbal is no camera, and its autopilot has none of its own"
        );
        let camera = told.last().expect("the camera is told");
        assert!(camera.present);
        assert_eq!(camera.device_id, None);
        let said = camera.information.as_ref().expect("it said what it is");
        assert_eq!(
            (said.vendor.as_str(), said.model.as_str()),
            ("UXDuck", "SimCamera")
        );
        assert_eq!(said.flags & 0x103, 0x103, "video, images and a stream");
        assert_eq!(said.gimbal_device_id, 154);
        assert_eq!(said.resolution_px, Some((5472, 3648)));
        assert_eq!(camera.streams.len(), 1);
        let stream = &camera.streams[0];
        assert_eq!(stream.uri, "udp://127.0.0.1:5600");
        assert_eq!((stream.width, stream.height), (1280, 720));
        assert_eq!(stream.flags & 1, 1, "its status says it is running");

        // Its heartbeats stop. Its vehicle's and its gimbal's go on.
        vehicle.payload.as_mut().expect("a payload").camera_off = true;
        let mut made = Vec::new();
        for second in 3..20 {
            made.extend(a_second(&mut session, &mut vehicle, second));
        }
        let told = cameras_told(&made);
        assert_eq!(told.len(), 1, "told once, when it is gone");
        assert!(!told[0].present);
        assert_eq!(
            told[0].information.as_ref().map(|said| said.model.as_str()),
            Some("SimCamera"),
            "what it said is kept"
        );
        assert_eq!(told[0].streams.len(), 1);

        // They return: here again, asked again, and identified again.
        vehicle.payload.as_mut().expect("a payload").camera_off = false;
        let made = a_second(&mut session, &mut vehicle, 20);
        let told = cameras_told(&made);
        let back = told.first().expect("told when it returns");
        assert!(back.present);
        assert!(back.information.is_none(), "not taken on trust");
        let again = told.last().expect("told when it answers");
        assert_eq!(
            again.information.as_ref().map(|said| said.model.as_str()),
            Some("SimCamera")
        );
        assert_eq!(again.streams.len(), 1);
    }

    // What S400 saw ArduPilot 4.7 send with `CAM1_TYPE 6`: asked, component
    // 1 sends the camera's own CAMERA_INFORMATION, copied, and an all-zero
    // VIDEO_STREAM_INFORMATION, both with camera_device_id 0.
    #[test]
    fn ardupilot_passing_a_camera_components_answer_on_is_not_a_second_camera() {
        use mavio::dialects::ardupilotmega::Ardupilotmega;
        use mavio::dialects::ardupilotmega::messages::VideoStreamInformation;

        let mut session = Session::new(Config::default());
        let mut vehicle = FakeVehicle::new(1, 0x1234);
        vehicle.payload = Some(crate::payload::Payload::new(1).with_camera(None));
        let mut made = a_second(&mut session, &mut vehicle, 0);
        assert_eq!(
            cameras_told(&made)
                .last()
                .and_then(|camera| camera.information.as_ref())
                .map(|said| said.model.as_str()),
            Some("SimCamera")
        );
        // The camera's own answer, as the autopilot copies it.
        let own = vehicle
            .answer(&crate::sim::request_message_frame(255, 1, 100, 0, 259, 0.0))
            .into_iter()
            .find_map(|frame| match crate::payload::wire::typed(&frame) {
                Some((_, Ardupilotmega::CameraInformation(said))) => Some(said),
                _ => None,
            })
            .expect("the camera says what it is");
        assert_eq!(own.camera_device_id, 0);
        made.extend(session.ingest("l1", PEER, &crate::sim::frame(1, 1, 7, &own), 10));
        made.extend(session.ingest(
            "l1",
            PEER,
            &crate::sim::frame(1, 1, 8, &VideoStreamInformation::default()),
            20,
        ));
        made.extend(session.tick(30));
        assert!(
            cameras_told(&made)
                .iter()
                .all(|camera| camera.component_id == 100 && camera.streams.is_empty()),
            "one camera, with no stream"
        );
        assert!(!made.iter().any(|effect| matches!(
            effect,
            Effect::CameraRemoved { .. } | Effect::VideoStream { .. }
        )));
    }

    // ArduPilot's own camera, such as `CAM1_TYPE 1`: its autopilot answers
    // for it. ArduPilot 4.7 sets no camera_device_id and numbers its
    // cameras from 0 in lens_id.
    #[test]
    fn an_autopilots_own_cameras_are_told_as_its_camera_1_and_2() {
        use mavio::dialects::ardupilotmega::enums::CameraCapFlags;
        use mavio::dialects::ardupilotmega::messages::CameraInformation;

        let mut session = Session::new(Config::default());
        let mut vehicle = FakeVehicle::new(1, 0x1234);
        let mut first = session.ingest("l1", PEER, &vehicle.heartbeat(), 0);
        first.extend(session.tick(0));
        assert!(
            commands(&first)
                .iter()
                .any(|(command, param1)| *command == 512 && (*param1 - 259.0).abs() < 0.5),
            "the autopilot is asked what cameras it has"
        );
        let made = converse(&mut session, &mut vehicle, first, 0);
        assert!(cameras_told(&made).is_empty(), "an autopilot is no camera");
        let mut told = Vec::new();
        for (sequence, lens_id) in [(7, 0), (8, 1)] {
            let said = CameraInformation {
                flags: CameraCapFlags::CAPTURE_IMAGE,
                focal_length: f32::NAN,
                sensor_size_h: f32::NAN,
                sensor_size_v: f32::NAN,
                lens_id,
                ..CameraInformation::default()
            };
            told.extend(session.ingest("l1", PEER, &crate::sim::frame(1, 1, sequence, &said), 10));
        }
        let cameras: Vec<(u8, Option<u8>, bool, Option<u32>)> = cameras_told(&told)
            .iter()
            .map(|camera| {
                (
                    camera.component_id,
                    camera.device_id,
                    camera.present,
                    camera.information.as_ref().map(|said| said.flags),
                )
            })
            .collect();
        assert_eq!(
            cameras,
            [(1, Some(1), true, Some(2)), (1, Some(2), true, Some(2))]
        );
    }

    #[test]
    fn an_onboard_computer_sending_from_its_own_address_joins_the_vehicle_on_its_link() {
        let mut session = Session::new(Config::default());
        let mut vehicle = crate::sim::FakeVehicle::new(1, 0x1);
        session.ingest("l1", PEER, &vehicle.heartbeat(), 0);
        let status = crate::computer::ComputerStatus {
            ram_used_mib: Some(1),
            ram_total_mib: Some(4),
            ..Default::default()
        };
        let mut joined = Vec::new();
        for frame in [
            crate::computer::heartbeat_frame((1, 192, 0)),
            crate::computer::status_frame((1, 192, 1), &status),
        ] {
            joined.extend(session.ingest("l1", "10.0.0.9:5000", &frame, 10));
        }
        assert!(
            vehicles(&joined)
                .iter()
                .any(|v| v.component_ids.contains(&192))
        );
        let items: Vec<String> = session
            .tick(200_000)
            .into_iter()
            .filter_map(|e| match e {
                Effect::Telemetry(update) => Some(update.items),
                _ => None,
            })
            .flatten()
            .map(|i| i.key)
            .collect();
        assert!(
            items.contains(&"computer_2.memory_used_pct".to_owned()),
            "{items:?}"
        );
        // Not a camera or anything else, and not on another link.
        let other = session.ingest(
            "l2",
            "10.0.0.9:5000",
            &crate::computer::heartbeat_frame((1, 193, 2)),
            20,
        );
        assert!(vehicles(&other).is_empty());
    }

    #[test]
    fn every_item_the_core_produces_says_its_unit_in_its_key() {
        let mut session = Session::new(Config::default());
        let mut vehicle = crate::sim::FakeVehicle::new(1, 0x1);
        let mut keys = std::collections::BTreeSet::new();
        let first = session.ingest("l1", PEER, &vehicle.heartbeat(), 0);
        converse(&mut session, &mut vehicle, first, 0);
        for step in 1..20u64 {
            for frame in vehicle.telemetry(f64::from(u32::try_from(step).unwrap_or(0)) * 0.2) {
                session.ingest("l1", PEER, &frame, step * 200_000);
            }
            for effect in session.tick(step * 200_000 + 1) {
                if let Effect::Telemetry(t) = effect {
                    for item in t.items {
                        assert!(
                            uxduck_core::domain::telemetry::key_says_unit(&item.key, item.unit),
                            "{} does not say {:?}",
                            item.key,
                            item.unit
                        );
                        keys.insert(item.key);
                    }
                }
            }
        }
        for key in [
            "battery.voltage_v",
            "speed.ground_mps",
            "heading.true_deg",
            "attitude.roll_deg",
        ] {
            assert!(keys.contains(key), "{key} not produced: {keys:?}");
        }
    }

    /// The fake plane's airspeed sensor (S190) through the session: zeroed
    /// with the ground pressure as `ArduPlane` does it (in progress, then
    /// accepted once done), its reading near 0 after, and once armed with
    /// `ARSPD_AUTOCAL` on, its ratio estimate as `airspeed.ratio`.
    #[test]
    fn the_fake_planes_airspeed_is_zeroed_and_its_ratio_estimated() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.add_airspeed(false);
        fake.streams_on_request = false;
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let vehicle = &vehicles(&effects)[0];
        assert_eq!(vehicle.vehicle_type, "FixedWing");
        let id = vehicle.id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        let airspeed = |frames: &[Vec<u8>]| {
            frames.iter().find_map(
                |frame| match crate::decode::decode(frame).map(|d| d.message) {
                    Some(crate::decode::Message::VfrHud { airspeed, .. }) => Some(airspeed),
                    _ => None,
                },
            )
        };
        assert!(airspeed(&fake.telemetry(1.0)).is_some_and(|a| (a - 3.58).abs() < 0.01));
        let order = CommandOrder {
            receipt_id: "r0".into(),
            vehicle_id: id.clone(),
            command: Command::Long {
                command: 241,
                params: vec![0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
            },
            force: false,
        };
        let replies: Vec<Vec<u8>> = sends(&session.command(order, 2_000))
            .into_iter()
            .flat_map(|bytes| fake.answer(bytes))
            .collect();
        let early: Vec<Effect> = replies
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 2_100))
            .collect();
        assert!(
            !early
                .iter()
                .any(|e| matches!(e, Effect::CommandDone { .. })),
            "in progress: still waiting"
        );
        let texts = |effects: &[Effect]| -> Vec<String> {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::StatusText { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(texts(&early)[2], "Airspeed 1 calibration started");
        let frames = fake.telemetry(3.5);
        let done: Vec<Effect> = frames
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 3_500_000))
            .collect();
        assert!(texts(&done).contains(&"Airspeed 1 calibrated".to_owned()));
        assert!(done.iter().any(|e| matches!(
            e,
            Effect::CommandDone {
                outcome: CommandOutcome::Accepted,
                ..
            }
        )));
        assert!(airspeed(&fake.telemetry(4.0)).is_some_and(|a| a < 0.1));
        // Armed with autocal on: circling, it estimates the ratio.
        fake.armed = true;
        for p in fake
            .parameters
            .iter_mut()
            .filter(|p| p.0 == "ARSPD_AUTOCAL")
        {
            p.1 = 1.0;
        }
        let frames = fake.telemetry(10.0);
        for frame in &frames {
            session.ingest("l1", PEER, frame, 10_000_000);
        }
        // Telemetry goes out on the session's tick.
        let ratios: Vec<f64> = session
            .tick(10_500_000)
            .into_iter()
            .filter_map(|e| match e {
                Effect::Telemetry(update) => update
                    .items
                    .iter()
                    .find(|i| i.key == "airspeed.ratio")
                    .and_then(|i| i.value),
                _ => None,
            })
            .collect();
        assert_eq!(ratios.len(), 1, "{ratios:?}");
        assert!(ratios[0] > 1.6 && ratios[0] < 1.99, "{ratios:?}");
    }

    /// The fake PX4 (S191) through the session: a PX4 vehicle whose
    /// accelerometer calibration is answered at once and then said in
    /// `[cal]` lines as it goes, and whose actuator test is sent once, a
    /// newer one replacing one still waiting, driving the motor's output.
    #[test]
    fn the_fake_px4_calibrates_in_status_text_and_tests_its_motors() {
        let mut session = Session::new(Config::default());
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.make_px4(false, false);
        fake.streams_on_request = false;
        let effects = session.ingest("l1", PEER, &fake.heartbeat(), 1_000);
        let vehicle = &vehicles(&effects)[0];
        assert_eq!(vehicle.autopilot, "Px4");
        let id = vehicle.id.clone();
        for bytes in sends(&effects) {
            fake.answer(bytes);
        }
        let texts = |effects: &[Effect]| -> Vec<String> {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::StatusText { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect()
        };
        let order = CommandOrder {
            receipt_id: "r0".into(),
            vehicle_id: id.clone(),
            command: Command::Long {
                command: 241,
                params: vec![0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            },
            force: false,
        };
        let answered: Vec<Effect> = sends(&session.command(order, 2_000))
            .into_iter()
            .flat_map(|bytes| fake.answer(bytes))
            .collect::<Vec<_>>()
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 2_100))
            .collect();
        assert!(answered.iter().any(|e| matches!(
            e,
            Effect::CommandDone {
                outcome: CommandOutcome::Accepted,
                ..
            }
        )));
        assert_eq!(texts(&answered), ["[cal] calibration started: 2 accel"]);
        let later: Vec<Effect> = fake
            .telemetry(1.0)
            .iter()
            .flat_map(|frame| session.ingest("l1", PEER, frame, 3_000_000))
            .collect();
        assert!(
            texts(&later).contains(&"[cal] down orientation detected".to_owned()),
            "{:?}",
            texts(&later)
        );
        // Two actuator tests in a row: the first is replaced, not sent.
        let test = |receipt: &str, value: f32| CommandOrder {
            receipt_id: receipt.into(),
            vehicle_id: id.clone(),
            command: Command::Long {
                command: 310,
                params: vec![value, 1.0, 0.0, 0.0, 2.0, 0.0, 0.0],
            },
            force: false,
        };
        let first = session.command(test("r1", 0.05), 4_000_000);
        let second = session.command(test("r2", 0.3), 4_000_100);
        assert!(second.iter().any(|e| matches!(
            e,
            Effect::CommandDone {
                receipt_id,
                outcome: CommandOutcome::NotSent(_),
                ..
            } if receipt_id == "r1"
        )));
        for bytes in sends(&first).into_iter().chain(sends(&second)) {
            fake.answer(bytes);
        }
        let servos = fake.telemetry(1.5).iter().find_map(|frame| {
            match crate::decode::decode(frame).map(|d| d.message) {
                Some(crate::decode::Message::ServoOutputs { servos, .. }) => Some(servos),
                _ => None,
            }
        });
        assert_eq!(servos.map(|s| s[1]), Some(1300), "motor 2 at 30%");
        // Not sent again when it times out.
        let retried = session.tick(9_000_000);
        assert!(sends(&retried).is_empty());
    }

    /// A heartbeat from `(system, component)` of a type and an autopilot.
    fn beat_of(
        (system, component): (u8, u8),
        type_: mavio::dialects::ardupilotmega::enums::MavType,
        autopilot: mavio::dialects::ardupilotmega::enums::MavAutopilot,
        armed: bool,
        custom_mode: u32,
    ) -> Vec<u8> {
        use mavio::dialects::ardupilotmega::enums::{MavModeFlag, MavState};
        let mut base_mode = MavModeFlag::CUSTOM_MODE_ENABLED;
        if armed {
            base_mode |= MavModeFlag::SAFETY_ARMED;
        }
        crate::sim::frame(
            system,
            component,
            0,
            &mavio::dialects::ardupilotmega::messages::Heartbeat {
                type_,
                autopilot,
                base_mode,
                custom_mode,
                system_status: MavState::Active,
                mavlink_version: 3,
            },
        )
    }

    /// An armed copter running ArduPilot, at system 1 in Loiter (5).
    fn armed_copter(session: &mut Session) -> Observation {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let effects = session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 1),
                MavType::Quadrotor,
                MavAutopilot::Ardupilotmega,
                true,
                5,
            ),
            0,
        );
        let copter = vehicles(&effects)[0].clone();
        assert_eq!(
            (
                copter.autopilot.as_str(),
                copter.vehicle_type.as_str(),
                copter.armed
            ),
            ("Ardupilotmega", "Quadrotor", true)
        );
        assert!(copter.mode.is_some());
        copter
    }

    fn rssi_pct(session: &mut Session, component: u8, at: u64) -> Option<f64> {
        use mavio::dialects::ardupilotmega::messages::RcChannels;
        let frame = crate::sim::frame(
            1,
            component,
            0,
            &RcChannels {
                chancount: 1,
                chan1_raw: 1500,
                rssi: 127,
                ..RcChannels::default()
            },
        );
        session.ingest("l1", PEER, &frame, at);
        session
            .tick(at)
            .iter()
            .filter_map(|effect| match effect {
                Effect::Telemetry(telemetry) => Some(telemetry),
                _ => None,
            })
            .flat_map(|telemetry| telemetry.items.iter())
            .find(|item| item.key == "rc.rssi_pct")
            .and_then(|item| item.value)
    }

    /// UXD-222: a gimbal or a camera that says `MAV_AUTOPILOT_GENERIC`
    /// joins the vehicle as a component and changes nothing else about it:
    /// not its autopilot, so not its modes or its receiver's RSSI.
    #[test]
    fn a_gimbal_or_camera_heartbeat_with_a_generic_autopilot_leaves_the_vehicle_alone() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        let copter = armed_copter(&mut session);
        let mut joined = Vec::new();
        for (component, kind) in [
            (154, MavType::Gimbal),
            (100, MavType::Camera),
            (155, MavType::Generic),
        ] {
            joined.extend(session.ingest(
                "l1",
                PEER,
                &beat_of((1, component), kind, MavAutopilot::Generic, false, 0),
                10,
            ));
        }
        let seen = &session.vehicles[&("l1".to_owned(), PEER.to_owned(), 1)];
        assert_eq!(session.vehicles.len(), 1);
        assert_eq!(seen.autopilot_component, 1);
        let now = &seen.observation;
        assert_eq!(
            (
                now.autopilot.as_str(),
                now.vehicle_type.as_str(),
                now.armed,
                &now.mode
            ),
            ("Ardupilotmega", "Quadrotor", true, &copter.mode)
        );
        assert_eq!(now.component_ids, [1, 100, 154, 155]);
        assert!(
            vehicles(&joined)
                .iter()
                .all(|v| v.autopilot == "Ardupilotmega" && v.armed)
        );
        assert_eq!(
            rssi_pct(&mut session, 1, 1_000),
            Some(50.0),
            "FB-212's percentage stays"
        );
    }

    /// UXD-222: an ADS-B receiver's heartbeat is skipped, whether it is on
    /// the vehicle or another system's, as Ben asked on 2026-11-14.
    #[test]
    fn an_adsb_receivers_heartbeat_is_skipped() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        let copter = armed_copter(&mut session);
        for (system, autopilot) in [
            (1, MavAutopilot::Generic),
            (1, MavAutopilot::Ardupilotmega),
            (77, MavAutopilot::Generic),
        ] {
            let effects = session.ingest(
                "l1",
                PEER,
                &beat_of((system, 156), MavType::Adsb, autopilot, false, 0),
                10,
            );
            assert!(effects.is_empty(), "{effects:?}");
        }
        assert_eq!(session.vehicles.len(), 1);
        let now = &session.vehicles[&("l1".to_owned(), PEER.to_owned(), 1)].observation;
        assert_eq!(now.component_ids, [1]);
        assert_eq!(
            (now.autopilot.as_str(), &now.mode),
            ("Ardupilotmega", &copter.mode)
        );
    }

    /// UXD-222: another system's peripheral, heard before or without its
    /// own autopilot, is not a vehicle. Its autopilot is when it comes.
    #[test]
    fn a_stray_heartbeat_from_another_systems_peripheral_makes_no_vehicle() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        armed_copter(&mut session);
        for (component, kind) in [
            (154, MavType::Gimbal),
            (100, MavType::Camera),
            (155, MavType::Generic),
            (180, MavType::Osd),
            (30, MavType::Battery),
            (220, MavType::Gps),
        ] {
            let effects = session.ingest(
                "l1",
                PEER,
                &beat_of((2, component), kind, MavAutopilot::Generic, true, 3),
                10,
            );
            assert!(vehicles(&effects).is_empty(), "{kind:?}: {effects:?}");
        }
        assert_eq!(session.vehicles.len(), 1);
        let effects = session.ingest(
            "l1",
            PEER,
            &beat_of((2, 1), MavType::FixedWing, MavAutopilot::Px4, false, 0),
            20,
        );
        let plane = vehicles(&effects)[0];
        assert_eq!(
            (
                plane.system_id,
                plane.autopilot.as_str(),
                plane.vehicle_type.as_str()
            ),
            (2, "Px4", "FixedWing")
        );
        assert_eq!(
            session.vehicles[&("l1".to_owned(), PEER.to_owned(), 2)].autopilot_component,
            1
        );
    }

    /// UXD-222: an onboard computer joins the vehicle. One that wrongly
    /// reports a vehicle's type and an autopilot neither changes the
    /// vehicle nor keeps it online once its autopilot falls silent.
    #[test]
    fn a_companion_computer_heartbeat_joins_but_is_not_the_autopilot() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let config = Config::default();
        let mut session = Session::new(config);
        let copter = armed_copter(&mut session);
        session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 191),
                MavType::OnboardController,
                MavAutopilot::Generic,
                false,
                0,
            ),
            10,
        );
        let late = config.stale_after_us + 1_000_000;
        for at in (0..=late).step_by(500_000) {
            session.ingest(
                "l1",
                PEER,
                &beat_of(
                    (1, 192),
                    MavType::Quadrotor,
                    MavAutopilot::Px4,
                    false,
                    0x0304_0000,
                ),
                at,
            );
        }
        let now = &session.vehicles[&("l1".to_owned(), PEER.to_owned(), 1)].observation;
        assert_eq!(now.component_ids, [1, 191, 192]);
        assert_eq!(
            (now.autopilot.as_str(), now.armed, &now.mode),
            ("Ardupilotmega", true, &copter.mode)
        );
        session.tick(late);
        let now = &session.vehicles[&("l1".to_owned(), PEER.to_owned(), 1)].observation;
        assert_ne!(
            now.presence,
            Presence::Online,
            "only the autopilot keeps it online"
        );
    }

    /// UXD-222: the autopilot's own component may say something new about
    /// the vehicle, such as another firmware after a reflash, and is heard.
    #[test]
    fn an_autopilot_that_changes_at_its_own_component_is_taken() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        armed_copter(&mut session);
        let effects = session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 1),
                MavType::Hexarotor,
                MavAutopilot::Px4,
                false,
                0x0304_0000,
            ),
            10,
        );
        let changed = vehicles(&effects)[0];
        assert_eq!(
            (
                changed.autopilot.as_str(),
                changed.vehicle_type.as_str(),
                changed.armed
            ),
            ("Px4", "Hexarotor", false)
        );
        assert_eq!(changed.component_ids, [1]);
    }

    /// UXD-222: the rest of the vehicle's state, its identity, power,
    /// receiver and attitude, is its autopilot's too. Another component's
    /// copies change none of it.
    #[test]
    fn a_peripherals_state_messages_do_not_become_the_vehicles() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        use mavio::dialects::ardupilotmega::messages::SysStatus;
        let mut session = Session::new(Config::default());
        armed_copter(&mut session);
        session.ingest(
            "l1",
            PEER,
            &beat_of((1, 154), MavType::Gimbal, MavAutopilot::Generic, false, 0),
            10,
        );
        let version = crate::sim::autopilot_version_frame(1, 154, 0, 0x5150, 0x0102_0300);
        assert!(vehicles(&session.ingest("l1", PEER, &version, 20)).is_empty());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        assert_eq!(session.vehicles[&key].observation.uid, None);
        assert_eq!(session.vehicles[&key].observation.firmware, None);
        assert_eq!(
            rssi_pct(&mut session, 154, 30),
            None,
            "a gimbal's RC_CHANNELS"
        );
        let power = crate::sim::frame(
            1,
            154,
            0,
            &SysStatus {
                voltage_battery: 5_000,
                battery_remaining: 3,
                ..SysStatus::default()
            },
        );
        session.ingest("l1", PEER, &power, 40);
        let attitude = crate::sim::frame(
            1,
            154,
            0,
            &mavio::dialects::ardupilotmega::messages::Attitude {
                time_boot_ms: 1,
                yaw: 1.0,
                ..Default::default()
            },
        );
        session.ingest("l1", PEER, &attitude, 50);
        let items: Vec<_> = session
            .tick(60)
            .into_iter()
            .filter_map(|effect| match effect {
                Effect::Telemetry(telemetry) => Some(telemetry.items),
                _ => None,
            })
            .flatten()
            .collect();
        assert!(
            items.iter().all(|item| item.component_id != 154),
            "{items:?}"
        );
        assert!(session.vehicles[&key].heading.is_none());
        let version = crate::sim::autopilot_version_frame(1, 1, 0, 0xABCD, 0x0405_0100);
        let identified = session.ingest("l1", PEER, &version, 70);
        assert_eq!(
            vehicles(&identified)[0].id,
            vid_from_uid(0xABCD, [0; 18]).unwrap_or_default()
        );
        assert_eq!(rssi_pct(&mut session, 1, 80), Some(50.0));
    }

    /// UXD-222: two vehicles on one link, an ArduPilot copter and a PX4
    /// plane, each with a gimbal that says it is a generic autopilot, are
    /// two vehicles with their own autopilots.
    #[test]
    fn two_vehicles_with_gimbals_keep_their_own_autopilots() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        for at in [0, 1_000_000] {
            for frame in [
                beat_of((1, 154), MavType::Gimbal, MavAutopilot::Generic, false, 0),
                beat_of(
                    (1, 1),
                    MavType::Quadrotor,
                    MavAutopilot::Ardupilotmega,
                    false,
                    5,
                ),
                beat_of((2, 154), MavType::Generic, MavAutopilot::Generic, false, 0),
                beat_of(
                    (2, 1),
                    MavType::FixedWing,
                    MavAutopilot::Px4,
                    false,
                    0x0304_0000,
                ),
                beat_of((2, 154), MavType::Gimbal, MavAutopilot::Generic, false, 0),
            ] {
                session.ingest("l1", PEER, &frame, at);
            }
        }
        let read = |system: u8| {
            let vehicle = &session.vehicles[&("l1".to_owned(), PEER.to_owned(), system)];
            (
                vehicle.autopilot_component,
                vehicle.observation.autopilot.clone(),
                vehicle.observation.vehicle_type.clone(),
                vehicle.observation.component_ids.clone(),
            )
        };
        assert_eq!(session.vehicles.len(), 2);
        assert_eq!(
            read(1),
            (1, "Ardupilotmega".into(), "Quadrotor".into(), vec![1, 154])
        );
        assert_eq!(read(2), (1, "Px4".into(), "FixedWing".into(), vec![1, 154]));
        assert_eq!(
            session.vehicles[&("l1".to_owned(), PEER.to_owned(), 2)]
                .observation
                .mode
                .as_deref(),
            Some("Hold")
        );
    }

    /// The fake's replies, sent from `component` instead of its own.
    fn from_component(component: u8, reply: &[u8]) -> Vec<Vec<u8>> {
        crate::framing::split(reply)
            .frames
            .into_iter()
            .filter_map(|frame| {
                let header = crate::framing::header(frame)?;
                let length = usize::from(*frame.get(1)?);
                let extra = <mavio::dialects::ardupilotmega::Ardupilotmega as mavio::protocol::Dialect>::message_info(header.message_id)
                    .ok()?
                    .crc_extra();
                Some(crate::custom::frame_from(
                    (header.system_id, component, header.sequence),
                    header.message_id,
                    frame.get(10..10 + length)?,
                    extra,
                ))
            })
            .collect()
    }

    /// As [`converse`], with the fake's replies sent from `component`, and
    /// `before` each of them whatever `extra` makes of it.
    fn converse_from(
        component: u8,
        session: &mut Session,
        fake: &mut FakeVehicle,
        effects: Vec<Effect>,
        now_us: u64,
        extra: &mut dyn FnMut(&[u8]) -> Vec<Vec<u8>>,
    ) -> Vec<Effect> {
        let mut pending = effects;
        let mut rest = Vec::new();
        for _ in 0..10_000 {
            if pending.is_empty() {
                break;
            }
            let mut next = Vec::new();
            for effect in pending {
                match effect {
                    Effect::Send { bytes, .. } => {
                        for reply in fake.answer(&bytes) {
                            for frame in extra(&reply)
                                .into_iter()
                                .chain(from_component(component, &reply))
                            {
                                next.extend(session.ingest("l1", PEER, &frame, now_us));
                            }
                        }
                    }
                    other => rest.push(other),
                }
            }
            pending = next;
        }
        rest
    }

    /// A parameter download from a fake without FTP, through `converse_from`:
    /// FTP goes unanswered three times, then the list.
    fn download_by_list(
        component: u8,
        session: &mut Session,
        fake: &mut FakeVehicle,
        vid: &str,
        start_us: u64,
        extra: &mut dyn FnMut(&[u8]) -> Vec<Vec<u8>>,
    ) -> Vec<Effect> {
        let started = session.download_parameters(vid, start_us);
        let mut done = converse_from(component, session, fake, started, start_us, extra);
        let mut now = start_us;
        for _ in 0..6 {
            if done.iter().any(|e| matches!(e, Effect::Parameters { .. })) {
                break;
            }
            now += 1_600_000;
            for frame in from_component(component, &fake.heartbeat()) {
                session.ingest("l1", PEER, &frame, now);
            }
            let tick = session.tick(now);
            done.extend(converse_from(component, session, fake, tick, now, extra));
        }
        done
    }

    /// What a vehicle was asked: the message ids of its `SET_MESSAGE_INTERVAL`
    /// commands, whether `RUN_PREARM_CHECKS` was among them, and each
    /// `COMMAND_LONG`'s target component.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a message id, exact in a float"
    )]
    fn asked(effects: &[Effect]) -> (BTreeSet<u32>, bool, Vec<u8>) {
        let mut streams = BTreeSet::new();
        let mut prearm = false;
        let mut targets = Vec::new();
        for bytes in sends(effects) {
            let Some(Message::CommandLong {
                command, param1, ..
            }) = decode(bytes).map(|d| d.message)
            else {
                continue;
            };
            // After its seven params, command and target_system.
            targets.push(bytes.get(10 + 31).copied().unwrap_or(0));
            if command == 511 {
                streams.insert(param1 as u32);
            }
            prearm |= command == RUN_PREARM_CHECKS;
        }
        (streams, prearm, targets)
    }

    /// UXD-222: an onboard computer that wrongly reports an autopilot and
    /// is heard before the autopilot does not keep the vehicle. Component
    /// 1 takes over, and its identity and readings are the vehicle's.
    #[test]
    fn the_autopilot_at_component_1_takes_over_from_a_companion_heard_first() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 192),
                MavType::Quadrotor,
                MavAutopilot::Px4,
                false,
                0x0304_0000,
            ),
            0,
        );
        assert_eq!(session.vehicles[&key].autopilot_component, 192);
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.armed = true;
        fake.mode = 5;
        let took = session.ingest("l1", PEER, &fake.heartbeat(), 10);
        let vehicle = &session.vehicles[&key];
        assert_eq!(vehicle.autopilot_component, 1);
        let now = &vehicle.observation;
        assert_eq!(
            (now.autopilot.as_str(), now.armed, now.component_ids.clone()),
            ("Ardupilotmega", true, vec![1, 192])
        );
        let ardupilot: BTreeSet<u32> = stream_rates("Ardupilotmega", "Quadrotor")
            .map(|(id, _)| id)
            .collect();
        let (streams, prearm, targets) = asked(&took);
        assert_eq!(streams, ardupilot, "ArduPilot's own streams");
        assert!(!prearm, "nothing of PX4's is asked of ArduPilot");
        assert!(
            !targets.is_empty() && targets.iter().all(|target| *target == 1),
            "{targets:?}"
        );
        assert_eq!(
            session.vehicles[&key]
                .streams
                .keys()
                .copied()
                .collect::<BTreeSet<_>>(),
            ardupilot
        );
        assert_eq!(version_requests(&took), 1);
        converse(&mut session, &mut fake, took, 10);
        assert_eq!(
            session.vehicles[&key].observation.id,
            vid_from_uid(0xABCD, [0; 18]).unwrap_or_default()
        );
        assert_eq!(rssi_pct(&mut session, 1, 1_000), Some(50.0));
        assert_eq!(rssi_pct(&mut session, 192, 2_000), None);
        let late = session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 192),
                MavType::Quadrotor,
                MavAutopilot::Px4,
                false,
                0x0304_0000,
            ),
            3_000,
        );
        assert!(vehicles(&late).is_empty());
        assert_eq!(session.vehicles[&key].autopilot_component, 1);
        assert_eq!(
            session.vehicles[&key].observation.autopilot,
            "Ardupilotmega"
        );
    }

    /// UXD-222: a peripheral's `PARAM_VALUE` with the name of one of the
    /// autopilot's never enters the autopilot's download, even one saying
    /// it is the whole list.
    #[test]
    fn a_peripherals_param_value_stays_out_of_a_parameter_download() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let (mut session, vid) = identified(&mut fake);
        let (name, value, kind) = fake.parameters[0].clone();
        let mut stray = |_: &[u8]| {
            vec![crate::sim::param_value_frame(
                1,
                154,
                0,
                &name,
                value + 999.0,
                kind,
                1,
                0,
            )]
        };
        let done = download_by_list(1, &mut session, &mut fake, &vid, 10, &mut stray);
        let Some(Effect::Parameters {
            result: Ok(all), ..
        }) = done
            .iter()
            .find(|effect| matches!(effect, Effect::Parameters { .. }))
        else {
            panic!("{done:?}");
        };
        assert_eq!(all.len(), fake.parameters.len());
        let read = all
            .iter()
            .find(|param| param.name == name)
            .map(|param| param.value);
        assert_eq!(read, Some(value));
        assert!(
            !done
                .iter()
                .any(|effect| matches!(effect, Effect::ParamValue { .. })),
            "{done:?}"
        );
    }

    /// UXD-222: a peripheral's FTP refusal, in step with the autopilot's
    /// answers, does not stop the parameter file.
    #[test]
    fn a_peripherals_ftp_reply_stays_out_of_a_parameter_download() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        let (mut session, vid) = identified(&mut fake);
        let started = session.download_parameters(&vid, 10);
        let mut refusal = |reply: &[u8]| {
            crate::framing::split(reply)
                .frames
                .into_iter()
                .filter_map(|frame| match decode(frame)?.message {
                    Message::Ftp { payload, .. } => {
                        let mut nak = payload;
                        nak[3] = 129;
                        nak[4] = 1;
                        nak[12] = 1;
                        Some(crate::sim::ftp_frame((1, 154), (255, 190), 0, *nak))
                    }
                    _ => None,
                })
                .collect()
        };
        let done = converse_from(1, &mut session, &mut fake, started, 10, &mut refusal);
        assert!(
            matches!(done.first(), Some(Effect::Parameters { result: Ok(_), .. })),
            "{done:?}"
        );
        assert_eq!(
            (fake.files.bursts, fake.files.reads),
            (1, 0),
            "by FTP, in one burst"
        );
    }

    /// UXD-222: an autopilot that sends from a component other than 1,
    /// such as PX4 with another `MAV_COMP_ID`, keeps it and downloads its
    /// parameters from it.
    #[test]
    fn a_vehicle_whose_autopilot_is_not_component_1_downloads_its_parameters() {
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let mut session = Session::new(Config::default());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        let mut first = Vec::new();
        for frame in from_component(2, &fake.heartbeat()) {
            first.extend(session.ingest("l1", PEER, &frame, 0));
        }
        converse_from(2, &mut session, &mut fake, first, 0, &mut |_| Vec::new());
        assert_eq!(session.vehicles[&key].autopilot_component, 2);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        assert_eq!(vid, vid_from_uid(0xABCD, [0; 18]).unwrap_or_default());
        let done = download_by_list(2, &mut session, &mut fake, &vid, 10, &mut |_| Vec::new());
        let Some(Effect::Parameters {
            result: Ok(all), ..
        }) = done
            .iter()
            .find(|effect| matches!(effect, Effect::Parameters { .. }))
        else {
            panic!("{done:?}");
        };
        assert_eq!(all.len(), fake.parameters.len());
        assert_eq!(session.vehicles[&key].autopilot_component, 2);
    }

    /// UXD-222: PX4 at component 1, taking over from a component heard
    /// first that said it was ArduPilot, is asked for PX4's own streams and
    /// its arming checks.
    #[test]
    fn px4_taking_over_at_component_1_is_asked_for_its_own_streams_and_checks() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut session = Session::new(Config::default());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 192),
                MavType::Quadrotor,
                MavAutopilot::Ardupilotmega,
                false,
                0,
            ),
            0,
        );
        let took = session.ingest(
            "l1",
            PEER,
            &crate::sim::px4_heartbeat_frame(1, 0, 0x0304_0000),
            10,
        );
        let px4: BTreeSet<u32> = stream_rates("Px4", "Quadrotor").map(|(id, _)| id).collect();
        let (streams, prearm, targets) = asked(&took);
        assert_eq!(streams, px4);
        assert!(prearm, "RUN_PREARM_CHECKS: {took:?}");
        assert!(targets.iter().all(|target| *target == 1), "{targets:?}");
        let vehicle = &session.vehicles[&key];
        assert_eq!(
            (
                vehicle.autopilot_component,
                vehicle.observation.autopilot.as_str()
            ),
            (1, "Px4")
        );
        assert_eq!(
            vehicle.streams.keys().copied().collect::<BTreeSet<_>>(),
            px4
        );
    }

    /// UXD-222: a parameter download from the component heard first ends
    /// when component 1 takes over, rather than finishing with the other
    /// component's values and component 1's mixed. Component 1's own comes
    /// whole afterwards.
    #[test]
    fn a_parameter_download_from_the_component_heard_first_ends_when_component_1_takes_over() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let mut session = Session::new(Config::default());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        let mut first = Vec::new();
        for frame in from_component(192, &fake.heartbeat()) {
            first.extend(session.ingest("l1", PEER, &frame, 0));
        }
        converse_from(192, &mut session, &mut fake, first, 0, &mut |_| Vec::new());
        assert_eq!(session.vehicles[&key].autopilot_component, 192);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let autopilot = beat_of(
            (1, 1),
            MavType::Quadrotor,
            MavAutopilot::Ardupilotmega,
            false,
            0,
        );
        let mut values = 0;
        let mut take_over = |reply: &[u8]| {
            if matches!(
                decode(reply).map(|d| d.message),
                Some(Message::ParamValue { .. })
            ) {
                values += 1;
            }
            if values == 3 {
                values += 1;
                vec![autopilot.clone()]
            } else {
                Vec::new()
            }
        };
        let done = download_by_list(192, &mut session, &mut fake, &vid, 10, &mut take_over);
        let ended: Vec<_> = done
            .iter()
            .filter(|effect| matches!(effect, Effect::Parameters { .. }))
            .collect();
        assert!(
            matches!(
                ended.as_slice(),
                [Effect::Parameters {
                    result: Err(Failure::Rejected(_)),
                    ..
                }]
            ),
            "{ended:?}"
        );
        assert_eq!(session.vehicles[&key].autopilot_component, 1);
        let again = download_by_list(1, &mut session, &mut fake, &vid, 20_000_000, &mut |_| {
            Vec::new()
        });
        let Some(Effect::Parameters {
            result: Ok(all), ..
        }) = again
            .iter()
            .find(|effect| matches!(effect, Effect::Parameters { .. }))
        else {
            panic!("{again:?}");
        };
        assert_eq!(all.len(), fake.parameters.len());
    }

    /// UXD-222: a parameter download by FTP from the component heard first
    /// ends once, as a failure, when component 1 takes over mid-transfer,
    /// so the engine is never left waiting for it.
    #[test]
    fn a_parameter_download_by_ftp_from_the_component_heard_first_ends_once_when_component_1_takes_over()
     {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = true;
        let mut session = Session::new(Config::default());
        let key = ("l1".to_owned(), PEER.to_owned(), 1);
        let mut first = Vec::new();
        for frame in from_component(192, &fake.heartbeat()) {
            first.extend(session.ingest("l1", PEER, &frame, 0));
        }
        converse_from(192, &mut session, &mut fake, first, 0, &mut |_| Vec::new());
        assert_eq!(session.vehicles[&key].autopilot_component, 192);
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let autopilot = beat_of(
            (1, 1),
            MavType::Quadrotor,
            MavAutopilot::Ardupilotmega,
            false,
            0,
        );
        let mut replies = 0;
        let mut take_over = |reply: &[u8]| {
            if matches!(decode(reply).map(|d| d.message), Some(Message::Ftp { .. })) {
                replies += 1;
            }
            if replies == 2 {
                replies += 1;
                vec![autopilot.clone()]
            } else {
                Vec::new()
            }
        };
        let started = session.download_parameters(&vid, 10);
        let done = converse_from(192, &mut session, &mut fake, started, 10, &mut take_over);
        assert!(replies > 2, "taken over during the FTP transfer");
        let ended: Vec<_> = done
            .iter()
            .filter(|effect| matches!(effect, Effect::Parameters { .. }))
            .collect();
        assert!(
            matches!(
                ended.as_slice(),
                [Effect::Parameters {
                    result: Err(Failure::Rejected(_)),
                    ..
                }]
            ),
            "{ended:?}"
        );
        assert_eq!(session.vehicles[&key].autopilot_component, 1);
    }

    /// UXD-222: when component 1 takes over, the engine is told, and the
    /// autopilot's own boot is announced as a vehicle first heard is, not
    /// as a restart, so its parameters and mission are read from it.
    #[test]
    fn component_1_taking_over_announces_its_own_boot_as_first_heard() {
        use mavio::dialects::ardupilotmega::enums::{MavAutopilot, MavType};
        let s = 1_000_000;
        let mut fake = FakeVehicle::new(1, 0xABCD);
        fake.ftp = false;
        let mut session = Session::new(Config::default());
        let mut first = Vec::new();
        for frame in from_component(192, &fake.heartbeat()) {
            first.extend(session.ingest("l1", PEER, &frame, 0));
        }
        converse_from(192, &mut session, &mut fake, first, 0, &mut |_| Vec::new());
        let vid = session.vehicle_at("l1", PEER, 1).unwrap().to_owned();
        let booted = |effects: &[Effect]| {
            effects
                .iter()
                .filter_map(|e| match e {
                    Effect::Booted {
                        boot_instant_us,
                        restarted,
                        ..
                    } => Some((*boot_instant_us, *restarted)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let heard = |session: &mut Session, fake: &mut FakeVehicle, component: u8, at: u64| {
            let mut effects = Vec::new();
            for frame in from_component(component, &fake.telemetry(10.0).concat()) {
                effects.extend(session.ingest("l1", PEER, &frame, at));
            }
            effects.extend(session.tick(at));
            effects
        };
        assert_eq!(
            booted(&heard(&mut session, &mut fake, 192, 100 * s)),
            [(90 * s, false)]
        );

        let took_over = session.ingest(
            "l1",
            PEER,
            &beat_of(
                (1, 1),
                MavType::Quadrotor,
                MavAutopilot::Ardupilotmega,
                false,
                0,
            ),
            200 * s,
        );
        assert!(
            took_over.iter().any(|e| matches!(
                e,
                Effect::AutopilotChanged { vehicle_id } if *vehicle_id == vid
            )),
            "{took_over:?}"
        );
        assert_eq!(
            booted(&heard(&mut session, &mut fake, 1, 200 * s)),
            [(190 * s, false)],
            "announced again, not as a restart"
        );
        assert!(booted(&heard(&mut session, &mut fake, 1, 201 * s)).is_empty());
    }
}
