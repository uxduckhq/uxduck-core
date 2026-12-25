use uxduck_core::domain::settings as s;

use crate::dto::settings as dto;

impl From<s::LaunchAction> for dto::LaunchAction {
    fn from(value: s::LaunchAction) -> Self {
        match value {
            s::LaunchAction::Window => Self::Window,
            s::LaunchAction::Browser => Self::Browser,
            s::LaunchAction::MenuBar => Self::MenuBar,
        }
    }
}

impl From<dto::LaunchAction> for s::LaunchAction {
    fn from(value: dto::LaunchAction) -> Self {
        match value {
            dto::LaunchAction::Window => Self::Window,
            dto::LaunchAction::Browser => Self::Browser,
            dto::LaunchAction::MenuBar => Self::MenuBar,
        }
    }
}

impl From<s::SyncContent> for dto::SyncContent {
    fn from(v: s::SyncContent) -> Self {
        match v {
            s::SyncContent::Summaries => Self::Summaries,
            s::SyncContent::Logs => Self::Logs,
            s::SyncContent::Video => Self::Video,
        }
    }
}

impl From<dto::SyncContent> for s::SyncContent {
    fn from(v: dto::SyncContent) -> Self {
        match v {
            dto::SyncContent::Summaries => Self::Summaries,
            dto::SyncContent::Logs => Self::Logs,
            dto::SyncContent::Video => Self::Video,
        }
    }
}

impl From<s::SyncChosen> for dto::SyncChosen {
    fn from(v: s::SyncChosen) -> Self {
        match v {
            s::SyncChosen::Automatic => Self::Automatic,
            s::SyncChosen::Each => Self::Each,
            s::SyncChosen::Local => Self::Local,
        }
    }
}

impl From<s::FlightsTo> for dto::FlightsTo {
    fn from(v: s::FlightsTo) -> Self {
        match v {
            s::FlightsTo::Organization => Self::Organization,
            s::FlightsTo::Personal => Self::Personal,
        }
    }
}

impl From<dto::FlightsTo> for s::FlightsTo {
    fn from(v: dto::FlightsTo) -> Self {
        match v {
            dto::FlightsTo::Organization => Self::Organization,
            dto::FlightsTo::Personal => Self::Personal,
        }
    }
}

impl From<dto::SyncChosen> for s::SyncChosen {
    fn from(v: dto::SyncChosen) -> Self {
        match v {
            dto::SyncChosen::Automatic => Self::Automatic,
            dto::SyncChosen::Each => Self::Each,
            dto::SyncChosen::Local => Self::Local,
        }
    }
}

impl From<s::AgentCameras> for dto::AgentCameras {
    fn from(v: s::AgentCameras) -> Self {
        match v {
            s::AgentCameras::Ask => Self::Ask,
            s::AgentCameras::Always => Self::Always,
            s::AgentCameras::Never => Self::Never,
        }
    }
}

impl From<dto::AgentCameras> for s::AgentCameras {
    fn from(v: dto::AgentCameras) -> Self {
        match v {
            dto::AgentCameras::Ask => Self::Ask,
            dto::AgentCameras::Always => Self::Always,
            dto::AgentCameras::Never => Self::Never,
        }
    }
}

impl From<s::AutopilotLogOpening> for dto::AutopilotLogOpening {
    fn from(v: s::AutopilotLogOpening) -> Self {
        match v {
            s::AutopilotLogOpening::Ask => Self::Ask,
            s::AutopilotLogOpening::Import => Self::Import,
            s::AutopilotLogOpening::Open => Self::Open,
        }
    }
}

impl From<dto::AutopilotLogOpening> for s::AutopilotLogOpening {
    fn from(v: dto::AutopilotLogOpening) -> Self {
        match v {
            dto::AutopilotLogOpening::Ask => Self::Ask,
            dto::AutopilotLogOpening::Import => Self::Import,
            dto::AutopilotLogOpening::Open => Self::Open,
        }
    }
}

impl From<s::ClosePolicy> for dto::ClosePolicy {
    fn from(v: s::ClosePolicy) -> Self {
        match v {
            s::ClosePolicy::KeepRunning => Self::KeepRunning,
            s::ClosePolicy::Quit => Self::Quit,
        }
    }
}

impl From<dto::ClosePolicy> for s::ClosePolicy {
    fn from(v: dto::ClosePolicy) -> Self {
        match v {
            dto::ClosePolicy::KeepRunning => Self::KeepRunning,
            dto::ClosePolicy::Quit => Self::Quit,
        }
    }
}

impl From<s::TerrainDataset> for crate::dto::terrain::TerrainDataset {
    fn from(v: s::TerrainDataset) -> Self {
        match v {
            s::TerrainDataset::Alos => Self::Alos,
            s::TerrainDataset::Copernicus => Self::Copernicus,
        }
    }
}

impl From<crate::dto::terrain::TerrainDataset> for s::TerrainDataset {
    fn from(v: crate::dto::terrain::TerrainDataset) -> Self {
        match v {
            crate::dto::terrain::TerrainDataset::Alos => Self::Alos,
            crate::dto::terrain::TerrainDataset::Copernicus => Self::Copernicus,
        }
    }
}

impl From<s::StorageCategory> for dto::StorageCategory {
    fn from(v: s::StorageCategory) -> Self {
        match v {
            s::StorageCategory::Tlogs => Self::Tlogs,
            s::StorageCategory::EventLog => Self::EventLog,
            s::StorageCategory::Database => Self::Database,
            s::StorageCategory::Backups => Self::Backups,
            s::StorageCategory::Logs => Self::Logs,
            s::StorageCategory::Plugins => Self::Plugins,
            s::StorageCategory::Video => Self::Video,
            s::StorageCategory::Simulators => Self::Simulators,
            s::StorageCategory::SimulatorLogs => Self::SimulatorLogs,
            s::StorageCategory::SimulatorData => Self::SimulatorData,
            s::StorageCategory::Parameters => Self::Parameters,
            s::StorageCategory::VehicleFiles => Self::VehicleFiles,
            s::StorageCategory::DemoVideos => Self::DemoVideos,
        }
    }
}

impl From<dto::StorageCategory> for s::StorageCategory {
    fn from(v: dto::StorageCategory) -> Self {
        match v {
            dto::StorageCategory::Tlogs => Self::Tlogs,
            dto::StorageCategory::EventLog => Self::EventLog,
            dto::StorageCategory::Database => Self::Database,
            dto::StorageCategory::Backups => Self::Backups,
            dto::StorageCategory::Logs => Self::Logs,
            dto::StorageCategory::Plugins => Self::Plugins,
            dto::StorageCategory::Video => Self::Video,
            dto::StorageCategory::Simulators => Self::Simulators,
            dto::StorageCategory::SimulatorLogs => Self::SimulatorLogs,
            dto::StorageCategory::SimulatorData => Self::SimulatorData,
            dto::StorageCategory::Parameters => Self::Parameters,
            dto::StorageCategory::VehicleFiles => Self::VehicleFiles,
            dto::StorageCategory::DemoVideos => Self::DemoVideos,
        }
    }
}

impl From<s::PilotInputMethod> for dto::PilotInputMethod {
    fn from(v: s::PilotInputMethod) -> Self {
        match v {
            s::PilotInputMethod::Automatic => Self::Automatic,
            s::PilotInputMethod::ManualControl => Self::ManualControl,
            s::PilotInputMethod::RcChannelsOverride => Self::RcChannelsOverride,
        }
    }
}
impl From<dto::PilotInputMethod> for s::PilotInputMethod {
    fn from(v: dto::PilotInputMethod) -> Self {
        match v {
            dto::PilotInputMethod::Automatic => Self::Automatic,
            dto::PilotInputMethod::ManualControl => Self::ManualControl,
            dto::PilotInputMethod::RcChannelsOverride => Self::RcChannelsOverride,
        }
    }
}

/// The wire form, with the command line's close policy where none was set.
#[must_use]
#[allow(clippy::too_many_lines, reason = "one field per setting")]
pub fn settings_dto(settings: &s::Settings, default_close: s::ClosePolicy) -> dto::Settings {
    dto::Settings {
        include_beta: Some(settings.include_beta),
        close_policy: settings.close_policy.unwrap_or(default_close).into(),
        close_policy_set: settings.close_policy.is_some(),
        auto_delete: settings
            .auto_delete_days
            .iter()
            .map(|(category, days)| dto::AutoDelete {
                category: (*category).into(),
                days: *days,
            })
            .chain(
                settings
                    .simulator_log_retention_days
                    .map(|days| dto::AutoDelete {
                        category: dto::StorageCategory::SimulatorLogs,
                        days,
                    }),
            )
            .collect(),
        simulator_log_max_bytes: Some(settings.simulator_log_limit()),
        shell_path: settings.shell_path.clone(),
        launch_action: Some(settings.launch_action.into()),
        usage_analytics: settings.usage_analytics,
        share_conversations: settings.share_conversations,
        share_flight_data: settings.share_flight_data,
        video_ports: settings.video_ports.clone(),
        video_recording: settings.video_recording.into(),
        video_reencoder: settings.video_reencoder.into(),
        agent_cameras: settings.agent_cameras.into(),
        show_in_menu_bar: settings.show_in_menu_bar,
        live_sharing: settings.live_sharing,
        network_address: settings.network_address.clone(),
        network_addresses: if settings.network_addresses.is_empty() {
            settings.network_address.iter().cloned().collect()
        } else {
            settings.network_addresses.clone()
        },
        supervision_grace_s: settings.supervision_grace_s,
        gcs_system_id: settings.gcs_system_id,
        connection_order: settings.connection_order.clone(),
        store_flights: settings.store_flights,
        save_flights: settings.save_flights,
        upload_while_armed: settings.upload_while_armed,
        upload_video_while_flying: settings.upload_video_while_flying,
        sync_content: settings.sync_content.into(),
        wait_for_unmetered: settings.wait_for_unmetered,
        use_account_connections: settings.use_account_connections,
        sync_chosen: settings.sync_chosen.map(Into::into),
        flights_to: settings
            .flights_to
            .as_ref()
            .map(|chosen| dto::ChosenFlightsTo {
                organization: chosen.organization.clone(),
                to: chosen.to.into(),
            }),
        sync_simulated: settings.sync_simulated,
        start_at_login: settings.start_at_login,
        login_item: None,
        message_notify_severity: settings.message_notify_severity,
        recreate_simulations: settings.recreate_simulations,
        sim_builds: settings.sim_builds.iter().map(Into::into).collect(),
        physics_models: settings.physics_models.iter().map(Into::into).collect(),
        traffic_alert_m: settings.traffic_alert_m,
        traffic_alert_up_m: settings.traffic_alert_up_m,
        battery_low_pct: settings.battery_low_pct,
        battery_critical_pct: settings.battery_critical_pct,
        controller_rumble: settings.controller_rumble,
        autopilot_log_opening: settings.autopilot_log_opening.into(),
        trash_imported_logs: settings.trash_imported_logs,
        companion_update_notices: settings.companion_update_notices,
        traffic_controls: settings.traffic_controls.clone().into(),
        terrain_dataset: settings.terrain_dataset.into(),
        terrain_areas: settings
            .terrain_areas
            .iter()
            .map(|a| crate::dto::terrain::TerrainArea {
                id: a.id.clone(),
                name: a.name.clone(),
                points: a
                    .points
                    .iter()
                    .map(|p| crate::dto::plan::LatLon {
                        latitude_deg: p.latitude_deg,
                        longitude_deg: p.longitude_deg,
                    })
                    .collect(),
                enabled: a.enabled,
            })
            .collect(),
        vehicles_without_terrain_areas: settings
            .vehicles_without_terrain_areas
            .iter()
            .cloned()
            .collect(),
        vehicle_terrain_datasets: settings
            .vehicle_terrain_datasets
            .iter()
            .map(
                |(vehicle_id, dataset)| crate::dto::terrain::VehicleTerrainDataset {
                    vehicle_id: vehicle_id.clone(),
                    dataset: Some((*dataset).into()),
                },
            )
            .collect(),
        version: settings.version,
        pilot_input_methods: settings
            .pilot_input_methods
            .iter()
            .map(|(vehicle_id, method)| dto::PilotInputSetting {
                vehicle_id: vehicle_id.clone(),
                method: (*method).into(),
            })
            .collect(),
    }
}

impl From<&s::SimBuild> for dto::SimBuild {
    fn from(build: &s::SimBuild) -> Self {
        Self {
            id: build.id.clone(),
            name: build.name.clone(),
            path: build.path.clone(),
        }
    }
}

impl From<&s::PhysicsModel> for dto::PhysicsModel {
    fn from(model: &s::PhysicsModel) -> Self {
        Self {
            id: model.id.clone(),
            name: model.name.clone(),
            path: model.path.clone(),
        }
    }
}

impl From<s::TrafficControls> for dto::TrafficControls {
    fn from(v: s::TrafficControls) -> Self {
        Self {
            range_m: v.range_m,
            limit_range: v.limit_range,
            height_m: v.height_m,
            limit_height: v.limit_height,
            all_vehicles: v.all_vehicles,
            vehicle_ids: v.vehicle_ids,
            device_location: v.device_location,
            sites: v.sites.into_iter().map(Into::into).collect(),
            always_label: v.always_label,
            refresh_s: v.refresh_s,
            alerts_enabled: v.alerts_enabled,
        }
    }
}
impl From<s::TrafficSite> for dto::TrafficSite {
    fn from(v: s::TrafficSite) -> Self {
        Self {
            id: v.id,
            name: v.name,
            latitude_e7: v.latitude_e7,
            longitude_e7: v.longitude_e7,
            altitude_m: v.altitude_m,
        }
    }
}

impl From<dto::TrafficControls> for s::TrafficControls {
    fn from(v: dto::TrafficControls) -> Self {
        Self {
            range_m: v.range_m,
            limit_range: v.limit_range,
            height_m: v.height_m,
            limit_height: v.limit_height,
            all_vehicles: v.all_vehicles,
            vehicle_ids: v.vehicle_ids,
            device_location: v.device_location,
            sites: v.sites.into_iter().map(Into::into).collect(),
            always_label: v.always_label,
            refresh_s: v.refresh_s,
            alerts_enabled: v.alerts_enabled,
        }
    }
}
impl From<dto::TrafficSite> for s::TrafficSite {
    fn from(v: dto::TrafficSite) -> Self {
        Self {
            id: v.id,
            name: v.name,
            latitude_e7: v.latitude_e7,
            longitude_e7: v.longitude_e7,
            altitude_m: v.altitude_m,
        }
    }
}
