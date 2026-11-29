//! MAVLink 2 signing on a link (ADR-0004 G1 to G8, S461): the key kept in
//! the credential store and shown by fingerprint, sent to a vehicle before
//! the link changes key, refused where it cannot work, and kept from agents.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::needless_pass_by_value,
    reason = "test helpers and scenarios"
)]

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use serde_json::{Value, json};
use uxduck_contracts::dto::trace::Transport;
use uxduck_core::domain::link::{Link, LinkStatus, SigningSeen};
use uxduck_core::domain::notification::{NotificationState, Severity};
use uxduck_core::domain::vehicle::{Observation, Presence};
use uxduck_core::policy::admission::Trust;
use uxduck_engine::runtime::{Clock, CommandOrder, Credentials, Forget, LinkPort, Ports, Random};
use uxduck_engine::{ConnectionId, Engine, EngineConfig, Loaded};
use uxduck_mavlink::signing;

const KEY: &str = "0707070707070707070707070707070707070707070707070707070707070707";

struct At;

impl Clock for At {
    fn now_us(&self) -> u64 {
        1_000
    }
}

struct Counter(u64);

impl Random for Counter {
    fn fill(&mut self, bytes: &mut [u8]) {
        for byte in bytes {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            *byte = self.0.to_be_bytes()[0];
        }
    }
}

#[derive(Clone, Default)]
struct Store(Arc<Mutex<BTreeMap<String, String>>>);

impl Credentials for Store {
    fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        let mut all = self.0.lock().unwrap();
        if value.is_empty() {
            all.remove(name);
        } else {
            all.insert(name.to_owned(), value.to_owned());
        }
        Ok(())
    }
    fn has(&self, name: &str) -> bool {
        self.0.lock().unwrap().contains_key(name)
    }
    fn get(&self, name: &str) -> Option<String> {
        self.0.lock().unwrap().get(name).cloned()
    }
}

/// What the engine asked of the data plane, in order.
#[derive(Clone, Default)]
struct Plane(Arc<Mutex<Vec<String>>>);

impl Plane {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl LinkPort for Plane {
    fn open(&mut self, link: &Link) {
        self.0.lock().unwrap().push(format!("open {}", link.id));
    }
    fn close(&mut self, link_id: &str) {
        self.0.lock().unwrap().push(format!("close {link_id}"));
    }
    fn update(&mut self, link: &Link) {
        self.0.lock().unwrap().push(format!("update {}", link.id));
    }
    fn command(&mut self, _: CommandOrder) {}
    fn setup_signing(&mut self, vehicle_id: &str, key: [u8; 32]) {
        self.0
            .lock()
            .unwrap()
            .push(format!("setup {vehicle_id} {}", signing::to_hex(&key)));
    }
}

struct Client {
    id: ConnectionId,
    inbox: UnboundedReceiver<String>,
    queued: VecDeque<Value>,
    next_id: i64,
}

fn call(engine: &mut Engine, client: &mut Client, method: &str, params: Value) -> Value {
    client.next_id += 1;
    let id = client.next_id;
    engine.receive(
        client.id,
        &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string(),
    );
    loop {
        let frame: Value =
            serde_json::from_str(&client.inbox.try_recv().expect("a reply")).unwrap();
        if frame["id"] == id {
            return frame;
        }
        client.queued.push_back(frame);
    }
}

fn ok(engine: &mut Engine, client: &mut Client, method: &str, params: Value) -> Value {
    let reply = call(engine, client, method, params);
    assert!(reply.get("result").is_some(), "{method}: {reply}");
    reply["result"].clone()
}

/// The error's words, after checking it is a refused value.
fn refused(engine: &mut Engine, client: &mut Client, method: &str, params: Value) -> String {
    let reply = call(engine, client, method, params);
    assert_eq!(
        reply["error"]["data"]["kind"], "invalid-value",
        "{method}: {reply}"
    );
    reply["error"]["message"].as_str().unwrap().to_owned()
}

fn connect(engine: &mut Engine, kind: &str) -> Client {
    let (outbox, inbox) = unbounded();
    let id = engine.connect(Transport::Socket, Trust::LocalUser, outbox);
    let mut client = Client {
        id,
        inbox,
        queued: VecDeque::new(),
        next_id: 0,
    };
    ok(
        engine,
        &mut client,
        "initialize",
        json!({
            "clientInfo": { "name": kind, "version": "0.1.0", "kind": kind },
            "capabilities": { "protocolVersion": 1 }
        }),
    );
    client
}

/// An engine with a radio link, and the vehicle Alpha online on it.
fn radio() -> (Engine, Client, Plane, Store, String) {
    let plane = Plane::default();
    let store = Store::default();
    let mut ports = Ports::with_persistence(Box::new(Forget));
    ports.links = Box::new(plane.clone());
    ports.credentials = Box::new(store.clone());
    let mut engine = Engine::new(
        EngineConfig {
            daemon_version: "0.1.0".into(),
            capabilities: uxduck_contracts::dto::initialize::DaemonCapabilities::default(),
            ui_url: "http://127.0.0.1:45000/".into(),
            checkpoint_every: 1000,
            models: vec![],
            agent_provider: "fake".into(),
            about: uxduck_engine::HostAbout::default(),
        },
        Box::new(At),
        Box::new(Counter(7)),
        ports,
        Loaded::default(),
    );
    let mut ui = connect(&mut engine, "operator-ui");
    let link = ok(
        &mut engine,
        &mut ui,
        "link/add",
        json!({ "kind": { "type": "udp-listen", "host": "0.0.0.0", "port": 15010 } }),
    );
    let id = link["id"].as_str().unwrap().to_owned();
    engine.vehicle_observed(vehicle(&id, Presence::Online, false));
    plane.take();
    (engine, ui, plane, store, id)
}

fn vehicle(link: &str, presence: Presence, armed: bool) -> Observation {
    Observation {
        id: "v1".into(),
        aliases: vec![],
        link_id: link.into(),
        peer: "10.0.0.2:14550".into(),
        system_id: 1,
        component_ids: vec![1],
        autopilot: "Ardupilotmega".into(),
        vehicle_type: "Quadrotor".into(),
        uid: None,
        firmware: None,
        firmware_commit: None,
        presence,
        last_heartbeat_us: 5,
        armed,
        mode: None,
        connections: None,
    }
}

#[test]
fn a_key_is_sent_to_the_vehicle_before_the_link_signs_with_it() {
    let (mut engine, mut ui, plane, store, id) = radio();
    let link = ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY.to_uppercase(), "vehicleId": "v1" }),
    );
    let fingerprint = signing::fingerprint(&[7; 32]);
    assert_eq!(link["signing"]["fingerprint"], fingerprint.as_str());
    assert_eq!(
        plane.take(),
        [format!("setup v1 {KEY}"), format!("update {id}")]
    );
    assert_eq!(
        store.get(&format!("mavlink-signing:{id}")).as_deref(),
        Some(KEY)
    );
    // The key is never on the link, in its list or its journal.
    let list = ok(&mut engine, &mut ui, "link/list", json!({}));
    assert!(!list.to_string().contains(KEY));
    assert!(
        !serde_json::to_string(&engine.state().links[&id])
            .unwrap()
            .contains(KEY)
    );
    let exported = ok(&mut engine, &mut ui, "link/signingKey", json!({ "id": id }));
    assert_eq!(exported, json!({ "key": KEY, "fingerprint": fingerprint }));
}

#[test]
fn a_key_comes_from_hex_or_a_passphrase_and_nothing_else() {
    let (mut engine, mut ui, plane, store, id) = radio();
    let link = ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "passphrase": "correct horse" }),
    );
    let key = signing::key_from_passphrase("correct horse");
    assert_eq!(
        link["signing"]["fingerprint"],
        signing::fingerprint(&key).as_str()
    );
    // Only this computer uses it: nothing is sent to the vehicle.
    assert_eq!(plane.take(), [format!("update {id}")]);
    for params in [
        json!({ "id": id, "passphrase": "short" }),
        json!({ "id": id, "key": &KEY[..62] }),
        json!({ "id": id, "key": KEY, "passphrase": "correct horse" }),
        json!({ "id": id }),
        json!({ "id": id, "key": "0".repeat(64) }),
    ] {
        refused(&mut engine, &mut ui, "link/setSigning", params);
    }
    assert!(plane.take().is_empty());
    assert_eq!(
        store.get(&format!("mavlink-signing:{id}")),
        Some(signing::to_hex(&key))
    );
}

#[test]
fn a_key_is_not_sent_to_a_vehicle_that_cannot_take_it_and_says_why() {
    let (mut engine, mut ui, plane, store, id) = radio();
    let send = json!({ "id": id, "key": KEY, "vehicleId": "v1" });
    engine.vehicle_observed(vehicle(&id, Presence::Online, true));
    assert!(refused(&mut engine, &mut ui, "link/setSigning", send.clone()).contains("armed"));
    engine.vehicle_observed(vehicle(&id, Presence::Offline, false));
    assert!(
        refused(&mut engine, &mut ui, "link/setSigning", send.clone()).contains("isn't connected")
    );
    engine.vehicle_observed(vehicle(&id, Presence::Online, false));
    ok(
        &mut engine,
        &mut ui,
        "link/update",
        json!({ "id": id, "policy": "read" }),
    );
    plane.take();
    assert!(refused(&mut engine, &mut ui, "link/setSigning", send).contains("read only"));
    assert!(plane.take().is_empty());
    assert!(!store.has(&format!("mavlink-signing:{id}")));
    assert!(engine.state().links[&id].signing.is_none());
}

#[test]
fn a_forward_never_signs() {
    let (mut engine, mut ui, _, _, _) = radio();
    let forward = ok(
        &mut engine,
        &mut ui,
        "link/add",
        json!({ "kind": { "type": "udp-forward", "host": "127.0.0.1", "port": 14550 } }),
    );
    let words = refused(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": forward["id"], "key": KEY }),
    );
    assert!(words.contains("Only a link to vehicles signs"), "{words}");
}

#[test]
fn turning_signing_off_tells_the_vehicle_first_then_forgets_the_key() {
    let (mut engine, mut ui, plane, store, id) = radio();
    ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY }),
    );
    plane.take();
    let link = ok(
        &mut engine,
        &mut ui,
        "link/clearSigning",
        json!({ "id": id, "vehicleId": "v1" }),
    );
    assert!(link.get("signing").is_none(), "{link}");
    assert_eq!(
        plane.take(),
        [
            format!("setup v1 {}", "0".repeat(64)),
            format!("update {id}")
        ]
    );
    assert!(!store.has(&format!("mavlink-signing:{id}")));
    refused(&mut engine, &mut ui, "link/signingKey", json!({ "id": id }));
    // With no key, the vehicle cannot be told to stop.
    refused(
        &mut engine,
        &mut ui,
        "link/clearSigning",
        json!({ "id": id, "vehicleId": "v1" }),
    );
}

#[test]
fn removing_a_link_removes_its_key() {
    let (mut engine, mut ui, _, store, id) = radio();
    ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY }),
    );
    ok(&mut engine, &mut ui, "link/remove", json!({ "id": id }));
    assert!(!store.has(&format!("mavlink-signing:{id}")));
}

#[test]
fn a_switched_off_link_takes_a_key_without_opening_and_signs_once_turned_on() {
    let (mut engine, mut ui, plane, store, id) = radio();
    ok(&mut engine, &mut ui, "link/disable", json!({ "id": id }));
    plane.take();
    let link = ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY }),
    );
    assert_eq!(link["status"], "disabled", "{link}");
    assert_eq!(plane.take(), Vec::<String>::new());
    let link = ok(
        &mut engine,
        &mut ui,
        "link/clearSigning",
        json!({ "id": id }),
    );
    assert_eq!(link["status"], "disabled", "{link}");
    assert!(link.get("signing").is_none(), "{link}");
    assert_eq!(plane.take(), Vec::<String>::new());
    ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY }),
    );
    assert_eq!(plane.take(), Vec::<String>::new());
    assert_eq!(engine.state().links[&id].status, LinkStatus::Disabled);
    // Turned on, it opens once, with the key the data plane reads from the store.
    ok(&mut engine, &mut ui, "link/enable", json!({ "id": id }));
    assert_eq!(plane.take(), [format!("open {id}")]);
    assert_eq!(
        store.get(&format!("mavlink-signing:{id}")).as_deref(),
        Some(KEY)
    );
    assert_eq!(
        engine.state().links[&id]
            .signing
            .as_ref()
            .map(|s| s.fingerprint.clone()),
        Some(signing::fingerprint(&[7; 32]))
    );
}

#[test]
fn what_the_vehicle_signs_with_shows_on_the_link_until_it_goes_down() {
    let (mut engine, _, _, _, id) = radio();
    engine.link_status(&id, LinkStatus::Up, None);
    engine.link_signing_seen(&id, Some(SigningSeen::OtherKey));
    assert_eq!(
        engine.state().links[&id].signing_seen,
        Some(SigningSeen::OtherKey)
    );
    engine.link_status(&id, LinkStatus::Down, Some("gone".into()));
    assert_eq!(engine.state().links[&id].signing_seen, None);
}

/// The link's signing notification that is still active: its severity and title.
fn trouble(engine: &Engine, id: &str) -> Option<(Severity, String)> {
    engine
        .state()
        .notifications
        .values()
        .find(|n| {
            n.condition.as_deref() == Some(&format!("link-signing:{id}"))
                && n.state == NotificationState::Active
        })
        .map(|n| (n.severity, n.title.clone()))
}

#[test]
fn a_vehicle_not_signing_with_the_links_key_is_said_until_it_does() {
    let (mut engine, mut ui, _, _, id) = radio();
    let name = engine.state().vehicles["v1"].name.clone();
    // No key here: watching a vehicle another computer signs for is fine.
    engine.link_signing_seen(&id, Some(SigningSeen::OtherKey));
    assert_eq!(trouble(&engine, &id), None);

    ok(
        &mut engine,
        &mut ui,
        "link/setSigning",
        json!({ "id": id, "key": KEY }),
    );
    engine.link_signing_seen(&id, Some(SigningSeen::OtherKey));
    assert_eq!(
        trouble(&engine, &id),
        Some((Severity::Alarm, format!("{name} signs with another key")))
    );
    engine.link_signing_seen(&id, Some(SigningSeen::Unsigned));
    assert_eq!(
        trouble(&engine, &id),
        Some((Severity::Warning, format!("{name} isn't signing")))
    );
    engine.link_signing_seen(&id, Some(SigningSeen::ThisKey));
    assert_eq!(trouble(&engine, &id), None);

    // Turning signing off clears it too.
    engine.link_signing_seen(&id, Some(SigningSeen::OtherKey));
    assert!(trouble(&engine, &id).is_some());
    ok(
        &mut engine,
        &mut ui,
        "link/clearSigning",
        json!({ "id": id }),
    );
    assert_eq!(trouble(&engine, &id), None);
}
