//! The features of UXDuck (ADR-0068 M1 to M3): every tab kind, palette
//! action, settings row, help entry, daemon method and API route belongs to
//! one of these, or to the core that no policy reaches. A feature's id is
//! stable, since a policy stores it.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::dto::settings::LockableSetting;

/// A named part of UXDuck that a policy can turn off (M2). `FeatureId` on
/// the wire, beside analytics' own `Feature`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
#[schemars(rename = "FeatureId")]
pub enum Feature {
    AiChat,
    AiHosted,
    AiOwnPlan,
    AiMcp,
    Voice,
    Sync,
    CloudLogbook,
    WatchLinks,
    Sharing,
    Feedback,
    OnlineSearch,
    Parameters,
    Tuning,
    VehicleSetup,
    VehicleFiles,
    Firmware,
    CompanionComputers,
    Inspector,
    Cockpit,
    Controllers,
    Missions,
    RealVehicles,
    Simulation,
    Plugins,
    Links,
    Operators,
    Logbook,
}

/// How people choose features: turning a group off turns off each of its
/// features, and a policy stores the features (M2).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureGroup {
    Ai,
    CloudAndSharing,
    VehicleConfiguration,
    Flight,
    ExtendingAndWiring,
    ThisComputer,
}

/// Where a part of UXDuck belongs: a feature, or the core that no policy
/// turns off (M1, M3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Placement {
    Core,
    Feature(Feature),
}

/// Whether a method only looks, and so stays offered while its feature is
/// View only, or changes something: the vehicle, what UXDuck keeps, the
/// account, or what is sent out (M3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    Read,
    Write,
}

/// One feature as `uxduck features --json` and the protocol list it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FeatureInfo {
    pub id: Feature,
    pub title: String,
    pub group: FeatureGroup,
    /// What it covers, in a line.
    pub covers: String,
    /// The features it needs: one that is off turns this one off too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Feature>,
    /// What View only offers. Absent where the feature is only On or Off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_only: Option<String>,
}

/// A group with its features, in the order people read them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FeatureGroupInfo {
    pub id: FeatureGroup,
    pub title: String,
    pub features: Vec<FeatureInfo>,
}

/// A feature's state (M3): On as today, View only with its reads and none
/// of its writes, or Off. Off is stricter than View only, and View only than
/// On, so the strictest of several layers is the greatest.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureState {
    #[default]
    On,
    View,
    Off,
}

/// A layer that holds features below On (M4), in the order they are told:
/// the home organisation's baseline, its profile for the person, this computer's
/// policy file, and Preview as in one window (M16).
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum FeatureLayer {
    /// The home organisation's baseline, the most any of its people get (M7).
    Baseline,
    /// The home organisation's profile for the person (M7).
    Profile,
    /// A policy file this computer's administrators placed (M9).
    Computer,
    /// Preview as, in the window that asked for it (M16).
    Preview,
}

/// One layer that holds a feature below On, and who to ask (M4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FeatureReason {
    pub layer: FeatureLayer,
    /// What that layer holds it at.
    pub state: FeatureState,
    /// Who holds it, as people see it, such as "Acme Aerial". Absent where
    /// the layer does not say, as in a policy file that could not be read
    /// or an organisation's copy that could not be checked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The profile's name, for a profile's layer, such as "Observer".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Who to ask, as the layer names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    /// The policy file, for the computer's layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Held because a feature it needs is held: that feature, whose layer
    /// this names (M1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub needs: Option<Feature>,
}

/// A feature's state on this computer, with every layer that holds it below
/// On.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FeatureStatus {
    pub id: Feature,
    pub state: FeatureState,
    /// Empty when it is On.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<FeatureReason>,
}

/// A policy file this computer reads (M9, M10).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyFile {
    pub path: String,
    /// The organisation it names, as people see it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// Who to ask, as it names them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    /// Why it could not be read or used. Until it can, every feature but
    /// the floor is Off (M10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The account's layers in force (M4, M11, M15): the home organisation's baseline
/// and the person's profile there, from the API's signed copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountFeatures {
    /// The home organisation, as people see it. Absent for an account in no organisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// The person's profile there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Who to ask: the organisation's Owners and Admins by username (P18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    /// The baseline's version in force (M17).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_version: Option<u32>,
    /// The profile's version in force (M17).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_version: Option<u32>,
    /// Who made the latest change that reached the person, by username (M15).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_by: Option<String>,
    /// When, as an RFC 3339 instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<String>,
    /// Why the API's copy could not be used. Until a copy that checks out
    /// comes, every feature but the floor is Off, as for a policy file that
    /// cannot be read (M10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One of an organisation's layers in the API's copy: its version, the states it
/// sets by feature id, the settings it locks (M8) and, for the baseline,
/// its defaults. An id this build does not know is not in it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationLayer {
    pub version: u32,
    #[serde(default)]
    pub states: std::collections::BTreeMap<String, FeatureState>,
    /// The settings it locks to their stricter side, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    /// What a new operator starts with (M8).
    #[serde(default, skip_serializing_if = "OrganizationDefaults::is_empty")]
    pub defaults: OrganizationDefaults,
}

/// An organisation's defaults for settings with no stricter side (M8), applied once
/// to a new operator, who changes them after that.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationDefaults {
    /// Metric or imperial, for every quantity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<crate::dto::operator::UnitSystem>,
}

impl OrganizationDefaults {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.units.is_none()
    }
}

/// The person's profile in the API's copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationProfileLayer {
    pub id: String,
    pub name: String,
    pub version: u32,
    #[serde(default)]
    pub states: std::collections::BTreeMap<String, FeatureState>,
    /// The settings it locks to their stricter side, by id (M8).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
}

/// The home organisation in the API's copy (M5, M7).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationPolicy {
    pub id: String,
    pub name: String,
    /// Who to ask: the organisation's Owners and Admins by username (P18).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<String>,
    /// Where the person's flights go in it until a computer of theirs says
    /// otherwise (S442); absent from an older API, which leaves them theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flights_to: Option<crate::dto::settings::FlightsTo>,
    pub baseline: OrganizationLayer,
    pub profile: OrganizationProfileLayer,
    /// Who made the latest change that reached the person, by username.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_by: Option<String>,
    /// When, as an RFC 3339 instant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_at: Option<String>,
}

/// What `/v1/me` signs (M11): the account's layers as the API resolved
/// them, kept with the account and used offline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountPolicy {
    /// `uxduck.features/1`.
    pub schema: String,
    /// The account it is for.
    pub account: String,
    /// When the API resolved it, as an RFC 3339 instant.
    pub issued_at: String,
    /// The home organisation, or none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<OrganizationPolicy>,
}

/// The schema an [`AccountPolicy`] this build reads names.
pub const ACCOUNT_POLICY_SCHEMA: &str = "uxduck.features/1";

/// The API's copy of the account's layers as it was signed: the payload's
/// exact text and its minisign signature (Ed25519), which the daemon and
/// UXDuck Web check with the key built into them before using it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SignedFeatures {
    /// An [`AccountPolicy`] as JSON.
    pub payload: String,
    pub signature: String,
}

/// Who a window previews (M16): an organisation's baseline, one of its profiles, one
/// of its members, a visitor to it, or anyone signed out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PreviewKind {
    Baseline,
    Profile,
    Member,
    Visitor,
    SignedOut,
}

/// The organisation a preview is of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOrganization {
    pub id: String,
    pub name: String,
}

/// Preview as (M16): UXDuck in one window as a profile, a member, a
/// visitor or a signed-out person would see it. It is applied on top of the
/// previewer's own set, so it only removes, it ends with Exit or the
/// window, and it is never stored. It uses nobody else's session, operators,
/// chats or data: UXDuck still acts as the previewer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FeaturePreview {
    pub kind: PreviewKind,
    /// Who, as people see them: "Trainee", "@bob", "Visitors" or "Signed
    /// out".
    pub name: String,
    /// The organisation, for all but Signed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<PreviewOrganization>,
    /// The profile it shows, a member's own for a member, for Edit this
    /// profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    /// What it holds below On, by feature id. A feature it does not name,
    /// or names On, keeps the previewer's own state. Signed out's are
    /// UXDuck's own, whatever is sent.
    #[serde(default)]
    pub states: std::collections::BTreeMap<String, FeatureState>,
}

/// What signing out turns off (M16): the cloud features that need an
/// account, which are UXDuck's models, sync, flights in the account, watch
/// links and sharing.
pub const SIGNED_OUT: [Feature; 5] = [
    Feature::AiHosted,
    Feature::Sync,
    Feature::CloudLogbook,
    Feature::WatchLinks,
    Feature::Sharing,
];

impl FeaturePreview {
    /// Who it shows, in a sentence: "Trainee in Acme Aerial", or "UXDuck
    /// signed out".
    #[must_use]
    pub fn label(&self) -> String {
        if self.kind == PreviewKind::SignedOut {
            return "UXDuck signed out".to_owned();
        }
        match &self.organization {
            Some(organization) => format!("{} in {}", self.name, organization.name),
            None => self.name.clone(),
        }
    }

    /// The states it holds below On: Signed out's own for Signed out.
    #[must_use]
    pub fn held(&self) -> std::collections::BTreeMap<String, FeatureState> {
        if self.kind == PreviewKind::SignedOut {
            return SIGNED_OUT
                .into_iter()
                .map(|feature| (feature.id().to_owned(), FeatureState::Off))
                .collect();
        }
        self.states
            .iter()
            .filter(|(_, state)| **state != FeatureState::On)
            .map(|(id, state)| (id.clone(), *state))
            .collect()
    }
}

/// `client/preview`: what this window previews from now on, or none to end
/// the preview (M16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClientPreviewParams {
    #[serde(default)]
    pub preview: Option<FeaturePreview>,
}

/// What `account/preview` asks the API to preview of an organisation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PreviewTarget {
    Baseline,
    Profile { id: String },
    Member { id: String },
    Visitor,
}

/// `account/preview`: who there is to preview in an organisation, and the states of
/// one of its profiles, members or a visitor, from the API (M16).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountPreviewParams {
    pub organization: String,
    /// What to preview. Without it, only who there is to preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PreviewTarget>,
}

/// One of an organisation's profiles or members to preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PreviewChoice {
    pub id: String,
    /// A profile's name, or a member's username as `@bob`.
    pub name: String,
    /// A member's profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// What `/v1/organizations/:organization/preview` answers (M16): who there is to preview,
/// and the preview asked for. Read only, for the organisation's Owners and Admins
/// and for staff.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OrganizationPreview {
    pub organization: PreviewOrganization,
    pub profiles: Vec<PreviewChoice>,
    pub members: Vec<PreviewChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<FeaturePreview>,
}

/// What this computer lets every client use (M4, M11): `features/get` and
/// `features/changed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Features {
    /// Every feature, in the order `uxduck features` lists them.
    pub features: Vec<FeatureStatus>,
    /// The policy files in force, the system's first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PolicyFile>,
    /// The account's layers in force, while signed in with a copy from the
    /// API (M11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountFeatures>,
    /// Features a change removes, held while a real vehicle is armed and
    /// applied when the last one disarms (M12), each as it will be.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<FeatureStatus>,
    /// What this connection previews (M16). What it holds is in `features`,
    /// as reasons of the `preview` layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<FeaturePreview>,
    /// The settings locked to their stricter side (M8), each with every
    /// layer that locks it. A new lock waits while a real vehicle is armed,
    /// as a removal does (M12), and a lifted one applies at once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<SettingLock>,
}

/// A setting locked to its stricter side (M8), and every layer that locks
/// it, each reason's state Off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SettingLock {
    pub id: LockableSetting,
    /// The value it is held at.
    pub value: bool,
    pub reasons: Vec<FeatureReason>,
}

impl SettingLock {
    /// Why it cannot change, in one line, as the daemon refuses it: "Acme
    /// Aerial keeps Sharing chats with UXDuck off in your organisation. Ask @ana." A
    /// policy file's says "on this computer".
    #[must_use]
    pub fn refusal(&self) -> String {
        use std::fmt::Write as _;
        let title = self.id.title();
        let reason = self.reasons.first();
        let organization = matches!(
            reason.map(|r| r.layer),
            Some(FeatureLayer::Baseline | FeatureLayer::Profile)
        );
        if organization && reason.is_some_and(|r| r.by.is_none()) {
            return format!(
                "UXDuck can't check your organisation's features, so {title} stays off until it can. Sign in again, or ask your organisation."
            );
        }
        let who = match reason {
            Some(FeatureReason { by: Some(by), .. }) => by.clone(),
            Some(FeatureReason { file: Some(_), .. }) => "This computer's policy file".to_owned(),
            _ => "This computer".to_owned(),
        };
        let place = if organization {
            "in your organisation"
        } else {
            "on this computer"
        };
        let mut line = format!("{who} keeps {title} off {place}.");
        if let Some(contact) = reason.and_then(|r| r.contact.as_deref()) {
            let _ = write!(line, " Ask {contact}.");
        }
        line
    }
}

impl Default for Features {
    /// Every feature On, as on a computer without a policy file.
    fn default() -> Self {
        Self {
            features: Feature::ALL
                .into_iter()
                .map(|id| FeatureStatus {
                    id,
                    state: FeatureState::On,
                    reasons: Vec::new(),
                })
                .collect(),
            files: Vec::new(),
            account: None,
            waiting: Vec::new(),
            preview: None,
            locks: Vec::new(),
        }
    }
}

impl Features {
    /// The lock on a setting, if one holds it.
    #[must_use]
    pub fn lock(&self, setting: LockableSetting) -> Option<&SettingLock> {
        self.locks.iter().find(|lock| lock.id == setting)
    }

    /// A feature's status. One missing from the list, as from a newer
    /// policy than this build knows, reads as Off.
    #[must_use]
    pub fn status(&self, feature: Feature) -> FeatureStatus {
        self.features
            .iter()
            .find(|status| status.id == feature)
            .cloned()
            .unwrap_or(FeatureStatus {
                id: feature,
                state: FeatureState::Off,
                reasons: Vec::new(),
            })
    }

    #[must_use]
    pub fn state(&self, feature: Feature) -> FeatureState {
        self.features
            .iter()
            .find(|status| status.id == feature)
            .map_or(FeatureState::Off, |status| status.state)
    }

    /// Whether a request of this placement and access may run (M3): the
    /// core always, a feature On, and a View only feature's reads. Else the
    /// feature that refuses it.
    ///
    /// # Errors
    /// The feature's status when it is Off, or View only and this writes.
    pub fn allows(&self, placement: Placement, access: Access) -> Result<(), FeatureStatus> {
        let Placement::Feature(feature) = placement else {
            return Ok(());
        };
        match (self.state(feature), access) {
            (FeatureState::On, _) | (FeatureState::View, Access::Read) => Ok(()),
            _ => Err(self.status(feature)),
        }
    }
}

impl FeatureStatus {
    /// The reason that decides it: the first layer that holds it as far as
    /// it is held.
    #[must_use]
    pub fn deciding(&self) -> Option<&FeatureReason> {
        self.reasons
            .iter()
            .find(|r| r.state == self.state)
            .or_else(|| self.reasons.first())
    }

    /// Where it is held, as a refusal says it: "in your organisation" for an organisation's
    /// layer, "in this preview" for Preview as, else "on this computer".
    #[must_use]
    pub fn place(&self) -> &'static str {
        match self.deciding().map(|r| r.layer) {
            Some(FeatureLayer::Baseline | FeatureLayer::Profile) => "in your organisation",
            Some(FeatureLayer::Preview) => "in this preview",
            _ => "on this computer",
        }
    }

    /// Why it is held, in one line, as the daemon refuses and the app
    /// shows it (M11, M13): "Acme Aerial turned off Parameters on this
    /// computer. Ask ops@acme.example." With `Access::Write` on a View only
    /// feature, what View only withholds: "Acme Aerial turned off changing
    /// parameters on this computer." An organisation's layer says "in your organisation".
    /// Held by Preview as alone, it says so (M16): "This window previews
    /// Trainee in Acme Aerial, where Parameters is off. Exit the preview to
    /// use it."
    #[must_use]
    pub fn refusal(&self, access: Access) -> String {
        use std::fmt::Write as _;
        let reason = self.deciding();
        if let Some(preview) = reason.filter(|r| r.layer == FeatureLayer::Preview) {
            let who = match (&preview.profile, &preview.by) {
                (Some(name), Some(organization)) => format!("{name} in {organization}"),
                (Some(name), None) => name.clone(),
                (None, Some(organization)) => organization.clone(),
                (None, None) => "someone else".to_owned(),
            };
            let withheld = (self.state == FeatureState::View && access == Access::Write)
                .then(|| self.id.writes())
                .flatten();
            let what = match (withheld, preview.needs) {
                (Some(writes), _) => format!("{writes} is off"),
                (None, Some(needed)) => {
                    format!(
                        "{} is off, and {} needs it",
                        needed.title(),
                        self.id.title()
                    )
                }
                (None, None) => format!("{} is off", self.id.title()),
            };
            return format!(
                "This window previews {who}, where {what}. Exit the preview to use it."
            );
        }
        let organization = matches!(
            reason.map(|r| r.layer),
            Some(FeatureLayer::Baseline | FeatureLayer::Profile)
        );
        if organization && reason.is_some_and(|r| r.by.is_none()) {
            return format!(
                "UXDuck can't check your organisation's features, so {} is off until it can. Sign in again, or ask your organisation.",
                self.id.title()
            );
        }
        let who = match reason {
            Some(FeatureReason { by: Some(by), .. }) => by.clone(),
            Some(FeatureReason { file: Some(_), .. }) => "This computer's policy file".to_owned(),
            _ => "This computer".to_owned(),
        };
        let place = self.place();
        let withheld = (self.state == FeatureState::View && access == Access::Write)
            .then(|| self.id.writes())
            .flatten();
        let mut line = match (withheld, reason.and_then(|r| r.needs)) {
            (Some(writes), _) => format!("{who} turned off {writes} {place}."),
            (None, Some(needed)) => format!(
                "{who} turned off {} {place}, and {} needs it.",
                needed.title(),
                self.id.title()
            ),
            (None, None) => format!("{who} turned off {} {place}.", self.id.title()),
        };
        if let Some(contact) = reason.and_then(|r| r.contact.as_deref()) {
            let _ = write!(line, " Ask {contact}.");
        }
        line
    }
}

impl Feature {
    /// Every feature, group by group, as the ADR's table lists them.
    pub const ALL: [Self; 27] = [
        Self::AiChat,
        Self::AiHosted,
        Self::AiOwnPlan,
        Self::AiMcp,
        Self::Voice,
        Self::Sync,
        Self::CloudLogbook,
        Self::WatchLinks,
        Self::Sharing,
        Self::Feedback,
        Self::OnlineSearch,
        Self::Parameters,
        Self::Tuning,
        Self::VehicleSetup,
        Self::VehicleFiles,
        Self::Firmware,
        Self::CompanionComputers,
        Self::Inspector,
        Self::Cockpit,
        Self::Controllers,
        Self::Missions,
        Self::RealVehicles,
        Self::Simulation,
        Self::Plugins,
        Self::Links,
        Self::Operators,
        Self::Logbook,
    ];

    /// The stable id, as on the wire and in a policy.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::AiChat => "ai-chat",
            Self::AiHosted => "ai-hosted",
            Self::AiOwnPlan => "ai-own-plan",
            Self::AiMcp => "ai-mcp",
            Self::Voice => "voice",
            Self::Sync => "sync",
            Self::CloudLogbook => "cloud-logbook",
            Self::WatchLinks => "watch-links",
            Self::Sharing => "sharing",
            Self::Feedback => "feedback",
            Self::OnlineSearch => "online-search",
            Self::Parameters => "parameters",
            Self::Tuning => "tuning",
            Self::VehicleSetup => "vehicle-setup",
            Self::VehicleFiles => "vehicle-files",
            Self::Firmware => "firmware",
            Self::CompanionComputers => "companion-computers",
            Self::Inspector => "inspector",
            Self::Cockpit => "cockpit",
            Self::Controllers => "controllers",
            Self::Missions => "missions",
            Self::RealVehicles => "real-vehicles",
            Self::Simulation => "simulation",
            Self::Plugins => "plugins",
            Self::Links => "links",
            Self::Operators => "operators",
            Self::Logbook => "logbook",
        }
    }

    /// Its name in a sentence, such as "Acme Aerial turned off Parameters."
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::AiChat => "AI chat",
            Self::AiHosted => "UXDuck's models",
            Self::AiOwnPlan => "Your own AI plan",
            Self::AiMcp => "Outside agents",
            Self::Voice => "Voice",
            Self::Sync => "Sync",
            Self::CloudLogbook => "Flights in the account",
            Self::WatchLinks => "Watch links",
            Self::Sharing => "Sharing",
            Self::Feedback => "Feedback",
            Self::OnlineSearch => "Online search",
            Self::Parameters => "Parameters",
            Self::Tuning => "Tuning",
            Self::VehicleSetup => "Vehicle setup",
            Self::VehicleFiles => "Vehicle files",
            Self::Firmware => "Firmware",
            Self::CompanionComputers => "Companion computers",
            Self::Inspector => "MAVLink inspector",
            Self::Cockpit => "Cockpit",
            Self::Controllers => "Controllers",
            Self::Missions => "Missions",
            Self::RealVehicles => "Real vehicles",
            Self::Simulation => "Simulation",
            Self::Plugins => "Plugins",
            Self::Links => "Links",
            Self::Operators => "Operators",
            Self::Logbook => "Logbook",
        }
    }

    #[must_use]
    pub const fn group(self) -> FeatureGroup {
        match self {
            Self::AiChat | Self::AiHosted | Self::AiOwnPlan | Self::AiMcp | Self::Voice => {
                FeatureGroup::Ai
            }
            Self::Sync
            | Self::CloudLogbook
            | Self::WatchLinks
            | Self::Sharing
            | Self::Feedback
            | Self::OnlineSearch => FeatureGroup::CloudAndSharing,
            Self::Parameters
            | Self::Tuning
            | Self::VehicleSetup
            | Self::VehicleFiles
            | Self::Firmware
            | Self::CompanionComputers
            | Self::Inspector => FeatureGroup::VehicleConfiguration,
            Self::Cockpit
            | Self::Controllers
            | Self::Missions
            | Self::RealVehicles
            | Self::Simulation => FeatureGroup::Flight,
            Self::Plugins | Self::Links => FeatureGroup::ExtendingAndWiring,
            Self::Operators | Self::Logbook => FeatureGroup::ThisComputer,
        }
    }

    /// The features this one cannot work without (M1). UXDuck's models and
    /// a person's own plan only ever answer the agent in the app.
    #[must_use]
    pub const fn needs(self) -> &'static [Self] {
        match self {
            Self::AiHosted | Self::AiOwnPlan => &[Self::AiChat],
            Self::Tuning => &[Self::Parameters],
            Self::Controllers => &[Self::Cockpit],
            Self::AiChat
            | Self::AiMcp
            | Self::Voice
            | Self::Sync
            | Self::CloudLogbook
            | Self::WatchLinks
            | Self::Sharing
            | Self::Feedback
            | Self::OnlineSearch
            | Self::Parameters
            | Self::VehicleSetup
            | Self::VehicleFiles
            | Self::Firmware
            | Self::CompanionComputers
            | Self::Inspector
            | Self::Cockpit
            | Self::Missions
            | Self::RealVehicles
            | Self::Simulation
            | Self::Plugins
            | Self::Links
            | Self::Operators
            | Self::Logbook => &[],
        }
    }

    /// What it covers, in a line (the ADR's table).
    #[must_use]
    pub const fn covers(self) -> &'static str {
        match self {
            Self::AiChat => {
                "The agent in the app: the AI tab and its chats, Ask the AI in the palette, on vehicles and on places, and its suggestions."
            }
            Self::AiHosted => "UXDuck's own models, on the account's credits.",
            Self::AiOwnPlan => "A person's own Claude or Codex sign-in, run on this computer.",
            Self::AiMcp => "Outside agents through `uxduck mcp` and the socket.",
            Self::Voice => {
                "Dictation and Talk, which send audio to a provider. Spoken alarms are core."
            }
            Self::Sync => "Operators, settings, chats and the logbook synced to the account.",
            Self::CloudLogbook => "Flights and recordings kept in the account.",
            Self::WatchLinks => {
                "Watch links, which show this computer's vehicles live in a browser."
            }
            Self::Sharing => "Sharing flights and operations with other people.",
            Self::Feedback => "Feedback reports and the diagnostics sent with them.",
            Self::OnlineSearch => "Place and Google search, sent to a provider.",
            Self::Parameters => "Parameters and saved parameter sets.",
            Self::Tuning => "The Tuning tab.",
            Self::VehicleSetup => "Setup's rows and calibrations.",
            Self::VehicleFiles => "Files on the vehicle over MAVLink FTP, and its scripts.",
            Self::Firmware => "Installing firmware.",
            Self::CompanionComputers => {
                "Companion computers, set up over SSH, and a terminal on them."
            }
            Self::Inspector => "The MAVLink inspector.",
            Self::Cockpit => {
                "Commanding vehicles: arming, modes, take-off, Go to and the Cockpit's other actions."
            }
            Self::Controllers => "Flying with a controller or the keyboard.",
            Self::Missions => "Plans and missions: editing, uploading and going to a step.",
            Self::RealVehicles => {
                "Real vehicles. Off adds simulator links only and sends no command to a vehicle that is not simulated."
            }
            Self::Simulation => "Simulations and Practice.",
            Self::Plugins => "Installing, changing and running plugins.",
            Self::Links => "Adding and changing links, and forwarding to another ground station.",
            Self::Operators => "Adding, renaming, removing and switching operators.",
            Self::Logbook => "The Logbook.",
        }
    }

    /// What View only offers, where it means something (M3); elsewhere
    /// the feature is On or Off.
    #[must_use]
    pub const fn view_only(self) -> Option<&'static str> {
        match self {
            Self::AiChat => Some("Past chats can be read, and nothing new is sent."),
            Self::AiMcp => Some("Read tools only."),
            Self::CloudLogbook => Some("Kept ones open, and nothing new is uploaded."),
            Self::Sharing => Some("What others share opens, and nothing is shared."),
            Self::Parameters => Some("Values, and no writes."),
            Self::Tuning => Some("Values and graphs, and no writes."),
            Self::VehicleSetup => Some("Each row's state, and no changes."),
            Self::VehicleFiles => Some("Listing and downloading."),
            Self::CompanionComputers => Some("Their health."),
            Self::Cockpit => Some("The Cockpit's state, and no commands."),
            Self::Missions => Some("Plans and the vehicle's mission, and no changes."),
            Self::Plugins => Some("Installed ones run, and none is added or changed."),
            Self::Links => Some("Seeing them."),
            Self::Operators => Some("Switching between the operators already there."),
            Self::Logbook => Some("Entries open, and none is deleted or renamed."),
            Self::AiHosted
            | Self::AiOwnPlan
            | Self::Voice
            | Self::Sync
            | Self::WatchLinks
            | Self::Feedback
            | Self::OnlineSearch
            | Self::Firmware
            | Self::Inspector
            | Self::Controllers
            | Self::RealVehicles
            | Self::Simulation => None,
        }
    }

    /// What View only withholds, in a sentence's words, where View only
    /// means something: "Acme Aerial turned off changing parameters."
    #[must_use]
    pub const fn writes(self) -> Option<&'static str> {
        match self {
            Self::AiChat => Some("sending messages to the AI"),
            Self::AiMcp => Some("changes by outside agents"),
            Self::CloudLogbook => Some("uploading flights to the account"),
            Self::Sharing => Some("sharing flights and operations"),
            Self::Parameters => Some("changing parameters"),
            Self::Tuning => Some("changing tuning"),
            Self::VehicleSetup => Some("changing vehicle setup"),
            Self::VehicleFiles => Some("changing the vehicle's files"),
            Self::CompanionComputers => Some("changing companion computers"),
            Self::Cockpit => Some("commanding vehicles"),
            Self::Missions => Some("changing plans and missions"),
            Self::Plugins => Some("adding or changing plugins"),
            Self::Links => Some("adding or changing links"),
            Self::Operators => Some("adding or removing operators"),
            Self::Logbook => Some("deleting or renaming Logbook entries"),
            Self::AiHosted
            | Self::AiOwnPlan
            | Self::Voice
            | Self::Sync
            | Self::WatchLinks
            | Self::Feedback
            | Self::OnlineSearch
            | Self::Firmware
            | Self::Inspector
            | Self::Controllers
            | Self::RealVehicles
            | Self::Simulation => None,
        }
    }

    /// The feature as listed.
    #[must_use]
    pub fn info(self) -> FeatureInfo {
        FeatureInfo {
            id: self,
            title: self.title().to_owned(),
            group: self.group(),
            covers: self.covers().to_owned(),
            needs: self.needs().to_vec(),
            view_only: self.view_only().map(str::to_owned),
        }
    }
}

impl FeatureGroup {
    /// Every group, in the order people read them.
    pub const ALL: [Self; 6] = [
        Self::Ai,
        Self::CloudAndSharing,
        Self::VehicleConfiguration,
        Self::Flight,
        Self::ExtendingAndWiring,
        Self::ThisComputer,
    ];

    /// The stable id, as on the wire.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ai => "ai",
            Self::CloudAndSharing => "cloud-and-sharing",
            Self::VehicleConfiguration => "vehicle-configuration",
            Self::Flight => "flight",
            Self::ExtendingAndWiring => "extending-and-wiring",
            Self::ThisComputer => "this-computer",
        }
    }

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Ai => "AI",
            Self::CloudAndSharing => "Cloud and sharing",
            Self::VehicleConfiguration => "Vehicle configuration",
            Self::Flight => "Flight",
            Self::ExtendingAndWiring => "Extending and wiring",
            Self::ThisComputer => "This computer",
        }
    }

    /// Its features, in order.
    pub fn features(self) -> impl Iterator<Item = Feature> {
        Feature::ALL
            .into_iter()
            .filter(move |feature| feature.group() == self)
    }
}

/// Every group with its features: what `uxduck features`, its reference
/// page and the protocol's `FEATURE_GROUPS` list.
#[must_use]
pub fn feature_groups() -> Vec<FeatureGroupInfo> {
    FeatureGroup::ALL
        .into_iter()
        .map(|group| FeatureGroupInfo {
            id: group,
            title: group.title().to_owned(),
            features: group.features().map(Feature::info).collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test")]

    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn lists_six_groups_and_27_features_each_once_in_its_group() {
        let groups = feature_groups();
        assert_eq!(groups.len(), 6);
        let listed: Vec<_> = groups
            .iter()
            .flat_map(|group| group.features.iter().map(|f| f.id))
            .collect();
        assert_eq!(listed, Feature::ALL);
        assert_eq!(Feature::ALL.into_iter().collect::<BTreeSet<_>>().len(), 27);
        for group in &groups {
            assert!(!group.features.is_empty(), "{:?}", group.id);
            assert!(group.features.iter().all(|f| f.group == group.id));
        }
        assert_eq!(
            FeatureGroup::Ai.features().count(),
            5,
            "turning off AI turns off all five"
        );
    }

    #[test]
    fn ids_are_the_wire_names() {
        for feature in Feature::ALL {
            assert_eq!(
                serde_json::to_value(feature).unwrap(),
                serde_json::Value::from(feature.id())
            );
            assert_eq!(
                serde_json::from_value::<Feature>(feature.id().into()).unwrap(),
                feature
            );
        }
        for group in FeatureGroup::ALL {
            assert_eq!(
                serde_json::to_value(group).unwrap(),
                serde_json::Value::from(group.id())
            );
        }
    }

    #[test]
    fn tuning_needs_parameters_and_controllers_need_the_cockpit() {
        assert_eq!(Feature::Tuning.needs(), [Feature::Parameters]);
        assert_eq!(Feature::Controllers.needs(), [Feature::Cockpit]);
        assert_eq!(Feature::AiHosted.needs(), [Feature::AiChat]);
        assert_eq!(Feature::AiOwnPlan.needs(), [Feature::AiChat]);
    }

    /// A dependency never needs its dependent, at any depth, so turning one
    /// off always settles.
    #[test]
    fn no_feature_needs_itself() {
        fn reaches(from: Feature, to: Feature, depth: usize) -> bool {
            depth < Feature::ALL.len()
                && from
                    .needs()
                    .iter()
                    .any(|&next| next == to || reaches(next, to, depth + 1))
        }
        for feature in Feature::ALL {
            assert!(!reaches(feature, feature, 0), "{feature:?}");
        }
    }

    /// User-facing copy: sentences, without semicolons (AGENTS.md).
    #[test]
    fn every_line_is_a_sentence() {
        for feature in Feature::ALL {
            for line in [Some(feature.covers()), feature.view_only()]
                .into_iter()
                .flatten()
            {
                assert!(line.ends_with('.'), "{feature:?}: {line}");
                assert!(!line.contains(';'), "{feature:?}: {line}");
            }
            assert!(!feature.title().contains(';'), "{feature:?}");
        }
    }

    #[test]
    fn view_only_withholds_writes_exactly_where_it_means_something() {
        for feature in Feature::ALL {
            assert_eq!(
                feature.view_only().is_some(),
                feature.writes().is_some(),
                "{feature:?}"
            );
            if let Some(writes) = feature.writes() {
                assert!(
                    !writes.contains(';') && !writes.ends_with('.'),
                    "{feature:?}"
                );
            }
        }
    }

    fn held(
        id: Feature,
        state: FeatureState,
        by: Option<&str>,
        needs: Option<Feature>,
    ) -> FeatureStatus {
        FeatureStatus {
            id,
            state,
            reasons: vec![FeatureReason {
                layer: FeatureLayer::Computer,
                state,
                by: by.map(str::to_owned),
                profile: None,
                contact: by.map(|_| "ops@acme.example".to_owned()),
                file: Some("/etc/uxduck/policy.json".into()),
                needs,
            }],
        }
    }

    #[test]
    fn a_refusal_names_who_turned_it_off_and_who_to_ask() {
        let acme = Some("Acme Aerial");
        assert_eq!(
            held(Feature::Parameters, FeatureState::View, acme, None).refusal(Access::Write),
            "Acme Aerial turned off changing parameters on this computer. Ask ops@acme.example."
        );
        assert_eq!(
            held(Feature::Parameters, FeatureState::Off, acme, None).refusal(Access::Read),
            "Acme Aerial turned off Parameters on this computer. Ask ops@acme.example."
        );
        assert_eq!(
            held(
                Feature::Tuning,
                FeatureState::Off,
                acme,
                Some(Feature::Parameters)
            )
            .refusal(Access::Read),
            "Acme Aerial turned off Parameters on this computer, and Tuning needs it. Ask ops@acme.example."
        );
        assert_eq!(
            held(Feature::AiChat, FeatureState::Off, None, None).refusal(Access::Write),
            "This computer's policy file turned off AI chat on this computer."
        );
    }

    #[test]
    fn the_floor_is_always_allowed_and_view_only_keeps_reads() {
        let mut features = Features::default();
        for status in &mut features.features {
            status.state = FeatureState::Off;
        }
        assert!(features.allows(Placement::Core, Access::Write).is_ok());
        assert!(
            features
                .allows(Placement::Feature(Feature::Cockpit), Access::Read)
                .is_err()
        );
        features.features[Feature::ALL
            .iter()
            .position(|f| *f == Feature::Parameters)
            .unwrap()]
        .state = FeatureState::View;
        assert!(
            features
                .allows(Placement::Feature(Feature::Parameters), Access::Read)
                .is_ok()
        );
        assert_eq!(
            features
                .allows(Placement::Feature(Feature::Parameters), Access::Write)
                .unwrap_err()
                .id,
            Feature::Parameters
        );
        assert!(
            Features::default()
                .allows(Placement::Feature(Feature::Cockpit), Access::Write)
                .is_ok()
        );
    }
}
