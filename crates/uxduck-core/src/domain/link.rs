//! Links: the persisted connection configuration the user creates, plus its
//! runtime status. A link is never a vehicle (ADR-0004).

use serde::{Deserialize, Serialize};

/// A USB serial adapter's identity, so a replugged or re-enumerated device is
/// found again whatever its path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsbId {
    pub vendor_id: u16,
    pub product_id: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
}

impl UsbId {
    /// Whether `port` is the device a link was added with: the same vendor
    /// and product, and the same serial number where the link's has one.
    #[must_use]
    pub fn is(&self, port: &Self) -> bool {
        self.vendor_id == port.vendor_id
            && self.product_id == port.product_id
            && (self.serial_number.is_none() || self.serial_number == port.serial_number)
    }
}

/// One spelling for each serial device, so two spellings of the same one
/// match: macOS's `/dev/tty.X` is its `/dev/cu.X`, and Windows' `com3` and
/// `\\.\COM3` are `COM3`. A path through a link, such as Linux's
/// `/dev/serial/by-id/…`, is followed by the host before this.
#[must_use]
pub fn serial_device_key(device: &str) -> String {
    if let Some(rest) = device.strip_prefix("/dev/tty.") {
        return format!("/dev/cu.{rest}");
    }
    let bare = device.strip_prefix(r"\\.\").unwrap_or(device);
    let com = bare.len() > 3
        && bare[..3].eq_ignore_ascii_case("com")
        && bare[3..].bytes().all(|b| b.is_ascii_digit());
    if com {
        return bare.to_ascii_uppercase();
    }
    device.to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum LinkKind {
    /// Listens on a UDP port; each source address is a peer.
    UdpListen { host: String, port: u16 },
    /// A serial device. With a USB identity it is found by that, not by path,
    /// and another USB device at that path is left alone.
    Serial {
        device: String,
        baud: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usb: Option<UsbId>,
    },
    /// Connects to a TCP server, such as SITL's, and reconnects with backoff.
    TcpClient { host: String, port: u16 },
    /// Listens for TCP connections; each connection is a peer.
    TcpServer { host: String, port: u16 },
    /// Sends to a UDP server, such as a telemetry bridge, and hears the
    /// vehicles behind it; says hello while it hears nothing.
    UdpClient { host: String, port: u16 },
    /// Sends vehicle traffic to a UDP destination (another program or
    /// daemon); with `read-write`, what comes back reaches the vehicles.
    UdpForward { host: String, port: u16 },
    /// A USB receiver stick on this computer (S173): UXDuck starts a decoder
    /// (readsb or dump1090-fa) on it and reads its SBS-1 output. It carries
    /// traffic, never MAVLink.
    UsbReceiver {},
    /// A simulated vehicle this daemon runs, starting at a place: in a
    /// browser, ArduPilot's WebAssembly build (S20, ADR-0011).
    Simulator {
        vehicle: SimVehicle,
        /// Which autopilot flies it: ArduPilot unless PX4 is asked for.
        #[serde(default, skip_serializing_if = "SimAutopilot::is_ardupilot")]
        autopilot: SimAutopilot,
        latitude_deg: f64,
        longitude_deg: f64,
        /// Ground level at the start, above mean sea level.
        altitude_m: f64,
        heading_deg: f64,
        /// ArduPilot's frame, such as `X` or `quadplane-tilt`; absent for
        /// the vehicle's default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<String>,
        /// Times real time, 1 to 10; absent for 1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        speedup: Option<u8>,
        /// The battery it flies on (FB-317); absent for the one its
        /// parameters give it.
        #[serde(default, skip_serializing_if = "SimBattery::is_parameters")]
        battery: SimBattery,
        /// Starts flying at this height above the ground, holding position,
        /// after a take-off the simulation start runs (S33, ADR-0011 M13);
        /// absent to start on the ground.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        in_air_m: Option<f64>,
        /// Started from this simulation snapshot (S34): its parameters and
        /// mission are written back, and its mode restored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        snapshot_id: Option<String>,
        /// A SITL build of the user's own, instead of the one UXDuck has
        /// for the vehicle. Installed daemons only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binary: Option<String>,
        /// Explicit consent for this own ArduPilot build to listen on the
        /// network when it cannot keep its connections local.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        allow_network: bool,
        /// Forgets the vehicle's stored parameters each time it starts.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wipe: bool,
        /// Sends it its type's example as its mission once it is up (S131),
        /// ready to fly. Off unless asked for: Quick start asks.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        with_mission: bool,
        /// Hears a few simulated aircraft from ArduPilot's ADS-B simulator
        /// (ADR-0034). Off unless asked for: beside real traffic they
        /// would confuse.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        traffic: bool,
        /// Carries a simulated camera, component 100 of the vehicle, which
        /// its autopilot speaks for (ADR-0063 Y2, Y11). Installed daemons
        /// and ArduPilot only.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        camera: bool,
        /// Carries a simulated gimbal, component 154 of the vehicle, which
        /// its autopilot manages (ADR-0063 Y3, Y11). Installed daemons and
        /// ArduPilot only.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        gimbal: bool,
        /// Carries a gimbal that ArduPilot simulates itself, on the
        /// autopilot's serial port 2, in place of UXDuck's simulated
        /// camera and gimbal (ADR-0063 Y4). Installed daemons and ArduPilot
        /// only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ardupilot_gimbal: Option<ArdupilotGimbal>,
        /// What kind of camera and gimbal its simulated payload is
        /// (ADR-0063 Y16). Absent for a camera that takes photos, records,
        /// zooms and focuses, with a gimbal apart from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload_profile: Option<PayloadProfile>,
        /// Which instance it is, for its ports and system id. The daemon
        /// assigns it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        instance: Option<u8>,
    },
}

// The simulator's place is checked finite when the link is added, so no
// link holds a NaN and equality is total.
impl Eq for LinkKind {}

/// What a simulated vehicle is (ADR-0011): the ones ArduPilot's
/// WebAssembly build flies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SimVehicle {
    Plane,
    Multicopter,
    Vtol,
    /// A ground rover: `ArduRover` (S37).
    Rover,
    /// A boat on the water: `ArduRover`'s motorboat.
    Boat,
    /// `ArduSub`'s vectored submarine.
    Submarine,
    /// ArduPilot Blimp: a lighter-than-air vehicle.
    Airship,
    /// A fast jet drone (S143): `ArduPlane`'s `plane-jet` frame with
    /// UXDuck's faster tuning, drawn as the jet model.
    Jet,
}

/// `ArduPlane`'s frame a jet flies (S143): its own physics, a 22 kg jet
/// with a level top speed near 100 m/s.
pub const JET_FRAME: &str = "plane-jet";

/// The autopilot a simulated vehicle runs (S17): ArduPilot, or PX4 with
/// its SIH physics on an installed UXDuck.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SimAutopilot {
    #[default]
    Ardupilot,
    Px4,
}

impl SimAutopilot {
    #[must_use]
    pub fn is_ardupilot(&self) -> bool {
        *self == Self::Ardupilot
    }
}

/// The battery a simulated vehicle flies on (FB-317), set when it starts
/// and changed with `sim/update`. UXDuck writes it to the vehicle's
/// parameters each time the simulation boots: ArduPilot's `SIM_BATT_CAP_AH`
/// (the simulator's battery) and `BATT_CAPACITY` (what the autopilot
/// counts down), PX4's `SIM_BAT_MIN_PCT`. Real vehicles have none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum SimBattery {
    /// The battery its parameters give it, as they are. UXDuck writes
    /// nothing.
    #[default]
    Parameters,
    /// Never runs down, for a vehicle that would fly longer than its
    /// battery: the simulator's battery stays full, and ArduPilot is given
    /// no capacity to count down (`BATT_CAPACITY` 0), so it never reads
    /// empty. PX4's simulated battery stays at 100%.
    Unlimited,
    /// A battery of this many mAh, which ArduPilot's simulator runs down
    /// and the autopilot counts. More than 10 mAh, since ArduPilot counts
    /// 10 mAh or less as no capacity. ArduPilot only: PX4's simulated
    /// battery runs down over a set time (`SIM_BAT_DRAIN`), not by its
    /// capacity.
    Capacity { capacity_mah: u32 },
}

impl SimBattery {
    #[must_use]
    pub fn is_parameters(&self) -> bool {
        *self == Self::Parameters
    }
}

/// A gimbal ArduPilot's simulator plays itself (ADR-0063 Y4), so UXDuck
/// meets a camera and a gimbal an autopilot's own driver speaks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArdupilotGimbal {
    /// A Viewpro gimbal with its camera, on the autopilot's serial driver.
    /// Only the autopilot speaks MAVLink for it.
    Viewpro,
    /// An AVT CM62: a MAVLink gimbal and camera with components of their
    /// own, behind the autopilot.
    AvtCm62,
}

/// What kind of camera and gimbal a simulation's payload is (ADR-0063
/// Y16), so UXDuck meets hardware that can do less, or is put together
/// another way, than the camera and gimbal a simulation carries otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PayloadProfile {
    /// A camera that only sends video: no shutter, modes, lens or card.
    StreamOnly,
    /// A camera that takes photos in its photo mode and records in its
    /// video mode, with no zoom or focus to drive.
    PhotoVideo,
    /// A camera and a gimbal that are one MAVLink component, which
    /// manages its gimbal itself. The autopilot has no mount.
    Integrated,
    /// Such a unit with a thermal sensor beside its daylight one, which
    /// tracks a point or a box in its picture (ADR-0063 Y5).
    ThermalTracking,
}

impl PayloadProfile {
    /// Whether the camera and the gimbal are one MAVLink component that
    /// manages its own gimbal.
    #[must_use]
    pub fn integrated(self) -> bool {
        matches!(self, Self::Integrated | Self::ThermalTracking)
    }
}

/// What can go wrong with a simulation's camera or gimbal when it is
/// asked to (ADR-0063 Y16).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SimFaultKind {
    /// The camera stops talking: no heartbeats and no answers.
    CameraSilent,
    /// The gimbal stops talking: no heartbeats, no attitude, no answers.
    GimbalSilent,
    /// The camera's card is full.
    CardFull,
    /// One command is answered `MAV_RESULT_DENIED`.
    CommandRefused,
    /// One command is answered `MAV_RESULT_IN_PROGRESS` for a while
    /// before its result.
    CommandInProgress,
    /// The gimbal reports that its motors have failed, and does not move.
    GimbalError,
    /// The autopilot has the gimbal: it is in primary control.
    AutopilotHolds,
}

impl SimFaultKind {
    pub const ALL: [Self; 7] = [
        Self::CameraSilent,
        Self::GimbalSilent,
        Self::CardFull,
        Self::CommandRefused,
        Self::CommandInProgress,
        Self::GimbalError,
        Self::AutopilotHolds,
    ];

    /// Whether the fault is about one command, which it then names.
    #[must_use]
    pub fn names_a_command(self) -> bool {
        matches!(self, Self::CommandRefused | Self::CommandInProgress)
    }
}

/// A fault that is on in a simulation's camera or gimbal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SimFault {
    pub kind: SimFaultKind,
    /// The `MAV_CMD` a fault about one command is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<u16>,
}

impl LinkKind {
    /// A forward carries vehicle traffic out; the others hear vehicles.
    #[must_use]
    pub fn is_forward(&self) -> bool {
        matches!(self, Self::UdpForward { .. })
    }

    /// A simulated vehicle's link: what it carries stays where it ran.
    #[must_use]
    pub fn is_simulator(&self) -> bool {
        matches!(self, Self::Simulator { .. })
    }
}

impl LinkStatus {
    /// Off on purpose: by the user, by loop detection, or a simulation not
    /// started again. A late report from the data plane does not turn such a
    /// link on, and a restart does not open a link the user turned off.
    #[must_use]
    pub fn is_off(self) -> bool {
        matches!(
            self,
            Self::Disabled | Self::DisabledByLoopDetection | Self::Stopped
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkPolicy {
    Read,
    #[default]
    ReadWrite,
}

/// How components on the link group into vehicles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Topology {
    /// `single` while one autopilot has been seen, `multi` after a second.
    #[default]
    Auto,
    Single,
    Multi,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkStatus {
    #[default]
    Configured,
    Up,
    Down,
    PortInUse,
    /// A forward whose frames came back: off until the user turns it on again.
    DisabledByLoopDetection,
    /// Turned off by the user (`link/disable`): kept, not opened, until
    /// `link/enable`. Its settings can still be changed.
    Disabled,
    /// A simulation from an earlier run of UXDuck, kept with its vehicle
    /// and not started until `sim/restart` (maintainer, 2026-10-10: a start
    /// costs time and the computer's resources, so it is offered, not done).
    Stopped,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent flags a link keeps, each with its own meaning"
)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Link {
    pub id: String,
    pub name: String,
    pub kind: LinkKind,
    pub policy: LinkPolicy,
    pub topology: Topology,
    pub status: LinkStatus,
    /// Why it is down or refused, such as the bind error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// What the operating system said when it failed, which
    /// `status_detail` puts in plain words (FB-267).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_error: Option<crate::domain::link_failure::LinkFailure>,
    /// Since when it has been down without coming up, on the engine's
    /// monotonic clock, in this run of the daemon only (FB-267).
    #[serde(skip)]
    pub down_since_monotonic_us: Option<u64>,
    /// A vehicle link that has stayed down for a while without reaching a
    /// vehicle in this run of the daemon, so its address may be one the
    /// vehicle no longer uses (FB-267).
    #[serde(skip)]
    pub keeps_failing: bool,
    /// For a forward: the VIDs whose traffic it carries; empty for all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vehicle_filter: Vec<String>,
    /// For a forward a simulation start made (S102): the simulator link
    /// whose traffic alone it carries, and with which it is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_link: Option<String>,
    /// Keeps the daemon running when the last window closes (ADR-0001
    /// shutdown policy).
    #[serde(default)]
    pub keep_alive: bool,
    /// MAVLink, or traffic from a receiver (S172).
    #[serde(default, skip_serializing_if = "LinkCarries::is_mavlink")]
    pub carries: LinkCarries,
    /// A simulated vehicle started in the air: how its take-off is going.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<Launch>,
    /// A simulated vehicle frozen where it is (`sim/pause`): its simulator
    /// runs no time until it resumes. Never set for a real vehicle.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Where a simulated vehicle touched the 3D scenery and was paused
    /// (`sim/crash`). Once it resumes, contact within [`SCENERY_CLEAR_M`]
    /// of it is not reported, until the vehicle has flown clear of it.
    /// Never set for a real vehicle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenery_hit: Option<SceneryHit>,
    /// MAVLink 2 signing (ADR-0004 G1, G2): which key the link signs with,
    /// never the key, which the credential store keeps. Never synced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing: Option<LinkSigning>,
    /// What its vehicles' frames say of signing (ADR-0004 G4), since the
    /// link was last up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing_seen: Option<SigningSeen>,
    /// The faults that are on in a simulated vehicle's camera and gimbal
    /// (`sim/fault`, ADR-0063 Y16), one of each kind at most. They last
    /// until they are switched off or the simulation stops. Never set for
    /// a real vehicle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub faults: Vec<SimFault>,
    /// What a simulated vehicle's battery parameters were before UXDuck
    /// first gave it another battery (FB-317), by name, so choosing its own
    /// battery again puts them back. Its simulator keeps what it was given
    /// across Start again, so this is kept with the link. Never set for a
    /// real vehicle.
    #[serde(default, skip_serializing_if = "ParameterValues::is_empty")]
    pub battery_before: ParameterValues,
    /// Added on this computer from the person's account (FB-318), so it is
    /// another computer's, and removing it here leaves the account alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_account: bool,
    pub created_at_us: u64,
    pub version: u64,
}

/// Parameter values by name, as a vehicle reported them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ParameterValues(pub std::collections::BTreeMap<String, f64>);

// Only finite values are kept, so equality is total.
impl Eq for ParameterValues {}

impl ParameterValues {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The key a link signs with, told apart without showing it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkSigning {
    /// The first 8 hexadecimal digits of the key's SHA-256.
    pub fingerprint: String,
    pub set_at_us: u64,
}

/// What a link's vehicles' frames say of signing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SigningSeen {
    Unsigned,
    /// Signed with the link's key.
    ThisKey,
    /// Signed with another key, or signed while the link has none.
    OtherKey,
}

/// The credential store's name for a link's signing key (ADR-0004 G2).
#[must_use]
pub fn signing_credential(link_id: &str) -> String {
    format!("mavlink-signing:{link_id}")
}

/// How far from a scenery hit, in metres across the ground, the vehicle
/// must go before contact counts again: past a wrong building, bridge or
/// patch of terrain, since contact found there may be the scenery's fault.
pub const SCENERY_CLEAR_M: f64 = 100.0;

/// Where on the ground a simulated vehicle touched the 3D scenery, in
/// degrees times 10⁷ (MAVLink's units), so a link stays comparable.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneryHit {
    pub latitude_e7: i32,
    pub longitude_e7: i32,
}

/// What a link's bytes are (S172, ADR-0034): MAVLink from vehicles, or
/// traffic from a receiver on the ground. A traffic link is read-only and
/// a traffic source of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkCarries {
    #[default]
    Mavlink,
    /// SBS-1 (`BaseStation`) text, as readsb serves on TCP 30003.
    Sbs,
    /// GDL90, as Stratux broadcasts on UDP 4000.
    Gdl90,
}

impl LinkCarries {
    #[must_use]
    pub fn is_mavlink(&self) -> bool {
        *self == Self::Mavlink
    }
}

/// Simulation preparation, take-off (S33), or snapshot restoration (S34).
/// Its commands are the simulation start's, not a person's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Launch {
    pub stage: LaunchStage,
    /// Preparation status, or why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LaunchStage {
    /// Preparing a submarine or putting a snapshot's parameters and
    /// mission back (S34).
    Restoring,
    /// Getting the vehicle into the air.
    Climbing,
    /// Flying and holding; handed over.
    Flying,
    /// It stayed on the ground (or holds where it got to).
    Failed,
}
