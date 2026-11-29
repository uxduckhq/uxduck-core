//! MAVLink 2 signing on a link (ADR-0004 G1 to G8): the key a link signs
//! with, kept in the credential store and shown on the link only by its
//! fingerprint, sent to a vehicle with `SETUP_SIGNING`, and given back for
//! another computer.

use serde_json::Value;
use uxduck_contracts::dto::link::{
    Link as LinkDto, LinkClearSigningParams, LinkSetSigningParams, LinkSigningKey,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_core::domain::link::{Link, LinkPolicy, LinkSigning, SigningSeen, signing_credential};
use uxduck_core::domain::notification::{NotificationKind, Severity, Subject};
use uxduck_core::domain::vehicle::Presence;
use uxduck_core::events::Change;
use uxduck_mavlink::signing::{self, Key};

use crate::commands::Raise;
use crate::rpc::handlers::to_value;
use crate::{ConnectionId, Engine};

/// The shortest passphrase taken: MAVProxy takes any, QGroundControl at
/// least 8 characters.
const MIN_PASSPHRASE: usize = 8;

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::InvalidValue, message)
}

/// A link that can sign: one to vehicles, not a simulation's (G11).
fn signing_link(engine: &Engine, id: &str) -> Result<Link, ApiError> {
    let link = engine
        .state
        .links
        .get(id)
        .cloned()
        .ok_or_else(|| ApiError::new(ErrorKind::NotFound, format!("no link {id}")))?;
    if link.kind.is_simulator() {
        return Err(invalid(
            "A simulated vehicle's link doesn't sign: its simulator needs no key",
        ));
    }
    if link.kind.is_forward() || !link.carries.is_mavlink() {
        return Err(invalid(
            "Only a link to vehicles signs. What a forward carries for other programs is passed on as it is",
        ));
    }
    Ok(link)
}

/// Checks a vehicle can be sent `SETUP_SIGNING` on this link now, saying why not
/// in the person's words.
fn sendable(engine: &Engine, link: &Link, vehicle_id: &str) -> Result<(), ApiError> {
    let vehicle = engine
        .vehicle(vehicle_id)
        .ok_or_else(|| ApiError::new(ErrorKind::NotFound, format!("no vehicle {vehicle_id}")))?;
    let name = &vehicle.name;
    if vehicle.link_id != link.id {
        return Err(invalid(format!("{name} isn't heard on {}", link.name)));
    }
    if link.policy == LinkPolicy::Read {
        return Err(invalid(format!(
            "{} is read only, so nothing is sent on it. Make it read and write first",
            link.name
        )));
    }
    if vehicle.presence != Presence::Online {
        return Err(invalid(format!(
            "{name} isn't connected, so it can't be sent the key"
        )));
    }
    if vehicle.armed {
        return Err(invalid(format!(
            "{name} is armed. Disarm it first: autopilots refuse a new key while armed"
        )));
    }
    Ok(())
}

/// `link/setSigning` (G5).
pub(crate) fn set(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &LinkSetSigningParams,
) -> Result<Value, ApiError> {
    let mut link = signing_link(engine, &params.id)?;
    let key: Key = match (params.key.as_deref(), params.passphrase.as_deref()) {
        (Some(hex), None) => signing::key_from_hex(hex)
            .ok_or_else(|| invalid("A key is 64 hexadecimal digits (0 to 9, a to f)"))?,
        (None, Some(passphrase)) if passphrase.chars().count() >= MIN_PASSPHRASE => {
            signing::key_from_passphrase(passphrase)
        }
        (None, Some(_)) => {
            return Err(invalid(format!(
                "A passphrase has at least {MIN_PASSPHRASE} characters"
            )));
        }
        _ => return Err(invalid("Give a key or a passphrase, one of them")),
    };
    if key == [0; 32] {
        return Err(invalid(
            "A key of all zeros turns signing off. Use Turn off instead",
        ));
    }
    if let Some(vehicle_id) = &params.vehicle_id {
        sendable(engine, &link, vehicle_id)?;
    }
    // Sent before the link changes key, so it is signed with the old one,
    // which a vehicle that already signs requires.
    if let Some(vehicle_id) = &params.vehicle_id {
        engine.links.setup_signing(vehicle_id, key);
    }
    engine
        .credentials
        .set(&signing_credential(&link.id), &signing::to_hex(&key))
        .map_err(|why| ApiError::new(ErrorKind::Internal, why))?;
    link.signing = Some(LinkSigning {
        fingerprint: signing::fingerprint(&key),
        set_at_us: engine.clock.now_us(),
    });
    // Heard afresh against the new key.
    link.signing_seen = None;
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    resign(engine, &link);
    engine.resolve(&trouble(&link.id));
    to_value(&LinkDto::from(&link))
}

/// An open link signs with its new key, or none, at once. A switched-off
/// link stays closed and holds nothing: `link/enable` opens it with the
/// key the credential store has then, as `link/update` leaves it closed.
fn resign(engine: &mut Engine, link: &Link) {
    if !link.status.is_off() {
        engine.links.update(link);
    }
}

/// `link/clearSigning` (G7).
pub(crate) fn clear(
    engine: &mut Engine,
    connection: ConnectionId,
    params: &LinkClearSigningParams,
) -> Result<Value, ApiError> {
    let mut link = signing_link(engine, &params.id)?;
    if let Some(vehicle_id) = &params.vehicle_id {
        if link.signing.is_none() {
            return Err(invalid(
                "This computer has no key for this link, so the vehicle wouldn't take being told to stop",
            ));
        }
        sendable(engine, &link, vehicle_id)?;
        engine.links.setup_signing(vehicle_id, [0; 32]);
    }
    if link.signing.is_none() {
        return to_value(&LinkDto::from(&link));
    }
    engine
        .credentials
        .set(&signing_credential(&link.id), "")
        .map_err(|why| ApiError::new(ErrorKind::Internal, why))?;
    link.signing = None;
    link.signing_seen = None;
    link.version += 1;
    engine.commit(connection, Change::LinkUpserted { link: link.clone() });
    resign(engine, &link);
    engine.resolve(&trouble(&link.id));
    to_value(&LinkDto::from(&link))
}

/// `link/signingKey` (G8).
pub(crate) fn key(engine: &Engine, id: &str) -> Result<Value, ApiError> {
    let link = signing_link(engine, id)?;
    let missing = || invalid(format!("{} has no signing key on this computer", link.name));
    if link.signing.is_none() {
        return Err(missing());
    }
    let key = engine
        .credentials
        .get(&signing_credential(&link.id))
        .and_then(|hex| signing::key_from_hex(&hex))
        .ok_or_else(missing)?;
    to_value(&LinkSigningKey {
        key: signing::to_hex(&key),
        fingerprint: signing::fingerprint(&key),
    })
}

impl Engine {
    /// The data plane heard a link's vehicles sign this way (G4), or
    /// nothing since the link opened.
    pub fn link_signing_seen(&mut self, link_id: &str, seen: Option<SigningSeen>) {
        let Some(mut link) = self.state.links.get(link_id).cloned() else {
            return;
        };
        if link.signing_seen == seen {
            return;
        }
        link.signing_seen = seen;
        link.version += 1;
        self.commit_as(
            crate::vehicles::data_plane(),
            Change::LinkUpserted { link: link.clone() },
        );
        if seen.is_some() {
            self.signing_trouble(&link);
        }
    }

    /// Says so when a link with a key hears its vehicle not sign with it
    /// (G4): another key means the vehicle ignores this computer's
    /// commands, none means it obeys anyone. Cleared once it signs with the
    /// key, or the key is changed or removed.
    fn signing_trouble(&mut self, link: &Link) {
        let condition = trouble(&link.id);
        self.resolve(&condition);
        let (Some(signing), Some(seen)) = (&link.signing, link.signing_seen) else {
            return;
        };
        let mut on_link = self
            .state
            .vehicles
            .values()
            .filter(|v| v.link_id == link.id);
        let (subject, name) = match (on_link.next(), on_link.next()) {
            (Some(vehicle), None) => (
                Subject::Vehicle {
                    id: vehicle.id.clone(),
                },
                vehicle.name.clone(),
            ),
            _ => (
                Subject::Link {
                    id: link.id.clone(),
                },
                link.name.clone(),
            ),
        };
        let key = &signing.fingerprint;
        let (severity, title, body) = match seen {
            SigningSeen::ThisKey => return,
            SigningSeen::OtherKey => (
                Severity::Alarm,
                format!("{name} signs with another key"),
                format!(
                    "It ignores this computer's commands, signed with key {key}. Add its key under Connections › MAVLink signing on its page."
                ),
            ),
            SigningSeen::Unsigned => (
                Severity::Warning,
                format!("{name} isn't signing"),
                format!(
                    "This computer signs with key {key}, but the vehicle doesn't check: it obeys anyone. Send it the key under Connections › MAVLink signing on its page."
                ),
            ),
        };
        self.raise(Raise {
            severity,
            kind: NotificationKind::Persistent,
            subject,
            title,
            body: Some(body),
            actions: Vec::new(),
            condition: Some(condition),
            report: None,
        });
    }

    /// A link being removed takes its key with it (G2).
    pub(crate) fn forget_signing_key(&mut self, link_id: &str) -> Result<(), ApiError> {
        if self
            .state
            .links
            .get(link_id)
            .is_none_or(|l| l.signing.is_none())
        {
            return Ok(());
        }
        self.resolve(&trouble(link_id));
        self.credentials
            .set(&signing_credential(link_id), "")
            .map_err(|why| ApiError::new(ErrorKind::Internal, why))
    }
}

/// The condition of a link's signing notification.
fn trouble(link_id: &str) -> String {
    format!("link-signing:{link_id}")
}
