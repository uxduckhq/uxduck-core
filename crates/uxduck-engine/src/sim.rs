//! Simulated vehicles (ADR-0011): `simulator` links, which the installed
//! daemon runs from a SITL build (S17) and a browser from ArduPilot's
//! WebAssembly build (S20). A simulated vehicle is its link: starting one
//! adds the link. Stop keeps it for this session; a new session forgets it
//! unless the person opted to recreate running simulations.

use serde_json::{Value, json};
use uxduck_contracts::dto::initialize::RunsIn;
use uxduck_contracts::dto::link::{IdParams, Link as LinkDto, LinkAddParams};
use uxduck_contracts::dto::sim::{
    SimBinariesResult, SimBuildParams, SimCrashParams, SimForward, SimPauseParams,
    SimPicturesResult, SimStartParams, SimUpdateParams,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::Capability;
use uxduck_core::domain::link::{
    JET_FRAME, LaunchStage, Link, LinkKind, LinkStatus, PayloadProfile, SCENERY_CLEAR_M,
    SimAutopilot, SimBattery, SimVehicle,
};
use uxduck_core::domain::parameter::{ParamKind, TransferStatus, parameter_id, same_value};
use uxduck_core::domain::vehicle::{Presence, Vehicle};
use uxduck_core::events::Change;

use crate::rpc::handlers::to_value;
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
        return to_value(&LinkDto::from(&link));
    }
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
    to_value(&LinkDto::from(&link))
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

    /// Writes the battery its simulation is set to, where it differs from
    /// the vehicle's parameters as last read. Before the first battery it is
    /// given, the values it had are kept with its link, and its own battery
    /// puts them back. Parameters its build lacks are left: an older build
    /// may not have them.
    pub(crate) fn write_sim_battery(&mut self, connection: ConnectionId, vehicle_id: &str) {
        let Some(vehicle) = self.state.vehicles.get(vehicle_id).cloned() else {
            return;
        };
        let Some(mut link) = self.state.links.get(&vehicle.link_id).cloned() else {
            return;
        };
        let LinkKind::Simulator {
            autopilot, battery, ..
        } = link.kind
        else {
            return;
        };
        let own = battery.is_parameters();
        let targets: Vec<(String, f64)> = if own {
            link.battery_before.0.clone().into_iter().collect()
        } else {
            let px4 = autopilot == SimAutopilot::Px4 || is_px4(&vehicle);
            battery_parameters(px4, battery)
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect()
        };
        let mut before = link.battery_before.clone();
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
        if before != link.battery_before {
            link.battery_before = before;
            link.version += 1;
            self.commit(connection, Change::LinkUpserted { link });
        }
        for (name, value, kind) in writes {
            let actor = if connection == NO_CONNECTION {
                crate::launch::actor()
            } else {
                self.actor(connection)
            };
            self.write_parameter_for(
                actor,
                self.author(connection),
                "the simulation's battery",
                (vehicle_id, &name, value),
                kind,
            );
        }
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
