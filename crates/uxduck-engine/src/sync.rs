//! Cloud sync (S16, ADR-0001 D9, ADR-0002). The composition root's sync
//! task reads the journal after [`SyncState::exported_through`], keeps what
//! [`exportable`] picks, sends it to the account and reports back through
//! [`Engine::sync_exported`]. It fetches other computers' changes and hands
//! them to [`Engine::sync_pulled`].
//!
//! The account keeps the latest copy of each entity, and every computer
//! takes a copy by the same rule, [`wins`], so they end up alike whatever
//! order changes arrive in. Changes taken from the account are journaled as
//! `sync:<computer>` and never sent back. Vehicles go to the library; a
//! computer uses one once it is activated there, or all of them with
//! `mirror-all`.
//!
//! The account takes one change up to a size its server chooses and says in
//! its answers, and holds as much as its allowance has room for, which its
//! answers say too. A change it refuses for either stays on this computer,
//! and [`Engine::sync_sizes`] says so to the person until it fits.
//! [`Engine::sync_again`] sends it again once the account can take it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uxduck_contracts::dto::operator::DEFAULT_OPERATOR_NAME;
use uxduck_contracts::dto::sync::{
    LibraryCamera as LibraryCameraDto, LibraryLink as LibraryLinkDto,
    LibraryVehicle as LibraryVehicleDto, SyncActivation, SyncEntity, SyncKeptHere, SyncNoRoom,
    SyncStatus, SyncTooLarge,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::Capability;
use uxduck_core::domain::flight::FlightOwner;
use uxduck_core::domain::link::{Link, LinkKind, LinkStatus};
use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};
use uxduck_core::domain::operator::Operator;
use uxduck_core::domain::plan::{Plan, PlanRevision};
use uxduck_core::domain::sync::{
    Activation, LibraryCamera, LibraryLink, LibraryVehicle, NoRoom, RefusedCopy, SharedCamera,
    SyncState, TooLarge,
};
use uxduck_core::domain::vehicle::{Presence, Vehicle};
use uxduck_core::domain::video::{VideoSource, udp_name, unclear_at_is_in_its_path, without_login};
use uxduck_core::events::{Actor, Change, Event};

use crate::commands::Raise;
use crate::rpc::handlers::to_value;
use crate::{ConnectionId, Engine};

/// The actor prefix of changes taken from the account.
pub const FROM_ACCOUNT: &str = "sync:";

/// Kinds of entity the account sends only to a UXDuck that says it takes
/// them, because one released before them stops reading a page that holds
/// one (FB-229).
pub const TAKES: &[&str] = &["camera"];

/// The version of a removal: it outranks every edit. The largest integer
/// JavaScript and Postgres both hold exactly.
pub const REMOVED: u64 = 9_007_199_254_740_991;

/// Where the engine tells the root there is something to send.
pub trait SyncPort: Send {
    fn wake(&mut self);
    /// What this computer is called in the account. None in a browser,
    /// which is not a computer of its own.
    fn computer(&self) -> Option<String> {
        None
    }
}

/// One change for the account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncChange {
    /// `thread`, `item`, `folder`, `place`, `snapshot`, `operator`,
    /// `vehicle`, `history` or `plugin`.
    pub entity: String,
    pub id: String,
    /// Its version: [`REMOVED`] for a removal, the time of the change for a
    /// vehicle (its local version counts heartbeats, not edits).
    pub version: u64,
    /// SHA-256 of `change`, which settles two changes at one version.
    pub digest: String,
    pub ts_us: u64,
    pub change: Change,
    /// Whose a flight was to be when it armed (S442). The account decides by
    /// it once, when the flight is new to it, and never hands it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<FlightOwner>,
}

/// A change another computer sent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pulled {
    /// That computer's name.
    pub device: String,
    #[serde(flatten)]
    pub change: SyncChange,
}

/// The account server's answer to a push, as much as UXDuck reads of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushAnswer {
    /// How many changes it would not keep for their size.
    #[serde(default)]
    pub refused: u64,
    /// Which ones were larger than it takes at once, each with its size as
    /// the server measured it. None from a server that only counts them
    /// (before 2026-11-14).
    #[serde(default)]
    pub too_large: Option<Vec<RefusedChange>>,
    /// The largest change the server takes at once.
    #[serde(default)]
    pub max_change_bytes: Option<u64>,
    /// Which ones the account had no room for (from 2026-11-15).
    #[serde(default)]
    pub no_room: Vec<NoRoomChange>,
    /// Which ones it would not take for what they hold: a camera's copy
    /// that may carry a login (FB-229). The rest of the push is taken.
    #[serde(default)]
    pub invalid: Vec<InvalidChange>,
    /// What the account holds after this push, and what its plan allows
    /// (from 2026-11-15).
    #[serde(default)]
    pub account_bytes: Option<u64>,
    #[serde(default)]
    pub allowance_bytes: Option<u64>,
}

/// One change the account server would not take for its size.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefusedChange {
    pub entity: String,
    pub id: String,
    pub bytes: u64,
}

/// One change the account would not take for what it holds.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvalidChange {
    pub entity: String,
    pub id: String,
    pub bytes: u64,
    /// The account server's reason, for the log. Never shown as it is.
    pub why: String,
}

/// One change the account had no room for.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoRoomChange {
    pub entity: String,
    pub id: String,
    /// Its size as the account's database measures it.
    pub bytes: u64,
    /// What keeping it would add to the account.
    pub adds_bytes: u64,
}

impl PushAnswer {
    /// Reads the body of a push's answer. One that does not read refused
    /// nothing this UXDuck can name.
    #[must_use]
    pub fn read(body: &str) -> Self {
        serde_json::from_str(body).unwrap_or_default()
    }

    /// Which of the changes `sent` in the push the account would not keep:
    /// those larger than it takes at once, and those it had no room for. A
    /// server that only counts them refuses by size alone, so they are the
    /// largest that many, measured here.
    #[must_use]
    pub fn refused_of(&self, sent: &[SyncChange]) -> Vec<TooLarge> {
        let Some(listed) = &self.too_large else {
            let mut largest: Vec<&SyncChange> = sent.iter().collect();
            largest.sort_by_key(|change| std::cmp::Reverse(size(change)));
            return largest
                .into_iter()
                .take(usize::try_from(self.refused).unwrap_or(usize::MAX))
                .map(|change| refused_here(change, self.max_change_bytes))
                .collect();
        };
        let copy = |entity: &str, id: &str| {
            sent.iter()
                .find(|change| change.entity == entity && change.id == id)
                .map(copy_of)
        };
        let room = self.account_bytes.zip(self.allowance_bytes);
        let too_large = listed.iter().filter_map(|refused| {
            Some(TooLarge {
                entity: refused.entity.clone(),
                id: refused.id.clone(),
                bytes: refused.bytes,
                max_bytes: self.max_change_bytes,
                no_room: None,
                not_taken: None,
                copy: Some(copy(&refused.entity, &refused.id)?),
            })
        });
        let no_room = self.no_room.iter().filter_map(|refused| {
            Some(TooLarge {
                entity: refused.entity.clone(),
                id: refused.id.clone(),
                bytes: refused.bytes,
                max_bytes: None,
                no_room: room.map(|(account_bytes, allowance_bytes)| NoRoom {
                    adds_bytes: refused.adds_bytes,
                    account_bytes,
                    allowance_bytes,
                }),
                not_taken: None,
                copy: Some(copy(&refused.entity, &refused.id)?),
            })
        });
        let invalid = self.invalid.iter().filter_map(|refused| {
            Some(TooLarge {
                entity: refused.entity.clone(),
                id: refused.id.clone(),
                bytes: refused.bytes,
                max_bytes: None,
                no_room: None,
                not_taken: Some(refused.why.clone()),
                copy: Some(copy(&refused.entity, &refused.id)?),
            })
        });
        too_large.chain(no_room).chain(invalid).collect()
    }
}

/// A push of this one change was turned away whole for its size (HTTP
/// 413), so the change is larger than the account takes at once. `body`
/// is the answer, which names the largest change taken when the server is
/// new enough to.
#[must_use]
pub fn refused_alone(change: &SyncChange, body: &str) -> TooLarge {
    refused_here(change, PushAnswer::read(body).max_change_bytes)
}

fn refused_here(change: &SyncChange, max_bytes: Option<u64>) -> TooLarge {
    TooLarge {
        entity: change.entity.clone(),
        id: change.id.clone(),
        bytes: size(change),
        max_bytes,
        no_room: None,
        not_taken: None,
        copy: Some(copy_of(change)),
    }
}

fn copy_of(change: &SyncChange) -> RefusedCopy {
    RefusedCopy {
        version: change.version,
        digest: change.digest.clone(),
        ts_us: change.ts_us,
    }
}

/// The size of a change as this computer measures it: its JSON's bytes.
fn size(change: &SyncChange) -> u64 {
    serde_json::to_vec(&change.change).map_or(0, |json| json.len() as u64)
}

/// The condition of the notification that says an entity is too large for
/// the account, cleared when it fits again.
fn too_large_condition(entity: &str, id: &str) -> String {
    format!("sync-too-large:{entity}:{id}")
}

/// "640 KB", "1.3 MB", "50 GB". What a change takes is rounded up, so one
/// just over what the account takes never reads as equal to it, and what
/// the account takes, holds and allows is rounded down.
pub(crate) fn size_words(bytes: u64, round_up: bool) -> String {
    const MB: u64 = 1024 * 1024;
    let over = |unit: u64, of: u64| {
        if round_up {
            of.div_ceil(unit)
        } else {
            of / unit
        }
    };
    let kb = over(1024, bytes);
    if kb < 1024 {
        return format!("{kb} KB");
    }
    let (unit, name) = if over(MB, bytes) < 1024 {
        (MB, "MB")
    } else {
        (1024 * MB, "GB")
    };
    let tenths = over(unit, bytes.saturating_mul(10));
    if tenths.is_multiple_of(10) {
        format!("{} {name}", tenths / 10)
    } else {
        format!("{}.{} {name}", tenths / 10, tenths % 10)
    }
}

/// What a change the account would not keep is told as: the notification's
/// title and body, and the same words in Settings. Every number in them is
/// the account server's.
fn too_large_words(name: &str, refused: &TooLarge) -> (String, String) {
    let body = if refused.not_taken.is_some() {
        "Your account would not take this copy of it, so it stays on this computer. Edit it here to try again.".to_owned()
    } else if let Some(room) = &refused.no_room {
        format!(
            "This change takes {} to keep, more than the room left in your account, which holds {} of the {} it allows, so it stays on this computer. It syncs once your account has room.",
            size_words(room.adds_bytes, true),
            size_words(room.account_bytes, false),
            size_words(room.allowance_bytes, false),
        )
    } else {
        let size = size_words(refused.bytes, true);
        let more_than = refused.max_bytes.map_or_else(
            || "more than your account takes at once".to_owned(),
            |max| {
                format!(
                    "more than the {} your account takes at once",
                    size_words(max, false)
                )
            },
        );
        format!(
            "At {size}, this change is {more_than}, so it stays on this computer. It syncs once it is smaller."
        )
    };
    (format!("{name} did not sync"), body)
}

/// A thing's name after what it is, or what it is when it has none.
fn named(the: &str, name: &str, unnamed: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        unnamed.to_owned()
    } else {
        format!("{the} {name}")
    }
}

/// The hex SHA-256 of a change as JSON.
#[must_use]
pub fn digest(change: &Change) -> String {
    let bytes = serde_json::to_vec(change).unwrap_or_default();
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// Whether a change at `incoming` replaces the copy at `current`: a higher
/// version, or at the same version the higher digest. The account and every
/// computer decide alike.
#[must_use]
pub fn wins(incoming: (u64, &str), current: Option<(u64, &str)>) -> bool {
    current.is_none_or(|current| incoming > current)
}

/// Whether a connection goes to the account (C2): one someone made, not a
/// simulation's, the forward a simulation start made, or a USB receiver
/// stick, which is this computer's alone.
fn shared_link(link: &Link) -> bool {
    !link.kind.is_simulator()
        && link.from_link.is_none()
        && !matches!(link.kind, LinkKind::UsbReceiver {})
}

/// Whether a connection from the account starts turned on when it adds
/// itself on another computer (FB-318). Off, it is added turned off and
/// someone turns it on there, so a second computer never reaches for a
/// vehicle's telemetry unasked.
const ADDED_LINKS_START_ENABLED: bool = false;

/// Where a connection reaches out to its vehicles, for one that is added
/// by itself from the account (FB-318); none for one a person chooses on
/// each computer. This computer is one address however it is written
/// (localhost, 127/8, `::1`).
pub(crate) fn reaches(kind: &LinkKind) -> Option<(&'static str, String, u16)> {
    let address = |host: &str| {
        let host = bare_host(host);
        if loopback(&host) {
            "localhost".to_owned()
        } else {
            host
        }
    };
    match kind {
        LinkKind::TcpClient { host, port } => Some(("tcp", address(host), *port)),
        LinkKind::UdpClient { host, port } => Some(("udp", address(host), *port)),
        LinkKind::UdpListen { port, .. } => Some(("udp-listen", String::new(), *port)),
        _ => None,
    }
}

fn bare_host(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_lowercase()
}

/// An IP address as written, an IPv4 one written as IPv6
/// (`::ffff:127.0.0.1`) read as IPv4.
fn ip(host: &str) -> Option<std::net::IpAddr> {
    host.parse::<std::net::IpAddr>()
        .ok()
        .map(|ip| ip.to_canonical())
}

fn loopback(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || ip(host).is_some_and(|ip| ip.is_loopback())
}

/// Whether an address, set on another computer, names something else
/// here (FB-318): that computer itself (localhost, 127/8, `::1`), any of its
/// addresses (0.0.0.0, `::`) or a link-local one (169.254/16, `fe80::/10`). A
/// port listened on any address is the same port on every computer.
fn names_its_own_computer(host: &str, listening: bool) -> bool {
    let host = bare_host(host);
    if loopback(&host) {
        return true;
    }
    match ip(&host) {
        Some(std::net::IpAddr::V4(ip)) => ip.is_link_local() || (!listening && ip.is_unspecified()),
        Some(std::net::IpAddr::V6(ip)) => {
            ip.segments()[0] & 0xffc0 == 0xfe80 || (!listening && ip.is_unspecified())
        }
        None => false,
    }
}

fn means_its_own_computer(kind: &LinkKind) -> bool {
    match kind {
        LinkKind::TcpClient { host, .. } | LinkKind::UdpClient { host, .. } => {
            names_its_own_computer(host, false)
        }
        LinkKind::UdpListen { host, .. } => names_its_own_computer(host, true),
        _ => false,
    }
}

/// Whether a camera's addresses, set on another computer, name something
/// else here (FB-318), as a connection's do. A camera on a UDP port is that
/// port on every computer.
fn camera_on_its_own_computer(camera: &SharedCamera) -> bool {
    camera
        .urls
        .iter()
        .any(|url| names_its_own_computer(uxduck_core::domain::video::url_host(url), false))
}

/// What a connection is in the account: how to reach its vehicles, not
/// whether it is up.
fn recipe(link: &Link) -> Link {
    Link {
        status: LinkStatus::Configured,
        status_detail: None,
        status_error: None,
        down_since_monotonic_us: None,
        keeps_failing: false,
        keep_alive: false,
        launch: None,
        paused: false,
        scenery_hit: None,
        signing: None,
        signing_seen: None,
        faults: Vec::new(),
        battery_before: uxduck_core::domain::link::ParameterValues::default(),
        from_account: false,
        version: 0,
        ..link.clone()
    }
}

/// The longest name or address, and the most addresses, a camera's copy in
/// the account holds. They are the account server's bounds on what a
/// computer it does not control sends for one camera (`CAMERA_TEXT` and
/// `CAMERA_ADDRESSES` in apps/api syncApp.ts), counted as it counts them,
/// in UTF-16 code units.
pub const CAMERA_TEXT: usize = 4096;
pub const CAMERA_ADDRESSES: usize = 256;

/// Why a camera someone added stays on this computer (FB-229).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptHere {
    /// An address has an `@` where its login's end cannot be told.
    UnclearLogin,
    /// An address has an `@` in its path or query, which may be a login's.
    AtInItsPath,
    /// Its name has this many characters, more than [`CAMERA_TEXT`].
    LongName(usize),
    /// One of its addresses, without its login, has this many.
    LongAddress(usize),
    /// The name typed for one of its addresses has this many (S430).
    LongAddressName(usize),
    /// It has this many addresses, more than [`CAMERA_ADDRESSES`].
    ManyAddresses(usize),
}

/// What a camera is in the account (FB-229): one someone added, as a recipe
/// to add it again, with every login left on this computer. A capture
/// device, a file and a camera UXDuck found by itself are not the
/// account's. One the account cannot be sent stays here, and says why.
#[must_use]
pub fn shared_camera(source: &VideoSource) -> Option<Result<SharedCamera, KeptHere>> {
    if !source.added_by_hand || source.capture.is_some() || source.file.is_some() {
        return None;
    }
    let mut logins = Vec::new();
    let mut urls = Vec::new();
    for (place, url) in source.url.iter().chain(&source.fallback_urls).enumerate() {
        let Some((url, had)) = without_login(url) else {
            return Some(Err(if unclear_at_is_in_its_path(url) {
                KeptHere::AtInItsPath
            } else {
                KeptHere::UnclearLogin
            }));
        };
        if had {
            logins.push(place);
        }
        urls.push(url);
    }
    // A camera on a UDP port is that port on every computer.
    let udp_port = source.url.is_none().then_some(source.port);
    let id = udp_port.map_or_else(|| source.id.clone(), |port| format!("udp-{port}"));
    let name = if source.named_by_hand {
        source.name.clone()
    } else {
        urls.first()
            .cloned()
            .unwrap_or_else(|| udp_name(&id, source.port, ""))
    };
    let chars = |text: &str| text.encode_utf16().count();
    if urls.len() > CAMERA_ADDRESSES {
        return Some(Err(KeptHere::ManyAddresses(urls.len())));
    }
    if let Some(long) = urls.iter().map(|url| chars(url)).find(|&n| n > CAMERA_TEXT) {
        return Some(Err(KeptHere::LongAddress(long)));
    }
    if chars(&name) > CAMERA_TEXT {
        return Some(Err(KeptHere::LongName(chars(&name))));
    }
    if let Some(long) = source
        .address_names
        .iter()
        .map(|name| chars(name))
        .find(|&n| n > CAMERA_TEXT)
    {
        return Some(Err(KeptHere::LongAddressName(long)));
    }
    Some(Ok(SharedCamera {
        id,
        name,
        named_by_hand: source.named_by_hand,
        vehicle_id: source
            .vehicle_id
            .clone()
            .filter(|_| source.assigned_by_hand),
        urls,
        logins,
        address_names: source.address_names.clone(),
        udp_port,
        record_alone: source.record_alone,
        vehicle_camera: source
            .vehicle_camera_by_hand
            .then_some(source.vehicle_camera),
        vehicle_only: source.vehicle_only,
    }))
}

/// What a camera that stays here is told as in Settings: its title and why.
fn kept_here_words(name: &str, why: KeptHere) -> (String, String) {
    let holds = "a camera's copy in your account holds";
    let detail = match why {
        KeptHere::UnclearLogin => "UXDuck can't tell where its login ends, so none of its address goes to your account. To sync it, write any @ or / inside its login or parameters as %40 or %2F.".to_owned(),
        KeptHere::AtInItsPath => "Its address has an @ that UXDuck can't share safely. Write it as %40.".to_owned(),
        KeptHere::LongName(n) => format!(
            "Its name is {n} characters long, longer than the {CAMERA_TEXT} {holds}. A shorter name syncs."
        ),
        KeptHere::LongAddress(n) => format!(
            "One of its addresses is {n} characters long, longer than the {CAMERA_TEXT} {holds}. Shorten that address or remove it from the camera, and the camera syncs."
        ),
        KeptHere::LongAddressName(n) => format!(
            "The name of one of its addresses is {n} characters long, longer than the {CAMERA_TEXT} {holds}. A shorter name syncs."
        ),
        KeptHere::ManyAddresses(n) => format!(
            "It has {n} addresses, more than the {CAMERA_ADDRESSES} {holds}. Remove addresses until it has {CAMERA_ADDRESSES} or fewer, and it syncs."
        ),
    };
    (format!("{name} stays on this computer"), detail)
}

/// The camera in the account a removed source was: one added by its
/// address, or the camera on a UDP port, whichever sender it had. A second
/// stream from one sender (`-from-`) was never one.
fn removed_camera(id: &str) -> Option<String> {
    if id.starts_with("vs") {
        return Some(id.to_owned());
    }
    let rest = id.strip_prefix("udp-")?;
    let (port, sender) = rest
        .split_once('-')
        .map_or((rest, None), |(p, s)| (p, Some(s)));
    let port: u16 = port.parse().ok()?;
    if sender.is_some_and(|s| s.contains("-from-")) {
        return None;
    }
    Some(format!("udp-{port}"))
}

/// What a plan is in the account (C3): its current body, not this
/// computer's undo history, uploads, local version or the warnings kept as
/// is here (FB-273), which stay with this computer's checks.
fn shared_plan(plan: &Plan) -> Change {
    Change::PlanSaved {
        plan: Plan {
            uploads: Vec::new(),
            undo: 0,
            redo: 0,
            version: 0,
            acknowledged: Vec::new(),
            ..plan.clone()
        },
        revision: PlanRevision::None,
    }
}

/// What a vehicle is in the account: its profile, not where it was last
/// heard or its companion computers, which are signed in to from this
/// computer (FB-278). The connections added for it go by id (FB-318), so
/// a computer that uses them lists them on its page.
fn profile(vehicle: &Vehicle) -> Vehicle {
    Vehicle {
        aliases: Vec::new(),
        companions: Vec::new(),
        link_id: String::new(),
        peer: String::new(),
        system_id: 0,
        component_ids: Vec::new(),
        presence: Presence::Offline,
        last_heartbeat_us: 0,
        armed: false,
        mode: None,
        dismissed: false,
        version: 0,
        ..vehicle.clone()
    }
}

/// A flight as the account has it: where it was recorded stays here.
fn shared_flight(
    flight: &uxduck_core::domain::flight::Flight,
) -> uxduck_core::domain::flight::Flight {
    uxduck_core::domain::flight::Flight {
        recorded_here: false,
        left_account: false,
        // Paths on this computer's disks (ADR-0062, S459).
        copies: Vec::new(),
        autopilot_log: None,
        // Beside the copy (`SyncChange::owner`), so one from before takes it.
        owner: None,
        ..flight.clone()
    }
}

/// The entity a change is about, its id, and its own version (none for a
/// removal or a vehicle).
fn identify(change: &Change) -> Option<(&'static str, &str, Option<u64>)> {
    Some(match change {
        Change::ThreadUpserted { thread } => ("thread", &thread.id, Some(thread.version)),
        Change::ItemUpserted { item } => ("item", &item.id, Some(item.version)),
        Change::FolderUpserted { folder } => ("folder", &folder.id, Some(folder.version)),
        Change::PlaceUpserted { place } => ("place", &place.id, Some(place.version)),
        Change::PlaceRemoved { id } => ("place", id, None),
        Change::SnapshotUpserted { snapshot } => ("snapshot", &snapshot.id, Some(snapshot.version)),
        Change::SnapshotRemoved { id } => ("snapshot", id, None),
        Change::OperatorUpserted { operator } => ("operator", &operator.id, Some(operator.version)),
        Change::OperatorRemoved { id } => ("operator", id, None),
        Change::VehicleUpserted { vehicle } => ("vehicle", &vehicle.id, None),
        // A flight someone kept for the logbook (C9).
        Change::FlightUpserted { flight } | Change::FlightReplaced { flight, .. } => {
            ("flight", &flight.id, Some(flight.version))
        }
        Change::FlightRemoved { id } => ("flight", id, None),
        // An operation, with the first of its flights kept (R16).
        Change::OperationUpserted { operation } => {
            ("operation", &operation.id, Some(operation.version))
        }
        Change::OperationRemoved { id } => ("operation", id, None),
        // The later edit wins, wherever it was made (C3).
        Change::PlanSaved { plan, .. } => ("plan", &plan.id, Some(plan.changed_at_us)),
        Change::PlanRemoved { id } => ("plan", id, None),
        // A connection's version is when it changed here, as a vehicle's (C2).
        Change::LinkUpserted { link } => ("link", &link.id, None),
        Change::LinkRemoved { id, .. } => ("link", id, None),
        // A camera someone added, ordered by when it changed (FB-229).
        Change::CameraShared { camera } => ("camera", &camera.id, None),
        Change::VideoSourceRemoved { id, .. } => ("camera", id, None),
        Change::HistoryUpserted { entry } => ("history", &entry.id, Some(entry.version)),
        // Its time orders it: a plugin removed and installed again wins.
        Change::PluginPublished { plugin } => ("plugin", &plugin.id, Some(plugin.at_us)),
        // A person's definition set from a URL: each computer fetches it (S74).
        Change::OwnSetUpserted { set } if set.url.is_some() => {
            ("own-set", &set.id, Some(set.updated_at_us()))
        }
        // A person's MAVLink dialect: the whole record travels (ADR-0044).
        Change::DialectUpserted { dialect } => {
            ("dialect", &dialect.id, Some(dialect.updated_at_us))
        }
        Change::DialectRemoved { id } => ("dialect", id, None),
        // A fork's firmware profile: each computer fetches it (S254).
        Change::FirmwareProfileUpserted { profile } => {
            ("firmware-profile", &profile.id, Some(profile.updated_at_us))
        }
        Change::FirmwareProfileRemoved { id } => ("firmware-profile", id, None),
        _ => return None,
    })
}

/// What the exporter does with an event.
#[derive(Clone, Debug, PartialEq)]
pub enum Outgoing {
    /// The account's to have.
    Send(Box<SyncChange>),
    /// Drop anything waiting to be sent about this entity: a vehicle just
    /// marked local-only, dismissed or no longer saved.
    Withdraw {
        entity: String,
        id: String,
    },
    Ignore,
}

/// Sorts an event for the exporter: the user's chats, folders, places,
/// simulation snapshots, operators, saved vehicles and their history go,
/// unless they came from the account. A vehicle marked local-only stays
/// here, with its history.
#[must_use]
pub fn outgoing(event: &Event) -> Outgoing {
    // Nothing of a replay goes (ADR-0039 R3).
    if event.actor.client_id.starts_with(FROM_ACCOUNT)
        || event.actor.client_id == crate::replay::ACTOR
    {
        return Outgoing::Ignore;
    }
    let change = match &event.change {
        Change::VehicleUpserted { vehicle } => {
            if !vehicle.saved || vehicle.local_only || vehicle.dismissed {
                return Outgoing::Withdraw {
                    entity: "vehicle".into(),
                    id: vehicle.id.clone(),
                };
            }
            Change::VehicleUpserted {
                vehicle: profile(vehicle),
            }
        }
        // A vehicle kept here keeps its history here (ADR-0022 H1).
        Change::HistoryUpserted { entry } if entry.local => return Outgoing::Ignore,
        Change::LinkUpserted { link } if !shared_link(link) => return Outgoing::Ignore,
        // Whether it is up is this computer's, not the account's (FB-318):
        // sent, another computer's copy would come back as a newer recipe.
        Change::LinkUpserted { .. }
            if event.actor.client_id == crate::vehicles::data_plane().client_id =>
        {
            return Outgoing::Ignore;
        }
        // Removed here alone: the account and its other computers keep it.
        Change::LinkRemoved {
            id,
            here_only: true,
        } => {
            return Outgoing::Withdraw {
                entity: "link".into(),
                id: id.clone(),
            };
        }
        // A vehicle's copy of its mission stays on this computer (ADR-0029 P17).
        Change::PlanSaved { plan, .. } if plan.vehicle_copy.is_some() => return Outgoing::Ignore,
        Change::PlanSaved { plan, .. } => shared_plan(plan),
        // Flight data is off by default: only a flight someone kept goes (C9).
        Change::FlightUpserted { flight } if !flight.keep => return Outgoing::Ignore,
        // An operation goes with the first of its flights kept (R16).
        Change::OperationUpserted { operation } if !operation.keep => return Outgoing::Ignore,
        Change::FlightUpserted { flight } | Change::FlightReplaced { flight, .. } => {
            Change::FlightUpserted {
                flight: shared_flight(flight),
            }
        }
        Change::LinkUpserted { link } => Change::LinkUpserted { link: recipe(link) },
        // One that stays here takes back the copy that went before, if one
        // did. The account keeps a removal it had no copy for as nothing.
        Change::VideoSourceUpserted { source } => match shared_camera(source) {
            Some(Ok(camera)) => Change::CameraShared { camera },
            // One taken from the account is another computer's to remove.
            Some(Err(_)) if source.from_account => {
                return removed_camera(&source.id).map_or(Outgoing::Ignore, |id| {
                    Outgoing::Withdraw {
                        entity: "camera".into(),
                        id,
                    }
                });
            }
            Some(Err(_)) => match removed_camera(&source.id) {
                Some(id) => Change::VideoSourceRemoved {
                    id,
                    here_only: false,
                },
                None => return Outgoing::Ignore,
            },
            None => return Outgoing::Ignore,
        },
        // Removed here alone: what waited to go about it does not.
        Change::VideoSourceRemoved {
            id,
            here_only: true,
        } => {
            return removed_camera(id).map_or(Outgoing::Ignore, |id| Outgoing::Withdraw {
                entity: "camera".into(),
                id,
            });
        }
        Change::VideoSourceRemoved { id, .. } => match removed_camera(id) {
            Some(id) => Change::VideoSourceRemoved {
                id,
                here_only: false,
            },
            None => return Outgoing::Ignore,
        },
        change => change.clone(),
    };
    let Some((entity, id, version)) = identify(&change) else {
        return Outgoing::Ignore;
    };
    let version = match (&change, entity, version) {
        (Change::LinkUpserted { .. }, _, _) | (_, "vehicle", _) => event.ts_us,
        // A camera's copy and its removal go by when they happened. At the
        // same instant the copy wins: that is a camera waiting on a UDP port
        // becoming its first stream, never someone removing it.
        (Change::CameraShared { .. }, _, _) => event.ts_us.saturating_mul(2) + 1,
        (Change::VideoSourceRemoved { .. }, _, _) => event.ts_us.saturating_mul(2),
        (_, _, Some(version)) => version,
        (_, _, None) => REMOVED,
    };
    Outgoing::Send(Box::new(SyncChange {
        entity: entity.to_owned(),
        id: id.to_owned(),
        version,
        digest: digest(&change),
        ts_us: event.ts_us,
        change,
        owner: owner_of(event),
    }))
}

/// Whose a flight is to be (S442), which goes beside its copy and never in it.
fn owner_of(event: &Event) -> Option<FlightOwner> {
    match &event.change {
        Change::FlightUpserted { flight } | Change::FlightReplaced { flight, .. } => {
            flight.owner.clone()
        }
        _ => None,
    }
}

/// The change to send for an event, if any.
#[must_use]
pub fn exportable(event: &Event) -> Option<SyncChange> {
    match outgoing(event) {
        Outgoing::Send(change) => Some(*change),
        _ => None,
    }
}

#[expect(clippy::too_many_lines, reason = "one arm per sync method and entity")]
pub(crate) fn handle(
    engine: &mut Engine,
    connection: ConnectionId,
    request: ClientRequest,
    granted: &[Capability],
) -> Result<Value, ApiError> {
    let needed = if matches!(request, ClientRequest::SyncGet(_)) {
        Capability::Read
    } else {
        Capability::Config
    };
    if !granted.contains(&needed) {
        return Err(ApiError::new(
            ErrorKind::CapabilityDenied,
            "only an operator client may change sync",
        ));
    }
    let unavailable = || ApiError::new(ErrorKind::InvalidValue, "sync needs UXDuck Desktop");
    match request {
        ClientRequest::SyncGet(_) => {}
        ClientRequest::SyncSet(params) => {
            if engine.sync.is_none() {
                return Err(unavailable());
            }
            let mut sync = engine.state.sync.clone();
            if let Some(enabled) = params.enabled {
                sync.enabled = enabled;
                sync.turned_off = !enabled;
            }
            if sync.device_id.is_empty() {
                sync.device_id = format!("dv{}", &engine.random.token()[..16]);
            }
            if let Some(skipped) = &params.skipped {
                let mut skipped: Vec<uxduck_core::domain::sync::SyncCategory> =
                    skipped.iter().copied().map(Into::into).collect();
                skipped.sort();
                skipped.dedup();
                // Something brought back: what it missed goes and comes again.
                if sync.skipped.iter().any(|c| !skipped.contains(c)) {
                    sync.exported_through = 0;
                    sync.pulled_through = 0;
                }
                sync.skipped = skipped;
            }
            let mirror_all = params.activation == Some(SyncActivation::MirrorAll);
            if let Some(activation) = params.activation {
                sync.activation = match activation {
                    SyncActivation::Pick => Activation::Pick,
                    SyncActivation::MirrorAll => Activation::MirrorAll,
                };
            }
            if sync != engine.state.sync {
                sync.version += 1;
                engine.commit(connection, Change::SyncChanged { sync });
            }
            if mirror_all {
                let waiting: Vec<LibraryVehicle> = engine
                    .state
                    .library
                    .values()
                    .filter(|v| !engine.used_here(&v.id))
                    .cloned()
                    .collect();
                for entry in waiting {
                    engine.activate(connection, &entry);
                }
                engine.use_account_connections(engine.actor(connection).operator_id);
            }
            engine.wake_sync();
        }
        ClientRequest::SyncRestore(params) => {
            let restored = engine.restore_plan(connection, &params.id, params.change)?;
            return to_value(&uxduck_contracts::dto::plan::Plan::from(&restored));
        }
        ClientRequest::SyncActivate(params) if params.entity == SyncEntity::Link => {
            let entry = engine
                .state
                .link_library
                .get(&params.id)
                .cloned()
                .ok_or_else(|| {
                    ApiError::new(ErrorKind::NotFound, "no such connection in the account")
                })?;
            let actor = Actor {
                client_id: format!("{FROM_ACCOUNT}library"),
                operator_id: engine.actor(connection).operator_id,
                identity: None,
            };
            engine.use_link_as(actor, &entry, !params.switched_off)?;
            engine.removed_here(&entry.id, false);
        }
        ClientRequest::SyncActivate(params) if params.entity == SyncEntity::Camera => {
            let entry = engine
                .state
                .camera_library
                .get(&params.id)
                .cloned()
                .ok_or_else(|| {
                    ApiError::new(ErrorKind::NotFound, "no such camera in the account")
                })?;
            let actor = Actor {
                client_id: format!("{FROM_ACCOUNT}library"),
                operator_id: engine.actor(connection).operator_id,
                identity: None,
            };
            let login = params
                .login
                .as_ref()
                .map(|l| (l.user.as_str(), l.password.as_str()));
            engine.use_camera_as(actor, &entry.camera, login)?;
            engine.removed_here(&entry.camera.id, false);
        }
        ClientRequest::SyncActivate(params) => {
            let entry = engine
                .state
                .library
                .get(&params.id)
                .cloned()
                .ok_or_else(|| {
                    ApiError::new(ErrorKind::NotFound, "no such vehicle in the account")
                })?;
            engine.activate(connection, &entry);
        }
        _ => return Err(ApiError::new(ErrorKind::Internal, "not a sync method")),
    }
    to_value(&engine.sync_status())
}

impl Engine {
    /// Connects the root's sync task (S16). Without it, sync is unavailable.
    pub fn set_sync(&mut self, port: Box<dyn SyncPort>) {
        self.sync = Some(port);
    }

    /// Whether sync is on, where it has got, and this computer's id there.
    #[must_use]
    pub fn sync_state(&self) -> &SyncState {
        &self.state.sync
    }

    /// Why sync is not working, or `None` after a round that worked. Not
    /// journaled: it describes now, not what happened, and a round that
    /// found nothing to do leaves no event.
    pub fn sync_problem(&mut self, problem: Option<String>) {
        if problem.is_none() {
            self.sync_checked_us = Some(self.clock.now_us());
        }
        self.sync_problem = problem;
    }

    /// The account has this computer's changes up to `through`: `sent` of
    /// them were its to have. Journaled when something was sent, so what
    /// left is on the record and the cursor survives a restart.
    pub fn sync_exported(&mut self, through: u64, sent: u64) {
        if sent == 0 || through <= self.state.sync.exported_through {
            return;
        }
        let mut sync = self.state.sync.clone();
        sync.exported_through = through;
        sync.exported += sent;
        sync.last_synced_at_us = Some(self.clock.now_us());
        sync.version += 1;
        self.sync_problem = None;
        self.commit_as(sync_actor("export"), Change::SyncChanged { sync });
    }

    /// What the account made of the sizes of this computer's changes
    /// (2026-11-14): `refused` are the ones it would not keep, for being
    /// larger than it takes at once or more than it has room for, and
    /// `kept` the entities it has now. A refused one stays on this computer
    /// and is listed in [`SyncStatus::too_large`] until the account keeps
    /// it, it is gone from here or it is no longer the account's to have.
    /// It is said once in a notification, which follows its name and
    /// numbers and clears with it. Dismissed, it is not raised again while
    /// the entity stays refused.
    pub fn sync_sizes(&mut self, kept: &[(String, String)], refused: Vec<TooLarge>) {
        let same = |a: &TooLarge, b: &TooLarge| a.entity == b.entity && a.id == b.id;
        let before = self.state.sync.too_large.clone();
        let mut after: Vec<TooLarge> = before
            .iter()
            .filter(|was| {
                !kept
                    .iter()
                    .any(|(entity, id)| *entity == was.entity && *id == was.id)
            })
            .cloned()
            .collect();
        for one in refused {
            match after.iter_mut().find(|known| same(known, &one)) {
                Some(known) => *known = one,
                None => after.push(one),
            }
        }
        after.retain(|one| self.sync_name(&one.entity, &one.id).is_some());
        if after != before {
            let mut sync = self.state.sync.clone();
            sync.too_large.clone_from(&after);
            sync.version += 1;
            self.commit_as(sync_actor("export"), Change::SyncChanged { sync });
        }
        for was in &before {
            if !after.iter().any(|now| same(now, was)) {
                self.resolve(&too_large_condition(&was.entity, &was.id));
            }
        }
        for now in &after {
            let Some(name) = self.sync_name(&now.entity, &now.id) else {
                continue;
            };
            let (title, body) = too_large_words(&name, now);
            let condition = too_large_condition(&now.entity, &now.id);
            let shown = self
                .state
                .notifications
                .values()
                .find(|n| n.condition.as_deref() == Some(condition.as_str()))
                .cloned();
            match shown {
                Some(mut shown) => {
                    if shown.title != title || shown.body.as_deref() != Some(body.as_str()) {
                        shown.title = title;
                        shown.body = Some(body);
                        shown.version += 1;
                        self.commit_as(
                            crate::plugins::daemon(),
                            Change::NotificationUpserted {
                                notification: shown,
                            },
                        );
                    }
                }
                None if !before.iter().any(|was| same(was, now)) => self.raise(Raise {
                    severity: Severity::Warning,
                    kind: NotificationKind::Persistent,
                    subject: Subject::System,
                    title,
                    body: Some(body),
                    actions: Vec::new(),
                    condition: Some(condition),
                    report: None,
                }),
                None => {}
            }
        }
    }

    /// The refused changes the account may take now, to send again as they
    /// were (2026-11-15). `answer` is the account server's latest answer to
    /// a push. One that was too large goes again when the server takes
    /// larger changes than when it refused, this one's size among them. One
    /// the account had no room for goes again when the account has room for
    /// what keeping it adds. Only the copy that was refused is sent again,
    /// while it is still the copy here: a newer one goes by itself. A
    /// vehicle refused with its companion computers, before FB-278, goes
    /// once without them whatever the answer, for the account to measure
    /// the smaller copy: refused again, that copy and its numbers are kept.
    #[must_use]
    pub fn sync_again(&self, answer: &PushAnswer) -> Vec<SyncChange> {
        self.state
            .sync
            .too_large
            .iter()
            .filter(|one| one.not_taken.is_none())
            .filter_map(|one| {
                let takes = match &one.no_room {
                    Some(room) => answer
                        .account_bytes
                        .zip(answer.allowance_bytes)
                        .is_some_and(|(held, allowed)| {
                            allowed.saturating_sub(held) >= room.adds_bytes
                        }),
                    None => answer.max_change_bytes.is_some_and(|max| {
                        one.bytes <= max && one.max_bytes.is_none_or(|was| max > was)
                    }),
                };
                if !takes && (one.entity != "vehicle" || one.copy.is_none()) {
                    return None;
                }
                let change = self.refused_copy(one)?;
                let smaller = one
                    .copy
                    .as_ref()
                    .is_some_and(|copy| copy.digest != change.digest);
                (takes || smaller).then_some(change)
            })
            .collect()
    }

    /// The change a refused entity was sent as, if it is still the copy
    /// here and the account's to have. A vehicle refused before FB-278 went
    /// with its companion computers, and goes again without them.
    fn refused_copy(&self, refused: &TooLarge) -> Option<SyncChange> {
        let (entity, id) = (refused.entity.as_str(), refused.id.as_str());
        self.sync_name(entity, id)?;
        let state = &self.state;
        let mut before_fb_278 = None;
        let (own_version, change) = match entity {
            "vehicle" => {
                let here = state.vehicles.get(id)?;
                before_fb_278 = Some(digest(&Change::VehicleUpserted {
                    vehicle: Vehicle {
                        companions: here.companions.clone(),
                        ..profile(here)
                    },
                }));
                (
                    None,
                    Change::VehicleUpserted {
                        vehicle: profile(here),
                    },
                )
            }
            "link" => (
                None,
                Change::LinkUpserted {
                    link: recipe(state.links.get(id)?),
                },
            ),
            "camera" => (
                None,
                Change::CameraShared {
                    camera: shared_camera(self.camera_here(id)?)?.ok()?,
                },
            ),
            _ => {
                let (version, change) = self.copy(entity, id)?;
                (Some(version), change)
            }
        };
        let digest = digest(&change);
        let (version, ts_us) = match &refused.copy {
            Some(copy)
                if copy.digest == digest
                    || before_fb_278
                        .as_ref()
                        .is_some_and(|before| copy.digest == *before) =>
            {
                (copy.version, copy.ts_us)
            }
            Some(_) => return None,
            // Listed before UXDuck kept which copy was refused: sent as it
            // is here now, when it carries its own version.
            None => (own_version?, self.clock.now_us()),
        };
        let owner = (entity == "flight")
            .then(|| state.flights.get(id)?.owner.clone())
            .flatten();
        Some(SyncChange {
            entity: entity.to_owned(),
            id: id.to_owned(),
            version,
            digest,
            ts_us,
            change,
            owner,
        })
    }

    /// What a synced entity is to the person, such as "Ben's layouts and
    /// settings" or "The plan Survey North". None when it is gone from
    /// here, or is no longer the account's to have.
    fn sync_name(&self, entity: &str, id: &str) -> Option<String> {
        let state = &self.state;
        if !state.sync.syncs(entity) {
            return None;
        }
        Some(match entity {
            "thread" => named("The chat", &state.threads.get(id)?.title, "A chat"),
            "item" => {
                let thread = state.threads.get(&state.items.get(id)?.thread_id);
                named(
                    "A message in the chat",
                    thread.map_or("", |thread| thread.title.as_str()),
                    "A message in a chat",
                )
            }
            "folder" => named("The folder", &state.folders.get(id)?.name, "A folder"),
            "place" => named("The place", &state.places.get(id)?.name, "A place"),
            "snapshot" => named("The snapshot", &state.snapshots.get(id)?.name, "A snapshot"),
            "operator" => format!("{}'s layouts and settings", state.operators.get(id)?.name),
            "vehicle" => {
                let vehicle = state
                    .vehicles
                    .get(id)
                    .filter(|v| v.saved && !v.local_only && !v.dismissed)?;
                named("The vehicle", &vehicle.name, "A vehicle")
            }
            "history" => {
                let entry = state.history.get(id).filter(|entry| !entry.local)?;
                match state.vehicles.get(&entry.vehicle_id) {
                    Some(vehicle) => format!("An entry in {}'s history", vehicle.name),
                    None => "An entry in a vehicle's history".to_owned(),
                }
            }
            "plugin" => format!("The {} plugin", state.published.get(id)?.name),
            "own-set" => {
                let set = state.own_sets.get(id).filter(|set| set.url.is_some())?;
                named(
                    "The parameter descriptions",
                    &set.label,
                    "A set of parameter descriptions",
                )
            }
            "link" => {
                let link = state.links.get(id).filter(|link| shared_link(link))?;
                named("The connection", &link.name, "A connection")
            }
            "camera" => named("The camera", &self.camera_here(id)?.name, "A camera"),
            "plan" => {
                let plan = state.plans.get(id).filter(|p| p.vehicle_copy.is_none())?;
                // In Deleted it still holds all it held, so its deletion is
                // too large as well, and another computer may have a copy.
                if plan.deleted_at_us.is_some() {
                    named("The deleted plan", &plan.body.name, "A deleted plan")
                } else {
                    named("The plan", &plan.body.name, "A plan")
                }
            }
            "flight" => {
                let flight = state.flights.get(id).filter(|flight| flight.keep)?;
                match &flight.name {
                    Some(name) => named("The flight", name, "A flight"),
                    None => named("A flight of", &flight.vehicle_name, "A flight"),
                }
            }
            "operation" => {
                let operation = state.operations.get(id).filter(|o| o.keep)?;
                named(
                    "The operation",
                    operation.name.as_deref().unwrap_or_default(),
                    "An operation",
                )
            }
            "dialect" => named(
                "The MAVLink dialect",
                &state.dialects.get(id)?.label,
                "A MAVLink dialect",
            ),
            "firmware-profile" => named(
                "The firmware profile",
                &state.firmware_profiles.get(id)?.label,
                "A firmware profile",
            ),
            _ => return None,
        })
    }

    /// Other computers' changes, fetched up to the account's `cursor`.
    /// Each is taken if it wins against the copy here; then the cursor
    /// moves.
    pub fn sync_pulled(&mut self, changes: Vec<Pulled>, cursor: u64) {
        self.add_what_waited();
        let mut taken = 0;
        for pulled in changes {
            if self.take(&pulled) {
                taken += 1;
            }
        }
        if cursor <= self.state.sync.pulled_through && taken == 0 {
            return;
        }
        // Flights from the account join operations as this computer's do.
        if taken > 0 {
            self.preserve_legacy_operations();
            self.regroup_operations();
            self.merge_operators();
        }
        let mut sync = self.state.sync.clone();
        sync.pulled_through = sync.pulled_through.max(cursor);
        sync.pulled += taken;
        sync.last_synced_at_us = Some(self.clock.now_us());
        sync.version += 1;
        self.sync_problem = None;
        self.commit_as(sync_actor("pull"), Change::SyncChanged { sync });
    }

    /// Turns sync on, once, where nobody has turned it off. An id live
    /// sharing minted is kept: the account knows this computer by it.
    pub(crate) fn sync_on_unless_turned_off(&mut self, actor: Actor) {
        if !self.state.sync.never_chosen() {
            return;
        }
        let mut sync = self.state.sync.clone();
        sync.enabled = true;
        if sync.device_id.is_empty() {
            sync.device_id = format!("dv{}", &self.random.token()[..16]);
        }
        sync.version += 1;
        self.commit_as(actor, Change::SyncChanged { sync });
    }

    /// Where sync has got, for a round to start from: once it is on, with
    /// this computer's id in the account, minted the first time.
    /// Starts a round that asks the account for the kinds in `takes`.
    pub fn sync_round(&mut self, takes: &[&str]) -> SyncState {
        if self.state.sync.enabled && self.state.sync.device_id.is_empty() {
            let mut sync = self.state.sync.clone();
            sync.device_id = format!("dv{}", &self.random.token()[..16]);
            sync.version += 1;
            self.commit_as(sync_actor("device"), Change::SyncChanged { sync });
        }
        // The first pull that takes a new kind reads the account from the
        // start: what of that kind the cursor passed was left out.
        if self.state.sync.takes != takes {
            let mut sync = self.state.sync.clone();
            sync.takes = takes.iter().map(|&entity| entity.to_owned()).collect();
            sync.pulled_through = 0;
            sync.version += 1;
            self.commit_as(sync_actor("takes"), Change::SyncChanged { sync });
        }
        // What was too large and has since gone from here is no longer said.
        if !self.state.sync.too_large.is_empty() {
            self.sync_sizes(&[], Vec::new());
        }
        self.state.sync.clone()
    }

    /// The journal has been read to `through` and nothing in it was the
    /// account's to have. The cursor is journaled only after
    /// [`SCANNED_EVERY`] such events, so a browser that keeps only recent
    /// events need not send everything again after a checkpoint.
    pub fn sync_scanned(&mut self, through: u64) {
        if through < self.state.sync.exported_through + SCANNED_EVERY {
            return;
        }
        let mut sync = self.state.sync.clone();
        sync.exported_through = through;
        sync.version += 1;
        self.commit_as(sync_actor("export"), Change::SyncChanged { sync });
    }

    /// Binds this computer's sync to the signed-in account the first time,
    /// and refuses another one afterwards (ADR-0033: this computer's data
    /// is its first account's).
    ///
    /// # Errors
    /// When another account is signed in: what to tell the person.
    pub fn sync_account(&mut self, account_id: &str) -> Result<(), String> {
        let bound = &self.state.sync.account_id;
        if bound == account_id {
            return Ok(());
        }
        if !bound.is_empty() {
            return Err(
                "Signed in to a different account from the one this browser's chats belong to. Sync is paused."
                    .into(),
            );
        }
        let mut sync = self.state.sync.clone();
        account_id.clone_into(&mut sync.account_id);
        sync.version += 1;
        self.commit_as(sync_actor("account"), Change::SyncChanged { sync });
        Ok(())
    }

    /// One person is one operator on every computer of the account
    /// (maintainer, 2026-11-06): see [`operator_merges`]. Their chats,
    /// folders, places and snapshots move to the operator kept, and pages
    /// acting as the other act as it.
    fn merge_operators(&mut self) {
        let actor = Actor {
            client_id: "operators".into(),
            operator_id: None,
            identity: None,
        };
        for (from, into) in operator_merges(&self.state.operators) {
            let holds_a_controller = self.state.controllers.values().any(|c| {
                c.claim
                    .as_ref()
                    .is_some_and(|claim| claim.operator_id.as_deref() == Some(from.as_str()))
            });
            if holds_a_controller {
                continue;
            }
            let owned = |owner: &Option<String>| owner.as_deref() == Some(from.as_str());
            let mut changes: Vec<Change> = Vec::new();
            for thread in self
                .state
                .threads
                .values()
                .filter(|t| owned(&t.operator_id))
            {
                let mut thread = thread.clone();
                thread.operator_id = Some(into.clone());
                thread.version += 1;
                changes.push(Change::ThreadUpserted { thread });
            }
            for folder in self
                .state
                .folders
                .values()
                .filter(|f| owned(&f.operator_id))
            {
                let mut folder = folder.clone();
                folder.operator_id = Some(into.clone());
                folder.version += 1;
                changes.push(Change::FolderUpserted { folder });
            }
            for place in self.state.places.values().filter(|p| owned(&p.operator_id)) {
                let mut place = place.clone();
                place.operator_id = Some(into.clone());
                place.version += 1;
                changes.push(Change::PlaceUpserted { place });
            }
            for snapshot in self
                .state
                .snapshots
                .values()
                .filter(|s| owned(&s.operator_id))
            {
                let mut snapshot = snapshot.clone();
                snapshot.operator_id = Some(into.clone());
                snapshot.version += 1;
                changes.push(Change::SnapshotUpserted { snapshot });
            }
            for change in changes {
                self.commit_as(actor.clone(), change);
            }
            let acting: Vec<ConnectionId> = self
                .connections
                .iter()
                .filter(|(_, c)| owned(&c.operator_id))
                .map(|(id, _)| *id)
                .collect();
            for connection in acting {
                if let Some(state) = self.connections.get_mut(&connection) {
                    state.operator_id = Some(into.clone());
                }
                self.operator_changed(connection);
            }
            if owned(&self.chosen_operator) {
                self.chosen_operator = Some(into.clone());
            }
            self.commit_as(actor.clone(), Change::OperatorRemoved { id: from });
        }
    }

    fn take(&mut self, pulled: &Pulled) -> bool {
        let change = &pulled.change;
        // What the change is must match what it says it is.
        let Some((entity, id, own_version)) = identify(&change.change) else {
            return false;
        };
        // Left out here (2026-10-24): taken again if it is brought back.
        if !self.state.sync.syncs(entity) {
            return false;
        }
        if entity == "flight" && self.state.forgotten_flights.contains(id) {
            return false;
        }
        if entity != change.entity
            || id != change.id
            || digest(&change.change) != change.digest
            || own_version.is_some_and(|version| version != change.version)
        {
            return false;
        }
        let actor = Actor {
            client_id: format!("{FROM_ACCOUNT}{}", pulled.device),
            operator_id: None,
            identity: None,
        };
        if let Change::VehicleUpserted { vehicle } = &change.change {
            return self.take_library(actor, &pulled.device, vehicle, change.version);
        }
        // A connection goes into the library, never live by itself (C2).
        match &change.change {
            Change::LinkUpserted { link } => {
                return self.take_link(actor, &pulled.device, link, change.version);
            }
            Change::LinkRemoved { id, .. } => {
                if !self.state.link_library.contains_key(id) {
                    return false;
                }
                self.commit_as(actor, Change::LinkLibraryRemoved { id: id.clone() });
                return true;
            }
            // A camera goes into the library too (FB-229). Its removal
            // empties the library entry and leaves a camera in use alone.
            Change::CameraShared { camera } => {
                return self.take_camera(
                    actor,
                    &pulled.device,
                    camera,
                    change.version,
                    change.ts_us,
                );
            }
            Change::VideoSourceRemoved { id, .. } => {
                if self
                    .state
                    .camera_library
                    .get(id)
                    .is_none_or(|entry| entry.version >= change.version)
                {
                    return false;
                }
                self.commit_as(actor, Change::CameraLibraryRemoved { id: id.clone() });
                return true;
            }
            _ => {}
        }
        let current = self.current(entity, id);
        if change.version == REMOVED && current.is_none() {
            return false;
        }
        let current = current.as_ref().map(|(v, d)| (*v, d.as_str()));
        if !wins((change.version, &change.digest), current) {
            return false;
        }
        if let Change::PlanSaved { plan, .. } = &change.change {
            self.take_plan(actor, plan);
            return true;
        }
        let mut taken = change.change.clone();
        // Only this computer's own record lets it answer a refusal again, and
        // a message answered again here stays answered (FB-289).
        if let Change::ItemUpserted { item } = &mut taken {
            item.retry_of = None;
            item.retried |= self
                .state
                .items
                .get(&item.id)
                .is_some_and(|local| local.retried);
        }
        self.commit_as(actor.clone(), taken);
        if let Change::PluginPublished { plugin } = &change.change {
            self.published_taken(&actor, plugin);
        }
        // A set from another computer: fetched here from its URL (S74).
        if let Change::OwnSetUpserted { set } = &change.change {
            self.fetch_own_if_missing(set);
        }
        // A profile from another computer: read here from its URL (S254).
        if let Change::FirmwareProfileUpserted { profile } = &change.change {
            self.fetch_profile(&profile.id);
        }
        true
    }

    /// The version and digest of the copy here.
    fn current(&self, entity: &str, id: &str) -> Option<(u64, String)> {
        let (version, change) = self.copy(entity, id)?;
        Some((version, digest(&change)))
    }

    /// The copy here of an entity that carries its own version, as the
    /// account has it. A vehicle and a connection do not: their version is
    /// when they last changed here.
    fn copy(&self, entity: &str, id: &str) -> Option<(u64, Change)> {
        let state = &self.state;
        Some(match entity {
            "thread" => state
                .threads
                .get(id)
                .map(|t| (t.version, Change::ThreadUpserted { thread: t.clone() }))?,
            "item" => state
                .items
                .get(id)
                .map(|i| (i.version, Change::ItemUpserted { item: i.clone() }))?,
            "folder" => state
                .folders
                .get(id)
                .map(|f| (f.version, Change::FolderUpserted { folder: f.clone() }))?,
            "place" => state
                .places
                .get(id)
                .map(|p| (p.version, Change::PlaceUpserted { place: p.clone() }))?,
            "snapshot" => state.snapshots.get(id).map(|s| {
                (
                    s.version,
                    Change::SnapshotUpserted {
                        snapshot: s.clone(),
                    },
                )
            })?,
            "operation" => state.operations.get(id).filter(|o| o.keep).map(|o| {
                (
                    o.version,
                    Change::OperationUpserted {
                        operation: o.clone(),
                    },
                )
            })?,
            "flight" => state.flights.get(id).map(|f| {
                (
                    f.version,
                    Change::FlightUpserted {
                        flight: shared_flight(f),
                    },
                )
            })?,
            "plan" => state
                .plans
                .get(id)
                .map(|p| (p.changed_at_us, shared_plan(p)))?,
            "operator" => state.operators.get(id).map(|o| {
                (
                    o.version,
                    Change::OperatorUpserted {
                        operator: o.clone(),
                    },
                )
            })?,
            "history" => state
                .history
                .get(id)
                .map(|e| (e.version, Change::HistoryUpserted { entry: e.clone() }))?,
            "plugin" => state
                .published
                .get(id)
                .map(|p| (p.at_us, Change::PluginPublished { plugin: p.clone() }))?,
            "dialect" => state.dialects.get(id).map(|d| {
                (
                    d.updated_at_us,
                    Change::DialectUpserted { dialect: d.clone() },
                )
            })?,
            "firmware-profile" => state.firmware_profiles.get(id).map(|p| {
                (
                    p.updated_at_us,
                    Change::FirmwareProfileUpserted { profile: p.clone() },
                )
            })?,
            "own-set" => state
                .own_sets
                .get(id)
                .filter(|s| s.url.is_some())
                .map(|s| (s.updated_at_us(), Change::OwnSetUpserted { set: s.clone() }))?,
            _ => return None,
        })
    }

    /// A vehicle from the account: into the library if newer, and onto the
    /// vehicle here if it is used here (or `mirror-all` says to use it).
    fn take_library(&mut self, actor: Actor, device: &str, vehicle: &Vehicle, at: u64) -> bool {
        if self
            .state
            .library
            .get(&vehicle.id)
            .is_some_and(|entry| entry.updated_at_us >= at)
        {
            return false;
        }
        let entry = LibraryVehicle {
            id: vehicle.id.clone(),
            name: vehicle.name.clone(),
            autopilot: vehicle.autopilot.clone(),
            vehicle_type: vehicle.vehicle_type.clone(),
            uid: vehicle.uid.clone(),
            firmware: vehicle.firmware.clone(),
            size_cm: vehicle.size_cm,
            colour: vehicle.colour,
            definitions: vehicle.definitions.clone(),
            dialects: vehicle.dialects.clone(),
            added_links: vehicle.added_links.clone(),
            device: device.to_owned(),
            updated_at_us: at,
        };
        self.commit_as(
            actor.clone(),
            Change::LibraryUpserted {
                vehicle: entry.clone(),
            },
        );
        match self.state.vehicles.get(&entry.id) {
            // The person's own fields follow: its name, its size, its colour
            // (kept when the account has none yet), its descriptions and
            // dialects.
            Some(here)
                if here.saved
                    && (here.name != entry.name
                        || here.size_cm != entry.size_cm
                        || entry.colour.is_some_and(|c| here.colour != Some(c))
                        || here.definitions != entry.definitions
                        || here.dialects != entry.dialects) =>
            {
                let mut here = here.clone();
                here.name.clone_from(&entry.name);
                here.size_cm = entry.size_cm;
                here.colour = entry.colour.or(here.colour);
                here.definitions.clone_from(&entry.definitions);
                here.dialects.clone_from(&entry.dialects);
                here.version += 1;
                let id = here.id.clone();
                self.commit_as(actor.clone(), Change::VehicleUpserted { vehicle: here });
                self.choose_definitions(&id);
            }
            Some(here) if here.saved => {}
            _ if self.state.sync.activation == Activation::MirrorAll => {
                self.activate_as(actor.clone(), &entry);
            }
            _ => {}
        }
        self.list_added_links(actor, &entry.id);
        true
    }

    /// Puts back an earlier version of a plan (C6): its body as a new edit,
    /// changed now so it wins on every computer; the body it replaces can be
    /// undone back to.
    fn restore_plan(
        &mut self,
        connection: ConnectionId,
        id: &str,
        change: Value,
    ) -> Result<Plan, ApiError> {
        let invalid = || ApiError::new(ErrorKind::InvalidValue, "not a version of this plan");
        let Ok(Change::PlanSaved { plan: from, .. }) = serde_json::from_value::<Change>(change)
        else {
            return Err(invalid());
        };
        if from.id != id {
            return Err(invalid());
        }
        let here = self
            .state
            .plans
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::new(ErrorKind::NotFound, format!("no plan {id}")))?;
        let revision = if here.body == from.body {
            PlanRevision::None
        } else {
            PlanRevision::Edit {
                previous: Box::new(here.body.clone()),
            }
        };
        let plan = Plan {
            body: from.body,
            deleted_at_us: None,
            changed_at_us: self.clock.now_us().max(here.changed_at_us + 1),
            undo: match &revision {
                PlanRevision::Edit { previous } => {
                    crate::plans::undo_after_edit(&self.state, id, previous)
                }
                _ => here.undo,
            },
            redo: 0,
            version: here.version + 1,
            ..here
        };
        self.commit(
            connection,
            Change::PlanSaved {
                plan: plan.clone(),
                revision,
            },
        );
        Ok(plan)
    }

    /// A plan from the account (C3): its body here, keeping this computer's
    /// uploads, version count and warnings kept as is; the body it replaces
    /// can be undone back to.
    fn take_plan(&mut self, actor: Actor, from: &Plan) {
        let here = self.state.plans.get(&from.id);
        let revision = match here {
            Some(here) if here.body != from.body => PlanRevision::Edit {
                previous: Box::new(here.body.clone()),
            },
            _ => PlanRevision::None,
        };
        let plan = Plan {
            uploads: here.map_or_default(|p| p.uploads.clone()),
            undo: match &revision {
                PlanRevision::Edit { previous } => {
                    crate::plans::undo_after_edit(&self.state, &from.id, previous)
                }
                _ => here.map_or(0, |p| p.undo),
            },
            redo: 0,
            version: here.map_or(1, |p| p.version + 1),
            acknowledged: here.map_or_default(|p| p.acknowledged.clone()),
            ..from.clone()
        };
        self.commit_as(actor, Change::PlanSaved { plan, revision });
    }

    /// A connection from the account: into the library if newer. One used
    /// here takes its new name only: an address is never changed under a
    /// live link from another computer. One that reaches out to a vehicle
    /// is added as it first arrives (FB-318), unless that is switched off.
    /// A later copy never adds it again, so
    /// one removed here stays removed.
    fn take_link(&mut self, actor: Actor, device: &str, link: &Link, at: u64) -> bool {
        // This computer's own, sent by another that uses it: its name
        // follows, and it is never the account's here (FB-318).
        if let Some(here) = self.state.links.get(&link.id).filter(|l| !l.from_account) {
            if here.name == link.name {
                return false;
            }
            let mut here = here.clone();
            here.name.clone_from(&link.name);
            here.version += 1;
            self.commit_as(actor, Change::LinkUpserted { link: here });
            return true;
        }
        let known = self.state.link_library.get(&link.id);
        if known.is_some_and(|entry| entry.updated_at_us >= at) {
            return false;
        }
        let first = known.is_none();
        let entry = LibraryLink {
            id: link.id.clone(),
            name: link.name.clone(),
            kind: link.kind.clone(),
            policy: link.policy,
            topology: link.topology,
            vehicle_filter: link.vehicle_filter.clone(),
            carries: link.carries,
            device: device.to_owned(),
            updated_at_us: at,
        };
        self.commit_as(
            actor.clone(),
            Change::LinkLibraryUpserted {
                link: entry.clone(),
            },
        );
        match self.state.links.get(&entry.id) {
            Some(here) if here.name != entry.name => {
                let mut here = here.clone();
                here.name.clone_from(&entry.name);
                here.version += 1;
                self.commit_as(actor, Change::LinkUpserted { link: here });
            }
            None if first && self.adds_by_itself() && self.adds_itself(&entry) => {
                // A port in use here says so on the next look; nothing is lost.
                if self
                    .use_link_as(actor.clone(), &entry, ADDED_LINKS_START_ENABLED)
                    .is_ok()
                {
                    self.list_link_on_vehicles(&actor, &entry.id);
                }
            }
            Some(_) | None => {}
        }
        true
    }

    /// Whether connections and cameras from the account are added here
    /// without anyone choosing them: the setting (FB-318), or "Use them
    /// all".
    fn adds_by_itself(&self) -> bool {
        self.state.settings.use_account_connections
            || self.state.sync.activation == Activation::MirrorAll
    }

    /// Whether a connection from the account is one to add by itself
    /// (FB-318): one that reaches out to a vehicle, a TCP or UDP client or
    /// a UDP port listened on, and not one to an address a connection here
    /// already uses, so no vehicle gets a second connection to one port. A
    /// serial port is chosen on the computer it is plugged into. A forward
    /// sends this computer's vehicles to another program, and a TCP server
    /// lets other programs in, so a person chooses either here. One to the
    /// other computer itself (a simulator, MAVProxy) would reach this one's,
    /// and one removed here stays removed.
    fn adds_itself(&self, entry: &LibraryLink) -> bool {
        let Some(address) = reaches(&entry.kind) else {
            return false;
        };
        !means_its_own_computer(&entry.kind)
            && !self.state.sync.removed_here.contains(&entry.id)
            && !self
                .state
                .links
                .values()
                .any(|here| reaches(&here.kind) == Some(address.clone()))
    }

    /// Whether a camera from the account is one to add by itself (FB-318):
    /// one with no login to type, not at the other computer's own address,
    /// not removed here.
    fn camera_adds_itself(&self, camera: &SharedCamera) -> bool {
        !camera.needs_login()
            && !camera_on_its_own_computer(camera)
            && !self.state.sync.removed_here.contains(&camera.id)
    }

    /// Notes a connection from the account removed on this computer, so it
    /// is not added here by itself again (FB-318).
    pub(crate) fn link_removed_here(&mut self, link: &Link) {
        if shared_link(link) {
            self.removed_here(&link.id, true);
        }
    }

    /// Notes a camera from the account removed on this computer, by its id
    /// in the account, so it is not added here by itself again (FB-318).
    pub(crate) fn camera_removed_here(&mut self, source: &VideoSource) {
        if !source.added_by_hand {
            return;
        }
        let id = self
            .state
            .camera_library
            .keys()
            .find(|id| {
                self.camera_here(id)
                    .is_some_and(|here| here.id == source.id)
            })
            .cloned()
            .unwrap_or_else(|| source.id.clone());
        self.removed_here(&id, true);
    }

    fn removed_here(&mut self, id: &str, removed: bool) {
        if self.state.sync.removed_here.iter().any(|r| r == id) == removed {
            return;
        }
        let mut sync = self.state.sync.clone();
        if removed {
            sync.removed_here.push(id.to_owned());
        } else {
            sync.removed_here.retain(|r| r != id);
        }
        sync.version += 1;
        self.commit_as(sync_actor("removed-here"), Change::SyncChanged { sync });
    }

    /// Adds what waits in the library that adds itself (FB-318): when the
    /// setting is switched on, "Use them all" is chosen, and once for what
    /// waited before connections and cameras added themselves. A camera
    /// from the account that lost its vehicle, because that vehicle was not
    /// here yet, gets it back.
    pub(crate) fn use_account_connections(&mut self, operator_id: Option<String>) {
        let actor = Actor {
            client_id: format!("{FROM_ACCOUNT}library"),
            operator_id,
            identity: None,
        };
        let links: Vec<LibraryLink> = self
            .state
            .link_library
            .values()
            .filter(|l| !self.state.links.contains_key(&l.id))
            .cloned()
            .collect();
        for entry in links {
            if self.adds_itself(&entry)
                && self
                    .use_link_as(actor.clone(), &entry, ADDED_LINKS_START_ENABLED)
                    .is_ok()
            {
                self.list_link_on_vehicles(&actor, &entry.id);
            }
        }
        let cameras: Vec<SharedCamera> = self
            .state
            .camera_library
            .values()
            .filter(|c| {
                self.camera_adds_itself(&c.camera) && self.camera_here(&c.camera.id).is_none()
            })
            .map(|c| c.camera.clone())
            .collect();
        for camera in cameras {
            let _ = self.use_camera_as(actor.clone(), &camera, None);
        }
    }

    /// Once, for a computer whose library filled while connections and
    /// cameras waited to be chosen (FB-318). A camera from the account
    /// that lost its vehicle, because that vehicle was not here yet, gets
    /// it back, unless someone here chose its vehicle.
    fn add_what_waited(&mut self) {
        if self.state.sync.waiting_added || !self.adds_by_itself() {
            return;
        }
        self.use_account_connections(None);
        let lost: Vec<VideoSource> = self
            .state
            .video_sources
            .values()
            .filter(|s| s.from_account && s.vehicle_id.is_none() && !s.assigned_by_hand)
            .filter_map(|s| {
                let vehicle_id = self
                    .state
                    .camera_library
                    .get(&s.id)?
                    .camera
                    .vehicle_id
                    .clone()?;
                Some(VideoSource {
                    vehicle_id: Some(vehicle_id),
                    assigned_by_hand: true,
                    version: s.version + 1,
                    ..s.clone()
                })
            })
            .collect();
        let restored = !lost.is_empty();
        for source in lost {
            self.commit_as(
                sync_actor("library"),
                Change::VideoSourceUpserted { source },
            );
        }
        if restored {
            self.review_recordings();
        }
        let mut sync = self.state.sync.clone();
        sync.waiting_added = true;
        sync.version += 1;
        self.commit_as(sync_actor("pull"), Change::SyncChanged { sync });
    }

    /// Lists a connection from the account on the page of each vehicle
    /// here whose copy in the account had it added (FB-318). Listed, it
    /// waits there until it hears the vehicle, and is never a route before.
    fn list_link_on_vehicles(&mut self, actor: &Actor, link_id: &str) {
        let ids: Vec<String> = self
            .state
            .library
            .values()
            .filter(|v| v.added_links.iter().any(|l| l == link_id))
            .map(|v| v.id.clone())
            .collect();
        for id in ids {
            self.list_added_links(actor.clone(), &id);
        }
    }

    /// Lists on a saved vehicle's page here the connections its copy in the
    /// account had added that are in use here (FB-318). Only adds: one
    /// taken off the page here stays off until the account's copy changes.
    fn list_added_links(&mut self, actor: Actor, vehicle_id: &str) {
        let Some(entry) = self.state.library.get(vehicle_id) else {
            return;
        };
        let Some(here) = self.state.vehicles.get(vehicle_id).filter(|v| v.saved) else {
            return;
        };
        let missing: Vec<String> = entry
            .added_links
            .iter()
            .filter(|l| self.state.links.contains_key(*l) && !here.added_links.contains(l))
            .cloned()
            .collect();
        if missing.is_empty() {
            return;
        }
        let mut vehicle = here.clone();
        vehicle.added_links.extend(missing);
        vehicle.version += 1;
        self.commit_as(actor, Change::VehicleUpserted { vehicle });
    }

    /// Uses a connection from the account here, under its own id, turned on
    /// or off.
    fn use_link_as(
        &mut self,
        actor: Actor,
        entry: &LibraryLink,
        open: bool,
    ) -> Result<(), ApiError> {
        if self.state.links.contains_key(&entry.id) {
            return Ok(());
        }
        let params = uxduck_contracts::dto::link::LinkAddParams {
            name: Some(entry.name.clone()),
            kind: (&entry.kind).into(),
            policy: Some(entry.policy.into()),
            topology: Some(entry.topology.into()),
            vehicle_filter: entry.vehicle_filter.clone(),
            from_link: None,
            keep_alive: false,
            carries: entry.carries.into(),
            for_vehicle: None,
            reuse: false,
            enable: false,
        };
        crate::rpc::vehicles::create_link_as(self, actor, params, &entry.id, open).map(|_| ())
    }

    /// A camera from the account: into the library if newer. One used here
    /// takes its new name only: its addresses and login are this
    /// computer's. One that needs no login is added as it first arrives
    /// (FB-318), unless that is switched off. A later copy never adds it
    /// again, so one removed here stays removed.
    fn take_camera(
        &mut self,
        actor: Actor,
        device: &str,
        camera: &SharedCamera,
        version: u64,
        ts_us: u64,
    ) -> bool {
        let known = self.state.camera_library.get(&camera.id);
        if known.is_some_and(|entry| entry.version >= version) {
            return false;
        }
        let first = known.is_none();
        self.commit_as(
            actor.clone(),
            Change::CameraLibraryUpserted {
                camera: LibraryCamera {
                    camera: camera.clone(),
                    device: device.to_owned(),
                    version,
                    updated_at_us: ts_us,
                },
            },
        );
        match self.camera_here(&camera.id).cloned() {
            Some(mut here) if camera.named_by_hand && here.name != camera.name => {
                here.name.clone_from(&camera.name);
                here.named_by_hand = true;
                here.version += 1;
                self.commit_as(actor, Change::VideoSourceUpserted { source: here });
            }
            None if first && self.adds_by_itself() && self.camera_adds_itself(camera) => {
                // An address in use here says so on the next look.
                let _ = self.use_camera_as(actor, camera, None);
            }
            Some(_) | None => {}
        }
        true
    }

    fn used_here(&self, id: &str) -> bool {
        self.state.vehicles.get(id).is_some_and(|v| v.saved)
    }

    /// Uses a library vehicle here: saved, offline until it is heard.
    fn activate(&mut self, connection: ConnectionId, entry: &LibraryVehicle) {
        let actor = Actor {
            client_id: format!("{FROM_ACCOUNT}library"),
            operator_id: self.actor(connection).operator_id,
            identity: None,
        };
        self.activate_as(actor, entry);
    }

    /// As [`Engine::activate`], journaled as coming from the account, so it
    /// is not sent back to it.
    fn activate_as(&mut self, actor: Actor, entry: &LibraryVehicle) {
        let vehicle = match self.state.vehicles.get(&entry.id) {
            Some(here) if here.saved => return,
            Some(here) => Vehicle {
                name: entry.name.clone(),
                size_cm: entry.size_cm,
                colour: entry.colour.or(here.colour),
                definitions: entry.definitions.clone(),
                dialects: entry.dialects.clone(),
                saved: true,
                dismissed: false,
                version: here.version + 1,
                ..here.clone()
            },
            None => Vehicle {
                connections: None,
                added_links: Vec::new(),
                id: entry.id.clone(),
                name: entry.name.clone(),
                aliases: Vec::new(),
                link_id: String::new(),
                peer: String::new(),
                system_id: 0,
                component_ids: Vec::new(),
                autopilot: entry.autopilot.clone(),
                vehicle_type: entry.vehicle_type.clone(),
                uid: entry.uid.clone(),
                firmware: entry.firmware.clone(),
                firmware_commit: None,
                presence: Presence::Offline,
                last_heartbeat_us: 0,
                armed: false,
                mode: None,
                saved: true,
                dismissed: false,
                hidden: false,
                seen_in_log: false,
                local_only: false,
                labels: Vec::new(),
                bookmarks: Vec::new(),
                size_cm: entry.size_cm,
                traffic: false,
                // Not in the account's library: chosen on each computer.
                look: None,
                own_model: None,
                colour: entry.colour,
                gripper: None,
                companions: Vec::new(),
                preflight: uxduck_core::domain::preflight::PreflightSettings::default(),
                definitions: entry.definitions.clone(),
                dialects: entry.dialects.clone(),
                replay: false,
                replay_of: None,
                replay_at_us: None,
                sim_evidence: false,
                simulated: None,
                sim_battery: uxduck_core::domain::link::SimBattery::Parameters,
                battery_before: uxduck_core::domain::link::ParameterValues::default(),
                simulator_parameters: false,
                version: 1,
            },
        };
        let id = vehicle.id.clone();
        self.commit_as(actor.clone(), Change::VehicleUpserted { vehicle });
        self.choose_definitions(&id);
        self.list_added_links(actor, &id);
    }

    /// Tells the root's sync task to look for something to send.
    pub(crate) fn wake_sync(&mut self) {
        if self.state.sync.enabled
            && let Some(port) = self.sync.as_mut()
        {
            port.wake();
        }
    }

    /// Whether an event just committed is one to send soon.
    pub(crate) fn wake_sync_for(&mut self, event: &Event) {
        if self.state.sync.enabled
            && self.sync.is_some()
            && exportable(event).is_some_and(|c| self.state.sync.syncs(&c.entity))
        {
            self.wake_sync();
        }
    }

    /// The cameras someone added that stay on this computer, and why
    /// (FB-229). None while cameras are left out of sync.
    fn kept_here(&self) -> Vec<SyncKeptHere> {
        if !self.state.sync.syncs("camera") {
            return Vec::new();
        }
        self.state
            .video_sources
            .values()
            .filter_map(|source| {
                let why = shared_camera(source)?.err()?;
                let name = named("The camera", &source.name, "A camera");
                let (title, detail) = kept_here_words(&name, why);
                Some(SyncKeptHere {
                    entity: "camera".into(),
                    id: source.id.clone(),
                    title,
                    detail,
                })
            })
            .collect()
    }

    #[must_use]
    pub fn sync_status(&self) -> SyncStatus {
        let sync = &self.state.sync;
        let available = self.sync.is_some();
        SyncStatus {
            available,
            computer: self.sync.as_ref().and_then(|port| port.computer()),
            enabled: sync.enabled && available,
            activation: match sync.activation {
                Activation::Pick => SyncActivation::Pick,
                Activation::MirrorAll => SyncActivation::MirrorAll,
            },
            skipped: sync.skipped.iter().copied().map(Into::into).collect(),
            exported: sync.exported,
            pulled: sync.pulled,
            last_synced_at_us: sync.last_synced_at_us.max(self.sync_checked_us),
            checking: available
                && sync.enabled
                && self.account_identity.signed_in
                && self.sync_checked_us.is_none()
                && self.sync_problem.is_none(),
            problem: if available {
                self.sync_problem.clone()
            } else {
                Some("Sync needs UXDuck installed on a computer.".into())
            },
            too_large: sync
                .too_large
                .iter()
                .filter_map(|one| {
                    let name = self.sync_name(&one.entity, &one.id)?;
                    let (title, detail) = too_large_words(&name, one);
                    Some(SyncTooLarge {
                        entity: one.entity.clone(),
                        id: one.id.clone(),
                        title,
                        detail,
                        bytes: one.bytes,
                        max_bytes: one.max_bytes,
                        no_room: one.no_room.as_ref().map(|room| SyncNoRoom {
                            adds_bytes: room.adds_bytes,
                            account_bytes: room.account_bytes,
                            allowance_bytes: room.allowance_bytes,
                        }),
                    })
                })
                .collect(),
            kept_here: self.kept_here(),
            library: self
                .state
                .library
                .values()
                .map(|v| LibraryVehicleDto {
                    id: v.id.clone(),
                    name: v.name.clone(),
                    autopilot: v.autopilot.clone(),
                    vehicle_type: v.vehicle_type.clone(),
                    uid: v.uid.clone(),
                    firmware: v.firmware.clone(),
                    size_cm: v.size_cm,
                    colour: v.colour.map(Into::into),
                    device: v.device.clone(),
                    updated_at_us: v.updated_at_us,
                    active: self.used_here(&v.id),
                })
                .collect(),
            links: self
                .state
                .link_library
                .values()
                .map(|l| LibraryLinkDto {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    kind: (&l.kind).into(),
                    device: l.device.clone(),
                    updated_at_us: l.updated_at_us,
                    active: self.state.links.contains_key(&l.id),
                })
                .collect(),
            cameras: self
                .state
                .camera_library
                .values()
                .map(|c| LibraryCameraDto {
                    id: c.camera.id.clone(),
                    name: c.camera.name.clone(),
                    vehicle_id: c.camera.vehicle_id.clone(),
                    urls: c.camera.urls.clone(),
                    address_names: c.camera.address_names.clone(),
                    udp_port: c.camera.udp_port,
                    needs_login: c.camera.needs_login(),
                    needs_address: c.camera.needs_its_address(),
                    device: c.device.clone(),
                    updated_at_us: c.updated_at_us,
                    active: self.camera_here(&c.camera.id).is_some(),
                })
                .collect(),
        }
    }
}

/// How many events with nothing for the account [`Engine::sync_scanned`]
/// lets pass before it journals the cursor.
pub const SCANNED_EVERY: u64 = 200;

/// Which operators become which (maintainer, 2026-11-06): operators of the
/// same name are one person, kept under the lowest id; the stand-in made
/// for someone who never named themselves joins the account's only named
/// operator. Every computer decides alike from the same operators.
#[must_use]
pub fn operator_merges(operators: &BTreeMap<String, Operator>) -> Vec<(String, String)> {
    let key = |operator: &Operator| operator.name.trim().to_lowercase();
    let mut lowest: BTreeMap<String, &str> = BTreeMap::new();
    for operator in operators.values() {
        let id = lowest.entry(key(operator)).or_insert(&operator.id);
        if operator.id.as_str() < *id {
            *id = &operator.id;
        }
    }
    let stand_in = DEFAULT_OPERATOR_NAME.to_lowercase();
    let named: Vec<&str> = lowest
        .iter()
        .filter(|(name, _)| **name != stand_in)
        .map(|(_, id)| *id)
        .collect();
    operators
        .values()
        .filter_map(|operator| {
            let name = key(operator);
            let into = match named.as_slice() {
                [only] if name == stand_in => *only,
                _ => lowest[&name],
            };
            (operator.id != into).then(|| (operator.id.clone(), into.to_owned()))
        })
        .collect()
}

fn sync_actor(what: &str) -> Actor {
    Actor {
        client_id: format!("{FROM_ACCOUNT}{what}"),
        operator_id: None,
        identity: None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use futures::channel::mpsc::unbounded;
    use serde_json::{Value, json};
    use uxduck_contracts::dto::initialize::DaemonCapabilities;
    use uxduck_contracts::dto::trace::Transport;
    use uxduck_core::domain::link::{LinkCarries, LinkPolicy, Topology};
    use uxduck_core::policy::admission::Trust;

    use super::*;
    use crate::runtime::{
        Clock, CommandOrder, Forget, LinkPort, MemoryCredentials, NoAgent, NoPlugins, NoSystem,
        Ports, Random,
    };
    use crate::{EngineConfig, Loaded};

    struct Time;
    impl Clock for Time {
        fn now_us(&self) -> u64 {
            1_000
        }
    }
    struct Counter(u8);
    impl Random for Counter {
        fn fill(&mut self, bytes: &mut [u8]) {
            for byte in bytes {
                self.0 = self.0.wrapping_add(37);
                *byte = self.0;
            }
        }
    }
    #[derive(Clone, Default)]
    struct Opened(Arc<Mutex<Vec<String>>>);
    impl LinkPort for Opened {
        fn open(&mut self, link: &Link) {
            self.0.lock().expect("opened").push(link.id.clone());
        }
        fn close(&mut self, _: &str) {}
        fn command(&mut self, _: CommandOrder) {}
    }

    fn new_engine() -> (Engine, Opened) {
        let opened = Opened::default();
        let engine = Engine::new(
            EngineConfig {
                daemon_version: "test".into(),
                capabilities: DaemonCapabilities::default(),
                ui_url: String::new(),
                checkpoint_every: 1_000,
                models: Vec::new(),
                agent_provider: "fake".into(),
                about: crate::HostAbout::default(),
            },
            Box::new(Time),
            Box::new(Counter(0)),
            Ports {
                persistence: Box::new(Forget),
                agent: Box::new(NoAgent),
                credentials: Box::new(MemoryCredentials::default()),
                links: Box::new(opened.clone()),
                system: Box::new(NoSystem::default()),
                plugins: Box::new(NoPlugins),
            },
            Loaded::default(),
        );
        (engine, opened)
    }

    fn radio(id: &str) -> LibraryLink {
        LibraryLink {
            id: id.into(),
            name: "Plane telemetry".into(),
            kind: LinkKind::TcpClient {
                host: "192.168.50.30".into(),
                port: 5760,
            },
            policy: LinkPolicy::ReadWrite,
            topology: Topology::Auto,
            vehicle_filter: Vec::new(),
            carries: LinkCarries::Mavlink,
            device: "windows".into(),
            updated_at_us: 1,
        }
    }

    fn call(engine: &mut Engine, method: &str, params: Value) -> Value {
        let (outbox, mut inbox) = unbounded();
        let id = engine.connect(Transport::Socket, Trust::LocalUser, outbox);
        for (n, (method, params)) in [
            (
                "initialize",
                json!({
                    "clientInfo": { "name": "ui", "version": "0.1.0", "kind": "operator-ui" },
                    "capabilities": { "protocolVersion": 1 },
                }),
            ),
            (method, params),
        ]
        .into_iter()
        .enumerate()
        {
            engine.receive(
                id,
                &json!({ "jsonrpc": "2.0", "id": n + 1, "method": method, "params": params })
                    .to_string(),
            );
        }
        std::iter::from_fn(|| inbox.try_recv().ok())
            .map(|text| serde_json::from_str::<Value>(&text).expect("JSON"))
            .find(|frame| frame["id"] == 2)
            .expect("a reply")
    }

    /// FB-318: whether a connection from the account starts turned on is
    /// one choice. On, it is added and opened. Off, it is added turned off,
    /// never opened, and turning it on opens it.
    #[test]
    fn a_connection_from_the_account_starts_as_the_one_choice_says() {
        let (mut engine, opened) = new_engine();
        engine
            .use_link_as(sync_actor("library"), &radio("li-on"), true)
            .expect("added");
        assert_eq!(engine.state.links["li-on"].status, LinkStatus::Configured);
        assert!(engine.state.links["li-on"].from_account);
        assert_eq!(*opened.0.lock().unwrap(), ["li-on"]);

        let (mut engine, opened) = new_engine();
        engine
            .use_link_as(sync_actor("library"), &radio("li-off"), false)
            .expect("added");
        assert_eq!(engine.state.links["li-off"].status, LinkStatus::Disabled);
        assert!(opened.0.lock().unwrap().is_empty(), "never opened");
        let enabled = call(&mut engine, "link/enable", json!({ "id": "li-off" }));
        assert_eq!(enabled["result"]["status"], "configured", "{enabled}");
        assert_eq!(*opened.0.lock().unwrap(), ["li-off"]);

        let (mut engine, _) = new_engine();
        engine
            .state
            .link_library
            .insert("li-radio".into(), radio("li-radio"));
        engine.use_account_connections(None);
        assert_eq!(
            engine.state.links["li-radio"].status == LinkStatus::Configured,
            ADDED_LINKS_START_ENABLED,
            "added as ADDED_LINKS_START_ENABLED says"
        );
    }

    /// FB-318: an address that names the other computer itself waits, an
    /// IPv4 one written as IPv6 included, for links and cameras alike.
    #[test]
    fn its_own_computer_however_it_is_written() {
        for host in [
            "127.0.0.1",
            "127.1.2.3",
            "localhost",
            "LOCALHOST.",
            "::1",
            "[::1]",
            "::ffff:127.0.0.1",
            "::ffff:169.254.1.1",
            "169.254.10.20",
            "fe80::1",
            "0.0.0.0",
            "::",
        ] {
            assert!(names_its_own_computer(host, false), "{host}");
        }
        for host in [
            "192.168.50.30",
            "plane-pi.local",
            "10.0.0.5",
            "::ffff:10.0.0.5",
        ] {
            assert!(!names_its_own_computer(host, false), "{host}");
        }
        assert!(
            !names_its_own_computer("0.0.0.0", true),
            "any address, listening"
        );
        let camera = |url: &str| -> SharedCamera {
            serde_json::from_value(json!({ "id": "c", "name": "Front", "urls": [url] }))
                .expect("camera")
        };
        assert!(camera_on_its_own_computer(&camera(
            "rtsp://127.0.0.1:8554/front"
        )));
        assert!(camera_on_its_own_computer(&camera(
            "rtsp://[::ffff:127.0.0.1]:8554/front"
        )));
        assert!(camera_on_its_own_computer(&camera(
            "rtsp://user@localhost/front"
        )));
        assert!(!camera_on_its_own_computer(&camera(
            "rtsp://192.168.50.31:8554/front"
        )));
    }
}
