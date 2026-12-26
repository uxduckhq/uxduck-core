//! Full app update consent and restart admission. The host downloads and installs;
//! this engine alone decides when the current state permits a handoff.
use std::collections::BTreeSet;

use serde_json::Value;
use uxduck_contracts::dto::tray::TrayAlert;
use uxduck_contracts::dto::update::{AppUpdateStatus, UpdatePhase};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::{Capability, ClientKind};
use uxduck_core::domain::command::ReceiptStatus;
use uxduck_core::domain::settings::LaunchAction;
use uxduck_core::domain::vehicle::Presence;

use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};

use crate::{ConnectionId, Engine, rpc::handlers::to_value};

/// An announced version's notification condition, before the version.
const UPDATE_NOTICE: &str = "app-update:";

#[derive(Default)]
pub(crate) struct Updates {
    pub status: AppUpdateStatus,
    pub watchers: BTreeSet<ConnectionId>,
    last_status: Option<AppUpdateStatus>,
    consent: Option<Consent>,
    dismissed: bool,
    check: bool,
    pub installing: bool,
}

struct Consent {
    version: String,
    when_idle: bool,
    stop_simulations: bool,
    interrupt_activity: bool,
}

pub(crate) fn handle(
    engine: &mut Engine,
    connection: ConnectionId,
    request: &ClientRequest,
    operator: bool,
    granted: &[Capability],
) -> Result<Value, ApiError> {
    if !granted.contains(&Capability::Read) {
        return Err(ApiError::new(
            ErrorKind::CapabilityDenied,
            Capability::Read.denied_message(),
        ));
    }
    if !matches!(request, ClientRequest::UpdateStatus(_)) && !operator {
        return Err(ApiError::new(
            ErrorKind::CapabilityDenied,
            "Only the UXDuck app on this computer can manage its updates.",
        ));
    }
    match request {
        ClientRequest::UpdateStatus(_) => {
            engine.app_update.watchers.insert(connection);
        }
        ClientRequest::UpdateCheck(_) => engine.app_update.check = true,
        ClientRequest::UpdateLater(_) => {
            engine.app_update.consent = None;
            engine.app_update.dismissed = true;
            engine.app_update_resolve_notices(|_| true);
        }
        ClientRequest::UpdateInstall(params) => {
            if engine.app_update.status.phase != UpdatePhase::Ready
                || engine.app_update.status.version.as_deref() != Some(&params.version)
            {
                return Err(ApiError::new(
                    ErrorKind::InvalidValue,
                    "That update is no longer ready. Check for updates again.",
                ));
            }
            if params.when_idle && (params.stop_simulations || params.interrupt_activity) {
                return Err(ApiError::new(
                    ErrorKind::InvalidValue,
                    "Interrupting activity requires installing now, not when idle.",
                ));
            }
            let blockers = engine.app_update_blockers_for(params.stop_simulations);
            if !params.when_idle && !params.interrupt_activity && !blockers.is_empty() {
                return Err(ApiError::new(
                    ErrorKind::InvalidValue,
                    format!("UXDuck cannot restart yet: {}", blockers.join(", ")),
                ));
            }
            engine.app_update.consent = Some(Consent {
                version: params.version.clone(),
                when_idle: params.when_idle,
                stop_simulations: params.stop_simulations,
                interrupt_activity: params.interrupt_activity,
            });
            engine.app_update.dismissed = false;
        }
        _ => return Err(ApiError::new(ErrorKind::Internal, "not an update method")),
    }
    engine.push_tray();
    to_value(&engine.app_update_status())
}

impl Engine {
    /// Push changed status to subscribers after a host engine turn. This also
    /// covers work held outside journaled state, such as AI tasks and transfers.
    pub fn app_update_flush(&mut self) {
        if self.app_update.watchers.is_empty() {
            return;
        }
        let status = self.app_update_status();
        if self.app_update.last_status.as_ref() == Some(&status) {
            return;
        }
        let frame = crate::rpc::router::notification(
            &uxduck_contracts::rpc::ServerNotification::UpdateStatus(status.clone()),
        );
        self.app_update.last_status = Some(status);
        let watchers: Vec<_> = self.app_update.watchers.iter().copied().collect();
        for connection in watchers {
            if self
                .connections
                .get(&connection)
                .and_then(|c| c.admitted.as_ref())
                .is_some_and(|a| a.granted.contains(&Capability::Read))
            {
                self.send(connection, &frame);
            }
        }
    }

    /// Evaluate current state, including vehicles last seen armed before losing
    /// contact. Missing simulator provenance is treated as real hardware.
    #[must_use]
    pub fn app_update_blockers(&self) -> Vec<String> {
        self.app_update_blockers_for(false)
    }

    fn app_update_blockers_for(&self, stop_simulations: bool) -> Vec<String> {
        let mut blockers = Vec::new();
        for vehicle in self.state.vehicles.values().filter(|v| !v.replay) {
            let simulated = self
                .state
                .links
                .get(&vehicle.link_id)
                .is_some_and(|link| link.kind.is_simulator());
            if !simulated && vehicle.armed {
                blockers.push(if vehicle.presence == Presence::Offline {
                    format!(
                        "{} was last seen armed. Reconnect and confirm it is disarmed",
                        vehicle.name
                    )
                } else {
                    format!("{} is armed", vehicle.name)
                });
            } else if !simulated && vehicle.presence != Presence::Offline {
                blockers.push(format!("{} is connected", vehicle.name));
            }
        }
        // Includes simulations, forwarding and every recording, including cameras
        // not assigned to a vehicle. Also covers a simulator before discovery.
        for stop in self.stop_preview().stops {
            use uxduck_contracts::dto::app::StopKind;
            let reason = match stop.kind {
                StopKind::Simulation if stop_simulations => continue,
                StopKind::Simulation => "Simulations are running",
                StopKind::ForwardLink => "Forwarding is active",
                StopKind::Recording => "A recording is in progress",
                StopKind::Vehicle => continue,
            };
            blockers.push(reason.into());
        }
        if self.state.controllers.values().any(|c| c.claim.is_some()) {
            blockers.push("A controller is active".into());
        }
        if self
            .state
            .vehicles
            .keys()
            .any(|id| self.transfers.uses_vehicle(id))
            || self.state.file_transfers.values().any(|t| t.state.active())
            || !self.transfers.plan_jobs.is_empty()
        {
            blockers.push("A vehicle transfer is in progress".into());
        }
        if self
            .state
            .receipts
            .values()
            .any(|r| r.status == ReceiptStatus::Sent)
            || !self.state.approvals.is_empty()
            || !self.turns.is_empty()
        {
            blockers.push("A command, approval or AI task is in progress".into());
        }
        blockers
    }

    #[must_use]
    pub fn app_update_installing(&self) -> bool {
        self.app_update.installing
    }

    fn has_update_ui(&self) -> bool {
        self.connections.values().any(|c| {
            c.admitted
                .as_ref()
                .is_some_and(|a| matches!(a.kind, ClientKind::OperatorUi | ClientKind::Shell))
        })
    }

    #[must_use]
    pub fn app_update_reopen_target(&self) -> Option<LaunchAction> {
        // A shell connection lives until its last window closes, including
        // minimized windows. Page visibility alone loses those open windows.
        if self.connections.values().any(|connection| {
            connection
                .admitted
                .as_ref()
                .is_some_and(|client| client.kind == ClientKind::Shell)
        }) {
            Some(LaunchAction::Window)
        } else if self.has_visible_ui() {
            Some(LaunchAction::Browser)
        } else {
            None
        }
    }

    #[must_use]
    pub fn app_update_status(&self) -> AppUpdateStatus {
        let mut status = self.app_update.status.clone();
        status.current.clone_from(&self.config.daemon_version);
        status.push_updates = true;
        status.can_install_anyway = true;
        let blockers_without_simulations = self.app_update_blockers_for(true);
        let blockers = self.app_update_blockers();
        status.can_install_with_simulations =
            !blockers.is_empty() && blockers_without_simulations.is_empty();
        status.blockers = if self
            .app_update
            .consent
            .as_ref()
            .is_some_and(|c| c.interrupt_activity)
        {
            Vec::new()
        } else if self
            .app_update
            .consent
            .as_ref()
            .is_some_and(|c| c.stop_simulations)
        {
            blockers_without_simulations
        } else {
            blockers
        };
        if self
            .app_update
            .consent
            .as_ref()
            .is_some_and(|c| c.when_idle)
            && self.has_update_ui()
        {
            status
                .blockers
                .push("Close UXDuck's windows and browser tabs when you have finished".into());
        }
        status.unheard_armed = self
            .state
            .vehicles
            .values()
            .filter(|v| {
                v.armed
                    && !v.replay
                    && v.presence == Presence::Offline
                    && !self.heard_this_run.contains(&v.id)
            })
            .map(|v| v.id.clone())
            .collect();
        status.install_when_idle = self.app_update.consent.is_some();
        status.dismissed = self.app_update.dismissed;
        status
    }

    /// A new version always requires fresh consent. Download errors don't start
    /// a pending installation, and consent never survives quitting UXDuck.
    pub fn app_update_publish(&mut self, status: AppUpdateStatus) {
        if self.app_update.status.version != status.version || status.phase != UpdatePhase::Ready {
            self.app_update.consent = None;
            self.app_update.dismissed = false;
        }
        // A version that is installed, gone from the channel or replaced
        // by a newer one is no longer news (FB-97).
        let running = self.config.daemon_version.clone();
        let ready = (status.phase == UpdatePhase::Ready).then(|| status.version.clone());
        let current = status.phase == UpdatePhase::Current;
        self.app_update_resolve_notices(|version| {
            current
                || version == running
                || ready
                    .as_ref()
                    .is_some_and(|r| r.as_deref() != Some(version))
        });
        self.app_update.status = status;
        self.push_tray();
    }

    /// Says once that a downloaded version is ready, in the notifications,
    /// when nothing in flight would be interrupted by it. The host remembers
    /// the versions it announced, so a restart doesn't say it again.
    /// Returns whether it was said, now or before.
    pub fn app_update_announce(&mut self, version: &str) -> bool {
        if self.app_update.status.phase != UpdatePhase::Ready
            || self.app_update.status.version.as_deref() != Some(version)
            || !self.app_update_blockers().is_empty()
        {
            return false;
        }
        self.raise(crate::commands::Raise {
            severity: Severity::Info,
            kind: NotificationKind::Transient,
            subject: Subject::System,
            title: format!("UXDuck {version} is available"),
            body: Some(
                "Install it from Update available, or in Settings › About. Nothing installs without your permission."
                    .into(),
            ),
            actions: Vec::new(),
            condition: Some(format!("{UPDATE_NOTICE}{version}")),
            report: None,
        });
        true
    }

    fn app_update_resolve_notices(&mut self, stale: impl Fn(&str) -> bool) {
        let versions: Vec<String> = self
            .state
            .notifications
            .values()
            .filter_map(|n| n.condition.as_deref()?.strip_prefix(UPDATE_NOTICE))
            .filter(|version| stale(version))
            .map(str::to_owned)
            .collect();
        for version in versions {
            self.resolve(&format!("{UPDATE_NOTICE}{version}"));
        }
    }

    #[must_use]
    pub fn app_update_pending(&self) -> bool {
        self.app_update.check || self.app_update.consent.is_some()
    }

    /// Changing eligibility invalidates prepared work and any consent immediately.
    pub(crate) fn app_update_settings_changed(&mut self, was_beta: bool) {
        if was_beta == self.state.settings.include_beta {
            return;
        }
        self.app_update.consent = None;
        self.app_update.dismissed = false;
        self.app_update.status = AppUpdateStatus {
            phase: if self.app_update.status.phase == UpdatePhase::Unavailable {
                UpdatePhase::Unavailable
            } else {
                UpdatePhase::Checking
            },
            ..AppUpdateStatus::default()
        };
        self.app_update.check = true;
        self.push_tray();
    }

    /// Atomically reject readiness from a download with obsolete eligibility.
    pub fn app_update_publish_for_channel(
        &mut self,
        include_beta: bool,
        status: AppUpdateStatus,
    ) -> bool {
        if self.state.settings.include_beta != include_beta {
            return false;
        }
        self.app_update_publish(status);
        true
    }

    /// Opening UXDuck while its background process already runs checks for an
    /// update, as starting that process does. Only the first window counts,
    /// and a version already prepared keeps its Later and consent.
    pub(crate) fn app_update_window_opened(&mut self, connection: ConnectionId) {
        let window = |c: &crate::Connection| {
            c.admitted.as_ref().is_some_and(|a| {
                a.operator && matches!(a.kind, ClientKind::OperatorUi | ClientKind::Shell)
            })
        };
        let first = self.connections.get(&connection).is_some_and(window)
            && !self
                .connections
                .iter()
                .any(|(id, c)| *id != connection && window(c));
        if first
            && matches!(
                self.app_update.status.phase,
                UpdatePhase::Current | UpdatePhase::Failed
            )
        {
            self.app_update.check = true;
        }
    }

    pub fn app_update_request_check(&mut self) {
        self.app_update.check = true;
    }

    #[must_use]
    pub fn app_update_take_check(&mut self) -> bool {
        std::mem::take(&mut self.app_update.check)
    }

    #[must_use]
    pub fn app_update_approved(&self) -> bool {
        self.app_update.status.phase == UpdatePhase::Ready
            && self.app_update.consent.as_ref().is_some_and(|consent| {
                self.app_update.status.version.as_deref() == Some(consent.version.as_str())
                    && (!consent.when_idle || !self.has_update_ui())
                    && (consent.interrupt_activity
                        || self
                            .app_update_blockers_for(consent.stop_simulations)
                            .is_empty())
            })
    }

    /// Called only after the installer worker is ready. This final check and
    /// freeze run in the same engine turn, preventing new RPC work before stop.
    pub fn app_update_handoff(&mut self) -> bool {
        if !self.app_update_approved() {
            return false;
        }
        self.app_update.installing = true;
        self.app_update.status.phase = UpdatePhase::Installing;
        self.push_tray();
        self.stop = true;
        true
    }

    pub(crate) fn app_update_notice(&self) -> Option<TrayAlert> {
        let status = &self.app_update.status;
        // Only a genuinely empty ground station gets a system notification.
        // Known real vehicles, even offline, keep updates inside the app.
        if status.phase != UpdatePhase::Ready
            || self.app_update.dismissed
            || self.app_update.consent.is_some()
            || !self.state.vehicles.is_empty()
            || !self.app_update_blockers().is_empty()
        {
            return None;
        }
        Some(TrayAlert {
            id: status.version.clone()?,
            title: "A UXDuck update is ready".into(),
            message:
                "Open UXDuck to review and install it. Nothing installs without your permission."
                    .into(),
        })
    }
}
