//! Links and vehicles: add, change, turn off and remove links; list, get,
//! save and dismiss vehicles (ADR-0004).

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use uxduck_contracts::dto::initialize::RunsIn;
use uxduck_contracts::dto::link::{
    IdParams, Link as LinkDto, LinkAddParams, LinkListResult, LinkUpdateParams, SerialListResult,
    SerialPort,
};
use uxduck_contracts::dto::vehicle::{
    OWN_MODEL_CHUNK, Vehicle as VehicleDto, VehicleBookmarksParams, VehicleColourParams,
    VehicleLabelParams, VehicleListResult, VehicleLookParams, VehicleModelReadParams,
    VehicleModelReadResult, VehicleSaveParams, VehicleSizeParams,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::Capability;
use uxduck_core::domain::link::{Link, LinkKind, LinkStatus};
use uxduck_core::events::Change;

use super::handlers::to_value;
use crate::{ConnectionId, Engine};

#[allow(clippy::too_many_lines, reason = "one arm per method")]
pub fn handle(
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
        ClientRequest::LinkList(_) => {
            require(Capability::Read)?;
            to_value(&LinkListResult {
                links: links(engine),
            })
        }
        ClientRequest::VehicleList(_) => {
            require(Capability::Read)?;
            to_value(&VehicleListResult {
                vehicles: vehicles(engine)
                    .into_iter()
                    .filter(|v| !v.dismissed)
                    .collect(),
            })
        }
        ClientRequest::LinkEnable(IdParams { id }) => {
            require(Capability::Config)?;
            enable_link(engine, connection, &id)
        }
        ClientRequest::LinkDisable(IdParams { id }) => {
            require(Capability::Config)?;
            disable_link(engine, connection, &id)
        }
        ClientRequest::LinkUpdate(params) => {
            require(Capability::Config)?;
            update_link(engine, connection, &params)
        }
        ClientRequest::LinkSetSigning(params) => {
            require(Capability::Config)?;
            if params.vehicle_id.is_some() {
                require(Capability::Control)?;
            }
            crate::signing::set(engine, connection, &params)
        }
        ClientRequest::LinkClearSigning(params) => {
            require(Capability::Config)?;
            if params.vehicle_id.is_some() {
                require(Capability::Control)?;
            }
            crate::signing::clear(engine, connection, &params)
        }
        ClientRequest::LinkSigningKey(IdParams { id }) => {
            require(Capability::Config)?;
            crate::signing::key(engine, &id)
        }
        ClientRequest::SerialList(_) => {
            require(Capability::Config)?;
            to_value(&serial_ports(engine))
        }
        ClientRequest::TelemetrySubscribe(_) => {
            require(Capability::Read)?;
            to_value(&engine.subscribe_telemetry(connection))
        }
        ClientRequest::TelemetryGet(IdParams { id }) => {
            require(Capability::Read)?;
            telemetry_of(engine, &id)
        }
        ClientRequest::TelemetryWindow(params) => {
            require(Capability::Read)?;
            to_value(&engine.telemetry_window(&params)?)
        }
        ClientRequest::TelemetryCalculate(params) => {
            require(Capability::Read)?;
            to_value(&engine.calculate(&params)?)
        }
        ClientRequest::VehicleGet(IdParams { id }) => {
            require(Capability::Read)?;
            to_value(&live_vehicle(engine, found(engine, &id)?))
        }
        ClientRequest::VehicleSave(params) => {
            require(Capability::Config)?;
            save_vehicle(engine, connection, params)
        }
        ClientRequest::VehicleLabel(params) => {
            require(Capability::Config)?;
            label_vehicles(engine, connection, params)
        }
        ClientRequest::VehicleSize(params) => {
            require(Capability::Config)?;
            size_vehicle(engine, connection, params)
        }
        ClientRequest::VehicleLook(params) => {
            require(Capability::Config)?;
            look_vehicle(engine, connection, params)
        }
        ClientRequest::VehicleModelRead(params) => {
            require(Capability::Read)?;
            read_own_model(engine, &params)
        }
        ClientRequest::VehicleColour(params) => {
            require(Capability::Config)?;
            colour_vehicle(engine, connection, params)
        }
        ClientRequest::VehicleGripper(params) => {
            require(Capability::Config)?;
            crate::gripper::set_gripper(engine, connection, params)
        }
        ClientRequest::GripperStatus(IdParams { id }) => {
            require(Capability::Read)?;
            crate::gripper::status(engine, &id)
        }
        ClientRequest::VehicleSimulated(params) => {
            require(Capability::Config)?;
            simulate_vehicle(engine, connection, &params)
        }
        ClientRequest::VehicleBookmarks(params) => {
            require(Capability::Config)?;
            bookmark_vehicle(engine, connection, params)
        }
        ClientRequest::VehicleDismiss(IdParams { id }) => {
            require(Capability::Config)?;
            dismiss_vehicle(engine, connection, &id)
        }
        ClientRequest::VehicleHide(params) => {
            require(Capability::Config)?;
            hide_vehicle(engine, connection, &params)
        }
        ClientRequest::VehicleDelete(IdParams { id }) => {
            require(Capability::Config)?;
            delete_vehicle(engine, connection, &id)
        }
        ClientRequest::VehicleForgetConnection(params) => {
            require(Capability::Config)?;
            forget_connection(engine, connection, &params)
        }
        ClientRequest::VehicleUseConnection(params) => {
            require(Capability::Control)?;
            use_connection(engine, &params)
        }
        ClientRequest::VehicleConnectionHistory(params) => {
            require(Capability::Read)?;
            to_value(&engine.connection_history(found(engine, &params.id)?, params.after_us))
        }
        ClientRequest::LinkAdd(params) => {
            require(Capability::Config)?;
            add_link(engine, connection, params)
        }
        ClientRequest::LinkRemove(IdParams { id }) => {
            require(Capability::Config)?;
            remove_link_asked(engine, connection, &id)
        }
        _ => Err(ApiError::new(
            ErrorKind::Internal,
            "not a vehicle or link method",
        )),
    }
}

/// Vehicles, heard ones first, then by name.
pub fn vehicles(engine: &Engine) -> Vec<VehicleDto> {
    let mut vehicles: Vec<VehicleDto> = engine
        .state
        .vehicles
        .values()
        .map(|vehicle| live_vehicle(engine, vehicle))
        .collect();
    vehicles.sort_by(|a, b| (a.presence as u8, &a.name).cmp(&(b.presence as u8, &b.name)));
    vehicles
}

/// A direct read uses the host's live heartbeat table, keeping unchanged
/// heartbeats out of the durable journal and entity version counter.
fn live_vehicle(engine: &Engine, vehicle: &uxduck_core::domain::vehicle::Vehicle) -> VehicleDto {
    let mut result = VehicleDto::from(vehicle);
    let ids: Vec<String> = std::iter::once(vehicle.id.clone())
        .chain(vehicle.aliases.iter().cloned())
        .collect();
    if let Some(at_us) = engine.system.vehicle_heartbeat_us(&ids) {
        result.last_heartbeat_us = result.last_heartbeat_us.max(at_us);
        result.heartbeat_age_ms = Some(
            engine
                .clock
                .now_us()
                .saturating_sub(result.last_heartbeat_us)
                / 1000,
        );
    }
    result
}

pub fn links(engine: &Engine) -> Vec<LinkDto> {
    let mut links: Vec<LinkDto> = engine.state.links.values().map(LinkDto::from).collect();
    links.sort_by_key(|link| link.created_at_us);
    links
}

/// A vehicle's telemetry, empty until it has sent any.
fn telemetry_of(engine: &Engine, id: &str) -> Result<Value, ApiError> {
    let vehicle = found(engine, id)?;
    let telemetry = engine.telemetry(&vehicle.id).cloned().unwrap_or_else(|| {
        uxduck_core::domain::telemetry::VehicleTelemetry {
            vehicle_id: vehicle.id.clone(),
            ..Default::default()
        }
    });
    let mut dto = uxduck_contracts::dto::telemetry::VehicleTelemetry {
        link_health: engine.link_health_of(&vehicle.id),
        ..uxduck_contracts::dto::telemetry::VehicleTelemetry::from(&telemetry)
    };
    // Each says so when it is not where the vehicle is (FB-313).
    crate::position_fix::mark_positions(&telemetry, &mut dto.positions);
    to_value(&dto)
}

fn found<'e>(
    engine: &'e Engine,
    id: &str,
) -> Result<&'e uxduck_core::domain::vehicle::Vehicle, ApiError> {
    engine
        .vehicle(id)
        .ok_or_else(|| ApiError::new(ErrorKind::NotFound, format!("no vehicle {id}")))
}

fn add_link(
    engine: &mut Engine,
    connection: ConnectionId,
    mut params: LinkAddParams,
) -> Result<Value, ApiError> {
    let actor = engine.actor(connection);
    let saved = if params.reuse {
        saved_at_same_address(engine, &params)
    } else {
        None
    };
    let Some(for_vehicle) = params.for_vehicle.take() else {
        return match saved {
            Some(id) => to_value(&reuse_link(engine, connection, &id, params.enable)?),
            None => to_value(&create_link(engine, actor, params)?),
        };
    };
    // Added on a vehicle's page (S261): a connection that hears vehicles,
    // which the page lists as waiting until it hears this one.
    let mut vehicle = found(engine, &for_vehicle)?.clone();
    if vehicle.replay {
        return Err(invalid("A replay's vehicle can't have connections added."));
    }
    let kind: LinkKind = params.kind.clone().into();
    if kind.is_forward()
        || kind.is_simulator()
        || matches!(kind, LinkKind::UsbReceiver {})
        || !params.carries.is_mavlink()
    {
        return Err(invalid(format!(
            "A connection added for {} must hear vehicles over MAVLink. Add a forward or a receiver from the Vehicles page.",
            vehicle.name
        )));
    }
    let link = match saved {
        Some(id) => reuse_link(engine, connection, &id, params.enable)?,
        None => create_link(engine, actor, params)?,
    };
    if !vehicle.added_links.contains(&link.id) {
        vehicle.added_links.push(link.id.clone());
        vehicle.version += 1;
        engine.commit(connection, Change::VehicleUpserted { vehicle });
    }
    to_value(&link)
}

/// The link already saved to the address `link/add` names, for its
/// `reuse` (FB-310): the oldest that carries the same and reaches the same
/// place, as connections from the account are matched (FB-318), serves the
/// same TCP port or opens the same serial device. A simulation or a forward
/// is never reused.
pub(crate) fn saved_at_same_address(engine: &Engine, params: &LinkAddParams) -> Option<String> {
    let kind: LinkKind = params.kind.clone().into();
    let carries: uxduck_core::domain::link::LinkCarries = params.carries.into();
    let place = crate::sync::reaches(&kind);
    engine
        .state
        .links
        .values()
        .filter(|l| l.carries == carries && l.from_link.is_none())
        .filter(|l| match (&kind, &l.kind) {
            (LinkKind::Serial { device, usb, .. }, LinkKind::Serial { .. }) => {
                engine.same_device(&l.kind, device.trim(), usb.as_ref())
            }
            // A TCP server here serves its port on every address it listens
            // on, so the port is the place.
            (LinkKind::TcpServer { port, .. }, LinkKind::TcpServer { port: other, .. }) => {
                port == other
            }
            _ => place.is_some() && crate::sync::reaches(&l.kind) == place,
        })
        .min_by_key(|l| l.created_at_us)
        .map(|l| l.id.clone())
}

/// A saved link `link/add` reuses (FB-310): its settings left as they
/// are, turned on only when `enable` asks, and said to be reused.
fn reuse_link(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
    enable: bool,
) -> Result<LinkDto, ApiError> {
    if enable
        && engine
            .state
            .links
            .get(id)
            .is_some_and(|l| l.status.is_off())
    {
        enable_link(engine, connection, id)?;
    }
    let link = engine
        .state
        .links
        .get(id)
        .ok_or_else(|| ApiError::new(ErrorKind::NotFound, format!("no link {id}")))?;
    Ok(LinkDto {
        reused: true,
        ..LinkDto::from(link)
    })
}

/// `vehicle/forgetConnection`: takes a connection off a vehicle's page
/// (S261), the route kept from before and its having been added for the
/// vehicle. Discovery still decides: heard again, it comes back. One heard
/// in this run stays, because the data plane would bring it back at once.
fn forget_connection(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &uxduck_contracts::dto::vehicle::VehicleForgetConnectionParams,
) -> Result<Value, ApiError> {
    let mut vehicle = found(engine, &params.id)?.clone();
    let link_id = params.link_id.as_str();
    let name = engine
        .state
        .links
        .get(link_id)
        .map_or_else(|| link_id.to_owned(), |link| link.name.clone());
    if engine
        .state
        .links
        .get(link_id)
        .is_some_and(|link| link.kind.is_simulator())
    {
        return Err(invalid(format!(
            "{name} is {}'s simulation. It goes when the simulation is deleted.",
            vehicle.name
        )));
    }
    if vehicle.connections.as_ref().is_some_and(|c| {
        c.routes
            .iter()
            .any(|route| route.link_id == link_id && !route.remembered)
    }) {
        return Err(ApiError::new(
            ErrorKind::Busy,
            format!(
                "{name} has heard {} since UXDuck started, so it stays. Forget is for a connection not heard since then.",
                vehicle.name
            ),
        ));
    }
    if !crate::vehicles::drop_link(&mut vehicle, link_id) {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!("{} has no connection {name}.", vehicle.name),
        ));
    }
    // Last heard on it: on another connection it has, else on none.
    if vehicle.link_id == link_id {
        let (link, peer) = vehicle
            .connections
            .as_ref()
            .and_then(|c| c.routes.first())
            .map_or_default(|route| (route.link_id.clone(), route.peer.clone()));
        vehicle.link_id = link;
        vehicle.peer = peer;
    }
    vehicle.version += 1;
    let dto = VehicleDto::from(&vehicle);
    engine.commit(connection, Change::VehicleUpserted { vehicle });
    to_value(&dto)
}

/// `vehicle/useConnection`: a person's switch of a vehicle to one of its
/// connections now (S261). The data plane moves it at once, armed or busy,
/// and keeps it there until that connection stops answering. One that
/// cannot carry commands to the vehicle now is refused, saying why.
fn use_connection(
    engine: &mut Engine,
    params: &uxduck_contracts::dto::vehicle::VehicleUseConnectionParams,
) -> Result<Value, ApiError> {
    let vehicle = found(engine, &params.id)?.clone();
    let link_id = params.link_id.as_str();
    let name = engine
        .state
        .links
        .get(link_id)
        .map_or_else(|| link_id.to_owned(), |link| link.name.clone());
    let routes: Vec<_> = vehicle
        .connections
        .iter()
        .flat_map(|c| &c.routes)
        .filter(|route| route.link_id == link_id && !route.remembered)
        .collect();
    if routes.is_empty() {
        return Err(ApiError::new(
            ErrorKind::NotFound,
            format!(
                "{name} has not heard {} since UXDuck started, so it cannot be switched to.",
                vehicle.name
            ),
        ));
    }
    if !routes.iter().any(|route| route.reachable) {
        return Err(ApiError::new(
            ErrorKind::Busy,
            format!("{name} is not answering {} now.", vehicle.name),
        ));
    }
    if !routes.iter().any(|route| route.reachable && route.writable) {
        return Err(ApiError::new(
            ErrorKind::Busy,
            format!(
                "{name} only receives from {}, so it cannot carry its commands.",
                vehicle.name
            ),
        ));
    }
    engine.links.use_connection(&vehicle.id, link_id);
    to_value(&VehicleDto::from(&vehicle))
}

/// Checks and creates a link, and opens it.
pub(crate) fn create_link(
    engine: &mut Engine,
    actor: uxduck_core::events::Actor,
    mut params: LinkAddParams,
) -> Result<LinkDto, ApiError> {
    let from_link = params.from_link.take();
    create_link_from(engine, actor, params, from_link)
}

/// [`create_link`] under a given id: a connection from the account (C2)
/// keeps its id on every computer that uses it, and is marked as the
/// account's (FB-318). Not opened, it is added turned off, as
/// `link/disable` leaves one.
pub(crate) fn create_link_as(
    engine: &mut Engine,
    actor: uxduck_core::events::Actor,
    params: LinkAddParams,
    id: &str,
    open: bool,
) -> Result<LinkDto, ApiError> {
    create_link_inner(engine, actor, params, None, Some((id, open)))
}

/// [`create_link`], for a forward that carries only `from_link`'s traffic
/// and goes with it (S102).
pub(crate) fn create_link_from(
    engine: &mut Engine,
    actor: uxduck_core::events::Actor,
    params: LinkAddParams,
    from_link: Option<String>,
) -> Result<LinkDto, ApiError> {
    create_link_inner(engine, actor, params, from_link, None)
}

#[allow(
    clippy::too_many_lines,
    reason = "one checked path from what was asked to a link, opened or not"
)]
fn create_link_inner(
    engine: &mut Engine,
    actor: uxduck_core::events::Actor,
    params: LinkAddParams,
    from_link: Option<String>,
    from_account: Option<(&str, bool)>,
) -> Result<LinkDto, ApiError> {
    let kind: LinkKind = params.kind.into();
    if let Some(source) = &from_link {
        if !kind.is_forward() || !params.vehicle_filter.is_empty() {
            return Err(invalid(
                "fromLink requires a UDP forward without a vehicle filter",
            ));
        }
        let Some(source) = engine.state.links.get(source) else {
            return Err(invalid("the simulation to forward no longer exists"));
        };
        if !source.kind.is_simulator() {
            return Err(invalid("fromLink must name a simulated vehicle's link"));
        }
    }
    let default_name = check_kind(engine, &kind, None)?;
    let kind = crate::sim::assign_instance(engine, kind)?;
    let name = params
        .name
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or(default_name);
    let kind_is_forward = kind.is_forward();
    let vehicle_filter: Vec<String> = if kind_is_forward {
        params
            .vehicle_filter
            .into_iter()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    crate::forwarding::check(engine, &kind, from_link.as_deref(), &vehicle_filter, None)?;
    // A receiver's traffic (S172): SBS-1 over TCP, GDL90 over UDP or serial;
    // read-only, since nothing is sent to a receiver.
    // A stick's decoder speaks SBS-1, whatever was asked (S173).
    let carries: uxduck_core::domain::link::LinkCarries =
        if matches!(kind, LinkKind::UsbReceiver {}) {
            uxduck_core::domain::link::LinkCarries::Sbs
        } else {
            params.carries.into()
        };
    let suits = match carries {
        uxduck_core::domain::link::LinkCarries::Mavlink => true,
        uxduck_core::domain::link::LinkCarries::Sbs => {
            matches!(
                kind,
                LinkKind::TcpClient { .. } | LinkKind::TcpServer { .. } | LinkKind::UsbReceiver {}
            )
        }
        uxduck_core::domain::link::LinkCarries::Gdl90 => matches!(
            kind,
            LinkKind::UdpListen { .. } | LinkKind::UdpClient { .. } | LinkKind::Serial { .. }
        ),
    };
    if !suits {
        return Err(invalid(
            "SBS-1 comes over TCP, and GDL90 over UDP or a serial port",
        ));
    }
    let policy = if carries.is_mavlink() {
        params.policy.map_or_default(Into::into)
    } else {
        uxduck_core::domain::link::LinkPolicy::Read
    };
    let open = from_account.is_none_or(|(_, open)| open);
    let link = Link {
        id: from_account.map_or_else(
            || format!("li{}", &engine.random.token()[..16]),
            |(id, _)| id.to_owned(),
        ),
        name,
        kind,
        policy,
        topology: params.topology.map_or_default(Into::into),
        status: if open {
            LinkStatus::Configured
        } else {
            LinkStatus::Disabled
        },
        status_detail: None,
        status_error: None,
        down_since_monotonic_us: None,
        keeps_failing: false,
        vehicle_filter,
        from_link: from_link.filter(|_| kind_is_forward),
        keep_alive: params.keep_alive,
        carries,
        launch: None,
        paused: false,
        scenery_hit: None,
        signing: None,
        signing_seen: None,
        faults: Vec::new(),
        battery_before: uxduck_core::domain::link::ParameterValues::default(),
        from_account: from_account.is_some(),
        created_at_us: engine.clock.now_us(),
        version: 1,
    };
    engine.commit_as(actor, Change::LinkUpserted { link: link.clone() });
    if open {
        engine.stop_detecting_for_link(&link.kind);
        engine.links.open(&link);
        engine.begin_launch(&link.id);
        if link.kind.is_forward() {
            engine.suggest_start_at_login();
        }
    }
    let link = engine.state.links.get(&link.id).unwrap_or(&link);
    Ok(LinkDto::from(link))
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::InvalidValue, message)
}

fn link_conflict(link: &Link, message: impl Into<String>) -> ApiError {
    let mut error = invalid(message);
    error.data.conflicting_link_id = Some(link.id.clone().into_boxed_str());
    error
}

fn is_ip(host: &str) -> bool {
    host.parse::<std::net::IpAddr>().is_ok()
}

/// What a link of this kind is called unless named: a listener by its port
/// ("UDP 15010", "TCP 5760"), a client by its address ("TCP
/// 127.0.0.1:5760", "UDP 192.168.4.1:14550"), "Serial ttyACM0", "Forward to
/// 127.0.0.1:14550". A simulator's name comes from the simulation manager.
pub(crate) fn default_name(kind: &LinkKind) -> Option<String> {
    match kind {
        LinkKind::UdpListen { port, .. } => Some(format!("UDP {port}")),
        LinkKind::Serial { device, .. } => {
            let short = device.rsplit(['/', '\\']).next().unwrap_or(device);
            Some(format!("Serial {short}"))
        }
        LinkKind::TcpClient { host, port } => Some(format!("TCP {host}:{port}")),
        LinkKind::TcpServer { port, .. } => Some(format!("TCP {port}")),
        LinkKind::UdpClient { host, port } => Some(format!("UDP {host}:{port}")),
        LinkKind::UdpForward { host, port } => Some(format!("Forward to {host}:{port}")),
        LinkKind::Simulator { .. } => None,
        LinkKind::UsbReceiver {} => Some("USB receiver stick".into()),
    }
}

/// The default name of a serial link among the others: two can have had one
/// path, each for its own USB device, so the later is "Serial ttyACM0 (2)".
pub(crate) fn serial_name(engine: &Engine, kind: &LinkKind, except: Option<&str>) -> String {
    let name = default_name(kind).unwrap_or_default();
    let taken = |name: &str| {
        engine
            .state
            .links
            .values()
            .any(|l| Some(l.id.as_str()) != except && l.name == name)
    };
    let mut free = name.clone();
    let mut n = 1;
    while taken(&free) {
        n += 1;
        free = format!("{name} ({n})");
    }
    free
}

/// Whether a link still has its default name, numbered or not, so nobody
/// named it.
pub(crate) fn has_default_name(link: &Link) -> bool {
    default_name(&link.kind).is_some_and(|name| {
        link.name.strip_prefix(&name).is_some_and(|rest| {
            rest.is_empty()
                || rest
                    .strip_prefix(" (")
                    .and_then(|rest| rest.strip_suffix(')'))
                    .is_some_and(|n| n.parse::<u32>().is_ok_and(|n| n >= 2))
        })
    })
}

/// Checks a link's kind against the others and the host (ADR-0004 port
/// ownership and routing rules), leaving out the link being changed
/// (`except`). Returns the default name.
pub(crate) fn check_kind(
    engine: &Engine,
    kind: &LinkKind,
    except: Option<&str>,
) -> Result<String, ApiError> {
    if engine.config.capabilities.runs_in == RunsIn::Browser && !kind.is_simulator() {
        return Err(invalid(
            "UXDuck Web runs only simulated vehicles. Real ones connect through UXDuck Desktop",
        ));
    }
    let links: Vec<&Link> = engine
        .state
        .links
        .values()
        .filter(|l| except != Some(l.id.as_str()))
        .collect();
    // Off links keep their settings, not their ports. Configured, down and
    // port-in-use links still reserve them: their data plane may retry.
    let listener_on = |port: u16| {
        links.iter().copied().find(|l| {
            !l.status.is_off()
                && matches!(&l.kind, LinkKind::UdpListen { port: p, .. } if *p == port)
        })
    };
    match kind {
        LinkKind::UdpListen { host, port } => {
            check_udp_listen(engine, &links, host, *port, listener_on(*port))?;
            Ok(default_name(kind).unwrap_or_default())
        }
        LinkKind::Serial { device, baud, usb } => {
            if device.trim().is_empty() || *baud == 0 {
                return Err(invalid("a serial link needs a device and a baud rate"));
            }
            let taken = links
                .iter()
                .find(|l| engine.same_device(&l.kind, device, usb.as_ref()));
            if let Some(other) = taken {
                return Err(link_conflict(
                    other,
                    format!("\"{}\" already uses {device}", other.name),
                ));
            }
            Ok(serial_name(engine, kind, except))
        }
        // One stick at a time (S173): the decoder takes the first it finds.
        LinkKind::UsbReceiver {} => {
            if links
                .iter()
                .any(|l| matches!(l.kind, LinkKind::UsbReceiver {}))
            {
                return Err(invalid("a USB receiver stick is already added"));
            }
            Ok(default_name(kind).unwrap_or_default())
        }
        LinkKind::TcpClient { host, port } => {
            if host.trim().is_empty() || *port == 0 {
                return Err(invalid(
                    "a TCP link needs a host and a port from 1 to 65535",
                ));
            }
            Ok(default_name(kind).unwrap_or_default())
        }
        LinkKind::TcpServer { host, port } => {
            let name = check_tcp_server(&links, kind, host, *port)?;
            check_own_address(engine, host, *port)?;
            Ok(name)
        }
        LinkKind::UdpClient { host, port } => check_udp_client(
            engine,
            &links,
            kind,
            host,
            *port,
            listener_on(*port).is_some(),
        ),
        LinkKind::UdpForward { host, port } => {
            if *port == 0 || !(is_ip(host) || host == "localhost") {
                return Err(invalid(
                    "a forward needs an IP address and a port from 1 to 65535",
                ));
            }
            // Never forward into our own listener: every frame would loop.
            if let Some(listener) = listener_on(*port)
                && engine.system.is_local_address(host)
            {
                return Err(link_conflict(
                    listener,
                    format!(
                        "{host}:{port} is one of this daemon's own listeners (\"{}\"). Turn that link off or choose another port. Forwarding there would loop",
                        listener.name
                    ),
                ));
            }
            Ok(default_name(kind).unwrap_or_default())
        }
        LinkKind::Simulator { .. } => crate::sim::check(engine, &links, kind),
    }
}

/// A UDP listener: an IP address of this computer, one link per port, and
/// never on a port another link sends to here, where every frame would loop.
fn check_udp_listen(
    engine: &Engine,
    links: &[&Link],
    host: &str,
    port: u16,
    listener: Option<&Link>,
) -> Result<(), ApiError> {
    if port == 0 || !is_ip(host) {
        return Err(invalid(
            "a UDP link needs an IP address and a port from 1 to 65535",
        ));
    }
    if let Some(listener) = listener {
        return Err(link_conflict(
            listener,
            format!("\"{}\" already listens on port {port}", listener.name),
        ));
    }
    let sent_here = links.iter().find(|l| {
        !l.status.is_off() && matches!(&l.kind, LinkKind::UdpForward { host: to, port: p } | LinkKind::UdpClient { host: to, port: p }
            if *p == port && engine.system.is_local_address(to))
    });
    if let Some(sender) = sent_here {
        return Err(link_conflict(
            sender,
            format!(
                "\"{}\" already sends to port {port} on this machine. Turn that link off or choose another port. Listening there would loop",
                sender.name
            ),
        ));
    }
    check_own_address(engine, host, port)?;
    engine.system.check_udp_bind(host, port).map_err(|refused| {
        if refused.in_use() {
            ApiError::new(ErrorKind::PortInUse, refused.words)
        } else {
            invalid(refused.words)
        }
    })
}

/// A listener's address must be one of this computer's. People often enter
/// the vehicle's own, such as a Tailscale or radio address; the error says
/// so and suggests every address instead.
fn check_own_address(engine: &Engine, host: &str, port: u16) -> Result<(), ApiError> {
    let ours = host
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
        || engine.system.is_local_address(host);
    if ours {
        return Ok(());
    }
    let mut error = invalid(crate::runtime::not_local_message(host, port));
    error.data.suggested_host = Some("0.0.0.0".into());
    Err(error)
}

/// A TCP listener: an IP address, and one link per port.
fn check_tcp_server(
    links: &[&Link],
    kind: &LinkKind,
    host: &str,
    port: u16,
) -> Result<String, ApiError> {
    if port == 0 || !is_ip(host) {
        return Err(invalid(
            "a TCP server needs an IP address and a port from 1 to 65535",
        ));
    }
    let taken = links
        .iter()
        .find(|l| matches!(&l.kind, LinkKind::TcpServer { port: p, .. } if *p == port));
    if let Some(other) = taken {
        return Err(link_conflict(
            other,
            format!("\"{}\" already listens on TCP port {port}", other.name),
        ));
    }
    Ok(default_name(kind).unwrap_or_default())
}

/// A UDP client: never into one of our own listeners, where every frame
/// would loop, and one link per server.
fn check_udp_client(
    engine: &Engine,
    links: &[&Link],
    kind: &LinkKind,
    host: &str,
    port: u16,
    listened_on: bool,
) -> Result<String, ApiError> {
    if host.trim().is_empty() || port == 0 {
        return Err(invalid(
            "a UDP client needs a host and a port from 1 to 65535",
        ));
    }
    if listened_on && engine.system.is_local_address(host) {
        return Err(invalid(format!(
            "{host}:{port} is one of this daemon's own listeners. Connecting there would loop"
        )));
    }
    let duplicate = links.iter().find(
        |l| matches!(&l.kind, LinkKind::UdpClient { host: h, port: p } if h == host && *p == port),
    );
    if let Some(other) = duplicate {
        return Err(link_conflict(
            other,
            format!("\"{}\" already connects to {host}:{port}", other.name),
        ));
    }
    Ok(default_name(kind).unwrap_or_default())
}

/// Turns a link on again after the user, or loop detection, turned it off.
fn enable_link(engine: &mut Engine, connection: ConnectionId, id: &str) -> Result<Value, ApiError> {
    let Some(mut link) = engine.state.links.get(id).cloned() else {
        return Err(ApiError::new(ErrorKind::NotFound, format!("no link {id}")));
    };
    // A simulation from the last run starts as "Start again" starts it.
    if link.status == LinkStatus::Stopped {
        return crate::sim::restart(engine, connection, id);
    }
    if link.status.is_off() {
        // Other links may have claimed this address while this one was off.
        // Refuse before saving or opening anything, leaving its switch off.
        check_kind(engine, &link.kind, Some(id))?;
        link.status = LinkStatus::Configured;
        link.status_detail = None;
        link.status_error = None;
        link.down_since_monotonic_us = None;
        link.keeps_failing = false;
        link.version += 1;
        engine.commit(connection, Change::LinkUpserted { link: link.clone() });
        if !link.carries.is_mavlink() {
            engine.traffic_sources_changed();
        }
        engine.stop_detecting_for_link(&link.kind);
        engine.links.open(&link);
    }
    engine.resolve(&format!("link-loop:{id}"));
    to_value(&LinkDto::from(&link))
}

/// `link/disable`: closes the link and keeps it, with its settings, until
/// `link/enable`. Its vehicles go offline, as a removed link's do.
fn disable_link(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    let Some(mut link) = engine.state.links.get(id).cloned() else {
        return Err(ApiError::new(ErrorKind::NotFound, format!("no link {id}")));
    };
    if link.kind.is_simulator() {
        return Err(ApiError::new(
            ErrorKind::InvalidValue,
            "Stop the simulation instead. A simulated vehicle can't be turned off.",
        ));
    }
    if link.status != LinkStatus::Disabled {
        engine.links.close(id);
        link.status = LinkStatus::Disabled;
        link.status_detail = None;
        link.status_error = None;
        link.down_since_monotonic_us = None;
        link.keeps_failing = false;
        link.version += 1;
        engine.commit(connection, Change::LinkUpserted { link: link.clone() });
        if !link.carries.is_mavlink() {
            engine.traffic_sources_changed();
        }
        vehicles_offline(engine, connection, id);
        engine.resolve(&format!("link-loop:{id}"));
        engine.refresh_wake_lock();
    }
    to_value(&LinkDto::from(&link))
}

/// The vehicles a link carries (FB-395): heard on it last, or with a route
/// on it heard in this run of UXDuck.
fn vehicles_on_link<'e>(
    engine: &'e Engine,
    link_id: &'e str,
) -> impl Iterator<Item = &'e uxduck_core::domain::vehicle::Vehicle> {
    engine.state.vehicles.values().filter(move |v| {
        v.link_id == link_id
            || v.connections.as_ref().is_some_and(|c| {
                c.routes
                    .iter()
                    .any(|route| route.link_id == link_id && !route.remembered)
            })
    })
}

/// Why an agent or a plugin may not turn a link off, checked before anyone
/// is asked to allow it and again when it runs (FB-395): a
/// link there is no such link of, a simulation's, which `sim/stop` ends,
/// and one that carries an armed vehicle. No approval lets it through.
pub(crate) fn agent_disable_refusal(engine: &Engine, id: &str) -> Option<ApiError> {
    let Some(link) = engine.state.links.get(id) else {
        return Some(ApiError::new(ErrorKind::NotFound, format!("no link {id}")));
    };
    if link.kind.is_simulator() {
        return Some(ApiError::new(
            ErrorKind::InvalidValue,
            "Stop the simulation instead. A simulated vehicle can't be turned off.",
        ));
    }
    armed_refusal(
        engine,
        link,
        "stays on",
        "Turning it off would cut UXDuck off from a vehicle that may be moving.",
    )
}

/// Why an agent or a plugin may not make a change to a link that reopens it
/// (UXD-402), checked before anyone is asked to allow it and again when it
/// runs: the link carries an armed vehicle. No approval lets it through. A
/// change that does not reopen the link, such as a new name, is not checked.
pub(crate) fn agent_update_refusal(engine: &Engine, params: &LinkUpdateParams) -> Option<ApiError> {
    if !update_would_reopen(engine, params) {
        return None;
    }
    let link = engine.state.links.get(&params.id)?;
    armed_refusal(
        engine,
        link,
        "stays as it is",
        "Changing how it connects could cut UXDuck off from a vehicle that may be moving.",
    )
}

/// The refusal for a link that carries an armed vehicle (FB-395, UXD-402),
/// naming them, what happens to the link instead and why.
fn armed_refusal(engine: &Engine, link: &Link, stays: &str, why: &str) -> Option<ApiError> {
    let mut armed: Vec<String> = vehicles_on_link(engine, &link.id)
        .filter(|v| v.armed)
        .map(|v| v.name.clone())
        .collect();
    if armed.is_empty() {
        return None;
    }
    armed.sort();
    let names = crate::preflight::and_list(&armed);
    let (is, them) = if armed.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    Some(ApiError::new(
        ErrorKind::CapabilityDenied,
        format!(
            "The connection {} {stays}, because {names} {is} armed. {why} Disarm {them} first.",
            link.name
        ),
    ))
}

/// The vehicles turning a link off would leave with no connection to send
/// commands on (FB-395): online now, with no other connection that answers
/// and may send.
pub(crate) fn left_without_commands(engine: &Engine, id: &str) -> Vec<String> {
    let mut names: Vec<String> = vehicles_on_link(engine, id)
        .filter(|v| v.presence != uxduck_core::domain::vehicle::Presence::Offline)
        .filter(|v| {
            !v.connections.as_ref().is_some_and(|c| {
                c.routes
                    .iter()
                    .any(|route| route.link_id != id && route.reachable && route.writable)
            })
        })
        .map(|v| v.name.clone())
        .collect();
    names.sort();
    names
}

/// The link `link/update` changes, refused when it has moved on from the
/// version the caller saw, so a change made meanwhile elsewhere isn't undone
/// (FB-287). No version, no check.
fn link_to_update(engine: &Engine, id: &str, expected: Option<u64>) -> Result<Link, ApiError> {
    let Some(link) = engine.state.links.get(id) else {
        return Err(ApiError::new(ErrorKind::NotFound, format!("no link {id}")));
    };
    if expected.is_some_and(|expected| expected != link.version) {
        let mut error = ApiError::new(
            ErrorKind::VersionConflict,
            "This link changed. Check it and try again.",
        );
        error.data.current_version = Some(link.version);
        return Err(error);
    }
    Ok(link.clone())
}

/// `link/update`: changes a link in place. A new kind is checked as a new
/// link's is, leaving this link out; the link keeps its id, so its vehicles
/// stay its vehicles. A new kind reopens it (its vehicles go offline until
/// heard again); a new policy or filter changes the open link's role; a
/// name, a topology or keep-alive are only saved.
fn update_link(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &LinkUpdateParams,
) -> Result<Value, ApiError> {
    let (before, mut link) = planned_update(engine, params)?;
    if link == before {
        return to_value(&LinkDto::from(&before));
    }
    crate::forwarding::check_update(engine, &before, &link)?;
    let moved = link.kind != before.kind;
    let reopens = reopens(&before, &link);
    if reopens && moved {
        link.status = LinkStatus::Configured;
        link.status_detail = None;
        link.status_error = None;
        link.down_since_monotonic_us = None;
        link.keeps_failing = false;
    }
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    if reopens {
        engine.stop_detecting_for_link(&link.kind);
        engine.links.update(&link);
        if moved {
            vehicles_offline(engine, connection, &link.id);
        }
    }
    if link.kind.is_forward() && !before.kind.is_forward() {
        engine.suggest_start_at_login();
    }
    let link = engine.state.links.get(&link.id).unwrap_or(&link);
    to_value(&LinkDto::from(link))
}

/// Whether a changed link is reopened: a new kind, policy or filter on a
/// link that is on goes to the data plane's `LinkPort::update`, which may
/// close it and open it again, and a new kind takes its vehicles offline
/// until they are heard again. A new name, topology or keep-alive is only
/// saved, and a link that is off stays off.
fn reopens(before: &Link, after: &Link) -> bool {
    !after.status.is_off()
        && (after.kind != before.kind
            || after.policy != before.policy
            || after.vehicle_filter != before.vehicle_filter)
}

/// Whether `link/update` would reopen its link now (UXD-402), so an agent's
/// or a plugin's always asks the person and is refused while a vehicle on
/// the link is armed. One that would be refused as it stands counts when
/// it sets a kind, a policy or a filter on a link that is on, so no refusal
/// that later clears lets it through unasked. A simulated vehicle's link
/// never does, since it takes only a new name.
pub(crate) fn update_would_reopen(engine: &Engine, params: &LinkUpdateParams) -> bool {
    match planned_update(engine, params) {
        Ok((before, after)) => reopens(&before, &after),
        Err(_) => {
            engine
                .state
                .links
                .get(&params.id)
                .is_some_and(|link| !link.status.is_off() && !link.kind.is_simulator())
                && (params.kind.is_some()
                    || params.policy.is_some()
                    || params.vehicle_filter.is_some())
        }
    }
}

/// The link as it is and as `link/update` would leave it, each change
/// checked as `update_link` applies it, with nothing saved or opened.
fn planned_update(engine: &Engine, params: &LinkUpdateParams) -> Result<(Link, Link), ApiError> {
    let params = params.clone();
    let before = link_to_update(engine, &params.id, params.expected_version)?;
    let more_than_name = params.kind.is_some()
        || params.policy.is_some()
        || params.topology.is_some()
        || params.vehicle_filter.is_some()
        || params.keep_alive.is_some();
    if before.kind.is_simulator() && more_than_name {
        return Err(invalid(
            "a simulated vehicle's link takes only a new name. How it runs is set when the simulation starts",
        ));
    }
    let mut link = before.clone();
    if let Some(kind) = params.kind {
        let kind: LinkKind = kind.into();
        if kind.is_simulator() {
            return Err(invalid(
                "a link cannot become a simulated vehicle. Start one instead",
            ));
        }
        if before.from_link.is_some() && !kind.is_forward() {
            return Err(invalid("a simulation's forward must stay a UDP forward"));
        }
        if kind != before.kind {
            let name = check_kind(engine, &kind, Some(&before.id))?;
            // A link still called what its kind made it follows the new kind.
            if has_default_name(&before) {
                link.name = name;
            }
            link.kind = kind;
        }
    }
    if let Some(name) = params.name {
        let name = name.trim();
        if name.chars().count() > 64 {
            return Err(invalid("a link name has at most 64 characters"));
        }
        if !name.is_empty() {
            name.clone_into(&mut link.name);
        } else if matches!(link.kind, LinkKind::Serial { .. }) {
            link.name = serial_name(engine, &link.kind, Some(&link.id));
        } else if let Some(name) = default_name(&link.kind) {
            link.name = name;
        }
    }
    if let Some(policy) = params.policy {
        link.policy = policy.into();
    }
    if let Some(topology) = params.topology {
        link.topology = topology.into();
    }
    if let Some(filter) = params.vehicle_filter {
        if link.from_link.is_some() && !filter.is_empty() {
            return Err(invalid(
                "a simulation's forward cannot have a vehicle filter",
            ));
        }
        link.vehicle_filter = if link.kind.is_forward() {
            filter
                .into_iter()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect()
        } else {
            Vec::new()
        };
    } else if !link.kind.is_forward() {
        link.vehicle_filter.clear();
    }
    if let Some(keep_alive) = params.keep_alive {
        link.keep_alive = keep_alive;
    }
    Ok((before, link))
}

/// The vehicles heard on a link are offline once it closes: nothing on it
/// reports them again until it opens. They are remembered, name and all.
pub(crate) fn vehicles_offline(engine: &mut Engine, connection: ConnectionId, link_id: &str) {
    let on_link: Vec<_> = engine
        .state
        .vehicles
        .values()
        .filter(|v| {
            v.link_id == link_id && v.presence != uxduck_core::domain::vehicle::Presence::Offline
        })
        .cloned()
        .collect();
    for mut vehicle in on_link {
        if let Some(connections) = &mut vehicle.connections {
            for route in &mut connections.routes {
                if route.link_id == link_id {
                    route.reachable = false;
                    route.selected = false;
                    route.telemetry = false;
                    route.reason = "Connection unavailable".into();
                }
            }
            if let Some(route) = connections
                .routes
                .iter()
                .find(|r| r.reachable && r.writable)
                .or_else(|| connections.routes.iter().find(|r| r.reachable))
            {
                vehicle.link_id.clone_from(&route.link_id);
                vehicle.peer.clone_from(&route.peer);
                connections.command_available = route.writable;
                continue; // The data plane publishes the authoritative selection.
            }
            connections.command_available = false;
        }
        vehicle.presence = uxduck_core::domain::vehicle::Presence::Offline;
        vehicle.version += 1;
        engine.commit(connection, Change::VehicleUpserted { vehicle });
    }
}

fn serial_ports(engine: &Engine) -> SerialListResult {
    SerialListResult {
        ports: engine
            .system
            .serial_ports()
            .into_iter()
            .map(|p| SerialPort {
                board: p
                    .usb
                    .as_ref()
                    .and_then(|usb| uxduck_mavlink::usb_ids::lookup(usb.vendor_id, usb.product_id))
                    .filter(|known| {
                        known.kind == uxduck_mavlink::usb_ids::UsbKind::FlightController
                    })
                    .map(|known| known.name.to_owned()),
                device: p.device,
                usb: p.usb.as_ref().map(Into::into),
                description: p.description,
            })
            .collect(),
    }
}

/// Closes the link; the live records of unsaved vehicles on it go, saved
/// vehicles stay, offline (ADR-0004: removing a link never deletes a profile).
/// Hides a vehicle until it is saved or the daemon restarts.
fn dismiss_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    let mut vehicle = found(engine, id)?.clone();
    vehicle.dismissed = true;
    vehicle.version += 1;
    let result = VehicleDto::from(&vehicle);
    engine.commit(connection, Change::VehicleUpserted { vehicle });
    to_value(&result)
}

/// `vehicle/hide` (S247): an offline vehicle out of every list until it is
/// seen again or unhidden, kept with everything it has. A replay vehicle
/// goes with its replay instead.
fn hide_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &uxduck_contracts::dto::vehicle::VehicleHideParams,
) -> Result<Value, ApiError> {
    let mut vehicle = found(engine, &params.id)?.clone();
    if vehicle.replay {
        return Err(ApiError::new(
            ErrorKind::InvalidValue,
            "a replay vehicle goes when its replay closes. Hide the vehicle it replays",
        ));
    }
    // Only one that is gone can be hidden: hidden while heard, it would be
    // shown again at once (maintainer, 2026-10-30).
    if params.hidden && vehicle.presence != uxduck_core::domain::vehicle::Presence::Offline {
        return Err(ApiError::new(
            ErrorKind::Busy,
            format!(
                "{} is still connected. You can hide it once it goes offline.",
                vehicle.name
            ),
        ));
    }
    if vehicle.hidden != params.hidden {
        vehicle.hidden = params.hidden;
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// Forgets an offline vehicle. A vehicle still heard would vanish while it
/// flies: its link reports only changes, so nothing would bring it back.
fn delete_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    let vehicle = found(engine, id)?;
    if vehicle.presence != uxduck_core::domain::vehicle::Presence::Offline {
        return Err(ApiError::new(
            ErrorKind::Busy,
            format!(
                "{} is still connected. You can delete it once it goes offline.",
                vehicle.name
            ),
        ));
    }
    let id = vehicle.id.clone();
    let own_model = vehicle.own_model.clone();
    // Deleted, it is not flying: an open flight of it ends.
    let now = engine.clock.now_us();
    engine.end_flights_of(&id, now);
    engine.commit(connection, Change::VehicleRemoved { id });
    engine.forget_own_model(own_model.as_ref());
    Ok(json!({}))
}

/// `vehicle/save`: keeps it, renamed or moved in or out of the account (a
/// simulated vehicle is only renamed);
/// a new name goes in its history (S69).
fn save_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleSaveParams {
        id,
        name,
        local_only,
    }: VehicleSaveParams,
) -> Result<Value, ApiError> {
    let mut before = found(engine, &id)?.clone();
    // A replay vehicle is a view of its original (ADR-0039 R3, S238): its
    // original is the one renamed. With none here, the name is the
    // replay's, for as long as it is open.
    if before.replay {
        let original = before
            .replay_of
            .clone()
            .and_then(|of| engine.state.vehicles.get(&of).cloned());
        if let Some(original) = original {
            before = original;
        } else {
            let Some(name) = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) else {
                return to_value(&VehicleDto::from(&before));
            };
            if name.chars().count() > 64 {
                return Err(ApiError::new(
                    ErrorKind::InvalidValue,
                    "a vehicle name has up to 64 characters",
                ));
            }
            let renamed = engine
                .rename_replay_vehicle(&before.id, name)
                .unwrap_or(before);
            return to_value(&VehicleDto::from(&renamed));
        }
    }
    let mut vehicle = before.clone();
    if let Some(name) = name {
        let name = name.trim();
        if name.chars().count() > 64 {
            return Err(ApiError::new(
                ErrorKind::InvalidValue,
                "a vehicle name has up to 64 characters",
            ));
        }
        // An empty name puts back one nobody chose: a type name, or a
        // simulation's "Sim n" (maintainer, 2026-10-07; callsigns
        // 2026-10-10; simulations 2026-10-28; type names 2026-11-29).
        vehicle.name = if name.is_empty() {
            engine.unchosen_name(&vehicle.link_id, &vehicle.vehicle_type, Some(&vehicle.id))
        } else {
            name.to_owned()
        };
    }
    if let Some(local_only) = local_only {
        vehicle.local_only = local_only;
    }
    // A simulated vehicle is only renamed: kept, it would outlive its
    // simulation, which ends only with Stop (maintainer, 2026-10-07).
    let simulated = engine
        .state
        .links
        .get(&vehicle.link_id)
        .is_some_and(|link| link.kind.is_simulator());
    if !simulated {
        vehicle.saved = true;
    }
    vehicle.dismissed = false;
    vehicle.version += 1;
    let result = VehicleDto::from(&vehicle);
    let after = vehicle.clone();
    engine.commit(connection, Change::VehicleUpserted { vehicle });
    engine.record_vehicle_change(Some(&before), &after);
    to_value(&result)
}

/// `vehicle/label`: labels on and off several vehicles (S106). A label
/// matches in any case; a new one takes the spelling already in use on
/// another vehicle, unless this call takes that spelling off, which is how
/// "survey" becomes "Survey". Every vehicle is checked before any changes,
/// so a bad id or an empty label changes nothing. A vehicle carries any
/// number of labels, and a label is a name of any length. Not in the
/// history: a label is the person's organisation, not something that
/// happened to it.
fn label_vehicles(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleLabelParams { ids, add, remove }: VehicleLabelParams,
) -> Result<Value, ApiError> {
    let clean = |label: &String| {
        let label = label.trim();
        if label.is_empty() {
            return Err(ApiError::new(
                ErrorKind::InvalidValue,
                "a label cannot be empty",
            ));
        }
        Ok(label.to_owned())
    };
    let add = add.iter().map(clean).collect::<Result<Vec<_>, _>>()?;
    let remove: HashSet<String> = remove.iter().map(|l| l.trim().to_lowercase()).collect();
    let mut targets = Vec::new();
    for id in &ids {
        let vehicle = found(engine, id)?;
        if !targets
            .iter()
            .any(|t: &uxduck_core::domain::vehicle::Vehicle| t.id == vehicle.id)
        {
            targets.push(vehicle.clone());
        }
    }
    // The spelling in use elsewhere, unless this call takes it off. Each
    // label is looked up by its lower case, so thousands cost no more each
    // than one does.
    let mut in_use: HashMap<String, &String> = HashMap::new();
    if !add.is_empty() {
        for label in engine.state.vehicles.values().flat_map(|v| &v.labels) {
            in_use.entry(label.to_lowercase()).or_insert(label);
        }
    }
    let add: Vec<(String, String)> = add
        .into_iter()
        .map(|label| {
            let key = label.to_lowercase();
            let spelling = match in_use.get(&key) {
                Some(used) if !remove.contains(&key) => (*used).clone(),
                _ => label,
            };
            (key, spelling)
        })
        .collect();
    let mut changed = Vec::new();
    for mut vehicle in targets {
        let mut have = HashSet::new();
        let mut labels = Vec::new();
        for label in &vehicle.labels {
            let key = label.to_lowercase();
            if !remove.contains(&key) {
                have.insert(key);
                labels.push(label.clone());
            }
        }
        for (key, label) in &add {
            if have.insert(key.clone()) {
                labels.push(label.clone());
            }
        }
        labels.sort_by_cached_key(|l| l.to_lowercase());
        if labels != vehicle.labels {
            vehicle.labels = labels;
            changed.push(vehicle);
        }
    }
    let mut result = Vec::new();
    for mut vehicle in changed {
        vehicle.version += 1;
        result.push(VehicleDto::from(&vehicle));
        engine.commit(connection, Change::VehicleUpserted { vehicle });
    }
    to_value(&VehicleListResult { vehicles: result })
}

/// The largest size a vehicle may be given, 1 km, in centimetres.
const MAX_SIZE_CM: u32 = 100_000;

/// `vehicle/size`: its length, or wingspan, for the 3D map (maintainer,
/// 2026-10-13), or none, for the size of the one its autopilot's simulator
/// flies. Neither saves the vehicle nor goes in its history: it is how the
/// person sees it, as a label is.
fn size_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleSizeParams { id, size_cm }: VehicleSizeParams,
) -> Result<Value, ApiError> {
    if size_cm.is_some_and(|cm| cm == 0 || cm > MAX_SIZE_CM) {
        return Err(ApiError::new(
            ErrorKind::InvalidValue,
            "a size is 1 cm to 1 km",
        ));
    }
    let mut vehicle = found(engine, &id)?.clone();
    if vehicle.size_cm != size_cm {
        vehicle.size_cm = size_cm;
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// `vehicle/look`: the model it is drawn as (ADR-0035 M5), or none for its
/// type's. As its size, neither saves it nor goes in its history.
/// `vehicle/simulated`: the person's word over the vehicle's own (ADR-0039
/// R14).
fn simulate_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &uxduck_contracts::dto::vehicle::VehicleSimulatedParams,
) -> Result<Value, ApiError> {
    let mut vehicle = found(engine, &params.id)?.clone();
    if vehicle.simulated != params.simulated {
        vehicle.simulated = params.simulated;
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// `vehicle/look`: one of UXDuck's models, a model of the person's own
/// (ADR-0035 M5, 2026-11-12) or a turn of the one it has, or its type's.
/// A model of its own replaces its look and the other way round.
fn look_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleLookParams {
        id,
        look,
        file,
        turn_deg,
    }: VehicleLookParams,
) -> Result<Value, ApiError> {
    let turn_deg = turn_deg.map(crate::own_models::turn).transpose()?;
    let before = found(engine, &id)?.clone();
    let mut vehicle = before.clone();
    match (look, file, turn_deg) {
        (Some(_), Some(_), _) | (Some(_), None, Some(_)) => {
            return Err(ApiError::new(
                ErrorKind::InvalidValue,
                "Give one of UXDuck's models or a file of your own, not both.",
            ));
        }
        (Some(look), None, None) => {
            vehicle.look = Some(look.into());
            vehicle.own_model = None;
        }
        (None, Some(file), turn) => {
            vehicle.own_model =
                Some(engine.keep_own_model(connection, &file, turn.unwrap_or(0))?);
            vehicle.look = None;
        }
        (None, None, Some(turn)) => {
            let own = vehicle.own_model.as_mut().ok_or_else(|| {
                ApiError::new(
                    ErrorKind::InvalidValue,
                    format!("{} has no model of its own to turn.", before.name),
                )
            })?;
            own.turn_deg = turn;
        }
        (None, None, None) => {
            vehicle.look = None;
            vehicle.own_model = None;
        }
    }
    if vehicle != before {
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
        if vehicle.own_model.as_ref().map(|o| &o.file) != before.own_model.as_ref().map(|o| &o.file)
        {
            engine.forget_own_model(before.own_model.as_ref());
        }
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// `vehicle/modelRead`: a piece of its own model, for a page to draw it.
fn read_own_model(engine: &mut Engine, params: &VehicleModelReadParams) -> Result<Value, ApiError> {
    use base64::Engine as _;
    let vehicle = found(engine, &params.id)?;
    let own = vehicle.own_model.clone().ok_or_else(|| {
        ApiError::new(
            ErrorKind::NotFound,
            format!("{} has no model of its own.", vehicle.name),
        )
    })?;
    let offset = params.offset.unwrap_or(0).min(own.bytes);
    let len = usize::try_from((own.bytes - offset).min(OWN_MODEL_CHUNK)).unwrap_or(usize::MAX);
    let bytes = engine
        .system
        .own_model_read(&own.file, offset, len)
        .map_err(|why| ApiError::new(ErrorKind::NotFound, why))?;
    to_value(&VehicleModelReadResult {
        file: own.file,
        bytes: own.bytes,
        content_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// `vehicle/colour`: the colour it is drawn in. As its look, neither saves
/// it nor goes in its history.
fn colour_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleColourParams { id, colour }: VehicleColourParams,
) -> Result<Value, ApiError> {
    let colour = Some(colour.into());
    let mut vehicle = found(engine, &id)?.clone();
    if vehicle.colour != colour {
        vehicle.colour = colour;
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// The longest name for a vehicle's web page, and the longest address. As
/// many pages as the person likes.
const MAX_BOOKMARK_NAME_CHARS: usize = 40;
const MAX_BOOKMARK_URL_CHARS: usize = 2048;

/// `vehicle/bookmarks`: the web pages kept with a vehicle, such as its
/// radio's settings page (maintainer, 2026-10-15), all of them in order.
/// Only `http` and `https` addresses, so a page in the interface never
/// opens a `javascript:` or `file:` one. Like its size, it neither saves the
/// vehicle nor goes in its history.
fn bookmark_vehicle(
    engine: &mut Engine,
    connection: ConnectionId,
    VehicleBookmarksParams { id, bookmarks }: VehicleBookmarksParams,
) -> Result<Value, ApiError> {
    let invalid = |message: String| ApiError::new(ErrorKind::InvalidValue, message);
    let bookmarks = bookmarks
        .iter()
        .map(|b| {
            let name = b.name.trim();
            if name.is_empty() || name.chars().count() > MAX_BOOKMARK_NAME_CHARS {
                return Err(invalid(format!(
                    "a bookmark's name has 1 to {MAX_BOOKMARK_NAME_CHARS} characters"
                )));
            }
            let url = b.url.trim();
            if !web_address(url) {
                return Err(invalid(format!(
                    "{url:?} isn't a web address. Start it with http:// or https://"
                )));
            }
            Ok(uxduck_core::domain::vehicle::Bookmark {
                name: name.to_owned(),
                url: url.to_owned(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut vehicle = found(engine, &id)?.clone();
    if vehicle.bookmarks != bookmarks {
        vehicle.bookmarks = bookmarks;
        vehicle.version += 1;
        engine.commit(
            connection,
            Change::VehicleUpserted {
                vehicle: vehicle.clone(),
            },
        );
    }
    to_value(&VehicleDto::from(&vehicle))
}

/// An `http` or `https` address with a host, without spaces or control
/// characters, short enough to keep.
fn web_address(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
        && url.chars().count() <= MAX_BOOKMARK_URL_CHARS
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `link/remove`: any link. For a simulation it is Delete simulation
/// (S264): `sim/stop` keeps it, this is the one way it goes, with an
/// unsaved vehicle's history.
fn remove_link_asked(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    if engine
        .state
        .links
        .get(id)
        .is_some_and(|l| l.kind.is_simulator())
    {
        engine.give_up_practice_on(id, connection);
    }
    remove_link(engine, connection, id)
}

pub(crate) fn remove_link(
    engine: &mut Engine,
    connection: ConnectionId,
    id: &str,
) -> Result<Value, ApiError> {
    if !engine.state.links.contains_key(id) {
        return Err(ApiError::new(ErrorKind::NotFound, format!("no link {id}")));
    }
    engine.forget_signing_key(id)?;
    engine.links.close(id);
    // A simulation's vehicle is gone with it: its flight ends now.
    if engine.state.links[id].kind.is_simulator() {
        engine.end_flights_on_simulation(id);
    }
    engine.forget_flights_on(id);
    // Every vehicle that knows the link: heard on it last, or with a route
    // on it or added for it, which goes from its list (S261).
    let on_link: Vec<_> = engine
        .state
        .vehicles
        .values()
        .filter(|v| {
            v.link_id == id
                || v.added_links.iter().any(|link| link == id)
                || v.connections
                    .as_ref()
                    .is_some_and(|c| c.routes.iter().any(|route| route.link_id == id))
        })
        .cloned()
        .collect();
    // A vehicle is remembered, name and all, saved or not; a simulated one
    // goes with its simulation.
    let simulated = engine.state.links[id].kind.is_simulator();
    for mut vehicle in on_link {
        let dropped = crate::vehicles::drop_link(&mut vehicle, id);
        if vehicle.link_id != id
            || (!simulated
                && vehicle.connections.as_ref().is_some_and(|connections| {
                    connections.routes.iter().any(|route| route.reachable)
                }))
        {
            // Closing the transport publishes the authoritative replacement.
            // Do not insert an offline state between two reachable routes.
            if dropped {
                vehicle.version += 1;
                engine.commit(connection, Change::VehicleUpserted { vehicle });
            }
            continue;
        }
        if !simulated || vehicle.saved {
            // A stopped simulator cannot remain armed. Its saved profile
            // outlives the simulation link, so preserve no armed evidence
            // that could be mistaken for disconnected hardware later.
            if simulated {
                vehicle.armed = false;
            }
            vehicle.presence = uxduck_core::domain::vehicle::Presence::Offline;
            vehicle.version += 1;
            engine.commit(connection, Change::VehicleUpserted { vehicle });
        } else {
            for vehicle_id in std::iter::once(&vehicle.id).chain(&vehicle.aliases) {
                let vehicle_id = vehicle_id.clone();
                engine.commit(connection, Change::HistoryCleared { vehicle_id });
            }
            engine.commit(connection, Change::VehicleRemoved { id: vehicle.id });
        }
    }
    // One added here from the account leaves it in use on the other
    // computers and in the account (FB-318).
    let removed = engine.state.links[id].clone();
    let here_only = removed.from_account;
    engine.link_removed_here(&removed);
    engine.commit(
        connection,
        Change::LinkRemoved {
            id: id.to_owned(),
            here_only,
        },
    );
    engine.removed_links.insert(id.to_owned());
    engine.drop_launch(id);
    engine.drop_plan_run(id);
    engine.resolve(&format!("link-loop:{id}"));
    // A simulated vehicle's forward goes with it (S102).
    let forwards: Vec<String> = engine
        .state
        .links
        .values()
        .filter(|l| l.from_link.as_deref() == Some(id))
        .map(|l| l.id.clone())
        .collect();
    for forward in forwards {
        remove_link(engine, connection, &forward)?;
    }
    engine.refresh_wake_lock();
    Ok(json!({}))
}
