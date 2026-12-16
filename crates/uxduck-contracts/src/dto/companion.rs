//! A vehicle's companion computers on the wire (S296, ADR-0049 O7, O8).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What a computer runs once set up: `uxduck forward --onboard` on the one
/// wired to the flight controller, `uxduck companion` on one that only
/// reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CompanionRole {
    Forward,
    #[default]
    Report,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckState {
    Checking,
    Reached,
    Failed,
}

/// What a failed `computer/check` ran into, so a client offers what helps:
/// a check with the password only when signing in is what failed (FB-268).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CheckProblem {
    /// The computer refused every key offered. A check with its password
    /// adds UXDuck's own.
    SignIn,
    /// The computer refused the password: a wrong password, or no such user.
    Password,
    /// The computer takes no passwords over SSH.
    PasswordOff,
    /// UXDuck's own key cannot be used. A check with the password replaces it.
    Key,
    /// The private key the person gave for this computer cannot be used.
    GivenKey,
    /// Its host key is not the one pinned.
    HostKey,
    /// Not found, not answering, or not running SSH.
    Unreachable,
    /// Anything else, said in `problem`.
    Other,
}

/// What the last `computer/check` found, or why it could not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompanionCheck {
    pub state: CheckState,
    /// When it started or finished.
    #[schemars(schema_with = "crate::safe::integer")]
    pub at_us: u64,
    /// Its system, such as `Debian GNU/Linux 12 (bookworm)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    /// `uname -m`: `aarch64`, `armv7l`, `x86_64`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// `uxduck --version`; absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uxduck: Option<String>,
    /// Its host key's fingerprint, pinned on the first check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    /// Why it failed, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// What kind of problem it was, when it failed. Absent from a daemon
    /// before FB-268.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem_kind: Option<CheckProblem>,
    /// The first check of a computer UXDuck has never signed in to was
    /// refused, because none of the person's keys and none of UXDuck's is on
    /// it yet (UXD-400). A client asks for its password straight away rather
    /// than showing a failure. Later checks never set it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_sign_in: bool,
    /// More on why it failed, in UXDuck's own words and values it checked,
    /// such as the ways to sign in the computer offered. Never words a
    /// server sent, a key or a password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Its clock as the check read it (S356); absent when it could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock: Option<CompanionClock>,
    /// The onboard computer id its running `uxduck companion` or
    /// `uxduck forward --onboard` was given (S372). The computer takes it
    /// as its `componentId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reports_as: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<CompanionNetwork>,
    /// What its `MediaMTX` serves, as last read (ADR-0060).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cameras: Option<crate::dto::companion_cameras::CompanionCameras>,
    /// What its own setup says about UXDuck there (S297). `computer/software`
    /// compares it with this computer's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software: Option<crate::dto::companion_software::SoftwareFound>,
}

/// A computer's clock as `computer/check` read it (S356): its time against
/// this computer's, timed around the SSH command, and whether it keeps time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompanionClock {
    /// Its clock less this computer's, in milliseconds: positive when it
    /// is ahead.
    #[schemars(schema_with = "crate::safe::signed_integer")]
    pub offset_ms: i64,
    /// How far the true offset may be from `offsetMs`: half the time the
    /// SSH command took, signing in included.
    #[schemars(schema_with = "crate::safe::integer")]
    pub within_ms: u64,
    /// Whether its kernel says the clock is synchronised (`timedatectl`'s
    /// `NTPSynchronized`); absent where `timedatectl` is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synchronised: Option<bool>,
    /// Whether network time is turned on (`timedatectl`'s `NTP`); absent
    /// where `timedatectl` is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ntp: Option<bool>,
    /// The time service that runs, such as `systemd-timesyncd` or
    /// `chrony`; absent when none does or it cannot be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

/// A companion computer as the person added it. Its private key, if one
/// was given, stays in the daemon's credential store and is never sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompanionComputer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connectivity: Option<VehicleConnectivity>,
    pub id: String,
    pub name: String,
    /// A host name, an address, or a `Host` in the person's `~/.ssh/config`.
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Other addresses it answers at, tried in order when `host` cannot be
    /// reached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_hosts: Vec<String>,
    /// Another of its vehicle's computers, by id, that SSH goes through when
    /// none of its own addresses can be reached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
    pub role: CompanionRole,
    /// The onboard computer id it reports as, 191 to 194.
    pub component_id: u8,
    /// A private key is kept for it; absent, the person's SSH config and
    /// agent sign in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub key: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<CompanionCheck>,
    /// Its last Install, Update or Remove (S297).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install: Option<crate::dto::companion_software::InstallRecord>,
}

/// `computer/add`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerAddParams {
    /// The vehicle, by id or an earlier alias.
    pub vehicle_id: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    pub role: CompanionRole,
    /// Absent: its host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A private key in OpenSSH form, only when the person's SSH config and
    /// agent cannot sign in. Kept in the credential store, never returned.
    /// Only a person gives one, on this computer: an agent's is refused
    /// (FB-310).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key: Option<String>,
    /// Reuse the computer this vehicle already has at this host instead of
    /// refusing it (FB-310): it stays as it is saved, when its user and port
    /// are the ones given. Refused, saying what is saved, when they differ.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reuse: bool,
}

/// `computer/check`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerCheckParams {
    pub vehicle_id: String,
    pub computer_id: String,
    /// Its password, used for this check alone to sign in and add this
    /// computer's own UXDuck key to its `authorized_keys`, so later checks
    /// need none. Never kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// `computer/remove`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerParams {
    pub vehicle_id: String,
    pub computer_id: String,
}

/// `computer/rename`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerRenameParams {
    pub vehicle_id: String,
    pub computer_id: String,
    /// Its new name, trimmed. An empty one is refused.
    pub name: String,
}

/// `computer/route`: how SSH reaches a computer when its address does not
/// answer. Both replace what was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerRouteParams {
    pub vehicle_id: String,
    pub computer_id: String,
    /// Other addresses it answers at, tried in order after its address.
    #[serde(default)]
    pub other_hosts: Vec<String>,
    /// Another computer of the same vehicle, by id, to go through when none
    /// of its own addresses answers. That computer must not go through
    /// another itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub through: Option<String>,
}

/// A saved network, without its credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WifiNetwork {
    pub id: String,
    pub ssid: String,
    pub active: bool,
    /// Profiles created by UXDuck can be updated here.
    pub managed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct CompanionNetwork {
    pub wifi: Vec<WifiNetwork>,
    pub connectivity: String,
    pub checks_enabled: bool,
    #[serde(default)]
    pub checks_available: bool,
    pub check_uri: String,
    #[serde(default)]
    pub connections: Vec<NetworkConnection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preference: Option<NetworkPreference>,
    #[serde(default)]
    pub default_devices: Vec<String>,
    /// False for ambiguous, multipath or unsupported default routing.
    #[serde(default)]
    pub routes_known: bool,
    #[serde(default)]
    pub transport: InternetTransport,
    /// Daemon observation time, never refreshed by a failed check.
    #[serde(default)]
    #[schemars(schema_with = "crate::safe::integer")]
    pub sampled_at_us: u64,
}

/// Read networking, save Wi-Fi for automatic connection when available, or
/// configure internet health checks. At most one change per request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerNetworkParams {
    /// A periodic read leaves editable fields and the last good status alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    pub vehicle_id: String,
    pub computer_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi: Option<WifiProfileParams>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connectivity: Option<ConnectivityParams>,
    /// Apply Wi-Fi preference and cellular backup with automatic rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preference: Option<NetworkPreference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum WifiSecurity {
    Open,
    WpaPsk,
    Sae,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WifiProfileParams {
    pub ssid: String,
    pub security: WifiSecurity,
    /// Used once on the companion. Never stored in UXDuck or returned.
    pub password: String,
    pub priority: i32,
    pub hidden: bool,
    pub metered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectivityParams {
    /// An HTTP(S) endpoint returning 204 or an empty response.
    pub uri: String,
    /// Seconds between checks. Zero disables them, otherwise 30 to 3600.
    pub interval: u32,
}

impl std::fmt::Debug for WifiProfileParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WifiProfileParams")
            .field("ssid", &self.ssid)
            .field("security", &self.security)
            .field("password", &"[redacted]")
            .finish_non_exhaustive()
    }
}

/// Internet video policy for cameras assigned to this vehicle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum CellularVideoPolicy {
    #[default]
    Allow,
    LowData,
    TelemetryOnly,
}

/// Its presence selects this companion as the vehicle's internet gateway.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct VehicleConnectivity {
    pub video: CellularVideoPolicy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NetworkPreference {
    pub wifi_id: String,
    pub cellular_id: String,
}

/// A saved connection and its current device, without credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NetworkConnection {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub device: Option<String>,
    pub ipv4: String,
    pub ipv6: String,
}

/// Select a vehicle's internet gateway and save its video policy locally.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ComputerConnectivityParams {
    pub vehicle_id: String,
    pub computer_id: String,
    pub video: CellularVideoPolicy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum InternetTransport {
    Wifi,
    Cellular,
    #[default]
    Unknown,
}
