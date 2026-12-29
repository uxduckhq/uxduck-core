//! A minimal vehicle for tests and `uxduck dev fake-vehicle`: it sends
//! heartbeats, answers the request for `AUTOPILOT_VERSION` like an autopilot,
//! and flies a circle so there is telemetry to show. It is not a flight
//! simulator (SITL is, S17).

use mavio::dialects::ardupilotmega::enums::GpsFixType;
use mavio::dialects::ardupilotmega::enums::{
    EkfStatusFlags, MavAutopilot, MavCmd, MavFrame, MavModeFlag, MavSensorOrientation, MavState,
    MavSysStatusSensor, MavType, PositionTargetTypemask,
};
use mavio::dialects::ardupilotmega::messages::{
    Attitude, AutopilotVersion, AvailableModes, AvailableModesMonitor, BatteryStatus, CommandLong,
    ComponentMetadata, DistanceSensor, EkfStatusReport, GlobalPositionInt, GpsRawInt, Heartbeat,
    HomePosition, MissionCurrent, NavControllerOutput, PositionTargetGlobalInt, RadioStatus,
    RcChannels, ServoOutputRaw, SysStatus, TerrainReport, Timesync, VfrHud, Vibration, Wind,
};
use mavio::protocol::{V2, Versionless};
use mavio::{Frame, Message};

use crate::decode::{Message as Decoded, decode};
use crate::modes::AvailableMode;

pub(crate) fn frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    message: &dyn Message,
) -> Vec<u8> {
    let Ok(builder) = Frame::builder()
        .version(V2)
        .system_id(system_id)
        .component_id(component_id)
        .sequence(sequence)
        .message(message)
    else {
        return Vec::new();
    };
    let frame: Frame<Versionless> = builder.build().into_versionless();
    let mut buf = vec![0u8; frame.size()];
    let written = frame.serialize(&mut buf).unwrap_or(0);
    buf.truncate(written);
    buf
}

/// `SYS_STATUS` as the fork in `fixtures/acme_fork.xml` sends it: ArduPilot's,
/// then its own `acme_payload_mv` (11.95 V) after the extensions.
fn forked_status(frame: &[u8]) -> Vec<u8> {
    use mavio::protocol::Dialect;
    let (Some(header), Some(payload)) = (
        crate::framing::header(frame),
        crate::framing::payload(frame),
    ) else {
        return frame.to_vec();
    };
    let mut payload = payload.to_vec();
    payload.resize(43, 0);
    payload.extend_from_slice(&11_950_u16.to_le_bytes());
    let extra = mavio::dialects::ardupilotmega::Ardupilotmega::message_info(1)
        .map_or(0, mavio::protocol::MessageSpec::crc_extra);
    crate::custom::frame_from(
        (header.system_id, header.component_id, header.sequence),
        1,
        &payload,
        extra,
    )
}

/// That fork's `ACME_STATUS` (43001): surveying (mode 3), armed and hot.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a simulated time"
)]
fn acme_status(system_id: u8, sequence: u8, t_s: f64) -> Vec<u8> {
    static EXTRA: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    let extra = *EXTRA.get_or_init(|| {
        crate::custom::read(&[("acme_fork.xml", include_str!("../fixtures/acme_fork.xml"))])
            .ok()
            .and_then(|read| read.messages.into_iter().find(|m| m.id == 43001))
            .map_or(0, |m| m.crc_extra)
    });
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&((t_s * 1e6) as u64).to_le_bytes());
    payload.extend_from_slice(&15.8_f32.to_le_bytes());
    payload.extend_from_slice(&[3, 0x05]);
    payload.extend_from_slice(b"ACME-1\0\0");
    payload.extend_from_slice(&2_350_i16.to_le_bytes());
    crate::custom::frame_from((system_id, 1, sequence), 43001, &payload, extra)
}

/// A quadcopter heartbeat from an ArduPilot autopilot.
#[must_use]
pub fn heartbeat_frame(system_id: u8, component_id: u8, sequence: u8) -> Vec<u8> {
    armed_heartbeat_frame(system_id, component_id, sequence, false, 0)
}

/// A copter heartbeat with its armed flag and mode (`custom_mode`).
#[must_use]
pub fn armed_heartbeat_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    armed: bool,
    custom_mode: u32,
) -> Vec<u8> {
    typed_heartbeat_frame(
        (system_id, component_id, sequence),
        MavType::Quadrotor,
        armed,
        custom_mode,
    )
}

/// An ArduPilot heartbeat of a type, with its armed flag and mode: a
/// plane's is `FixedWing` (S190).
fn typed_heartbeat_frame(
    route: (u8, u8, u8),
    type_: MavType,
    armed: bool,
    custom_mode: u32,
) -> Vec<u8> {
    autopilot_heartbeat_frame(
        route,
        MavAutopilot::Ardupilotmega,
        type_,
        armed,
        custom_mode,
    )
}

/// A heartbeat of an autopilot and a type (S191: PX4's fake).
fn autopilot_heartbeat_frame(
    (system_id, component_id, sequence): (u8, u8, u8),
    autopilot: MavAutopilot,
    type_: MavType,
    armed: bool,
    custom_mode: u32,
) -> Vec<u8> {
    let mut base_mode = MavModeFlag::CUSTOM_MODE_ENABLED;
    if armed {
        base_mode |= MavModeFlag::SAFETY_ARMED;
    }
    let heartbeat = Heartbeat {
        type_,
        autopilot,
        base_mode,
        custom_mode,
        system_status: MavState::Standby,
        mavlink_version: 3,
    };
    frame(system_id, component_id, sequence, &heartbeat)
}

/// A PX4 quadcopter's heartbeat in a mode (`custom_mode`), disarmed.
#[must_use]
pub fn px4_heartbeat_frame(system_id: u8, sequence: u8, custom_mode: u32) -> Vec<u8> {
    let heartbeat = Heartbeat {
        type_: MavType::Quadrotor,
        autopilot: MavAutopilot::Px4,
        base_mode: MavModeFlag::CUSTOM_MODE_ENABLED,
        custom_mode,
        system_status: MavState::Standby,
        mavlink_version: 3,
    };
    frame(system_id, 1, sequence, &heartbeat)
}

/// `GLOBAL_POSITION_INT` at an altitude above mean sea level and above
/// home, in millimetres.
#[must_use]
pub fn global_position_frame(
    system_id: u8,
    sequence: u8,
    alt_mm: i32,
    relative_alt_mm: i32,
) -> Vec<u8> {
    let position = GlobalPositionInt {
        time_boot_ms: 1000,
        alt: alt_mm,
        relative_alt: relative_alt_mm,
        hdg: u16::MAX,
        ..GlobalPositionInt::default()
    };
    frame(system_id, 1, sequence, &position)
}

/// `GLOBAL_POSITION_INT` at a place (degrees times 10^7), an altitude
/// above mean sea level and above home in millimetres, and a time since
/// boot.
#[must_use]
pub fn global_position_at_frame(
    (system_id, sequence): (u8, u8),
    (lat_e7, lon_e7): (i32, i32),
    (alt_mm, relative_alt_mm): (i32, i32),
    time_boot_ms: u32,
) -> Vec<u8> {
    let position = GlobalPositionInt {
        time_boot_ms,
        lat: lat_e7,
        lon: lon_e7,
        alt: alt_mm,
        relative_alt: relative_alt_mm,
        hdg: u16::MAX,
        ..GlobalPositionInt::default()
    };
    frame(system_id, 1, sequence, &position)
}

/// `HOME_POSITION` at a place (degrees times 10^7) and an altitude above
/// mean sea level in millimetres.
#[must_use]
pub fn home_position_frame(
    (system_id, sequence): (u8, u8),
    (latitude_e7, longitude_e7): (i32, i32),
    altitude_mm: i32,
) -> Vec<u8> {
    let home = HomePosition {
        latitude: latitude_e7,
        longitude: longitude_e7,
        altitude: altitude_mm,
        ..HomePosition::default()
    };
    frame(system_id, 1, sequence, &home)
}

/// `ATTITUDE`: roll, pitch and yaw in degrees, at a time since boot.
#[must_use]
pub fn attitude_frame(
    (system_id, sequence): (u8, u8),
    (roll_deg, pitch_deg, yaw_deg): (f32, f32, f32),
    time_boot_ms: u32,
) -> Vec<u8> {
    let attitude = Attitude {
        time_boot_ms,
        roll: roll_deg.to_radians(),
        pitch: pitch_deg.to_radians(),
        yaw: yaw_deg.to_radians(),
        ..Attitude::default()
    };
    frame(system_id, 1, sequence, &attitude)
}

/// `PID_TUNING` for one axis (1 roll, 2 pitch, 3 yaw): desired and achieved
/// rate in rad/s, as a copter sends them, with no terms.
#[must_use]
pub fn pid_tuning_frame(
    (system_id, sequence): (u8, u8),
    axis: u8,
    desired: f32,
    achieved: f32,
) -> Vec<u8> {
    let extra =
        <mavio::dialects::ardupilotmega::Ardupilotmega as mavio::protocol::Dialect>::message_info(
            194,
        )
        .map_or(0, mavio::protocol::MessageSpec::crc_extra);
    let mut payload: Vec<u8> = [desired, achieved, 0.0, 0.0, 0.0, 0.0]
        .iter()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    payload.push(axis);
    crate::custom::frame_from((system_id, 1, sequence), 194, &payload, extra)
}

/// `SYSTEM_TIME`: the vehicle's GPS time and its time since boot.
#[must_use]
pub fn system_time_frame(
    system_id: u8,
    sequence: u8,
    time_unix_usec: u64,
    time_boot_ms: u32,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::SystemTime;
    let message = SystemTime {
        time_unix_usec,
        time_boot_ms,
    };
    frame(system_id, 1, sequence, &message)
}

/// A ground station's heartbeat, which must never become a vehicle.
#[must_use]
pub fn gcs_heartbeat_frame(system_id: u8, component_id: u8, sequence: u8) -> Vec<u8> {
    let heartbeat = Heartbeat {
        type_: MavType::Gcs,
        autopilot: MavAutopilot::Invalid,
        base_mode: MavModeFlag::empty(),
        custom_mode: 0,
        system_status: MavState::Active,
        mavlink_version: 3,
    };
    frame(system_id, component_id, sequence, &heartbeat)
}

/// `TIMESYNC` (S261) from `system_id` and `component_id` to a target (0
/// for anyone): a request with `tc1` 0, or a reply with the answerer's
/// clock in `tc1` and the request's `ts1` echoed.
#[must_use]
pub fn timesync_frame(
    (system_id, component_id, sequence): (u8, u8, u8),
    (tc1, ts1): (i64, i64),
    (target_system, target_component): (u8, u8),
) -> Vec<u8> {
    let message = Timesync {
        tc1,
        ts1,
        target_system,
        target_component,
    };
    frame(system_id, component_id, sequence, &message)
}

#[must_use]
pub fn autopilot_version_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    uid: u64,
    flight_sw_version: u32,
) -> Vec<u8> {
    autopilot_version_frame_with_commit(
        system_id,
        component_id,
        sequence,
        uid,
        flight_sw_version,
        [0; 8],
    )
}

/// `AUTOPILOT_VERSION` with `flight_custom_version`, where ArduPilot puts
/// the first 8 characters of its git hash.
#[must_use]
pub fn autopilot_version_frame_with_commit(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    uid: u64,
    flight_sw_version: u32,
    flight_custom_version: [u8; 8],
) -> Vec<u8> {
    let version = AutopilotVersion {
        uid,
        flight_sw_version,
        flight_custom_version,
        ..AutopilotVersion::default()
    };
    frame(system_id, component_id, sequence, &version)
}

/// `MAV_CMD_REQUEST_MESSAGE` for `AUTOPILOT_VERSION` (message 148).
#[must_use]
pub fn request_autopilot_version_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
) -> Vec<u8> {
    let command = CommandLong {
        target_system,
        target_component,
        command: MavCmd::RequestMessage,
        param1: 148.0,
        ..CommandLong::default()
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &command)
}

/// `MAV_CMD_REQUEST_MESSAGE` for a message id, from the daemon's GCS
/// address; `param2` is the message's own parameter, such as a stream id
/// (0 for all).
#[must_use]
pub fn request_message_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    message_id: u32,
    param2: f32,
) -> Vec<u8> {
    #[allow(clippy::cast_precision_loss, reason = "message ids are small")]
    let command = CommandLong {
        target_system,
        target_component,
        command: MavCmd::RequestMessage,
        param1: message_id as f32,
        param2,
        ..CommandLong::default()
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &command)
}

/// One mode of a vehicle's own list (`AVAILABLE_MODES`): `mode_index` from
/// 1 to `number_modes`.
#[must_use]
pub fn available_modes_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    number_modes: u8,
    mode_index: u8,
    mode: &AvailableMode,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::enums::{MavModeProperty, MavStandardMode};
    let mut mode_name = [0u8; 35];
    let name = mode.name.as_bytes();
    let n = name.len().min(34);
    mode_name[..n].copy_from_slice(&name[..n]);
    let properties = u8::from(mode.advanced) | (u8::from(!mode.selectable) << 1);
    let message = AvailableModes {
        number_modes,
        mode_index,
        standard_mode: MavStandardMode::NonStandard,
        custom_mode: mode.number,
        properties: MavModeProperty::from_bits_retain(properties),
        mode_name,
    };
    frame(system_id, component_id, sequence, &message)
}

/// The vehicle's list of modes changed (`AVAILABLE_MODES_MONITOR`).
#[must_use]
pub fn available_modes_monitor_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    seq: u8,
) -> Vec<u8> {
    frame(
        system_id,
        component_id,
        sequence,
        &AvailableModesMonitor { seq },
    )
}

/// Where the fake PX4 keeps its general metadata, when it has any, as PX4
/// 1.17 does.
pub const PX4_GENERAL_METADATA: &str = "/etc/extras/component_general.json.xz";

/// `COMPONENT_METADATA`: the general metadata at `uri` (ADR-0021 P12).
#[must_use]
pub fn component_metadata_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    uri: &str,
) -> Vec<u8> {
    let mut uri_bytes = [0u8; 100];
    for (to, from) in uri_bytes.iter_mut().zip(uri.bytes()) {
        *to = from;
    }
    let message = ComponentMetadata {
        uri: uri_bytes,
        ..ComponentMetadata::default()
    };
    frame(system_id, component_id, sequence, &message)
}

/// A `COMMAND_LONG` from the daemon's GCS address. `confirmation` counts
/// retransmissions (the MAVLink command protocol).
#[must_use]
pub fn command_long_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    command: u16,
    params: [f32; 7],
    confirmation: u8,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(33);
    for param in params {
        payload.extend_from_slice(&param.to_le_bytes());
    }
    payload.extend_from_slice(&command.to_le_bytes());
    payload.extend_from_slice(&[target_system, target_component, confirmation]);
    crate::custom::frame_from(
        (gcs, crate::GCS_COMPONENT_ID, sequence),
        COMMAND_LONG.0,
        &payload,
        COMMAND_LONG.1,
    )
}

/// `COMMAND_LONG`, `COMMAND_INT`, `MISSION_ITEM_INT` and `COMMAND_ACK`: their
/// message ids and CRC extras. UXDuck writes them byte by byte, in MAVLink's
/// wire order, so a `MAV_CMD` or `MAV_FRAME` newer than mavio's dialect
/// goes out as its number rather than as another command.
const COMMAND_LONG: (u32, u8) = (76, 152);
const COMMAND_INT: (u32, u8) = (75, 158);
const MISSION_ITEM_INT: (u32, u8) = (73, 38);
const COMMAND_ACK: (u32, u8) = (77, 143);

/// Param1 to param4, then x, y and z: the start of `COMMAND_INT` and
/// `MISSION_ITEM_INT`.
fn params_and_place(params: [f32; 4], x: i32, y: i32, z: f32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(38);
    for param in params {
        payload.extend_from_slice(&param.to_le_bytes());
    }
    payload.extend_from_slice(&x.to_le_bytes());
    payload.extend_from_slice(&y.to_le_bytes());
    payload.extend_from_slice(&z.to_le_bytes());
    payload
}

/// A `COMMAND_INT`'s place: its frame, `param1` to `param4`, and the
/// position as the message carries it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntPlace {
    /// `MAV_FRAME`.
    pub frame: u8,
    pub params: [f32; 4],
    /// Latitude, degrees times 1e7.
    pub x: i32,
    /// Longitude, degrees times 1e7.
    pub y: i32,
    /// The height in the frame.
    pub z: f32,
}

/// A `COMMAND_INT` from the daemon's GCS address: a command with a place,
/// such as `DO_REPOSITION`. It has no confirmation count; a retry is the
/// same frame again.
#[must_use]
pub fn command_int_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    command: u16,
    place: IntPlace,
) -> Vec<u8> {
    let mut payload = params_and_place(place.params, place.x, place.y, place.z);
    payload.extend_from_slice(&command.to_le_bytes());
    payload.extend_from_slice(&[target_system, target_component, place.frame, 0, 0]);
    crate::custom::frame_from(
        (gcs, crate::GCS_COMPONENT_ID, sequence),
        COMMAND_INT.0,
        &payload,
        COMMAND_INT.1,
    )
}

/// A vehicle's `COMMAND_ACK` to a ground station's `(system, component)`.
#[must_use]
pub fn command_ack_frame(
    system_id: u8,
    component_id: u8,
    to: (u8, u8),
    sequence: u8,
    command: u16,
    result: u8,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(10);
    payload.extend_from_slice(&command.to_le_bytes());
    payload.extend_from_slice(&[result, 0, 0, 0, 0, 0, to.0, to.1]);
    crate::custom::frame_from(
        (system_id, component_id, sequence),
        COMMAND_ACK.0,
        &payload,
        COMMAND_ACK.1,
    )
}

/// The fake vehicle's script (S259), as ArduPilot's own hello world.
const HELLO_LUA: &str = "-- Says hello every five seconds.\nfunction update()\n  gcs:send_text(6, \"hello, world\")\n  return update, 5000\nend\n\nreturn update()\n";

/// `STATUSTEXT`: one message, or one 50-byte part of a long one (`id` not 0).
#[must_use]
pub fn status_text_frame(
    system_id: u8,
    sequence: u8,
    severity: u8,
    text: &str,
    (id, chunk_seq): (u16, u8),
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::enums::MavSeverity;
    use mavio::dialects::ardupilotmega::messages::Statustext;
    let mut bytes = [0u8; 50];
    let len = text.len().min(50);
    bytes[..len].copy_from_slice(&text.as_bytes()[..len]);
    let message = Statustext {
        severity: MavSeverity::try_from(severity).unwrap_or(MavSeverity::Info),
        text: bytes,
        id,
        chunk_seq,
    };
    frame(system_id, 1, sequence, &message)
}

/// `SETUP_SIGNING` from the ground station (ADR-0004 G5, G7): the key the
/// vehicle signs with from now on, or all zeros to stop.
#[must_use]
pub fn setup_signing_frame(
    gcs: u8,
    (target_system, target_component): (u8, u8),
    sequence: u8,
    secret_key: [u8; 32],
    initial_timestamp: u64,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::SetupSigning;
    let message = SetupSigning {
        target_system,
        target_component,
        secret_key,
        initial_timestamp,
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &message)
}

/// A `MAG_CAL_REPORT` built from its bytes (S185), so it can carry a
/// `cal_status` the dialect's enum lacks (8 to 10, from current `MAVLink`).
#[must_use]
#[allow(clippy::too_many_arguments, reason = "the message's own fields")]
pub fn mag_cal_report_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    compass_id: u8,
    cal_mask: u8,
    cal_status: u8,
    fitness: f32,
    offsets: [f32; 3],
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::MagCalReport;
    let mut payload = [0u8; 44];
    let floats = [
        fitness, offsets[0], offsets[1], offsets[2], 1.0, 1.0, 1.0, 0.0, 0.0, 0.0,
    ];
    for (i, value) in floats.iter().enumerate() {
        payload[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    payload[40] = compass_id;
    payload[41] = cal_mask;
    payload[42] = cal_status;
    payload[43] = u8::from(cal_status == 4);
    let frame: Frame<Versionless> = Frame::builder()
        .version(V2)
        .system_id(system_id)
        .component_id(component_id)
        .sequence(sequence)
        .message_id(192)
        .payload(&payload)
        .crc_extra(MagCalReport::crc_extra())
        .build()
        .into_versionless();
    let mut buf = vec![0u8; frame.size()];
    let written = frame.serialize(&mut buf).unwrap_or(0);
    buf.truncate(written);
    buf
}

/// `MAV_CMD_SET_MESSAGE_INTERVAL`: stream `message_id` every `interval_us`.
#[must_use]
pub fn set_message_interval_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    message_id: u32,
    interval_us: u32,
) -> Vec<u8> {
    #[allow(
        clippy::cast_precision_loss,
        reason = "ids and intervals fit f32 exactly enough"
    )]
    let command = CommandLong {
        target_system,
        target_component,
        command: MavCmd::SetMessageInterval,
        param1: message_id as f32,
        param2: interval_us as f32,
        ..CommandLong::default()
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &command)
}

/// A `TERRAIN_REQUEST`, which the daemon must not answer.
#[must_use]
pub fn terrain_request_frame(system_id: u8, component_id: u8, sequence: u8) -> Vec<u8> {
    frame(
        system_id,
        component_id,
        sequence,
        &mavio::dialects::ardupilotmega::messages::TerrainRequest::default(),
    )
}

/// `TERRAIN_REQUEST` for a block's missing groups, as ArduPilot asks (S118).
#[must_use]
pub fn terrain_block_request_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    block: crate::terrain::Block,
    mask: u64,
) -> Vec<u8> {
    frame(
        system_id,
        component_id,
        sequence,
        &mavio::dialects::ardupilotmega::messages::TerrainRequest {
            lat: block.lat,
            lon: block.lon,
            grid_spacing: block.spacing,
            mask,
        },
    )
}

/// `TERRAIN_CHECK`: the vehicle's terrain height at a point, asked by the
/// ground station (S119).
#[must_use]
pub fn terrain_check_frame(gcs: u8, sequence: u8, lat: i32, lon: i32) -> Vec<u8> {
    frame(
        gcs,
        crate::GCS_COMPONENT_ID,
        sequence,
        &mavio::dialects::ardupilotmega::messages::TerrainCheck { lat, lon },
    )
}

/// `LOG_REQUEST_LIST` for every log the autopilot has, from the ground
/// station.
#[must_use]
pub fn log_request_list_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
) -> Vec<u8> {
    frame(
        gcs,
        crate::GCS_COMPONENT_ID,
        sequence,
        &mavio::dialects::ardupilotmega::messages::LogRequestList {
            target_system,
            target_component,
            start: 0,
            end: u16::MAX,
        },
    )
}

/// `LOG_ENTRY`: one of a vehicle's logs, as ArduPilot lists them.
#[must_use]
pub fn log_entry_frame(
    (system_id, component_id): (u8, u8),
    sequence: u8,
    (id, last): (u16, u16),
    time_utc: u32,
    size: u32,
) -> Vec<u8> {
    frame(
        system_id,
        component_id,
        sequence,
        &mavio::dialects::ardupilotmega::messages::LogEntry {
            id,
            num_logs: last,
            last_log_num: last,
            time_utc,
            size,
        },
    )
}

/// `TERRAIN_DATA`: one group's heights for a block, from the ground station
/// (S118).
#[must_use]
pub fn terrain_data_frame(
    gcs: u8,
    sequence: u8,
    block: crate::terrain::Block,
    group: crate::terrain::Group,
) -> Vec<u8> {
    frame(
        gcs,
        crate::GCS_COMPONENT_ID,
        sequence,
        &mavio::dialects::ardupilotmega::messages::TerrainData {
            lat: block.lat,
            lon: block.lon,
            grid_spacing: block.spacing,
            gridbit: group.gridbit,
            data: group.heights,
        },
    )
}

fn param_id(name: &str) -> [u8; 16] {
    let mut id = [0u8; 16];
    for (slot, byte) in id.iter_mut().zip(name.bytes()) {
        *slot = byte;
    }
    id
}

fn param_type(value: u8) -> mavio::dialects::ardupilotmega::enums::MavParamType {
    mavio::dialects::ardupilotmega::enums::MavParamType::try_from(value).unwrap_or_default()
}

fn mission_type() -> mavio::dialects::ardupilotmega::enums::MavMissionType {
    mavio::dialects::ardupilotmega::enums::MavMissionType::Mission
}

/// `MAV_MISSION_TYPE`: 0 the mission, 1 the fence, 2 rally points.
fn mission_type_of(kind: u8) -> mavio::dialects::ardupilotmega::enums::MavMissionType {
    mavio::dialects::ardupilotmega::enums::MavMissionType::try_from(kind)
        .unwrap_or_else(|_| mission_type())
}

/// `PARAM_REQUEST_LIST` from the daemon.
#[must_use]
pub fn param_request_list_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::ParamRequestList;
    let request = ParamRequestList {
        target_system,
        target_component,
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &request)
}

/// `PARAM_REQUEST_READ` by index from the daemon.
#[must_use]
pub fn param_request_read_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    index: u16,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::ParamRequestRead;
    let request = ParamRequestRead {
        target_system,
        target_component,
        param_id: [0; 16],
        param_index: i16::try_from(index).unwrap_or(-1),
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &request)
}

/// `PARAM_SET` from the daemon.
/// `FILE_TRANSFER_PROTOCOL` with a payload (S74): from the ground station
/// to a vehicle, or with `from` set, a vehicle's answer.
#[must_use]
pub fn ftp_frame(from: (u8, u8), target: (u8, u8), sequence: u8, payload: [u8; 251]) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::FileTransferProtocol;
    let message = FileTransferProtocol {
        target_network: 0,
        target_system: target.0,
        target_component: target.1,
        payload,
    };
    frame(from.0, from.1, sequence, &message)
}

/// A request to a camera about its own settings (S411): the whole list, one
/// by name or by its place in the list, or one written.
#[must_use]
pub fn param_ext_frame(
    from: (u8, u8),
    target: (u8, u8),
    sequence: u8,
    out: &crate::camera_params::Out,
) -> Vec<u8> {
    use crate::camera_params::Out;
    use mavio::dialects::ardupilotmega::messages::{
        ParamExtRequestList, ParamExtRequestRead, ParamExtSet,
    };
    let (target_system, target_component) = target;
    match out {
        Out::List => frame(
            from.0,
            from.1,
            sequence,
            &ParamExtRequestList {
                target_system,
                target_component,
            },
        ),
        Out::Read(name) => frame(
            from.0,
            from.1,
            sequence,
            &ParamExtRequestRead {
                target_system,
                target_component,
                param_id: crate::payload::wire::text(name),
                param_index: -1,
            },
        ),
        Out::ReadIndex(index) => frame(
            from.0,
            from.1,
            sequence,
            &ParamExtRequestRead {
                target_system,
                target_component,
                param_id: [0; 16],
                param_index: i16::try_from(*index).unwrap_or(i16::MAX),
            },
        ),
        Out::Set { name, value } => frame(
            from.0,
            from.1,
            sequence,
            &ParamExtSet {
                target_system,
                target_component,
                param_id: crate::payload::wire::text(name),
                param_value: value.bytes(),
                param_type: ext_type(value.kind()),
            },
        ),
    }
}

/// A `MAV_PARAM_EXT_TYPE` by its number: one of the protocol's eleven.
pub(crate) fn ext_type(kind: u8) -> mavio::dialects::ardupilotmega::enums::MavParamExtType {
    use mavio::dialects::ardupilotmega::enums::MavParamExtType as Type;
    match kind {
        2 => Type::Int8,
        3 => Type::Uint16,
        4 => Type::Int16,
        5 => Type::Uint32,
        6 => Type::Int32,
        7 => Type::Uint64,
        8 => Type::Int64,
        9 => Type::Real32,
        10 => Type::Real64,
        11 => Type::Custom,
        _ => Type::Uint8,
    }
}

#[must_use]
pub fn param_set_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    name: &str,
    value: f32,
    kind: u8,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::ParamSet;
    let set = ParamSet {
        target_system,
        target_component,
        param_id: param_id(name),
        param_value: value,
        param_type: param_type(kind),
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &set)
}

/// A vehicle's `PARAM_VALUE`.
#[must_use]
#[allow(clippy::too_many_arguments, reason = "the message's own fields")]
pub fn param_value_frame(
    system_id: u8,
    component_id: u8,
    sequence: u8,
    name: &str,
    value: f32,
    kind: u8,
    count: u16,
    index: u16,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::ParamValue;
    let value = ParamValue {
        param_id: param_id(name),
        param_value: value,
        param_type: param_type(kind),
        param_count: count,
        param_index: index,
    };
    frame(system_id, component_id, sequence, &value)
}

/// `MISSION_REQUEST_LIST` from the daemon.
#[must_use]
pub fn mission_request_list_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    kind: u8,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::MissionRequestList;
    let request = MissionRequestList {
        target_system,
        target_component,
        mission_type: mission_type_of(kind),
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &request)
}

/// Where a mission message comes from and goes to: `(system, component)`
/// of the sender, then of the target.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    pub from: (u8, u8),
    pub to: (u8, u8),
}

impl Route {
    /// From the daemon, as ground station `gcs`, to a vehicle's component.
    #[must_use]
    pub const fn to_vehicle(gcs: u8, system_id: u8, component_id: u8) -> Self {
        Self {
            from: (gcs, crate::GCS_COMPONENT_ID),
            to: (system_id, component_id),
        }
    }

    /// From a vehicle's component to a ground station's `(system,
    /// component)`.
    #[must_use]
    pub const fn to_gcs(system_id: u8, component_id: u8, gcs: (u8, u8)) -> Self {
        Self {
            from: (system_id, component_id),
            to: gcs,
        }
    }
}

/// `MISSION_ITEM_REACHED`: the vehicle reached mission item `seq` (S343).
#[must_use]
pub fn mission_item_reached_frame(system_id: u8, sequence: u8, seq: u16) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::MissionItemReached;
    frame(system_id, 1, sequence, &MissionItemReached { seq })
}

/// `MISSION_COUNT`: the daemon starting an upload, or a vehicle answering a
/// request for its list.
#[must_use]
pub fn mission_count_frame(route: Route, sequence: u8, count: u16, kind: u8) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::MissionCount;
    let message = MissionCount {
        target_system: route.to.0,
        target_component: route.to.1,
        count,
        mission_type: mission_type_of(kind),
        opaque_id: 0,
    };
    frame(route.from.0, route.from.1, sequence, &message)
}

/// `MISSION_REQUEST_INT` for item `seq`.
#[must_use]
pub fn mission_request_frame(route: Route, sequence: u8, seq: u16, kind: u8) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::MissionRequestInt;
    let message = MissionRequestInt {
        target_system: route.to.0,
        target_component: route.to.1,
        seq,
        mission_type: mission_type_of(kind),
    };
    frame(route.from.0, route.from.1, sequence, &message)
}

/// `MISSION_ITEM_INT`.
#[must_use]
pub fn mission_item_frame(
    route: Route,
    sequence: u8,
    item: &crate::decode::MissionItemInt,
) -> Vec<u8> {
    let mut payload = params_and_place(item.params, item.x, item.y, item.z);
    payload.extend_from_slice(&item.seq.to_le_bytes());
    payload.extend_from_slice(&item.command.to_le_bytes());
    payload.extend_from_slice(&[
        route.to.0,
        route.to.1,
        item.frame,
        u8::from(item.current),
        u8::from(item.autocontinue),
        item.mission_type,
    ]);
    crate::custom::frame_from(
        (route.from.0, route.from.1, sequence),
        MISSION_ITEM_INT.0,
        &payload,
        MISSION_ITEM_INT.1,
    )
}

/// `MISSION_ACK` with `MAV_MISSION_RESULT`.
#[must_use]
pub fn mission_ack_frame(route: Route, sequence: u8, result: u8, kind: u8) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::enums::MavMissionResult;
    use mavio::dialects::ardupilotmega::messages::MissionAck;
    let message = MissionAck {
        target_system: route.to.0,
        target_component: route.to.1,
        type_: MavMissionResult::try_from(result).unwrap_or(MavMissionResult::MavMissionError),
        mission_type: mission_type_of(kind),
        opaque_id: 0,
    };
    frame(route.from.0, route.from.1, sequence, &message)
}

/// `MANUAL_CONTROL` from the daemon: x pitch, y roll, z throttle (0 to
/// 1000), r yaw, and held button bits: 0 to 15 in `buttons`, 16 to 31 in
/// the `buttons2` extension.
#[must_use]
pub fn manual_control_frame(
    gcs: u8,
    target_system: u8,
    sequence: u8,
    sticks: [i16; 4],
    buttons: u32,
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::ManualControl;
    let [x, y, z, r] = sticks;
    #[allow(clippy::cast_possible_truncation, reason = "each half of the mask")]
    let message = ManualControl {
        target: target_system,
        x,
        y,
        z,
        r,
        buttons: (buttons & 0xFFFF) as u16,
        buttons2: (buttons >> 16) as u16,
        ..ManualControl::default()
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &message)
}

/// RC input PWM; untouched channels use `UINT16_MAX`, including extensions.
#[must_use]
pub fn rc_override_frame(
    gcs: u8,
    target_system: u8,
    target_component: u8,
    sequence: u8,
    channels: [u16; 18],
) -> Vec<u8> {
    use mavio::dialects::ardupilotmega::messages::RcChannelsOverride;
    let message = RcChannelsOverride {
        target_system,
        target_component,
        chan1_raw: channels[0],
        chan2_raw: channels[1],
        chan3_raw: channels[2],
        chan4_raw: channels[3],
        chan5_raw: channels[4],
        chan6_raw: channels[5],
        chan7_raw: channels[6],
        chan8_raw: channels[7],
        chan9_raw: channels[8],
        chan10_raw: channels[9],
        chan11_raw: channels[10],
        chan12_raw: channels[11],
        chan13_raw: channels[12],
        chan14_raw: channels[13],
        chan15_raw: channels[14],
        chan16_raw: channels[15],
        chan17_raw: channels[16],
        chan18_raw: channels[17],
    };
    frame(gcs, crate::GCS_COMPONENT_ID, sequence, &message)
}

/// `MAV_PARAM_TYPE_REAL32`, and the integer types ArduPilot uses.
pub const REAL32: u8 = 9;
pub const INT8: u8 = 2;
pub const INT16: u8 = 4;
pub const INT32: u8 = 6;

/// A few of `ArduCopter`'s parameters, with their types, as the fake
/// vehicle's table.
pub const FAKE_PARAMETERS: [(&str, f32, u8); 25] = [
    ("FORMAT_VERSION", 120.0, INT16),
    ("SYSID_THISMAV", 1.0, INT16),
    ("SYSID_MYGCS", 255.0, INT16),
    ("ANGLE_MAX", 3000.0, INT16),
    ("ARMING_CHECK", 1.0, INT32),
    ("BATT_CAPACITY", 3300.0, INT32),
    ("BATT_LOW_VOLT", 10.5, REAL32),
    ("BATT_FS_LOW_ACT", 2.0, INT8),
    ("FENCE_ENABLE", 0.0, INT8),
    ("FENCE_ALT_MAX", 100.0, REAL32),
    ("FENCE_RADIUS", 300.0, REAL32),
    ("FS_THR_ENABLE", 1.0, INT8),
    ("FS_GCS_ENABLE", 0.0, INT8),
    ("LAND_SPEED", 50.0, INT16),
    ("PILOT_SPEED_UP", 250.0, INT16),
    ("RTL_ALT", 1500.0, INT32),
    ("RTL_LOIT_TIME", 5000.0, INT32),
    ("WPNAV_SPEED", 1000.0, REAL32),
    ("WPNAV_SPEED_UP", 250.0, REAL32),
    ("WPNAV_SPEED_DN", 150.0, REAL32),
    ("WPNAV_RADIUS", 200.0, REAL32),
    ("WPNAV_ACCEL", 250.0, REAL32),
    ("SERIAL0_BAUD", 115.0, INT32),
    ("SR0_POSITION", 4.0, INT16),
    // Last, so the ranges tests write keep their place: the battery a
    // checklist rule can have the vehicle hold itself (S193).
    ("BATT_ARM_VOLT", 0.0, REAL32),
];

/// `MAV_SYS_STATUS_PREARM_CHECK`, set or not.
fn prearm(set: bool) -> MavSysStatusSensor {
    MavSysStatusSensor::from_bits_truncate(if set { 0x1000_0000 } else { 0 })
}

/// `MAV_SYS_STATUS_SENSOR_RC_RECEIVER`: the fake always has RC input, as
/// `ArduPilot`'s SITL does.
fn rc_receiver() -> MavSysStatusSensor {
    MavSysStatusSensor::from_bits_truncate(0x1_0000)
}

/// How long without `MANUAL_CONTROL` before the fake's failsafe: RTL.
pub const FAILSAFE_S: f64 = 1.5;

/// ArduPilot SITL's default home (CMAC, Canberra): degrees and metres AMSL.
const HOME: (f64, f64, f64) = (-35.363_261, 149.165_230, 584.0);

/// The `i`th aircraft the fake vehicle's receiver hears at `t_s`: circling
/// home, each wider, higher and slower than the last.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "MAVLink's integer fields"
)]
fn traffic_aircraft(i: u8, t_s: f64) -> mavio::dialects::ardupilotmega::messages::AdsbVehicle {
    use mavio::dialects::ardupilotmega::enums::{AdsbAltitudeType, AdsbEmitterType, AdsbFlags};
    let n = f64::from(i);
    let radius = 1_500.0 + 700.0 * n;
    let period = 240.0 + 60.0 * n;
    let angle = std::f64::consts::TAU * t_s / period + n;
    let (north, east) = (radius * angle.cos(), radius * angle.sin());
    let lat = HOME.0 + north / 111_320.0;
    let lon = HOME.1 + east / (111_320.0 * HOME.0.to_radians().cos());
    // Anticlockwise seen from above: the track leads the angle by 90°.
    let track = (angle.to_degrees() + 90.0).rem_euclid(360.0);
    let speed = std::f64::consts::TAU * radius / period;
    let mut callsign = [0u8; 9];
    let name = format!("TFC{:02}", i + 1);
    callsign[..name.len()].copy_from_slice(name.as_bytes());
    mavio::dialects::ardupilotmega::messages::AdsbVehicle {
        icao_address: 0x00AD_F000 + u32::from(i),
        lat: (lat * 1e7).round() as i32,
        lon: (lon * 1e7).round() as i32,
        altitude_type: AdsbAltitudeType::Geometric,
        altitude: ((HOME.2 + 150.0 + 120.0 * n) * 1000.0).round() as i32,
        heading: (track * 100.0).round() as u16,
        hor_velocity: (speed * 100.0).round() as u16,
        ver_velocity: 0,
        callsign,
        emitter_type: [
            AdsbEmitterType::Light,
            AdsbEmitterType::Rotocraft,
            AdsbEmitterType::Glider,
            AdsbEmitterType::Large,
            AdsbEmitterType::Uav,
        ][usize::from(i) % 5],
        tslc: 0,
        // Coordinates, altitude, heading, velocity, callsign, simulated and
        // vertical velocity.
        flags: AdsbFlags::from_bits_truncate(0x00df),
        squawk: 7000,
    }
}
/// How far the fake vehicle's terrain data puts the ground under home.
const TERRAIN_BELOW_HOME_M: f64 = 4.0;

/// Mission item 0, home, as ArduPilot keeps it.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "degrees fit the fixed point"
)]
pub fn home_item() -> crate::decode::MissionItemInt {
    crate::decode::MissionItemInt {
        seq: 0,
        frame: 0,
        command: 16,
        current: false,
        autocontinue: true,
        params: [0.0; 4],
        x: (HOME.0 * 1e7).round() as i32,
        y: (HOME.1 * 1e7).round() as i32,
        z: HOME.2 as f32,
        mission_type: 0,
    }
}

/// The camera commands the autopilot accepts for a camera of its own:
/// `IMAGE_START_CAPTURE`, `IMAGE_STOP_CAPTURE`, `VIDEO_START_CAPTURE`,
/// `VIDEO_STOP_CAPTURE` and `SET_CAMERA_ZOOM`.
const CAMERA_COMMANDS: [u16; 5] = [2000, 2001, 2500, 2501, 531];

/// The messages a payload sends when asked, which its autopilot does not
/// have: the camera's (259 to 263 and 269 to 271) and the gimbal's (280,
/// 281, 283 and 285).
const PAYLOAD_MESSAGES: [f32; 12] = [
    259.0, 260.0, 261.0, 262.0, 263.0, 269.0, 270.0, 271.0, 280.0, 281.0, 283.0, 285.0,
];

/// A vehicle that heartbeats and answers `AUTOPILOT_VERSION` requests.
#[allow(clippy::struct_excessive_bools, reason = "a test double's switches")]
#[derive(Clone, Debug)]
pub struct FakeVehicle {
    pub system_id: u8,
    pub uid: u64,
    /// Answers the version request only when true, to test a late UID.
    pub answers_version: bool,
    /// `flight_sw_version`: major, minor, patch and release type bytes.
    /// 4.5.1 official unless set.
    pub flight_sw_version: u32,
    /// The git hash characters it reports in `flight_custom_version`.
    pub commit: [u8; 8],
    /// Refuses to arm (`Denied`), as a failed pre-arm check does.
    pub refuses_arm: bool,
    /// Refuses to disarm unless forced, as `ArduCopter` does when it thinks
    /// it is still flying.
    pub refuses_disarm: bool,
    /// Never acknowledges commands, to test timeouts.
    pub ignores_commands: bool,
    /// Is still in its start script, as PX4 is for its first seconds:
    /// requests for its parameters go unanswered.
    pub starting: bool,
    /// Disarms itself before its first take-off, which it then refuses, as
    /// `ArduCopter` does left armed on the ground past `DISARM_DELAY`.
    pub disarms_before_take_off: bool,
    pub armed: bool,
    /// The key it signs with and checks what it hears against, once a
    /// ground station sent one (`SETUP_SIGNING`, ADR-0004 G5), as ArduPilot
    /// does on a radio: unsigned and wrongly signed frames are ignored.
    pub signing: Option<crate::signing::Key>,
    signing_clock: crate::signing::Clock,
    /// `ArduCopter`'s `custom_mode`: 0 is `STABILIZE`.
    pub mode: u32,
    /// Its parameters: name, value, `MAV_PARAM_TYPE`.
    pub parameters: Vec<(String, f32, u8)>,
    /// Leaves every nth parameter out of a list answer, as a lossy radio
    /// does, so the daemon has to ask for the gaps.
    pub drops_every: Option<usize>,
    /// The stored mission; item 0 is home, as on ArduPilot.
    pub mission: Vec<crate::decode::MissionItemInt>,
    /// Items it can store; more is refused with `MAV_MISSION_NO_SPACE`.
    pub mission_capacity: u16,
    /// Its fence and rally points (S128), as the mission protocol keeps them.
    pub fence: Vec<crate::decode::MissionItemInt>,
    pub rally: Vec<crate::decode::MissionItemInt>,
    /// Reports ids for its mission, fence and rally points in
    /// `MISSION_CURRENT` (S199), as PX4 does; ArduPilot sends zeros.
    pub plan_ids: bool,
    /// Those ids, by kind: a new one each time a kind is stored, 0 for an
    /// empty fence or rally points.
    plan_id: [u32; 3],
    /// The last id given.
    plan_id_counter: u32,
    /// `MISSION_CURRENT`'s `mission_state`: 0, unknown, unless set.
    pub mission_state: u8,
    /// An upload in progress: its kind, how many are coming, the items so far.
    upload: Option<(u8, u16, Vec<crate::decode::MissionItemInt>)>,
    /// Seconds into the run when it last booted; `time_boot_ms` counts
    /// from here.
    booted_at_s: f64,
    last_t_s: f64,
    /// Sits on the ground at home, as SITL starts, and climbs only after a
    /// take-off (S33). Otherwise it flies its circle from the start.
    pub on_ground: bool,
    /// Its height above home while `on_ground` is set.
    pub height_m: f64,
    /// Where a take-off is climbing to.
    target_m: Option<f64>,
    /// A `DO_REPOSITION` it is flying to (S9, Go to), in GUIDED.
    go_to: Option<GoTo>,
    /// Where it was at the last telemetry: latitude, longitude, height.
    last_position: (f64, f64, f64),
    /// Reports `MAV_SYS_STATUS_PREARM_CHECK`, passing from this many seconds
    /// into the run, and refuses to arm before then.
    pub prearm_from_s: Option<f64>,
    /// The latest `MANUAL_CONTROL` sticks, and when (in `telemetry` time).
    pub manual: Option<[i16; 4]>,
    manual_at_s: Option<f64>,
    /// Its camera on component 100, its gimbal on 154, or both (S402). Its
    /// system id is the vehicle's, and the gimbal manages itself, since
    /// this autopilot does not.
    pub payload: Option<crate::payload::Payload>,
    /// From when until when its camera has no power (S404), in the time
    /// `payload_step` is given: it is silent then, and back after.
    pub camera_silent_s: Option<(f64, f64)>,
    /// Its autopilot drives a camera of its own, as ArduPilot does with
    /// `CAM1_TYPE 1` (S404). Asked what cameras it has, it answers as
    /// ArduPilot 4.7 does (`AP_Camera_Backend::send_camera_information`):
    /// one that takes images, with no name, numbered 0 in `lens_id`.
    pub own_camera: bool,
    /// Sends ArduPilot's start-up messages as it boots, two of them
    /// warnings and one long enough to come in two parts (S26).
    pub startup_burst: bool,
    /// Says `PreArm: …` every 30 s while disarmed, as ArduPilot does.
    pub prearm_failure: bool,
    /// Repeats a warning every second, from 12 s in, after the start-up.
    pub repeat_warning: bool,
    /// Shakes more and more from 10 s in, past ArduPilot's 30 and 60 m/s²
    /// (S72).
    pub vibration_high: bool,
    /// Says "Leak Detected!" every 10 s, as `ArduSub` does (S72).
    pub leak: bool,
    /// Sends a fork's own messages, as a vehicle running the fork in
    /// `fixtures/acme_fork.xml` does (S252): `ACME_STATUS` (43001), and
    /// `SYS_STATUS` with the extension that fork adds.
    pub fork_messages: bool,
    /// Streams only the telemetry asked for with `SET_MESSAGE_INTERVAL`, as
    /// `ArduCopter` does with every `SRn_` rate at 0. Off, it streams it
    /// all, as a vehicle another ground station has set up does.
    pub streams_on_request: bool,
    /// The messages asked for, until it reboots.
    requested: std::collections::BTreeSet<u32>,
    /// The ground station it answers: whoever last sent it a frame, as
    /// ArduPilot replies to the sender, whatever its system id.
    gcs: (u8, u8),
    /// The battery's % at the start; it drains 1 % every 12 s (S77).
    pub battery_from_pct: f64,
    /// Its GPS has no fix from this many seconds into the run: no position
    /// from then on, as ArduPilot sends none without one. From 0, it never
    /// has one.
    pub gps_lost_from_s: Option<f64>,
    /// While it has no fix, it reports the position DCM reckons, as
    /// `ArduPlane` and Rover do (FB-313): from where it last had a fix, or
    /// from 0, 0 when it never had one, drifting about a metre a second,
    /// with an EKF that has no position of its own.
    pub dead_reckon: bool,
    /// Where it last had a fix, which DCM reckons from.
    fixed_at: (f64, f64),
    /// How many aircraft its ADS-B receiver hears (S168): each circles home
    /// at its own radius and height, reported once a second as
    /// `ADSB_VEHICLE`, as ArduPilot forwards what its receiver hears.
    pub traffic: u8,
    traffic_at_s: f64,
    /// Serves its storage and its parameters, with defaults, by MAVLink
    /// FTP as ArduPilot does (S74, S121); without it, only the list.
    pub ftp: bool,
    /// Has no terrain until a ground station sends it (S118), as ArduPilot
    /// with an empty terrain folder; `None` reports fixed terrain.
    pub terrain: Option<crate::fake_terrain::FakeTerrain>,
    /// What it stores, over FTP (S121).
    pub files: crate::fake_files::FakeFiles,
    /// The modes it lists itself when asked (`AVAILABLE_MODES`); none means
    /// older firmware, which does not answer.
    pub modes: Vec<AvailableMode>,
    /// Its compasses (S184), listed in its parameters by `add_compasses`;
    /// none lists none.
    pub compasses: Option<FakeCompasses>,
    /// Its accelerometers (S186): calibrated unless `add_accel` says not,
    /// and calibrated or levelled as `ArduPilot` does it.
    pub accel: crate::fake_accel::FakeAccel,
    /// Its radio (S187): listed by `add_radio`, its sticks moving as a
    /// person calibrating it would.
    pub radio: crate::fake_radio::FakeRadio,
    /// Its motor test (S188): answered always, its frame listed by
    /// `add_motors`.
    pub motors: crate::fake_motors::FakeMotors,
    /// Its airspeed sensor (S190): listed by `add_airspeed`, which makes it
    /// a plane that sits on the ground until armed.
    pub airspeed: crate::fake_airspeed::FakeAirspeed,
    /// PX4 (S191): set by `make_px4`, it heartbeats, lists its parameters
    /// and calibrates as PX4 does.
    pub px4: Option<crate::fake_px4::FakePx4>,
    /// When its battery is "replugged" after `ESC_CALIBRATION` 3 was set
    /// (S216): it restarts then, calibrates and sets the parameter back to
    /// 0, as `ArduPilot` does at its next start.
    esc_replug_at_s: Option<f64>,
    /// The true heading a calibration from a heading was given (S185):
    /// reported while it is disarmed, as a vehicle standing still facing
    /// that way would.
    held_heading: Option<f64>,
    said_leak_s: Option<f64>,
    said_compass_s: Option<f64>,
    /// When it last said each, in `telemetry` time.
    said_burst: bool,
    said_prearm_s: Option<f64>,
    said_repeat_s: Option<f64>,
    /// The autopilot's sequence; each other component counts its own, as a
    /// telemetry radio and a camera do (S261: loss is counted per sender).
    sequence: u8,
    sequences: std::collections::BTreeMap<u8, u8>,
}

/// A `param.pck` with defaults for these parameters: the defaults are the
/// values the fake vehicle starts with.
fn param_pck_of(parameters: &[(String, f32, u8)]) -> Vec<u8> {
    let params: Vec<crate::transfers::WithDefault> = parameters
        .iter()
        .map(|(name, value, kind)| {
            let default = FAKE_PARAMETERS
                .iter()
                .find(|(n, _, _)| n == name)
                .map(|(_, d, _)| *d);
            (
                crate::transfers::Param {
                    name: name.clone(),
                    value: *value,
                    kind: *kind,
                },
                default,
            )
        })
        .collect();
    crate::transfers::encode_param_pck(&params)
}

/// A straight flight from where the vehicle was to a place, at `GO_TO_MPS`,
/// then holding there: what `ArduCopter` does with `DO_REPOSITION` in
/// GUIDED, without its turns and speeds.
#[derive(Clone, Copy, Debug, PartialEq)]
struct GoTo {
    /// Latitude, longitude and height above home when the command came.
    from: (f64, f64, f64),
    /// Latitude, longitude and height above home asked for.
    to: (f64, f64, f64),
    /// When it came, in `telemetry` time.
    at_s: f64,
}

/// How fast the fake vehicle flies to a place.
const GO_TO_MPS: f64 = 10.0;

/// The fake vehicle's compasses' `COMPASS_DEV_ID`s: a QMC5883L on I2C, as
/// in a GPS module, then an AK09916 and an LIS3MDL on SPI.
const FAKE_COMPASS_IDS: [f32; 3] = [97_539.0, 590_114.0, 263_178.0];

/// How long the fake vehicle takes to calibrate its first compass; each
/// other takes 3 s more, so their percentages differ.
const COMPASS_CAL_S: f64 = 10.0;

/// The fake vehicle's compasses (S184): whether they are calibrated, and a
/// calibration running, reported as `ArduPilot` reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FakeCompasses {
    pub count: u8,
    /// Calibrated and in use.
    pub calibrated: bool,
    /// Calibrated since it booted: it uses the result once restarted.
    pub restart_needed: bool,
    /// The last compass fails its calibration with this `MAG_CAL_STATUS`,
    /// such as 6 for a bad orientation.
    pub fails_with: Option<u8>,
    /// When the calibration running started, in `telemetry` time.
    running_from_s: Option<f64>,
    /// It finished and reports its result until it restarts.
    reporting: bool,
    reported_at_s: Option<f64>,
}

impl FakeCompasses {
    /// What its pre-arm check says, if it fails.
    fn prearm(&self) -> Option<&'static str> {
        if self.running_from_s.is_some() {
            None
        } else if self.restart_needed {
            Some("Compass calibrated requires reboot")
        } else if !self.calibrated {
            Some("Compass not calibrated")
        } else {
            None
        }
    }

    /// Calibrated and nothing waiting on a restart: it may arm.
    fn in_use(&self) -> bool {
        self.calibrated && !self.restart_needed
    }

    fn restarted(&mut self) {
        if self.restart_needed {
            self.calibrated = true;
            self.restart_needed = false;
        }
        self.running_from_s = None;
        self.reporting = false;
        self.reported_at_s = None;
    }

    /// The offsets a calibration finds for a compass, milligauss.
    fn offsets(index: u8) -> [f32; 3] {
        let i = f32::from(index);
        [42.5 - 20.0 * i, -17.25 + 8.0 * i, 63.0 - 11.5 * i]
    }

    /// Percent done after `elapsed` seconds.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a percentage"
    )]
    fn progress(index: u8, elapsed: f64) -> u8 {
        let takes = COMPASS_CAL_S + 3.0 * f64::from(index);
        (elapsed / takes * 100.0).clamp(0.0, 100.0) as u8
    }

    fn mask(&self) -> u8 {
        u8::MAX >> (8 - self.count.min(8))
    }

    #[allow(clippy::cast_possible_truncation, reason = "small simulated values")]
    fn progress_message(
        &self,
        index: u8,
        elapsed: f64,
    ) -> mavio::dialects::ardupilotmega::messages::MagCalProgress {
        use mavio::dialects::ardupilotmega::enums::MagCalStatus;
        let pct = Self::progress(index, elapsed);
        // The sections fill in a scattered order, as turning it does.
        let seen = usize::from(pct) * 80 / 100;
        let mut completion_mask = [0u8; 10];
        for n in 0..seen {
            let section = (n * 37 + usize::from(index) * 11) % 80;
            completion_mask[section / 8] |= 1 << (section % 8);
        }
        let turn = elapsed * 0.8;
        mavio::dialects::ardupilotmega::messages::MagCalProgress {
            compass_id: index,
            cal_mask: self.mask(),
            cal_status: if pct < 50 {
                MagCalStatus::MagCalRunningStepOne
            } else {
                MagCalStatus::MagCalRunningStepTwo
            },
            attempt: 1,
            completion_pct: pct,
            completion_mask,
            direction_x: turn.cos() as f32,
            direction_y: turn.sin() as f32,
            direction_z: (turn * 0.5).sin() as f32,
        }
    }

    fn report(&self, index: u8) -> mavio::dialects::ardupilotmega::messages::MagCalReport {
        use mavio::dialects::ardupilotmega::enums::MagCalStatus;
        let failed = self
            .fails_with
            .filter(|_| index + 1 == self.count)
            .and_then(|status| MagCalStatus::try_from(status).ok());
        let [ofs_x, ofs_y, ofs_z] = Self::offsets(index);
        mavio::dialects::ardupilotmega::messages::MagCalReport {
            compass_id: index,
            cal_mask: self.mask(),
            cal_status: failed.unwrap_or(MagCalStatus::MagCalSuccess),
            autosaved: u8::from(failed.is_none()),
            fitness: if failed.is_some() {
                31.5
            } else {
                3.5 + 1.25 * f32::from(index)
            },
            ofs_x,
            ofs_y,
            ofs_z,
            diag_x: 1.0,
            diag_y: 1.0,
            diag_z: 1.0,
            scale_factor: 1.0,
            ..Default::default()
        }
    }
}

/// Where the fake vehicle is and how it moves: degrees, metres above home,
/// metres per second, degrees clockwise from north, and its velocity north
/// and east in metres per second.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Flight {
    lat: f64,
    lon: f64,
    height: f64,
    speed: f64,
    heading: f64,
    north: f64,
    east: f64,
}

impl GoTo {
    /// Latitude, longitude, height, speed and heading at `t_s`, and the
    /// velocity north and east.
    fn at(&self, t_s: f64) -> (f64, f64, f64, f64, f64, (f64, f64)) {
        let metres_per_degree = 111_320.0;
        let north = (self.to.0 - self.from.0) * metres_per_degree;
        let east = (self.to.1 - self.from.1) * metres_per_degree * self.from.0.to_radians().cos();
        let distance = north.hypot(east);
        let travelled = GO_TO_MPS * (t_s - self.at_s).max(0.0);
        let fraction = if distance < 0.5 {
            1.0
        } else {
            (travelled / distance).min(1.0)
        };
        let lerp = |a: f64, b: f64| a + (b - a) * fraction;
        let arrived = fraction >= 1.0;
        let speed = if arrived { 0.0 } else { GO_TO_MPS };
        let heading = east.atan2(north).to_degrees().rem_euclid(360.0);
        let velocity = if arrived || distance < 0.5 {
            (0.0, 0.0)
        } else {
            (speed * north / distance, speed * east / distance)
        };
        (
            lerp(self.from.0, self.to.0),
            lerp(self.from.1, self.to.1),
            lerp(self.from.2, self.to.2),
            speed,
            heading,
            velocity,
        )
    }
}

impl FakeVehicle {
    #[must_use]
    pub fn new(system_id: u8, uid: u64) -> Self {
        Self {
            system_id,
            uid,
            answers_version: true,
            flight_sw_version: 0x0405_01ff,
            commit: [0; 8],
            refuses_arm: false,
            refuses_disarm: false,
            ignores_commands: false,
            starting: false,
            disarms_before_take_off: false,
            armed: false,
            signing: None,
            signing_clock: crate::signing::Clock::default(),
            mode: 0,
            parameters: FAKE_PARAMETERS
                .iter()
                .map(|(name, value, kind)| ((*name).to_owned(), *value, *kind))
                .collect(),
            drops_every: None,
            mission: vec![home_item()],
            mission_capacity: 100,
            fence: Vec::new(),
            rally: Vec::new(),
            plan_ids: true,
            plan_id: [1, 0, 0],
            plan_id_counter: 1,
            mission_state: 0,
            upload: None,
            booted_at_s: 0.0,
            last_t_s: 0.0,
            on_ground: false,
            height_m: 0.0,
            target_m: None,
            go_to: None,
            last_position: (HOME.0, HOME.1, 0.0),
            prearm_from_s: None,
            manual: None,
            manual_at_s: None,
            payload: None,
            camera_silent_s: None,
            own_camera: false,
            startup_burst: false,
            prearm_failure: false,
            repeat_warning: false,
            vibration_high: false,
            leak: false,
            fork_messages: false,
            streams_on_request: true,
            requested: std::collections::BTreeSet::new(),
            battery_from_pct: 100.0,
            gps_lost_from_s: None,
            dead_reckon: false,
            fixed_at: (0.0, 0.0),
            traffic: 0,
            traffic_at_s: f64::NEG_INFINITY,
            said_leak_s: None,
            ftp: true,
            terrain: None,
            files: crate::fake_files::FakeFiles::default(),
            modes: Vec::new(),
            compasses: None,
            accel: crate::fake_accel::FakeAccel::default(),
            radio: crate::fake_radio::FakeRadio::default(),
            motors: crate::fake_motors::FakeMotors::default(),
            airspeed: crate::fake_airspeed::FakeAirspeed::default(),
            px4: None,
            esc_replug_at_s: None,
            held_heading: None,
            said_compass_s: None,
            said_burst: false,
            said_prearm_s: None,
            said_repeat_s: None,
            sequence: 0,
            sequences: std::collections::BTreeMap::new(),
            gcs: (crate::GCS_SYSTEM_ID, crate::GCS_COMPONENT_ID),
        }
    }

    /// What it says (`STATUSTEXT`) by now, as its flags ask (S26).
    pub fn status_texts(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        let mut said: Vec<(u8, String, (u16, u8))> = Vec::new();
        if self.startup_burst && !self.said_burst {
            self.said_burst = true;
            for (severity, text) in [
                (6, "ArduCopter V4.5.1 (12345678)"),
                (6, "ChibiOS: 1a2b3c4d"),
                (6, "fmuv3 0039002A 3138510F 37323432"),
                (6, "RCOut: PWM:1-12"),
                (4, "GPS 1: not healthy"),
                (6, "IMU0: fast sampling enabled 8.0kHz/2.0kHz"),
                (6, "Frame: QUAD/X"),
                (4, "Compass not calibrated"),
            ] {
                said.push((severity, text.into(), (0, 0)));
            }
            // A long one, in two parts that come back as one.
            let long =
                "EKF3 IMU0 initialised; waiting for a good GPS position before the origin is set";
            said.push((6, long[..50].into(), (7, 0)));
            said.push((6, long[50..].into(), (7, 1)));
        }
        if self.prearm_failure
            && !self.armed
            && self.said_prearm_s.is_none_or(|at| t_s - at >= 30.0)
        {
            self.said_prearm_s = Some(t_s);
            said.push((3, "PreArm: Throttle below failsafe".into(), (0, 0)));
        }
        if self.repeat_warning && t_s >= 12.0 && self.said_repeat_s.is_none_or(|at| t_s - at >= 1.0)
        {
            self.said_repeat_s = Some(t_s);
            said.push((4, "Vibration high".into(), (0, 0)));
        }
        if self.leak && self.said_leak_s.is_none_or(|at| t_s - at >= 10.0) {
            self.said_leak_s = Some(t_s);
            said.push((2, "Leak Detected!".into(), (0, 0)));
        }
        // Its compasses' pre-arm check, every 30 s while disarmed, as
        // ArduPilot says it; nothing while it calibrates (S184).
        if let Some(reason) = self.compasses.as_ref().and_then(FakeCompasses::prearm)
            && !self.armed
            && self.said_compass_s.is_none_or(|at| t_s - at >= 30.0)
        {
            self.said_compass_s = Some(t_s);
            said.push((3, format!("PreArm: {reason}"), (0, 0)));
        }
        // Its radio's (S187), the same way.
        if self.radio.listed
            && !crate::fake_radio::FakeRadio::calibrated(&self.parameters)
            && !self.armed
            && self.radio.said_prearm_s.is_none_or(|at| t_s - at >= 30.0)
        {
            self.radio.said_prearm_s = Some(t_s);
            said.push((3, "PreArm: RC not calibrated".into(), (0, 0)));
        }
        // PX4's (S191): an accelerometer with no `CAL_ACC0_ID`, as PX4's
        // arming checks say it, while nothing calibrates.
        if self.px4.as_ref().is_some_and(|p| !p.calibrating())
            && self
                .parameters
                .iter()
                .any(|(n, v, _)| n == "CAL_ACC0_ID" && *v == 0.0)
            && !self.armed
            && self.accel.said_prearm_s.is_none_or(|at| t_s - at >= 30.0)
        {
            self.accel.said_prearm_s = Some(t_s);
            said.push((2, "Preflight Fail: Accel 0 uncalibrated".into(), (0, 0)));
        }
        // Its accelerometers' (S186), the same way.
        if let Some(reason) = self.accel.prearm()
            && !self.armed
            && self.accel.said_prearm_s.is_none_or(|at| t_s - at >= 30.0)
        {
            self.accel.said_prearm_s = Some(t_s);
            said.push((3, format!("PreArm: {reason}"), (0, 0)));
        }
        said.into_iter()
            .map(|(severity, text, part)| {
                self.sequence = self.sequence.wrapping_add(1);
                status_text_frame(self.system_id, self.sequence, severity, &text, part)
            })
            .collect()
    }

    /// Restarts: `time_boot_ms` starts again from zero. Parameters and the
    /// mission survive, as they do in an autopilot's storage.
    pub fn reboot(&mut self) {
        self.booted_at_s = self.last_t_s;
        self.armed = false;
        self.requested.clear();
        if let Some(compasses) = &mut self.compasses {
            compasses.restarted();
        }
        self.accel.restarted();
        self.airspeed.restarted();
        if let Some(px4) = &mut self.px4 {
            px4.restarted();
        }
        self.said_compass_s = None;
    }

    /// Makes it PX4 1.17 (S191): a quad X, or with `plane` a plane with an
    /// airspeed sensor, with PX4's parameters (its control allocation's
    /// rotors, its compass and accelerometer, its radio at PX4's defaults,
    /// `COM_MOT_TEST_EN` on), sent as PX4 sends them (an integer's bits).
    /// Its accelerometer is uncalibrated (`CAL_ACC0_ID` 0) unless
    /// `accel_calibrated`.
    pub fn make_px4(&mut self, plane: bool, accel_calibrated: bool) {
        let mut parameters: Vec<(String, f32, u8)> = vec![
            (
                "SYS_AUTOSTART".into(),
                if plane { 10041.0 } else { 10040.0 },
                INT32,
            ),
            ("CAL_MAG0_ID".into(), 197_388.0, INT32),
            ("CAL_MAG0_PRIO".into(), 50.0, INT32),
            ("CAL_MAG0_ROT".into(), -1.0, INT32),
            ("CAL_MAG0_XOFF".into(), 0.0, REAL32),
            ("CAL_MAG0_YOFF".into(), 0.0, REAL32),
            ("CAL_MAG0_ZOFF".into(), 0.0, REAL32),
            ("CAL_MAG_SIDES".into(), 63.0, INT32),
            (
                "CAL_ACC0_ID".into(),
                if accel_calibrated {
                    crate::fake_px4::ACCEL_ID
                } else {
                    0.0
                },
                INT32,
            ),
            ("CAL_ACC0_XOFF".into(), 0.0, REAL32),
            ("SENS_BOARD_X_OFF".into(), 0.0, REAL32),
            ("COM_MOT_TEST_EN".into(), 1.0, INT32),
            ("RC_MAP_ROLL".into(), 0.0, INT32),
            ("RC_MAP_PITCH".into(), 0.0, INT32),
            ("RC_MAP_THROTTLE".into(), 0.0, INT32),
            ("RC_MAP_YAW".into(), 0.0, INT32),
            ("RC_FAILS_THR".into(), 0.0, INT32),
        ];
        for n in 1..=8 {
            parameters.push((format!("RC{n}_MIN"), 1000.0, REAL32));
            parameters.push((format!("RC{n}_MAX"), 2000.0, REAL32));
            parameters.push((format!("RC{n}_TRIM"), 1500.0, REAL32));
            parameters.push((format!("RC{n}_REV"), 1.0, REAL32));
        }
        if plane {
            parameters.extend([
                ("CA_AIRFRAME".into(), 1.0, INT32),
                ("CA_ROTOR_COUNT".into(), 1.0, INT32),
                ("CA_ROTOR0_PX".into(), 0.3, REAL32),
                ("CA_ROTOR0_PY".into(), 0.0, REAL32),
                ("CA_ROTOR0_KM".into(), 0.05, REAL32),
                ("SYS_HAS_NUM_ASPD".into(), 1.0, INT32),
                ("ASPD_PRIMARY".into(), 1.0, INT32),
                ("SENS_DPRES_OFF".into(), 0.001, REAL32),
            ]);
        } else {
            parameters.extend([
                ("CA_AIRFRAME".into(), 0.0, INT32),
                ("CA_ROTOR_COUNT".into(), 4.0, INT32),
            ]);
            // PX4's quad X: 1 front right and 2 back left counter-clockwise,
            // 3 front left and 4 back right clockwise.
            for (i, (px, py, km)) in [
                (1.0, 1.0, 0.05),
                (-1.0, -1.0, 0.05),
                (1.0, -1.0, -0.05),
                (-1.0, 1.0, -0.05),
            ]
            .into_iter()
            .enumerate()
            {
                parameters.push((format!("CA_ROTOR{i}_PX"), px, REAL32));
                parameters.push((format!("CA_ROTOR{i}_PY"), py, REAL32));
                parameters.push((format!("CA_ROTOR{i}_KM"), km, REAL32));
            }
            parameters.push(("SYS_HAS_NUM_ASPD".into(), 0.0, INT32));
        }
        self.parameters = parameters;
        let mut px4 = crate::fake_px4::FakePx4::default();
        px4.plane = plane;
        self.px4 = Some(px4);
        // 1.17.0, official.
        self.flight_sw_version = 0x0111_00ff;
        // AUTO.LOITER, as PX4 holds on the ground.
        self.mode = 0x0304_0000;
        self.ftp = false;
        self.on_ground = true;
    }

    /// PX4's answers to its calibrations and actuator test (S191).
    fn answer_px4(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        use crate::fake_px4::FakePx4;
        let Some(Decoded::CommandLong {
            command,
            param1,
            param2,
            param3,
            param4,
            param5,
            param6,
            param7,
            ..
        }) = decode(frame).map(|d| d.message)
        else {
            return Vec::new();
        };
        let armed = self.armed;
        let enabled = self
            .parameters
            .iter()
            .any(|(n, v, _)| n == "COM_MOT_TEST_EN" && *v != 0.0);
        let t_s = self.last_t_s;
        let Some(px4) = self.px4.as_mut() else {
            return Vec::new();
        };
        let (result, out) = match command {
            241 => px4.calibrate(
                t_s,
                armed,
                [param1, param2, param3, param4, param5, param6, param7],
            ),
            42006 => FakePx4::quick_mag(armed, param1),
            310 => (
                px4.actuator_test(t_s, armed, enabled, (param1, param2, param5)),
                Vec::new(),
            ),
            _ => return Vec::new(),
        };
        let sequence = self.next();
        let mut replies = vec![command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            command,
            result,
        )];
        replies.extend(self.px4_out(out));
        replies
    }

    /// What PX4's calibrations said and set, as frames.
    fn px4_out(&mut self, out: Vec<crate::fake_px4::Out>) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for one in out {
            match one {
                crate::fake_px4::Out::Say(severity, text) => {
                    let sequence = self.next();
                    frames.push(status_text_frame(
                        self.system_id,
                        sequence,
                        severity,
                        &text,
                        (0, 0),
                    ));
                }
                crate::fake_px4::Out::Set(name, value) => self.set_parameter(name, value),
            }
        }
        frames
    }

    /// Lists its accelerometers' offsets and its level trim in its
    /// parameters (S186): calibrated, or with zero offsets and its pre-arm
    /// checks failing with "3D Accel calibration needed" until they are.
    pub fn add_accel(&mut self, calibrated: bool) {
        let offsets = if calibrated {
            crate::fake_accel::OFFSETS
        } else {
            [0.0; 3]
        };
        for (axis, value) in ["X", "Y", "Z"].iter().zip(offsets) {
            self.parameters
                .push((format!("INS_ACCOFFS_{axis}"), value, REAL32));
        }
        for axis in ["X", "Y"] {
            self.parameters
                .push((format!("AHRS_TRIM_{axis}"), 0.0, REAL32));
        }
        self.accel.listed = true;
        self.accel.calibrated = calibrated;
    }

    /// Lists its radio's parameters at `ArduPilot`'s defaults, with the
    /// throttle failsafe's value (S187): its pre-arm checks fail with "RC
    /// not calibrated" until channels 1 to 4 have their own ranges, and it
    /// gives its channels when asked.
    pub fn add_radio(&mut self, roll_reversed: bool) {
        use crate::fake_radio::{DEFAULT_MAX, DEFAULT_MIN, DEFAULT_TRIM, FAILSAFE_US};
        for n in 1..=crate::fake_radio::CHANNELS {
            for (name, value) in [
                ("MIN", DEFAULT_MIN),
                ("MAX", DEFAULT_MAX),
                ("TRIM", DEFAULT_TRIM),
            ] {
                self.parameters
                    .push((format!("RC{n}_{name}"), value, INT16));
            }
            self.parameters.push((format!("RC{n}_REVERSED"), 0.0, INT8));
        }
        for (name, channel) in [
            ("RCMAP_ROLL", 1.0),
            ("RCMAP_PITCH", 2.0),
            ("RCMAP_THROTTLE", 3.0),
            ("RCMAP_YAW", 4.0),
        ] {
            self.parameters.push((name.to_owned(), channel, INT8));
        }
        self.parameters
            .push(("FS_THR_VALUE".to_owned(), FAILSAFE_US, INT16));
        self.radio.listed = true;
        self.radio.roll_reversed = roll_reversed;
    }

    /// Lists a quad X's `FRAME_CLASS` and `FRAME_TYPE` (S188), so its
    /// motors can be drawn for the motor test.
    /// Lists a copter's ESC parameters (S216): `MOT_PWM_TYPE` as given (0
    /// plain PWM, 6 `DShot600`) and `ESC_CALIBRATION` 0. Set to 3, it
    /// "is replugged" eight seconds later: it restarts with 0. Later than a
    /// person would, so it has been up long enough for the restart to be
    /// told from a pause.
    pub fn add_escs(&mut self, pwm_type: u8) {
        self.parameters
            .push(("MOT_PWM_TYPE".to_owned(), f32::from(pwm_type), INT8));
        self.parameters
            .push(("ESC_CALIBRATION".to_owned(), 0.0, INT8));
    }

    /// The battery replugged for an ESC calibration (S216): a restart, and
    /// `ESC_CALIBRATION` back to 0.
    fn esc_replug(&mut self, t_s: f64) {
        if self.esc_replug_at_s.is_some_and(|at| t_s >= at) {
            self.esc_replug_at_s = None;
            self.reboot();
            self.set_parameter("ESC_CALIBRATION", 0.0);
        }
    }

    /// Lists `SCR_ENABLE` (0 off, 1 Lua) and puts a `hello.lua` in
    /// `/APM/scripts` (S259). `MAV_CMD_SCRIPTING`'s restart is answered,
    /// with "Scripting: restarted", while scripting is on.
    pub fn add_scripting(&mut self, enabled: u8) {
        self.parameters
            .push(("SCR_ENABLE".to_owned(), f32::from(enabled), INT8));
        self.files.files.insert(
            "/APM/scripts/hello.lua".into(),
            HELLO_LUA.as_bytes().to_vec(),
        );
    }

    /// Restarts its scripts (S259): accepted while scripting is on, as
    /// ArduPilot does, and said.
    fn restart_scripts(&mut self) -> Vec<Vec<u8>> {
        let on = self
            .parameters
            .iter()
            .any(|p| p.0 == "SCR_ENABLE" && (p.1 - 1.0).abs() < 0.5);
        let sequence = self.next();
        let mut replies = vec![command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            42701,
            if on { 0 } else { 4 },
        )];
        if on {
            let sequence = self.next();
            replies.push(status_text_frame(
                self.system_id,
                sequence,
                6,
                "Scripting: restarted",
                (0, 0),
            ));
        }
        replies
    }

    pub fn add_motors(&mut self) {
        self.parameters.push(("FRAME_CLASS".to_owned(), 1.0, INT8));
        self.parameters.push(("FRAME_TYPE".to_owned(), 1.0, INT8));
        self.motors.listed = true;
    }

    /// Makes it a plane with an airspeed sensor (S190): `ARSPD_*` listed,
    /// with a ratio the automatic calibration corrects, zeroed or reading
    /// 4 m/s at rest until it is, and SITL's `SIM_ARSPD_*` to blow into
    /// its pitot (`SIM_ARSPD_OFS` + 60) or block it (`SIM_ARSPD_FAIL`). It
    /// sits on the ground while disarmed, and circles once armed.
    pub fn add_airspeed(&mut self, zeroed: bool) {
        use crate::fake_airspeed::{LISTED_RATIO, SIM_OFFSET_PA, TRUE_RATIO, UNZEROED_PA};
        for (name, value, kind) in [
            ("ARSPD_TYPE", 1.0, INT8),
            ("ARSPD_USE", 1.0, INT8),
            (
                "ARSPD_OFFSET",
                if zeroed { SIM_OFFSET_PA } else { UNZEROED_PA },
                REAL32,
            ),
            ("ARSPD_RATIO", LISTED_RATIO, REAL32),
            ("ARSPD_AUTOCAL", 0.0, INT8),
            ("SIM_ARSPD_OFS", SIM_OFFSET_PA, REAL32),
            ("SIM_ARSPD_RATIO", TRUE_RATIO, REAL32),
            ("SIM_ARSPD_FAIL", 0.0, REAL32),
        ] {
            self.parameters.push((name.to_owned(), value, kind));
        }
        self.airspeed.listed = true;
    }

    /// Its answer to `MAV_CMD_PREFLIGHT_CALIBRATION` for its airspeed
    /// sensor (S190), and what it says first; nothing for any other frame.
    fn answer_airspeed(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let Some(Decoded::CommandLong {
            command: 241,
            param3,
            param6,
            ..
        }) = decode(frame).map(|d| d.message)
        else {
            return Vec::new();
        };
        let Some((result, said)) = self
            .airspeed
            .zero(self.last_t_s, self.armed, (param3, param6))
        else {
            return Vec::new();
        };
        let mut replies = Vec::new();
        for text in said {
            let sequence = self.next();
            replies.push(status_text_frame(
                self.system_id,
                sequence,
                6,
                &text,
                (0, 0),
            ));
        }
        let sequence = self.next();
        replies.push(command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            241,
            result,
        ));
        replies
    }

    /// What its airspeed sensor reads at a true airspeed (S190); without
    /// one, the true airspeed.
    #[allow(clippy::cast_possible_truncation, reason = "VFR_HUD carries an f32")]
    fn airspeed_reading(&self, true_mps: f64) -> f32 {
        if self.airspeed.listed {
            crate::fake_airspeed::FakeAirspeed::reading(&self.parameters, true_mps) as f32
        } else {
            true_mps as f32
        }
    }

    /// Its airspeed sensor as it goes (S190): a zero finishing, and the
    /// automatic calibration while it flies.
    fn airspeed_sensor(&mut self, t_s: f64, true_mps: f64) -> Vec<Vec<u8>> {
        use crate::fake_airspeed::Out;
        if !self.airspeed.listed {
            return Vec::new();
        }
        let flying = self.armed;
        let outs = self
            .airspeed
            .tick(t_s, &mut self.parameters, flying, true_mps);
        let mut frames = Vec::new();
        for out in outs {
            match out {
                Out::Say(severity, text) => {
                    let sequence = self.next();
                    frames.push(status_text_frame(
                        self.system_id,
                        sequence,
                        severity,
                        &text,
                        (0, 0),
                    ));
                }
                Out::Ack(result) => {
                    let sequence = self.next();
                    frames.push(command_ack_frame(
                        self.system_id,
                        1,
                        self.gcs,
                        sequence,
                        241,
                        result,
                    ));
                }
                Out::Changed(name) => {
                    if let Some(index) = self.parameters.iter().position(|p| p.0 == name) {
                        frames.extend(self.param_frame(index));
                    }
                }
                // Sent whatever the streams, as ArduPlane does.
                Out::Autocal(ratio) => {
                    let message = mavio::dialects::ardupilotmega::messages::AirspeedAutocal {
                        ratio,
                        ..Default::default()
                    };
                    let sequence = self.next();
                    frames.push(frame(self.system_id, 1, sequence, &message));
                }
            }
        }
        frames
    }

    /// Its answer to `MAV_CMD_DO_MOTOR_TEST` (S188), and what it says.
    fn answer_motors(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let Some(Decoded::CommandLong {
            command: 209,
            param1,
            param2,
            param3,
            param4,
            ..
        }) = decode(frame).map(|d| d.message)
        else {
            return Vec::new();
        };
        let answer = self
            .motors
            .test(self.last_t_s, self.armed, (param1, param2, param3, param4));
        let mut replies = Vec::new();
        for (severity, text) in answer.said {
            let sequence = self.next();
            replies.push(status_text_frame(
                self.system_id,
                sequence,
                severity,
                &text,
                (0, 0),
            ));
        }
        let sequence = self.next();
        replies.push(command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            209,
            answer.result,
        ));
        replies
    }

    /// Its motor test running out of time (S188).
    fn motor_test(&mut self, t_s: f64) -> Option<Vec<u8>> {
        let text = self.motors.tick(t_s)?;
        let sequence = self.next();
        Some(status_text_frame(
            self.system_id,
            sequence,
            6,
            &text,
            (0, 0),
        ))
    }

    /// Its radio's channels (S187), when asked for.
    fn radio_channels(&mut self, t_s: f64) -> Option<Vec<u8>> {
        if !self.radio.listed {
            return self.stream(
                1,
                &RcChannels {
                    rssi: u8::MAX,
                    ..Default::default()
                },
            );
        }
        let c = self.radio.channels(t_s);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "milliseconds since it booted"
        )]
        let time_boot_ms = ((t_s - self.booted_at_s).max(0.0) * 1000.0) as u32;
        let message = RcChannels {
            time_boot_ms,
            chancount: 8,
            chan1_raw: c[0],
            chan2_raw: c[1],
            chan3_raw: c[2],
            chan4_raw: c[3],
            chan5_raw: c[4],
            chan6_raw: c[5],
            chan7_raw: c[6],
            chan8_raw: c[7],
            chan9_raw: u16::MAX,
            chan10_raw: u16::MAX,
            chan11_raw: u16::MAX,
            chan12_raw: u16::MAX,
            chan13_raw: u16::MAX,
            chan14_raw: u16::MAX,
            chan15_raw: u16::MAX,
            chan16_raw: u16::MAX,
            chan17_raw: u16::MAX,
            chan18_raw: u16::MAX,
            rssi: 200,
        };
        self.stream(1, &message)
    }

    /// Its answer to a request for its radio's channels at a rate (S187),
    /// which starts its sticks moving; `obey` keeps the request.
    fn answer_radio(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let Some(Decoded::CommandLong {
            command: 511,
            param1,
            param2,
            ..
        }) = decode(frame).map(|d| d.message)
        else {
            return Vec::new();
        };
        if !self.radio.listed || (param1 - 65.0).abs() > 0.5 {
            return Vec::new();
        }
        if param2 > 0.0 && param2 <= 100_000.0 {
            self.radio.asked(self.last_t_s);
        }
        let sequence = self.next();
        vec![command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            511,
            0,
        )]
    }

    /// Keeps a parameter's new value, if it lists it.
    fn set_parameter(&mut self, name: &str, value: f32) {
        if let Some(kept) = self.parameters.iter_mut().find(|p| p.0 == name) {
            kept.1 = value;
        }
    }

    /// Its accelerometer calibration as it goes (S186): its requests for a
    /// position and its result, addressed to no one in particular as
    /// `ArduPilot`'s are, and what it says.
    fn accel_calibration(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        use crate::fake_accel::Out;
        let mut frames = Vec::new();
        for out in self.accel.tick(t_s) {
            match out {
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "a position number, exact in a float up to 2^24"
                )]
                Out::Ask(position) => {
                    // To no one in particular, as ArduPilot sends it.
                    let ask = CommandLong {
                        target_system: 0,
                        target_component: 0,
                        command: MavCmd::AccelcalVehiclePos,
                        param1: position as f32,
                        ..CommandLong::default()
                    };
                    let sequence = self.next();
                    frames.push(frame(self.system_id, 1, sequence, &ask));
                }
                Out::Say(severity, text) => {
                    let sequence = self.next();
                    frames.push(status_text_frame(
                        self.system_id,
                        sequence,
                        severity,
                        &text,
                        (0, 0),
                    ));
                }
                Out::Saved => {
                    for (axis, value) in ["X", "Y", "Z"].iter().zip(crate::fake_accel::OFFSETS) {
                        self.set_parameter(&format!("INS_ACCOFFS_{axis}"), value);
                    }
                }
            }
        }
        frames
    }

    /// Its answer to `MAV_CMD_PREFLIGHT_CALIBRATION` for its
    /// accelerometers, or to a position confirmed, in `frame` (S186), and
    /// what it says; nothing for any other frame.
    fn answer_accel(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let (command, result, said) = match decode(frame).map(|d| d.message) {
            Some(Decoded::CommandLong {
                command: 241,
                param5,
                ..
            }) => {
                let Some((result, said)) = self.accel.calibrate(param5, self.armed) else {
                    return Vec::new();
                };
                if result == 0 && said.is_some() {
                    let (roll, pitch) = crate::fake_accel::LEVEL_TRIM;
                    self.set_parameter("AHRS_TRIM_X", roll);
                    self.set_parameter("AHRS_TRIM_Y", pitch);
                }
                (241, result, said)
            }
            Some(Decoded::CommandLong {
                command: 42429,
                param1,
                ..
            }) => (42429, self.accel.placed(param1, self.last_t_s), None),
            _ => return Vec::new(),
        };
        // ArduPilot says how level went before it answers.
        let mut replies = Vec::new();
        if let Some(text) = said {
            let sequence = self.next();
            replies.push(status_text_frame(
                self.system_id,
                sequence,
                6,
                &text,
                (0, 0),
            ));
        }
        let sequence = self.next();
        replies.push(command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            command,
            result,
        ));
        replies
    }

    /// Lists `count` compasses in its parameters (S184), the first external
    /// as in a GPS module and the others inside the flight controller, all
    /// used; calibrated, or with zero offsets and its pre-arm checks failing
    /// with "Compass not calibrated" until they are.
    pub fn add_compasses(&mut self, count: u8, calibrated: bool) {
        let count = count.clamp(1, 3);
        for index in 0..count {
            let n = if index == 0 {
                String::new()
            } else {
                (index + 1).to_string()
            };
            let external = if index == 0 {
                "COMPASS_EXTERNAL".to_owned()
            } else {
                format!("COMPASS_EXTERN{n}")
            };
            let offsets = FakeCompasses::offsets(index);
            for (name, value, kind) in [
                (
                    format!("COMPASS_DEV_ID{n}"),
                    FAKE_COMPASS_IDS[usize::from(index)],
                    INT32,
                ),
                (format!("COMPASS_USE{n}"), 1.0, INT8),
                (external, if index == 0 { 1.0 } else { 0.0 }, INT8),
            ] {
                self.parameters.push((name, value, kind));
            }
            for (axis, value) in ["X", "Y", "Z"].iter().zip(offsets) {
                let value = if calibrated { value } else { 0.0 };
                self.parameters
                    .push((format!("COMPASS_OFS{n}_{axis}"), value, REAL32));
            }
        }
        self.compasses = Some(FakeCompasses {
            count,
            calibrated,
            ..FakeCompasses::default()
        });
    }

    /// Its compass calibration (S184): `MAG_CAL_PROGRESS` for each compass
    /// while it runs, then `MAG_CAL_REPORT` for each once a second until it
    /// restarts, as `ArduPilot` does; both only when asked for. A success
    /// saves the offsets in its parameters.
    fn compass_calibration(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        let Some(compasses) = self.compasses.clone() else {
            return Vec::new();
        };
        let mut frames = Vec::new();
        if let Some(from) = compasses.running_from_s {
            let elapsed = (t_s - from).max(0.0);
            for index in 0..compasses.count {
                frames.extend(self.stream(1, &compasses.progress_message(index, elapsed)));
            }
            if (0..compasses.count).all(|index| FakeCompasses::progress(index, elapsed) >= 100) {
                let succeeded = compasses.fails_with.is_none();
                if succeeded {
                    self.save_compass_offsets(compasses.count);
                }
                if let Some(kept) = &mut self.compasses {
                    kept.running_from_s = None;
                    kept.reporting = true;
                    kept.restart_needed = succeeded;
                }
            }
        }
        let reporting = self.compasses.as_ref().is_some_and(|c| c.reporting);
        let due = self
            .compasses
            .as_ref()
            .is_some_and(|c| c.reported_at_s.is_none_or(|at| t_s - at >= 1.0));
        if reporting && due {
            let count = compasses.count;
            for index in 0..count {
                // A failure newer than the dialect's enum goes as bytes.
                if let Some(status) = compasses
                    .fails_with
                    .filter(|status| *status > 7 && index + 1 == count)
                {
                    if !self.streams_on_request || self.requested.contains(&192) {
                        let sequence = self.next();
                        frames.push(mag_cal_report_frame(
                            self.system_id,
                            1,
                            sequence,
                            index,
                            compasses.mask(),
                            status,
                            31.5,
                            FakeCompasses::offsets(index),
                        ));
                    }
                    continue;
                }
                let report = compasses.report(index);
                frames.extend(self.stream(1, &report));
            }
            if let Some(kept) = &mut self.compasses {
                kept.reported_at_s = Some(t_s);
            }
        }
        frames
    }

    /// Keeps the offsets a calibration found for its first `count`
    /// compasses in its parameters.
    fn save_compass_offsets(&mut self, count: u8) {
        for index in 0..count {
            let n = if index == 0 {
                String::new()
            } else {
                (index + 1).to_string()
            };
            let offsets = FakeCompasses::offsets(index);
            for (axis, value) in ["X", "Y", "Z"].iter().zip(offsets) {
                let name = format!("COMPASS_OFS{n}_{axis}");
                if let Some(kept) = self.parameters.iter_mut().find(|p| p.0 == name) {
                    kept.1 = value;
                }
            }
        }
    }

    /// `MAV_CMD_FIXED_MAG_CAL_YAW` (S185), as `ArduPilot` answers it: with
    /// a latitude and longitude of 0 it needs a 3D fix of its own, and
    /// says "Mag: no position available" after refusing without one;
    /// otherwise every compass is calibrated and in use at once, with no
    /// restart. Its result, and what it says after.
    fn fixed_yaw(&mut self, yaw_deg: f32, lat: f32, lon: f32) -> (u8, Option<&'static str>) {
        let fix = self.gps_lost_from_s.is_none_or(|from| self.last_t_s < from);
        let Some(count) = self.compasses.as_ref().map(|c| c.count) else {
            return (3, None);
        };
        if self.armed {
            return (4, None);
        }
        if lat == 0.0 && lon == 0.0 && !fix {
            return (4, Some("Mag: no position available"));
        }
        self.save_compass_offsets(count);
        if let Some(compasses) = &mut self.compasses {
            compasses.calibrated = true;
            compasses.restart_needed = false;
        }
        self.held_heading = Some(f64::from(yaw_deg).rem_euclid(360.0));
        (0, None)
    }

    /// Its answer to a `FIXED_MAG_CAL_YAW` in `frame`, and what it says
    /// after a refusal; nothing for any other frame.
    fn answer_fixed_yaw(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let Some(Decoded::CommandLong {
            command: 42006,
            param1,
            param3,
            param4,
            ..
        }) = decode(frame).map(|d| d.message)
        else {
            return Vec::new();
        };
        let (result, said) = self.fixed_yaw(param1, param3, param4);
        let sequence = self.next();
        let mut replies = vec![command_ack_frame(
            self.system_id,
            1,
            self.gcs,
            sequence,
            42006,
            result,
        )];
        if let Some(text) = said {
            let sequence = self.next();
            replies.push(status_text_frame(self.system_id, sequence, 3, text, (0, 0)));
        }
        replies
    }

    /// Its next frame of `message` from `component`, if it streams it.
    /// What its ADS-B receiver hears, once a second (S168).
    fn traffic_frames(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        if self.traffic == 0 || t_s - self.traffic_at_s < 1.0 {
            return Vec::new();
        }
        self.traffic_at_s = t_s;
        (0..self.traffic)
            .map(|i| {
                let seq = self.next();
                frame(self.system_id, 1, seq, &traffic_aircraft(i, t_s))
            })
            .collect()
    }

    /// A status frame as the fork sends it with `fork_messages` (S252),
    /// followed by its `ACME_STATUS`.
    fn as_forked(&mut self, status: Option<Vec<u8>>, t_s: f64) -> Vec<Vec<u8>> {
        if !self.fork_messages {
            return status.into_iter().collect();
        }
        let mut frames: Vec<Vec<u8>> = status.iter().map(|f| forked_status(f)).collect();
        let seq = self.next();
        frames.push(acme_status(self.system_id, seq, t_s));
        frames
    }

    fn stream(&mut self, component: u8, message: &dyn Message) -> Option<Vec<u8>> {
        if self.streams_on_request && !self.requested.contains(&message.id()) {
            return None;
        }
        let seq = self.next_of(component);
        Some(frame(self.system_id, component, seq, message))
    }

    fn to_gcs(&self) -> Route {
        Route::to_gcs(self.system_id, 1, self.gcs)
    }

    fn param_frame(&mut self, index: usize) -> Option<Vec<u8>> {
        let (name, value, kind) = self.parameters.get(index)?.clone();
        // PX4 sends an integer's bits (S191).
        let value = if self.px4.is_some() {
            crate::transfers::to_bytewise(value, kind)
        } else {
            value
        };
        let count = u16::try_from(self.parameters.len()).unwrap_or(u16::MAX);
        let sequence = self.next();
        Some(param_value_frame(
            self.system_id,
            1,
            sequence,
            &name,
            value,
            kind,
            count,
            u16::try_from(index).unwrap_or(u16::MAX),
        ))
    }

    /// Answers the parameter and mission protocols as `ArduCopter` does.
    /// Its parameters with their defaults: the values it started with.
    #[cfg(test)]
    pub(crate) fn param_pck(&self) -> Vec<u8> {
        param_pck_of(&self.parameters)
    }

    /// Answers a MAVLink FTP request as ArduPilot does (S121): its
    /// storage, and its parameters as `@PARAM/param.pck` both ways.
    fn ftp_answer(&mut self, request: &crate::transfers::ftp::Answer) -> Vec<Vec<u8>> {
        if !self.ftp {
            return Vec::new();
        }
        let parameters = &self.parameters;
        let answered = self.files.answer(request, || param_pck_of(parameters));
        if let Some(file) = answered.params_written
            && let Ok(params) = crate::transfers::parse_param_pck(&file)
        {
            // Names it does not have are skipped, as ArduPilot does.
            for (param, _) in params {
                if param.name == "FORMAT_VERSION" {
                    continue;
                }
                if let Some(held) = self
                    .parameters
                    .iter_mut()
                    .find(|(n, _, _)| *n == param.name)
                {
                    held.1 = param.value;
                }
            }
        }
        answered
            .payloads
            .into_iter()
            .map(|payload| {
                let sequence = self.next();
                ftp_frame((self.system_id, 1), self.gcs, sequence, payload)
            })
            .collect()
    }

    fn rc_input(&mut self, target: u8, channels: [u16; 18]) {
        if target != self.system_id {
            return;
        }
        if channels[..4].iter().all(|value| *value == 0) {
            return;
        }
        let bipolar = |pwm: u16| i16::try_from(i32::from(pwm) * 2 - 3000).unwrap_or(0);
        self.manual = Some([
            -bipolar(channels[1]),
            bipolar(channels[0]),
            i16::try_from(channels[2]).unwrap_or(1500) - 1000,
            bipolar(channels[3]),
        ]);
        self.manual_at_s = Some(self.last_t_s);
    }

    #[allow(clippy::too_many_lines, reason = "one arm per message")]
    fn converse(&mut self, message: Decoded) -> Vec<Vec<u8>> {
        let mut replies = Vec::new();
        match message {
            // As ArduPilot's handle_setup_signing: refused while armed, kept
            // otherwise, all zeros stopping it.
            Decoded::SetupSigning {
                target_system,
                secret_key,
            } if target_system == 0 || target_system == self.system_id => {
                if self.armed {
                    let sequence = self.next();
                    replies.push(status_text_frame(
                        self.system_id,
                        sequence,
                        4,
                        "ERROR: Won't setup signing when armed",
                        (0, 0),
                    ));
                } else {
                    self.signing = (secret_key != [0; 32]).then_some(secret_key);
                }
            }
            // As ArduPilot answers: its clock since boot in nanoseconds, the
            // asker's `ts1` echoed, addressed to the asker.
            Decoded::Timesync {
                tc1: 0,
                ts1,
                target_system,
                ..
            } if target_system == 0 || target_system == self.system_id => {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "nanoseconds since boot fit in an i64 for centuries"
                )]
                let tc1 = ((self.last_t_s - self.booted_at_s).max(0.0) * 1e9) as i64 + 1;
                let sequence = self.next();
                replies.push(timesync_frame(
                    (self.system_id, 1, sequence),
                    (tc1, ts1),
                    self.gcs,
                ));
            }
            Decoded::Ftp {
                target_system,
                payload,
                ..
            } if target_system == self.system_id => {
                let request = crate::transfers::ftp::read(&payload);
                replies.extend(self.ftp_answer(&request));
            }
            Decoded::TerrainCheck { lat, lon } => {
                replies.extend(self.terrain_check_report(lat, lon));
            }
            // ArduPilot lists no logs while armed.
            Decoded::LogRequestList if !self.armed => {
                let logs = self.files.logs();
                let last = u16::try_from(logs.len()).unwrap_or(u16::MAX);
                if logs.is_empty() {
                    let seq = self.next();
                    replies.push(crate::sim::log_entry_frame(
                        (self.system_id, 1),
                        seq,
                        (0, 0),
                        0,
                        0,
                    ));
                }
                for (id, (time_utc, size)) in (1..=last).zip(logs) {
                    let seq = self.next();
                    replies.push(crate::sim::log_entry_frame(
                        (self.system_id, 1),
                        seq,
                        (id, last),
                        time_utc,
                        size,
                    ));
                }
            }
            Decoded::TerrainData {
                lat,
                lon,
                grid_spacing,
                gridbit,
                data,
            } => {
                if let Some(terrain) = &mut self.terrain {
                    let block = crate::terrain::Block {
                        lat,
                        lon,
                        spacing: grid_spacing,
                    };
                    terrain.keep(block, gridbit, data);
                }
            }
            Decoded::ParamRequestList => {
                for index in 0..self.parameters.len() {
                    if self
                        .drops_every
                        .is_some_and(|n| n > 0 && index % n == n - 1)
                    {
                        continue;
                    }
                    replies.extend(self.param_frame(index));
                }
            }
            Decoded::ParamRequestRead { name, index } => {
                let found = if name.is_empty() {
                    usize::try_from(index).ok()
                } else {
                    self.parameters.iter().position(|(n, _, _)| *n == name)
                };
                if let Some(index) = found {
                    replies.extend(self.param_frame(index));
                }
            }
            Decoded::ParamSet {
                name,
                value,
                param_type,
                ..
            } => {
                if let Some(index) = self.parameters.iter().position(|(n, _, _)| *n == name) {
                    // PX4 takes an integer's bits (S191).
                    let value = if self.px4.is_some() {
                        crate::transfers::from_bytewise(value, self.parameters[index].2)
                    } else {
                        value
                    };
                    // FORMAT_VERSION is read-only: the old value comes back.
                    if name != "FORMAT_VERSION" {
                        self.parameters[index].1 = value;
                    }
                    // A person replugs the battery a few seconds after
                    // asking for an ESC calibration (S216).
                    if name == "ESC_CALIBRATION" && (value - 3.0).abs() < f32::EPSILON {
                        self.esc_replug_at_s = Some(self.last_t_s + 8.0);
                    }
                    replies.extend(self.param_frame(index));
                } else if self.on_ground {
                    // The simulation start's SIM_SPEEDUP and TKOFF_ALT,
                    // which the short table leaves out.
                    self.parameters.push((name, value, param_type));
                    replies.extend(self.param_frame(self.parameters.len() - 1));
                }
            }
            Decoded::MissionRequestList { mission_type } => {
                let sequence = self.next();
                let count = u16::try_from(self.stored(mission_type).len()).unwrap_or(u16::MAX);
                replies.push(mission_count_frame(
                    self.to_gcs(),
                    sequence,
                    count,
                    mission_type,
                ));
            }
            Decoded::RcChannelsOverride { target, channels } => self.rc_input(target, channels),
            Decoded::ManualControl { sticks, .. } => {
                self.manual = Some(sticks);
                self.manual_at_s = Some(self.last_t_s);
            }
            // During an upload, requests are ours to make.
            Decoded::MissionRequest { seq, mission_type } if self.upload.is_none() => {
                if let Some(mut item) = self.stored(mission_type).get(usize::from(seq)).cloned() {
                    item.mission_type = mission_type;
                    let sequence = self.next();
                    replies.push(mission_item_frame(self.to_gcs(), sequence, &item));
                }
            }
            Decoded::MissionCount {
                count,
                mission_type,
            } => {
                let sequence = self.next();
                if count > self.mission_capacity {
                    replies.push(mission_ack_frame(self.to_gcs(), sequence, 4, mission_type));
                } else if count == 0 {
                    self.store(mission_type, Vec::new());
                    replies.push(mission_ack_frame(self.to_gcs(), sequence, 0, mission_type));
                } else {
                    self.upload = Some((mission_type, count, Vec::new()));
                    replies.push(mission_request_frame(
                        self.to_gcs(),
                        sequence,
                        0,
                        mission_type,
                    ));
                }
            }
            Decoded::MissionItem(item) => {
                let Some((kind, count, mut received)) = self.upload.take() else {
                    return replies;
                };
                let sequence = self.next();
                let expected = u16::try_from(received.len()).unwrap_or(u16::MAX);
                if item.seq != expected || item.mission_type != kind {
                    // Out of order: ask again for the one it needs.
                    replies.push(mission_request_frame(
                        self.to_gcs(),
                        sequence,
                        expected,
                        kind,
                    ));
                    self.upload = Some((kind, count, received));
                    return replies;
                }
                received.push(item);
                if received.len() == usize::from(count) {
                    self.store(kind, received);
                    replies.push(mission_ack_frame(self.to_gcs(), sequence, 0, kind));
                } else {
                    replies.push(mission_request_frame(
                        self.to_gcs(),
                        sequence,
                        expected + 1,
                        kind,
                    ));
                    self.upload = Some((kind, count, received));
                }
            }
            _ => {}
        }
        replies
    }

    fn next(&mut self) -> u8 {
        self.sequence = self.sequence.wrapping_add(1);
        self.sequence
    }

    /// The next sequence number of a component: the autopilot's, or
    /// another's own.
    fn next_of(&mut self, component: u8) -> u8 {
        if component == 1 {
            return self.next();
        }
        let sequence = self.sequences.entry(component).or_default();
        *sequence = sequence.wrapping_add(1);
        *sequence
    }

    /// What it keeps of one kind: the mission, the fence or rally points.
    fn stored(&self, kind: u8) -> &[crate::decode::MissionItemInt] {
        match kind {
            1 => &self.fence,
            2 => &self.rally,
            _ => &self.mission,
        }
    }

    fn store(&mut self, kind: u8, items: Vec<crate::decode::MissionItemInt>) {
        self.plan_id_counter = self.plan_id_counter.wrapping_add(1).max(1);
        let id = if items.is_empty() && kind != 0 {
            0
        } else {
            self.plan_id_counter
        };
        self.plan_id[usize::from(kind.min(2))] = id;
        match kind {
            1 => self.fence = items,
            2 => self.rally = items,
            _ => self.mission = items,
        }
    }

    /// Another ground station replaces one kind (S199): 0 the mission, 1
    /// the fence, 2 rally points. Stored as an upload is, with a new id.
    pub fn replace_elsewhere(&mut self, kind: u8, items: Vec<crate::decode::MissionItemInt>) {
        self.store(kind, items);
    }

    /// `MISSION_CURRENT` as it streams it: the item flown to, the mission's
    /// count without home and, when it reports them, the ids (S199).
    fn mission_current_message(&self) -> MissionCurrent {
        let [mission_id, fence_id, rally_points_id] =
            if self.plan_ids { self.plan_id } else { [0; 3] };
        MissionCurrent {
            seq: 0,
            total: u16::try_from(self.mission.len().saturating_sub(1)).unwrap_or(u16::MAX),
            mission_id,
            fence_id,
            rally_points_id,
            mission_state: mavio::dialects::ardupilotmega::enums::MissionState::try_from(
                self.mission_state,
            )
            .unwrap_or_default(),
            ..MissionCurrent::default()
        }
    }

    /// One `MISSION_CURRENT` frame now, outside the telemetry streams.
    pub fn mission_current(&mut self) -> Vec<u8> {
        let message = self.mission_current_message();
        let sequence = self.next();
        frame(self.system_id, 1, sequence, &message)
    }

    /// A take-off's climb since the last telemetry, at 5 m/s.
    fn climb(&mut self, t_s: f64) {
        const CLIMB_MPS: f64 = 5.0;
        let dt = (t_s - self.last_t_s).max(0.0);
        if let Some(target) = self.target_m.filter(|_| self.armed) {
            self.height_m = (self.height_m + CLIMB_MPS * dt).min(target);
        }
    }

    /// `SYS_STATUS`: the battery, and the pre-arm checks if it reports them.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a percentage"
    )]
    fn status(&self, remaining: f64) -> SysStatus {
        let reports = self.prearm_from_s.is_some()
            || self.compasses.is_some()
            || self.accel.listed
            || self.radio.listed;
        SysStatus {
            voltage_battery: (12_600.0 - 12.0 * (100.0 - remaining)) as u16,
            current_battery: 1450,
            battery_remaining: remaining as i8,
            onboard_control_sensors_present: rc_receiver() | self.pitot(),
            onboard_control_sensors_enabled: prearm(reports) | rc_receiver() | self.pitot(),
            onboard_control_sensors_health: prearm(reports && self.ready())
                | rc_receiver()
                | self.pitot(),
            ..SysStatus::default()
        }
    }

    /// Its airspeed sensor in `SYS_STATUS` (FB-322): present, used and
    /// healthy on a plane that has one, as `ArduPlane` says of its own.
    fn pitot(&self) -> MavSysStatusSensor {
        MavSysStatusSensor::from_bits_truncate(if self.airspeed.listed { 0x10 } else { 0 })
    }

    fn ready(&self) -> bool {
        self.prearm_from_s.is_none_or(|from| self.last_t_s >= from)
            && self.compasses.as_ref().is_none_or(FakeCompasses::in_use)
            && self.accel.in_use()
            && (!self.radio.listed || crate::fake_radio::FakeRadio::calibrated(&self.parameters))
    }

    /// A frame it sends, signed once it has a key, at a Unix time in
    /// microseconds.
    pub fn sign(&mut self, frame: Vec<u8>, unix_us: u64) -> Vec<u8> {
        let Some(key) = &self.signing else {
            return frame;
        };
        let timestamp = self.signing_clock.next(unix_us);
        crate::signing::sign(&frame, key, 0, timestamp).unwrap_or(frame)
    }

    /// What it says as it refuses to arm for a failed check, before its
    /// acknowledgement. `ArduPilot` says each failed check again at once,
    /// as `Arm: …` where its 30 s repeat says `PreArm: …`, and PX4's
    /// commander says `Arming denied: …`, both as critical (seen on
    /// `ArduPlane` SITL and PX4 1.17 SIH, 2026-11-22). Its 30 s repeat goes
    /// on as it was. An `ArduPilot` fake names only the checks its repeat
    /// names, so it says nothing while a calibration runs or before
    /// `prearm_from_s`, and neither kind says anything when it refuses
    /// with every check passing (`refuses_arm`).
    fn says_why_it_refuses_to_arm(&mut self) -> Vec<Vec<u8>> {
        if self.ready() {
            return Vec::new();
        }
        let said: Vec<(String, (u16, u8))> = if self.px4.is_some() {
            // Longer than one `STATUSTEXT` holds: two parts that come back
            // as one.
            let denied = "Arming denied: Resolve system health failures first";
            vec![(denied[..50].into(), (8, 0)), (denied[50..].into(), (8, 1))]
        } else {
            [
                self.compasses.as_ref().and_then(FakeCompasses::prearm),
                (self.radio.listed && !crate::fake_radio::FakeRadio::calibrated(&self.parameters))
                    .then_some("RC not calibrated"),
                self.accel.prearm(),
            ]
            .into_iter()
            .flatten()
            .map(|reason| (format!("Arm: {reason}"), (0, 0)))
            .collect()
        };
        said.iter()
            .map(|(text, part)| {
                let sequence = self.next();
                status_text_frame(self.system_id, sequence, 2, text, *part)
            })
            .collect()
    }

    /// The frame to send once a second.
    pub fn heartbeat(&mut self) -> Vec<u8> {
        let sequence = self.next();
        // A motor test arms it, as ArduCopter arms its motors for one.
        let armed = self.armed || self.motors.running();
        let type_ = if self.airspeed.listed || self.px4.as_ref().is_some_and(|p| p.plane) {
            MavType::FixedWing
        } else {
            MavType::Quadrotor
        };
        let autopilot = if self.px4.is_some() {
            MavAutopilot::Px4
        } else {
            MavAutopilot::Ardupilotmega
        };
        autopilot_heartbeat_frame(
            (self.system_id, 1, sequence),
            autopilot,
            type_,
            armed,
            self.mode,
        )
    }

    /// The payload's heartbeats, to send with the vehicle's own. None once
    /// `payload_step` sends them on the vehicle's clock.
    pub fn payload_heartbeats(&mut self) -> Vec<Vec<u8>> {
        self.payload
            .as_mut()
            .map_or_default(crate::payload::Payload::announce)
    }

    /// What the payload sends by `t_s`, on the clock `telemetry` keeps.
    /// The gimbal reports ten times a second, so step it more often than
    /// that.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a time since it booted, not below zero"
    )]
    pub fn payload_step(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        let boot_ms = ((t_s - self.booted_at_s).max(0.0) * 1000.0) as u64;
        // A camera made silent as a fault stays so: only a camera given
        // its times has its power switched by them.
        let silent = self
            .camera_silent_s
            .map(|(from, until)| (from..until).contains(&t_s));
        self.payload.as_mut().map_or_default(|payload| {
            if let Some(silent) = silent {
                payload.camera_off = silent;
            }
            payload.step(boot_ms)
        })
    }

    /// What the payload makes of a frame that did not name it. A camera
    /// command for the autopilot is passed on to the camera as the
    /// autopilot's own, as ArduPilot does with `CAM1_TYPE 6` (S400), and
    /// the camera's acknowledgement to the autopilot stays inside the
    /// vehicle. The fake passes the command on as it came, where ArduPilot
    /// counts intervals itself. Anything else the payload hears as it came.
    fn payload_hears(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let (system, mute) = (self.system_id, self.ignores_commands);
        if self.payload.is_none() {
            return Vec::new();
        }
        let command = crate::payload::wire::command(frame);
        // The payload's messages are not the autopilot's to send. Asked for
        // one by name, it says so at once. MAVSDK asks every component for
        // GIMBAL_MANAGER_INFORMATION one request at a time, and its
        // requests to the payload waited behind an autopilot that said
        // nothing.
        if let Some(asked) = &command
            && asked.command == crate::payload::wire::REQUEST_MESSAGE
            && asked.to == (system, 1)
            && PAYLOAD_MESSAGES.contains(&asked.params[0].round())
            && !mute
        {
            let sequence = self.next();
            let failed = crate::payload::wire::FAILED;
            return vec![command_ack_frame(
                system, 1, asked.from, sequence, 512, failed,
            )];
        }
        let Some(payload) = self.payload.as_mut() else {
            return Vec::new();
        };
        let command = command.filter(|command| CAMERA_COMMANDS.contains(&command.command));
        let powered = !payload.camera_off;
        let (Some(command), Some(camera)) = (command, payload.camera.as_mut().filter(|_| powered))
        else {
            return payload.receive(frame);
        };
        if mute {
            return Vec::new();
        }
        let passed_on = crate::payload::wire::Command {
            from: (system, 1),
            to: (system, camera.component),
            ..command
        };
        let mut frames = camera.command(&passed_on);
        frames.retain(|frame| crate::framing::header(frame).is_some_and(|h| h.message_id != 77));
        frames
    }

    /// Carries out a command as `ArduCopter` would and returns `MAV_RESULT`,
    /// or `None` for commands it does not acknowledge here.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "mode numbers are small"
    )]
    fn obey(&mut self, command: u16, param1: f32, param2: f32, param7: f32) -> Option<u8> {
        match command {
            400 if param1 > 0.5 => {
                // Forcing (21196 in param2) skips the pre-arm checks.
                let forced = (param2 - 21196.0).abs() < 0.5;
                if !forced && (self.refuses_arm || !self.ready()) {
                    return Some(2);
                }
                self.armed = true;
                Some(0)
            }
            // MAV_CMD_NAV_TAKEOFF: armed and in GUIDED (4) only.
            22 => {
                if self.disarms_before_take_off {
                    self.disarms_before_take_off = false;
                    self.armed = false;
                }
                if !(self.on_ground && self.armed && self.mode == 4) {
                    return Some(4);
                }
                self.target_m = Some(f64::from(param7));
                Some(0)
            }
            400 => {
                // `MAV_RESULT_FAILED`, unless forced.
                if self.refuses_disarm && (param2 - 21196.0).abs() >= 0.5 {
                    return Some(4);
                }
                self.armed = false;
                Some(0)
            }
            176 => {
                self.mode = param2 as u32;
                if self.mode == 6 {
                    self.return_home();
                } else if self.mode != 4 {
                    self.go_to = None;
                }
                Some(0)
            }
            20 => {
                self.mode = 6;
                self.return_home();
                Some(0)
            }
            // MAV_CMD_SET_MESSAGE_INTERVAL: below zero stops it, and zero is
            // the default rate, which on `ArduCopter` is none. ArduPilot
            // acknowledges it, but nothing waits for that, so this does not.
            511 => {
                let message_id = param1 as u32;
                if param2 > 0.0 {
                    self.requested.insert(message_id);
                } else {
                    self.requested.remove(&message_id);
                }
                None
            }
            // The camera protocol: take photos, start and stop video, zoom.
            command if CAMERA_COMMANDS.contains(&command) => Some(0),
            // MAV_CMD_DO_START_MAG_CAL (S184): refused armed, as ArduPilot
            // does, and unsupported with no compass.
            42424 => {
                let armed = self.armed;
                let Some(compasses) = self.compasses.as_mut() else {
                    return Some(3);
                };
                if armed {
                    return Some(4);
                }
                compasses.running_from_s = Some(self.last_t_s);
                compasses.reporting = false;
                compasses.reported_at_s = None;
                Some(0)
            }
            // MAV_CMD_DO_CANCEL_MAG_CAL.
            42426 => {
                let Some(compasses) = self.compasses.as_mut() else {
                    return Some(3);
                };
                compasses.running_from_s = None;
                Some(0)
            }
            // Restart, or restart into the bootloader (S189), which a
            // `FakeBoard` runs.
            246 if (param1 - 1.0).abs() < f32::EPSILON || (param1 - 3.0).abs() < f32::EPSILON => {
                if self.armed {
                    return Some(4);
                }
                self.reboot();
                Some(0)
            }
            _ => None,
        }
    }

    /// RTL: straight back over home at the height it flies, and holding
    /// there, without `ArduCopter`'s climb and landing.
    fn return_home(&mut self) {
        self.go_to = Some(GoTo {
            from: self.last_position,
            to: (HOME.0, HOME.1, self.last_position.2),
            at_s: self.last_t_s,
        });
    }

    /// `DO_REPOSITION` as `ArduCopter` takes it (`MAV_RESULT`): in GUIDED,
    /// or asked to change to it, with a place on Earth and a height above
    /// home, sea level or the terrain; the vehicle then flies straight
    /// there and holds.
    fn obey_place(
        &mut self,
        command: u16,
        frame: u8,
        param2: f32,
        (x, y, z): (i32, i32, f32),
    ) -> Option<u8> {
        if command != 192 {
            return None;
        }
        // MAV_FRAME_GLOBAL_INT, _RELATIVE_ALT_INT, _TERRAIN_ALT_INT (and
        // their float twins): the height above home they mean.
        let above_home = |z: f64| match frame {
            0 | 5 => Some(z - HOME.2),
            3 | 6 => Some(z),
            10 | 11 => Some(z - TERRAIN_BELOW_HOME_M),
            _ => None,
        };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small bitmask"
        )]
        let change_mode = (param2.max(0.0) as u32) & 1 == 1;
        if self.mode != 4 && !change_mode {
            return Some(2);
        }
        let (latitude_deg, longitude_deg) = (f64::from(x) / 1e7, f64::from(y) / 1e7);
        if !(-90.0..=90.0).contains(&latitude_deg)
            || !(-180.0..=180.0).contains(&longitude_deg)
            || !z.is_finite()
            || z == 0.0
        {
            return Some(2);
        }
        let Some(height) = above_home(f64::from(z)) else {
            return Some(3);
        };
        self.mode = 4;
        self.go_to = Some(GoTo {
            from: self.last_position,
            to: (latitude_deg, longitude_deg, height),
            at_s: self.last_t_s,
        });
        Some(0)
    }

    /// The replies to bytes it received: `AUTOPILOT_VERSION` when asked, and
    /// `COMMAND_ACK` for arm, disarm, mode changes, RTL and a place to go to.
    /// Its own list of modes, one frame each, when it has one to give.
    fn list_modes(&mut self) -> Vec<Vec<u8>> {
        let count = u8::try_from(self.modes.len()).unwrap_or(u8::MAX);
        let modes = self.modes.clone();
        modes
            .iter()
            .enumerate()
            .map(|(index, mode)| {
                let sequence = self.next();
                let index = u8::try_from(index + 1).unwrap_or(u8::MAX);
                available_modes_frame(self.system_id, 1, sequence, count, index, mode)
            })
            .collect()
    }

    #[allow(clippy::too_many_lines, reason = "one check per command it answers")]
    pub fn answer(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut replies = Vec::new();
        for frame in crate::framing::split(bytes).frames {
            if let Some(key) = &self.signing
                && crate::signing::check(frame, Some(key)) != Some(crate::signing::Seen::ThisKey)
            {
                continue;
            }
            // What names the camera or the gimbal is theirs alone to answer
            // (S400).
            if let Some(payload) = self.payload.as_mut()
                && payload.takes(frame)
            {
                replies.extend(payload.receive(frame));
                continue;
            }
            if let Some(decoded) = decode(frame)
                && decoded.system_id != self.system_id
            {
                self.gcs = (decoded.system_id, decoded.component_id);
                if self.starting
                    && matches!(
                        decoded.message,
                        Decoded::ParamRequestList | Decoded::ParamRequestRead { .. }
                    )
                {
                    continue;
                }
                replies.extend(self.converse(decoded.message));
            }
            if let Some(Decoded::CommandInt {
                command,
                frame,
                param2,
                x,
                y,
                z,
                ..
            }) = decode(frame).map(|d| d.message)
                && !self.ignores_commands
                && let Some(result) = self.obey_place(command, frame, param2, (x, y, z))
            {
                let sequence = self.next();
                replies.push(command_ack_frame(
                    self.system_id,
                    1,
                    self.gcs,
                    sequence,
                    command,
                    result,
                ));
            }
            if !self.ignores_commands {
                replies.extend(self.answer_calibrations(frame));
            }
            if let Some(Decoded::CommandLong {
                command,
                param1,
                param2,
                param7,
                ..
            }) = decode(frame).map(|d| d.message)
                && !self.ignores_commands
                && let Some(result) = self.obey(command, param1, param2, param7)
            {
                if command == 400 && param1 > 0.5 && result != 0 {
                    replies.extend(self.says_why_it_refuses_to_arm());
                }
                let sequence = self.next();
                replies.push(command_ack_frame(
                    self.system_id,
                    1,
                    self.gcs,
                    sequence,
                    command,
                    result,
                ));
            }
            if let Some(Decoded::CommandLong {
                command: 42701,
                param1,
                ..
            }) = decode(frame).map(|d| d.message)
                && (param1 - 3.0).abs() < f32::EPSILON
                && !self.ignores_commands
            {
                replies.extend(self.restart_scripts());
            }
            if let Some(Decoded::CommandLong {
                command: 512,
                param1,
                ..
            }) = decode(frame).map(|d| d.message)
                && (param1 - 435.0).abs() < f32::EPSILON
            {
                replies.extend(self.list_modes());
            }
            if let Some(Decoded::CommandLong {
                command: 512,
                param1,
                ..
            }) = decode(frame).map(|d| d.message)
                && (param1 - 397.0).abs() < f32::EPSILON
                && self.px4.is_some()
                && self.files.files.contains_key(PX4_GENERAL_METADATA)
            {
                let sequence = self.next();
                replies.push(component_metadata_frame(
                    self.system_id,
                    1,
                    sequence,
                    &format!("mftp:/{PX4_GENERAL_METADATA}"),
                ));
            }
            if let Some(decoded) = decode(frame)
                && let Decoded::CommandLong {
                    command: 512,
                    param1,
                    ..
                } = decoded.message
                && (param1 - 148.0).abs() < f32::EPSILON
                && self.answers_version
            {
                let sequence = self.next();
                replies.push(autopilot_version_frame_with_commit(
                    self.system_id,
                    1,
                    sequence,
                    self.uid,
                    self.flight_sw_version,
                    self.commit,
                ));
            }
            if self.own_camera
                && !self.ignores_commands
                && let Some(asked) = crate::payload::wire::command(frame)
                && asked.command == crate::payload::wire::REQUEST_MESSAGE
                && asked.to == (self.system_id, 1)
                && (asked.params[0] - 259.0).abs() < 0.5
            {
                use mavio::dialects::ardupilotmega::enums::CameraCapFlags;
                use mavio::dialects::ardupilotmega::messages::CameraInformation;

                let (acknowledged, said) = (self.next(), self.next());
                replies.push(command_ack_frame(
                    self.system_id,
                    1,
                    asked.from,
                    acknowledged,
                    512,
                    0,
                ));
                replies.push(self::frame(
                    self.system_id,
                    1,
                    said,
                    &CameraInformation {
                        flags: CameraCapFlags::CAPTURE_IMAGE,
                        focal_length: f32::NAN,
                        sensor_size_h: f32::NAN,
                        sensor_size_v: f32::NAN,
                        ..CameraInformation::default()
                    },
                ));
                continue;
            }
            replies.extend(self.payload_hears(frame));
        }
        replies
    }

    /// Where it is at `t_s`: on its circle of `radius` at `height`, once
    /// every `period_s`, or on its way to a place it was sent
    /// (`DO_REPOSITION`), straight there and then holding.
    fn flight_at(&mut self, t_s: f64, radius: f64, height: f64, period_s: f64) -> Flight {
        let angle = std::f64::consts::TAU * t_s / period_s;
        let metres_per_degree = 111_320.0;
        let speed = std::f64::consts::TAU * radius / period_s;
        let mut flight = Flight {
            lat: HOME.0 + radius * angle.cos() / metres_per_degree,
            lon: HOME.1 + radius * angle.sin() / (metres_per_degree * HOME.0.to_radians().cos()),
            height,
            speed,
            // Flying clockwise seen from above: heading is the angle plus 90°.
            heading: (angle.to_degrees() + 90.0).rem_euclid(360.0),
            north: -speed * angle.sin(),
            east: speed * angle.cos(),
        };
        if let Some(go_to) = self.go_to.filter(|_| !self.on_ground) {
            let (lat, lon, height, speed, heading, (north, east)) = go_to.at(t_s);
            flight = Flight {
                lat,
                lon,
                height,
                speed,
                heading,
                north,
                east,
            };
        }
        // Facing the heading it was calibrated from, while disarmed (S185).
        if let Some(held) = self.held_heading.filter(|_| !self.armed) {
            flight.heading = held;
        }
        self.last_position = (flight.lat, flight.lon, flight.height);
        flight
    }

    /// Telemetry at `t_s` seconds into the flight: a 80 m circle at 30 m above
    /// home, once a minute, around ArduPilot SITL's default home (CMAC,
    /// Canberra), with a battery that slowly drains.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "values are bounded by construction"
    )]
    #[allow(clippy::too_many_lines, reason = "one message after another")]
    pub fn telemetry(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        const RADIUS_M: f64 = 80.0;
        const PERIOD_S: f64 = 60.0;
        const HEIGHT_M: f64 = 30.0;
        self.climb(t_s);
        // A plane with an airspeed sensor (S190) sits on the ground until
        // armed, then circles faster.
        let grounded = self.on_ground || (self.airspeed.listed && !self.armed);
        let period_s = if self.airspeed.listed { 25.0 } else { PERIOD_S };
        // On the ground or climbing, it stays over home.
        let radius = if grounded { 0.0 } else { RADIUS_M };
        let height = if grounded { self.height_m } else { HEIGHT_M };
        let Flight {
            lat,
            lon,
            height,
            speed,
            heading,
            north,
            east,
        } = self.flight_at(t_s, radius, height, period_s);
        let mm = |metres: f64| (metres * 1000.0).round() as i32;
        self.last_t_s = t_s;
        // The pilot's sticks went quiet: ArduPilot's failsafe returns home.
        if self.manual_at_s.is_some_and(|at| t_s - at > FAILSAFE_S) {
            self.manual_at_s = None;
            self.mode = 6;
            self.return_home();
        }
        let time_boot_ms = ((t_s - self.booted_at_s).max(0.0) * 1000.0) as u32;
        let id = 1;
        // No fix: a latitude and longitude of 0, which is no position.
        let fix = self.gps_lost_from_s.is_none_or(|from| t_s < from);
        let e7 = |degrees: f64| {
            if fix {
                (degrees * 1e7).round() as i32
            } else {
                0
            }
        };
        let attitude = [
            12f32.to_radians(),
            (-3f32).to_radians(),
            heading.to_radians() as f32,
        ];
        if let Some(payload) = self.payload.as_mut() {
            let place = fix.then(|| crate::payload::Place {
                lat: e7(lat),
                lon: e7(lon),
                alt_mm: mm(HOME.2 + height),
                relative_alt_mm: mm(height),
            });
            payload.vehicle(attitude, place);
        }
        let (reckoned_lat, reckoned_lon) = if fix {
            self.fixed_at = (lat, lon);
            (e7(lat), e7(lon))
        } else if self.dead_reckon {
            let drift_m = 0.7 * (t_s - self.gps_lost_from_s.unwrap_or(0.0));
            let (from_lat, from_lon) = self.fixed_at;
            let degrees = |deg: f64| (deg * 1e7).round() as i32;
            (
                degrees(from_lat - drift_m / 111_320.0),
                degrees(from_lon + drift_m / 111_320.0),
            )
        } else {
            (0, 0)
        };
        let mut frames = Vec::new();
        frames.extend(self.stream(
            id,
            &GlobalPositionInt {
                time_boot_ms,
                lat: reckoned_lat,
                lon: reckoned_lon,
                alt: mm(HOME.2 + height),
                relative_alt: mm(height),
                vx: (north * 100.0) as i16,
                vy: (east * 100.0) as i16,
                vz: 0,
                hdg: (heading * 100.0) as u16,
            },
        ));
        frames.extend(self.stream(
            id,
            &GpsRawInt {
                time_usec: (t_s * 1e6) as u64,
                fix_type: if fix {
                    GpsFixType::_3dFix
                } else {
                    GpsFixType::NoFix
                },
                lat: e7(lat),
                lon: e7(lon),
                alt: mm(HOME.2 + height),
                eph: 70,
                epv: 120,
                vel: (speed * 100.0) as u16,
                cog: (heading * 100.0) as u16,
                satellites_visible: 14,
                ..GpsRawInt::default()
            },
        ));
        frames.extend(self.stream(
            id,
            &Attitude {
                time_boot_ms,
                roll: attitude[0],
                pitch: attitude[1],
                yaw: attitude[2],
                ..Attitude::default()
            },
        ));
        let remaining = (self.battery_from_pct - t_s / 12.0).max(0.0);
        let status = self.status(remaining);
        let status = self.stream(id, &status);
        frames.extend(self.as_forked(status, t_s));
        frames.extend(self.stream(
            id,
            &VfrHud {
                airspeed: self.airspeed_reading(speed),
                groundspeed: speed as f32,
                heading: heading as i16,
                throttle: 42,
                alt: (HOME.2 + height) as f32,
                climb: 0.0,
            },
        ));
        frames.extend(self.outputs(t_s));
        frames.extend(self.health(t_s, height));
        frames.extend(self.traffic_frames(t_s));
        frames.extend(self.calibrations(t_s));
        frames.extend(self.airspeed_sensor(t_s, speed));
        frames
    }

    /// Its compass and accelerometer calibrations as they go (S184, S186).
    fn calibrations(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        if let Some(px4) = self.px4.as_mut() {
            let out = px4.tick(t_s);
            return self.px4_out(out);
        }
        self.esc_replug(t_s);
        let mut frames = self.compass_calibration(t_s);
        frames.extend(self.accel_calibration(t_s));
        frames.extend(self.radio_channels(t_s));
        frames.extend(self.motor_test(t_s));
        frames
    }

    /// Its answers to the calibrations answered at once: from a known
    /// heading (S185), the accelerometers', level and a position (S186).
    fn answer_calibrations(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        if self.px4.is_some() {
            return self.answer_px4(frame);
        }
        let mut replies = self.answer_fixed_yaw(frame);
        replies.extend(self.answer_accel(frame));
        replies.extend(self.answer_radio(frame));
        replies.extend(self.answer_motors(frame));
        replies.extend(self.answer_airspeed(frame));
        replies
    }

    /// The health and environment values (S72): its radio, EKF, vibration,
    /// battery used, wind and the rangefinder under it.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "small simulated values"
    )]
    fn health(&mut self, t_s: f64, height: f64) -> Vec<Vec<u8>> {
        let s = self.system_id;
        let fix = self.gps_lost_from_s.is_none_or(|from| t_s < from);
        let shake = if self.vibration_high && t_s > 10.0 {
            (12.0 + (t_s - 10.0) * 2.0).min(75.0)
        } else {
            12.0
        } as f32;
        let mut cells = [u16::MAX; 10];
        cells[..3].copy_from_slice(&[4200, 4190, 4210]);
        let mut frames = Vec::new();
        let seq = self.next_of(68);
        // A telemetry radio reports as the vehicle's component 68, asked or
        // not: it is the radio's own message, not the autopilot's.
        frames.push(frame(
            s,
            68,
            seq,
            &RadioStatus {
                rssi: 200,
                remrssi: 190,
                noise: 40,
                remnoise: 42,
                rxerrors: 3,
                fixed: 1,
                // Room to spare: a fake radio never slows terrain.
                txbuf: 100,
            },
        ));
        frames.extend(self.stream(
            1,
            &EkfStatusReport {
                // Without a fix, DCM's reckoning: attitude and height, and
                // a constant position rather than one of its own (FB-313).
                flags: EkfStatusFlags::from_bits_truncate(if self.dead_reckon && !fix {
                    0b1010_0101
                } else {
                    0b1_0111_1111
                }),
                velocity_variance: 0.12,
                pos_horiz_variance: 0.18,
                pos_vert_variance: 0.1,
                compass_variance: 0.05,
                terrain_alt_variance: 0.0,
                ..EkfStatusReport::default()
            },
        ));
        frames.extend(self.stream(
            1,
            &Vibration {
                vibration_x: shake * 0.8,
                vibration_y: shake * 0.9,
                vibration_z: shake,
                clipping_0: if shake > 60.0 { 4 } else { 0 },
                ..Vibration::default()
            },
        ));
        frames.extend(self.stream(
            1,
            &BatteryStatus {
                // 14.5 A since it started.
                current_consumed: (t_s * 14.5 / 3.6) as i32,
                voltages: cells,
                temperature: i16::MAX,
                ..BatteryStatus::default()
            },
        ));
        frames.extend(self.stream(
            1,
            &Wind {
                direction: 270.0,
                speed: 4.2,
                speed_z: 0.0,
            },
        ));
        frames.extend(self.stream(
            1,
            &DistanceSensor {
                current_distance: (height * 100.0) as u16,
                max_distance: 4000,
                orientation: MavSensorOrientation::MavSensorRotationPitch270,
                ..DistanceSensor::default()
            },
        ));
        frames.extend(self.terrain_report(height));
        frames
    }

    /// A `TERRAIN_REPORT` for a point a ground station asked about (S119):
    /// from its own terrain, or the fixed terrain without.
    #[allow(clippy::cast_possible_truncation, reason = "small simulated values")]
    fn terrain_check_report(&mut self, lat: i32, lon: i32) -> Vec<Vec<u8>> {
        let ground = match &self.terrain {
            Some(terrain) => terrain.height(lat, lon),
            None => Some((HOME.2 - TERRAIN_BELOW_HOME_M) as f32),
        };
        let (pending, loaded) = self
            .terrain
            .as_ref()
            .map_or((0, 56), |t| t.counts(lat, lon));
        let seq = self.next();
        vec![frame(
            self.system_id,
            1,
            seq,
            &TerrainReport {
                lat,
                lon,
                spacing: if ground.is_some() {
                    crate::fake_terrain::SPACING
                } else {
                    0
                },
                terrain_height: ground.unwrap_or(0.0),
                current_height: 0.0,
                pending,
                loaded,
            },
        )]
    }

    /// With terrain of its own (S118): asks for what it lacks under it, and
    /// reports the height there only once it has it.
    #[allow(clippy::cast_possible_truncation, reason = "positions in 1e-7 degrees")]
    fn terrain_of_its_own(&mut self, height: f64) -> Vec<Vec<u8>> {
        let (lat, lon, _) = self.last_position;
        let (lat, lon) = ((lat * 1e7) as i32, (lon * 1e7) as i32);
        let mut frames = Vec::new();
        let Some(terrain) = &mut self.terrain else {
            return frames;
        };
        let ask = terrain.ask(lat, lon, self.last_t_s);
        let (pending, loaded) = terrain.counts(lat, lon);
        let ground = terrain.height(lat, lon);
        if let Some((block, mask)) = ask {
            let sequence = self.next();
            frames.push(terrain_block_request_frame(
                self.system_id,
                1,
                sequence,
                block,
                mask,
            ));
        }
        let amsl = HOME.2 + height;
        frames.extend(self.stream(
            1,
            &TerrainReport {
                lat,
                lon,
                spacing: if ground.is_some() {
                    crate::fake_terrain::SPACING
                } else {
                    0
                },
                terrain_height: ground.unwrap_or(0.0),
                current_height: ground.map_or(0.0, |g| (amsl - f64::from(g)) as f32),
                pending,
                loaded,
            },
        ));
        frames
    }

    /// `TERRAIN_REPORT`: the autopilot's terrain data puts the ground 4 m
    /// under home, so the height above terrain differs from the height
    /// above home.
    #[allow(clippy::cast_possible_truncation, reason = "small simulated values")]
    fn terrain_report(&mut self, height: f64) -> Vec<Vec<u8>> {
        if self.terrain.is_some() {
            return self.terrain_of_its_own(height);
        }
        self.stream(
            1,
            &TerrainReport {
                lat: (HOME.0 * 1e7) as i32,
                lon: (HOME.1 * 1e7) as i32,
                spacing: 100,
                terrain_height: (HOME.2 - TERRAIN_BELOW_HOME_M) as f32,
                current_height: (height + TERRAIN_BELOW_HOME_M) as f32,
                pending: 0,
                loaded: 56,
            },
        )
        .into_iter()
        .collect()
    }

    /// `SERVO_OUTPUT_RAW`, `MISSION_CURRENT` and `NAV_CONTROLLER_OUTPUT`,
    /// and `POSITION_TARGET_GLOBAL_INT` while it flies to a place, as
    /// `ArduCopter` sends it in GUIDED.
    fn outputs(&mut self, t_s: f64) -> Vec<Vec<u8>> {
        let id = 1;
        let servos = self.servos(t_s);
        let mut frames = Vec::new();
        frames.extend(self.stream(id, &servos));
        let current = self.mission_current_message();
        frames.extend(self.stream(id, &current));
        // 120 m to the waypoint, for the instruments (S43).
        let navigation = NavControllerOutput {
            wp_dist: 120,
            ..NavControllerOutput::default()
        };
        frames.extend(self.stream(id, &navigation));
        // In GUIDED and RTL, as ArduPilot sends it while it has a place to go.
        if let Some(go_to) = self.go_to.filter(|_| matches!(self.mode, 4 | 6)) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "degrees times 1e7 fit; the time is clamped at zero"
            )]
            let target = PositionTargetGlobalInt {
                time_boot_ms: ((t_s - self.booted_at_s).max(0.0) * 1000.0) as u32,
                coordinate_frame: MavFrame::GlobalRelativeAltInt,
                // Velocity, acceleration and yaw ignored: a place.
                type_mask: PositionTargetTypemask::from_bits_truncate(0b1111_1111_1000),
                lat_int: (go_to.to.0 * 1e7).round() as i32,
                lon_int: (go_to.to.1 * 1e7).round() as i32,
                alt: go_to.to.2 as f32,
                ..PositionTargetGlobalInt::default()
            };
            frames.extend(self.stream(id, &target));
        }
        frames
    }

    /// A quad's four motors: idle when disarmed, around hover when armed,
    /// a little uneven so a 3D view has something to spin; during a motor
    /// test (S188), the one tested at its throttle and the others idle.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pulses in microseconds"
    )]
    fn servos(&self, t_s: f64) -> ServoOutputRaw {
        // PX4's actuator test drives motor n on output n (S191).
        let tested = self
            .px4
            .as_ref()
            .map_or_else(|| self.motors.output(), |px4| px4.output(t_s));
        let motor = |phase: f64| {
            if let Some((output, pwm)) = tested {
                // Outputs 1 to 4 have phases 0 to 3.
                if (phase as usize) + 1 == output {
                    pwm
                } else {
                    1000
                }
            } else if self.armed {
                (1500.0 + 40.0 * (t_s + phase).sin()) as u16
            } else {
                1000
            }
        };
        ServoOutputRaw {
            time_usec: (t_s * 1e6) as u32,
            servo1_raw: motor(0.0),
            servo2_raw: motor(1.0),
            servo3_raw: motor(2.0),
            servo4_raw: motor(3.0),
            ..ServoOutputRaw::default()
        }
    }
}

#[cfg(test)]
mod esc_tests {
    #![allow(clippy::unwrap_used, reason = "test")]

    use super::*;

    /// Set to 3, `ESC_CALIBRATION` has the fake "replugged" a few seconds
    /// later: it restarts, and the parameter is back at 0 (S216).
    #[test]
    fn an_esc_calibration_restarts_it_with_the_parameter_back_at_0() {
        let mut vehicle = FakeVehicle::new(1, 1);
        vehicle.add_escs(0);
        let _ = vehicle.telemetry(10.0);
        let set = param_set_frame(255, 1, 1, 0, "ESC_CALIBRATION", 3.0, INT8);
        let _ = vehicle.answer(&set);
        let value = |v: &FakeVehicle| {
            v.parameters
                .iter()
                .find(|p| p.0 == "ESC_CALIBRATION")
                .unwrap()
                .1
        };
        assert!((value(&vehicle) - 3.0).abs() < f32::EPSILON);
        for step in 1..=100 {
            let _ = vehicle.telemetry(10.0 + f64::from(step) * 0.1);
        }
        assert!(
            vehicle.booted_at_s > 17.0,
            "restarted at {}",
            vehicle.booted_at_s
        );
        assert!(value(&vehicle).abs() < f32::EPSILON);
    }
}

#[cfg(test)]
mod refused_arm_tests {
    #![allow(clippy::unwrap_used, reason = "test")]

    use super::*;

    const ARM: [f32; 7] = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    const FORCED: [f32; 7] = [1.0, 21_196.0, 0.0, 0.0, 0.0, 0.0, 0.0];

    /// What it answers an arm with: what it says, each with its severity,
    /// and then its acknowledgement's result.
    fn asked_to_arm(vehicle: &mut FakeVehicle, params: [f32; 7]) -> (Vec<(u8, String)>, u8) {
        let replies = vehicle.answer(&command_long_frame(255, 1, 1, 0, 400, params, 0));
        let mut said = Vec::new();
        let mut result = None;
        for reply in &replies {
            match decode(reply).unwrap().message {
                Decoded::StatusText { severity, text, .. } => {
                    assert!(result.is_none(), "it says why before it acknowledges");
                    said.push((severity, text));
                }
                Decoded::CommandAck {
                    command: 400,
                    result: answered,
                    ..
                } => result = Some(answered),
                _ => {}
            }
        }
        (said, result.unwrap())
    }

    fn texts(frames: &[Vec<u8>]) -> Vec<String> {
        frames
            .iter()
            .filter_map(|frame| match decode(frame).unwrap().message {
                Decoded::StatusText { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    }

    /// Refused for failed checks, it says each one at once as `Arm: …`, as
    /// `ArduPilot` does, however lately its 30 s repeat said them. Silent
    /// then, an arm asked just after a repeat got no "cannot arm" notice
    /// for 30 s or at all (`setup.spec.ts` in Full CI, 2026-11-22).
    #[test]
    fn refused_for_a_failed_check_it_says_which_at_once() {
        let mut vehicle = FakeVehicle::new(1, 1);
        vehicle.add_compasses(2, false);
        vehicle.add_radio(false);
        vehicle.add_accel(false);
        let _ = vehicle.telemetry(2.0);
        assert_eq!(
            texts(&vehicle.status_texts(2.0)),
            [
                "PreArm: Compass not calibrated",
                "PreArm: RC not calibrated",
                "PreArm: 3D Accel calibration needed",
            ]
        );
        let (said, result) = asked_to_arm(&mut vehicle, ARM);
        assert_eq!(
            said,
            [
                (2, "Arm: Compass not calibrated".to_owned()),
                (2, "Arm: RC not calibrated".to_owned()),
                (2, "Arm: 3D Accel calibration needed".to_owned()),
            ]
        );
        assert_eq!(result, 2);
        // Its repeat keeps its own 30 s.
        assert!(vehicle.status_texts(2.2).is_empty());
        assert_eq!(texts(&vehicle.status_texts(32.0)).len(), 3);
    }

    /// A PX4 refuses in its commander's words, which take two parts.
    #[test]
    fn a_px4_refusing_to_arm_says_arming_denied() {
        let mut vehicle = FakeVehicle::new(1, 1);
        vehicle.add_accel(false);
        vehicle.make_px4(false, false);
        let (said, result) = asked_to_arm(&mut vehicle, ARM);
        assert!(said.iter().all(|(severity, _)| *severity == 2), "{said:?}");
        let whole: String = said.iter().map(|(_, part)| part.as_str()).collect();
        assert_eq!(whole, "Arming denied: Resolve system health failures first");
        assert_eq!(result, 2);
    }

    /// It says nothing when it arms, forced or with its checks passing, and
    /// nothing when it refuses with no check failing.
    #[test]
    fn with_no_failed_check_to_name_it_only_acknowledges() {
        let mut ready = FakeVehicle::new(1, 1);
        assert_eq!(asked_to_arm(&mut ready, ARM), (Vec::new(), 0));

        let mut forced = FakeVehicle::new(1, 1);
        forced.add_compasses(2, false);
        assert_eq!(asked_to_arm(&mut forced, FORCED), (Vec::new(), 0));

        let mut refusing = FakeVehicle::new(1, 1);
        refusing.refuses_arm = true;
        assert_eq!(asked_to_arm(&mut refusing, ARM), (Vec::new(), 2));
    }
}

#[cfg(test)]
mod fork_tests {
    #![allow(clippy::unwrap_used, reason = "test")]

    use super::*;
    use crate::custom::{Messages, read};
    use uxduck_core::domain::dialect::Dialect;

    /// It has RC input, as SITL does, so a simulation passes the RC
    /// receiver check.
    #[test]
    fn it_says_it_has_rc_input() {
        let mut vehicle = FakeVehicle::new(1, 1);
        vehicle.streams_on_request = false;
        let frames = vehicle.telemetry(2.0);
        let status = frames
            .iter()
            .find(|f| crate::framing::header(f).unwrap().message_id == 1)
            .unwrap();
        assert!(matches!(
            decode(status).unwrap().message,
            Decoded::SysStatus {
                rc_receiver: Some(true),
                ..
            }
        ));
    }

    /// With `fork_messages`, it sends `ACME_STATUS` and a `SYS_STATUS` with the
    /// fork's extension (S252): UXDuck's own reader still reads that status,
    /// and the fork's dialect decodes both.
    #[test]
    fn a_forks_messages_read_by_uxduck_and_decoded_by_the_dialect() {
        let _turn = crate::custom::checksums_in_turn();
        let mut vehicle = FakeVehicle::new(1, 1);
        vehicle.fork_messages = true;
        vehicle.streams_on_request = false;
        let frames = vehicle.telemetry(2.0);
        let of = |id: u32| {
            frames
                .iter()
                .find(|f| crate::framing::header(f).unwrap().message_id == id)
                .unwrap()
        };
        let status = of(1);
        assert!(matches!(
            decode(status).unwrap().message,
            Decoded::SysStatus { .. }
        ));
        assert_eq!(crate::decode::check(status), crate::framing::Check::Valid);
        let read = read(&[("acme_fork.xml", include_str!("../fixtures/acme_fork.xml"))]).unwrap();
        let acme = Dialect {
            id: "acme".into(),
            label: "Acme".into(),
            files: Vec::new(),
            commits: Vec::new(),
            every_vehicle: false,
            messages: read.messages,
            enums: read.enums,
            commands: read.commands,
            unchanged: read.unchanged,
            added_at_us: 0,
            updated_at_us: 0,
            profile_id: None,
            places_read: true,
        };
        crate::custom::publish_checksums(&acme);
        let messages = Messages::of([&acme]);
        let payload = |id| crate::framing::payload(of(id)).unwrap();
        let decoded = messages.decode(1, payload(1)).unwrap();
        assert_eq!(decoded.fields["acme_payload_mv"], 11_950);
        let decoded = messages.decode(43_001, payload(43_001)).unwrap();
        assert_eq!(decoded.fields["mode"], 3);
        assert_eq!(decoded.labels["mode"], "ACME_MODE_SURVEY");
        assert_eq!(decoded.fields["temperature"], 2_350);
        assert_eq!(
            crate::decode::check(of(43_001)),
            crate::framing::Check::Valid
        );
        crate::custom::forget_checksums("acme");
    }
}

#[cfg(test)]
mod unnamed_commands {
    use super::{IntPlace, command_int_frame, command_long_frame};
    use crate::decode::{Message, decode};

    /// The `MAV_CMD` a command frame carries, read from its bytes.
    fn carried(frame: &[u8]) -> u16 {
        let payload = &frame[10..10 + usize::from(frame[1])];
        u16::from_le_bytes([payload[28], payload[29]])
    }

    #[test]
    fn a_command_the_dialect_does_not_name_goes_as_itself_with_a_good_checksum() {
        // DO_SET_GLOBAL_ORIGIN, from MAVLink's development set.
        let place = IntPlace {
            frame: 5,
            params: [0.0; 4],
            x: -353_632_610,
            y: 1_491_652_300,
            z: 584.25,
        };
        let int = command_int_frame(255, 1, 1, 7, 611, place);
        assert_eq!(carried(&int), 611);
        assert_eq!(crate::decode::check(&int), crate::framing::Check::Valid);
        let long = command_long_frame(255, 1, 1, 8, 31_999, [1.0; 7], 0);
        assert_eq!(carried(&long), 31_999);
        assert_eq!(crate::decode::check(&long), crate::framing::Check::Valid);
        // Named ones are as before.
        assert_eq!(carried(&command_int_frame(255, 1, 1, 9, 179, place)), 179);
        assert_eq!(
            carried(&command_long_frame(255, 1, 1, 9, 400, [1.0; 7], 0)),
            400
        );
    }

    #[test]
    fn its_acknowledgement_is_read_from_the_bytes() {
        use mavio::protocol::Dialect;
        let extra = mavio::dialects::ardupilotmega::Ardupilotmega::message_info(77)
            .unwrap()
            .crc_extra();
        // 611 refused (4, failed), to the ground station 255/190.
        let payload = [0x63, 0x02, 4, 0, 0, 0, 0, 0, 255, 190];
        let ack = crate::custom::frame_from((1, 1, 3), 77, &payload, extra);
        assert_eq!(
            decode(&ack).map(|d| d.message),
            Some(Message::CommandAck {
                command: 611,
                result: 4,
                target_system: 255,
                target_component: 190,
            })
        );
    }
}
