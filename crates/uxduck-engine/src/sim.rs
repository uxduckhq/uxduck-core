//! Simulated vehicles (ADR-0011): `simulator` links, which the installed
//! daemon runs from a SITL build (S17) and a browser from ArduPilot's
//! WebAssembly build (S20). A simulated vehicle is its link: starting one
//! adds the link. Stop keeps it for this session; a new session forgets it
//! unless the person opted to recreate running simulations.

use serde_json::{Value, json};
use uxduck_contracts::dto::initialize::RunsIn;
use uxduck_contracts::dto::link::{IdParams, Link as LinkDto, LinkAddParams};
use uxduck_contracts::dto::parameter::WriteStatus;
use uxduck_contracts::dto::sim::{
    SimBinariesResult, SimBuildParams, SimCrashParams, SimForward, SimPauseParams,
    SimPicturesResult, SimStartParams, SimUpdateParams,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::Capability;
use uxduck_core::domain::command::{Command, Receipt, ReceiptStatus};
use uxduck_core::domain::history::Author;
use uxduck_core::domain::link::{
    JET_FRAME, LaunchStage, Link, LinkKind, LinkStatus, PayloadProfile, SCENERY_CLEAR_M,
    SimAutopilot, SimBattery, SimVehicle,
};
use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};
use uxduck_core::domain::parameter::{ParamKind, TransferStatus, parameter_id, same_value};
use uxduck_core::domain::vehicle::{Presence, Vehicle};
use uxduck_core::events::{Actor, Change};

use crate::commands::Raise;
use crate::rpc::handlers::to_value;
use crate::vehicles::data_plane;
use crate::{ConnectionId, Engine, NO_CONNECTION};

/// Simulated vehicles one installed daemon runs at once. Each is a whole
/// autopilot; the instance also sets its ports (5760 + 10 per instance).
pub const MAX_INSTANCES: u8 = 32;

/// How many times faster than real time a simulation runs at most.
/// ArduPilot's simulator can't keep up any faster: at 10× it already fell
/// behind through a take-off (S33, so the take-off runs at 9×), and its
/// climbs and controls glitch there (FB-121, UXD-109).
pub const MAX_SPEEDUP: u8 = 10;

/// ArduPilot counts a battery capacity of this many mAh or less as none
/// (`AP_BattMonitor_Backend::capacity_remaining_pct`), so it would never
/// say how much is left.
const MIN_CAPACITY_MAH: u32 = 10;

/// The largest simulated battery, in mAh: 2^24. MAVLink's `PARAM_SET`
/// carries every value as a 32-bit float, which holds each whole number
/// only up to 2^24, so a larger capacity would reach the autopilot changed.
const MAX_CAPACITY_MAH: u32 = 16_777_216;

/// ArduPilot's simulated battery capacity, in Ah (FB-317). Only ArduPilot's
/// simulator (SITL) has `SIM_` parameters, never a real ArduPilot, so it is
/// what tells a simulator UXDuck didn't start from a real vehicle (FB-343).
/// A change to it starts the simulator's battery full again: SITL compares
/// it with its battery's capacity on each step and sets the charge afresh
/// when they differ (`SITL::Battery::maybe_reset`, `Frame::current_and_voltage`
/// in ArduPilot 4.7).
const SIM_BATTERY: &str = "SIM_BATT_CAP_AH";

/// Why a refill writes to the vehicle, in its parameter history.
const REFILLING: &str = "refilling the simulated battery";

/// Why `SIM_BATT_CAP_AH` is written back unchanged, in its parameter history.
const CONFIRMING: &str = "confirming it is ArduPilot's simulator";

/// How long after a refill fills the simulator's battery its voltage has
/// to read above the autopilot's failsafe voltages before the autopilot is
/// told the battery is full (FB-343). ArduPilot reads its battery ten times
/// a second, so by then it has read the filled battery many times over: a
/// voltage still low then didn't come back.
const REFILL_VOLTAGE_WAIT_US: u64 = 2_000_000;

/// How long a confirmation that a vehicle is ArduPilot's simulator, or a
/// step of a refill, waits for its write to end (FB-343): well past a
/// parameter write's own retries (three tries of 1.5 s), so it only ends
/// one whose write was replaced or lost, which would otherwise hold the
/// vehicle's battery forever.
const SIM_WRITE_EXPIRY_US: u64 = 30_000_000;

/// The heights a simulated vehicle may start in the air at (S33), in metres
/// above the ground.
pub const MIN_IN_AIR_M: f64 = 10.0;
pub const MAX_IN_AIR_M: f64 = 500.0;

/// `ArduPlane` frames the take-off cannot fly (docs/simulation-frames.md): a
/// glider has no motor, the stratospheric blimp floats, and a petrol
/// engine waits to be started. Each stays on the ground until 2 minutes
/// later "it did not climb" (2026-10-18).
pub const GROUND_ONLY: [&str; 3] = ["glider", "stratoblimp", "plane-ice"];

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::InvalidValue, message)
}

/// Whether a vehicle can start in the air at a height: one that flies, on a
/// frame the take-off can fly.
fn check_in_air(vehicle: SimVehicle, frame: Option<&str>, height_m: f64) -> Result<(), ApiError> {
    if matches!(
        vehicle,
        SimVehicle::Rover | SimVehicle::Boat | SimVehicle::Submarine | SimVehicle::Airship
    ) {
        return Err(invalid(
            "this vehicle starts at its selected location. Automatic take-off is unavailable",
        ));
    }
    if let Some(frame) = frame.filter(|f| GROUND_ONLY.contains(f)) {
        return Err(invalid(format!(
            "{frame} cannot take off by itself. Start it on the ground"
        )));
    }
    if !(MIN_IN_AIR_M..=MAX_IN_AIR_M).contains(&height_m) {
        return Err(invalid(format!(
            "a vehicle starts in the air at {MIN_IN_AIR_M} to {MAX_IN_AIR_M} m"
        )));
    }
    Ok(())
}

/// A simulated camera and gimbal (ADR-0063 Y3, Y9): where UXDuck is
/// installed, with ArduPilot, whose defaults tell it of them, and with
/// PX4, whose parameters tell it of the gimbal (S413). An ArduPilot told
/// of a gimbal that nothing plays would not arm. A gimbal ArduPilot
/// simulates itself (Y4) runs in the same places, and never beside
/// UXDuck's own: each wants the autopilot's first mount and first camera.
/// A kind of camera and gimbal (Y16) is a kind of UXDuck's own, so it
/// needs them, and has been run with ArduPilot only.
fn check_payload(runs_in: RunsIn, kind: &LinkKind) -> Result<(), ApiError> {
    let LinkKind::Simulator {
        vehicle,
        autopilot,
        camera,
        gimbal,
        ardupilot_gimbal,
        payload_profile,
        ..
    } = kind
    else {
        return Ok(());
    };
    if let Some(profile) = payload_profile {
        if ardupilot_gimbal.is_some() {
            return Err(invalid(
                "A kind of camera and gimbal is a kind of UXDuck's simulated camera and gimbal. ArduPilot's own simulated gimbal is what it is. Choose one or the other",
            ));
        }
        match profile {
            PayloadProfile::Integrated if !(*camera && *gimbal) => {
                return Err(invalid(
                    "The integrated kind is a camera and a gimbal in one. Add the simulated camera and the simulated gimbal",
                ));
            }
            PayloadProfile::ThermalTracking if !(*camera && *gimbal) => {
                return Err(invalid(
                    "The thermal and tracking kind is a camera and a gimbal in one. Add the simulated camera and the simulated gimbal",
                ));
            }
            PayloadProfile::StreamOnly | PayloadProfile::PhotoVideo if !*camera => {
                return Err(invalid(
                    "This kind of camera is a kind of the simulated camera. Add the simulated camera",
                ));
            }
            _ => {}
        }
    }
    if !(*camera || *gimbal || ardupilot_gimbal.is_some()) {
        return Ok(());
    }
    if ardupilot_gimbal.is_some() && (*camera || *gimbal) {
        return Err(invalid(
            "ArduPilot's own simulated gimbal takes the autopilot's first mount and first camera, and so do UXDuck's simulated camera and gimbal. Choose one or the other",
        ));
    }
    if runs_in == RunsIn::Browser {
        return Err(invalid(
            "UXDuck Web simulates no camera or gimbal. UXDuck Desktop does",
        ));
    }
    if *autopilot != SimAutopilot::Ardupilot {
        if ardupilot_gimbal.is_some() {
            return Err(invalid(
                "ArduPilot's own simulated gimbals come with ArduPilot. PX4 has none",
            ));
        }
        // Each kind is what an ArduPilot is told of and leaves alone (Y16).
        // None has been run with PX4.
        if payload_profile.is_some() {
            return Err(invalid(
                "The other kinds of simulated camera and gimbal come with ArduPilot. PX4 carries the full camera and the separate gimbal",
            ));
        }
        return Ok(());
    }
    // ArduPilot's Blimp has no mount or camera library (S403, on its build:
    // no `MNT1_TYPE`, no `CAM1_TYPE`, and it refuses the gimbal manager's
    // commands).
    if *vehicle == SimVehicle::Airship {
        return Err(invalid("ArduPilot's Blimp has no camera or gimbal"));
    }
    // ArduPilot's simulated boat runs no simulated device on a serial port:
    // `SIM_Sailboat`, which its motorboat is too, never calls
    // `update_external_payload` (ArduPilot `d5420ff97c84`, and run on the
    // motorboat and the sailboat, S409). The autopilot would be told of a
    // mount it cannot find, and would not arm.
    if ardupilot_gimbal.is_some() && *vehicle == SimVehicle::Boat {
        return Err(invalid(
            "ArduPilot's own simulated gimbals do not run on its simulated boat",
        ));
    }
    Ok(())
}

/// Checks a new simulator link against the host and the others. Returns
/// its default name.
pub(crate) fn check(engine: &Engine, links: &[&Link], kind: &LinkKind) -> Result<String, ApiError> {
    let LinkKind::Simulator {
        vehicle,
        autopilot,
        latitude_deg,
        longitude_deg,
        altitude_m,
        heading_deg,
        frame,
        speedup,
        battery,
        in_air_m,
        binary,
        allow_network,
        ..
    } = kind
    else {
        return Err(invalid("not a simulated vehicle"));
    };
    let capabilities = &engine.config.capabilities;
    if !capabilities.simulator {
        return Err(invalid("this UXDuck does not run simulated vehicles"));
    }
    if *allow_network
        && (capabilities.runs_in != RunsIn::Installed
            || *autopilot != SimAutopilot::Ardupilot
            || binary.is_none())
    {
        return Err(invalid(
            "Network access can only be allowed for an own ArduPilot build on this computer",
        ));
    }
    let placed = latitude_deg.abs() <= 90.0
        && longitude_deg.abs() <= 180.0
        && altitude_m.is_finite()
        && heading_deg.is_finite();
    if !placed {
        return Err(invalid("a simulated vehicle needs a place on the map"));
    }
    check_speedup(*autopilot == SimAutopilot::Px4, *speedup)?;
    check_battery(*autopilot, *battery)?;
    if let Some(height_m) = in_air_m {
        check_in_air(*vehicle, frame.as_deref(), *height_m)?;
    }
    if *autopilot == SimAutopilot::Px4 {
        if capabilities.runs_in == RunsIn::Browser {
            return Err(invalid(
                "UXDuck Web runs ArduPilot only. PX4 runs in UXDuck Desktop",
            ));
        }
        if matches!(
            vehicle,
            SimVehicle::Boat | SimVehicle::Submarine | SimVehicle::Airship | SimVehicle::Jet
        ) {
            return Err(invalid(
                "PX4 runs a multicopter, plane, VTOL or rover here: not a boat, submarine, blimp or jet",
            ));
        }
    }
    check_payload(capabilities.runs_in, kind)?;
    // The jet is ArduPlane's jet frame and its tuning (S143): another
    // frame would fly as something else under the jet's name and model.
    if *vehicle == SimVehicle::Jet && frame.as_deref().is_some_and(|f| f != JET_FRAME) {
        return Err(invalid(format!("a jet flies the {JET_FRAME} frame")));
    }
    // Frame names are the build's own, such as `+`, `octa-quad` or
    // `X:@ROMFS/models/Callisto.json`: short, with no spaces. After a `:`
    // comes the physics model it flies, which may be a file of the
    // person's own anywhere on this computer, as `X:/path/my quad.json`.
    let frame_ok = frame.as_deref().is_none_or(|f| {
        let (name, model) = f.split_once(':').map_or((f, None), |(n, m)| (n, Some(m)));
        !name.is_empty()
            && name.len() <= 100
            && !name.contains(char::is_whitespace)
            && model.is_none_or(|model| !model.trim().is_empty())
    });
    if !frame_ok {
        return Err(invalid("a frame is one of the build's frame names"));
    }
    let simulators = links.iter().filter(|l| l.kind.is_simulator()).count();
    if capabilities.runs_in == RunsIn::Browser {
        if binary.is_some() {
            return Err(invalid("a browser runs only its own simulator"));
        }
    } else {
        if binary.as_deref().is_some_and(|b| b.trim().is_empty()) {
            return Err(invalid("a SITL build needs its path"));
        }
        if simulators >= usize::from(MAX_INSTANCES) {
            return Err(invalid(format!(
                "UXDuck keeps {MAX_INSTANCES} simulated vehicles at most, stopped ones too. Delete one first"
            )));
        }
        // Its link would only go down for want of a build (FB-179).
        engine.system.sim_build_ready(kind).map_err(invalid)?;
    }
    Ok(match vehicle {
        SimVehicle::Plane => "Simulated plane",
        SimVehicle::Multicopter => "Simulated multicopter",
        SimVehicle::Vtol => "Simulated VTOL",
        SimVehicle::Rover => "Simulated rover",
        SimVehicle::Boat => "Simulated boat",
        SimVehicle::Submarine => "Simulated submarine",
        SimVehicle::Airship => "Simulated blimp",
        SimVehicle::Jet => "Simulated jet",
    }
    .to_owned())
}

/// A speed-up from 1 to `MAX_SPEEDUP` times real time.
fn check_speedup(px4: bool, speedup: Option<u8>) -> Result<(), ApiError> {
    if speedup.is_some_and(|s| !(1..=MAX_SPEEDUP).contains(&s)) {
        return Err(invalid(if px4 {
            format!(
                "the speed is from 1 to {MAX_SPEEDUP} times real time. PX4's simulator is held to the same speeds as ArduPilot's"
            )
        } else {
            format!(
                "the speed is from 1 to {MAX_SPEEDUP} times real time. ArduPilot's simulator can't keep up any faster"
            )
        }));
    }
    Ok(())
}

/// A battery the simulator can give the vehicle (FB-317). A capacity is
/// ArduPilot's alone, since PX4's simulated battery runs down over a set
/// time (`SIM_BAT_DRAIN`), and is held in its `BATT_CAPACITY`, a 32-bit
/// whole number of mAh.
fn check_battery(autopilot: SimAutopilot, battery: SimBattery) -> Result<(), ApiError> {
    let SimBattery::Capacity { capacity_mah } = battery else {
        return Ok(());
    };
    if autopilot == SimAutopilot::Px4 {
        return Err(invalid(
            "PX4's simulated battery runs down over a set time, not by its capacity. Choose Unlimited or its own battery",
        ));
    }
    if capacity_mah <= MIN_CAPACITY_MAH {
        return Err(invalid(format!(
            "ArduPilot counts a battery of {MIN_CAPACITY_MAH} mAh or less as having no capacity. Choose more than {MIN_CAPACITY_MAH} mAh"
        )));
    }
    if capacity_mah > MAX_CAPACITY_MAH {
        return Err(invalid(
            "MAVLink carries a parameter as a 32-bit float, which holds a capacity exactly only up to 16,777,216 mAh. Choose 16,777,216 mAh or less",
        ));
    }
    Ok(())
}

/// The parameters that give a simulated vehicle its battery (FB-317), with
/// their values: ArduPilot's simulator battery in Ah (0 never runs down)
/// and the capacity the autopilot counts down in mAh (0 counts none), or
/// the lowest charge PX4's simulated battery falls to. None for the
/// battery its parameters give it.
pub(crate) fn battery_parameters(px4: bool, battery: SimBattery) -> Vec<(&'static str, f64)> {
    match (px4, battery) {
        (_, SimBattery::Parameters) | (true, SimBattery::Capacity { .. }) => Vec::new(),
        (false, SimBattery::Unlimited) => vec![("SIM_BATT_CAP_AH", 0.0), ("BATT_CAPACITY", 0.0)],
        (false, SimBattery::Capacity { capacity_mah }) => vec![
            ("SIM_BATT_CAP_AH", f64::from(capacity_mah) / 1000.0),
            ("BATT_CAPACITY", f64::from(capacity_mah)),
        ],
        (true, SimBattery::Unlimited) => vec![("SIM_BAT_MIN_PCT", 100.0)],
    }
}

/// Gives a new simulator the lowest instance that is free in its own
/// state; an installed daemon's must also have ports this computer can open
/// (S71), so several run beside each other and beside other programs'
/// simulators. Browser instances use the MAVLink identity space, excluding
/// the ground station, without the installed daemon's TCP port range.
pub(crate) fn assign_instance(engine: &Engine, kind: LinkKind) -> Result<LinkKind, ApiError> {
    let LinkKind::Simulator {
        vehicle,
        autopilot,
        latitude_deg,
        longitude_deg,
        altitude_m,
        heading_deg,
        frame,
        speedup,
        battery,
        in_air_m,
        snapshot_id,
        binary,
        allow_network,
        wipe,
        with_mission,
        traffic,
        camera,
        gimbal,
        ardupilot_gimbal,
        payload_profile,
        ..
    } = kind
    else {
        return Ok(kind);
    };
    let installed = engine.config.capabilities.runs_in == RunsIn::Installed;
    let taken: Vec<u8> = engine
        .state
        .links
        .values()
        .filter_map(|l| match l.kind {
            LinkKind::Simulator { instance, .. } => instance,
            _ => None,
        })
        .collect();
    let available = if installed { MAX_INSTANCES } else { u8::MAX };
    let instance = Some(
        (0..available)
            .find(|i| {
                !taken.contains(i)
                    && if installed {
                        engine.system.sim_instance_free(*i)
                    } else {
                        i + 1 != engine.state.settings.gcs_system_id
                    }
            })
            .ok_or_else(|| {
                invalid(if installed {
                    "No simulator ports are available. Delete a simulation or free its ports first"
                } else {
                    "No MAVLink vehicle IDs are available. Delete a simulation first"
                })
            })?,
    );
    Ok(LinkKind::Simulator {
        vehicle,
        autopilot,
        latitude_deg,
        longitude_deg,
        altitude_m,
        heading_deg,
        frame,
        speedup,
        battery,
        in_air_m,
        snapshot_id,
        binary,
        allow_network,
        wipe,
        with_mission,
        traffic,
        camera,
        gimbal,
        ardupilot_gimbal,
        payload_profile,
        instance,
    })
}

#[allow(clippy::too_many_lines, reason = "one arm per simulation request")]
pub(crate) fn handle(
    engine: &mut Engine,
    connection: ConnectionId,
    request: ClientRequest,
    granted: &[Capability],
) -> Result<Value, ApiError> {
    let require = |capability: Capability| {
        if granted.contains(&capability) {
            Ok(())
        } else {
            Err(ApiError::new(
                ErrorKind::CapabilityDenied,
                capability.denied_message(),
            ))
        }
    };
    match request {
        ClientRequest::SimStart(mut params) => {
            require(Capability::Config)?;
            let forward = params.forward.take();
            let link = start_link(engine, connection, add_params(params), forward)?;
            to_value(&link)
        }
        ClientRequest::SimStop(IdParams { id }) => {
            require(Capability::Config)?;
            stop(engine, connection, &id)
        }
        ClientRequest::SimRestart(IdParams { id }) => {
            require(Capability::Config)?;
            restart(engine, connection, &id)
        }
        ClientRequest::SimPause(SimPauseParams { id, paused }) => {
            require(Capability::Control)?;
            pause(engine, connection, &id, paused)
        }
        ClientRequest::SimCrash(params) => {
            require(Capability::Control)?;
            crash(engine, connection, params)
        }
        ClientRequest::SimUpdate(params) => {
            require(Capability::Control)?;
            update(engine, connection, &params)
        }
        ClientRequest::SimBinaries(_) => {
            require(Capability::Read)?;
            to_value(&SimBinariesResult {
                binaries: engine.system.sim_binaries(),
            })
        }
        ClientRequest::SimFrames(params) => {
            require(if params.refresh {
                Capability::Config
            } else {
                Capability::Read
            })?;
            to_value(&engine.system.sim_frames(&params).map_err(invalid)?)
        }
        ClientRequest::SimInspect(params) => {
            require(Capability::Read)?;
            to_value(&engine.system.sim_inspect(&params.path).map_err(invalid)?)
        }
        ClientRequest::SimInspectModel(params) => {
            require(Capability::Read)?;
            if !engine
                .state
                .settings
                .physics_models
                .iter()
                .any(|model| model.path == params.path)
            {
                return Err(invalid("This physics model is not in your saved models"));
            }
            to_value(
                &engine
                    .system
                    .sim_inspect_model(&params.path)
                    .map_err(invalid)?,
            )
        }
        ClientRequest::SimOwnBuild(params) => {
            require(Capability::Read)?;
            to_value(&engine.system.sim_own_build(&params).map_err(invalid)?)
        }
        ClientRequest::SimCatalogue(params) => {
            require(Capability::Read)?;
            to_value(&engine.system.sim_catalogue(params.refresh))
        }
        ClientRequest::SimDownload(SimBuildParams { id }) => {
            require(Capability::Config)?;
            engine.system.sim_download(&id).map_err(invalid)?;
            Ok(json!({}))
        }
        ClientRequest::SimDelete(SimBuildParams { id }) => {
            require(Capability::Config)?;
            engine.system.sim_delete(&id).map_err(invalid)?;
            Ok(json!({}))
        }
        ClientRequest::SimFault(params) => {
            require(Capability::Control)?;
            crate::sim_faults::switch(engine, connection, &params)
        }
        ClientRequest::SimFaults(IdParams { id }) => {
            require(Capability::Read)?;
            to_value(&crate::sim_faults::list(engine, &id)?)
        }
        ClientRequest::SimPictures(_) => {
            require(Capability::Read)?;
            let token = format!("sp{}", &engine.random.token()[..32]);
            engine.system.sim_pictures(&token).map_err(invalid)?;
            to_value(&SimPicturesResult {
                path: format!("/sim-camera?token={token}"),
            })
        }
        _ => Err(ApiError::new(ErrorKind::Internal, "not a sim method")),
    }
}

/// Adds a simulated vehicle's link and, when asked, a forward of its
/// traffic to another program (S102), such as another ground station to
/// test. The forward is checked first, so a refused one starts nothing; it
/// carries only this vehicle's link, both ways unless `read`, and is
/// removed with it.
pub(crate) fn start_link(
    engine: &mut Engine,
    connection: ConnectionId,
    add: LinkAddParams,
    forward: Option<SimForward>,
) -> Result<LinkDto, ApiError> {
    let forward = forward.map(|SimForward { host, port, policy }| LinkAddParams {
        name: None,
        kind: uxduck_contracts::dto::link::LinkKind::UdpForward {
            host: host.trim().to_owned(),
            port,
        },
        policy,
        topology: None,
        vehicle_filter: Vec::new(),
        from_link: None,
        keep_alive: false,
        carries: uxduck_contracts::dto::link::LinkCarries::Mavlink,
        for_vehicle: None,
        reuse: false,
        enable: false,
    });
    if let Some(forward) = &forward {
        if engine.config.capabilities.runs_in == RunsIn::Browser {
            return Err(invalid(
                "sending a simulated vehicle to other programs needs UXDuck Desktop",
            ));
        }
        crate::rpc::vehicles::check_kind(engine, &forward.kind.clone().into(), None)?;
        crate::forwarding::check_new_simulation(engine, &forward.kind.clone().into())?;
    }
    let actor = engine.actor(connection);
    let link = crate::rpc::vehicles::create_link(engine, actor.clone(), add)?;
    if let Some(mut forward) = forward {
        if let uxduck_contracts::dto::link::LinkKind::UdpForward { host, port } = &forward.kind {
            forward.name = Some(format!("{} to {host}:{port}", link.name));
        }
        let made =
            crate::rpc::vehicles::create_link_from(engine, actor, forward, Some(link.id.clone()));
        if let Err(error) = made {
            crate::rpc::vehicles::remove_link(engine, connection, &link.id)?;
            return Err(error);
        }
    }
    Ok(engine.state.links.get(&link.id).map_or(link, LinkDto::from))
}

/// Starts a simulated vehicle again from where it started (maintainer,
/// 2026-10-07: a beginner who crashes one needs a way back). The link is
/// closed and opened again with the same kind, so the simulator starts
/// afresh at the link's place, height and speed, while the vehicle keeps
/// its link, instance and so its identity: its name, history and the tabs
/// pinned to it. Its vehicles go offline first, as on a daemon start, so
/// the take-off waits for the new simulator instead of talking to the one
/// that is stopping.
/// `sim/stop` (S264): its simulator ends and its flight with it, but the
/// simulation stays, Stopped, with its vehicle offline under its name, its
/// history, tabs and last position, until it is started again or deleted
/// (`link/remove`). Hiding it as well is `vehicle/hide`, a person's alone.
/// Stopping a stopped one only makes sure its vehicle is offline and
/// disarmed, as when the daemon starts.
pub(crate) fn stop(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    let Some(mut link) = engine
        .state
        .links
        .get(id)
        .filter(|l| l.kind.is_simulator())
        .cloned()
    else {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {id}"),
        ));
    };
    let running = link.status != LinkStatus::Stopped;
    if running {
        engine.give_up_practice_on(id, connection);
        engine.links.close(id);
        // Its flight ends there: the vehicle is gone, not out of contact (#283).
        engine.end_flights_on_simulation(id);
        engine.forget_flights_on(id);
        engine.drop_launch(id);
        engine.drop_plan_run(id);
        engine.resolve(&format!("link-loop:{id}"));
    }
    // A stopped simulator cannot remain armed: nothing would be mistaken
    // for disconnected armed hardware.
    let on_link: Vec<_> = engine
        .state
        .vehicles
        .values()
        .filter(|v| v.link_id == id && (v.armed || v.presence != Presence::Offline))
        .cloned()
        .collect();
    for mut vehicle in on_link {
        vehicle.armed = false;
        vehicle.presence = Presence::Offline;
        vehicle.version += 1;
        engine.commit(connection, Change::VehicleUpserted { vehicle });
    }
    if !running {
        return Ok(json!({}));
    }
    link.status = LinkStatus::Stopped;
    link.status_detail = None;
    link.status_error = None;
    link.down_since_monotonic_us = None;
    link.keeps_failing = false;
    link.launch = None;
    link.paused = false;
    link.scenery_hit = None;
    // Its camera and gimbal went with it, faults and all (ADR-0063 Y16).
    link.faults.clear();
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link });
    engine.refresh_wake_lock();
    Ok(json!({}))
}

/// A simulation belongs to one daemon session unless explicitly recreated.
/// Retire its live records without Delete's history erasure. Snapshots and
/// recorded flights remain independently available.
pub(crate) fn forget_previous(engine: &mut Engine, id: &str) -> Result<Value, ApiError> {
    stop(engine, NO_CONNECTION, id)?;
    let vehicles: Vec<_> = engine
        .state
        .vehicles
        .values()
        .filter(|vehicle| vehicle.link_id == id)
        .map(|vehicle| vehicle.id.clone())
        .collect();
    for id in vehicles {
        engine.commit(NO_CONNECTION, Change::VehicleRemoved { id });
    }
    crate::rpc::vehicles::remove_link(engine, NO_CONNECTION, id)
}

pub(crate) fn restart(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    let Some(mut link) = engine.state.links.get(id).cloned() else {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {id}"),
        ));
    };
    if !link.kind.is_simulator() {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {id}"),
        ));
    }
    // "Start again" gives up an attempt at practice on it (S100).
    engine.give_up_practice_on(id, connection);
    engine.end_flights_on_simulation(id);
    engine.pause_controllers_for_restart(id);
    engine.links.close(id);
    engine.drop_launch(id);
    engine.drop_plan_run(id);
    crate::rpc::vehicles::vehicles_offline(engine, connection, id);
    engine.forget_flights_on(id);
    link.status = LinkStatus::Configured;
    link.status_detail = None;
    link.status_error = None;
    link.down_since_monotonic_us = None;
    link.keeps_failing = false;
    link.launch = None;
    // A new simulator starts running, whatever the last one was doing,
    // with a camera and a gimbal that have nothing wrong with them.
    link.paused = false;
    link.faults.clear();
    link.scenery_hit = None;
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    engine.links.open(&link);
    engine.begin_launch(id);
    let link = engine.state.links.get(id).unwrap_or(&link);
    to_value(&uxduck_contracts::dto::link::Link::from(link))
}

/// Pauses a simulated vehicle where it is, or resumes it (maintainer,
/// 2026-10-19: real vehicles cannot pause, but a simulation can). Its
/// simulator runs no time while paused: it does not move, its failsafes do
/// not count down, and UXDuck neither expects to hear from it nor sends it
/// anything; commands and changes to it are refused until it resumes. Only
/// a running simulation pauses: a start in the air finishes its take-off
/// first, and a practice exercise is flown through without one. PX4's SIH
/// steps its own clock, so it stops with the process as ArduPilot's does.
pub(crate) fn pause(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
    paused: bool,
) -> Result<Value, ApiError> {
    let Some(mut link) = engine.state.links.get(id).cloned() else {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {id}"),
        ));
    };
    if !link.kind.is_simulator() {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {id}"),
        ));
    }
    if link.paused == paused {
        return to_value(&LinkDto::from(&link));
    }
    if paused {
        // A practice exercise is judged on UXDuck's clock, so a pause would
        // bend its timings and its result (maintainer, 2026-10-23). The Get
        // started guide teaches; it may pause.
        let exercising = engine
            .state
            .practice
            .values()
            .any(|a| a.link_id == id && !a.state.is_over() && !a.guide);
        if exercising {
            return Err(invalid(
                "a practice exercise can't be paused. Give it up to pause the simulation",
            ));
        }
        if link.status != LinkStatus::Up {
            return Err(invalid("the simulation isn't running"));
        }
        if link.launch.as_ref().is_some_and(|l| {
            matches!(
                l.stage,
                uxduck_core::domain::link::LaunchStage::Climbing
                    | uxduck_core::domain::link::LaunchStage::Restoring
            )
        }) {
            return Err(invalid(
                "the simulation can be paused once its take-off finishes",
            ));
        }
    }
    engine.links.pause_simulation(id, paused);
    link.paused = paused;
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    // Carrying on after touching the scenery: its notice has been answered,
    // and `scenery_hit` stays until the vehicle is clear of the spot.
    if !paused && link.scenery_hit.is_some() {
        engine.scenery_hit_answered(id);
    }
    to_value(&LinkDto::from(&link))
}

/// Contact with the 3D scenery. The scenery can be wrong (a building or
/// hill where the simulator has none), so a simulation pauses where it
/// touched instead of ending (maintainer, 2026-10-31): Continue anyway
/// resumes it, and contact within [`SCENERY_CLEAR_M`] of the spot is not
/// reported until it is clear, so it can fly out of the obstacle; Start
/// again puts it back where it started. Without a position to pause at, it
/// ends, keeping its vehicle, telemetry, tabs and Start again. Either way a
/// practice attempt on it is given up.
#[allow(
    clippy::needless_pass_by_value,
    reason = "handlers take their params by value"
)]
fn crash(
    engine: &mut Engine,
    connection: ConnectionId,
    params: SimCrashParams,
) -> Result<Value, ApiError> {
    let Some(mut link) = engine.state.links.get(&params.id).cloned() else {
        return Err(invalid("no simulated vehicle on this link"));
    };
    if !link.kind.is_simulator() {
        return Err(invalid("only a simulator can report a scenery collision"));
    }
    if link.version != params.version {
        return Err(ApiError::new(
            ErrorKind::VersionConflict,
            "the simulation changed. Discard this collision report",
        ));
    }
    if link.status != LinkStatus::Up || link.paused || engine.is_launching(&link.id) {
        return Err(invalid("the simulation isn't flying"));
    }
    let vehicle = engine
        .state
        .vehicles
        .values()
        .find(|v| {
            v.link_id == link.id
                && v.armed
                && v.presence == uxduck_core::domain::vehicle::Presence::Online
        })
        .cloned()
        .ok_or_else(|| invalid("the simulation has no flying vehicle"))?;
    // Near a spot it carried on past: not contact until it is clear (a map
    // that had not heard yet, or another window's).
    if let Some(hit) = link.scenery_hit
        && engine
            .metres_from(&vehicle.id, hit)
            .is_none_or(|m| m < SCENERY_CLEAR_M)
    {
        return to_value(&LinkDto::from(&link));
    }
    engine.give_up_practice_on(&link.id, connection);
    let at = engine.ground_position(&vehicle.id);
    if let Some(at) = at {
        engine.links.pause_simulation(&link.id, true);
        link.paused = true;
        link.scenery_hit = Some(at);
        link.version += 1;
        engine.commit(connection, Change::LinkUpserted { link: link.clone() });
        engine.scenery_hit_reported(&vehicle, at);
        return to_value(&LinkDto::from(&link));
    }
    engine.end_flights_on_simulation(&link.id);
    engine.pause_controllers_for_restart(&link.id);
    engine.links.close(&link.id);
    engine.drop_launch(&link.id);
    engine.crashed_plan_run(&link.id);
    crate::rpc::vehicles::vehicles_offline(engine, connection, &link.id);
    link.launch = None;
    link.status = LinkStatus::Stopped;
    link.status_detail = Some("Crashed into the 3D scenery. Start again to fly again.".into());
    link.status_error = None;
    link.down_since_monotonic_us = None;
    link.keeps_failing = false;
    link.paused = false;
    link.faults.clear();
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    engine.scenery_crash_reported(&vehicle, at);
    to_value(&LinkDto::from(&link))
}

impl Engine {
    /// The data plane could not pause or resume a simulator: the link shows
    /// what it is really doing, and the person is told why.
    pub fn simulation_pause_failed(&mut self, link_id: &str, paused: bool, why: String) {
        let Some(mut link) = self.state.links.get(link_id).cloned() else {
            return;
        };
        if link.paused == paused {
            link.paused = !paused;
            link.version += 1;
            let name = link.name.clone();
            self.commit_as(
                uxduck_core::events::Actor {
                    client_id: "data-plane".into(),
                    operator_id: None,
                    identity: None,
                },
                Change::LinkUpserted { link },
            );
            self.raise(crate::commands::Raise {
                severity: uxduck_core::domain::notification::Severity::Warning,
                kind: uxduck_core::domain::notification::NotificationKind::Transient,
                subject: uxduck_core::domain::notification::Subject::Link {
                    id: link_id.to_owned(),
                },
                title: if paused {
                    format!("Couldn't pause {name}")
                } else {
                    format!("Couldn't resume {name}")
                },
                body: Some(why),
                actions: Vec::new(),
                condition: None,
                report: Some("sim-pause-failed".into()),
            });
        }
    }
}

pub(crate) fn add_params(params: SimStartParams) -> LinkAddParams {
    LinkAddParams {
        name: params.name,
        kind: uxduck_contracts::dto::link::LinkKind::Simulator {
            vehicle: params.vehicle,
            autopilot: params.autopilot,
            latitude_deg: params.latitude_deg,
            longitude_deg: params.longitude_deg,
            altitude_m: params.altitude_m.unwrap_or(0.0),
            heading_deg: params.heading_deg.unwrap_or(0.0),
            frame: params.frame.map(|f| f.trim().to_owned()),
            speedup: params.speedup,
            battery: params.battery,
            in_air_m: params.in_air_m,
            snapshot_id: None,
            binary: params.binary.map(|b| b.trim().to_owned()),
            allow_network: params.allow_network,
            wipe: params.wipe,
            with_mission: params.with_mission,
            traffic: params.traffic,
            camera: params.camera,
            gimbal: params.gimbal,
            ardupilot_gimbal: params.ardupilot_gimbal,
            payload_profile: params.payload_profile,
            instance: None,
        },
        policy: None,
        topology: None,
        vehicle_filter: Vec::new(),
        from_link: None,
        keep_alive: false,
        carries: uxduck_contracts::dto::link::LinkCarries::Mavlink,
        for_vehicle: None,
        reuse: false,
        enable: false,
    }
}

/// Changes how a running simulation runs (FB-317): its speed and its
/// battery, kept with its link so Start again keeps them, and written to
/// the vehicle at once when it is up.
pub(crate) fn update(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &SimUpdateParams,
) -> Result<Value, ApiError> {
    if !engine.state.links.contains_key(&params.id)
        && let Some(vehicle) = engine.vehicle(&params.id).cloned()
    {
        return update_outside(engine, connection, params, vehicle);
    }
    let not_found = || {
        ApiError::new(
            ErrorKind::NotFound,
            format!("no simulated vehicle on link {}", params.id),
        )
    };
    let mut link = engine
        .state
        .links
        .get(&params.id)
        .cloned()
        .ok_or_else(not_found)?;
    let LinkKind::Simulator {
        autopilot,
        ref mut speedup,
        ref mut battery,
        ..
    } = link.kind
    else {
        return Err(not_found());
    };
    let vehicle = engine
        .state
        .vehicles
        .values()
        .find(|v| v.link_id == params.id)
        .cloned();
    let px4 = autopilot == SimAutopilot::Px4 || vehicle.as_ref().is_some_and(is_px4);
    check_speedup(px4, params.speedup)?;
    if params.speedup.is_some() {
        if px4 {
            return Err(invalid(
                "PX4 keeps the speed it started at. Start it again at another speed",
            ));
        }
        if link
            .launch
            .as_ref()
            .is_some_and(|l| matches!(l.stage, LaunchStage::Climbing | LaunchStage::Restoring))
        {
            return Err(invalid(
                "the speed can be changed once its take-off finishes",
            ));
        }
    }
    check_not_refilling(engine, params, vehicle.as_ref())?;
    let refill = check_refill(engine, params, vehicle.as_ref(), px4)?;
    let new_speedup = params.speedup.filter(|s| *s != speedup.unwrap_or(1));
    if let Some(next) = new_speedup {
        *speedup = (next != 1).then_some(next);
    }
    let new_battery = params.battery.map(Into::into).filter(|b| b != battery);
    if let Some(next) = new_battery {
        check_battery(
            if px4 {
                SimAutopilot::Px4
            } else {
                SimAutopilot::Ardupilot
            },
            next,
        )?;
        *battery = next;
    }
    if new_speedup.is_none() && new_battery.is_none() {
        // Asked again for what it has: written again, in case its
        // parameters were changed by hand since.
        if let Some(vehicle) = vehicle.as_ref().filter(|v| v.presence == Presence::Online) {
            if params.speedup.is_some() {
                engine.write_sim_speedup(connection, vehicle);
            }
            if params.battery.is_some() {
                engine.write_sim_battery(connection, &vehicle.id);
            }
        }
    } else {
        link.version += 1;
        engine.commit(connection, Change::LinkUpserted { link: link.clone() });
        if let Some(vehicle) = vehicle.filter(|v| v.presence == Presence::Online) {
            if new_speedup.is_some() {
                engine.write_sim_speedup(connection, &vehicle);
            }
            if new_battery.is_some() {
                engine.write_sim_battery(connection, &vehicle.id);
            }
        }
    }
    if let Some(refill) = refill {
        engine.refill_sim_battery(connection, refill);
    }
    to_value(&LinkDto::from(&link))
}

/// A simulator UXDuck didn't start, such as `sim_vehicle.py` over TCP or
/// UDP (FB-343): to UXDuck an ordinary vehicle, taken by its id. Only its
/// battery changes, and only while its downloaded parameters show it is
/// ArduPilot's simulator. Its battery is kept with the vehicle and written
/// as one UXDuck started is.
fn update_outside(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &SimUpdateParams,
    mut vehicle: Vehicle,
) -> Result<Value, ApiError> {
    let link = engine
        .state
        .links
        .get(&vehicle.link_id)
        .cloned()
        .ok_or_else(|| {
            ApiError::new(ErrorKind::NotFound, format!("{} has no link", vehicle.name))
        })?;
    if matches!(link.kind, LinkKind::Simulator { .. }) {
        let by_link = SimUpdateParams {
            id: link.id,
            ..params.clone()
        };
        return update(engine, connection, &by_link);
    }
    check_outside(engine, &vehicle)?;
    engine.writable_vehicle(&vehicle.id)?;
    if params.speedup.is_some() {
        return Err(invalid(format!(
            "UXDuck didn't start {}, so it changes only its battery. Change its speed where it was started",
            vehicle.name
        )));
    }
    check_not_refilling(engine, params, Some(&vehicle))?;
    let refill = check_refill(engine, params, Some(&vehicle), false)?;
    if let Some(next) = params.battery.map(SimBattery::from) {
        check_battery(SimAutopilot::Ardupilot, next)?;
        if next != vehicle.sim_battery {
            vehicle.sim_battery = next;
            vehicle.version += 1;
            engine.commit(
                connection,
                Change::VehicleUpserted {
                    vehicle: vehicle.clone(),
                },
            );
        }
        if vehicle.presence == Presence::Online {
            engine.write_sim_battery(connection, &vehicle.id);
        }
    }
    if let Some(refill) = refill {
        engine.refill_sim_battery(connection, refill);
    }
    to_value(&LinkDto::from(&link))
}

/// Refuses a vehicle UXDuck didn't start unless its downloaded parameters
/// show it is ArduPilot's simulator (FB-343): never by its link, its name
/// or what a person said of it.
fn check_outside(engine: &Engine, vehicle: &Vehicle) -> Result<(), ApiError> {
    if engine.simulator_parameters(&vehicle.id) {
        return Ok(());
    }
    let name = &vehicle.name;
    let synced = engine.parameter_set(&vehicle.id).status == TransferStatus::Synced;
    let held = engine
        .state
        .parameters
        .contains_key(&parameter_id(&vehicle.id, SIM_BATTERY));
    Err(invalid(if vehicle.presence != Presence::Online {
        format!(
            "UXDuck didn't start {name}, and doesn't hear it now. UXDuck changes the battery of a vehicle it didn't start only while it hears it"
        )
    } else if !synced {
        format!(
            "UXDuck didn't start {name}, and its parameters haven't finished downloading. UXDuck changes the battery of a vehicle it didn't start only once its parameters show it is ArduPilot's simulator"
        )
    } else if !held {
        format!(
            "UXDuck didn't start {name}, and its parameters have no {SIM_BATTERY}, which only ArduPilot's simulator has. UXDuck changes the battery of a vehicle it didn't start only when it is a simulator"
        )
    } else {
        format!(
            "UXDuck didn't start {name}, and can't tell its parameters are from the autopilot it hears now, since it went quiet, its autopilot changed or UXDuck restarted after they downloaded. Refresh its parameters, and UXDuck changes its battery once they show ArduPilot's simulator"
        )
    }))
}

/// What a refill of a simulated battery does (FB-343).
#[derive(Debug)]
pub(crate) struct Refill {
    vehicle_id: String,
    /// `SIM_BATT_CAP_AH` as UXDuck holds it, and its kind.
    own: (f64, ParamKind),
    /// The simulator's battery capacity, when it runs down
    /// (`SIM_BATT_CAP_AH` above 0).
    simulator: Option<f64>,
    /// The autopilot counts a capacity down (`BATT_CAPACITY` above 0).
    counted: bool,
}

/// One of a refill's writes to `SIM_BATT_CAP_AH`, waiting for the vehicle.
#[derive(Debug)]
pub(crate) struct SimRefill {
    vehicle_id: String,
    /// When this step's write was sent, on the engine's clock.
    since_us: u64,
    step: RefillStep,
    /// The simulator's battery capacity, when it runs down.
    simulator: Option<f64>,
    /// The autopilot counts the battery's capacity down, so it is told the
    /// battery is full once the simulator's reads full.
    counted: bool,
    kind: ParamKind,
    actor: Actor,
    author: Author,
}

/// Why a confirmation that ended unanswered changed nothing (FB-343).
const UNCONFIRMED: &str = "It didn't confirm SIM_BATT_CAP_AH, which only ArduPilot's simulator has, so it may be another autopilot now. UXDuck changed nothing on it.";

/// The write a refill waits for (FB-343).
#[derive(Debug, Clone, Copy, PartialEq)]
enum RefillStep {
    /// Another capacity, which starts the simulator's battery full.
    Other,
    /// Its own capacity back. `refilled` once the simulator took the other.
    Restore { refilled: bool },
}

/// `SIM_BATT_CAP_AH` written back unchanged, so a vehicle confirms it is
/// ArduPilot's simulator before each change of its battery or refill
/// (FB-343). Only that simulator has the parameter, so an autopilot that
/// took over its address, too quickly or too seamlessly for its session to
/// see a new boot, answers nothing. Nothing is remembered between
/// confirmations, since such a takeover can come at any time.
#[derive(Debug)]
pub(crate) struct SimConfirm {
    vehicle_id: String,
    /// When it was asked, on the engine's clock.
    since_us: u64,
    then: AfterConfirm,
    actor: Actor,
    author: Author,
}

/// What waits for a vehicle to confirm it is ArduPilot's simulator.
#[derive(Debug)]
enum AfterConfirm {
    /// Its battery choice, written then.
    Battery,
    Refill(Refill),
}

/// A refill waiting to tell the autopilot its battery is full (FB-343),
/// until a battery reading taken after the simulator's battery was filled
/// shows a voltage above the autopilot's failsafe voltages. Told before,
/// the autopilot would raise its voltage failsafe again on its next
/// reading, and ArduPilot keeps a failsafe once it has raised it.
#[derive(Debug)]
pub(crate) struct RefillReset {
    /// When the simulator's battery was full again, on the engine's clock.
    since_us: u64,
    actor: Actor,
}

/// Refuses another battery while a refill runs (FB-343): the refill gives
/// the simulator back the capacity it had, which would undo the new one.
/// Refused too while one of its battery parameters is still being written:
/// a newer write of a parameter replaces the one out in the vehicle's
/// session, which then never ends.
fn check_not_refilling(
    engine: &Engine,
    params: &SimUpdateParams,
    vehicle: Option<&Vehicle>,
) -> Result<(), ApiError> {
    let Some(vehicle) = vehicle.filter(|_| params.battery.is_some()) else {
        return Ok(());
    };
    if engine.refilling(&vehicle.id) {
        return Err(invalid(
            "its battery is being refilled. Choose another battery once the refill finishes",
        ));
    }
    if engine.writing_parameter(&vehicle.id, &[SIM_BATTERY, "BATT_CAPACITY"]) {
        return Err(invalid(
            "its battery is still being written to it. Choose a battery once that finishes",
        ));
    }
    Ok(())
}

/// Whether, and how, a simulated vehicle's battery can be refilled now, if
/// asked. ArduPilot's simulator and autopilot each hold a battery: the
/// simulator's runs down where it has a capacity, and the autopilot counts
/// its capacity down where it has one (a plain `ArduPlane` 4.7 simulator's
/// battery never runs down, but its autopilot still counts). A refill fills
/// whichever runs down, so one that never does has nothing to refill.
fn check_refill(
    engine: &Engine,
    params: &SimUpdateParams,
    vehicle: Option<&Vehicle>,
    px4: bool,
) -> Result<Option<Refill>, ApiError> {
    if !params.refill {
        return Ok(None);
    }
    if params.battery.is_some() {
        return Err(invalid(
            "a new battery starts full already. Choose a battery or refill it, not both at once",
        ));
    }
    if px4 {
        return Err(invalid("UXDuck refills ArduPilot's simulated battery only"));
    }
    let Some(vehicle) = vehicle.filter(|v| v.presence == Presence::Online) else {
        return Err(invalid("its battery can be refilled while it runs"));
    };
    engine.writable_vehicle(&vehicle.id)?;
    if engine.refilling(&vehicle.id) {
        return Err(invalid("its battery is being refilled already"));
    }
    if engine.writing_parameter(&vehicle.id, &[SIM_BATTERY, "BATT_CAPACITY"]) {
        return Err(invalid(
            "its new battery is still being written to it. Refill it once that finishes",
        ));
    }
    let parameter = |name: &str| {
        engine
            .state
            .parameters
            .get(&parameter_id(&vehicle.id, name))
    };
    let Some(own) = parameter(SIM_BATTERY).map(|p| (p.value, p.kind)) else {
        return Err(invalid(format!(
            "its parameters don't hold {SIM_BATTERY} yet. Refill it once they have downloaded"
        )));
    };
    let simulator = Some(own.0).filter(|capacity| *capacity > 0.0);
    let counted = parameter("BATT_CAPACITY").is_some_and(|p| p.value > 0.0);
    if simulator.is_none() && !counted {
        return Err(invalid(
            "its battery is unlimited, so it never runs down and has nothing to refill",
        ));
    }
    Ok(Some(Refill {
        vehicle_id: vehicle.id.clone(),
        own,
        simulator,
        counted,
    }))
}

fn is_px4(vehicle: &Vehicle) -> bool {
    vehicle.autopilot.eq_ignore_ascii_case("px4")
}

impl Engine {
    /// A simulated vehicle's battery (FB-317), written to its parameters
    /// where they differ once they have downloaded after it boots: it may
    /// have booted with values of its own from before. Once a boot, so a
    /// value changed by hand afterwards stays.
    pub(crate) fn sim_parameters_synced(&mut self, vehicle_id: &str) {
        let set = self.parameter_set(vehicle_id);
        if set.status != TransferStatus::Synced {
            return;
        }
        let boot = set.boot_instant_us;
        if self.sim_battery_boots.get(vehicle_id) == Some(&boot) {
            return;
        }
        self.sim_battery_boots.insert(vehicle_id.to_owned(), boot);
        self.write_sim_battery(NO_CONNECTION, vehicle_id);
    }

    /// Whether a vehicle's downloaded parameters show it is ArduPilot's
    /// simulator (FB-343). This alone lets UXDuck change the battery of a
    /// vehicle it didn't start. They hold `SIM_BATT_CAP_AH`, which a real
    /// ArduPilot doesn't have, and they were downloaded from the autopilot
    /// heard now: since the vehicle was last heard, its boot was announced
    /// or its parameters downloaded again (`Vehicle::simulator_parameters`),
    /// and they still stand for that boot.
    pub(crate) fn simulator_parameters(&self, vehicle_id: &str) -> bool {
        self.vehicle(vehicle_id)
            .is_some_and(|v| v.simulator_parameters)
            && self.simulator_parameters_now(vehicle_id)
    }

    /// What `simulator_parameters` checks each time: the vehicle is heard,
    /// and its parameters have finished downloading for the boot announced
    /// for it and hold `SIM_BATT_CAP_AH`.
    fn simulator_parameters_now(&self, vehicle_id: &str) -> bool {
        let Some(vehicle) = self.vehicle(vehicle_id) else {
            return false;
        };
        let set = self.parameter_set(&vehicle.id);
        vehicle.presence == Presence::Online
            && set.status == TransferStatus::Synced
            && set.boot_instant_us.is_some_and(|boot| {
                crate::transfers::same_boot(self.transfers.boots.get(&vehicle.id).copied(), boot)
            })
            && self
                .state
                .parameters
                .contains_key(&parameter_id(&vehicle.id, SIM_BATTERY))
    }

    /// Its boot was announced or its parameters have downloaded (FB-343):
    /// what they show now decides whether it is taken for ArduPilot's
    /// simulator.
    pub(crate) fn simulator_parameters_shown(&mut self, vehicle_id: &str) {
        let shown = self.simulator_parameters_now(vehicle_id);
        self.set_simulator_parameters(vehicle_id, shown);
    }

    /// It went quiet, its autopilot changed or its parameters download
    /// again (FB-343): the parameters UXDuck holds may be another
    /// autopilot's, so it isn't taken for a simulator until a boot
    /// announcement or a download shows it is one.
    pub(crate) fn simulator_parameters_lost(&mut self, vehicle_id: &str) {
        self.end_sim_battery_work(vehicle_id);
        self.set_simulator_parameters(vehicle_id, false);
    }

    fn set_simulator_parameters(&mut self, vehicle_id: &str, shown: bool) {
        let Some(mut vehicle) = self.vehicle(vehicle_id).cloned() else {
            return;
        };
        if vehicle.simulator_parameters == shown {
            return;
        }
        vehicle.simulator_parameters = shown;
        vehicle.version += 1;
        self.commit_as(data_plane(), Change::VehicleUpserted { vehicle });
    }

    /// Refuses a write of `SIM_BATT_CAP_AH` while a refill runs (FB-343):
    /// the refill gives the simulator its own capacity back, which would
    /// undo it.
    pub(crate) fn check_not_refilling_parameter(
        &self,
        vehicle: &Vehicle,
        name: &str,
    ) -> Result<(), ApiError> {
        self.sim_battery_held(vehicle, name)
            .map_or(Ok(()), |why| Err(invalid(why)))
    }

    /// Why `SIM_BATT_CAP_AH` can't be written to a vehicle now (FB-343): a
    /// refill would give its own capacity back over it, and a newer write
    /// of it replaces a confirmation's or a refill's in the vehicle's
    /// session, which then never ends.
    /// `BATT_CAPACITY` is held only while UXDuck's own battery, refill or
    /// confirmation write is out, so a real autopilot's is never held.
    pub(crate) fn sim_battery_held(&self, vehicle: &Vehicle, name: &str) -> Option<String> {
        if name == "BATT_CAPACITY" {
            return self
                .sim_battery_writes
                .iter()
                .chain(self.sim_confirms.keys())
                .chain(self.sim_refills.keys())
                .filter_map(|order| self.parameter_write(order))
                .any(|(id, written)| {
                    id == vehicle.id && (written == SIM_BATTERY || written == "BATT_CAPACITY")
                })
                .then(|| {
                    format!(
                        "{}'s battery is still being written. Change {name} once that finishes",
                        vehicle.name
                    )
                });
        }
        if name != SIM_BATTERY {
            return None;
        }
        if self.refilling(&vehicle.id) {
            return Some(format!(
                "{}'s battery is being refilled. Change {name} once the refill finishes",
                vehicle.name
            ));
        }
        if self
            .sim_confirms
            .values()
            .any(|c| c.vehicle_id == vehicle.id)
        {
            return Some(format!(
                "{}'s battery is being changed. Change {name} once that finishes",
                vehicle.name
            ));
        }
        self.writing_parameter(&vehicle.id, &[SIM_BATTERY])
            .then(|| {
                format!(
                    "{}'s {name} is still being written. Change it once that finishes",
                    vehicle.name
                )
            })
    }

    /// Whether a vehicle's battery is being refilled (FB-343): one of the
    /// refill's writes is out, or it waits to tell the autopilot.
    pub(crate) fn refilling(&self, vehicle_id: &str) -> bool {
        self.sim_refills
            .values()
            .any(|r| r.vehicle_id == vehicle_id)
            || self
                .sim_confirms
                .values()
                .any(|c| c.vehicle_id == vehicle_id && matches!(c.then, AfterConfirm::Refill(_)))
            || self.sim_refill_resets.contains_key(vehicle_id)
    }

    /// Whether a refill may still write to or command a vehicle (FB-343),
    /// asked again before each of its steps: it is heard, and it is a
    /// simulation UXDuck started or its parameters still show ArduPilot's
    /// simulator.
    fn refill_allowed(&self, vehicle_id: &str) -> bool {
        let Some(vehicle) = self.vehicle(vehicle_id) else {
            return false;
        };
        let started = matches!(
            self.state.links.get(&vehicle.link_id).map(|l| &l.kind),
            Some(LinkKind::Simulator { .. })
        );
        vehicle.presence == Presence::Online
            && self.writable_vehicle(vehicle_id).is_ok()
            && (started || self.simulator_parameters(vehicle_id))
    }

    /// Writes the battery its simulation is set to, where it differs from
    /// the vehicle's parameters as last read. Before the first battery it is
    /// given, the values it had are kept, and its own battery puts them
    /// back. A simulation UXDuck started keeps both with its link, and a
    /// simulator it didn't start with its vehicle (FB-343), whose
    /// parameters must still show it is one. Parameters its build lacks
    /// are left: an older build may not have them.
    pub(crate) fn write_sim_battery(&mut self, connection: ConnectionId, vehicle_id: &str) {
        let actor = if connection == NO_CONNECTION {
            crate::launch::actor()
        } else {
            self.actor(connection)
        };
        let author = self.author(connection);
        self.write_sim_battery_as(actor, author, vehicle_id, false);
    }

    /// `write_sim_battery` for someone. A vehicle UXDuck didn't start first
    /// confirms it is ArduPilot's simulator (FB-343), each time.
    fn write_sim_battery_as(
        &mut self,
        actor: Actor,
        author: Author,
        vehicle_id: &str,
        confirmed: bool,
    ) {
        let Some(mut vehicle) = self.state.vehicles.get(vehicle_id).cloned() else {
            return;
        };
        let Some(mut link) = self.state.links.get(&vehicle.link_id).cloned() else {
            return;
        };
        let started = matches!(link.kind, LinkKind::Simulator { .. });
        let (px4, battery, kept) = match link.kind {
            LinkKind::Simulator {
                autopilot, battery, ..
            } => (
                autopilot == SimAutopilot::Px4 || is_px4(&vehicle),
                battery,
                link.battery_before.clone(),
            ),
            _ if self.simulator_parameters(vehicle_id) => {
                (false, vehicle.sim_battery, vehicle.battery_before.clone())
            }
            _ => return,
        };
        let own = battery.is_parameters();
        let targets: Vec<(String, f64)> = if own {
            kept.0.clone().into_iter().collect()
        } else {
            battery_parameters(px4, battery)
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect()
        };
        let mut before = kept.clone();
        let mut writes = Vec::new();
        for (name, value) in targets {
            let Some(now) = self.state.parameters.get(&parameter_id(vehicle_id, &name)) else {
                continue;
            };
            if own {
                before.0.remove(&name);
            } else if now.value.is_finite() {
                before.0.entry(name.clone()).or_insert(now.value);
            }
            if !same_value(now.value, value) {
                writes.push((name, value, now.kind));
            }
        }
        if before == kept && writes.is_empty() {
            return;
        }
        let waiting = self
            .sim_confirms
            .values()
            .any(|c| c.vehicle_id == vehicle_id && matches!(c.then, AfterConfirm::Battery));
        if waiting && !confirmed {
            return;
        }
        if self.refilling(vehicle_id)
            || self.writing_parameter(vehicle_id, &[SIM_BATTERY, "BATT_CAPACITY"])
        {
            self.confirm_ended(
                vehicle_id,
                &AfterConfirm::Battery,
                "Its battery parameters were still being written, so UXDuck didn't write its battery over them. Choose its battery again once that finishes.",
            );
            return;
        }
        if !started && !confirmed {
            self.confirm_simulator(vehicle_id, actor, author, AfterConfirm::Battery);
            return;
        }
        if before != kept {
            if started {
                link.battery_before = before;
                link.version += 1;
                self.commit_as(actor.clone(), Change::LinkUpserted { link });
            } else {
                vehicle.battery_before = before;
                vehicle.version += 1;
                self.commit_as(actor.clone(), Change::VehicleUpserted { vehicle });
            }
        }
        for (name, value, kind) in writes {
            let order = self.write_parameter_for(
                actor.clone(),
                author.clone(),
                "the simulation's battery",
                (vehicle_id, &name, value),
                kind,
            );
            self.sim_battery_writes.insert(order);
        }
    }

    /// Refills a simulated battery (FB-343). The simulator is given another
    /// capacity and then its own back: each change starts its battery full.
    /// The second waits until the vehicle has taken the first, so the
    /// simulator sees both, since writes of one parameter sent together
    /// reach it together. Then the autopilot is told its battery is full
    /// (`MAV_CMD_BATTERY_RESET`), once a battery reading shows it is
    /// (`sim_battery_read`). A simulator whose battery never runs down
    /// only has the autopilot told.
    fn refill_sim_battery(&mut self, connection: ConnectionId, refill: Refill) {
        let actor = self.actor(connection);
        let author = self.author(connection);
        let vehicle_id = refill.vehicle_id.clone();
        self.confirm_simulator(&vehicle_id, actor, author, AfterConfirm::Refill(refill));
    }

    /// A refill on a vehicle confirmed to be ArduPilot's simulator.
    fn start_refill(&mut self, actor: Actor, author: Author, refill: Refill) {
        let Some(own) = refill.simulator else {
            if refill.counted {
                self.await_battery_full(&refill.vehicle_id, actor);
            }
            return;
        };
        // A thousandth more, at least 1 mAh: told apart from the capacity as
        // a 32-bit float, so the simulator sees a change.
        let other = own + (own / 1000.0).max(0.001);
        let kind = refill.own.1;
        let order = self.write_parameter_for(
            actor.clone(),
            author.clone(),
            REFILLING,
            (&refill.vehicle_id, SIM_BATTERY, other),
            kind,
        );
        self.sim_refills.insert(
            order,
            SimRefill {
                vehicle_id: refill.vehicle_id,
                since_us: self.clock.now_us(),
                step: RefillStep::Other,
                simulator: refill.simulator,
                counted: refill.counted,
                kind,
                actor,
                author,
            },
        );
    }

    /// Asks a vehicle to confirm it is ArduPilot's simulator, writing its
    /// `SIM_BATT_CAP_AH` back unchanged, before what waits on it. A battery
    /// choice already waiting is written as it stands once confirmed.
    fn confirm_simulator(
        &mut self,
        vehicle_id: &str,
        actor: Actor,
        author: Author,
        then: AfterConfirm,
    ) {
        if matches!(then, AfterConfirm::Battery)
            && self
                .sim_confirms
                .values()
                .any(|c| c.vehicle_id == vehicle_id && matches!(c.then, AfterConfirm::Battery))
        {
            return;
        }
        let Some(own) = self
            .state
            .parameters
            .get(&parameter_id(vehicle_id, SIM_BATTERY))
            .map(|p| (p.value, p.kind))
        else {
            self.confirm_ended(
                vehicle_id,
                &then,
                "Its parameters no longer hold SIM_BATT_CAP_AH, so it can't confirm it is ArduPilot's simulator. UXDuck changed nothing on it.",
            );
            return;
        };
        let order = self.write_parameter_for(
            actor.clone(),
            author.clone(),
            CONFIRMING,
            (vehicle_id, SIM_BATTERY, own.0),
            own.1,
        );
        self.sim_confirms.insert(
            order,
            SimConfirm {
                vehicle_id: vehicle_id.to_owned(),
                since_us: self.clock.now_us(),
                then,
                actor,
                author,
            },
        );
    }

    /// One of a refill's or a confirmation's writes ended. Once the vehicle
    /// confirms `SIM_BATT_CAP_AH`, what waited on it goes ahead. A refill gives
    /// the simulator another capacity, and once it has taken that, its own
    /// back. One that went unanswered may have reached it, so its own is
    /// given back all the same, but the autopilot isn't told, since UXDuck
    /// can't know its battery filled. One the vehicle refused changed
    /// nothing, so the refill ends. Before each step the vehicle must still
    /// be one a refill may change.
    pub(crate) fn sim_refill_written(&mut self, order_id: &str, status: WriteStatus) {
        self.sim_battery_writes.remove(order_id);
        let accepted = status == WriteStatus::Accepted;
        if let Some(confirm) = self.sim_confirms.remove(order_id) {
            if !self.refill_allowed(&confirm.vehicle_id) {
                self.confirm_ended(
                    &confirm.vehicle_id,
                    &confirm.then,
                    "UXDuck can no longer change it, so it changed nothing on it.",
                );
                return;
            }
            if !accepted {
                self.confirm_ended(&confirm.vehicle_id, &confirm.then, UNCONFIRMED);
                return;
            }
            match confirm.then {
                AfterConfirm::Battery => {
                    self.write_sim_battery_as(
                        confirm.actor,
                        confirm.author,
                        &confirm.vehicle_id,
                        true,
                    );
                }
                AfterConfirm::Refill(refill) => {
                    self.start_refill(confirm.actor, confirm.author, refill);
                }
            }
            return;
        }
        let Some(refill) = self.sim_refills.remove(order_id) else {
            return;
        };
        if !self.refill_allowed(&refill.vehicle_id) {
            return;
        }
        let (step, value) = match (refill.step, refill.simulator) {
            (RefillStep::Other, Some(own)) if accepted || status == WriteStatus::Timeout => {
                (RefillStep::Restore { refilled: accepted }, own)
            }
            (RefillStep::Restore { refilled: true }, _) if accepted && refill.counted => {
                self.await_battery_full(&refill.vehicle_id, refill.actor);
                return;
            }
            _ => return,
        };
        let order = self.write_parameter_for(
            refill.actor.clone(),
            refill.author.clone(),
            REFILLING,
            (&refill.vehicle_id, SIM_BATTERY, value),
            refill.kind,
        );
        let since_us = self.clock.now_us();
        self.sim_refills.insert(
            order,
            SimRefill {
                since_us,
                step,
                ..refill
            },
        );
    }

    /// Everything changing a vehicle's battery ends (FB-343): it went
    /// quiet, or its autopilot or parameters changed. Writes still out are
    /// forgotten, since the vehicle's session may never answer them, so
    /// none can hold its battery for good. Nothing waiting happens, and the
    /// person is told.
    pub(crate) fn end_sim_battery_work(&mut self, vehicle_id: &str) {
        self.sim_refill_resets.remove(vehicle_id);
        let confirms: Vec<String> = self
            .sim_confirms
            .iter()
            .filter(|(_, c)| c.vehicle_id == vehicle_id)
            .map(|(order, _)| order.clone())
            .collect();
        for order in confirms {
            self.forget_write(&order);
            if let Some(confirm) = self.sim_confirms.remove(&order) {
                self.confirm_ended(
                    vehicle_id,
                    &confirm.then,
                    "It went quiet, or its autopilot or parameters changed, before it confirmed it is ArduPilot's simulator. UXDuck changed nothing on it.",
                );
            }
        }
        let refills: Vec<String> = self
            .sim_refills
            .iter()
            .filter(|(_, r)| r.vehicle_id == vehicle_id)
            .map(|(order, _)| order.clone())
            .collect();
        for order in refills {
            self.forget_write(&order);
            self.sim_refills.remove(&order);
            self.refill_stopped(
                vehicle_id,
                "It went quiet, or its autopilot or parameters changed, before its refill finished.",
            );
        }
    }

    /// A refill stopped partway (FB-343). Its simulator may still hold the
    /// other capacity, a thousandth off its own, and its autopilot isn't
    /// told its battery is full.
    fn refill_stopped(&mut self, vehicle_id: &str, why: &str) {
        let name = self.vehicle_name(vehicle_id);
        self.raise(Raise {
            severity: Severity::Warning,
            kind: NotificationKind::Transient,
            subject: Subject::Vehicle {
                id: vehicle_id.to_owned(),
            },
            title: format!("{name}'s battery wasn't refilled"),
            body: Some(format!(
                "{why} UXDuck stopped it, and its {SIM_BATTERY} may be a little off its own until the next battery change."
            )),
            actions: Vec::new(),
            condition: None,
            report: None,
        });
    }

    /// A confirmation ended without one (FB-343): nothing changes, and the
    /// person is told why.
    fn confirm_ended(&mut self, vehicle_id: &str, then: &AfterConfirm, why: &str) {
        let name = self.vehicle_name(vehicle_id);
        let title = match then {
            AfterConfirm::Battery => format!("{name}'s battery wasn't changed"),
            AfterConfirm::Refill(_) => format!("{name}'s battery wasn't refilled"),
        };
        self.raise(Raise {
            severity: Severity::Warning,
            kind: NotificationKind::Transient,
            subject: Subject::Vehicle {
                id: vehicle_id.to_owned(),
            },
            title,
            body: Some(why.to_owned()),
            actions: Vec::new(),
            condition: None,
            report: None,
        });
    }

    /// The refill waits for a battery reading to show the simulator's
    /// battery full before the autopilot is told (FB-343).
    fn await_battery_full(&mut self, vehicle_id: &str, actor: Actor) {
        let since_us = self.clock.now_us();
        self.sim_refill_resets
            .insert(vehicle_id.to_owned(), RefillReset { since_us, actor });
    }

    /// A vehicle's battery voltage, read at `time_us` (FB-343). A refill
    /// waiting on it tells the autopilot the battery is full once a reading
    /// taken after the simulator's battery filled is above the autopilot's
    /// failsafe voltages (`BATT_LOW_VOLT`, `BATT_CRT_VOLT`).
    pub(crate) fn sim_battery_read(&mut self, vehicle_id: &str, volts: f64, time_us: u64) {
        let Some(since_us) = self.sim_refill_resets.get(vehicle_id).map(|r| r.since_us) else {
            return;
        };
        if time_us <= since_us {
            return;
        }
        if !self.refill_allowed(vehicle_id) {
            self.sim_refill_resets.remove(vehicle_id);
            return;
        }
        if volts <= self.failsafe_volts(vehicle_id) {
            return;
        }
        if let Some(waiting) = self.sim_refill_resets.remove(vehicle_id) {
            self.send_battery_full(&waiting.actor, vehicle_id);
        }
    }

    /// Ends the refills whose voltage didn't come back above the
    /// autopilot's failsafe voltages within `REFILL_VOLTAGE_WAIT_US` (FB-343),
    /// with or without readings, and tells the person the autopilot wasn't
    /// told. Called on the daemon's tick.
    pub fn drive_sim_refills(&mut self) {
        let now = self.clock.now_us();
        let lost: Vec<String> = self
            .sim_battery_writes
            .iter()
            .filter(|order| self.parameter_write(order).is_none())
            .cloned()
            .collect();
        for order in lost {
            self.sim_battery_writes.remove(&order);
        }
        let expired = |since_us: u64| now.saturating_sub(since_us) >= SIM_WRITE_EXPIRY_US;
        let confirms: Vec<String> = self
            .sim_confirms
            .iter()
            .filter(|(_, c)| expired(c.since_us))
            .map(|(order, _)| order.clone())
            .collect();
        for order in confirms {
            self.forget_write(&order);
            if let Some(confirm) = self.sim_confirms.remove(&order)
                && self.vehicle(&confirm.vehicle_id).is_some()
            {
                self.confirm_ended(&confirm.vehicle_id, &confirm.then, UNCONFIRMED);
            }
        }
        let refills: Vec<String> = self
            .sim_refills
            .iter()
            .filter(|(_, r)| expired(r.since_us))
            .map(|(order, _)| order.clone())
            .collect();
        for order in refills {
            self.forget_write(&order);
            if let Some(refill) = self.sim_refills.remove(&order)
                && self.vehicle(&refill.vehicle_id).is_some()
            {
                self.refill_stopped(
                    &refill.vehicle_id,
                    "It didn't answer one of the refill's writes.",
                );
            }
        }
        let ended: Vec<String> = self
            .sim_refill_resets
            .iter()
            .filter(|(id, waiting)| {
                self.vehicle(id).is_none()
                    || now.saturating_sub(waiting.since_us) >= REFILL_VOLTAGE_WAIT_US
            })
            .map(|(id, _)| id.clone())
            .collect();
        for vehicle_id in ended {
            self.sim_refill_resets.remove(&vehicle_id);
            if !self.refill_allowed(&vehicle_id) {
                continue;
            }
            let name = self.vehicle_name(&vehicle_id);
            let failsafe = self.failsafe_volts(&vehicle_id);
            self.raise(Raise {
                severity: Severity::Warning,
                kind: NotificationKind::Transient,
                subject: Subject::Vehicle {
                    id: vehicle_id.clone(),
                },
                title: format!("{name}'s simulated battery didn't fill"),
                body: Some(format!(
                    "Its voltage didn't read above its failsafe voltage of {failsafe:.2} V within two seconds of the refill. UXDuck didn't tell its autopilot the battery is full."
                )),
                actions: Vec::new(),
                condition: None,
                report: None,
            });
        }
    }

    /// The highest of the autopilot's battery failsafe voltages UXDuck
    /// holds, or 0.
    fn failsafe_volts(&self, vehicle_id: &str) -> f64 {
        ["BATT_LOW_VOLT", "BATT_CRT_VOLT"]
            .iter()
            .filter_map(|name| self.state.parameters.get(&parameter_id(vehicle_id, name)))
            .map(|p| p.value)
            .fold(0.0, f64::max)
    }

    /// Tells the autopilot its first battery, the one ArduPilot's
    /// simulator drives, is full (`MAV_CMD_BATTERY_RESET` at 100%), so it
    /// counts its capacity down from full again.
    fn send_battery_full(&mut self, actor: &Actor, vehicle_id: &str) {
        let command = Command::Long {
            command: crate::practice::BATTERY_RESET,
            params: vec![1.0, 100.0],
        };
        let receipt = Receipt {
            id: format!("rc{}", &self.random.token()[..16]),
            vehicle_id: vehicle_id.to_owned(),
            command: command.clone(),
            status: ReceiptStatus::Sent,
            detail: None,
            reason: None,
            preflight: Vec::new(),
            preflight_override: None,
            sent_without_recent_heartbeat: false,
            forced: false,
            attempts: 0,
            client_id: actor.client_id.clone(),
            operator_id: actor.operator_id.clone(),
            sent_by: actor.identity.clone(),
            remote: None,
            progress: None,
            created_at_us: self.clock.now_us(),
            completed_at_us: None,
            version: 1,
        };
        let id = receipt.id.clone();
        self.commit_as(actor.clone(), Change::ReceiptUpserted { receipt });
        self.links.command(crate::runtime::CommandOrder {
            receipt_id: id,
            vehicle_id: vehicle_id.to_owned(),
            command,
            force: false,
        });
    }

    /// Writes the speed its simulation is set to, `SIM_SPEEDUP`.
    fn write_sim_speedup(&mut self, connection: ConnectionId, vehicle: &Vehicle) {
        let Some(LinkKind::Simulator { speedup, .. }) =
            self.state.links.get(&vehicle.link_id).map(|l| &l.kind)
        else {
            return;
        };
        let value = f64::from(speedup.unwrap_or(1));
        let kind = self
            .state
            .parameters
            .get(&parameter_id(&vehicle.id, "SIM_SPEEDUP"))
            .map_or(ParamKind::Real32, |p| p.kind);
        self.write_parameter_for(
            self.actor(connection),
            self.author(connection),
            "simulation speed",
            (&vehicle.id, "SIM_SPEEDUP", value),
            kind,
        );
    }
}
