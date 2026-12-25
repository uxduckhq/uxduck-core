//! What each composition root provides to the engine: time and randomness.
//! The native daemon uses the system clock and the OS random source; the
//! browser worker (S20) uses `performance.now()` and `crypto.getRandomValues`.

/// Why a listener cannot use an address that belongs to another device, such
/// as the vehicle's own, and what to do instead.
#[must_use]
pub fn not_local_message(host: &str, port: u16) -> String {
    let at = uxduck_core::domain::link_failure::endpoint(host, port);
    format!(
        "{host} is not an address of this computer, so UXDuck can't listen on {at}. \
         To connect to a device at {host}, use a client link. To hear it, listen on 0.0.0.0"
    )
}

/// Wall-clock time.
pub trait Clock: Send {
    /// Microseconds since the Unix epoch.
    fn now_us(&self) -> u64;

    /// Microseconds on a clock that never steps, for how long something has
    /// lasted: the wall clock can be set back or forward (FB-267). Only
    /// differences between two readings mean anything. A clock that never
    /// steps, as a test's, can leave it to `now_us`.
    fn monotonic_us(&self) -> u64 {
        self.now_us()
    }
}

/// Unpredictable values for tokens and pairing codes.
pub trait Random: Send {
    /// Fills `bytes` from a cryptographically secure source.
    fn fill(&mut self, bytes: &mut [u8]);

    /// 32 random bytes as 64 lowercase hex characters.
    fn token(&mut self) -> String {
        let mut bytes = [0u8; 32];
        self.fill(&mut bytes);
        bytes
            .iter()
            .fold(String::with_capacity(64), |mut out, byte| {
                use std::fmt::Write;
                let _ = write!(out, "{byte:02x}");
                out
            })
    }

    /// A six-digit decimal code.
    fn code(&mut self) -> String {
        let mut bytes = [0u8; 4];
        self.fill(&mut bytes);
        format!("{:06}", u32::from_le_bytes(bytes) % 1_000_000)
    }
}

/// Where the engine writes what must survive a restart (ADR-0007). Calls
/// return at once; the implementation batches, group-commits and fsyncs on
/// its own schedule, so a power cut can lose the last few hundred
/// milliseconds but a crash or `kill -9` loses nothing already handed over.
pub trait Persistence: Send {
    /// Appends one event to the log, in `seq` order.
    fn append(&mut self, event: &uxduck_core::events::Event);
    /// Records the whole state at `state.seq`.
    fn checkpoint(&mut self, state: &crate::state::State);
    /// Records a browser session by the SHA-256 of its token; the token
    /// itself is never stored.
    fn save_session(&mut self, token_hash: &str, session: &crate::pairing::Session);
    /// Forgets a browser session, as when a phone is unpaired (S97).
    fn delete_session(&mut self, _token_hash: &str) {}
    fn save_traffic(
        &mut self,
        _flights: Vec<String>,
        _at_us: u64,
        _picture: Option<std::sync::Arc<crate::traffic::RecordedTraffic>>,
    ) {
    }
    fn read_traffic(
        &mut self,
        _flight: String,
        _at_us: u64,
        window: crate::traffic::TrafficWindow,
        reply: crate::traffic::TrafficReply,
    ) {
        let _ = reply.send(Ok(window));
    }
}

/// Persistence that keeps nothing, for tests and for the browser simulator
/// before it has storage.
#[derive(Debug, Default)]
pub struct Forget;

impl Persistence for Forget {
    fn append(&mut self, _: &uxduck_core::events::Event) {}
    fn checkpoint(&mut self, _: &crate::state::State) {}
    fn save_session(&mut self, _: &str, _: &crate::pairing::Session) {}
}

/// A turn for the agent host: run the agent on a thread's new message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnRequest {
    /// The originating operator connection; browser hosts bind its account and cancellation.
    pub connection: crate::ConnectionId,
    pub operator_id: Option<String>,
    /// Unique per daemon run; the host reports it back when the turn ends.
    pub turn: u64,
    /// The vehicle the thread is about, as `(id, name)`.
    pub vehicle: Option<(String, String)>,
    pub thread_id: String,
    pub text: String,
    /// The exact user item; pending follow-ups are excluded from replay.
    pub item_id: String,
    pub model: String,
    pub title: Option<String>,
    /// The chat's reasoning effort; none is the model's default.
    pub effort: Option<String>,
    /// The provider's conversation so far, if any.
    pub previous_response_id: Option<String>,
    /// Whether the hosted model may keep this chat's turns: the
    /// conversations switch (ADR-0013 P12, S29).
    pub share: bool,
    /// What this computer lets the agent use: its tools and what its
    /// instructions say is off (ADR-0068 M11), as the window that sent it
    /// may use them (M16).
    pub features: uxduck_contracts::dto::features::Features,
    /// What that window previews (M16). The agent's own connection for the
    /// turn previews it too, so UXDuck refuses what it refuses there.
    pub preview: Option<uxduck_contracts::dto::features::FeaturePreview>,
    /// The message carries attachments, so nothing of this turn may be kept
    /// (FB-289).
    pub attached: bool,
    /// Names the turn to the hosted model, which keeps it only once the
    /// finished turn is committed under this name (FB-289). A digest of the
    /// message, the turn and the time: unique to the turn, and it says nothing
    /// about the thread. It leaves the engine's random source to tokens.
    pub key: String,
    /// What the operator had open when they sent the message, if their
    /// client said. Never journaled: it describes that moment.
    pub view: Option<uxduck_contracts::dto::thread::ChatView>,
}

/// What a turn used and how it went, from the agent host, for the
/// `agent_turn` event (S29). Numbers only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnStats {
    pub rounds: u32,
    pub tool_errors: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub first_token_ms: Option<u64>,
    pub retries: u32,
    pub fell_back: bool,
    pub compacted: bool,
    pub continuations: u32,
    pub thinking_dropped: u32,
}

/// Where the engine hands agent turns (ADR-0009, local host). The host runs
/// them outside the engine and reports back through the engine's `agent_*`
/// methods; its tool calls are ordinary requests on its own connection.
pub trait AgentPort: Send {
    /// Request a provider-owned local account action.
    /// # Errors
    /// Returns an actionable error when this host cannot manage AI connections.
    fn connection(
        &mut self,
        _: uxduck_contracts::dto::thread::AgentConnectionParams,
    ) -> Result<(), String> {
        Err("AI connections require UXDuck Desktop on this computer.".into())
    }
    fn start_turn(&mut self, turn: TurnRequest);
    fn cancel_turn(&mut self, thread_id: &str);
    /// Add context to the active turn; hosts apply it at a safe boundary.
    fn steer_turn(&mut self, _thread_id: &str, _turn: u64, _item: &str, _text: &str, _share: bool) {
    }
    /// This computer's Share chats with UXDuck switch was turned off: a turn already running keeps
    /// nothing more of itself and is never committed (FB-289).
    fn stop_sharing(&mut self) {}
}

/// The daemon's secrets (ADR-0009: the key lives in the daemon, never in the
/// browser).
pub trait Credentials: Send {
    /// Stores or, with an empty value, removes a secret.
    ///
    /// # Errors
    /// When the store cannot be written; the message is shown to the operator.
    fn set(&mut self, name: &str, value: &str) -> Result<(), String>;
    fn has(&self, name: &str) -> bool;
    /// A secret the daemon gives back to the person, such as a link's
    /// MAVLink signing key (ADR-0004 G8). A store that keeps nothing it
    /// can give back has none.
    fn get(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }
}

/// No agent: turns are dropped. For tests and hosts without one.
#[derive(Debug, Default)]
pub struct NoAgent;

impl AgentPort for NoAgent {
    fn start_turn(&mut self, _: TurnRequest) {}
    fn cancel_turn(&mut self, _: &str) {}
}

/// Credentials kept in memory, for tests.
#[derive(Debug, Default)]
pub struct MemoryCredentials(pub std::collections::BTreeMap<String, String>);

impl Credentials for MemoryCredentials {
    fn set(&mut self, name: &str, value: &str) -> Result<(), String> {
        if value.is_empty() {
            self.0.remove(name);
        } else {
            self.0.insert(name.to_owned(), value.to_owned());
        }
        Ok(())
    }
    fn has(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// Where the engine asks for links to be opened and closed (ADR-0004). The
/// data plane reports back through `Engine::link_status` and
/// `Engine::vehicle_observed`.
pub trait LinkPort: Send {
    fn open(&mut self, link: &uxduck_core::domain::link::Link);
    fn close(&mut self, link_id: &str);
    /// A link changed (`link/update`): the same id with a new kind, policy
    /// or filter. A data plane that can keeps the transport and changes
    /// the link's role in place; the default reopens it.
    fn update(&mut self, link: &uxduck_core::domain::link::Link) {
        self.close(&link.id);
        self.open(link);
    }
    /// Releases a serial link's port while firmware is installed through
    /// it (S189), and opens it again after. The default closes the link and
    /// opens it again, so the vehicle is heard afresh with its new version.
    fn pause(&mut self, link: &uxduck_core::domain::link::Link, paused: bool) {
        if paused {
            self.close(&link.id);
        } else {
            self.open(link);
        }
    }
    /// Sends a command to a vehicle; the data plane reports how it ended
    /// through `Engine::command_result`.
    fn command(&mut self, order: CommandOrder);
    /// Starts a parameter or mission transfer; the data plane reports back
    /// through the engine's `parameters_downloaded`, `parameter_written`,
    /// `mission_downloaded` and `mission_uploaded`.
    fn transfer(&mut self, order: TransferOrder) {
        let _ = order;
    }
    /// Page-owned pilot input, through the same data plane as physical controllers.
    fn controller_input(&mut self, event: crate::controller_input::InputEvent) {
        let _ = event;
    }

    /// What a controller drives now: `None` stops its `MANUAL_CONTROL` at
    /// once. The data plane reports inputs through the engine's
    /// `controller_*` methods.
    fn route_controller(&mut self, controller_id: &str, route: Option<ControlRoute>) {
        let _ = (controller_id, route);
    }
    /// Sends a plugin's message by name. Nothing comes back: a message is
    /// not acknowledged as a command is.
    fn message(&mut self, order: MessageOrder) {
        let _ = order;
    }
    /// Freezes a simulated vehicle's simulator where it is, or lets it run
    /// again (`sim/pause`). Nothing is sent on the link while it is paused.
    /// A data plane without simulators has none to pause.
    fn pause_simulation(&mut self, link_id: &str, paused: bool) {
        let _ = (link_id, paused);
    }
    /// The faults that are on in a simulated vehicle's camera and gimbal
    /// (`sim/fault`, ADR-0063 Y16): all of them each time, so none given
    /// is none on. A data plane that simulates no camera or gimbal has
    /// none to fault. One that ends by itself is reported through the
    /// engine's `simulation_fault_ended`.
    fn simulation_faults(&mut self, link_id: &str, faults: &[uxduck_core::domain::link::SimFault]) {
        let _ = (link_id, faults);
    }
    /// UXDuck's 1 Hz ground station heartbeat to a vehicle (S81): on as it
    /// starts; off when nobody supervises the vehicle, so its own lost
    /// ground station failsafe acts (ADR-0003 C16).
    fn ground_heartbeat(&mut self, vehicle_id: &str, on: bool) {
        let _ = (vehicle_id, on);
    }
    /// The ids vehicles whose UID is known went by before it came, each made
    /// from the link, peer and system id it was heard at: told before any
    /// link opens, and again when they change. Another vehicle plugged in
    /// there is heard under the same id, so the data plane says nothing of
    /// one until it knows which vehicle it is.
    fn known_ids(&mut self, ids: &[String]) {
        let _ = ids;
    }
    /// The MAVLink system id UXDuck sends as and takes replies for, from
    /// its settings: told before any link opens, and again when it changes.
    fn connection_order(&mut self, order: &[String]) {
        let _ = order;
    }
    /// A person's switch of one vehicle to its route on one link (S261).
    fn use_connection(&mut self, vehicle_id: &str, link_id: &str) {
        let _ = (vehicle_id, link_id);
    }
    fn gcs_system_id(&mut self, id: u8) {
        let _ = id;
    }
    /// Sends a vehicle the MAVLink 2 key it signs with from now on, or all
    /// zeros to stop (`SETUP_SIGNING`, ADR-0004 G5, G7), signed with its
    /// link's key as it is before this. A data plane that cannot sign sends
    /// nothing.
    fn setup_signing(&mut self, vehicle_id: &str, key: [u8; 32]) {
        let _ = (vehicle_id, key);
    }
    /// Whether someone is looking at where a vehicle's gimbals point: a
    /// Camera tab or the 3D map's Drone camera (S406). While one is, the
    /// gimbals say it ten times a second, and once a second otherwise.
    fn watch_gimbals(&mut self, vehicle_id: &str, watched: bool) {
        let _ = (vehicle_id, watched);
    }
    /// The gimbal a routed controller's inputs may turn while they go on
    /// asking (S407), in answer to the engine's `controller_gimbal_asked`:
    /// `None` when it may not any more, and the gimbal is told to stop.
    fn steer_gimbal(&mut self, controller_id: &str, gimbal: Option<GimbalRoute>) {
        let _ = (controller_id, gimbal);
    }
    /// Rumbles a controller (S419), where its platform can. A data plane
    /// that reads no controller that rumbles has none to rumble.
    fn rumble(&mut self, controller_id: &str, rumble: uxduck_core::domain::controller::Rumble) {
        let _ = (controller_id, rumble);
    }
}

/// The gimbal a controller's inputs turn (S407): its vehicle, its
/// manager's component and what the manager calls it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GimbalRoute {
    pub vehicle_id: String,
    pub component_id: u8,
    pub device_id: u8,
}

/// Where a claimed controller's sticks go, and how they are read.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlRoute {
    pub pilot_input_method: uxduck_core::domain::settings::PilotInputMethod,
    pub vehicle_id: String,
    pub mapping: uxduck_core::domain::controller::InputMapping,
    /// The vehicle's gripper buttons, when it has a usable gripper and takes
    /// `MANUAL_CONTROL` (S263): held gripper actions set these bits.
    pub gripper: Option<uxduck_core::domain::gripper::GripperWiring>,
}

/// A parameter or mission transfer for the data plane.
#[derive(Clone, Debug, PartialEq)]
pub enum TransferOrder {
    DownloadParameters {
        vehicle_id: String,
    },
    SetParameter {
        order_id: String,
        vehicle_id: String,
        name: String,
        value: f64,
        kind: uxduck_core::domain::parameter::ParamKind,
        /// Together with the others asked for now, as one file (S121).
        by_file: bool,
    },
    DownloadMission {
        vehicle_id: String,
    },
    UploadMission {
        order_id: String,
        vehicle_id: String,
        items: Vec<uxduck_core::domain::mission::MissionItem>,
    },
    /// A camera's definition file, read over MAVLink FTP (S411): `path` on
    /// the component `from`, or on the camera's own. Ends in
    /// `Engine::camera_definition_read`.
    CameraDefinition {
        vehicle_id: String,
        component_id: u8,
        from: Option<u8>,
        path: String,
    },
    /// The values of a camera's own settings (S411): all of them, or those
    /// named. Ends in `Engine::camera_settings_said`.
    CameraSettings {
        vehicle_id: String,
        component_id: u8,
        names: Option<Vec<String>>,
    },
    /// A fence (1) or rally points (2) down from the vehicle (S128), ending
    /// in `Engine::mission_part_downloaded`.
    DownloadMissionPart {
        vehicle_id: String,
        kind: u8,
    },
    /// A fence (1) or rally points (2) up to the vehicle (S128), ending in
    /// `Engine::mission_uploaded`.
    UploadMissionPart {
        order_id: String,
        vehicle_id: String,
        items: Vec<uxduck_core::domain::mission::MissionItem>,
        kind: u8,
    },
    /// A job on a vehicle's files over MAVLink FTP (S121), reported under
    /// `id` by `Engine::file_reported`.
    File {
        vehicle_id: String,
        id: String,
        op: FileOp,
    },
    /// Stops a file job, closing what it has open on the vehicle.
    CancelFile {
        vehicle_id: String,
        id: String,
    },
    /// Stops a parameter download or a mission transfer (S127).
    CancelTransfer {
        vehicle_id: String,
        kind: crate::transfers::ProgressKind,
    },
    /// Terrain answers for a block of a vehicle's grid (S118), sent at
    /// `pace`. Answers queued for the block stay only if `mask`, the
    /// vehicle's latest request, still asks for them.
    TerrainData {
        vehicle_id: String,
        block: uxduck_mavlink::terrain::Block,
        groups: Vec<uxduck_mavlink::terrain::Group>,
        mask: u64,
        pace: uxduck_mavlink::terrain::Pace,
    },
    /// Asks a vehicle for its own terrain height at a point (S119),
    /// reported through `Engine::terrain_checked`.
    TerrainCheck {
        vehicle_id: String,
        lat: i32,
        lon: i32,
    },
    /// Asks a vehicle's autopilot for the list of its logs, reported
    /// through `Engine::logs_listed`.
    ListLogs {
        vehicle_id: String,
    },
}

/// What a file job does (S121).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOp {
    List {
        path: String,
    },
    /// The file's bytes from `from` on.
    Read {
        path: String,
        from: u64,
    },
    Write {
        path: String,
        bytes: Vec<u8>,
    },
    /// Pieces written at their offsets, keeping the rest of the file
    /// (ADR-0051 A6).
    Patch {
        path: String,
        pieces: Vec<(u64, Vec<u8>)>,
    },
    Remove {
        path: String,
    },
    RemoveDir {
        path: String,
    },
    MakeDir {
        path: String,
    },
    Rename {
        from: String,
        to: String,
    },
}

/// A command for the data plane to carry out.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandOrder {
    pub receipt_id: String,
    pub vehicle_id: String,
    pub command: uxduck_core::domain::command::Command,
    pub force: bool,
}

/// No data plane: links stay `configured`. For tests.
#[derive(Debug, Default)]
pub struct NoLinks;

impl LinkPort for NoLinks {
    fn open(&mut self, _: &uxduck_core::domain::link::Link) {}
    fn close(&mut self, _: &str) {}
    fn command(&mut self, _: CommandOrder) {}
}

/// A vehicle as `mavlink/history` finds its messages: its ids (its own
/// first, then its earlier ones), the link it is on and its system id,
/// which pick its frames out of the link's tlogs.
#[derive(Clone, Copy, Debug)]
pub struct HistoryOf<'a> {
    pub vehicle_ids: &'a [String],
    pub link_id: &'a str,
    pub system_id: u8,
}

/// An autopilot log in this computer's logs as read once (S459): what it
/// covers and each arming it records, with what the Logbook shows of a
/// flight.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AutopilotLogRead {
    pub path: String,
    pub span: uxduck_contracts::dto::replay::LogSpan,
    /// As its heartbeats say it, such as `Quadrotor`.
    pub vehicle_type: Option<String>,
    /// A simulator's: it logged `SIM_` parameters.
    pub simulated: bool,
    pub armings: Vec<uxduck_mavlink::autopilot_log::Arming>,
}

/// The records a replay plays (ADR-0039 R10, R11).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayRead {
    /// A link's tlogs, the records stamped from `from_us` to `to_us`;
    /// `start` is the file and offset its flight began in, when the flight
    /// knows it. Earlier flights' files are found by the start times in
    /// their names.
    Link {
        link_id: String,
        from_us: u64,
        to_us: u64,
        start: Option<(String, u64)>,
    },
    /// The part of a link's tlog `file` (by name) up to `offset`, at most
    /// `bytes` of it, in whole records: what came before a flight, for its
    /// parameters (ADR-0050 L7).
    LinkBefore {
        link_id: String,
        file: String,
        offset: u64,
        bytes: u64,
    },
    /// The records of a link's tlog `file` (by name) stamped from `from_us`
    /// to `to_us`, in that file alone: a flight with its disarmed time
    /// (ADR-0050 L10), whose log ends where its file does.
    LinkFile {
        link_id: String,
        file: String,
        from_us: u64,
        to_us: u64,
    },
    /// The logs of one flight's connections as one (ADR-0039 R10,
    /// 2026-11-22), each read as itself, merged by
    /// [`uxduck_mavlink::tlog::merge`]: the first is the flight's own.
    /// One that has nothing of the flight adds nothing.
    Merged { reads: Vec<ReplayRead> },
    /// A tlog file, whole.
    File { path: String },
    /// A file in a `.uxflight` (ADR-0062), whole: its `telemetry.tlog`.
    Packed { path: String, entry: String },
    /// A copy of a vehicle's file made in Files (S121), as
    /// `<vehicle id>/<path on the vehicle>` under the copies' folder.
    VehicleFile { local: String },
}

/// What a host is asked to make of an attached picture (FB-248): a JPEG no
/// longer than `long_edge` on its longest side and no larger than
/// `max_bytes`, made smaller to fit, never larger than the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PictureOrder {
    /// The engine's key for the request waiting for it.
    pub key: String,
    /// The attachment's id.
    pub attachment: String,
    pub long_edge: u32,
    pub max_bytes: u64,
}

/// The JPEG a host made of an attached picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub source_width: u32,
    pub source_height: u32,
    pub width: u32,
    pub height: u32,
    /// The JPEG, base64: the host encodes it, so the engine's thread only
    /// moves it into the reply.
    pub jpeg_base64: String,
}

/// Work on a replay's log that a long log makes long (ADR-0039, long
/// logs): going through one to open it, or to read its values. It asks
/// nothing of the engine, so a host with threads does it off the engine's
/// ([`System::replay_work`]) and the engine goes on answering meanwhile.
pub struct ReplayWork(Box<dyn FnOnce() -> ReplayWorked + Send>);

impl ReplayWork {
    pub(crate) fn new(work: impl FnOnce() -> ReplayWorked + Send + 'static) -> Self {
        Self(Box::new(work))
    }

    /// Does the work: seconds for a long log.
    #[must_use]
    pub fn run(self) -> ReplayWorked {
        (self.0)()
    }
}

impl std::fmt::Debug for ReplayWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplayWork")
    }
}

/// Where an autopilot log to read or import is (S457).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LogSource {
    /// A file on this computer.
    Path(String),
    /// A file's bytes in base64, with its name, from a page that has no
    /// path to it.
    Bytes { name: String, data: String },
    /// A file a page uploaded (`attachment/*`), with its name, where the
    /// upload is kept on this computer. No original to move.
    Uploaded { name: String, path: String },
}

/// This computer's autopilot logs (S457), read and imported off the
/// engine's task, as a replay's log is ([`System::replay_work`]).
pub trait AutopilotLogs: Send + Sync {
    /// A log's name, size and what it covers, or why it could not be read.
    /// Copies nothing.
    fn inspect(&self, source: &LogSource) -> uxduck_contracts::dto::replay::InspectedLog;
    /// Copies logs into this computer's logs, each copy's size checked, and
    /// reads what each covers. Leaves the originals where they are.
    fn import(&self, sources: &[LogSource]) -> uxduck_contracts::dto::replay::LogsImportResult;
}

/// How work off the engine's task reads a replay's log (S460): written to
/// `out` a record at a time as it is read, so a long log is never held,
/// as a flight's `.uxflight` is written. The bytes written, or why none.
pub type LogReader = std::sync::Arc<
    dyn Fn(&ReplayRead, &mut dyn std::io::Write) -> Result<u64, String> + Send + Sync,
>;

/// What [`ReplayWork`] made, for [`crate::Engine::replay_worked`].
pub struct ReplayWorked(pub(crate) crate::replay::Worked);

impl std::fmt::Debug for ReplayWorked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ReplayWorked")
    }
}

/// Flights to write as `.uxflight` files (ADR-0062), for
/// [`System::offload`]: the host writes, reads back and tells the engine
/// how each went with [`crate::Engine::offload_progress`],
/// [`crate::Engine::offload_written`] and [`crate::Engine::offload_done`].
#[derive(Clone, Debug)]
pub struct OffloadJob {
    pub id: u64,
    /// The folder, writable: made when it is a disk's `UXDuck Flights`.
    pub folder: String,
    /// Adds the folder as a Log folder first, with all its subfolders
    /// (true) or not, as it is not one yet.
    pub add_folder: Option<bool>,
    pub flights: Vec<OffloadFlight>,
}

/// One flight of an [`OffloadJob`].
#[derive(Clone, Debug)]
pub struct OffloadFlight {
    /// As it is kept, for `flight.json`: without its copies.
    pub flight: uxduck_core::domain::flight::Flight,
    /// The file's name before `.uxflight`: the host adds " 2", " 3" when
    /// it is taken.
    pub stem: String,
    /// Its telemetry, as its replay plays it. None when this computer has
    /// none of it.
    pub telemetry: Option<ReplayRead>,
    pub videos: Vec<OffloadVideo>,
    /// This flight's file already in the folder, from an earlier Copy: read
    /// back and kept rather than written again, when it holds every file
    /// this one would.
    pub reuse: Option<String>,
}

/// A recording to put in a `.uxflight`.
#[derive(Clone, Debug)]
pub struct OffloadVideo {
    pub recording: uxduck_core::domain::video::VideoRecording,
    /// Its names in the file: the original and the copy every player plays
    /// (the same for an MP4).
    pub entry: String,
    pub playable: String,
    pub from: VideoAt,
}

/// Where a recording's bytes are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoAt {
    /// UXDuck's own, by its file in the media folder.
    Media { file: String },
    /// Added from elsewhere (ADR-0039 R8), where it is.
    Added { path: String },
    /// In another `.uxflight`.
    Packed(uxduck_core::domain::video::PackedVideo),
}

/// Where Move or copy writes (ADR-0062), as the host finds it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OffloadTarget {
    /// The folder the files go in: an added Log folder, a disk's
    /// `UXDuck Flights`, or the folder given.
    pub folder: String,
    pub free_bytes: Option<u64>,
    /// It is a Log folder already.
    pub log_folder: bool,
    /// A disk's own folder, looked through with all its subfolders once
    /// added.
    pub deep: bool,
    /// The `.uxflight` files in it now, by name in lower case, so the names
    /// a check shows are the names written, on a disk that tells case apart
    /// or one that does not.
    pub names: std::collections::BTreeSet<String>,
    /// The largest file its disk keeps, 4 GB less a byte on FAT32, and the
    /// format that bounds it. None when it has no such bound or it cannot
    /// be read.
    pub max_file: Option<(u64, String)>,
}

/// A `.uxflight`'s `flight.json` as the host reads it (ADR-0062).
#[derive(Clone, Debug)]
pub struct FlightFile {
    pub flight: uxduck_core::domain::flight::Flight,
    /// Each recording, with where it is in the file.
    pub recordings: Vec<(
        uxduck_core::domain::video::VideoRecording,
        uxduck_core::domain::video::PackedVideo,
    )>,
    /// The file has a `telemetry.tlog`.
    pub telemetry: bool,
}

/// What only the host can answer: binding ports, its own addresses, serial
/// devices, keeping the machine awake (ADR-0004 port ownership, wake lock).
/// A video file as `System::probe_video` reads it (ADR-0039 R8), times
/// in Unix microseconds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoProbe {
    /// The file's own creation time.
    pub created_us: Option<u64>,
    pub duration_us: Option<u64>,
    /// Its first picture's moment by its MISB ST 0601 time stamps.
    pub klv_start_us: Option<u64>,
    /// "H.264", "HEVC", "MPEG-2"…
    pub codec: Option<String>,
    pub bytes: u64,
}

/// One of a link's telemetry recordings (S348): a tlog the link wrote from
/// `start_us` until its next one began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkLog {
    pub name: String,
    pub start_us: u64,
    pub bytes: u64,
}

pub trait System: Send {
    fn replay_available(&self, what: &ReplayRead) -> Option<bool> {
        let _ = what;
        None
    }

    /// The bytes of a replay's tlog records, whole records only.
    ///
    /// # Errors
    /// Why there are none: no flight logs on this host, or the file could
    /// not be read.
    fn replay_read(&mut self, what: &ReplayRead) -> Result<Vec<u8>, String> {
        let _ = what;
        Err("Flight logs are kept by UXDuck Desktop. Open a tlog file instead.".into())
    }
    /// When the host's log of a link last heard from it, if it knows: a
    /// flight left open when the host stopped (a page closed) ends there.
    fn link_last_heard_us(&self, link_id: &str) -> Option<u64> {
        let _ = link_id;
        None
    }
    /// A replay began or stopped playing: the host runs the replay's clock
    /// (`Engine::replay_tick`) while one plays, and nothing when none does.
    fn replay_clock(&mut self, running: bool) {
        let _ = running;
    }
    /// Work on a replay's log (ADR-0039, long logs). A host with threads
    /// runs it off the engine's and returns None, then gives what it made
    /// to `Engine::replay_worked` on the engine's. One without does it
    /// here and returns it, and the engine waits as it always did.
    fn replay_work(&mut self, work: ReplayWork) -> Option<ReplayWorked> {
        Some(work.run())
    }
    /// How [`ReplayWork`] reads a flight's logs off the engine's task
    /// (S460). None where the engine reads them with `replay_read` on its
    /// own, as UXDuck Web and the engine's tests do.
    fn log_reader(&self) -> Option<LogReader> {
        None
    }
    /// Whether a file is there now, such as a `.uxflight` on a disk that
    /// may be unplugged (ADR-0062). None when this host cannot tell.
    fn file_present(&self, path: &str) -> Option<bool> {
        let _ = path;
        None
    }
    /// What a flight's telemetry takes in its `.uxflight`, at least and at
    /// most, measured without reading it (ADR-0062). None when this host
    /// cannot tell.
    fn telemetry_bytes(&self, read: &ReplayRead) -> Option<(u64, u64)> {
        let _ = read;
        None
    }
    /// Where Move or copy writes for `folder` (ADR-0062): a Log folder, a
    /// disk (its `UXDuck Flights` folder) or any folder, checked to be
    /// there and writable.
    ///
    /// # Errors
    /// What a person reads: it is not there, or cannot be written.
    fn offload_target(&self, folder: &str) -> Result<OffloadTarget, String> {
        let _ = folder;
        Err("Moving flights to a disk needs UXDuck Desktop.".into())
    }
    /// Writes flights as `.uxflight` files off the engine's task (ADR-0062)
    /// and tells the engine how each went.
    ///
    /// # Errors
    /// The host cannot write files.
    fn offload(&mut self, job: OffloadJob) -> Result<(), String> {
        let _ = job;
        Err("Moving flights to a disk needs UXDuck Desktop.".into())
    }
    /// Reads a `.uxflight`'s `flight.json` (ADR-0062).
    ///
    /// # Errors
    /// What a person reads: it cannot be read or is not a `.uxflight`.
    fn flight_file(&mut self, path: &str) -> Result<FlightFile, String> {
        let _ = path;
        Err("Opening a .uxflight needs UXDuck Desktop.".into())
    }
    /// What a video file says of itself (ADR-0039 R8), and its playable
    /// copy started when it needs one. UXDuck Desktop only.
    ///
    /// # Errors
    /// What a person reads: the file cannot be read or played, and why.
    fn probe_video(&mut self, path: &str) -> Result<VideoProbe, String> {
        let _ = path;
        Err("Adding a video needs UXDuck Desktop.".into())
    }
    /// Writes the next of a file attached to a chat message (S246) at
    /// `offset`, the bytes written so far.
    ///
    /// # Errors
    /// What a person reads: it could not be kept, and why.
    fn attachment_write(
        &mut self,
        id: &str,
        name: &str,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), String> {
        let _ = (id, name, offset, bytes);
        Err("Attaching files needs UXDuck Desktop.".into())
    }
    /// An attached file is whole and kept from now on, as `name`; or,
    /// with `keep` false, what came of it is removed.
    ///
    /// # Errors
    /// What a person reads: it could not be kept, and why.
    fn attachment_finish(&mut self, id: &str, name: &str, keep: bool) -> Result<(), String> {
        let _ = (id, name, keep);
        Err("Attaching files needs UXDuck Desktop.".into())
    }
    /// Up to `len` of an attached file's bytes from `offset`.
    ///
    /// # Errors
    /// What a person reads: it is gone or could not be read.
    fn attachment_read(&mut self, id: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let _ = (id, offset, len);
        Err("Attached files are kept by UXDuck Desktop.".into())
    }
    /// Makes the JPEG the AI model is shown of an attached PNG, JPEG or WebP
    /// picture (FB-248), off the engine's thread, and gives what came of it
    /// to `Engine::attachment_pictured`.
    ///
    /// # Errors
    /// What a person reads: this host doesn't make them.
    fn attachment_picture(&mut self, order: PictureOrder) -> Result<(), String> {
        let _ = order;
        Err("Showing an attached picture to the AI model needs UXDuck Desktop for now.".into())
    }
    /// Where an attached file is on this computer, for what reads files by
    /// their path, such as a video kept with a flight.
    ///
    /// # Errors
    /// What a person reads: this host keeps no files on a disk.
    fn attachment_path(&self, id: &str) -> Result<String, String> {
        let _ = id;
        Err("Adding a video needs UXDuck Desktop.".into())
    }
    /// Keeps a vehicle's own 3D model (ADR-0035 M5), checked, under
    /// `file`, its SHA-256. Keeping one already kept changes nothing.
    ///
    /// # Errors
    /// What a person reads: it could not be kept, and why.
    fn own_model_keep(&mut self, file: &str, bytes: &[u8]) -> Result<(), String> {
        let _ = (file, bytes);
        Err("Keeping a model of your own needs UXDuck Desktop.".into())
    }
    /// Up to `len` of a kept model's bytes from `offset`.
    ///
    /// # Errors
    /// What a person reads: it is gone or could not be read.
    fn own_model_read(&mut self, file: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let _ = (file, offset, len);
        Err("Models of your own are kept by UXDuck Desktop.".into())
    }
    /// Forgets a kept model that no vehicle is drawn with any more.
    ///
    /// # Errors
    /// What a person reads: it could not be removed.
    fn own_model_remove(&mut self, file: &str) -> Result<(), String> {
        let _ = file;
        Ok(())
    }
    /// This computer's own copy of a camera's definition file (S411), kept
    /// under `key` when it was last fetched with this version. None when
    /// there is none, or on a host that keeps none.
    fn camera_definition_kept(&mut self, key: &str, version: u16) -> Option<Vec<u8>> {
        let _ = (key, version);
        None
    }
    /// Keeps a camera's definition file as it was fetched, in place of any
    /// other version kept under `key`. A host that cannot says so in its
    /// own log: the file is then fetched again next time.
    fn camera_definition_keep(&mut self, key: &str, version: u16, bytes: &[u8]) {
        let _ = (key, version, bytes);
    }
    /// Fetches a camera's definition file from an `http` or `https`
    /// address a person agreed to, off the engine's thread, and gives what
    /// came of it to `Engine::camera_definition_fetched`.
    ///
    /// # Errors
    /// What a person reads: this host does not fetch from addresses.
    fn camera_definition_fetch(&mut self, camera_id: &str, uri: &str) -> Result<(), String> {
        let _ = (camera_id, uri);
        Err("Fetching a camera's definition file from an address needs UXDuck Desktop.".into())
    }
    /// Keeps a log opened from elsewhere for the account, under a flight's
    /// id (ADR-0039 R11): sent as that flight's log is. UXDuck Desktop only.
    ///
    /// # Errors
    /// Why not, in words.
    fn keep_log(&mut self, recording: &str, bytes: &[u8]) -> Result<(), String> {
        let _ = (recording, bytes);
        Err("Saving a log to your account needs UXDuck Desktop.".into())
    }
    /// Flights in other ground stations' tlogs on this computer (S215),
    /// as last looked for; a look starts when the last is a minute old.
    /// Each folder says what could not be read in it, a page at a time.
    ///
    /// # Errors
    /// Why not, in words: no such folders here.
    fn found_flights(
        &mut self,
        params: &uxduck_contracts::dto::replay::FoundFlightsParams,
    ) -> Result<uxduck_contracts::dto::replay::FoundFlightsResult, String> {
        let _ = params;
        Err("Flights from other apps are found by UXDuck Desktop.".into())
    }
    /// Shows a Log folder, by its id, in the computer's file manager: what
    /// was shown.
    ///
    /// # Errors
    /// Why not, in words.
    fn reveal_flight_folder(&mut self, id: &str) -> Result<String, String> {
        let _ = id;
        Err("Flights from other apps are found by UXDuck Desktop.".into())
    }
    /// A folder looked in or not, added or removed (S215).
    ///
    /// # Errors
    /// Why not, in words.
    fn flight_folder(
        &mut self,
        params: &uxduck_contracts::dto::replay::FlightFolderParams,
    ) -> Result<uxduck_contracts::dto::replay::FoundFlightsResult, String> {
        let _ = params;
        Err("Flights from other apps are found by UXDuck Desktop.".into())
    }
    /// Vehicles' SD cards plugged in and the logs copied off them (S212).
    ///
    /// # Errors
    /// Why not, in words: no files are kept here.
    fn log_cards(&mut self) -> Result<uxduck_contracts::dto::replay::LogCardsResult, String> {
        Err("SD cards are read by UXDuck Desktop.".into())
    }
    /// Starts copying a card's logs into this computer's logs.
    ///
    /// # Errors
    /// Why it could not start.
    fn copy_card_logs(&mut self, card: &str) -> Result<(), String> {
        let _ = card;
        Err("SD cards are read by UXDuck Desktop.".into())
    }
    /// The logs copied off cards, newest first, each with what it covers
    /// once read (S426), for `flight/list` to match to its flights. Never
    /// reads a log: one not read yet has no span.
    fn copied_logs(&self) -> Vec<uxduck_contracts::dto::replay::CopiedLog> {
        Vec::new()
    }
    /// This computer's autopilot logs to read and import (S457). None where
    /// no logs are kept, such as UXDuck in a browser.
    fn autopilot_logs(&self) -> Option<std::sync::Arc<dyn AutopilotLogs>> {
        None
    }
    /// The copied logs read so far, each with the armings it records
    /// (S459), for the Logbook's entries from a log alone. Never reads a
    /// log: one not read yet is left out until it is.
    fn autopilot_log_reads(&self) -> Vec<AutopilotLogRead> {
        Vec::new()
    }
    /// The tlog a link is writing and where its next record goes, for a
    /// flight beginning now (ADR-0039 R10). None where no tlogs are kept.
    fn tlog_position(&self, link_id: &str) -> Option<(String, u64)> {
        let _ = link_id;
        None
    }
    /// A link's telemetry recordings on this host, oldest first (S348).
    /// None where they are not files a flight's delete can free.
    fn link_logs(&self, link_id: &str) -> Vec<LinkLog> {
        let _ = link_id;
        Vec::new()
    }
    /// Deletes one of a link's recordings by its name (S348).
    ///
    /// # Errors
    /// Why it is still there, in words.
    fn remove_link_log(&mut self, link_id: &str, name: &str) -> Result<(), String> {
        let _ = (link_id, name);
        Err("This host keeps no telemetry files.".into())
    }
    /// On-demand Core and owned simulation usage; unsupported browser hosts return none.
    fn process_usage(&self) -> Option<uxduck_contracts::dto::settings::CoreProcessUsage> {
        None
    }

    fn transport_diagnostics(
        &self,
        link: &str,
    ) -> Option<uxduck_contracts::dto::diagnostics::TransportDiagnostics> {
        let _ = link;
        None
    }

    fn last_router_incident(
        &self,
        link: &str,
    ) -> Option<uxduck_contracts::dto::diagnostics::RouterEvent> {
        let _ = link;
        None
    }
    /// Exact wire packet queries.
    /// # Errors
    /// Invalid queries, unavailable capture, or unreadable recordings.
    /// `gcs_system_id` is the system id UXDuck sends as: its own frames,
    /// which a link's tlog holds too (ADR-0050 L1), are not received ones.
    fn packet_history(
        &self,
        link_id: &str,
        system_id: Option<u8>,
        gcs_system_id: u8,
        params: &uxduck_contracts::dto::inspect::MavlinkHistoryParams,
        now_us: u64,
    ) -> Result<
        uxduck_contracts::dto::inspect::MavlinkHistoryResult,
        uxduck_contracts::errors::ApiError,
    > {
        let _ = (link_id, system_id, gcs_system_id, params, now_us);
        Err(uxduck_contracts::errors::ApiError::new(
            uxduck_contracts::errors::ErrorKind::InvalidValue,
            "Packet queries by link/time require UXDuck installed on a computer.",
        ))
    }
    /// Recent routing decisions and preserved loop evidence.
    /// # Errors
    /// Invalid or expired cursors and invalid bounds.
    fn router_events(
        &self,
        params: &uxduck_contracts::dto::diagnostics::RouterEventsParams,
        now_us: u64,
    ) -> Result<
        uxduck_contracts::dto::diagnostics::RouterEventsResult,
        uxduck_contracts::errors::ApiError,
    > {
        let (from, to) = crate::diagnostics::window(params.from_us, params.to_us, now_us)?;
        Ok(uxduck_contracts::dto::diagnostics::RouterEventsResult {
            events: Vec::new(),
            older: None,
            coverage: uxduck_contracts::dto::diagnostics::DiagnosticCoverage {
                requested_from_us: from,
                requested_to_us: to,
                source: "unavailable".into(),
                notes: vec!["This host does not capture router evidence.".into()],
                ..Default::default()
            },
        })
    }
    /// Visible local socket ownership.
    /// # Errors
    /// Invalid endpoints or inspection failures.
    fn socket_inspect(
        &self,
        params: &uxduck_contracts::dto::diagnostics::SocketInspectParams,
    ) -> Result<
        uxduck_contracts::dto::diagnostics::SocketInspectResult,
        uxduck_contracts::errors::ApiError,
    > {
        Ok(uxduck_contracts::dto::diagnostics::SocketInspectResult {
            protocol: params.protocol,
            port: params.port,
            owners: Vec::new(),
            available: false,
            complete: false,
            notes: vec!["Local socket inspection requires UXDuck installed on a computer.".into()],
        })
    }
    /// Bounded and redacted current-daemon log records.
    /// # Errors
    /// Invalid cursors, invalid bounds, or unavailable log capture.
    fn daemon_logs(
        &self,
        params: &uxduck_contracts::dto::diagnostics::DaemonLogsParams,
        now_us: u64,
    ) -> Result<
        uxduck_contracts::dto::diagnostics::DaemonLogsResult,
        uxduck_contracts::errors::ApiError,
    > {
        let _ = (params, now_us);
        Err(uxduck_contracts::errors::ApiError::new(
            uxduck_contracts::errors::ErrorKind::InvalidValue,
            "Daemon log queries require UXDuck installed on a computer.",
        ))
    }
    /// Whether a UDP listener could bind here now. `Err` says why in the
    /// words a link opening there would, naming the owner when the platform
    /// says, such as "UDP port 14550 is in use by `MissionPlanner` (pid 812)".
    ///
    /// # Errors
    /// When the port is taken or the address is not usable.
    fn check_udp_bind(
        &self,
        host: &str,
        port: u16,
    ) -> Result<(), uxduck_core::domain::link_failure::BindRefused>;
    /// Opens UXDuck at login, or stops it, where the system lists such
    /// things (S108, ADR-0025 D5), and says what the system has now.
    ///
    /// # Errors
    /// Why it could not, in words.
    fn start_at_login(
        &mut self,
        on: bool,
    ) -> Result<uxduck_contracts::dto::settings::LoginItem, String> {
        let _ = on;
        Err("Opening at login needs UXDuck installed on a computer.".into())
    }
    /// Whether this address is one of this machine's own.
    fn is_local_address(&self, host: &str) -> bool;
    fn serial_ports(&self) -> Vec<SerialPortInfo>;
    /// The device a serial path names, its file-system links followed:
    /// Linux's `/dev/serial/by-id/…` is `/dev/ttyACM0`. With no file
    /// system to ask, the path as given.
    fn serial_device(&self, device: &str) -> String {
        device.to_owned()
    }
    /// Holds or releases the system wake lock.
    fn wake_lock(&mut self, hold: bool);
    /// The operating system's mode that trades speed for battery, while it
    /// is on: it slows UXDuck and no wake lock lifts it (FB-254).
    fn power_saving(&self) -> Option<PowerSaving> {
        None
    }
    /// Keeps the display on, or lets it sleep again, while a vehicle is
    /// armed, so the screen does not dim or lock in flight.
    fn display_awake(&mut self, _hold: bool) {}
    /// How often each task has woken since `since_us`, by name (S24).
    fn wakeups(&self) -> (u64, Vec<(String, u64)>) {
        (0, Vec::new())
    }
    /// Every plugged-in controller's raw input, for `controller/inputs`.
    /// Nothing by default: a host that reads no gamepads.
    fn controller_inputs(&self) -> uxduck_contracts::dto::controller::ControllerInputsResult {
        uxduck_contracts::dto::controller::ControllerInputsResult::default()
    }
    /// The latest message of each MAVLink type heard from a vehicle and
    /// sent to it, from each sender `from` matches, for the inspector, under
    /// its id and its earlier ones (`vehicle_ids`, its id first), from the root's
    /// [`crate::mavlink_inspect::Inspector`]. Nothing, undecoded, by
    /// default: a host that keeps no such table.
    fn mavlink_inspect(
        &self,
        vehicle_ids: &[String],
        from: crate::mavlink_inspect::Sender,
    ) -> uxduck_contracts::dto::inspect::MavlinkInspectResult {
        let _ = (vehicle_ids, from);
        uxduck_contracts::dto::inspect::MavlinkInspectResult::default()
    }
    /// Latest received vehicle heartbeat under its lasting or earlier ids.
    /// Kept live by the host, without journaling every unchanged heartbeat.
    /// None when this host does not keep a MAVLink inspector.
    fn vehicle_heartbeat_us(&self, vehicle_ids: &[String]) -> Option<u64> {
        let _ = vehicle_ids;
        None
    }
    /// Earlier messages of one type, newest first, for the inspector's
    /// `mavlink/history`: from the vehicle's tlogs for what it sent where
    /// the host writes them, else from the root's
    /// [`crate::mavlink_inspect::Inspector`]. An empty page by default.
    ///
    /// # Errors
    /// When `params.before` is not a cursor this host wrote.
    fn mavlink_history(
        &self,
        vehicle: &HistoryOf<'_>,
        params: &uxduck_contracts::dto::inspect::MavlinkHistoryParams,
    ) -> Result<
        uxduck_contracts::dto::inspect::MavlinkHistoryResult,
        uxduck_contracts::errors::ApiError,
    > {
        let _ = (vehicle, params);
        Ok(uxduck_contracts::dto::inspect::MavlinkHistoryResult::default())
    }
    /// Disk space by category, and what is free (ADR-0007).
    fn storage(&self) -> StorageReport {
        StorageReport::default()
    }
    /// Deletes a category's files last written before `cutoff_us`, except
    /// any in use.
    fn delete_older_than(
        &mut self,
        category: uxduck_core::domain::settings::StorageCategory,
        cutoff_us: u64,
    ) -> Deleted {
        let _ = (category, cutoff_us);
        Deleted::default()
    }
    /// Removes the oldest stopped simulator logs until total log usage is
    /// within the budget, keeping active logs even when they exceed it.
    fn limit_simulator_logs(&mut self, max_bytes: u64) -> Deleted {
        let _ = max_bytes;
        Deleted::default()
    }
    /// Per-simulation log sizes. Native hosts protect active processes.
    /// # Errors
    /// When the host cannot read the log directories.
    fn simulator_logs(
        &self,
    ) -> Result<Vec<uxduck_contracts::dto::settings::SimulatorLogUsage>, String> {
        Ok(Vec::new())
    }
    /// Shows the data folder in the computer's file manager (S150), or
    /// where a category keeps its files: what was shown.
    /// # Errors
    /// When there is no file manager to open, or nothing to show.
    fn reveal_storage(
        &mut self,
        category: Option<uxduck_core::domain::settings::StorageCategory>,
    ) -> Result<String, String> {
        let _ = category;
        Err("This UXDuck keeps no files to show.".into())
    }
    /// Clears stopped simulations' logs, preserving builds and working state.
    /// # Errors
    /// When unsupported or any log could not be deleted.
    fn clear_simulator_logs(&mut self) -> Result<(), String> {
        Err("Simulator log cleanup is not available on this host.".into())
    }
    /// Whether a SITL instance's ports can be opened on this computer now
    /// (S71): another UXDuck's simulator, or another ground station's,
    /// may hold them. A host that answers yes claims the instance, so
    /// another UXDuck starting a simulator at the same time skips it. Free
    /// by default.
    fn sim_instance_free(&self, instance: u8) -> bool {
        let _ = instance;
        true
    }
    /// Whether this host has the build a new simulator link would start,
    /// so a start without one is refused before its link is added. Yes by
    /// default: a host that runs no builds of its own.
    ///
    /// # Errors
    /// What is missing and how to get it.
    fn sim_build_ready(&self, kind: &uxduck_core::domain::link::LinkKind) -> Result<(), String> {
        let _ = kind;
        Ok(())
    }
    /// The processors this computer has, for the simulations recommended
    /// at once (S293). Unknown by default, as in a browser.
    fn processors(&self) -> Option<usize> {
        None
    }
    /// The SITL builds this host can run, probed (S17). None by default.
    fn sim_binaries(&self) -> Vec<uxduck_contracts::dto::sim::SimBinary> {
        Vec::new()
    }
    /// Runs a selected native executable to inspect its frame table.
    /// # Errors
    /// When the host cannot inspect it or its supplied table is invalid.
    fn sim_frames(
        &self,
        _params: &uxduck_contracts::dto::sim::SimFramesParams,
    ) -> Result<uxduck_contracts::dto::sim::SimFramesResult, String> {
        Err("This UXDuck cannot read frames from a custom executable.".into())
    }
    /// What one of a person's own simulator builds says of itself, read
    /// from the file without running it (S421).
    ///
    /// # Errors
    /// When this host has no own builds or cannot read the file.
    fn sim_inspect(
        &self,
        path: &str,
    ) -> Result<uxduck_contracts::dto::sim::SimInspectResult, String> {
        let _ = path;
        Err(
            "This UXDuck cannot read your own simulator builds. Use UXDuck Desktop for them."
                .into(),
        )
    }

    /// Whether a physics model file of a person's own can be read and is a
    /// JSON object, as a simulation starting with it reads it.
    ///
    /// # Errors
    /// When this host has no own simulators, or cannot read the file or it
    /// is not a JSON object.
    fn sim_inspect_model(
        &self,
        path: &str,
    ) -> Result<uxduck_contracts::dto::sim::SimInspectModelResult, String> {
        let _ = path;
        Err("This UXDuck cannot read your own physics models. Use UXDuck Desktop for them.".into())
    }

    /// Which ArduPilot program a selected native executable is, read from
    /// its file without running it.
    /// # Errors
    /// When the host cannot read it.
    fn sim_own_build(
        &self,
        _params: &uxduck_contracts::dto::sim::SimOwnBuildParams,
    ) -> Result<uxduck_contracts::dto::sim::SimOwnBuildResult, String> {
        Err("This UXDuck cannot read a custom executable.".into())
    }
    /// The simulator catalogue for this platform as last fetched, fetching
    /// it again first when `refresh` (S18). None by default.
    fn sim_catalogue(&mut self, refresh: bool) -> uxduck_contracts::dto::sim::SimCatalogueResult {
        let _ = refresh;
        uxduck_contracts::dto::sim::SimCatalogueResult {
            state: "failed".into(),
            detail: Some("this UXDuck has no simulator catalogue".into()),
            builds: Vec::new(),
        }
    }
    /// Where the desktop app stands (S110, ADR-0025 D6), asking the
    /// release channel the first time and again when `refresh`. `chosen`
    /// is left for the engine to fill in.
    fn desktop_app(&mut self, refresh: bool) -> uxduck_contracts::dto::app::DesktopAppStatus {
        let _ = refresh;
        uxduck_contracts::dto::app::DesktopAppStatus {
            state: uxduck_contracts::dto::app::DesktopAppState::Unavailable,
            chosen: false,
            version: None,
            size: None,
            unpacked_size: None,
            received: None,
            installed_version: None,
            detail: Some("This UXDuck has no desktop app.".into()),
        }
    }
    /// Starts downloading the desktop app; `desktop_app` shows how it goes.
    ///
    /// # Errors
    /// When none is offered here, or one is already downloading.
    fn desktop_app_download(&mut self) -> Result<(), String> {
        Err("This UXDuck has no desktop app.".into())
    }
    /// Deletes the desktop app.
    ///
    /// # Errors
    /// When it cannot be deleted.
    fn desktop_app_remove(&mut self) -> Result<(), String> {
        Err("This UXDuck has no desktop app.".into())
    }
    /// The installed desktop app's executable, checked (its code signature
    /// on macOS), for `shell_path`.
    ///
    /// # Errors
    /// When none is installed, or it fails its checks.
    fn desktop_app_path(&mut self) -> Result<String, String> {
        Err("This UXDuck has no desktop app.".into())
    }
    /// Starts the desktop app at `path` with these arguments, as UXDuck's
    /// own child, after checking it again. A running one takes the
    /// arguments and comes forward.
    ///
    /// # Errors
    /// When it fails its checks or does not start.
    fn desktop_app_open(&mut self, path: &str, args: &[String]) -> Result<(), String> {
        let _ = (path, args);
        Err("This UXDuck has no desktop app.".into())
    }
    /// Starts the installed desktop app, as `desktop_app_open` does. A host
    /// that checks it there need not check it in finding it too.
    ///
    /// # Errors
    /// When none is installed, it fails its checks or does not start.
    fn desktop_app_launch(&mut self, args: &[String]) -> Result<(), String> {
        let path = self.desktop_app_path()?;
        self.desktop_app_open(&path, args)
    }
    /// Starts downloading a catalogue build; `sim_catalogue` shows how it goes.
    ///
    /// # Errors
    /// When there is no such build, or it cannot start.
    fn sim_download(&mut self, id: &str) -> Result<(), String> {
        Err(format!("no catalogue build {id} here"))
    }
    /// Deletes an installed catalogue build.
    ///
    /// # Errors
    /// When it is not installed, or cannot be deleted.
    fn sim_delete(&mut self, id: &str) -> Result<(), String> {
        Err(format!("no catalogue build {id} installed"))
    }
    /// Lets one window open the socket it draws simulated cameras'
    /// pictures on (S408), with this token, within 30 s.
    ///
    /// # Errors
    /// When this host sends no simulated camera's picture.
    fn sim_pictures(&mut self, token: &str) -> Result<(), String> {
        let _ = token;
        Err("Simulated cameras' pictures need UXDuck Desktop.".into())
    }
}

/// What the host found on disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageReport {
    pub data_dir: String,
    /// Bytes and files per category.
    pub categories: Vec<(uxduck_core::domain::settings::StorageCategory, u64, u32)>,
    /// Where each category keeps its files, as absolute paths.
    pub places: Vec<(uxduck_core::domain::settings::StorageCategory, Vec<String>)>,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Deleted {
    pub files: u32,
    pub bytes: u64,
    /// The simulations whose logs went, by id.
    pub simulations: std::collections::BTreeSet<String>,
}

/// An operating system's power-saving mode (FB-254).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerSaving {
    /// macOS Low Power Mode.
    LowPowerMode,
    /// Windows energy saver, battery saver before Windows 11 24H2.
    EnergySaver,
    /// power-profiles-daemon's Power Saver profile on Linux.
    PowerSaver,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SerialPortInfo {
    pub device: String,
    pub usb: Option<uxduck_core::domain::link::UsbId>,
    pub description: Option<String>,
}

/// A host with nothing to report: every bind works, only loopback and the
/// unspecified address are local, and only the serial ports given. For tests.
#[derive(Debug, Default)]
pub struct NoSystem {
    pub wake_lock: bool,
    pub display_awake: bool,
    /// What `controller_inputs` answers.
    pub controller_inputs: uxduck_contracts::dto::controller::ControllerInputsResult,
    /// What `serial_ports` answers.
    pub serial_ports: Vec<SerialPortInfo>,
    /// Serial paths that link to a device, and the device: what
    /// `serial_device` follows.
    pub serial_links: Vec<(String, String)>,
}

impl System for NoSystem {
    fn check_udp_bind(
        &self,
        _: &str,
        _: u16,
    ) -> Result<(), uxduck_core::domain::link_failure::BindRefused> {
        Ok(())
    }
    fn is_local_address(&self, host: &str) -> bool {
        host.parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
            || host == "localhost"
    }
    fn serial_ports(&self) -> Vec<SerialPortInfo> {
        self.serial_ports.clone()
    }
    fn serial_device(&self, device: &str) -> String {
        self.serial_links
            .iter()
            .find(|(path, _)| path == device)
            .map_or_else(|| device.to_owned(), |(_, to)| to.clone())
    }
    fn wake_lock(&mut self, hold: bool) {
        self.wake_lock = hold;
    }
    fn display_awake(&mut self, hold: bool) {
        self.display_awake = hold;
    }
    fn controller_inputs(&self) -> uxduck_contracts::dto::controller::ControllerInputsResult {
        self.controller_inputs.clone()
    }
}

/// A plugin for the host to run (ADR-0006).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginLoad {
    pub id: String,
    /// The module's path, as the host resolves it; for a script, the
    /// script's path, which the host runs in its script host.
    pub module: String,
    pub script: bool,
    /// What it receives, at each level and cadence (X1).
    pub subscribe: uxduck_contracts::dto::plugin::Subscriptions,
    /// Its vendor's dialect file's path, registered while it runs (S60).
    pub dialect: Option<String>,
    /// The hosts it may fetch from (S170).
    pub hosts: Vec<String>,
}

/// A MAVLink message by name for a vehicle, from a plugin (ADR-0006 X4):
/// the data plane encodes it and sends it as the ground station.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageOrder {
    pub vehicle_id: String,
    pub name: String,
    pub fields: serde_json::Map<String, serde_json::Value>,
    /// Who asked, for the log when it cannot be sent.
    pub plugin_id: String,
}

/// Where plugins run: outside the engine, on threads of their own. The
/// host reports back through `Engine::plugin_described`,
/// `Engine::plugin_effects` and `Engine::plugin_failed`.
pub trait PluginPort: Send {
    /// Reads and checks a plugin directory's manifest.
    ///
    /// # Errors
    /// When there is no readable, valid `plugin.json`, or no module.
    fn inspect(&self, path: &str) -> Result<uxduck_contracts::dto::plugin::PluginManifest, String>;
    fn load(&mut self, plugin: PluginLoad);
    fn unload(&mut self, id: &str);
    fn command(&mut self, id: &str, call: uxduck_contracts::dto::plugin::CommandCall);
    /// Writes an agent's draft into the drafts folder (X12) and checks it
    /// as `inspect` would.
    ///
    /// # Errors
    /// When it cannot be written, or does not check.
    fn draft(
        &mut self,
        order: DraftOrder,
    ) -> Result<uxduck_contracts::dto::plugin::PluginDraft, String> {
        let _ = order;
        Err("plugins are not available here".into())
    }
    /// Every draft, newest first.
    fn drafts(&self) -> Vec<uxduck_contracts::dto::plugin::PluginDraft> {
        Vec::new()
    }
    /// Runs a draft in the harness, off the engine's thread; the host
    /// answers through `Engine::plugin_tested`. False when it cannot.
    fn test(&mut self, order: TestOrder) -> bool {
        let _ = order;
        false
    }
    /// The folders of the plugins shipped with UXDuck (S104), written out
    /// by the host from its own copy; none where plugins do not run.
    fn included(&self) -> Vec<String> {
        Vec::new()
    }
}

/// An agent's draft, and who wrote it where.
#[derive(Clone, Debug, PartialEq)]
pub struct DraftOrder {
    pub params: uxduck_contracts::dto::plugin::PluginDraftParams,
    pub written_by: uxduck_contracts::dto::plugin::WrittenBy,
}

/// A draft's test run, and the request it answers.
#[derive(Clone, Debug, PartialEq)]
pub struct TestOrder {
    pub connection: crate::ConnectionId,
    pub request_id: serde_json::Value,
    /// The draft's folder.
    pub path: String,
    /// The vehicle whose last minutes it runs against.
    pub flight: Option<crate::feedback::FlightRef>,
    pub command: Option<String>,
    pub params: Option<serde_json::Value>,
}

/// No plugin host: nothing installs. For tests and the browser.
#[derive(Debug, Default)]
pub struct NoPlugins;

impl PluginPort for NoPlugins {
    fn inspect(&self, _: &str) -> Result<uxduck_contracts::dto::plugin::PluginManifest, String> {
        Err("plugins are not available here".into())
    }
    fn load(&mut self, _: PluginLoad) {}
    fn unload(&mut self, _: &str) {}
    fn command(&mut self, _: &str, _: uxduck_contracts::dto::plugin::CommandCall) {}
}

/// Where product analytics go: the daemon's outbox (ADR-0013, ADR-0016).
/// The engine checks the usage analytics switch before calling `track` or
/// `alias`; the outbox keeps the install id and sends in batches.
pub trait AnalyticsPort: Send {
    /// Queues one event under the install id. `surface` is where it came
    /// from (`browser`, `desktop` or `daemon`), unless the event says.
    fn track(&mut self, event: uxduck_contracts::dto::analytics::AnalyticsEvent, surface: &str);
    /// Joins a browser's earlier events to the install id.
    fn alias(&mut self, browser_id: &str);
    /// On: make sure there is an install id. Off: forget it and drop
    /// whatever was queued, so nothing identifies this install any more.
    fn set_enabled(&mut self, on: bool);
    fn set_internal(&mut self, _internal: bool) {}
    /// Ends a reporting session without changing consent or rewriting queued events.
    fn reset_session(&mut self) {}
}

/// No analytics: everything is dropped. The default, for tests and the
/// browser worker, which hands its events to the page instead.
#[derive(Debug, Default)]
pub struct NoAnalytics;

impl AnalyticsPort for NoAnalytics {
    fn track(&mut self, _: uxduck_contracts::dto::analytics::AnalyticsEvent, _: &str) {}
    fn alias(&mut self, _: &str) {}
    fn set_enabled(&mut self, _: bool) {}
}

/// Everything the engine reaches outside itself.
pub struct Ports {
    pub persistence: Box<dyn Persistence>,
    pub agent: Box<dyn AgentPort>,
    pub credentials: Box<dyn Credentials>,
    pub links: Box<dyn LinkPort>,
    pub system: Box<dyn System>,
    pub plugins: Box<dyn PluginPort>,
}

impl std::fmt::Debug for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ports").finish_non_exhaustive()
    }
}

impl Ports {
    /// Persistence only; no agent and credentials in memory.
    #[must_use]
    pub fn with_persistence(persistence: Box<dyn Persistence>) -> Self {
        Self {
            persistence,
            agent: Box::new(NoAgent),
            credentials: Box::new(MemoryCredentials::default()),
            links: Box::new(NoLinks),
            system: Box::new(NoSystem::default()),
            plugins: Box::new(NoPlugins),
        }
    }
}
