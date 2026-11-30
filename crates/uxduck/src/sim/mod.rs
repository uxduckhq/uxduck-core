//! The simulation manager (S17, ADR-0011): runs ArduPilot's SITL builds for
//! `simulator` links, as `sim_vehicle.py` would but with no Python or
//! MAVProxy, and PX4's SITL with its built-in SIH physics on macOS and
//! Linux. It finds and probes the builds, gives each vehicle a working
//! directory for its parameters and logs, and starts the build under a
//! guard (`uxduck dev sim-guard`) that ends it when the daemon's end of a
//! pipe closes, so a stopped or killed daemon leaves no process behind.
//! The data plane then connects to it: ArduPilot over TCP, PX4 over UDP.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use uxduck_contracts::dto::link::{
    ArdupilotGimbal as ArdupilotGimbalDto, SimAutopilot as SimAutopilotDto,
    SimVehicle as SimVehicleDto,
};
use uxduck_contracts::dto::sim::{
    CatalogueBuild, SimBinary, SimFramesParams, SimFramesResult, SimInspectModelResult,
    SimInspectResult, SimOwnBuildResult,
};
use uxduck_core::domain::link::{
    ArdupilotGimbal, JET_FRAME, Link, LinkKind, SimAutopilot, SimVehicle,
};

#[cfg(debug_assertions)]
mod cache;
pub mod catalogue;
pub mod picture;
mod profiles;

/// A catalogue build's description, beside its files (S18).
pub const BUILD_FILE: &str = "build.json";
/// For a build older than its embedded frame table, the table shipped
/// beside it, with its default parameter files under `defaults/`.
const FRAME_TABLE: &str = "vehicleinfo.json";
/// A physics model file of the person's own, copied beside the simulator's
/// other files. No `-`, which `ArduPlane` would read as a variant.
const OWN_PHYSICS: &str = "uxduck_own_physics.json";

/// SITL's first TCP port; each instance adds 10 (`--instance`).
pub const BASE_PORT: u16 = 5760;

/// SITL's RC input, a UDP port; each instance adds 10.
pub const RC_IN_PORT: u16 = 5501;

/// PX4's MAVLink port for a ground station, UDP; each instance adds 1.
pub const PX4_GCS_PORT: u16 = 18570;

/// PX4's MAVLink port for an onboard computer, UDP; each instance adds 1.
const PX4_OFFBOARD_PORT: u16 = 14580;

/// Whether an instance's ports can be opened here now (S71): ArduPilot's
/// serial port over TCP and RC input over UDP, and PX4's ground station and
/// onboard ports over UDP, on every address and on loopback, as the
/// builds open them. One instance number serves either autopilot, so its
/// system id is never shared. Nothing is kept open.
#[must_use]
pub fn instance_free(instance: u8) -> bool {
    let offset = 10 * u16::from(instance);
    let tcp = BASE_PORT + offset;
    let udp = [
        RC_IN_PORT + offset,
        PX4_GCS_PORT + u16::from(instance),
        PX4_OFFBOARD_PORT + u16::from(instance),
    ];
    ["0.0.0.0", "127.0.0.1"].iter().all(|host| {
        std::net::TcpListener::bind((*host, tcp)).is_ok()
            && udp
                .iter()
                .all(|port| std::net::UdpSocket::bind((*host, *port)).is_ok())
    })
}

/// How long an instance stays claimed while its ports are still free: its
/// simulator may still be downloading or starting.
const CLAIM_GRACE: Duration = Duration::from_secs(300);

/// The instances this process has claimed, each by an exclusive lock on a
/// file of its own, and when.
static CLAIMS: std::sync::LazyLock<
    Mutex<std::collections::HashMap<u8, (std::fs::File, std::time::Instant)>>,
> = std::sync::LazyLock::new(Mutex::default);

/// Claims an instance whose ports are free, for a simulator this process is
/// about to start: an exclusive lock on its file in the system's temporary
/// folder, so another UXDuck starting one at the same time (tests start many)
/// skips it instead of finding its ports free too and both opening them. The
/// system drops a claim with the process; this process drops one whose ports
/// are free again after `CLAIM_GRACE`, when its simulator has stopped.
#[must_use]
pub fn claim_instance(instance: u8) -> bool {
    claim_with(instance, instance_free)
}

/// [`claim_instance`] with the ports' check given, so the claim's own logic
/// is tested apart from ports other tests may hold for a moment.
fn claim_with(instance: u8, free: impl Fn(u8) -> bool) -> bool {
    let mut claims = CLAIMS.lock().unwrap_or_else(PoisonError::into_inner);
    claims.retain(|held, (_, at)| *held == instance || at.elapsed() < CLAIM_GRACE || !free(*held));
    if !free(instance) {
        return false;
    }
    if claims.contains_key(&instance) {
        return true;
    }
    let claimed = claim_file(instance)
        .ok()
        .filter(|file| file.try_lock().is_ok());
    match claimed {
        Some(file) => {
            claims.insert(instance, (file, std::time::Instant::now()));
            true
        }
        None => false,
    }
}

/// An instance's claim file, shared by every UXDuck on this computer.
fn claim_file(instance: u8) -> std::io::Result<std::fs::File> {
    let dir = std::env::temp_dir().join("uxduck-simulator-instances");
    std::fs::create_dir_all(&dir)?;
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{instance}.lock")))
}

/// Where a running simulated vehicle's MAVLink is, on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// ArduPilot's SERIAL0, a TCP server.
    Tcp(u16),
    /// PX4's ground station port. PX4 answers whoever spoke to it last,
    /// and sends to port 14550 until someone has.
    Udp(u16),
}
/// How long a simulated vehicle's port may stay taken before it starts:
/// the link's own build, stopped a moment ago, may still be letting go.
const PORT_WAIT: Duration = Duration::from_secs(3);
/// The programs the manager runs, and what they fly.
const PROGRAMS: [(&str, &[SimVehicleDto]); 6] = [
    ("arducopter", &[SimVehicleDto::Multicopter]),
    ("arducopter-heli", &[SimVehicleDto::Multicopter]),
    // S143: the jet is ArduPlane's `plane-jet` frame.
    (
        "arduplane",
        &[
            SimVehicleDto::Plane,
            SimVehicleDto::Vtol,
            SimVehicleDto::Jet,
        ],
    ),
    // S37: a rover and a boat are ArduRover's frames, a submarine ArduSub.
    ("ardurover", &[SimVehicleDto::Rover, SimVehicleDto::Boat]),
    ("ardusub", &[SimVehicleDto::Submarine]),
    ("blimp", &[SimVehicleDto::Airship]),
];
/// PX4's program: one build flies every vehicle, its airframe chosen when
/// it starts. A build is a folder with `bin/px4` and `etc/`, as PX4's own
/// build leaves it (`scripts/px4-sitl.sh`); a catalogue build has that
/// folder as `px4/`, beside its `build.json`.
pub const PX4: &str = "px4";

/// How long a build has to describe itself.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// The builds the daemon knows, probed once when it starts, again when a
/// catalogue build is installed or deleted, each time they are asked for
/// while none is found, and for a build of the user's own when it starts.
#[derive(Debug)]
pub struct Simulators {
    data_dir: PathBuf,
    /// Held across launches and log cleanup; released only after the guard exits.
    active: Arc<Mutex<HashSet<String>>>,
    /// Guard roots for local resource measurements, held until their exit is reaped.
    guards: Arc<Mutex<HashSet<u32>>>,
    binaries: Mutex<Vec<SimBinary>>,
    /// What each build found can simulate of ArduPilot's own gimbals
    /// (ADR-0063 Y4), kept by the build's size and modified time. Finding
    /// that out reads the build whole, and `sim/binaries` probes again on
    /// the engine's thread, so a build is read again only when it has
    /// changed. The probe at the daemon's start fills this on its own thread.
    kept_own_gimbals: Mutex<HashMap<PathBuf, KeptOwnGimbals>>,
    /// Set once the builds have been probed; a link reopened as the daemon
    /// starts waits for it.
    probed: std::sync::OnceLock<()>,
    /// One scan at a time: a rescan after an install waits for a slower
    /// scan already running, so the older list never lands last.
    scanning: Mutex<()>,
    frame_probe: Mutex<Option<FrameProbe>>,
}

/// A build's own gimbals as they were last read, and what its file was then.
#[derive(Debug)]
struct KeptOwnGimbals {
    size: u64,
    modified: SystemTime,
    gimbals: Vec<ArdupilotGimbalDto>,
}

#[derive(Debug)]
struct FrameProbe {
    binary: String,
    vehicle: SimVehicleDto,
    result: Option<Result<SimFramesResult, String>>,
}

impl Simulators {
    #[must_use]
    pub fn new(data_dir: &Path) -> Arc<Self> {
        Arc::new(Self {
            data_dir: data_dir.to_owned(),
            active: Arc::default(),
            guards: Arc::default(),
            binaries: Mutex::new(Vec::new()),
            kept_own_gimbals: Mutex::default(),
            probed: std::sync::OnceLock::new(),
            scanning: Mutex::new(()),
            frame_probe: Mutex::new(None),
        })
    }

    /// A single background probe keeps a slow executable off the engine thread.
    /// Polling cannot execute a file; only an explicitly authorised refresh can.
    /// # Errors
    /// When another probe is running, none was requested, or the executable fails.
    pub fn read_frames(
        self: &Arc<Self>,
        params: &SimFramesParams,
    ) -> Result<SimFramesResult, String> {
        let mut slot = self
            .frame_probe
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(probe) = slot.as_ref() {
            let same = probe.binary == params.binary && probe.vehicle == params.vehicle;
            if probe.result.is_none() {
                return if same {
                    Ok(SimFramesResult {
                        reading: true,
                        frames: Vec::new(),
                        default_frame: None,
                    })
                } else {
                    Err("Another simulator frame list is being read. Try again shortly.".into())
                };
            }
            if same
                && !params.refresh
                && let Some(result) = &probe.result
            {
                return result.clone();
            }
        }
        if !params.refresh {
            return Err("No frame list has been requested for this executable. Choose Read frames from build.".into());
        }
        *slot = Some(FrameProbe {
            binary: params.binary.clone(),
            vehicle: params.vehicle,
            result: None,
        });
        let manager = Arc::clone(self);
        let params = params.clone();
        std::thread::spawn(move || {
            let result = inspect_frames(&params);
            let mut slot = manager
                .frame_probe
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(probe) = slot.as_mut() {
                probe.result = Some(result);
            }
        });
        Ok(SimFramesResult {
            reading: true,
            frames: Vec::new(),
            default_frame: None,
        })
    }

    /// Where catalogue builds are installed, one folder each (S18).
    #[must_use]
    pub fn catalogue_dir(&self) -> PathBuf {
        self.data_dir.join("simulators").join("catalogue")
    }

    /// Where builds are found, in order: in a development build
    /// `UXDUCK_SITL_DIR`, then the data directory's `simulators/bin/`, the
    /// catalogue's installed builds (S18), and in a development build
    /// `.cache/simulators/native/` with legacy `target/sitl/bin/` as fallback,
    /// or only `UXDUCK_SIM_CACHE_DIR`'s `native/` when it is set. A release reads nothing from the
    /// checkout: it downloads its builds as everyone's does. The first build
    /// of a program in the plain folders is used; every catalogue build is
    /// listed.
    fn directories(&self) -> Vec<(PathBuf, bool)> {
        let mut directories: Vec<(PathBuf, bool)> = std::env::var_os("UXDUCK_SITL_DIR")
            .filter(|_| cfg!(debug_assertions))
            .map(|dirs| std::env::split_paths(&dirs).map(|d| (d, false)).collect())
            .unwrap_or_default();
        directories.push((self.data_dir.join("simulators").join("bin"), false));
        let mut installed: Vec<PathBuf> = std::fs::read_dir(self.catalogue_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.join(BUILD_FILE).is_file())
            .collect();
        // Newest first, so the default for a vehicle is its newest version.
        let order = |path: &PathBuf| {
            catalogue::build_order(&path.file_name().unwrap_or_default().to_string_lossy())
        };
        installed.sort_by_key(|path| std::cmp::Reverse(order(path)));
        directories.extend(installed.into_iter().map(|d| (d, true)));
        #[cfg(debug_assertions)]
        directories.extend(cache::directories().into_iter().map(|d| (d, false)));
        directories
    }

    /// Probes every build in the directories, once; later callers wait for
    /// the first. Run off the engine's thread.
    pub fn probe_all(&self) {
        self.probed.get_or_init(|| self.probe());
    }

    /// Probes again, after a catalogue build came or went.
    pub fn rescan(&self) {
        self.probe();
        let _ = self.probed.set(());
    }

    /// Refreshes the list requested by a client, including builds copied
    /// in or removed after another program was already found.
    #[must_use]
    pub fn refresh_binaries(&self) -> Vec<SimBinary> {
        self.rescan();
        self.lock().clone()
    }

    fn probe(&self) {
        let _scanning = self.scanning.lock().unwrap_or_else(PoisonError::into_inner);
        let mut found: Vec<SimBinary> = Vec::new();
        let mut paths: HashSet<PathBuf> = HashSet::new();
        for (directory, catalogue) in self.directories() {
            let programs = PROGRAMS.iter().map(|(program, _)| *program);
            for program in programs.chain([PX4]) {
                let Some(path) = find_program(&directory, program) else {
                    continue;
                };
                if !catalogue
                    && found
                        .iter()
                        .any(|b| b.program == program && b.catalogue_id.is_none())
                {
                    continue;
                }
                match probe_found(&path, &|path| self.own_gimbals_of(path)) {
                    Ok(binary) => {
                        found.push(binary);
                        paths.insert(path);
                    }
                    Err(error) => {
                        tracing::warn!(path = %path.display(), %error, "not a SITL build");
                    }
                }
            }
        }
        // An answer is kept only while its build is among those found.
        self.kept_own_gimbals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|path, _| paths.contains(path));
        tracing::info!(builds = found.len(), "found SITL builds");
        *self.lock() = found;
    }

    /// The gimbals of ArduPilot's own that a build found can simulate: its
    /// kept answer while the build's size and modified time are what they
    /// were, and read from the build otherwise. The build is opened each
    /// time, so one that cannot be read says so each time, and a failure is
    /// never kept.
    fn own_gimbals_of(&self, path: &Path) -> Result<Vec<ArdupilotGimbalDto>, String> {
        let cannot_read =
            |error: std::io::Error| format!("cannot read {}: {error}", path.display());
        let mut kept = self
            .kept_own_gimbals
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = kept.remove(path);
        let mut file = std::fs::File::open(path).map_err(cannot_read)?;
        let metadata = file.metadata().map_err(cannot_read)?;
        // Without a modified time there is nothing to tell a changed build by.
        let modified = metadata.modified().ok();
        if let Some(before) = before
            && before.size == metadata.len()
            && Some(before.modified) == modified
        {
            let gimbals = before.gimbals.clone();
            kept.insert(path.to_owned(), before);
            return Ok(gimbals);
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(cannot_read)?;
        let gimbals = own_gimbals_among(&bytes)?;
        if let Some(modified) = modified {
            kept.insert(
                path.to_owned(),
                KeptOwnGimbals {
                    size: metadata.len(),
                    modified,
                    gimbals: gimbals.clone(),
                },
            );
        }
        Ok(gimbals)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<SimBinary>> {
        self.binaries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What `sim/binaries` answers, once the builds are probed. With none
    /// found it looks again, so a build made or copied in after the daemon
    /// started is found without a restart; with still none, that is only a
    /// few folders read.
    #[must_use]
    pub fn binaries(&self) -> Vec<SimBinary> {
        self.probe_all();
        if self.lock().is_empty() {
            self.probe();
        }
        self.lock().clone()
    }

    /// Starts a simulator link's build under its guard. Returns the running
    /// process and where its MAVLink is.
    ///
    /// # Errors
    /// Why it cannot start, for the link's status: no build for the
    /// vehicle, a build that is not SITL, or a failed start.
    pub fn launch(&self, link: &Link) -> Result<(Running, Endpoint), String> {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.contains(&link.id) {
            return Err("This simulation is still stopping. Try again once it has stopped.".into());
        }
        let (mut running, endpoint) = self.launch_inner(link)?;
        let guard_pid = running
            .guard
            .as_ref()
            .ok_or("The simulator guard was not started.")?
            .id();
        active.insert(link.id.clone());
        self.guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(guard_pid);
        running.active = Some(ActiveSimulation {
            active: Arc::clone(&self.active),
            id: link.id.clone(),
            guards: Arc::clone(&self.guards),
            guard_pid,
        });
        Ok((running, endpoint))
    }

    /// Whether a build of this link's is still running or not yet reaped.
    pub fn is_active(&self, id: &str) -> bool {
        self.with_active(|active| active.contains(id))
    }

    /// Only guard processes started by this manager. Never process-name matching.
    #[must_use]
    pub fn guard_pids(&self) -> Vec<u32> {
        self.guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .copied()
            .collect()
    }

    /// Runs a storage operation while preventing a simulator from starting.
    pub fn with_active<T>(&self, operation: impl FnOnce(&HashSet<String>) -> T) -> T {
        let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        operation(&active)
    }

    /// Whether a new simulator link has the build it would start, so a
    /// start without one is refused before its link is added (FB-179): the
    /// same choice as [`Self::launch`]. A build of the user's own must be
    /// there, and is probed only when it starts. A gimbal of ArduPilot's
    /// own (ADR-0063 Y4) must be one the build can simulate: a build
    /// without the device would stop as it starts. And it must be on a
    /// frame whose model runs a simulated device: on the others the
    /// autopilot would wait for a mount that never answers.
    ///
    /// # Errors
    /// What is missing and how to get it.
    pub fn check_build(&self, kind: &LinkKind) -> Result<(), String> {
        let LinkKind::Simulator {
            vehicle,
            autopilot,
            ref frame,
            ref binary,
            ardupilot_gimbal,
            ..
        } = *kind
        else {
            return Ok(());
        };
        if let (Some(_), Some(frame)) = (ardupilot_gimbal, frame.as_deref())
            && !profiles::runs_own_gimbals(frame)?
        {
            return Err(format!(
                "ArduPilot's own simulated gimbals do not run on its {frame} frame. Choose another frame, or start without that gimbal."
            ));
        }
        let simulated = match binary {
            Some(path) if Path::new(path).is_file() => {
                if autopilot == SimAutopilot::Ardupilot
                    && let Some((program, vehicles)) = own_program(Path::new(path))?
                    && !vehicles.contains(&dto_vehicle(vehicle))
                {
                    return Err(does_not_fly(program, vehicle));
                }
                match ardupilot_gimbal {
                    Some(_) => own_gimbals_in(Path::new(path))?,
                    None => return Ok(()),
                }
            }
            Some(path) => {
                return Err(format!(
                    "There is no simulator build at {path}. Choose another build."
                ));
            }
            None => {
                self.installed_build(autopilot, vehicle, frame.as_deref())?
                    .ardupilot_gimbals
            }
        };
        ardupilot_gimbal.map_or(Ok(()), |model| require_own_gimbal(&simulated, model))
    }

    /// The first installed build of the autopilot that flies the vehicle,
    /// on the frame when one is asked for.
    fn installed_build(
        &self,
        autopilot: SimAutopilot,
        vehicle: SimVehicle,
        frame: Option<&str>,
    ) -> Result<SimBinary, String> {
        let wanted = dto_vehicle(vehicle);
        self.binaries()
            .into_iter()
            .find(|b| {
                b.autopilot == dto_autopilot(autopilot)
                    && b.vehicles.contains(&wanted)
                    && frame.is_none_or(|frame| {
                        b.frames.iter().any(|candidate| candidate == frame)
                            || frame.contains(':')
                            || launcher_base(b, frame).is_some()
                    })
            })
            .ok_or_else(|| missing(autopilot, vehicle))
    }

    #[allow(clippy::too_many_lines, reason = "one launch, told in order")]
    fn launch_inner(&self, link: &Link) -> Result<(Running, Endpoint), String> {
        let LinkKind::Simulator {
            vehicle,
            autopilot,
            latitude_deg,
            longitude_deg,
            altitude_m,
            heading_deg,
            ref frame,
            speedup,
            ref binary,
            allow_network,
            wipe,
            traffic,
            camera,
            gimbal,
            ardupilot_gimbal,
            payload_profile,
            instance,
            // The take-off is the engine's, over MAVLink (S33).
            in_air_m: _,
            snapshot_id: _,
            // The example mission is the engine's too, once it is up (S131).
            with_mission: _,
            // The battery is the engine's, written as parameters once they
            // download (FB-317).
            battery: _,
        } = link.kind
        else {
            return Err("not a simulated vehicle".into());
        };
        let wanted = dto_vehicle(vehicle);
        // A build of the user's own is whatever it is; otherwise the first
        // build of the asked-for autopilot that flies the vehicle.
        let build = match binary {
            Some(path) => probe_own(Path::new(path), autopilot, vehicle, frame.as_deref())?,
            None => self.installed_build(autopilot, vehicle, frame.as_deref())?,
        };
        if !build.vehicles.contains(&wanted) {
            return Err(does_not_fly(&build.program, vehicle));
        }
        let frame = frame
            .clone()
            .unwrap_or_else(|| default_frame(vehicle, &build));
        let instance = instance.unwrap_or(0);
        if build.program == PX4 {
            if px4_vehicle(&frame) != Some(wanted) || !build.frames.contains(&frame) {
                return Err(format!("PX4 has no {frame} for this vehicle"));
            }
            return self.launch_px4(link, &build, &frame, instance);
        }
        // A physics model file of the person's own flies a listed frame
        // with the file's values, as `X:/path/quad.json`.
        let own_model = frame
            .split_once(':')
            .filter(|(_, file)| !file.starts_with('@'));
        let listed = own_model.map_or(frame.as_str(), |(listed, _)| listed);
        let launcher = launcher_base(&build, listed);
        if !build.frames.contains(&frame) && !frame.contains(':') && launcher.is_none() {
            return Err(format!("{} has no frame {frame}", build.program));
        }
        let devices = device_ports(traffic, &build.ardupilot_gimbals, ardupilot_gimbal)?;
        // A model file of the user's own is whatever it is. A jet is
        // ArduPlane's jet frame, which flies as a plane (S143).
        let flies_as = if wanted == SimVehicleDto::Jet {
            SimVehicleDto::Plane
        } else {
            wanted
        };
        if !listed.contains(':')
            && ardupilot_vehicle(&build.program, launcher.unwrap_or(listed))
                .is_some_and(|flies| flies != flies_as)
        {
            return Err(format!("{frame} is not a {} frame", vehicle_name(vehicle)));
        }
        let port = BASE_PORT + 10 * u16::from(instance);
        // Another program, such as another daemon's SITL, listens there:
        // this build could not, and the link would reach that one instead.
        require_simulator_port(port)?;
        let directory = self.data_dir.join("simulators").join(&link.id);
        std::fs::create_dir_all(&directory)
            .map_err(|e| format!("cannot make {}: {e}", directory.display()))?;
        let (model, defaults) = model_and_defaults(
            &build,
            listed,
            launcher.or(own_model.map(|(listed, _)| listed)),
        );
        let model = match own_model {
            Some((_, file)) => own_physics(&directory, &build.program, listed, &model, file)?,
            None => profiles::with_physics(&directory, &build.program, &frame, model)?,
        };
        let mut args = local_only_args(Path::new(&build.path), allow_network)?;
        args.extend([
            format!("--model={model}"),
            format!("--home={latitude_deg},{longitude_deg},{altitude_m},{heading_deg}"),
            format!("--speedup={}", speedup.unwrap_or(1)),
            format!("--instance={instance}"),
            format!("--sysid={}", system_id(instance)),
            // SITL waits for the daemon's connection, so start-up is the
            // same every time; the other ports would listen for nobody.
            "--serial0=tcp:0:wait".into(),
        ]);
        args.extend(devices);
        if wipe {
            args.push("--wipe".into());
        }
        // The camera's and the gimbal's set-up go in with the payload the
        // daemon attaches to this link, never without it (ADR-0063 Y3). A
        // gimbal of ArduPilot's own goes in with its simulated device.
        let defaults = profiles::with_defaults(
            &directory,
            &build.program,
            listed,
            defaults,
            profiles::Extras {
                traffic,
                camera,
                gimbal,
                ardupilot_gimbal,
                payload_profile,
            },
        )?;
        if let Some(defaults) = defaults {
            args.push(format!("--defaults={defaults}"));
        }
        let running = Running::start(Path::new(&build.path), &args, &directory, &[])?;
        tracing::info!(link = %link.id, program = %build.program, %frame, port, "started a simulated vehicle");
        Ok((running, Endpoint::Tcp(port)))
    }

    /// Starts PX4 with SIH, its own physics, in the link's working
    /// directory, where it keeps its parameters, mission store and flight
    /// logs. PX4 sets its system id to the instance + 1 itself. SIH always
    /// starts facing north, so the heading is not used.
    fn launch_px4(
        &self,
        link: &Link,
        build: &SimBinary,
        frame: &str,
        instance: u8,
    ) -> Result<(Running, Endpoint), String> {
        let LinkKind::Simulator {
            latitude_deg,
            longitude_deg,
            altitude_m,
            speedup,
            wipe,
            gimbal,
            ..
        } = link.kind
        else {
            return Err("not a simulated vehicle".into());
        };
        let program = Path::new(&build.path);
        let etc = program
            .parent()
            .and_then(Path::parent)
            .map(|rootfs| rootfs.join("etc"))
            .ok_or("PX4's build has no etc folder")?;
        let directory = self.data_dir.join("simulators").join(&link.id);
        if wipe {
            for name in ["parameters.bson", "parameters_backup.bson", "dataman"] {
                let _ = std::fs::remove_file(directory.join(name));
            }
        }
        std::fs::create_dir_all(&directory)
            .map_err(|e| format!("cannot make {}: {e}", directory.display()))?;
        let root = px4_root(&directory, &link.id)?;
        let args = vec![
            // No interactive shell: nothing reads its stdin.
            "-d".to_owned(),
            "-i".into(),
            instance.to_string(),
            "-w".into(),
            root.display().to_string(),
            etc.display().to_string(),
        ];
        let mut env = vec![
            // PX4's scripts take their root from `pwd`, which gives PWD
            // when it names the working directory (POSIX).
            ("PWD".to_owned(), root.display().to_string()),
            ("PX4_SIMULATOR".into(), "sihsim".to_owned()),
            ("PX4_SIM_MODEL".into(), format!("sihsim_{frame}")),
            ("PX4_HOME_LAT".into(), latitude_deg.to_string()),
            ("PX4_HOME_LON".into(), longitude_deg.to_string()),
            ("PX4_HOME_ALT".into(), altitude_m.to_string()),
        ];
        if let Some(speedup) = speedup.filter(|s| *s > 1) {
            env.push(("PX4_SIM_SPEED_FACTOR".into(), speedup.to_string()));
        }
        // The simulated gimbal's set-up (ADR-0063 Y3, S413): PX4 takes a
        // MAVLink gimbal manager's messages (`MNT_MODE_IN` 4) and drives a
        // MAVLink gimbal device (`MNT_MODE_OUT` 2), which it then looks
        // for on its links, the daemon's among them. Its start-up script
        // sets a parameter from each `PX4_PARAM_` variable and starts the
        // gimbal's module when the first is set, so both go in as it
        // starts, with the payload the daemon attaches to this link and
        // never without it. PX4 keeps them in the link's directory, where
        // only a link that carries the gimbal ever runs.
        if gimbal {
            env.push(("PX4_PARAM_MNT_MODE_IN".into(), "4".to_owned()));
            env.push(("PX4_PARAM_MNT_MODE_OUT".into(), "2".to_owned()));
        }
        let running = Running::start(program, &args, &directory, &env)?;
        let port = PX4_GCS_PORT + u16::from(instance);
        tracing::info!(link = %link.id, program = PX4, %frame, port, "started a simulated vehicle");
        Ok((running, Endpoint::Udp(port)))
    }
}

/// What a gimbal of ArduPilot's own is called in what a person reads.
fn own_gimbal_name(model: ArdupilotGimbalDto) -> &'static str {
    match model {
        ArdupilotGimbalDto::Viewpro => "Viewpro",
        ArdupilotGimbalDto::AvtCm62 => "AVT CM62",
    }
}

/// The gimbals of ArduPilot's own that a build can simulate (ADR-0063 Y4).
/// ArduPilot's simulator finds a simulated device by its name, which the
/// build holds as text, and has no option that lists the devices it has.
/// So the build's file is read for each name, whole, between two NUL bytes.
/// Nothing is run.
///
/// # Errors
/// When the build's file cannot be read.
fn own_gimbals_in(path: &Path) -> Result<Vec<ArdupilotGimbalDto>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    own_gimbals_among(&bytes)
}

/// [`own_gimbals_in`], of a build's bytes.
fn own_gimbals_among(bytes: &[u8]) -> Result<Vec<ArdupilotGimbalDto>, String> {
    let mut found = Vec::new();
    for model in [ArdupilotGimbal::Viewpro, ArdupilotGimbal::AvtCm62] {
        let device = profiles::own_gimbal_device(model)?;
        if bytes
            .split(|byte| *byte == 0)
            .any(|text| text == device.as_bytes())
        {
            found.push(model.into());
        }
    }
    Ok(found)
}

/// What the autopilot's serial ports 1 and 2 carry. Port 1 has ArduPilot's
/// simulated ADS-B receiver when the simulation asks for traffic (ADR-0034;
/// the profile's `traffic` sets the vehicle up for it). Port 2 has a gimbal
/// of ArduPilot's own as a simulated device (ADR-0063 Y4). A build without
/// that device would stop on the unknown name, so it is refused here with
/// the reason.
fn device_ports(
    traffic: bool,
    simulated: &[ArdupilotGimbalDto],
    own_gimbal: Option<ArdupilotGimbal>,
) -> Result<[String; 2], String> {
    let gimbal = match own_gimbal {
        Some(model) => {
            require_own_gimbal(simulated, model)?;
            format!("sim:{}", profiles::own_gimbal_device(model)?)
        }
        None => "none".to_owned(),
    };
    Ok([
        format!("--serial1={}", if traffic { "sim:adsb" } else { "none" }),
        format!("--serial{}={gimbal}", profiles::OWN_GIMBAL_SERIAL),
    ])
}

/// Refuses a gimbal of ArduPilot's own that the build cannot simulate.
fn require_own_gimbal(
    simulated: &[ArdupilotGimbalDto],
    model: ArdupilotGimbal,
) -> Result<(), String> {
    let model: ArdupilotGimbalDto = model.into();
    if simulated.contains(&model) {
        return Ok(());
    }
    Err(format!(
        "This simulator build cannot simulate ArduPilot's {} gimbal. Choose a newer ArduPilot build, or start without that gimbal.",
        own_gimbal_name(model)
    ))
}

/// The MAVLink system id a simulated ArduPilot vehicle is started with, and
/// so its simulated camera's and gimbal's (ADR-0063 Y2).
pub(crate) fn system_id(instance: u8) -> u8 {
    instance + 1
}

/// The path PX4 runs in. Its start-up scripts use their root unquoted
/// (`. ${R}etc/init.d/rc.vtol_defaults`), so a space in it, as in macOS's
/// `Application Support`, fails every start. Such a directory is reached
/// through a link in the temporary directory instead.
fn px4_root(directory: &Path, link_id: &str) -> Result<PathBuf, String> {
    let spaced = |path: &Path| path.to_string_lossy().contains(char::is_whitespace);
    if !spaced(directory) {
        return Ok(directory.to_owned());
    }
    #[cfg(not(unix))]
    return Err(format!(
        "PX4 runs on macOS and Linux only, not for {link_id}"
    ));
    #[cfg(unix)]
    {
        let root = std::env::temp_dir().join(format!("uxduck-px4-{link_id}"));
        if spaced(&root) {
            return Err(format!(
                "PX4 cannot run in {}: its start-up scripts fail on a path with a space, and so does the temporary directory",
                directory.display()
            ));
        }
        let _ = std::fs::remove_file(&root);
        std::os::unix::fs::symlink(directory, &root).map_err(|e| {
            format!(
                "cannot link {} to {}: {e}",
                root.display(),
                directory.display()
            )
        })?;
        Ok(root)
    }
}

/// Whether nothing listens on `port`, waiting a little for it to be let go.
fn require_simulator_port(port: u16) -> Result<(), String> {
    if port_frees_up(port) {
        Ok(())
    } else {
        Err(crate::ports::in_use_message(
            crate::ports::Protocol::Tcp,
            port,
        ))
    }
}

fn port_frees_up(port: u16) -> bool {
    let deadline = std::time::Instant::now() + PORT_WAIT;
    loop {
        if crate::ports::tcp_port_free(port) {
            return true;
        }
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn missing(autopilot: SimAutopilot, vehicle: SimVehicle) -> String {
    if autopilot == SimAutopilot::Px4 {
        return "No PX4 simulator is installed on this computer. Download it from the simulator catalogue first with sim/catalogue and sim/download, or start it from New simulation, which downloads it for you. You can also choose your own build.".into();
    }
    let program = match vehicle {
        SimVehicle::Multicopter => "arducopter",
        SimVehicle::Plane | SimVehicle::Vtol | SimVehicle::Jet => "arduplane",
        SimVehicle::Rover | SimVehicle::Boat => "ardurover",
        SimVehicle::Submarine => "ardusub",
        SimVehicle::Airship => "blimp",
    };
    format!(
        "No {program} simulator is installed on this computer. Download it from the simulator catalogue first with sim/catalogue and sim/download, or start it from New simulation, which downloads it for you. You can also choose your own build."
    )
}

fn vehicle_name(vehicle: SimVehicle) -> &'static str {
    match vehicle {
        SimVehicle::Multicopter => "multicopter",
        SimVehicle::Plane => "plane",
        SimVehicle::Vtol => "VTOL",
        SimVehicle::Rover => "rover",
        SimVehicle::Boat => "boat",
        SimVehicle::Submarine => "submarine",
        SimVehicle::Airship => "blimp",
        SimVehicle::Jet => "jet",
    }
}

fn dto_autopilot(autopilot: SimAutopilot) -> SimAutopilotDto {
    match autopilot {
        SimAutopilot::Ardupilot => SimAutopilotDto::Ardupilot,
        SimAutopilot::Px4 => SimAutopilotDto::Px4,
    }
}

fn dto_vehicle(vehicle: SimVehicle) -> SimVehicleDto {
    match vehicle {
        SimVehicle::Multicopter => SimVehicleDto::Multicopter,
        SimVehicle::Plane => SimVehicleDto::Plane,
        SimVehicle::Vtol => SimVehicleDto::Vtol,
        SimVehicle::Rover => SimVehicleDto::Rover,
        SimVehicle::Boat => SimVehicleDto::Boat,
        SimVehicle::Submarine => SimVehicleDto::Submarine,
        SimVehicle::Airship => SimVehicleDto::Airship,
        SimVehicle::Jet => SimVehicleDto::Jet,
    }
}

/// PX4's usual airframe per vehicle, where a build has it: a standard
/// VTOL before the tailsitter.
const PX4_DEFAULTS: [&str; 4] = ["quadx", "airplane", "standard_vtol", "rover_ackermann"];

/// The vehicle's frame when none is chosen: the build's own default, a
/// quadplane for a VTOL, a motorboat for a boat, the jet frame for a jet; for PX4, its usual
/// airframe for the vehicle, or else its first.
fn default_frame(vehicle: SimVehicle, build: &SimBinary) -> String {
    if build.program == PX4 {
        let wanted = dto_vehicle(vehicle);
        let mut frames = build
            .frames
            .iter()
            .filter(|frame| px4_vehicle(frame) == Some(wanted));
        let usual = frames
            .clone()
            .find(|frame| PX4_DEFAULTS.contains(&frame.as_str()));
        return usual
            .or_else(|| frames.next())
            .cloned()
            .unwrap_or_else(|| build.default_frame.clone());
    }
    match vehicle {
        SimVehicle::Vtol => "quadplane".into(),
        SimVehicle::Boat => "motorboat".into(),
        SimVehicle::Jet => JET_FRAME.into(),
        SimVehicle::Multicopter
        | SimVehicle::Plane
        | SimVehicle::Rover
        | SimVehicle::Submarine
        | SimVehicle::Airship => build.default_frame.clone(),
    }
}

/// A program in a folder: `arducopter`, `arducopter.exe`, or a Cygwin
/// build's `ArduCopter.elf` as ArduPilot publishes them for Windows. PX4 is
/// `px4/bin/px4` in a folder of builds, or `bin/px4` in a build's own.
fn find_program(directory: &Path, program: &str) -> Option<PathBuf> {
    if program == PX4 {
        return [directory.join("px4"), directory.to_owned()]
            .into_iter()
            .map(|rootfs| rootfs.join("bin").join(PX4))
            .find(|path| path.is_file());
    }
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(directory)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_ascii_lowercase)
                .is_some_and(|name| {
                    name == program
                        || name == format!("{program}.exe")
                        || name == format!("{program}.elf")
                })
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

/// Runs `--list-models` and reads the frame table built into the binary.
///
/// # Errors
/// When it does not run, or does not answer as SITL does.
pub fn probe(path: &Path) -> Result<SimBinary, String> {
    probe_found(path, &own_gimbals_in)
}

/// The firmwares whose builds name themselves, as `THISFIRMWARE` does.
const SELF_NAMING_FIRMWARES: [&str; 6] = [
    "ArduCopter",
    "ArduPlane",
    "ArduRover",
    "ArduSub",
    "AntennaTracker",
    "Blimp",
];

/// What one of a person's own builds says of itself (S421), read from its
/// bytes and never run: ArduPilot keeps `ArduCopter V4.7.0-dev (1a2b3c4d)`
/// in every build, the words it sends in `AUTOPILOT_VERSION`.
///
/// # Errors
/// When the file cannot be read.
pub fn inspect(path: &Path) -> Result<SimInspectResult, String> {
    let cannot_read = |error: std::io::Error| format!("Can't read {}: {error}", path.display());
    let metadata = std::fs::metadata(path).map_err(cannot_read)?;
    if !metadata.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    let bytes = std::fs::read(path).map_err(cannot_read)?;
    let named = named_version(&bytes);
    Ok(SimInspectResult {
        firmware: named.as_ref().map(|n| n.0.clone()),
        version: named.as_ref().map(|n| n.1.clone()),
        commit: named.and_then(|n| n.2),
        size_bytes: metadata.len(),
        modified_at_us: metadata
            .modified()
            .ok()
            .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
            .and_then(|since| u64::try_from(since.as_micros()).ok()),
    })
}

/// A build's firmware, version and commit from its own words, the one that
/// names a commit first.
fn named_version(bytes: &[u8]) -> Option<(String, String, Option<String>)> {
    let mut plain = None;
    for name in SELF_NAMING_FIRMWARES {
        let needle = format!("{name} V");
        let mut from = 0;
        while let Some(at) = bytes[from..]
            .windows(needle.len())
            .position(|window| window == needle.as_bytes())
        {
            let start = from + at + needle.len();
            from = start;
            let text: String = bytes[start..]
                .iter()
                .take_while(|byte| byte.is_ascii_graphic() || **byte == b' ')
                .map(|byte| char::from(*byte))
                .collect();
            let (version, rest) = text.split_once(' ').unwrap_or((&text, ""));
            if !version.starts_with(|c: char| c.is_ascii_digit())
                || !version
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
            {
                continue;
            }
            let commit = rest
                .strip_prefix('(')
                .and_then(|r| r.get(..9))
                .and_then(|r| r.strip_suffix(')'))
                .filter(|hash| hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()));
            match commit {
                Some(hash) => {
                    return Some((name.to_owned(), version.to_owned(), Some(hash.to_owned())));
                }
                None => {
                    plain.get_or_insert_with(|| (name.to_owned(), version.to_owned(), None));
                }
            }
        }
    }
    plain
}

/// What says which of ArduPilot's own gimbals a build can simulate.
type OwnGimbalsOf<'a> = &'a dyn Fn(&Path) -> Result<Vec<ArdupilotGimbalDto>, String>;

/// [`probe`], with the build's own gimbals from `own_gimbals`: the daemon's
/// scan keeps them from one scan to the next, where [`probe`] reads the build.
fn probe_found(path: &Path, own_gimbals: OwnGimbalsOf) -> Result<SimBinary, String> {
    let name = path
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name == PX4 {
        return probe_px4(path);
    }
    let (program, vehicles) = PROGRAMS
        .iter()
        .filter(|(program, _)| name.starts_with(program))
        .max_by_key(|(program, _)| program.len())
        .map(|(program, vehicles)| (*program, vehicles.to_vec()))
        .ok_or_else(|| {
            format!(
                "{} is not arducopter, arduplane, ardurover, ardusub, blimp or px4",
                path.display()
            )
        })?;
    probe_ardupilot(path, program, vehicles, None, own_gimbals)
}

/// The ArduPilot program a build is named for, and what it flies:
/// `arducopter`, `arduplane.exe`. None for a name that is none of them.
fn named_program(path: &Path) -> Option<(&'static str, &'static [SimVehicleDto])> {
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    PROGRAMS
        .iter()
        .filter(|(program, _)| name.starts_with(program))
        .max_by_key(|(program, _)| program.len())
        .copied()
}

/// The firmware name each of ArduPilot's programs holds before its version,
/// as `ArduCopter V4.6.3`. A helicopter's build holds `arducopter`'s too.
const FIRMWARE_NAMES: [(&str, &str); 5] = [
    ("ArduCopter V", "arducopter"),
    ("ArduPlane V", "arduplane"),
    ("ArduRover V", "ardurover"),
    ("ArduSub V", "ardusub"),
    ("Blimp V", "blimp"),
];

/// The ArduPilot program a build of the person's own is, and what it flies.
/// Its file's name can be anything, so the firmware name the build holds
/// as text decides (`ArduCopter V4.6.3`). Only when it holds none, or more
/// than one, does the file's name. The helicopter build is told by its
/// name, `arducopter-heli`, since it holds `arducopter`'s firmware name.
/// None when neither tells. Nothing is run.
///
/// # Errors
/// When the build's file cannot be read.
fn own_program(path: &Path) -> Result<Option<(&'static str, &'static [SimVehicleDto])>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut held: Vec<&str> = Vec::new();
    for text in bytes.split(|byte| *byte == 0) {
        for (firmware, program) in FIRMWARE_NAMES {
            if text
                .strip_prefix(firmware.as_bytes())
                .is_some_and(|version| version.first().is_some_and(u8::is_ascii_digit))
                && !held.contains(&program)
            {
                held.push(program);
            }
        }
    }
    let named = named_program(path);
    let program = match held.as_slice() {
        ["arducopter"] if named.is_some_and(|(name, _)| name.starts_with("arducopter")) => {
            return Ok(named);
        }
        [program] => *program,
        _ => return Ok(named),
    };
    Ok(PROGRAMS.iter().find(|(name, _)| *name == program).copied())
}

/// [`own_program`], as `sim/ownBuild` answers it.
///
/// # Errors
/// When the build's file cannot be read.
pub fn own_build(path: &Path) -> Result<SimOwnBuildResult, String> {
    Ok(match own_program(path)? {
        Some((program, vehicles)) => SimOwnBuildResult {
            program: Some(program.to_owned()),
            vehicles: vehicles.to_vec(),
        },
        None => SimOwnBuildResult {
            program: None,
            vehicles: Vec::new(),
        },
    })
}

fn does_not_fly(program: &str, vehicle: SimVehicle) -> String {
    let vehicle = vehicle_name(vehicle);
    format!(
        "This build is {program}, which cannot fly a {vehicle}. Choose a vehicle {program} flies, or a build that flies a {vehicle}."
    )
}

/// A directly supplied executable need not be named like a catalogue build
/// or ship a frame table. Its selected vehicle and frame are explicit.
fn probe_own(
    path: &Path,
    autopilot: SimAutopilot,
    vehicle: SimVehicle,
    frame: Option<&str>,
) -> Result<SimBinary, String> {
    if autopilot == SimAutopilot::Px4 {
        return probe(path);
    }
    let wanted = dto_vehicle(vehicle);
    let (program, vehicles) = own_program(path)?
        .or_else(|| {
            PROGRAMS
                .iter()
                .find(|(_, vehicles)| vehicles.contains(&wanted))
                .copied()
        })
        .map(|(program, vehicles)| (program, vehicles.to_vec()))
        .ok_or("No ArduPilot simulator runs this vehicle")?;
    let usual = match vehicle {
        SimVehicle::Multicopter => "quad",
        SimVehicle::Plane => "plane",
        SimVehicle::Vtol => "quadplane",
        SimVehicle::Jet => JET_FRAME,
        SimVehicle::Rover => "rover",
        SimVehicle::Boat => "motorboat",
        SimVehicle::Submarine => "vectored",
        SimVehicle::Airship => "blimp",
    };
    probe_ardupilot(
        path,
        program,
        vehicles,
        Some(frame.unwrap_or(usual)),
        &own_gimbals_in,
    )
}

fn probe_ardupilot(
    path: &Path,
    program: &str,
    vehicles: Vec<SimVehicleDto>,
    own_frame: Option<&str>,
    own_gimbals: OwnGimbalsOf,
) -> Result<SimBinary, String> {
    let text = describe(path, "--list-models")?;
    let folder = path.parent().unwrap_or(Path::new("."));
    // An older build has no table inside; the catalogue ships its own.
    let table = frames(&text, program).or_else(|| {
        frames(
            &std::fs::read_to_string(folder.join(FRAME_TABLE)).ok()?,
            program,
        )
    });
    let (frames, default_frame) = match (table, own_frame) {
        (Some(table), _) => table,
        (None, Some(frame)) if !folder.join(FRAME_TABLE).exists() => {
            let usage = describe(path, "--help")?;
            if !["--model", "--home", "--instance", "--serial0"]
                .iter()
                .all(|option| has_option(&usage, option))
            {
                return Err(format!(
                    "{} does not describe an ArduPilot SITL executable",
                    path.display()
                ));
            }
            (vec![frame.to_owned()], frame.to_owned())
        }
        _ => {
            return Err(format!(
                "{} is not a SITL build with its frame table: build it from its ArduPilot checkout with `uxduck sim build <checkout>`",
                path.display()
            ));
        }
    };
    let build: Option<CatalogueBuild> = std::fs::read(folder.join(BUILD_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    Ok(SimBinary {
        path: path.display().to_string(),
        autopilot: SimAutopilotDto::Ardupilot,
        program: program.to_owned(),
        vehicles,
        frames,
        default_frame,
        version: build.as_ref().map(|b| b.version.clone()),
        catalogue_id: build.map(|b| b.id),
        ardupilot_gimbals: own_gimbals(path)?,
    })
}

/// Read the selected vehicle's frame table without starting a simulation.
/// # Errors
/// When the executable cannot be probed or a supplied table is invalid.
pub fn inspect_frames(
    params: &uxduck_contracts::dto::sim::SimFramesParams,
) -> Result<uxduck_contracts::dto::sim::SimFramesResult, String> {
    let path = Path::new(params.binary.trim());
    if !path.is_absolute() || !path.is_file() {
        return Err("Choose the full path to an existing simulator executable.".into());
    }
    let (program, _) = PROGRAMS
        .iter()
        .find(|(_, vehicles)| vehicles.contains(&params.vehicle))
        .ok_or("No ArduPilot simulator runs this vehicle")?;
    let text = describe(path, "--list-models")?;
    let table = if let Some(table) = frames(&text, program) {
        Some(table)
    } else {
        let file = path.parent().unwrap_or(Path::new(".")).join(FRAME_TABLE);
        match std::fs::read_to_string(&file) {
            Ok(text) => Some(frames(&text, program).ok_or_else(|| {
                format!("{} has no valid frame table for {program}", file.display())
            })?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format!("Cannot read {}: {error}", file.display())),
        }
    };
    let (frames, default_frame) = table.map_or_else(
        || (Vec::new(), None),
        |(frames, default)| (frames, Some(default)),
    );
    Ok(uxduck_contracts::dto::sim::SimFramesResult {
        reading: false,
        frames,
        default_frame,
    })
}

/// Runs a build with one argument and returns what it printed, or an error
/// when it does not run or does not finish in time.
fn describe(path: &Path, argument: &str) -> Result<String, String> {
    let mut child = command(path)
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", path.display()))?;
    let mut stdout = child.stdout.take().ok_or("no output")?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = std::time::Instant::now() + PROBE_TIMEOUT;
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{} did not describe itself", path.display()));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if let Some(why) = refused_by_windows(path, status.code()) {
        return Err(why);
    }
    Ok(reader.join().unwrap_or_default())
}

/// Code Integrity's refusals of an unsigned file: Smart App Control or App
/// Control blocked it (`STATUS_SYSTEM_INTEGRITY_POLICY_VIOLATION`), or its
/// signature could not be verified (`STATUS_INVALID_IMAGE_HASH`).
const UNTRUSTED_FILE: [u32; 2] = [0xC0E9_0002, 0xC000_0428];

/// Why Windows would not run a program, from its exit code. A program
/// Windows could not load, such as a build whose `cygwin1.dll` Smart App
/// Control blocked, ends with an NTSTATUS error code rather than one of its
/// own. A build that printed nothing that way must not count as found
/// because the catalogue shipped its frame table beside it.
fn refused_by_windows(path: &Path, code: Option<i32>) -> Option<String> {
    let code = code?.cast_unsigned();
    if code < 0xC000_0000 {
        return None;
    }
    let name = path.display();
    Some(if UNTRUSTED_FILE.contains(&code) {
        format!(
            "Windows blocked {name}, or a file it loads, because it could not confirm who published it. Use a signed simulator, such as the latest one from the simulator catalogue."
        )
    } else {
        format!("Windows could not run {name} (error 0x{code:08X}).")
    })
}

fn has_option(usage: &str, option: &str) -> bool {
    usage
        .split(|c: char| c.is_whitespace() || c == '|')
        .any(|word| word == option)
}

fn require_local_only(usage: &str) -> Result<(), String> {
    if has_option(usage, "--local-only") {
        Ok(())
    } else {
        Err("This build does not support local-only connections. To run it, select Allow network access for this build in New simulation › Advanced, or use `uxduck sim start --binary <path> --allow-network`. Other computers on your network may be able to connect and control it. Choose Latest available for a build that keeps its connections on this computer.".into())
    }
}

/// Beside a build of your own, the choice `uxduck sim build --allow-network`
/// records to start it without the local-only network patch (S258).
pub const ALLOW_NETWORK: &str = "allow-network";

/// `--local-only` for a build that keeps to this computer. One without it
/// starts only with explicit per-simulation consent or the existing
/// `uxduck sim build --allow-network` marker.
fn local_only_args(path: &Path, allow_network: bool) -> Result<Vec<String>, String> {
    match require_local_only(&describe(path, "--help")?) {
        Ok(()) => Ok(vec!["--local-only".into()]),
        Err(_)
            if allow_network
                || path
                    .parent()
                    .is_some_and(|f| f.join(ALLOW_NETWORK).is_file()) =>
        {
            tracing::warn!(path = %path.display(), "starting an own build with explicitly allowed network access");
            Ok(Vec::new())
        }
        Err(error) => Err(error),
    }
}

/// An ArduPilot build started outside the daemon (`uxduck dev sitl`), for
/// trying what only an ordinary link does, such as MAVLink signing (S461):
/// SERIAL1 sends to `udp`, where a UDP link listens, and SERIAL0 stays a
/// TCP port that ArduPilot treats as USB, taking unsigned messages, for
/// getting back in. Returns the program and its arguments.
///
/// # Errors
/// No ArduPilot build (of `program`, when given), a frame it lacks, or a
/// build that cannot be kept to this computer.
pub fn standalone_ardupilot(
    builds: &[SimBinary],
    program: Option<&str>,
    frame: Option<&str>,
    instance: u8,
    udp: &str,
    wipe: bool,
) -> Result<(String, Vec<String>), String> {
    let build = builds
        .iter()
        .find(|b| b.program != PX4 && program.is_none_or(|p| b.program == p))
        .ok_or_else(|| {
            format!(
                "No {} SITL build. `uxduck sim catalogue` lists the builds for this computer and `uxduck sim download <id>` installs one",
                program.unwrap_or("ArduPilot")
            )
        })?;
    let frame = frame.unwrap_or(&build.default_frame);
    if !build.frames.iter().any(|f| f == frame) {
        return Err(format!(
            "{} has no frame {frame}; it has {}",
            build.program,
            build.frames.join(", ")
        ));
    }
    let (model, defaults) = model_and_defaults(build, frame, None);
    let mut args = local_only_args(Path::new(&build.path), false)?;
    args.extend([
        format!("--model={model}"),
        format!("--instance={instance}"),
        format!("--sysid={}", instance + 1),
        "--serial0=tcp:0".into(),
        format!("--serial1=udpclient:{udp}"),
        "--serial2=none".into(),
    ]);
    if wipe {
        args.push("--wipe".into());
    }
    if let Some(defaults) = defaults {
        args.push(format!("--defaults={defaults}"));
    }
    Ok((build.path.clone(), args))
}

/// Starts a build as UXDuck starts it, with `--local-only`, in `directory`,
/// and checks its MAVLink port listens on this computer only: a
/// connection from `network`, this computer's own address on its
/// network, is refused (S258).
pub fn check_local_only(
    build: &SimBinary,
    directory: &Path,
    network: std::net::IpAddr,
) -> Result<(), String> {
    require_local_only(&describe(Path::new(&build.path), "--help")?)?;
    let instance = (0..10u8)
        .find(|i| crate::ports::tcp_port_free(BASE_PORT + 10 * u16::from(*i)))
        .ok_or("no simulator port is free on this computer")?;
    let port = BASE_PORT + 10 * u16::from(instance);
    let (model, defaults) = model_and_defaults(build, &build.default_frame, None);
    let mut args = vec![
        "--local-only".to_owned(),
        format!("--model={model}"),
        format!("--instance={instance}"),
        "--serial0=tcp:0:wait".into(),
        "--serial1=none".into(),
        "--serial2=none".into(),
    ];
    if let Some(defaults) = defaults {
        args.push(format!("--defaults={defaults}"));
    }
    let mut child = command(Path::new(&build.path))
        .args(&args)
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", build.path))?;
    let result = listens_locally(port, network);
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn listens_locally(port: u16, network: std::net::IpAddr) -> Result<(), String> {
    use std::net::{Ipv4Addr, SocketAddr, TcpStream};
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while crate::ports::tcp_port_free(port) {
        if std::time::Instant::now() > deadline {
            return Err(format!("the simulator did not open its port {port}"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let timeout = Duration::from_secs(2);
    if TcpStream::connect_timeout(&SocketAddr::new(network, port), timeout).is_ok() {
        return Err(format!(
            "the simulator took a connection from the network at {network}:{port}, so it is not local-only"
        ));
    }
    TcpStream::connect_timeout(&SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port), timeout)
        .map(|_| ())
        .map_err(|e| format!("the simulator refused a connection on this computer: {e}"))
}

/// A PX4 build: `px4 -h` shows it runs here, and its frames are the SIH
/// airframes in `etc/init.d-posix/airframes`, such as `10040_sihsim_quadx`,
/// named without the number and prefix. Gazebo's and the other
/// simulators' airframes are left out: UXDuck runs PX4 with SIH only.
fn probe_px4(path: &Path) -> Result<SimBinary, String> {
    let rootfs = path
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| format!("{} is not in a PX4 build", path.display()))?;
    let usage = describe(path, "-h")?;
    if !usage.contains("px4") {
        return Err(format!("{} is not PX4", path.display()));
    }
    let airframes = std::fs::read_dir(rootfs.join("etc/init.d-posix/airframes"))
        .map_err(|e| format!("{} has no airframes: {e}", rootfs.display()))?;
    let mut names: Vec<String> = airframes
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    let frames = px4_frames(&names);
    let mut vehicles = Vec::new();
    for vehicle in frames.iter().filter_map(|frame| px4_vehicle(frame)) {
        if !vehicles.contains(&vehicle) {
            vehicles.push(vehicle);
        }
    }
    let default_frame = frames
        .iter()
        .find(|frame| px4_vehicle(frame) == Some(SimVehicleDto::Multicopter))
        .or_else(|| frames.first())
        .cloned()
        .ok_or_else(|| format!("{} has no SIH airframes", rootfs.display()))?;
    // A catalogue build describes itself beside its `px4/` folder.
    let build: Option<CatalogueBuild> = [Some(rootfs), rootfs.parent()]
        .into_iter()
        .flatten()
        .find_map(|folder| std::fs::read(folder.join(BUILD_FILE)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(|build: &CatalogueBuild| build.program == PX4);
    // A local build's version, from `scripts/px4-sitl.sh`.
    let version = build.as_ref().map(|b| b.version.clone()).or_else(|| {
        std::fs::read_to_string(rootfs.join("version.txt"))
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    });
    Ok(SimBinary {
        path: path.display().to_string(),
        autopilot: SimAutopilotDto::Px4,
        program: PX4.to_owned(),
        vehicles,
        frames,
        default_frame,
        version,
        catalogue_id: build.map(|b| b.id),
        ardupilot_gimbals: Vec::new(),
    })
}

/// The SIH frames among PX4's airframe files, in their order: the part
/// after `sihsim_`, for files named `<number>_sihsim_<frame>` (not the
/// `.post` scripts beside some of them).
fn px4_frames(files: &[String]) -> Vec<String> {
    files
        .iter()
        .filter(|name| !name.contains('.'))
        .filter_map(|name| {
            let (number, model) = name.split_once('_')?;
            let frame = model.strip_prefix("sihsim_")?;
            (number.chars().all(|c| c.is_ascii_digit()) && !frame.is_empty())
                .then(|| frame.to_owned())
        })
        .filter(|frame| px4_vehicle(frame).is_some())
        .collect()
}

/// What a PX4 SIH frame flies, from its name: `quadx`, `hex`; `airplane`;
/// `xvert`, `standard_vtol`; `rover_ackermann`. An unknown one is not
/// offered.
fn px4_vehicle(frame: &str) -> Option<SimVehicleDto> {
    if frame.starts_with("rover") {
        Some(SimVehicleDto::Rover)
    } else if frame.starts_with("boat") {
        Some(SimVehicleDto::Boat)
    } else if frame.contains("vtol") || frame == "xvert" || frame.contains("tailsitter") {
        Some(SimVehicleDto::Vtol)
    } else if frame.contains("plane") {
        Some(SimVehicleDto::Plane)
    } else if ["quad", "hex", "octo"].iter().any(|p| frame.starts_with(p)) {
        Some(SimVehicleDto::Multicopter)
    } else {
        None
    }
}

/// What an `ArduPlane` or `ArduRover` frame flies, from its name, for the
/// two vehicles each build carries: a quadplane, `FireFly6` or tailsitter
/// is a VTOL, the rest of `ArduPlane`'s a plane; a motorboat or sailboat is
/// a boat, the rest of `ArduRover`'s a rover. A frame without lift motors
/// refuses a VTOL take-off. None for any other build.
pub fn ardupilot_vehicle(program: &str, frame: &str) -> Option<SimVehicleDto> {
    match program {
        "arduplane" => Some(
            if frame.starts_with("quadplane") || frame == "firefly" || frame.contains("tailsitter")
            {
                SimVehicleDto::Vtol
            } else {
                SimVehicleDto::Plane
            },
        ),
        "ardurover" => Some(
            if frame.starts_with("motorboat") || frame.starts_with("sailboat") {
                SimVehicleDto::Boat
            } else {
                SimVehicleDto::Rover
            },
        ),
        _ => None,
    }
}

/// Frames SITL cannot fly on its own, never offered: another simulator
/// (Gazebo, `JSBSim`, `CRRCSim`, `last_letter`, SCRIMMAGE, `AirSim`, ROS), a
/// peripheral process on its CAN bus or PPP link, or a Lua motor mixer in
/// its scripts folder (docs/simulation-frames.md, "Needs"). Started anyway,
/// `jsbsim` panics and never speaks.
const NEEDS_MORE: [&str; 20] = [
    "dotriaconta_octaquad_x",
    "hexadeca-octa",
    "hexadeca-octa-cwx",
    "IrisRos",
    "gazebo-iris",
    "airsim-copter",
    "scrimmage-copter",
    "quad-can",
    "copter-PPP",
    "copter-periph-compass",
    "quadplane-can",
    "quadplane-PPP",
    "gazebo-zephyr",
    "last_letter",
    "CRRCSim",
    "jsbsim",
    "scrimmage-plane",
    "gazebo-rover",
    "airsim-rover",
    "gazebo-bluerov2",
];

/// The frames whose build is `program`, and its default, from SITL's
/// `--list-models` (ArduPilot's `vehicleinfo.json`).
fn frames(list: &str, program: &str) -> Option<(Vec<String>, String)> {
    let table: Value = serde_json::from_str(list).ok()?;
    let target = format!("bin/{program}");
    let mut frames = Vec::new();
    let mut default_frame = None;
    for vehicle in table.as_object()?.values() {
        let Some(all) = vehicle.get("frames").and_then(Value::as_object) else {
            continue;
        };
        let before = frames.len();
        for (name, frame) in all {
            if frame.get("waf_target").and_then(Value::as_str) == Some(target.as_str())
                && !NEEDS_MORE.contains(&name.as_str())
            {
                frames.push(name.clone());
            }
        }
        if frames.len() > before && default_frame.is_none() {
            default_frame = vehicle
                .get("default_frame")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
    }
    let default_frame = default_frame.or_else(|| frames.first().cloned())?;
    Some((frames, default_frame))
}

/// The launchers SITL's plane model reads from the end of a frame's name
/// (`SIM_Plane.cpp`): a catapult, a bungee, or a throw by hand. None is in
/// the frame table. Servo output 7 above 1700 µs releases the plane.
pub const LAUNCHERS: [&str; 3] = ["catapult", "bungee", "throw"];

/// The listed frame under a launcher, `plane-elevon` for
/// `plane-elevon-catapult`: only `ArduPlane`'s fixed-wing `plane` frames
/// have one; a tailsitter takes off standing up.
fn launcher_base<'a>(build: &SimBinary, frame: &'a str) -> Option<&'a str> {
    let (base, launcher) = frame.rsplit_once('-')?;
    (build.program == "arduplane"
        && LAUNCHERS.contains(&launcher)
        && base.starts_with("plane")
        && base != "plane-tailsitter"
        && build.frames.iter().any(|f| f == base))
    .then_some(base)
}

/// What a frame runs as `--model`, and the defaults to pass with it. As
/// `sim_vehicle.py` does, a frame the table gives a physics model of its
/// own runs that: `freestyle` is `X:@ROMFS/models/freestyle.json`, which
/// SITL also finds the frame's defaults by. SITL finds defaults by the
/// exact name only, so a plane on a launcher, or a frame flying a physics
/// model file of the person's own, is given its listed frame's (`launcher`).
fn model_and_defaults(
    build: &SimBinary,
    frame: &str,
    launcher: Option<&str>,
) -> (String, Option<String>) {
    let path = Path::new(&build.path);
    let folder = path.parent().unwrap_or(Path::new("."));
    let read = |text: Option<String>| text.and_then(|t| serde_json::from_str::<Value>(&t).ok());
    // The binary's own table, or for an older build the catalogue's.
    let embedded = read(describe(path, "--list-models").ok());
    let shipped = read(std::fs::read_to_string(folder.join(FRAME_TABLE)).ok());
    let model = [&embedded, &shipped]
        .into_iter()
        .flatten()
        .find_map(|table| {
            frame_entry(table, &build.program, frame)?
                .get("model")?
                .as_str()
        })
        .unwrap_or(frame)
        .to_owned();
    let defaults = match launcher {
        Some(base) => embedded
            .as_ref()
            .and_then(|table| embedded_defaults(table, &build.program, base))
            .or_else(|| {
                let table = shipped.as_ref()?;
                shipped_defaults(table, folder, &build.program, base)
            }),
        None => shipped
            .as_ref()
            .and_then(|table| shipped_defaults(table, folder, &build.program, frame)),
    };
    (model, defaults)
}

/// The physics model a frame flies when the person gives a file of their
/// own, as `X:/path/quad.json`: copied into the simulator's working
/// directory under UXDuck's name, since `ArduPlane` reads its variants from
/// anywhere in the model's text and a path holding `-ice` or `-3d` would
/// change how it flies. Only ArduPilot's multicopter, plane and VTOL
/// physics read one. A name with no path is SITL's own, from the models
/// built into it, as SITL takes it.
fn own_physics(
    directory: &Path,
    program: &str,
    listed: &str,
    model: &str,
    file: &str,
) -> Result<String, String> {
    if !Path::new(file).is_absolute() {
        return Ok(format!("{listed}:{file}"));
    }
    if program != "arducopter" && program != "arduplane" {
        return Err(format!(
            "{program} has no physics that reads a model file. ArduPilot's multicopter, plane and VTOL physics do"
        ));
    }
    if model.contains(':') {
        return Err(format!(
            "{listed} already flies its own physics model. Choose the frame it is built on, such as X, for yours"
        ));
    }
    let (text, _) = read_physics_model(file)?;
    let path = directory.join(OWN_PHYSICS);
    std::fs::write(&path, &text)
        .map_err(|error| format!("cannot write the physics model {}: {error}", path.display()))?;
    Ok(format!("{model}:{OWN_PHYSICS}"))
}

/// A physics model file of the person's own, and the values it sets, read
/// as a simulation starting with it reads it.
fn read_physics_model(file: &str) -> Result<(Vec<u8>, serde_json::Map<String, Value>), String> {
    let cannot_read =
        |error: std::io::Error| format!("Can't read the physics model {file}: {error}");
    if !std::fs::metadata(file).map_err(cannot_read)?.is_file() {
        return Err(format!("{file} is not a regular file"));
    }
    let text = std::fs::read(file).map_err(cannot_read)?;
    let mut json = text.clone();
    // AP_JSON::load_json blanks everything from each '#' to a CR or LF.
    for line in json.split_mut(|byte| matches!(byte, b'\r' | b'\n')) {
        if let Some(start) = line.iter().position(|&byte| byte == b'#') {
            line[start..].fill(b' ');
        }
    }
    let values = serde_json::from_slice(&json)
        .map_err(|error| format!("{file} is not a JSON physics model: {error}"))?;
    Ok((text, values))
}

/// Whether a physics model of the person's own, saved by its full path,
/// can be read and is a JSON object, without starting anything.
///
/// # Errors
/// When the path is not a full one, or the file cannot be read or is not
/// a JSON object.
pub fn inspect_model(file: &str) -> Result<SimInspectModelResult, String> {
    if !Path::new(file).is_absolute() {
        return Err(format!(
            "{file} is not a full path. Give the file's full path on the computer running UXDuck"
        ));
    }
    let (_, values) = read_physics_model(file)?;
    Ok(SimInspectModelResult {
        values: u32::try_from(values.len()).unwrap_or(u32::MAX),
    })
}

/// A frame's default parameter files from the table built into the
/// binary, as `--defaults` takes them from its ROMFS.
fn embedded_defaults(table: &Value, program: &str, frame: &str) -> Option<String> {
    let files: Vec<String> = default_files(table, program, frame)?
        .iter()
        .map(|name| format!("@ROMFS/{name}"))
        .collect();
    (!files.is_empty()).then(|| files.join(","))
}

/// For an older build, its frame's default parameter files from the table
/// the catalogue shipped beside it, as `--defaults` takes them.
fn shipped_defaults(table: &Value, folder: &Path, program: &str, frame: &str) -> Option<String> {
    let paths: Vec<String> = default_files(table, program, frame)?
        .iter()
        .map(|name| {
            folder
                .join("defaults")
                .join(Path::new(name).file_name().unwrap_or_default())
        })
        .filter(|path| path.is_file())
        .map(|path| path.display().to_string())
        .collect();
    (!paths.is_empty()).then(|| paths.join(","))
}

/// A frame's entry in a frame table, for this build.
fn frame_entry<'a>(table: &'a Value, program: &str, frame: &str) -> Option<&'a Value> {
    let target = format!("bin/{program}");
    table.as_object()?.values().find_map(|vehicle| {
        let entry = vehicle.get("frames")?.get(frame)?;
        (entry.get("waf_target")?.as_str()? == target).then_some(entry)
    })
}

/// A frame's default parameter files in a frame table, as named there.
fn default_files(table: &Value, program: &str, frame: &str) -> Option<Vec<String>> {
    match frame_entry(table, program, frame)?.get("default_params_filename")? {
        Value::String(one) => Some(vec![one.clone()]),
        Value::Array(many) => Some(
            many.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect(),
        ),
        _ => None,
    }
}

/// A build's command: on Windows its folder goes first on `PATH`, where a
/// Cygwin build keeps `cygwin1.dll`.
fn command(path: &Path) -> Command {
    let mut command = Command::new(path);
    if cfg!(windows)
        && let Some(folder) = path.parent()
    {
        let mut paths = vec![folder.to_owned()];
        if let Some(existing) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            command.env("PATH", joined);
        }
    }
    command
}

/// Starts a console program without a console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A simulated vehicle's guard process. Dropping it closes the guard's
/// stdin, and the guard stops the build.
#[derive(Debug)]
pub struct Running {
    active: Option<ActiveSimulation>,
    guard: Option<Child>,
    stdin: Option<ChildStdin>,
    /// The build's output, for a line on why it stopped.
    log: PathBuf,
}

/// Keeps cleanup away from a process until it has actually exited.
#[derive(Debug)]
struct ActiveSimulation {
    active: Arc<Mutex<HashSet<String>>>,
    id: String,
    guards: Arc<Mutex<HashSet<u32>>>,
    guard_pid: u32,
}

impl Drop for ActiveSimulation {
    fn drop(&mut self) {
        self.active
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        self.guards
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.guard_pid);
    }
}

impl Running {
    /// `env` reaches the build through the guard; PX4 takes its airframe,
    /// place and speed that way.
    fn start(
        program: &Path,
        args: &[String],
        directory: &Path,
        env: &[(String, String)],
    ) -> Result<Self, String> {
        let me = std::env::current_exe().map_err(|e| format!("cannot find uxduck: {e}"))?;
        let log = directory.join("sitl.log");
        let mut guard = Command::new(me);
        guard
            // An airframe set by number would win over the chosen frame.
            .env_remove("PX4_SYS_AUTOSTART")
            .envs(env.iter().map(|(k, v)| (k, v)));
        // Its own process group, so Ctrl-C in the daemon's terminal does
        // not end the build before the daemon lets go of it: a build that
        // stops on its own is reported as stopped.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            guard.process_group(0);
        }
        // On Windows, a console of its own with no window, which the build
        // shares: a daemon with no console would otherwise give each one a
        // window, and Ctrl-C in a daemon's terminal does not reach it.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            guard.creation_flags(CREATE_NO_WINDOW);
        }
        let mut guard = guard
            .args(["dev", "sim-guard", "--log"])
            .arg(&log)
            .arg("--")
            .arg(program)
            .args(args)
            .current_dir(directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
        let stdin = guard.stdin.take();
        Ok(Self {
            active: None,
            guard: Some(guard),
            stdin,
            log,
        })
    }

    /// Whether the build has stopped on its own, without being asked: its
    /// guard's exit status, whose code is the build's. Checked without
    /// waiting.
    pub fn exited(&mut self) -> Option<std::process::ExitStatus> {
        let guard = self.guard.as_mut()?;
        match guard.try_wait() {
            Ok(Some(status)) => Some(status),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(%error, "cannot check a simulator's guard");
                None
            }
        }
    }

    /// The link's words for a build that stopped on its own (see
    /// [`stopped_detail`]), with the last line of its output.
    #[must_use]
    pub fn stopped_detail(&self, started: bool, status: std::process::ExitStatus) -> String {
        stopped_detail(started, status.code(), last_line(&self.log).as_deref())
    }
}

/// The longest status detail that a line of the build's output is added to.
const STOPPED_DETAIL_MAX: usize = 160;

/// What a simulator link says when its build stopped on its own: that it
/// did not start, if it never connected, or that it stopped, with its exit
/// code and, when that keeps it to a short line, the last thing it printed.
#[must_use]
pub fn stopped_detail(started: bool, code: Option<i32>, last_line: Option<&str>) -> String {
    let what = if started {
        "The simulator stopped"
    } else {
        "The simulator did not start"
    };
    let plain = match code {
        Some(code) => format!("{what} (exit code {code})"),
        None => what.to_owned(),
    };
    match last_line.map(str::trim).filter(|line| !line.is_empty()) {
        Some(line) if plain.len() + 2 + line.len() <= STOPPED_DETAIL_MAX => {
            format!("{plain}: {line}")
        }
        _ => format!("{plain}."),
    }
}

/// The last line with something on it in a build's output, read from the
/// end of the file only.
fn last_line(log: &Path) -> Option<String> {
    use std::io::{Seek, SeekFrom};
    const TAIL: u64 = 4096;
    let mut file = std::fs::File::open(log).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let text = String::from_utf8_lossy(&tail);
    let line = text.lines().map(str::trim).rfind(|line| !line.is_empty())?;
    Some(
        line.chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
    )
}

impl Running {
    /// Freezes the build where it is, or lets it run again (`sim/pause`),
    /// through its guard: SITL's clock is its own, so a build that runs no
    /// code runs no time, and catches up at most a tenth of a second when
    /// it runs again.
    ///
    /// # Errors
    /// When the guard has gone.
    pub fn pause(&mut self, paused: bool) -> Result<(), String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "the simulator has stopped".to_owned())?;
        stdin
            .write_all(if paused { PAUSE } else { RESUME })
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("the simulator's guard has stopped: {e}"))
    }

    /// Stops the build and waits until it is gone, so another can take its
    /// ports: a simulation started again on the same link (`sim/restart`).
    /// The guard reaps the build before it exits; a guard that does not
    /// exit within a few seconds is killed.
    pub fn stop(mut self) {
        drop(self.stdin.take());
        let Some(mut guard) = self.guard.take() else {
            return;
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match guard.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = guard.kill();
                    let _ = guard.wait();
                    return;
                }
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // The guard stops the build when its stdin closes, then exits; it
        // is reaped off the data plane's task.
        drop(self.stdin.take());
        if let Some(mut guard) = self.guard.take() {
            let active = self.active.take();
            std::thread::spawn(move || {
                let _ = guard.wait();
                drop(active);
            });
        }
    }
}

/// What the daemon writes to a guard's stdin to freeze its build, and to
/// let it run again.
const PAUSE: &[u8] = b"p";
const RESUME: &[u8] = b"r";

/// What a guard hears on its stdin.
enum Order {
    Pause,
    Resume,
    Closed,
}

/// `uxduck dev sim-guard`: runs a build and stops it when stdin closes,
/// which happens when the daemon lets go of it or dies; a paused build is
/// stopped all the same. [`PAUSE`] and [`RESUME`] on stdin freeze the
/// build and let it run again. Returns the exit
/// code to end with: the build's own when it stops by itself (128 plus the
/// signal when one ended it), 0 when it was stopped, 1 when it could not
/// start, with why at the end of the log.
#[must_use]
pub fn guard(log: &Path, program: &Path, args: &[String]) -> i32 {
    let output = std::fs::File::create(log).and_then(|out| Ok((out.try_clone()?, out)));
    let Ok((stdout, stderr)) = output else {
        return 1;
    };
    let mut child = match command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            if let Ok(mut out) = std::fs::OpenOptions::new().append(true).open(log) {
                let name = program.file_name().unwrap_or(program.as_os_str());
                let _ = writeln!(out, "Cannot run {}: {error}", name.to_string_lossy());
            }
            return 1;
        }
    };
    let (orders, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0u8; 64];
        let mut stdin = std::io::stdin().lock();
        while let Ok(n) = stdin.read(&mut buffer)
            && n > 0
        {
            for byte in &buffer[..n] {
                let order = match *byte {
                    b'p' => Order::Pause,
                    b'r' => Order::Resume,
                    _ => continue,
                };
                let _ = orders.send(order);
            }
        }
        let _ = orders.send(Order::Closed);
    });
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return exit_code(status);
        }
        match heard.recv_timeout(Duration::from_millis(200)) {
            Ok(Order::Closed) => {
                // A stopped build is killed all the same.
                let _ = child.kill();
                let _ = child.wait();
                return 0;
            }
            Ok(order @ (Order::Pause | Order::Resume)) => {
                let paused = matches!(order, Order::Pause);
                if let Err(error) = suspend(&child, paused)
                    && let Ok(mut out) = std::fs::OpenOptions::new().append(true).open(log)
                {
                    let what = if paused { "pause" } else { "resume" };
                    let _ = writeln!(out, "Cannot {what} the simulator: {error}");
                }
            }
            Err(_) => {}
        }
    }
}

/// Stops a build's process where it is, or lets it run on.
#[cfg(unix)]
fn suspend(child: &Child, paused: bool) -> std::io::Result<()> {
    use rustix::process::{Pid, Signal, kill_process};
    let signal = if paused { Signal::STOP } else { Signal::CONT };
    kill_process(Pid::from_child(child), signal).map_err(Into::into)
}

/// Suspends or resumes each thread of a build's process: Windows has no
/// signal that stops a whole process.
#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Win32 thread enumeration and suspension require raw handles and a sized entry"
)]
fn suspend(child: &Child, paused: bool) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
    };
    let pid = child.id();
    // SAFETY: the snapshot is checked before use; thread entry pointers refer to
    // initialized local storage with dwSize set. Only handles returned by Win32
    // are used, and every successfully opened handle is closed before returning.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = u32::try_from(std::mem::size_of::<THREADENTRY32>()).unwrap_or(u32::MAX);
        let mut found = Thread32First(snapshot, &raw mut entry) != 0;
        let mut result = Ok(());
        while found {
            if entry.th32OwnerProcessID == pid {
                let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                if thread.is_null() {
                    result = Err(std::io::Error::last_os_error());
                } else {
                    let count = if paused {
                        SuspendThread(thread)
                    } else {
                        ResumeThread(thread)
                    };
                    if count == u32::MAX {
                        result = Err(std::io::Error::last_os_error());
                    }
                    CloseHandle(thread);
                }
            }
            found = Thread32Next(snapshot, &raw mut entry) != 0;
        }
        CloseHandle(snapshot);
        result
    }
}

/// A build's exit status as an exit code to pass on: its own, or as a
/// shell gives it, 128 plus the signal that ended it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_own_build_names_its_firmware_version_and_commit_without_running() {
        let folder = tempfile::tempdir().unwrap();
        let build = folder.path().join("arducopter");
        let mut bytes = vec![0x7f, b'E', b'L', b'F', 0, 1, 2];
        bytes.extend_from_slice(
            b"ArduCopter V4.7.0-dev\0\x01ArduCopter V4.7.0-dev (1a2b3c4d)\0more",
        );
        std::fs::write(&build, &bytes).unwrap();
        let found = inspect(&build).unwrap();
        assert_eq!(found.firmware.as_deref(), Some("ArduCopter"));
        assert_eq!(found.version.as_deref(), Some("4.7.0-dev"));
        assert_eq!(found.commit.as_deref(), Some("1a2b3c4d"));
        assert_eq!(found.size_bytes, bytes.len() as u64);
        assert!(found.modified_at_us.is_some());

        std::fs::write(&build, b"\0ArduPlane V4.6.2\0").unwrap();
        let found = inspect(&build).unwrap();
        assert_eq!(found.firmware.as_deref(), Some("ArduPlane"));
        assert_eq!(found.version.as_deref(), Some("4.6.2"));
        assert_eq!(found.commit, None);

        std::fs::write(&build, b"not a build").unwrap();
        let found = inspect(&build).unwrap();
        assert_eq!(
            (found.firmware, found.version, found.commit),
            (None, None, None)
        );

        let missing = inspect(&folder.path().join("gone")).unwrap_err();
        assert!(missing.starts_with("Can't read "), "{missing}");
        assert!(
            inspect(folder.path())
                .unwrap_err()
                .ends_with("is not a file")
        );
    }

    #[cfg(unix)]
    fn description_fixture(program: &Path) -> PathBuf {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/sim/fixtures/describe.sh");
        assert!(
            fixture.is_file(),
            "missing simulator fixture: {}",
            fixture.display()
        );
        std::os::unix::fs::symlink(fixture, program).unwrap();
        program.with_extension("help")
    }

    #[cfg(unix)]
    #[test]
    fn custom_frame_lists_come_from_the_executable_or_its_companion() {
        use uxduck_contracts::dto::sim::SimFramesParams;
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("renamed-controller");
        let output = description_fixture(&program);
        let table = r#"{"ArduCopter":{"default_frame":"X","frames":{"X":{"waf_target":"bin/arducopter"},"fork-quad":{"waf_target":"bin/arducopter"}}}}"#;
        std::fs::write(&output, table).unwrap();
        let params = SimFramesParams {
            binary: program.display().to_string(),
            vehicle: SimVehicleDto::Multicopter,
            refresh: true,
        };
        let embedded = inspect_frames(&params).unwrap();
        assert_eq!(embedded.frames, ["X", "fork-quad"]);
        assert_eq!(embedded.default_frame.as_deref(), Some("X"));
        std::fs::write(&output, "unrecognised option --list-models\n").unwrap();
        assert!(inspect_frames(&params).unwrap().frames.is_empty());
        let companion = folder.path().join(FRAME_TABLE);
        std::fs::write(&companion, table).unwrap();
        assert_eq!(inspect_frames(&params).unwrap(), embedded);
        std::fs::write(&companion, "broken metadata").unwrap();
        assert!(
            inspect_frames(&params)
                .unwrap_err()
                .contains("no valid frame table")
        );
        assert!(
            inspect_frames(&SimFramesParams {
                binary: "/missing/simulator".into(),
                ..params
            })
            .unwrap_err()
            .contains("existing simulator executable")
        );
    }

    #[cfg(unix)]
    #[test]
    fn frame_probe_runs_in_background_and_polling_never_executes_a_file() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("controller");
        let output = description_fixture(&program);
        std::fs::write(output, "no frame table\n").unwrap();
        std::fs::write(program.with_extension("delay"), "0.1").unwrap();
        let manager = Simulators::new(folder.path());
        let mut params = SimFramesParams {
            binary: program.display().to_string(),
            vehicle: SimVehicleDto::Multicopter,
            refresh: false,
        };
        assert!(manager.read_frames(&params).is_err());
        params.refresh = true;
        assert!(manager.read_frames(&params).unwrap().reading);
        params.refresh = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while manager.read_frames(&params).unwrap().reading {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::remove_file(program).unwrap();
        assert!(
            manager.read_frames(&params).unwrap().frames.is_empty(),
            "polling uses the completed result without executing again"
        );
        params.binary = "/another/controller".into();
        assert!(manager.read_frames(&params).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn an_unpatched_build_needs_explicit_network_consent() {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("arducopter");
        let help = description_fixture(&program);
        std::fs::write(&help, "--serial0 device --model model\n").unwrap();
        let error = local_only_args(&program, false).unwrap_err();
        assert!(
            error.contains("Allow network access for this build"),
            "{error}"
        );
        assert!(local_only_args(&program, true).unwrap().is_empty());
        assert!(
            !folder.path().join(ALLOW_NETWORK).exists(),
            "consent is not written beside the build"
        );
        std::fs::write(folder.path().join(ALLOW_NETWORK), "").unwrap();
        assert!(local_only_args(&program, false).unwrap().is_empty());
        std::fs::write(&help, "--local-only restrict sockets to localhost\n").unwrap();
        for allowed in [false, true] {
            assert_eq!(
                local_only_args(&program, allowed).unwrap(),
                ["--local-only"]
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_own_standalone_build_uses_its_selected_vehicle_and_frame() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("my-flight-controller");
        let output = description_fixture(&path);
        let status = path.with_extension("status");
        std::fs::write(
            &output,
            "--model|-M MODEL --home|-O HOME --instance|-I N --serial0 device\n",
        )
        .unwrap();
        std::fs::write(&status, "1").unwrap();
        let build = probe_own(
            &path,
            SimAutopilot::Ardupilot,
            SimVehicle::Multicopter,
            Some("X"),
        )
        .unwrap();
        assert_eq!(build.program, "arducopter");
        assert_eq!(build.frames, ["X"]);
        assert_eq!(build.default_frame, "X");
        assert_eq!(
            probe_own(&path, SimAutopilot::Ardupilot, SimVehicle::Vtol, None)
                .unwrap()
                .default_frame,
            "quadplane"
        );
        assert!(probe(&path).is_err(), "catalogue discovery stays strict");
        std::fs::write(&output, "--model-disabled --home --instance --serial0\n").unwrap();
        std::fs::write(status, "0").unwrap();
        assert!(
            probe_own(
                &path,
                SimAutopilot::Ardupilot,
                SimVehicle::Multicopter,
                None
            )
            .unwrap_err()
            .contains("ArduPilot SITL")
        );
    }

    /// ADR-0063 Y4: what a build can simulate is read from its file, where
    /// each device's name stands whole, and nothing is run.
    #[test]
    fn a_builds_own_gimbals_are_the_device_names_its_file_holds_whole() {
        use ArdupilotGimbalDto::{AvtCm62, Viewpro};
        let folder = tempfile::tempdir().unwrap();
        let build = folder.path().join("arducopter");
        std::fs::write(&build, b"\x7fELF\0vicon\0gps\0").unwrap();
        assert_eq!(own_gimbals_in(&build), Ok(vec![]));
        // A name inside a longer one is another device's.
        std::fs::write(&build, b"\0viewpro_old\0my_avt_cm62_gimbal\0Viewpro\0").unwrap();
        assert_eq!(own_gimbals_in(&build), Ok(vec![]));
        std::fs::write(&build, b"\x7fELF\0gps\0viewpro\0vicon\0").unwrap();
        assert_eq!(own_gimbals_in(&build), Ok(vec![Viewpro]));
        std::fs::write(&build, b"\0avt_cm62_gimbal\0viewpro\0").unwrap();
        assert_eq!(own_gimbals_in(&build), Ok(vec![Viewpro, AvtCm62]));
        assert!(
            own_gimbals_in(&folder.path().join("missing"))
                .unwrap_err()
                .contains("cannot read")
        );

        assert_eq!(
            require_own_gimbal(&[Viewpro], ArdupilotGimbal::Viewpro),
            Ok(())
        );
        assert_eq!(
            require_own_gimbal(&[Viewpro], ArdupilotGimbal::AvtCm62),
            Err("This simulator build cannot simulate ArduPilot's AVT CM62 gimbal. Choose a newer ArduPilot build, or start without that gimbal.".into())
        );
        assert_eq!(
            require_own_gimbal(&[], ArdupilotGimbal::Viewpro),
            Err("This simulator build cannot simulate ArduPilot's Viewpro gimbal. Choose a newer ArduPilot build, or start without that gimbal.".into())
        );
    }

    /// `sim/binaries` probes the builds again on the engine's thread, so
    /// what a build can simulate is kept by its size and modified time, and
    /// the build is read again only when one of them has changed. From
    /// outside, a read shows only in its answer. So the file is written
    /// again at the same size and its time put back: an answer that still
    /// names the gimbal was not read from the file.
    #[test]
    fn a_builds_own_gimbals_are_read_again_only_when_the_build_has_changed() {
        use ArdupilotGimbalDto::{AvtCm62, Viewpro};
        let dir = tempfile::tempdir().expect("data directory");
        let simulators = Simulators::new(dir.path());
        let build = dir.path().join("arducopter");
        let set_modified = |time: SystemTime| {
            std::fs::File::options()
                .write(true)
                .open(&build)
                .and_then(|file| file.set_modified(time))
                .expect("modified time");
        };
        std::fs::write(&build, b"\x7fELF\0viewpro\0").unwrap();
        let first = std::fs::metadata(&build).unwrap().modified().unwrap();
        assert_eq!(simulators.own_gimbals_of(&build), Ok(vec![Viewpro]));

        // The same size and time: the build is not read.
        std::fs::write(&build, b"\x7fELF\0viewprx\0").unwrap();
        set_modified(first);
        assert_eq!(simulators.own_gimbals_of(&build), Ok(vec![Viewpro]));

        // Another time at the same size: it is read again.
        let later = first + Duration::from_secs(60);
        set_modified(later);
        assert_eq!(simulators.own_gimbals_of(&build), Ok(vec![]));

        // Another size at the same time: it is read again.
        std::fs::write(&build, b"\x7fELF\0avt_cm62_gimbal\0").unwrap();
        set_modified(later);
        assert_eq!(simulators.own_gimbals_of(&build), Ok(vec![AvtCm62]));
    }

    /// A build that cannot be read says so each time it is asked for. Its
    /// failure is not kept, and neither is the answer of a build that has
    /// gone since.
    #[test]
    fn a_build_that_cannot_be_read_says_so_each_time() {
        let dir = tempfile::tempdir().expect("data directory");
        let simulators = Simulators::new(dir.path());
        let build = dir.path().join("arducopter");
        let unread = || {
            let error = simulators.own_gimbals_of(&build).unwrap_err();
            assert!(error.starts_with("cannot read "), "{error}");
        };
        unread();
        unread();
        std::fs::write(&build, b"\0viewpro\0").unwrap();
        assert_eq!(
            simulators.own_gimbals_of(&build),
            Ok(vec![ArdupilotGimbalDto::Viewpro])
        );
        std::fs::remove_file(&build).unwrap();
        unread();
        unread();
    }

    /// The scan fills the kept answers, one for each ArduPilot build it
    /// finds, and a build that is no longer found takes its answer with it.
    #[cfg(unix)]
    #[test]
    fn the_scan_keeps_own_gimbals_for_the_builds_it_finds_and_no_others() {
        let dir = tempfile::tempdir().expect("data directory");
        let bin = dir.path().join("simulators/bin");
        std::fs::create_dir_all(&bin).expect("build directory");
        let put = |program: &str| {
            let path = bin.join(program);
            let table = serde_json::json!({
                "vehicle": {
                    "default_frame": "test",
                    "frames": { "test": { "waf_target": format!("bin/{program}") } }
                }
            });
            std::fs::write(description_fixture(&path), table.to_string()).expect("frame table");
            path
        };
        let copter = put("arducopter");
        let plane = put("arduplane");
        let simulators = Simulators::new(dir.path());
        let kept = || {
            let mut paths: Vec<PathBuf> = simulators
                .kept_own_gimbals
                .lock()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            paths.sort();
            paths
        };
        // A development build also finds the checkout's cached builds.
        let found = || {
            let mut paths: Vec<PathBuf> = simulators
                .refresh_binaries()
                .iter()
                .filter(|build| build.autopilot == SimAutopilotDto::Ardupilot)
                .map(|build| PathBuf::from(&build.path))
                .collect();
            paths.sort();
            paths
        };
        for _ in 0..2 {
            let builds = found();
            assert!(builds.contains(&copter) && builds.contains(&plane));
            assert_eq!(kept(), builds);
        }
        std::fs::remove_file(&plane).expect("remove test build");
        let builds = found();
        assert!(builds.contains(&copter) && !builds.contains(&plane));
        assert_eq!(kept(), builds);
    }

    /// A build of the person's own is the program whose firmware name it
    /// holds, whatever its file is called, and flies only that program's
    /// vehicles: another is refused before a link is made. Its file's name
    /// tells only when it holds no firmware name, and a build that says
    /// neither runs as the chosen vehicle.
    #[test]
    fn an_own_build_is_the_program_its_firmware_name_says() {
        let dir = tempfile::tempdir().expect("data directory");
        let simulators = Simulators::new(dir.path());
        let kind = |binary: &Path, vehicle| LinkKind::Simulator {
            vehicle,
            autopilot: SimAutopilot::Ardupilot,
            instance: Some(0),
            latitude_deg: -35.36,
            longitude_deg: 149.16,
            altitude_m: 584.0,
            heading_deg: 0.0,
            frame: None,
            speedup: None,
            battery: uxduck_core::domain::link::SimBattery::Parameters,
            in_air_m: None,
            snapshot_id: None,
            binary: Some(binary.display().to_string()),
            allow_network: false,
            wipe: false,
            with_mission: false,
            traffic: false,
            camera: false,
            gimbal: false,
            ardupilot_gimbal: None,
            payload_profile: None,
        };
        let build = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        // As real builds hold it: their own firmware name with its version,
        // and the other programs' names without one.
        let copter = b"\x7fELF\0ArduPlane\0ArduSub\0ArduCopter V4.6.3 (92b0cd78)\0";
        let vtol = build("vtol", copter);
        assert_eq!(
            simulators.check_build(&kind(&vtol, SimVehicle::Vtol)),
            Err("This build is arducopter, which cannot fly a VTOL. Choose a vehicle arducopter flies, or a build that flies a VTOL.".into())
        );
        assert_eq!(
            simulators.check_build(&kind(&vtol, SimVehicle::Multicopter)),
            Ok(())
        );
        assert_eq!(
            own_build(&vtol),
            Ok(SimOwnBuildResult {
                program: Some("arducopter".into()),
                vehicles: vec![SimVehicleDto::Multicopter],
            })
        );
        // A name that says another program loses to the firmware name.
        let plane = build("arducopter", b"\x7fELF\0ArduCopter\0ArduPlane V4.8.0-dev\0");
        assert_eq!(
            simulators.check_build(&kind(&plane, SimVehicle::Vtol)),
            Ok(())
        );
        assert_eq!(
            own_build(&plane).unwrap().program.as_deref(),
            Some("arduplane")
        );
        // ArduCopter's helicopter holds ArduCopter's firmware name.
        let heli = build("arducopter-heli", copter);
        assert_eq!(
            own_build(&heli).unwrap().program.as_deref(),
            Some("arducopter-heli")
        );
        // No firmware name: the file's name, then nothing.
        let named = build("ArduRover.exe", b"\x7fELF\0");
        assert_eq!(
            simulators.check_build(&kind(&named, SimVehicle::Vtol)),
            Err("This build is ardurover, which cannot fly a VTOL. Choose a vehicle ardurover flies, or a build that flies a VTOL.".into())
        );
        let unknown = build("my-build", b"\x7fELF\0");
        assert_eq!(
            simulators.check_build(&kind(&unknown, SimVehicle::Vtol)),
            Ok(())
        );
        assert_eq!(
            own_build(&unknown),
            Ok(SimOwnBuildResult {
                program: None,
                vehicles: vec![],
            })
        );
        assert!(own_build(&dir.path().join("missing")).is_err());
    }

    /// A start with a gimbal the chosen build cannot simulate is refused
    /// before a link is made, for a build of the person's own and for an
    /// installed one. A start without one asks nothing of the build.
    #[cfg(unix)]
    #[test]
    fn a_start_with_a_gimbal_its_build_cannot_simulate_is_refused() {
        let dir = tempfile::tempdir().expect("data directory");
        let kind = |binary: Option<&Path>, ardupilot_gimbal| LinkKind::Simulator {
            vehicle: SimVehicle::Multicopter,
            autopilot: SimAutopilot::Ardupilot,
            instance: Some(0),
            latitude_deg: -35.36,
            longitude_deg: 149.16,
            altitude_m: 584.0,
            heading_deg: 0.0,
            frame: None,
            speedup: None,
            battery: uxduck_core::domain::link::SimBattery::Parameters,
            in_air_m: None,
            snapshot_id: None,
            binary: binary.map(|path| path.display().to_string()),
            allow_network: false,
            wipe: false,
            with_mission: false,
            traffic: false,
            camera: false,
            gimbal: false,
            ardupilot_gimbal,
            payload_profile: None,
        };
        let simulators = Simulators::new(dir.path());

        // A build of the person's own.
        let own = dir.path().join("my-build");
        std::fs::write(&own, b"\x7fELF\0viewpro\0").unwrap();
        assert_eq!(simulators.check_build(&kind(Some(&own), None)), Ok(()));
        assert_eq!(
            simulators.check_build(&kind(Some(&own), Some(ArdupilotGimbal::Viewpro))),
            Ok(())
        );
        let refused = simulators
            .check_build(&kind(Some(&own), Some(ArdupilotGimbal::AvtCm62)))
            .unwrap_err();
        assert!(
            refused
                .starts_with("This simulator build cannot simulate ArduPilot's AVT CM62 gimbal."),
            "{refused}"
        );
        // A frame whose model runs no simulated device, whatever the build.
        let mut single_rotor = kind(Some(&own), Some(ArdupilotGimbal::Viewpro));
        if let LinkKind::Simulator { frame, .. } = &mut single_rotor {
            *frame = Some("singlecopter".into());
        }
        assert_eq!(
            simulators.check_build(&single_rotor),
            Err("ArduPilot's own simulated gimbals do not run on its singlecopter frame. Choose another frame, or start without that gimbal.".into())
        );

        // An installed build that holds neither device's name.
        let bin = dir.path().join("simulators/bin");
        std::fs::create_dir_all(&bin).expect("build directory");
        let path = bin.join("arducopter");
        let table = serde_json::json!({
            "vehicle": {
                "default_frame": "test",
                "frames": { "test": { "waf_target": "bin/arducopter" } }
            }
        });
        std::fs::write(description_fixture(&path), table.to_string()).expect("frame table");
        let installed = simulators.refresh_binaries();
        assert!(
            installed
                .iter()
                .any(|build| build.path == path.display().to_string()
                    && build.ardupilot_gimbals.is_empty()),
            "{installed:?}"
        );
        assert_eq!(simulators.check_build(&kind(None, None)), Ok(()));
        let refused = simulators
            .check_build(&kind(None, Some(ArdupilotGimbal::Viewpro)))
            .unwrap_err();
        assert!(
            refused.starts_with("This simulator build cannot simulate ArduPilot's Viewpro gimbal."),
            "{refused}"
        );
    }

    #[test]
    fn outdated_simulators_cannot_silently_launch_with_network_access() {
        let error = require_local_only("--serial0 device --model model").unwrap_err();
        assert!(error.contains("Latest available"));
        assert!(error.contains("Allow network access for this build"));
        assert!(require_local_only("--local-only restrict sockets to localhost").is_ok());
        assert!(require_local_only("--local-only-disabled").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn refreshing_finds_a_new_program_and_drops_a_removed_build() {
        let dir = tempfile::tempdir().expect("data directory");
        let bin = dir.path().join("simulators/bin");
        std::fs::create_dir_all(&bin).expect("build directory");
        let put = |program: &str| {
            let path = bin.join(program);
            let table = serde_json::json!({
                "vehicle": {
                    "default_frame": "test",
                    "frames": { "test": { "waf_target": format!("bin/{program}") } }
                }
            });
            std::fs::write(description_fixture(&path), table.to_string()).expect("frame table");
            path.display().to_string()
        };
        let copter = put("arducopter");
        let simulators = Simulators::new(dir.path());
        assert!(simulators.binaries().iter().any(|b| b.path == copter));
        let plane = put("arduplane");
        assert!(
            simulators
                .refresh_binaries()
                .iter()
                .any(|b| b.path == plane)
        );
        std::fs::remove_file(&plane).expect("remove test build");
        assert!(
            !simulators
                .refresh_binaries()
                .iter()
                .any(|b| b.path == plane)
        );
    }

    #[test]
    fn a_build_that_stops_by_itself_says_so_plainly() {
        assert_eq!(
            stopped_detail(false, Some(3), None),
            "The simulator did not start (exit code 3)."
        );
        assert_eq!(
            stopped_detail(true, Some(139), Some("  ")),
            "The simulator stopped (exit code 139)."
        );
        assert_eq!(stopped_detail(true, None, None), "The simulator stopped.");
        assert_eq!(
            stopped_detail(false, Some(1), Some("bind failed: Address in use ")),
            "The simulator did not start (exit code 1): bind failed: Address in use"
        );
        let too_long = "x".repeat(200);
        assert_eq!(
            stopped_detail(true, Some(1), Some(&too_long)),
            "The simulator stopped (exit code 1)."
        );

        let dir = tempfile::tempdir().expect("log directory");
        let log = dir.path().join("sitl.log");
        assert_eq!(last_line(&log), None);
        let mut text = "earlier\n".repeat(1000);
        text.push_str("Smoothing reset\tat 0\n\n  \n");
        std::fs::write(&log, text).expect("log");
        assert_eq!(last_line(&log).as_deref(), Some("Smoothing reset at 0"));
    }

    #[test]
    fn a_build_windows_would_not_load_is_not_found() {
        let path = Path::new("arduplane.exe");
        assert_eq!(refused_by_windows(path, None), None);
        assert_eq!(refused_by_windows(path, Some(0)), None);
        assert_eq!(refused_by_windows(path, Some(1)), None);
        assert_eq!(refused_by_windows(path, Some(255)), None);
        let blocked = refused_by_windows(path, Some(0xC0E9_0002_u32.cast_signed()));
        assert_eq!(
            blocked.as_deref(),
            Some(
                "Windows blocked arduplane.exe, or a file it loads, because it could not confirm who published it. Use a signed simulator, such as the latest one from the simulator catalogue."
            )
        );
        assert_eq!(
            refused_by_windows(path, Some(0xC000_0135_u32.cast_signed())).as_deref(),
            Some("Windows could not run arduplane.exe (error 0xC0000135).")
        );
    }

    #[test]
    fn an_instance_claimed_by_another_process_is_not_claimed_again() {
        let child = "UXDUCK_SIMULATOR_CLAIM_TEST_CHILD";
        if std::env::var_os(child).is_none() {
            let thread = std::thread::current();
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", thread.name().unwrap()])
                .env(child, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "{stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(stdout.contains("1 passed; 0 failed"), "{stdout}");
            return;
        }
        // An instance the other tests here leave alone. Its ports count as
        // free: their real check binds MAVLink ports other tests use.
        let instance: u8 = 30;
        let free = |_: u8| true;
        // A second open of the file locks as another process would.
        let elsewhere = claim_file(instance).expect("the claim file");
        elsewhere.try_lock().expect("nobody holds the claim yet");
        assert!(!claim_with(instance, free), "held elsewhere: skipped");
        drop(elsewhere);
        assert!(claim_with(instance, free), "free and unclaimed: ours");
        assert!(claim_with(instance, free), "ours already: still ours");
        let later = claim_file(instance).expect("the claim file");
        assert!(later.try_lock().is_err(), "while ours, nobody else's");
    }

    #[test]
    fn an_instance_whose_port_is_held_is_not_free() {
        // The last instance, which nothing else here is likely to use.
        let instance: u8 = 31;
        let port = BASE_PORT + 10 * u16::from(instance);
        let _held = std::net::TcpListener::bind(("0.0.0.0", port)).expect("the port is free");
        assert!(!instance_free(instance));
    }

    #[test]
    fn px4_offers_its_sih_airframes_by_vehicle() {
        let files: Vec<String> = [
            "10040_sihsim_quadx",
            "10041_sihsim_airplane",
            "10042_sihsim_xvert",
            "10043_sihsim_standard_vtol",
            "10044_sihsim_hex",
            "10045_sihsim_rover_ackermann",
            "10045_sihsim_rover_ackermann.post",
            "4001_gz_x500",
            "1100_rc_quad_x_sih.hil",
            "rc.mc_defaults",
        ]
        .map(str::to_owned)
        .to_vec();
        let frames = px4_frames(&files);
        assert_eq!(
            frames,
            [
                "quadx",
                "airplane",
                "xvert",
                "standard_vtol",
                "hex",
                "rover_ackermann"
            ]
        );
        let vehicles: Vec<_> = frames.iter().map(|f| px4_vehicle(f)).collect();
        assert_eq!(
            vehicles,
            [
                Some(SimVehicleDto::Multicopter),
                Some(SimVehicleDto::Plane),
                Some(SimVehicleDto::Vtol),
                Some(SimVehicleDto::Vtol),
                Some(SimVehicleDto::Multicopter),
                Some(SimVehicleDto::Rover),
            ]
        );
        assert_eq!(px4_vehicle("spacecraft"), None);
    }

    #[test]
    fn a_vtol_flies_only_frames_with_lift_motors() {
        let plane = |frame| ardupilot_vehicle("arduplane", frame);
        for frame in [
            "quadplane",
            "quadplane-tilt",
            "quadplane-copter_tailsitter",
            "plane-tailsitter",
            "firefly",
        ] {
            assert_eq!(plane(frame), Some(SimVehicleDto::Vtol), "{frame}");
        }
        // A jet has no lift motors: its VTOL take-off is refused (2026-10-18).
        for frame in ["plane", "plane-jet", "plane-3d", "glider"] {
            assert_eq!(plane(frame), Some(SimVehicleDto::Plane), "{frame}");
        }
        let rover = |frame| ardupilot_vehicle("ardurover", frame);
        assert_eq!(rover("motorboat-skid"), Some(SimVehicleDto::Boat));
        assert_eq!(rover("sailboat"), Some(SimVehicleDto::Boat));
        assert_eq!(rover("balancebot"), Some(SimVehicleDto::Rover));
        assert_eq!(ardupilot_vehicle("arducopter", "X"), None);
    }

    #[test]
    fn px4_defaults_to_its_first_frame_for_the_vehicle() {
        let build = SimBinary {
            path: "px4/bin/px4".into(),
            autopilot: SimAutopilotDto::Px4,
            program: PX4.into(),
            vehicles: vec![SimVehicleDto::Multicopter, SimVehicleDto::Plane],
            frames: vec![
                "quadx".into(),
                "airplane".into(),
                "xvert".into(),
                "standard_vtol".into(),
            ],
            default_frame: "quadx".into(),
            version: None,
            catalogue_id: None,
            ardupilot_gimbals: Vec::new(),
        };
        assert_eq!(default_frame(SimVehicle::Multicopter, &build), "quadx");
        assert_eq!(default_frame(SimVehicle::Plane, &build), "airplane");
        assert_eq!(default_frame(SimVehicle::Vtol, &build), "standard_vtol");
    }

    /// `uxduck dev sitl` (S461): SERIAL1 to the UDP link, SERIAL0 still the
    /// TCP port ArduPilot treats as USB, and kept to this computer.
    #[cfg(unix)]
    #[test]
    fn a_standalone_sitl_sends_serial1_to_the_udp_link() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("arduplane");
        std::fs::write(
            &path,
            "#!/bin/sh\necho '--model --home --instance --serial0 --local-only'\n",
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plane = SimBinary {
            path: path.display().to_string(),
            autopilot: SimAutopilotDto::Ardupilot,
            program: "arduplane".into(),
            vehicles: vec![SimVehicleDto::Plane],
            frames: vec!["plane".into(), "plane-jet".into()],
            default_frame: "plane".into(),
            version: None,
            catalogue_id: None,
            ardupilot_gimbals: Vec::new(),
        };
        let px4 = SimBinary {
            program: PX4.into(),
            autopilot: SimAutopilotDto::Px4,
            ..plane.clone()
        };
        let builds = [px4, plane];
        let (program, args) =
            standalone_ardupilot(&builds, None, None, 5, "127.0.0.1:14560", false).unwrap();
        assert_eq!(program, path.display().to_string());
        assert_eq!(
            args,
            [
                "--local-only",
                "--model=plane",
                "--instance=5",
                "--sysid=6",
                "--serial0=tcp:0",
                "--serial1=udpclient:127.0.0.1:14560",
                "--serial2=none",
            ]
        );
        let (_, wiped) = standalone_ardupilot(
            &builds,
            Some("arduplane"),
            Some("plane-jet"),
            0,
            "x:1",
            true,
        )
        .unwrap();
        assert!(wiped.contains(&"--wipe".to_owned()));
        assert!(wiped.contains(&"--model=plane-jet".to_owned()));
        let no_frame = standalone_ardupilot(&builds, None, Some("quad"), 0, "x:1", false);
        assert!(no_frame.unwrap_err().contains("has no frame quad"));
        let no_copter = standalone_ardupilot(&builds, Some("arducopter"), None, 0, "x:1", false);
        assert!(no_copter.unwrap_err().contains("uxduck sim download"));
    }

    /// A jet (S143) is `ArduPlane`'s jet frame, whatever the build's own
    /// default frame is.
    #[test]
    fn a_jet_defaults_to_arduplanes_jet_frame() {
        let plane = SimBinary {
            path: "arduplane".into(),
            autopilot: SimAutopilotDto::Ardupilot,
            program: "arduplane".into(),
            vehicles: vec![
                SimVehicleDto::Plane,
                SimVehicleDto::Vtol,
                SimVehicleDto::Jet,
            ],
            frames: vec!["plane".into(), "plane-jet".into(), "quadplane".into()],
            default_frame: "plane".into(),
            version: None,
            catalogue_id: None,
            ardupilot_gimbals: Vec::new(),
        };
        assert_eq!(default_frame(SimVehicle::Jet, &plane), "plane-jet");
        assert_eq!(default_frame(SimVehicle::Plane, &plane), "plane");
        let arduplane = PROGRAMS.iter().find(|(name, _)| *name == "arduplane");
        assert!(arduplane.is_some_and(|(_, flies)| flies.contains(&SimVehicleDto::Jet)));
        assert!(missing(SimAutopilot::Ardupilot, SimVehicle::Jet).contains("arduplane"));
    }

    #[test]
    fn a_fixed_wing_plane_can_start_on_a_launcher_with_its_frames_defaults() {
        let plane = SimBinary {
            path: "arduplane".into(),
            autopilot: SimAutopilotDto::Ardupilot,
            program: "arduplane".into(),
            vehicles: vec![SimVehicleDto::Plane, SimVehicleDto::Vtol],
            frames: vec![
                "plane".into(),
                "plane-elevon".into(),
                "plane-tailsitter".into(),
                "quadplane".into(),
                "glider".into(),
            ],
            default_frame: "plane".into(),
            version: None,
            catalogue_id: None,
            ardupilot_gimbals: Vec::new(),
        };
        assert_eq!(launcher_base(&plane, "plane-catapult"), Some("plane"));
        assert_eq!(
            launcher_base(&plane, "plane-elevon-bungee"),
            Some("plane-elevon")
        );
        assert_eq!(launcher_base(&plane, "plane-throw"), Some("plane"));
        assert_eq!(launcher_base(&plane, "plane-elevon"), None);
        assert_eq!(launcher_base(&plane, "plane-tailsitter-catapult"), None);
        assert_eq!(launcher_base(&plane, "quadplane-catapult"), None);
        assert_eq!(launcher_base(&plane, "glider-catapult"), None);
        assert_eq!(launcher_base(&plane, "plane-vtail-catapult"), None);
        let copter = SimBinary {
            program: "arducopter".into(),
            frames: vec!["plane".into()],
            ..plane
        };
        assert_eq!(launcher_base(&copter, "plane-catapult"), None);

        let table = serde_json::json!({ "ArduPlane": { "frames": {
            "plane": { "waf_target": "bin/arduplane", "default_params_filename": "models/plane.parm" },
            "plane-elevon": { "waf_target": "bin/arduplane", "default_params_filename":
                ["models/plane.parm", "default_params/plane-elevons.parm"] }
        } } });
        assert_eq!(
            default_files(&table, "arduplane", "plane-elevon"),
            Some(vec![
                "models/plane.parm".into(),
                "default_params/plane-elevons.parm".into()
            ])
        );
        assert_eq!(default_files(&table, "arducopter", "plane"), None);
    }

    #[test]
    fn a_frame_with_its_own_physics_model_runs_that_model() {
        let table = serde_json::json!({ "ArduCopter": { "frames": {
            "X": { "waf_target": "bin/arducopter" },
            "freestyle": { "waf_target": "bin/arducopter",
                "model": "X:@ROMFS/models/freestyle.json" }
        } } });
        let model = |frame| {
            frame_entry(&table, "arducopter", frame)
                .and_then(|entry| entry.get("model"))
                .and_then(Value::as_str)
        };
        assert_eq!(model("freestyle"), Some("X:@ROMFS/models/freestyle.json"));
        assert_eq!(model("X"), None);
    }

    #[test]
    fn a_saved_physics_model_is_a_readable_json_object_at_a_full_path() {
        let folder = tempfile::tempdir().expect("models folder");
        let file = folder.path().join("my quad.json");
        std::fs::write(
            &file,
            b"# Quad model\r\n{\r    # Mass in kg\r    \"mass\": 2.5, # kg\r\n    \"diagonal_size\": 0.35\n}\n# End",
        )
        .expect("model");
        let file = file.display().to_string();
        assert_eq!(
            inspect_model(&file),
            Ok(SimInspectModelResult { values: 2 })
        );
        assert!(
            inspect_model("models/quad.json").is_err_and(|error| error.contains("not a full path"))
        );
        let missing = folder.path().join("gone.json").display().to_string();
        assert!(
            inspect_model(&missing)
                .is_err_and(|error| error.starts_with("Can't read the physics model"))
        );
        let list = folder.path().join("list.json");
        std::fs::write(&list, r#"[{"mass": 2.5}]"#).expect("not an object");
        assert!(
            inspect_model(&list.display().to_string())
                .is_err_and(|error| error.contains("is not a JSON physics model"))
        );
    }

    #[test]
    fn a_physics_model_file_flies_its_frame_with_that_frames_defaults() {
        let folder = tempfile::tempdir().expect("build folder");
        std::fs::write(
            folder.path().join(FRAME_TABLE),
            r#"{ "ArduCopter": { "frames": {
                "X": { "waf_target": "bin/arducopter",
                    "default_params_filename": "default_params/copter.parm" },
                "quad": { "waf_target": "bin/arducopter", "model": "+",
                    "default_params_filename": "default_params/copter.parm" },
                "freestyle": { "waf_target": "bin/arducopter",
                    "model": "X:@ROMFS/models/freestyle.json" } } } }"#,
        )
        .expect("frame table");
        std::fs::create_dir(folder.path().join("defaults")).expect("defaults folder");
        let copter_parm = folder.path().join("defaults").join("copter.parm");
        std::fs::write(&copter_parm, "FRAME_CLASS 1\n").expect("defaults");
        let build = SimBinary {
            path: folder.path().join("arducopter").display().to_string(),
            autopilot: SimAutopilotDto::Ardupilot,
            program: "arducopter".into(),
            vehicles: vec![SimVehicleDto::Multicopter],
            frames: vec!["X".into(), "quad".into(), "freestyle".into()],
            default_frame: "X".into(),
            version: None,
            catalogue_id: None,
            ardupilot_gimbals: Vec::new(),
        };
        assert_eq!(
            model_and_defaults(&build, "X", Some("X")),
            ("X".into(), Some(copter_parm.display().to_string()))
        );

        let directory = tempfile::tempdir().expect("simulator directory");
        let file = folder.path().join("my quad-3d.json");
        let comment_model = b"# Model at launch\n{\"mass\": 2.5} # kg\n";
        std::fs::write(&file, comment_model).expect("physics model");
        let file = file.display().to_string();
        assert_eq!(
            own_physics(directory.path(), "arducopter", "X", "X", &file),
            Ok(format!("X:{OWN_PHYSICS}"))
        );
        assert_eq!(
            std::fs::read(directory.path().join(OWN_PHYSICS)).expect("copied model"),
            comment_model
        );
        let (quad_model, defaults) = model_and_defaults(&build, "quad", Some("quad"));
        assert_eq!(defaults, Some(copter_parm.display().to_string()));
        assert_eq!(
            own_physics(directory.path(), "arducopter", "quad", &quad_model, &file),
            Ok(format!("+:{OWN_PHYSICS}"))
        );
        assert_eq!(
            own_physics(
                directory.path(),
                "arduplane",
                "plane-catapult",
                "plane-catapult",
                &file
            ),
            Ok(format!("plane-catapult:{OWN_PHYSICS}"))
        );
        assert_eq!(
            own_physics(directory.path(), "arducopter", "X", "X", "freestyle.json"),
            Ok("X:freestyle.json".into())
        );
        assert_eq!(
            own_physics(
                directory.path(),
                "arducopter",
                "freestyle",
                "X:@ROMFS/models/freestyle.json",
                &file
            ),
            Err("freestyle already flies its own physics model. Choose the frame it is built on, such as X, for yours".into())
        );
        assert!(own_physics(directory.path(), "ardurover", "rover", "rover", &file).is_err());
        let missing = folder.path().join("missing.json").display().to_string();
        assert!(
            own_physics(directory.path(), "arducopter", "X", "X", &missing)
                .is_err_and(|error| error.starts_with("Can't read the physics model"))
        );
        let not_json = folder.path().join("quad.parm");
        std::fs::write(&not_json, "FRAME_CLASS 1").expect("not a model");
        assert!(
            own_physics(
                directory.path(),
                "arducopter",
                "X",
                "X",
                &not_json.display().to_string()
            )
            .is_err_and(|error| error.contains("is not a JSON physics model"))
        );
    }

    #[test]
    fn a_build_lists_its_own_frames_and_default() {
        let list = r#"{
            "ArduCopter": { "default_frame": "quad", "frames": {
                "+": { "waf_target": "bin/arducopter" },
                "quad": { "model": "+", "waf_target": "bin/arducopter" },
                "hexax": { "waf_target": "bin/arducopter" }
            } },
            "Helicopter": { "default_frame": "heli", "frames": {
                "heli": { "waf_target": "bin/arducopter-heli" }
            } },
            "ArduPlane": { "default_frame": "plane", "frames": {
                "plane": { "waf_target": "bin/arduplane" },
                "quadplane": { "waf_target": "bin/arduplane" },
                "jsbsim": { "waf_target": "bin/arduplane" },
                "quadplane-can": { "waf_target": "bin/arduplane" }
            } }
        }"#;
        let (copter, default) = frames(list, "arducopter").unwrap_or_default();
        assert_eq!(copter, ["+", "hexax", "quad"]);
        assert_eq!(default, "quad");
        let (plane, default) = frames(list, "arduplane").unwrap_or_default();
        // Not those that need another simulator or process.
        assert_eq!(plane, ["plane", "quadplane"]);
        assert_eq!(default, "plane");
        assert!(frames(list, "ardusub").is_none());
        assert!(frames("not json", "arducopter").is_none());
    }
}

#[cfg(all(test, unix))]
mod active_storage_tests {
    use super::*;

    #[test]
    fn dropped_simulator_stays_protected_until_its_process_exits() {
        let active = Arc::new(Mutex::new(HashSet::from(["simulation".into()])));
        let mut guard = Command::new("sh")
            .args(["-c", "cat >/dev/null; sleep 0.2"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = guard.stdin.take();
        let guard_pid = guard.id();
        let guards = Arc::new(Mutex::new(HashSet::from([guard_pid])));
        let running = Running {
            guard: Some(guard),
            stdin,
            log: PathBuf::new(),
            active: Some(ActiveSimulation {
                active: Arc::clone(&active),
                id: "simulation".into(),
                guards: Arc::clone(&guards),
                guard_pid,
            }),
        };
        drop(running);
        assert!(
            active.lock().unwrap().contains("simulation"),
            "closing stdin does not mean the process has exited"
        );
        assert!(guards.lock().unwrap().contains(&guard_pid));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while active.lock().unwrap().contains("simulation") {
            assert!(
                std::time::Instant::now() < deadline,
                "process exit must release log protection"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // The reaper removes both registrations together.
        let deadline = std::time::Instant::now() + Duration::from_secs(1);
        while guards.lock().unwrap().contains(&guard_pid) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}
