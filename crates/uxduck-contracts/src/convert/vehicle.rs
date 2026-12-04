use uxduck_core::domain::link_failure::{LinkFailureKind, LinkOperation};
use uxduck_core::domain::{link as core_link, vehicle as core};

use crate::dto::{link, vehicle as dto};

impl From<core::VehicleLook> for dto::VehicleLook {
    fn from(value: core::VehicleLook) -> Self {
        match value {
            core::VehicleLook::Plane => Self::Plane,
            core::VehicleLook::Vtol => Self::Vtol,
            core::VehicleLook::Multicopter => Self::Multicopter,
            core::VehicleLook::Rover => Self::Rover,
            core::VehicleLook::Boat => Self::Boat,
            core::VehicleLook::Submarine => Self::Submarine,
            core::VehicleLook::Airship => Self::Airship,
            core::VehicleLook::Jet => Self::Jet,
        }
    }
}

impl From<dto::VehicleLook> for core::VehicleLook {
    fn from(value: dto::VehicleLook) -> Self {
        match value {
            dto::VehicleLook::Plane => Self::Plane,
            dto::VehicleLook::Vtol => Self::Vtol,
            dto::VehicleLook::Multicopter => Self::Multicopter,
            dto::VehicleLook::Rover => Self::Rover,
            dto::VehicleLook::Boat => Self::Boat,
            dto::VehicleLook::Submarine => Self::Submarine,
            dto::VehicleLook::Airship => Self::Airship,
            dto::VehicleLook::Jet => Self::Jet,
        }
    }
}

impl From<core::VehicleColour> for dto::VehicleColour {
    fn from(value: core::VehicleColour) -> Self {
        match value {
            core::VehicleColour::Blue => Self::Blue,
            core::VehicleColour::Pink => Self::Pink,
            core::VehicleColour::Teal => Self::Teal,
            core::VehicleColour::Purple => Self::Purple,
            core::VehicleColour::Lilac => Self::Lilac,
            core::VehicleColour::Orchid => Self::Orchid,
            core::VehicleColour::Violet => Self::Violet,
            core::VehicleColour::Sky => Self::Sky,
            core::VehicleColour::Magenta => Self::Magenta,
        }
    }
}

impl From<dto::VehicleColour> for core::VehicleColour {
    fn from(value: dto::VehicleColour) -> Self {
        match value {
            dto::VehicleColour::Blue => Self::Blue,
            dto::VehicleColour::Pink => Self::Pink,
            dto::VehicleColour::Teal => Self::Teal,
            dto::VehicleColour::Purple => Self::Purple,
            dto::VehicleColour::Lilac => Self::Lilac,
            dto::VehicleColour::Orchid => Self::Orchid,
            dto::VehicleColour::Violet => Self::Violet,
            dto::VehicleColour::Sky => Self::Sky,
            dto::VehicleColour::Magenta => Self::Magenta,
        }
    }
}

impl From<core::RouteHold> for dto::RouteHold {
    fn from(h: core::RouteHold) -> Self {
        match h {
            core::RouteHold::Armed => Self::Armed,
            core::RouteHold::Command => Self::Command,
            core::RouteHold::Parameters => Self::Parameters,
            core::RouteHold::Plan => Self::Plan,
            core::RouteHold::Files => Self::Files,
        }
    }
}

impl From<core::Presence> for dto::Presence {
    fn from(value: core::Presence) -> Self {
        match value {
            core::Presence::Online => Self::Online,
            core::Presence::Stale => Self::Stale,
            core::Presence::Offline => Self::Offline,
        }
    }
}

impl From<&core::Vehicle> for dto::Vehicle {
    fn from(v: &core::Vehicle) -> Self {
        Self {
            id: v.id.clone(),
            name: v.name.clone(),
            aliases: v.aliases.clone(),
            connections: v.connections.as_ref().map(|c| dto::VehicleConnections {
                routes: c
                    .routes
                    .iter()
                    .map(|r| dto::VehicleRoute {
                        link_id: r.link_id.clone(),
                        peer: r.peer.clone(),
                        system_id: r.system_id,
                        priority: r.priority,
                        reachable: r.reachable,
                        writable: r.writable,
                        selected: r.selected,
                        telemetry: r.telemetry,
                        last_heartbeat_us: r.last_heartbeat_us,
                        round_trip_us: r.round_trip_us,
                        loss_per_mille: r.loss_per_mille,
                        last_receive_age_ms: r.last_receive_age_ms,
                        reason: r.reason.clone(),
                        remembered: r.remembered,
                    })
                    .collect(),
                command_available: c.command_available,
                reason: c.reason.clone(),
                epoch: c.epoch,
                holds: c.holds.iter().map(|h| (*h).into()).collect(),
                chosen: c.chosen.clone(),
                returns_to: c.returns_to.clone(),
            }),
            waiting_links: v
                .added_links
                .iter()
                .filter(|link| {
                    v.connections
                        .as_ref()
                        .is_none_or(|c| c.routes.iter().all(|r| &r.link_id != *link))
                })
                .cloned()
                .collect(),
            link_id: v.link_id.clone(),
            peer: v.peer.clone(),
            system_id: v.system_id,
            component_ids: v.component_ids.clone(),
            autopilot: v.autopilot.clone(),
            vehicle_type: v.vehicle_type.clone(),
            uid: v.uid.clone(),
            firmware: v.firmware.clone(),
            firmware_commit: v.firmware_commit.clone(),
            presence: v.presence.into(),
            last_heartbeat_us: v.last_heartbeat_us,
            heartbeat_age_ms: None,
            armed: v.armed,
            mode: v.mode.clone(),
            saved: v.saved,
            dismissed: v.dismissed,
            local_only: v.local_only,
            replay: v.replay,
            hidden: v.hidden,
            seen_in_log: v.seen_in_log,
            replay_of: v.replay_of.clone(),
            replay_at_us: v.replay_at_us,
            sim_evidence: v.sim_evidence,
            simulated: v.simulated,
            sim_battery: v.sim_battery.into(),
            simulator_parameters: v.simulator_parameters,
            labels: v.labels.clone(),
            bookmarks: v
                .bookmarks
                .iter()
                .map(|b| dto::VehicleBookmark {
                    name: b.name.clone(),
                    url: b.url.clone(),
                })
                .collect(),
            size_cm: v.size_cm,
            gripper: v.gripper.map(Into::into),
            companions: v.companions.iter().map(Into::into).collect(),
            traffic: v.traffic,
            look: v.look.map(Into::into),
            own_model: v.own_model.as_ref().map(|own| dto::OwnModel {
                file: own.file.clone(),
                name: own.name.clone(),
                bytes: own.bytes,
                turn_deg: own.turn_deg,
                warning: own.warning.clone(),
            }),
            colour: v.colour.map(Into::into),
            version: v.version,
        }
    }
}

impl From<&core_link::UsbId> for link::UsbId {
    fn from(value: &core_link::UsbId) -> Self {
        Self {
            vendor_id: value.vendor_id,
            product_id: value.product_id,
            serial_number: value.serial_number.clone(),
        }
    }
}

impl From<link::UsbId> for core_link::UsbId {
    fn from(value: link::UsbId) -> Self {
        Self {
            vendor_id: value.vendor_id,
            product_id: value.product_id,
            serial_number: value.serial_number,
        }
    }
}

impl From<&core_link::LinkKind> for link::LinkKind {
    fn from(value: &core_link::LinkKind) -> Self {
        match value.clone() {
            core_link::LinkKind::UdpListen { host, port } => Self::UdpListen { host, port },
            core_link::LinkKind::Serial { device, baud, usb } => Self::Serial {
                device,
                baud,
                usb: usb.as_ref().map(Into::into),
            },
            core_link::LinkKind::TcpClient { host, port } => Self::TcpClient { host, port },
            core_link::LinkKind::TcpServer { host, port } => Self::TcpServer { host, port },
            core_link::LinkKind::UdpClient { host, port } => Self::UdpClient { host, port },
            core_link::LinkKind::UdpForward { host, port } => Self::UdpForward { host, port },
            core_link::LinkKind::UsbReceiver {} => Self::UsbReceiver {},
            core_link::LinkKind::Simulator {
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
            } => Self::Simulator {
                vehicle: vehicle.into(),
                autopilot: autopilot.into(),
                latitude_deg,
                longitude_deg,
                altitude_m,
                heading_deg,
                frame,
                speedup,
                battery: battery.into(),
                in_air_m,
                snapshot_id,
                binary,
                allow_network,
                wipe,
                with_mission,
                traffic,
                camera,
                gimbal,
                ardupilot_gimbal: ardupilot_gimbal.map(Into::into),
                payload_profile: payload_profile.map(Into::into),
                instance,
            },
        }
    }
}

impl From<link::LinkKind> for core_link::LinkKind {
    fn from(value: link::LinkKind) -> Self {
        match value {
            link::LinkKind::UdpListen { host, port } => Self::UdpListen { host, port },
            link::LinkKind::Serial { device, baud, usb } => Self::Serial {
                device,
                baud,
                usb: usb.map(Into::into),
            },
            link::LinkKind::TcpClient { host, port } => Self::TcpClient { host, port },
            link::LinkKind::TcpServer { host, port } => Self::TcpServer { host, port },
            link::LinkKind::UdpClient { host, port } => Self::UdpClient { host, port },
            link::LinkKind::UdpForward { host, port } => Self::UdpForward { host, port },
            link::LinkKind::UsbReceiver {} => Self::UsbReceiver {},
            link::LinkKind::Simulator {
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
            } => Self::Simulator {
                vehicle: vehicle.into(),
                autopilot: autopilot.into(),
                latitude_deg,
                longitude_deg,
                altitude_m,
                heading_deg,
                frame,
                speedup,
                battery: battery.into(),
                in_air_m,
                snapshot_id,
                binary,
                allow_network,
                wipe,
                with_mission,
                traffic,
                camera,
                gimbal,
                ardupilot_gimbal: ardupilot_gimbal.map(Into::into),
                payload_profile: payload_profile.map(Into::into),
                instance,
            },
        }
    }
}

impl From<core_link::SimVehicle> for link::SimVehicle {
    fn from(value: core_link::SimVehicle) -> Self {
        match value {
            core_link::SimVehicle::Plane => Self::Plane,
            core_link::SimVehicle::Multicopter => Self::Multicopter,
            core_link::SimVehicle::Vtol => Self::Vtol,
            core_link::SimVehicle::Rover => Self::Rover,
            core_link::SimVehicle::Boat => Self::Boat,
            core_link::SimVehicle::Submarine => Self::Submarine,
            core_link::SimVehicle::Airship => Self::Airship,
            core_link::SimVehicle::Jet => Self::Jet,
        }
    }
}

impl From<link::SimVehicle> for core_link::SimVehicle {
    fn from(value: link::SimVehicle) -> Self {
        match value {
            link::SimVehicle::Plane => Self::Plane,
            link::SimVehicle::Multicopter => Self::Multicopter,
            link::SimVehicle::Vtol => Self::Vtol,
            link::SimVehicle::Rover => Self::Rover,
            link::SimVehicle::Boat => Self::Boat,
            link::SimVehicle::Submarine => Self::Submarine,
            link::SimVehicle::Airship => Self::Airship,
            link::SimVehicle::Jet => Self::Jet,
        }
    }
}

impl From<core_link::ArdupilotGimbal> for link::ArdupilotGimbal {
    fn from(value: core_link::ArdupilotGimbal) -> Self {
        match value {
            core_link::ArdupilotGimbal::Viewpro => Self::Viewpro,
            core_link::ArdupilotGimbal::AvtCm62 => Self::AvtCm62,
        }
    }
}

impl From<link::ArdupilotGimbal> for core_link::ArdupilotGimbal {
    fn from(value: link::ArdupilotGimbal) -> Self {
        match value {
            link::ArdupilotGimbal::Viewpro => Self::Viewpro,
            link::ArdupilotGimbal::AvtCm62 => Self::AvtCm62,
        }
    }
}

impl From<core_link::PayloadProfile> for link::PayloadProfile {
    fn from(value: core_link::PayloadProfile) -> Self {
        match value {
            core_link::PayloadProfile::StreamOnly => Self::StreamOnly,
            core_link::PayloadProfile::PhotoVideo => Self::PhotoVideo,
            core_link::PayloadProfile::Integrated => Self::Integrated,
            core_link::PayloadProfile::ThermalTracking => Self::ThermalTracking,
        }
    }
}

impl From<link::PayloadProfile> for core_link::PayloadProfile {
    fn from(value: link::PayloadProfile) -> Self {
        match value {
            link::PayloadProfile::StreamOnly => Self::StreamOnly,
            link::PayloadProfile::PhotoVideo => Self::PhotoVideo,
            link::PayloadProfile::Integrated => Self::Integrated,
            link::PayloadProfile::ThermalTracking => Self::ThermalTracking,
        }
    }
}

impl From<core_link::SimFaultKind> for link::SimFaultKind {
    fn from(value: core_link::SimFaultKind) -> Self {
        match value {
            core_link::SimFaultKind::CameraSilent => Self::CameraSilent,
            core_link::SimFaultKind::GimbalSilent => Self::GimbalSilent,
            core_link::SimFaultKind::CardFull => Self::CardFull,
            core_link::SimFaultKind::CommandRefused => Self::CommandRefused,
            core_link::SimFaultKind::CommandInProgress => Self::CommandInProgress,
            core_link::SimFaultKind::GimbalError => Self::GimbalError,
            core_link::SimFaultKind::AutopilotHolds => Self::AutopilotHolds,
        }
    }
}

impl From<link::SimFaultKind> for core_link::SimFaultKind {
    fn from(value: link::SimFaultKind) -> Self {
        match value {
            link::SimFaultKind::CameraSilent => Self::CameraSilent,
            link::SimFaultKind::GimbalSilent => Self::GimbalSilent,
            link::SimFaultKind::CardFull => Self::CardFull,
            link::SimFaultKind::CommandRefused => Self::CommandRefused,
            link::SimFaultKind::CommandInProgress => Self::CommandInProgress,
            link::SimFaultKind::GimbalError => Self::GimbalError,
            link::SimFaultKind::AutopilotHolds => Self::AutopilotHolds,
        }
    }
}

impl From<core_link::SimFault> for link::SimFault {
    fn from(value: core_link::SimFault) -> Self {
        Self {
            kind: value.kind.into(),
            command: value.command,
        }
    }
}

impl From<link::SimFault> for core_link::SimFault {
    fn from(value: link::SimFault) -> Self {
        Self {
            kind: value.kind.into(),
            command: value.command,
        }
    }
}

impl From<core_link::SimBattery> for link::SimBattery {
    fn from(value: core_link::SimBattery) -> Self {
        match value {
            core_link::SimBattery::Parameters => Self::Parameters,
            core_link::SimBattery::Unlimited => Self::Unlimited,
            core_link::SimBattery::Capacity { capacity_mah } => Self::Capacity { capacity_mah },
        }
    }
}

impl From<link::SimBattery> for core_link::SimBattery {
    fn from(value: link::SimBattery) -> Self {
        match value {
            link::SimBattery::Parameters => Self::Parameters,
            link::SimBattery::Unlimited => Self::Unlimited,
            link::SimBattery::Capacity { capacity_mah } => Self::Capacity { capacity_mah },
        }
    }
}

impl From<core_link::SimAutopilot> for link::SimAutopilot {
    fn from(value: core_link::SimAutopilot) -> Self {
        match value {
            core_link::SimAutopilot::Ardupilot => Self::Ardupilot,
            core_link::SimAutopilot::Px4 => Self::Px4,
        }
    }
}

impl From<link::SimAutopilot> for core_link::SimAutopilot {
    fn from(value: link::SimAutopilot) -> Self {
        match value {
            link::SimAutopilot::Ardupilot => Self::Ardupilot,
            link::SimAutopilot::Px4 => Self::Px4,
        }
    }
}

impl From<core_link::LinkPolicy> for link::LinkPolicy {
    fn from(value: core_link::LinkPolicy) -> Self {
        match value {
            core_link::LinkPolicy::Read => Self::Read,
            core_link::LinkPolicy::ReadWrite => Self::ReadWrite,
        }
    }
}

impl From<core_link::LinkCarries> for link::LinkCarries {
    fn from(c: core_link::LinkCarries) -> Self {
        match c {
            core_link::LinkCarries::Mavlink => Self::Mavlink,
            core_link::LinkCarries::Sbs => Self::Sbs,
            core_link::LinkCarries::Gdl90 => Self::Gdl90,
        }
    }
}

impl From<link::LinkCarries> for core_link::LinkCarries {
    fn from(c: link::LinkCarries) -> Self {
        match c {
            link::LinkCarries::Mavlink => Self::Mavlink,
            link::LinkCarries::Sbs => Self::Sbs,
            link::LinkCarries::Gdl90 => Self::Gdl90,
        }
    }
}

impl From<link::LinkPolicy> for core_link::LinkPolicy {
    fn from(value: link::LinkPolicy) -> Self {
        match value {
            link::LinkPolicy::Read => Self::Read,
            link::LinkPolicy::ReadWrite => Self::ReadWrite,
        }
    }
}

impl From<core_link::Topology> for link::Topology {
    fn from(value: core_link::Topology) -> Self {
        match value {
            core_link::Topology::Auto => Self::Auto,
            core_link::Topology::Single => Self::Single,
            core_link::Topology::Multi => Self::Multi,
        }
    }
}

impl From<link::Topology> for core_link::Topology {
    fn from(value: link::Topology) -> Self {
        match value {
            link::Topology::Auto => Self::Auto,
            link::Topology::Single => Self::Single,
            link::Topology::Multi => Self::Multi,
        }
    }
}

impl From<core_link::LinkStatus> for link::LinkStatus {
    fn from(value: core_link::LinkStatus) -> Self {
        match value {
            core_link::LinkStatus::Configured => Self::Configured,
            core_link::LinkStatus::Up => Self::Up,
            core_link::LinkStatus::Down => Self::Down,
            core_link::LinkStatus::PortInUse => Self::PortInUse,
            core_link::LinkStatus::DisabledByLoopDetection => Self::DisabledByLoopDetection,
            core_link::LinkStatus::Disabled => Self::Disabled,
            core_link::LinkStatus::Stopped => Self::Stopped,
        }
    }
}

impl From<&core_link::Link> for link::Link {
    fn from(l: &core_link::Link) -> Self {
        Self {
            id: l.id.clone(),
            name: l.name.clone(),
            kind: (&l.kind).into(),
            policy: l.policy.into(),
            topology: l.topology.into(),
            status: l.status.into(),
            status_detail: l.status_detail.clone(),
            status_error: l.status_error.as_ref().map(|e| link::LinkFailure {
                kind: match e.kind {
                    LinkFailureKind::NoAnswer => link::LinkFailureKind::NoAnswer,
                    LinkFailureKind::Refused => link::LinkFailureKind::Refused,
                    LinkFailureKind::Reset => link::LinkFailureKind::Reset,
                    LinkFailureKind::Aborted => link::LinkFailureKind::Aborted,
                    LinkFailureKind::HostUnreachable => link::LinkFailureKind::HostUnreachable,
                    LinkFailureKind::NetworkUnreachable => {
                        link::LinkFailureKind::NetworkUnreachable
                    }
                    LinkFailureKind::AddressNotAvailable => {
                        link::LinkFailureKind::AddressNotAvailable
                    }
                    LinkFailureKind::AddressInUse => link::LinkFailureKind::AddressInUse,
                    LinkFailureKind::NameNotFound => link::LinkFailureKind::NameNotFound,
                    LinkFailureKind::DeviceMissing => link::LinkFailureKind::DeviceMissing,
                    LinkFailureKind::DeviceUnavailable => link::LinkFailureKind::DeviceUnavailable,
                    LinkFailureKind::DeviceBusy => link::LinkFailureKind::DeviceBusy,
                    LinkFailureKind::AccessDenied => link::LinkFailureKind::AccessDenied,
                    LinkFailureKind::NoHardware => link::LinkFailureKind::NoHardware,
                    LinkFailureKind::Other => link::LinkFailureKind::Other,
                },
                operation: match e.operation {
                    LinkOperation::Connect => link::LinkOperation::Connect,
                    LinkOperation::Connected => link::LinkOperation::Connected,
                    LinkOperation::Lookup => link::LinkOperation::Lookup,
                    LinkOperation::Bind => link::LinkOperation::Bind,
                    LinkOperation::Socket => link::LinkOperation::Socket,
                    LinkOperation::Datagram => link::LinkOperation::Datagram,
                    LinkOperation::Device => link::LinkOperation::Device,
                },
                os_code: e.os_code,
                message: e.message.clone(),
            }),
            keeps_failing: l.keeps_failing,
            created_at_us: l.created_at_us,
            vehicle_filter: l.vehicle_filter.clone(),
            from_link: l.from_link.clone(),
            keep_alive: l.keep_alive,
            carries: l.carries.into(),
            launch: l.launch.as_ref().map(|launch| link::Launch {
                stage: match launch.stage {
                    core_link::LaunchStage::Restoring => link::LaunchStage::Restoring,
                    core_link::LaunchStage::Climbing => link::LaunchStage::Climbing,
                    core_link::LaunchStage::Flying => link::LaunchStage::Flying,
                    core_link::LaunchStage::Failed => link::LaunchStage::Failed,
                },
                detail: launch.detail.clone(),
            }),
            paused: l.paused,
            scenery_hit: l.scenery_hit.map(|hit| link::SceneryHit {
                latitude_e7: hit.latitude_e7,
                longitude_e7: hit.longitude_e7,
            }),
            signing: l.signing.as_ref().map(|s| link::LinkSigning {
                fingerprint: s.fingerprint.clone(),
                set_at_us: s.set_at_us,
            }),
            signing_seen: l.signing_seen.map(|seen| match seen {
                core_link::SigningSeen::Unsigned => link::SigningSeen::Unsigned,
                core_link::SigningSeen::ThisKey => link::SigningSeen::ThisKey,
                core_link::SigningSeen::OtherKey => link::SigningSeen::OtherKey,
            }),
            faults: l.faults.iter().copied().map(Into::into).collect(),
            reused: false,
            from_account: l.from_account,
            version: l.version,
        }
    }
}
