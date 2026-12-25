//! What this computer lets every client use (ADR-0068 M4, M10 to M12): the
//! strictest of the account's layers (its home organisation's baseline and its
//! profile there, from the API's signed copy) and the computer's (its policy
//! files), with what each feature needs, refused for every client before any
//! approval is asked for, and pushed to the connections that read it. A
//! change that removes a feature waits while a real vehicle is armed. A
//! window that previews someone else (M16) has one more layer on top of
//! that, which only removes and applies at once.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use uxduck_contracts::dto::features::PreviewKind;
use uxduck_contracts::dto::features::{
    ACCOUNT_POLICY_SCHEMA, Access, AccountFeatures, AccountPolicy, Feature, FeatureLayer,
    FeaturePreview, FeatureReason, FeatureState, FeatureStatus, Features, OrganizationDefaults,
    Placement, PolicyFile, SettingLock, SignedFeatures,
};
use uxduck_contracts::dto::link::LinkKind;
use uxduck_contracts::dto::settings::LockableSetting;
use uxduck_contracts::dto::trace::Transport;
use uxduck_contracts::errors::ApiError;
use uxduck_contracts::rpc::{ClientRequest, ServerNotification, Target};
use uxduck_core::domain::client::ClientKind;
use uxduck_core::domain::command::{Command, CommandClass};
use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};
use uxduck_core::domain::vehicle::{Presence, Vehicle};

use crate::{ConnectionId, Engine};

/// One policy file as the host read it (M9, M10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputerPolicy {
    pub file: PolicyFile,
    /// The states it sets, its groups already given to their features.
    /// Unused while `file.error` is set: every feature but the floor is
    /// Off then.
    pub states: BTreeMap<Feature, FeatureState>,
    /// The settings it locks to their stricter side (M8). Every one is
    /// locked while `file.error` is set.
    pub locks: BTreeSet<LockableSetting>,
}

/// The account's layers as the host has them (M11): the copy kept with the
/// sign-in once it checks out, or why it did not. The kept copy is the last
/// one that checked out, and a newer copy that does not leaves it in force
/// (`received`). Only a sign-in with no copy that checks out holds every
/// feature but the floor Off, as an unreadable policy file does (M10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountLayer {
    Policy(Box<AccountPolicy>),
    /// The kept copy, still in force, and why the server's newer copy was
    /// refused.
    Kept {
        policy: Box<AccountPolicy>,
        refused: String,
    },
    Unchecked(String),
}

impl AccountLayer {
    /// The layer the copy kept with `account`'s sign-in makes: its policy
    /// when one of `keys` (minisign public keys, base64) signed it for that
    /// account, else why not. `refused` is why the server's newest copy did
    /// not replace it, if it did not.
    #[must_use]
    pub fn of(
        copy: &SignedFeatures,
        keys: &[String],
        account: &str,
        refused: Option<String>,
    ) -> Self {
        match (verify_account_policy(copy, keys, account), refused) {
            (Ok(policy), None) => Self::Policy(Box::new(policy)),
            (Ok(policy), Some(refused)) => Self::Kept {
                policy: Box::new(policy),
                refused,
            },
            (Err(error), _) => Self::Unchecked(error),
        }
    }

    /// The policy in force, if a copy checks out.
    fn policy(&self) -> Option<&AccountPolicy> {
        match self {
            Self::Policy(policy) | Self::Kept { policy, .. } => Some(policy),
            Self::Unchecked(_) => None,
        }
    }
}

/// What the server's copy does to the one kept with an account's sign-in
/// (M11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Received {
    /// It replaces the kept one: it checks out and is no older, or the kept
    /// one does not check out either, so a first sign-in fails closed.
    Replaces,
    /// It checks out for this account but is older than the kept one, as
    /// when two of the server's answers cross. It is set aside, and nothing
    /// is said.
    Older,
    /// It does not check out or is for another account, and this is why.
    /// The kept one stays in force.
    Refused(String),
}

/// What the server's copy does to the one kept with `account`'s sign-in
/// (M11).
#[must_use]
pub fn received(
    copy: &SignedFeatures,
    kept: Option<&SignedFeatures>,
    keys: &[String],
    account: &str,
) -> Received {
    let Some(kept) = kept.and_then(|kept| verify_account_policy(kept, keys, account).ok()) else {
        return Received::Replaces;
    };
    match verify_account_policy(copy, keys, account) {
        Err(why) => Received::Refused(why),
        // The API writes `toISOString()`'s fixed width, so text order is time order.
        Ok(policy) if policy.issued_at < kept.issued_at => Received::Older,
        Ok(_) => Received::Replaces,
    }
}

/// The account's policy in a copy one of `keys` signed for `account` (M11).
///
/// # Errors
/// Why it cannot be used: no key, a signature that does not check out, a
/// payload this build does not read, or a copy for another account.
pub fn verify_account_policy(
    copy: &SignedFeatures,
    keys: &[String],
    account: &str,
) -> Result<AccountPolicy, String> {
    if keys.is_empty() {
        return Err(
            "this build of UXDuck has no key to check your organisation's features with".into(),
        );
    }
    let signature = minisign_verify::Signature::decode(&copy.signature)
        .map_err(|e| format!("the server's signature cannot be read: {e}"))?;
    let signed = keys.iter().any(|key| {
        minisign_verify::PublicKey::from_base64(key.trim()).is_ok_and(|key| {
            key.verify(copy.payload.as_bytes(), &signature, true)
                .is_ok()
        })
    });
    if !signed {
        return Err("the server's copy of your organisation's features does not check out".into());
    }
    let policy: AccountPolicy = serde_json::from_str(&copy.payload).map_err(|e| {
        format!("the server's copy of your organisation's features cannot be read: {e}")
    })?;
    if policy.schema != ACCOUNT_POLICY_SCHEMA {
        return Err(format!(
            "the server's copy of your organisation's features is {}, which this build does not read",
            policy.schema
        ));
    }
    if policy.account != account {
        return Err(
            "the server's copy of your organisation's features is for another account".into(),
        );
    }
    Ok(policy)
}

#[derive(Debug, Default)]
pub(crate) struct FeatureSet {
    applied: Features,
    computer: Vec<ComputerPolicy>,
    account: Option<AccountLayer>,
    /// What the policies hold, kept while a part of it waits for the last
    /// real vehicle to disarm (M12).
    target: Option<Features>,
    readers: BTreeSet<ConnectionId>,
}

impl FeatureSet {
    pub(crate) fn disconnected(&mut self, connection: ConnectionId) {
        self.readers.remove(&connection);
    }
}

const WAITING: &str = "features-waiting";
const UNREADABLE: &str = "policy-file:";
const UNCHECKED: &str = "account-features";
const REFUSED: &str = "account-features-refused";

/// What the account's layers hold a feature at, baseline first (M4, M7).
fn account_reasons(account: Option<&AccountLayer>, id: Feature) -> Vec<FeatureReason> {
    let reason = |layer, state| FeatureReason {
        layer,
        state,
        by: None,
        profile: None,
        contact: None,
        file: None,
        needs: None,
    };
    match account {
        None => Vec::new(),
        Some(AccountLayer::Unchecked(_)) => vec![reason(FeatureLayer::Baseline, FeatureState::Off)],
        Some(layer) => {
            let Some(organization) = layer
                .policy()
                .and_then(|policy| policy.organization.as_ref())
            else {
                return Vec::new();
            };
            let held = |layer, states: &std::collections::BTreeMap<String, FeatureState>| {
                let state = states.get(id.id()).copied().unwrap_or_default();
                (state != FeatureState::On).then(|| FeatureReason {
                    by: Some(organization.name.clone()),
                    profile: (layer == FeatureLayer::Profile)
                        .then(|| organization.profile.name.clone()),
                    contact: organization.contact.clone(),
                    ..reason(layer, state)
                })
            };
            [
                held(FeatureLayer::Baseline, &organization.baseline.states),
                held(FeatureLayer::Profile, &organization.profile.states),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
    }
}

/// The account's layers that lock a setting (M8), baseline first. A copy
/// that does not check out locks every one, as it turns every feature off.
fn account_locks(account: Option<&AccountLayer>, id: LockableSetting) -> Vec<FeatureReason> {
    let reason = |layer| FeatureReason {
        layer,
        state: FeatureState::Off,
        by: None,
        profile: None,
        contact: None,
        file: None,
        needs: None,
    };
    match account {
        None => Vec::new(),
        Some(AccountLayer::Unchecked(_)) => vec![reason(FeatureLayer::Baseline)],
        Some(layer) => {
            let Some(organization) = layer
                .policy()
                .and_then(|policy| policy.organization.as_ref())
            else {
                return Vec::new();
            };
            let held = |layer, locks: &[String]| {
                locks
                    .iter()
                    .any(|lock| lock == id.id())
                    .then(|| FeatureReason {
                        by: Some(organization.name.clone()),
                        profile: (layer == FeatureLayer::Profile)
                            .then(|| organization.profile.name.clone()),
                        contact: organization.contact.clone(),
                        ..reason(layer)
                    })
            };
            [
                held(FeatureLayer::Baseline, &organization.baseline.locks),
                held(FeatureLayer::Profile, &organization.profile.locks),
            ]
            .into_iter()
            .flatten()
            .collect()
        }
    }
}

/// Every setting a layer locks (M8), with each layer that locks it. Locks
/// always agree, since each points to the stricter side.
#[must_use]
pub fn compose_locks(
    policies: &[ComputerPolicy],
    account: Option<&AccountLayer>,
) -> Vec<SettingLock> {
    LockableSetting::ALL
        .into_iter()
        .filter_map(|id| {
            let mut reasons = account_locks(account, id);
            reasons.extend(
                policies
                    .iter()
                    .filter(|policy| policy.file.error.is_some() || policy.locks.contains(&id))
                    .map(|policy| FeatureReason {
                        layer: FeatureLayer::Computer,
                        state: FeatureState::Off,
                        by: policy.file.organization.clone(),
                        profile: None,
                        contact: policy.file.contact.clone(),
                        file: Some(policy.file.path.clone()),
                        needs: None,
                    }),
            );
            (!reasons.is_empty()).then(|| SettingLock {
                id,
                value: id.stricter(),
                reasons,
            })
        })
        .collect()
}

/// What `features/get` says of the account's layers.
fn account_features(account: Option<&AccountLayer>) -> Option<AccountFeatures> {
    match account? {
        AccountLayer::Unchecked(error) => Some(AccountFeatures {
            error: Some(error.clone()),
            ..AccountFeatures::default()
        }),
        layer => layer
            .policy()?
            .organization
            .as_ref()
            .map(|organization| AccountFeatures {
                organization: Some(organization.name.clone()),
                profile: Some(organization.profile.name.clone()),
                contact: organization.contact.clone(),
                baseline_version: Some(organization.baseline.version),
                profile_version: Some(organization.profile.version),
                changed_by: organization.changed_by.clone(),
                changed_at: organization.changed_at.clone(),
                error: None,
            }),
    }
}

/// The strictest of every layer (M4): the account's, from the API's copy,
/// and the computer's files, an unreadable file or a copy that does not
/// check out holding every feature Off (M10), and a feature held at least
/// as far as what it needs (M1).
#[must_use]
pub fn compose(policies: &[ComputerPolicy], account: Option<&AccountLayer>) -> Features {
    let mut features: Vec<FeatureStatus> = Feature::ALL
        .into_iter()
        .map(|id| {
            let mut reasons = account_reasons(account, id);
            reasons.extend(policies.iter().filter_map(|policy| {
                let state = if policy.file.error.is_some() {
                    FeatureState::Off
                } else {
                    policy.states.get(&id).copied().unwrap_or_default()
                };
                (state != FeatureState::On).then(|| FeatureReason {
                    layer: FeatureLayer::Computer,
                    state,
                    by: policy.file.organization.clone(),
                    profile: None,
                    contact: policy.file.contact.clone(),
                    file: Some(policy.file.path.clone()),
                    needs: None,
                })
            }));
            FeatureStatus {
                id,
                state: reasons.iter().map(|r| r.state).max().unwrap_or_default(),
                reasons,
            }
        })
        .collect();
    hold_needs(&mut features);
    Features {
        features,
        files: policies.iter().map(|p| p.file.clone()).collect(),
        account: account_features(account),
        waiting: Vec::new(),
        preview: None,
        locks: compose_locks(policies, account),
    }
}

/// Holds each feature at least as far as what it needs, with that
/// feature's reasons (M1).
fn hold_needs(features: &mut [FeatureStatus]) {
    let mut changed = true;
    while changed {
        changed = false;
        for index in 0..features.len() {
            for need in features[index].id.needs() {
                let Some(held) = features.iter().find(|s| s.id == *need).cloned() else {
                    continue;
                };
                for reason in held.reasons {
                    let reason = FeatureReason {
                        needs: reason.needs.or(Some(*need)),
                        ..reason
                    };
                    let status = &mut features[index];
                    if !status.reasons.contains(&reason) {
                        status.state = status.state.max(reason.state);
                        status.reasons.push(reason);
                        changed = true;
                    }
                }
            }
        }
    }
}

/// What a window that previews someone else gets (M16): its own set with
/// the preview's states on top, the strictest of the two for each feature,
/// so a preview never adds. Each feature the preview holds has its reason,
/// after the window's own, and what needs it follows.
#[must_use]
pub fn previewed(own: &Features, preview: &FeaturePreview) -> Features {
    let mut next = own.clone();
    let held = preview.held();
    for status in &mut next.features {
        let Some(&state) = held.get(status.id.id()) else {
            continue;
        };
        status.state = status.state.max(state);
        status.reasons.push(FeatureReason {
            layer: FeatureLayer::Preview,
            state,
            by: preview
                .organization
                .as_ref()
                .map(|organization| organization.name.clone()),
            profile: Some(match preview.kind {
                PreviewKind::SignedOut => preview.label(),
                _ => preview.name.clone(),
            }),
            contact: None,
            file: None,
            needs: None,
        });
    }
    hold_needs(&mut next.features);
    next.preview = Some(FeaturePreview {
        states: held,
        ..preview.clone()
    });
    next
}

/// The floor's commands to stop (M3): hold, loiter, return, land and
/// disarm, which no policy keeps from a vehicle.
fn stops(command: &uxduck_contracts::dto::command::Command) -> bool {
    let command = Command::from(command.clone());
    matches!(command, Command::Disarm) || command.class() == CommandClass::Safety
}

impl Engine {
    /// What this computer lets every client use now.
    #[must_use]
    pub fn features(&self) -> &Features {
        &self.features.applied
    }

    /// The computer's policy files, as the host read them (M9, M10). A
    /// file that cannot be read is said in a notification that stays until
    /// it can. What they add applies at once, and what they remove when no
    /// real vehicle is armed (M12).
    pub fn set_computer_policies(&mut self, policies: &[ComputerPolicy]) {
        let unreadable: BTreeSet<String> = policies
            .iter()
            .filter(|p| p.file.error.is_some())
            .map(|p| format!("{UNREADABLE}{}", p.file.path))
            .collect();
        let cleared: Vec<String> = self
            .state
            .notifications
            .values()
            .filter_map(|n| n.condition.clone())
            .filter(|c| c.starts_with(UNREADABLE) && !unreadable.contains(c))
            .collect();
        for condition in cleared {
            self.resolve(&condition);
        }
        for policy in policies {
            let Some(error) = &policy.file.error else {
                continue;
            };
            self.raise_or_update(crate::commands::Raise {
                severity: Severity::Alarm,
                kind: NotificationKind::Persistent,
                subject: Subject::System,
                title: "UXDuck can't use this computer's policy file".into(),
                body: Some(format!(
                    "{}: {error}. Every feature but the safety floor is off until the file is fixed.",
                    policy.file.path
                )),
                actions: Vec::new(),
                condition: Some(format!("{UNREADABLE}{}", policy.file.path)),
                report: None,
            });
        }
        self.features.computer = policies.to_vec();
        self.recompose();
    }

    /// The account's layers (M11), from the API's copy, or none while
    /// signed out: signing out drops them and keeps the computer's (M12). A
    /// sign-in with no copy that checks out, or a newer copy refused while
    /// the last one stays in force, is said in a notification that stays
    /// until a copy checks out. What they add applies at once, and what they
    /// remove when no real vehicle is armed (M12).
    pub fn set_account_policy(&mut self, account: Option<AccountLayer>) {
        let notice = match &account {
            Some(AccountLayer::Unchecked(error)) => Some((
                UNCHECKED,
                Severity::Alarm,
                "UXDuck can't check your organisation's features",
                format!(
                    "{error}. Every feature but the safety floor is off until UXDuck gets a copy it can check from the server."
                ),
            )),
            Some(AccountLayer::Kept { refused, .. }) => Some((
                REFUSED,
                Severity::Warning,
                "UXDuck couldn't check your organisation's newer features",
                format!(
                    "UXDuck didn't use the newer copy the server sent, because {refused}. It keeps the last copy it could check until the server sends one it can."
                ),
            )),
            _ => None,
        };
        for condition in [UNCHECKED, REFUSED] {
            if notice
                .as_ref()
                .is_none_or(|(raised, ..)| *raised != condition)
            {
                self.resolve(condition);
            }
        }
        if let Some((condition, severity, title, body)) = notice {
            self.raise_or_update(crate::commands::Raise {
                severity,
                kind: NotificationKind::Persistent,
                subject: Subject::System,
                title: title.into(),
                body: Some(body),
                actions: Vec::new(),
                condition: Some(condition.into()),
                report: None,
            });
        }
        if self.features.account == account {
            return;
        }
        self.features.account = account;
        self.recompose();
    }

    fn recompose(&mut self) {
        self.features.target = Some(compose(
            &self.features.computer,
            self.features.account.as_ref(),
        ));
        self.apply_features();
    }

    /// Applies what the policies hold: all of it while no real vehicle is
    /// armed, else what it adds, the rest waiting for the last to disarm
    /// (M12). A new lock is a removal and waits too, and a lifted one
    /// applies at once. Watch links turned off end this computer's links
    /// once that applies, so a remote observer watches until the vehicle
    /// lands. Called again whenever a vehicle's state changes.
    pub(crate) fn apply_features(&mut self) {
        let Some(target) = self.features.target.take() else {
            return;
        };
        let mut next = target.clone();
        let mut locks_wait = false;
        if self.real_vehicle_armed() {
            for status in &mut next.features {
                let now = self.features.applied.status(status.id);
                if status.state > now.state {
                    next.waiting.push(std::mem::replace(status, now));
                }
            }
            let locks = next.locks.len();
            next.locks
                .retain(|lock| self.features.applied.lock(lock.id).is_some());
            locks_wait = next.locks.len() < locks;
        }
        if next.waiting.is_empty() && !locks_wait {
            self.resolve(WAITING);
        } else {
            let by = next
                .account
                .as_ref()
                .and_then(|a| a.organization.clone())
                .or_else(|| next.files.iter().find_map(|f| f.organization.clone()))
                .unwrap_or_else(|| "This computer's policy file".into());
            self.raise_or_update(crate::commands::Raise {
                severity: Severity::Info,
                kind: NotificationKind::Persistent,
                subject: Subject::System,
                title: format!("{by} changed what you can use. It applies after you land."),
                body: None,
                actions: Vec::new(),
                condition: Some(WAITING.into()),
                report: None,
            });
            self.features.target = Some(target);
        }
        if next == self.features.applied {
            return;
        }
        let watching = self.features.applied.state(Feature::WatchLinks) == FeatureState::On;
        self.features.applied = next;
        if watching && self.features.applied.state(Feature::WatchLinks) != FeatureState::On {
            self.end_watch_links();
        }
        self.hold_locked_settings();
        // A controller already claimed drives only what is still allowed.
        let claimed: Vec<String> = self
            .state
            .controllers
            .values()
            .filter(|c| c.claim.is_some())
            .map(|c| c.id.clone())
            .collect();
        for id in claimed {
            self.route(&id);
        }
        let readers: Vec<ConnectionId> = self.features.readers.iter().copied().collect();
        for reader in readers {
            let frame = crate::rpc::router::notification(&ServerNotification::FeaturesChanged(
                self.features_for(reader).into_owned(),
            ));
            self.send(reader, &frame);
        }
    }

    /// The home organisation's defaults for a new operator (M8), while a copy that
    /// checks out is kept with the sign-in.
    #[must_use]
    pub fn organization_defaults(&self) -> OrganizationDefaults {
        self.features
            .account
            .as_ref()
            .and_then(AccountLayer::policy)
            .and_then(|policy| policy.organization.as_ref())
            .map_or_default(|organization| organization.baseline.defaults.clone())
    }

    /// The home organisation and where the person's flights go in it (S442):
    /// this computer's choice, else the account's. None outside one, and with
    /// an API that keeps no flights for organisations.
    pub(crate) fn flights_to(
        &self,
    ) -> Option<(
        &uxduck_contracts::dto::features::OrganizationPolicy,
        uxduck_core::domain::settings::FlightsTo,
    )> {
        let organization = self
            .features
            .account
            .as_ref()
            .and_then(AccountLayer::policy)
            .and_then(|policy| policy.organization.as_ref())?;
        let accounts = organization.flights_to?.into();
        let here = self.state.settings.flights_to.as_ref();
        let to = here
            .filter(|chosen| chosen.organization == organization.id)
            .map_or(accounts, |chosen| chosen.to);
        Some((organization, to))
    }

    /// Whose a flight arming now is.
    pub(crate) fn flight_owner(&self) -> Option<uxduck_core::domain::flight::FlightOwner> {
        use uxduck_core::domain::{flight::FlightOwner, settings::FlightsTo};
        self.flights_to().map(|(organization, to)| match to {
            FlightsTo::Personal => FlightOwner::Personal,
            FlightsTo::Organization => FlightOwner::Organization {
                id: organization.id.clone(),
                name: organization.name.clone(),
            },
        })
    }

    /// Refuses a change that would turn a locked setting off its stricter
    /// side (M8): `feature-off` with the lock and who holds it. Setting it
    /// to that side, as a client that sends every switch does, passes.
    ///
    /// # Errors
    /// The lock on the first such setting.
    pub(crate) fn check_locks(
        &self,
        changes: &[(LockableSetting, Option<bool>)],
    ) -> Result<(), ApiError> {
        for (setting, value) in changes {
            if let (Some(value), Some(lock)) = (value, self.features.applied.lock(*setting))
                && *value != lock.value
            {
                return Err(ApiError::setting_locked(lock.clone()));
            }
        }
        Ok(())
    }

    /// Holds every applied lock's setting at its stricter side (M8): the
    /// daemon's own switches, and place search for every operator. A lock
    /// that lifts leaves each where it was, for the person to change.
    fn hold_locked_settings(&mut self) {
        let locks = self.features.applied.locks.clone();
        let before = self.state.settings.clone();
        let mut settings = before.clone();
        for lock in &locks {
            let field = match lock.id {
                LockableSetting::UsageAnalytics => &mut settings.usage_analytics,
                LockableSetting::ShareConversations => &mut settings.share_conversations,
                LockableSetting::ShareFlightData => &mut settings.share_flight_data,
                LockableSetting::LiveSharing => &mut settings.live_sharing,
                LockableSetting::BetaReleases => &mut settings.include_beta,
                LockableSetting::PlaceSearch => continue,
            };
            *field = lock.value;
        }
        let daemon = || uxduck_core::events::Actor {
            client_id: "daemon".into(),
            operator_id: None,
            identity: None,
        };
        if settings != before {
            settings.version += 1;
            self.commit_as(
                daemon(),
                uxduck_core::events::Change::SettingsChanged { settings },
            );
            self.app_update_settings_changed(before.include_beta);
            self.analytics_settings_changed(&before);
            if before.live_sharing && !self.state.settings.live_sharing {
                self.end_watch_links();
            }
        }
        let Some(lock) = locks.iter().find(|l| l.id == LockableSetting::PlaceSearch) else {
            return;
        };
        let held: Vec<_> = self
            .state
            .operators
            .values()
            .filter(|operator| operator.place_search != lock.value)
            .cloned()
            .collect();
        for mut operator in held {
            operator.place_search = lock.value;
            operator.version += 1;
            self.commit_as(
                daemon(),
                uxduck_core::events::Change::OperatorUpserted { operator },
            );
        }
    }

    /// A real vehicle heard in this run that is armed (M12): a removal
    /// waits for it, even while its link is lost.
    fn real_vehicle_armed(&self) -> bool {
        self.state.vehicles.values().any(|v| {
            v.armed
                && !v.replay
                && !self.simulated_by_evidence(v)
                && (v.presence != Presence::Offline || v.last_heartbeat_us >= self.started_us)
        })
    }

    /// `features/get`: the connection's set, and its changes from now on.
    pub(crate) fn read_features(&mut self, connection: ConnectionId) -> Features {
        self.features.readers.insert(connection);
        self.features_for(connection).into_owned()
    }

    /// What this connection may use: what this computer allows, with what
    /// it previews on top (M16).
    pub(crate) fn features_for(&self, connection: ConnectionId) -> Cow<'_, Features> {
        match self.preview_of(connection) {
            Some(preview) => Cow::Owned(previewed(&self.features.applied, preview)),
            None => Cow::Borrowed(&self.features.applied),
        }
    }

    /// What this connection previews, if anything (M16).
    pub(crate) fn preview_of(&self, connection: ConnectionId) -> Option<&FeaturePreview> {
        self.connections.get(&connection)?.preview.as_ref()
    }

    /// Previews someone else on this connection from now on, or ends the
    /// preview with none (M16): `client/preview`, and a turn started in a
    /// previewing window, on the agent's connection for it. It only
    /// removes, so it applies at once, whatever is armed. Never journaled.
    pub fn set_preview(&mut self, connection: ConnectionId, preview: Option<FeaturePreview>) {
        let Some(state) = self.connections.get_mut(&connection) else {
            return;
        };
        if state.preview == preview {
            return;
        }
        state.preview = preview;
        let client = state.client_id.clone();
        // A controller this window claimed drives only what it still may.
        let claimed: Vec<String> = self
            .state
            .controllers
            .values()
            .filter(|c| {
                c.claim
                    .as_ref()
                    .is_some_and(|claim| claim.client_id == client)
            })
            .map(|c| c.id.clone())
            .collect();
        for id in claimed {
            self.route(&id);
        }
        if self.features.readers.contains(&connection) {
            let frame = crate::rpc::router::notification(&ServerNotification::FeaturesChanged(
                self.features_for(connection).into_owned(),
            ));
            self.send(connection, &frame);
        }
    }

    /// Refuses what this computer's features do not allow (M3, M11), for
    /// every client and before any approval, what this connection previews
    /// included (M16): a method of an Off feature, a write of a View only
    /// one, and an agent past its own AI feature. With
    /// Real vehicles not On, no feature's write reaches a vehicle that is
    /// not simulated or a link that is not a simulator's, whatever it
    /// changes, the floor's stops apart. The links stay open, so a vehicle
    /// armed by its radio later still has the floor (M3). The core's writes
    /// pass: UXDuck's own records of a vehicle, and the floor.
    ///
    /// # Errors
    /// `feature-off`, naming the feature and who holds it.
    pub(crate) fn check_features(
        &self,
        connection: ConnectionId,
        request: &ClientRequest,
    ) -> Result<(), ApiError> {
        let (placement, access) = request.feature();
        let features = self.features_for(connection);
        let refuse = |status: FeatureStatus| ApiError::feature_off(status, access);
        features.allows(placement, access).map_err(refuse)?;
        if let Some(ai) = self.agent_feature(connection) {
            features
                .allows(Placement::Feature(ai), access)
                .map_err(refuse)?;
        }
        if features.state(Feature::RealVehicles) == FeatureState::On
            || access == Access::Read
            || placement == Placement::Core
        {
            return Ok(());
        }
        if let ClientRequest::CommandSend(params) = request
            && stops(&params.command)
        {
            return Ok(());
        }
        let real = |id: &str| {
            self.vehicle(id)
                .is_some_and(|v| !self.simulated_by_evidence(v))
        };
        let reaches_real = match request.target() {
            Target::Nothing => false,
            Target::Vehicle(id) => real(id),
            Target::Computer(id) => self
                .computer_of(id)
                .is_some_and(|(vehicle, _)| !self.simulated_by_evidence(vehicle)),
            Target::Vehicles(ids) => ids.iter().any(|id| real(id)),
            Target::Device(_) => true,
            Target::Link { id, kind } => {
                id.and_then(|id| self.state.links.get(id))
                    .is_some_and(|link| !link.kind.is_simulator())
                    || kind.is_some_and(|kind| !matches!(kind, LinkKind::Simulator { .. }))
            }
            Target::MissionRecord { record, vehicle } => vehicle
                .map(str::to_owned)
                .or_else(|| {
                    self.state
                        .mission_records
                        .get(record)
                        .map(|r| r.vehicle_id.clone())
                })
                .is_some_and(|id| real(&id)),
        };
        if reaches_real {
            return Err(ApiError::feature_off(
                features.status(Feature::RealVehicles),
                Access::Read,
            ));
        }
        Ok(())
    }

    /// Whether a controller the client `claimed_by` holds may drive this
    /// vehicle: Controllers On, and with Real vehicles not On only a
    /// simulated one (M3, M11), as that client's window previews too (M16).
    pub(crate) fn controller_may_drive(&self, claimed_by: Option<&str>, vehicle_id: &str) -> bool {
        let window = claimed_by.and_then(|client| {
            self.connections
                .iter()
                .find(|(_, c)| c.client_id == client)
                .map(|(id, _)| *id)
        });
        let features = match window {
            Some(connection) => self.features_for(connection),
            None => Cow::Borrowed(&self.features.applied),
        };
        features.state(Feature::Controllers) == FeatureState::On
            && (features.state(Feature::RealVehicles) == FeatureState::On
                || self
                    .vehicle(vehicle_id)
                    .is_some_and(|v| self.simulated_by_evidence(v)))
    }

    /// Whether a vehicle may be sent to while Real vehicles is not On: a
    /// plugin's own messages go by this (M11).
    pub(crate) fn real_vehicles_allow(&self, vehicle_id: &str) -> bool {
        self.features.applied.state(Feature::RealVehicles) == FeatureState::On
            || self
                .vehicle(vehicle_id)
                .is_some_and(|v| self.simulated_by_evidence(v))
    }

    /// Simulated as far as Real vehicles goes: on a simulator's link, or
    /// it reported a `SIM_` parameter. A person's own mark does not count,
    /// since one made before the policy came would let a real vehicle
    /// through (M11).
    fn simulated_by_evidence(&self, vehicle: &Vehicle) -> bool {
        vehicle.sim_evidence
            || self
                .state
                .links
                .get(&vehicle.link_id)
                .is_some_and(|link| link.kind.is_simulator())
    }

    /// A controller's button sends a command as the Cockpit would, and
    /// needs Controllers too.
    ///
    /// # Errors
    /// `feature-off`, naming the feature and who holds it.
    pub(crate) fn check_controller_command(
        &self,
        connection: ConnectionId,
        params: &uxduck_contracts::dto::command::CommandSendParams,
    ) -> Result<(), ApiError> {
        self.features_for(connection)
            .allows(Placement::Feature(Feature::Controllers), Access::Write)
            .map_err(|status| ApiError::feature_off(status, Access::Write))?;
        self.check_features(connection, &ClientRequest::CommandSend(params.clone()))
    }

    /// The AI feature an agent's connection also needs: the app's own
    /// agent AI chat, any other agent Outside agents (M11).
    fn agent_feature(&self, connection: ConnectionId) -> Option<Feature> {
        let state = self.connections.get(&connection)?;
        (state.admitted.as_ref()?.kind == ClientKind::Agent).then_some(
            if state.transport == Transport::Internal {
                Feature::AiChat
            } else {
                Feature::AiMcp
            },
        )
    }

    /// An outside agent is not admitted while Outside agents is Off (M11).
    ///
    /// # Errors
    /// `feature-off` for Outside agents.
    pub(crate) fn admit_agent(
        &self,
        connection: ConnectionId,
        kind: ClientKind,
    ) -> Result<(), ApiError> {
        let outside = self
            .connections
            .get(&connection)
            .is_some_and(|c| c.transport != Transport::Internal);
        if kind != ClientKind::Agent || !outside {
            return Ok(());
        }
        if self.features.applied.state(Feature::AiMcp) == FeatureState::Off {
            return Err(ApiError::feature_off(
                self.features.applied.status(Feature::AiMcp),
                Access::Read,
            ));
        }
        Ok(())
    }

    /// A turn on this model needs its AI feature: a person's own plan for
    /// a model run on this computer, else UXDuck's models (M11), as the
    /// window that sent it may use them (M16).
    ///
    /// # Errors
    /// `feature-off` for that feature.
    pub(crate) fn check_turn_model(
        &self,
        connection: ConnectionId,
        model: &str,
    ) -> Result<(), ApiError> {
        let local = model.starts_with("claude-code:") || model.starts_with("codex:");
        let feature = if local {
            Feature::AiOwnPlan
        } else {
            Feature::AiHosted
        };
        self.features_for(connection)
            .allows(Placement::Feature(feature), Access::Write)
            .map_err(|status| ApiError::feature_off(status, Access::Read))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test")]

    use super::*;

    fn policy(states: &[(Feature, FeatureState)], error: Option<&str>) -> ComputerPolicy {
        ComputerPolicy {
            file: PolicyFile {
                path: "/etc/uxduck/policy.json".into(),
                organization: Some("Acme Aerial".into()),
                contact: Some("ops@acme.example".into()),
                error: error.map(str::to_owned),
            },
            states: states.iter().copied().collect(),
            locks: BTreeSet::new(),
        }
    }

    #[test]
    fn no_policy_turns_nothing_off() {
        assert_eq!(compose(&[], None), Features::default());
    }

    #[test]
    fn a_feature_off_turns_off_what_needs_it_with_the_reason() {
        let features = compose(
            &[policy(
                &[
                    (Feature::Parameters, FeatureState::Off),
                    (Feature::Cockpit, FeatureState::View),
                ],
                None,
            )],
            None,
        );
        let tuning = features.status(Feature::Tuning);
        assert_eq!(tuning.state, FeatureState::Off);
        assert_eq!(tuning.reasons[0].needs, Some(Feature::Parameters));
        assert_eq!(tuning.reasons[0].by.as_deref(), Some("Acme Aerial"));
        assert_eq!(features.state(Feature::Controllers), FeatureState::View);
        assert_eq!(features.state(Feature::Missions), FeatureState::On);
    }

    #[test]
    fn the_strictest_file_wins_and_an_unreadable_one_turns_every_feature_off() {
        let looser = policy(&[(Feature::AiChat, FeatureState::View)], None);
        let stricter = policy(&[(Feature::AiChat, FeatureState::Off)], None);
        assert_eq!(
            compose(&[looser.clone(), stricter], None).state(Feature::AiChat),
            FeatureState::Off
        );
        let broken = compose(
            &[looser, policy(&[], Some("line 3: expected a comma"))],
            None,
        );
        for status in &broken.features {
            assert_eq!(status.state, FeatureState::Off, "{:?}", status.id);
        }
        assert!(broken.allows(Placement::Core, Access::Write).is_ok());
    }
}
