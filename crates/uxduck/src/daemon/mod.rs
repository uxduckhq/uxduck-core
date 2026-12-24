//! `uxduck daemon`: start the engine and the listeners, publish
//! `daemon.json`, and run until interrupted.

pub mod agent;
#[cfg(any(all(feature = "gamepad", target_os = "linux"), test))]
mod bluetooth;
mod controller_feedback;
#[cfg(any(all(feature = "gamepad", target_os = "macos"), test))]
mod controller_identity;
pub mod controllers;
pub mod data_plane;
pub mod engine_task;
#[cfg(any(feature = "gamepad", test))]
mod gamepad_events;
#[cfg(all(feature = "gamepad", target_os = "macos"))]
pub mod hid;
pub mod onboard;
#[cfg(feature = "plugins")]
pub mod plugins;
#[cfg(feature = "plugins")]
pub mod script;
mod transcripts;

use std::path::{Path, PathBuf};

use uxduck_contracts::dto::initialize::DaemonCapabilities;
use uxduck_engine::runtime::{Clock, Ports};
use uxduck_engine::{Engine, EngineConfig};

use crate::adapters::credentials::FileCredentials;
use crate::adapters::system::{OsRandom, SystemClock};
use crate::api::listeners::{http, local};
use crate::paths::{self, DaemonInfo};
use crate::sim::catalogue::Catalogue;
use crate::store;
use engine_task::EngineHandle;

/// Production/snapshots use 450xx; development uses 451xx (scripts/ports.ts).
pub const DEFAULT_PORT: u16 = 45_000;
pub const DEV_PORT: u16 = 45_100;
pub const DEV_ORIGIN: &str = "http://localhost:45101";
pub const DEV_VIDEO_PORT: u16 = 45_110;
pub const DEV_FIND_UDP_PORTS: [u16; 2] = [45_111, 45_112];

/// Where controller input comes from.
#[derive(Clone, Copy, Debug)]
pub struct ControllerInput {
    /// Read gamepads (off in tests, and in builds without the feature).
    pub gamepads: bool,
    /// A fake controller on this loopback UDP port (tests and development).
    pub fake: Option<u16>,
}

// Each bool is a command-line switch.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Debug)]
pub struct DaemonOptions {
    pub data_dir: PathBuf,
    /// Test-owned daemons stop when the runner's stdin pipe closes.
    pub exit_on_stdin_close: bool,
    /// 0 picks a free port (tests).
    pub port: u16,
    /// Only the implicit default may reuse the saved port or fall back.
    pub port_fallback: bool,
    /// Development: the dev server's origin is allowed and is where
    /// `uxduck open` sends the browser.
    pub dev_origin: Option<String>,
    /// Other sites that may pair and connect with a token: UXDuck on the
    /// web, and in tests a page served elsewhere.
    pub hosted_origins: Vec<String>,
    /// A built `apps/web` to serve on the loopback origin.
    pub ui_dir: Option<PathBuf>,
    /// Open the UI, already paired, once listening.
    pub open: bool,
    /// Write a checkpoint after this many events.
    pub checkpoint_every: u64,
    /// Models offered for threads; the first is the default.
    pub models: Vec<String>,
    /// Heartbeat ages at which a vehicle turns stale and offline.
    pub presence: uxduck_mavlink::session::Config,
    pub agent: agent::ProviderChoice,
    /// What to do when the last window closes (ADR-0001 shutdown policy).
    pub on_last_client_closed: uxduck_engine::OnLastClientClosed,
    /// A headless job (`uxduck forward`): never quits on its own.
    pub headless: bool,
    /// Links to make sure exist at start, such as `uxduck forward`'s.
    pub links: Vec<uxduck_contracts::dto::link::LinkAddParams>,
    /// `uxduck forward --onboard`: this computer's status goes out of every
    /// forward (S295, ADR-0049).
    pub onboard: Option<onboard::Onboard>,
    /// Check the release channel at start and daily (release builds only).
    pub update_check: bool,
    /// Where analytics go (ADR-0016 O16).
    pub analytics: crate::analytics::Config,
    /// `--no-analytics`: switch usage analytics off before anything is sent.
    pub no_analytics: bool,
    pub controllers: ControllerInput,
    /// The UDP port cameras send video to; `None` for off, 0 for any (tests).
    pub video_port: Option<u16>,
    /// Where looking for vehicles nearby goes (S44).
    pub find: crate::find::Places,
}

/// How long the daemon waits after the last window closes before it quits,
/// so a reload or a dev-server restart does not stop it.
const QUIT_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum DaemonError {
    #[error("cannot watch the parent pipe: {0}")]
    ParentPipe(std::io::Error),
    #[error(transparent)]
    Bind(#[from] local::BindError),
    #[error("cannot listen on 127.0.0.1:{port}: {source}")]
    Port { port: u16, source: std::io::Error },
    #[error("cannot use the data directory {path}: {source}")]
    DataDir {
        path: String,
        source: std::io::Error,
    },
    #[error(transparent)]
    Store(#[from] crate::store::StoreError),
    #[error("could not restart: {0}")]
    Restart(std::io::Error),
    #[error("cannot start UXDuck's menu bar: {0}")]
    Tray(std::io::Error),
}

/// Why the daemon stopped.
enum Stop {
    Quit,
    Restart,
}

/// Set in the environment of a daemon started by a restart: it waits a
/// moment for the old one's port and lock where they are not handed over.
const RESTARTED: &str = "UXDUCK_RESTARTED";

/// Runs the daemon until Ctrl-C or SIGTERM.
///
/// # Errors
/// When the data directory, socket or port cannot be used.
#[expect(
    clippy::too_many_lines,
    reason = "composition root orders startup and shutdown"
)]
pub async fn run(options: DaemonOptions) -> Result<(), DaemonError> {
    let parent_closed = crate::parent::stdin_closed(options.exit_on_stdin_close)
        .map_err(DaemonError::ParentPipe)?;
    let data_dir = &options.data_dir;
    let terrain = crate::terrain::Source::from_env();
    create_private_dir(data_dir).map_err(|source| DaemonError::DataDir {
        path: data_dir.display().to_string(),
        source,
    })?;

    crate::app_update::check_startup(data_dir).map_err(|source| DaemonError::DataDir {
        path: data_dir.display().to_string(),
        source,
    })?;
    let tcp = bind_profile_port(data_dir, options.port, options.port_fallback).await?;
    let port = tcp
        .local_addr()
        .map_or(options.port, |address| address.port());
    let ui_url = options.dev_origin.as_ref().map_or_else(
        || format!("http://127.0.0.1:{port}/"),
        |origin| format!("{}/", origin.trim_end_matches('/')),
    );

    // One daemon per data directory: the lock is held until the process ends,
    // and taken before the store is opened so two daemons never share it.
    let lock = std::fs::File::create(data_dir.join("daemon.lock")).map_err(|source| {
        DaemonError::DataDir {
            path: data_dir.display().to_string(),
            source,
        }
    })?;
    if !take_lock(&lock).await {
        return Err(DaemonError::Bind(local::BindError::AlreadyRunning(
            data_dir.display().to_string(),
        )));
    }
    initialize_private_state(data_dir)?;

    // A new data directory is a new install (ADR-0016 O6).
    let fresh = !data_dir.join("uxduck.db").exists();
    let (store, loaded, tray) = open_store_with_tray(&options).await?;
    let (engine, input_end) = start_engine(&options, &ui_url, port, &store, loaded);
    start_analytics(&engine, &options, fresh).await;
    // Photos and recordings live in the app folder's `media` (S150):
    // recordings kept elsewhere before move there before anything reads them.
    let media = crate::paths::move_recordings(data_dir);
    let share_media = start_online(&engine, data_dir, terrain).await;
    // Terminals on companion computers (S422): the daemon's own `ssh`.
    let terminals = std::sync::Arc::new(crate::terminals::Hub::default());
    let host = crate::terminals::Host::new(data_dir, engine.clone(), terminals.clone());
    let _ = engine.run(move |e| e.set_terminals(Box::new(host))).await;

    let (socket, accept_local) = local::bind(data_dir, engine.clone()).await?;
    tokio::spawn(accept_local);
    // The tray connects to that socket (S64).
    crate::tray::start(data_dir, engine.clone(), tray);

    start_finding(&engine, &options).await;
    // Photos and recordings, together in `media`: the Video storage
    // category (ADR-0007, S150).
    // Recordings made on vehicles, copied over SSH (S429, ADR-0066 R12).
    let recordings = crate::vehicle_recordings::Host::new(data_dir, &media, engine.clone());
    let _ = engine
        .run(move |e| e.set_recordings(Box::new(recordings)))
        .await;
    let video = crate::video::start(options.video_port, &engine, media).await;
    // Simulated cameras' pictures (ADR-0063 Y7): who draws each, and why
    // none does.
    crate::sim::picture::socket::start(engine.clone());
    // Copies of vehicles' files (S121): the Vehicle files category.
    let vehicle_files = crate::vehicle_files::Store::new(data_dir);
    let port_files = vehicle_files.clone();
    let _ = engine.run(move |e| e.set_files(Box::new(port_files))).await;
    let extra_origins: Vec<String> = options.dev_origin.iter().cloned().collect();
    let interfaces = open_interfaces(&options, &engine)?;
    // Phones and tablets on this network (S97): off until chosen.
    crate::network::start(
        engine.clone(),
        port,
        crate::network::Served {
            interfaces: interfaces.clone(),
            video: video.clone(),
            terminals: terminals.clone(),
            files: vehicle_files.clone(),
            referrer: ui_url.clone(),
        },
    );
    let app = http::router(
        engine.clone(),
        http::Allowlist::new(port, &extra_origins).with_hosted(&options.hosted_origins),
        interfaces,
        video,
        terminals,
        vehicle_files,
        share_media,
        options
            .dev_origin
            .is_some()
            .then(|| crate::paths::DevCli::new(data_dir)),
    );
    tokio::spawn(async move {
        if let Err(error) = axum::serve(tcp, app).await {
            tracing::error!(%error, code = "listener-stopped", "the loopback listener stopped");
        }
    });

    let info = DaemonInfo {
        pid: std::process::id(),
        version: env!("CARGO_PKG_VERSION").into(),
        port,
        socket: socket.display().to_string(),
        ui_url: ui_url.clone(),
        dev: options.dev_origin.is_some(),
        started_us: SystemClock.now_us(),
    };
    crate::listener_port::write(data_dir, port).map_err(|source| DaemonError::DataDir {
        path: data_dir.display().to_string(),
        source,
    })?;
    paths::write_info(data_dir, &info).map_err(|source| DaemonError::DataDir {
        path: data_dir.display().to_string(),
        source,
    })?;
    tracing::info!(port, socket = %info.socket, data_dir = %data_dir.display(), "uxduck daemon {} listening", info.version);

    if (options.dev_origin.is_some() || options.open)
        && let Ok(token) = engine.create_bootstrap().await
    {
        let url = format!("{ui_url}?bootstrap={token}");
        eprintln!(
            "\n  UXDuck daemon {} is running.\n  Open the app, already paired: {url}\n",
            info.version
        );
        if options.open
            && let Err(error) = crate::adapters::browser::open(&url)
        {
            tracing::warn!(%error, "could not open a browser");
        }
    }

    // Install results live with their version now (FB-58). An older UXDuck's
    // shared file only ever describes an install that is over.
    let _ = std::fs::remove_file(data_dir.join("app-update-result"));
    let installed = data_dir.clone();
    tokio::task::spawn_blocking(move || crate::app_update::forget_installed(&installed));
    crate::app_update::start(engine.clone(), data_dir.clone(), port, options.update_check);
    watch(&engine, options.headless);
    let stop = run_until_stopped(&engine, &options, parent_closed).await;
    tracing::info!("shutting down");
    // A zoom or focus a controller keeps running is told to stop while
    // the links still take it (S416).
    if engine
        .run(uxduck_engine::Engine::camera_drives_end)
        .await
        .unwrap_or(false)
    {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    // Input is read no more: a gimbal a controller was turning stops (S407).
    input_end.stop().await;
    // No terminal is left signed in on a vehicle (ADR-0065 T13).
    let _ = engine.run(uxduck_engine::Engine::stop_terminals).await;
    // A final checkpoint, so the next start replays nothing (ADR-0007).
    let _ = engine.checkpoint().await;
    store.close();
    drop(lock);
    let _ = std::fs::remove_file(paths::info_path(data_dir));
    #[cfg(unix)]
    let _ = std::fs::remove_file(&socket);
    match stop {
        Stop::Quit => Ok(()),
        Stop::Restart => Err(DaemonError::Restart(restart_process())),
    }
}

fn initialize_private_state(data_dir: &Path) -> Result<(), DaemonError> {
    crate::account::ShareMedia::clear_stale(data_dir).map_err(|source| DaemonError::DataDir {
        path: data_dir
            .join("cache")
            .join("flight-shares")
            .display()
            .to_string(),
        source,
    })?;
    FileCredentials::new(data_dir)
        .migrate_account_token()
        .and_then(|()| FileCredentials::new(data_dir).protect_legacy_workspace())
        .map_err(|error| DaemonError::DataDir {
            path: data_dir.join("credentials.json").display().to_string(),
            source: std::io::Error::other(error),
        })?;
    crate::diagnostics::configure(data_dir).map_err(|source| DaemonError::DataDir {
        path: data_dir.join("diagnostics").display().to_string(),
        source,
    })?;
    Ok(())
}

/// The program again, in this one's place. On macOS and Linux it replaces
/// this process (same pid, so a service manager or a terminal keeps it);
/// descriptors are close-on-exec, so ports and the lock are free for it.
/// On Windows it starts a new process and this one ends.
fn restart_process() -> std::io::Error {
    let exe = match std::env::current_exe() {
        // An update replaced the file on Linux: the new one has the old name.
        Ok(path) => std::path::PathBuf::from(
            path.to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned(),
        ),
        Err(error) => return error,
    };
    let mut command = std::process::Command::new(exe);
    command
        .args(std::env::args_os().skip(1))
        .env(RESTARTED, "1");
    tracing::info!("restarting");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.exec()
    }
    #[cfg(not(unix))]
    {
        match command.spawn() {
            Ok(_) => std::process::exit(0),
            Err(error) => error,
        }
    }
}

async fn open_store_with_tray(
    options: &DaemonOptions,
) -> Result<
    (
        store::Store,
        uxduck_engine::Loaded,
        Option<crate::tray::Tray>,
    ),
    DaemonError,
> {
    let (store, loaded) = store::open(&options.data_dir)?;
    let tray = match crate::tray::preflight(
        options.headless,
        loaded.state.settings.show_in_menu_bar,
    )
    .await
    {
        Ok(tray) => tray,
        Err(error) => {
            store.close();
            return Err(DaemonError::Tray(error));
        }
    };
    Ok((store, loaded, tray))
}

/// How long a restarted daemon waits for its port and lock.
const HANDOVER: std::time::Duration = std::time::Duration::from_secs(10);

async fn bind_profile_port(
    data_dir: &Path,
    port: u16,
    fallback: bool,
) -> Result<tokio::net::TcpListener, DaemonError> {
    // An explicit --port (including zero) always wins. For ordinary launches,
    // preserving the origin also preserves existing tabs and browser storage.
    if fallback {
        let previous =
            crate::listener_port::read(data_dir).map_err(|source| DaemonError::DataDir {
                path: data_dir.display().to_string(),
                source,
            })?;
        if let Some(previous) = previous {
            match bind_port(previous, false).await {
                Ok(listener) => return Ok(listener),
                Err(DaemonError::Port { source, .. })
                    if source.kind() == std::io::ErrorKind::AddrInUse =>
                {
                    tracing::warn!(
                        previous,
                        "previous loopback port is occupied; selecting another listener"
                    );
                }
                Err(error) => return Err(error),
            }
        }
    }
    bind_port(port, fallback).await
}

async fn bind_port(port: u16, fallback: bool) -> Result<tokio::net::TcpListener, DaemonError> {
    let deadline = std::time::Instant::now() + HANDOVER;
    loop {
        match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
            Ok(tcp) => return Ok(tcp),
            Err(error) if fallback && error.kind() == std::io::ErrorKind::AddrInUse => {
                tracing::info!(
                    port,
                    "default port is occupied; choosing a free loopback port"
                );
                return tokio::net::TcpListener::bind(("127.0.0.1", 0))
                    .await
                    .map_err(|source| DaemonError::Port { port: 0, source });
            }
            Err(_)
                if std::env::var_os(RESTARTED).is_some()
                    && std::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            Err(source) => return Err(DaemonError::Port { port, source }),
        }
    }
}

async fn take_lock(lock: &std::fs::File) -> bool {
    let deadline = std::time::Instant::now() + HANDOVER;
    loop {
        if lock.try_lock().is_ok() {
            return true;
        }
        if std::env::var_os(RESTARTED).is_none() || std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// The engine with its ports, in its task, and the agent host beside it.
#[allow(
    clippy::too_many_lines,
    reason = "one port after another, in the order they start, its policy files before anyone connects, and the workers that answer the host"
)]
fn start_engine(
    options: &DaemonOptions,
    ui_url: &str,
    port: u16,
    store: &store::Store,
    loaded: uxduck_engine::Loaded,
) -> (EngineHandle, data_plane::InputEnd) {
    let data_dir = &options.data_dir;
    let credentials = FileCredentials::new(data_dir);
    let (agent_channel, agent_inbox) = agent::channel();
    let (link_channel, link_inbox) = data_plane::channel();
    // SITL builds for simulated vehicles (S17), probed off the engine's thread.
    let simulators = crate::sim::Simulators::new(data_dir);
    // Prebuilt builds to download (S18): Start flying's at once, others when asked.
    let catalogue = Catalogue::new(simulators.clone(), tokio::runtime::Handle::current());
    // Before anything runs one: Windows would refuse an unsigned build.
    catalogue.remove_unsigned();
    {
        let simulators = simulators.clone();
        std::thread::spawn(move || simulators.probe_all());
    }
    catalogue.prefetch("arduplane");
    #[cfg(feature = "plugins")]
    let (plugin_port, plugin_feed, plugin_host) = {
        let (port, frames, host) =
            plugins::channel(&data_dir.join("plugins"), data_dir.join("tlogs"));
        let port: Box<dyn uxduck_engine::runtime::PluginPort> = Box::new(port);
        (port, Some(frames.boxed()), Some(host))
    };
    #[cfg(not(feature = "plugins"))]
    let (plugin_port, plugin_feed): (Box<dyn uxduck_engine::runtime::PluginPort>, _) =
        (Box::new(uxduck_engine::runtime::NoPlugins), None);
    let (replay_work, replay_works) = tokio::sync::mpsc::unbounded_channel();
    let (camera_definition, camera_definitions) = tokio::sync::mpsc::unbounded_channel();
    let (offload, offloads) = tokio::sync::mpsc::unbounded_channel();
    let (picture, pictures) = tokio::sync::mpsc::unbounded_channel();
    let mut engine = Engine::new(
        EngineConfig {
            daemon_version: env!("CARGO_PKG_VERSION").into(),
            capabilities: DaemonCapabilities {
                flight_groups: true,
                logbook_filters: true,
                simulator: true,
                ..DaemonCapabilities::default()
            },
            ui_url: ui_url.to_owned(),
            checkpoint_every: options.checkpoint_every,
            models: options.models.clone(),
            agent_provider: match options.agent {
                agent::ProviderChoice::OpenAi { .. } => "openai".into(),
                agent::ProviderChoice::Auto { .. } => "auto".into(),
                agent::ProviderChoice::Hosted => "hosted".into(),
                agent::ProviderChoice::Fake { .. } => "fake".into(),
            },
            about: uxduck_engine::HostAbout {
                commit: crate::build::COMMIT.map(str::to_owned),
                built_at: crate::build::BUILT_AT.map(str::to_owned),
                target: crate::build::TARGET.to_owned(),
                data_dir: Some(data_dir.display().to_string()),
                port: Some(port),
            },
        },
        Box::new(SystemClock),
        Box::new(OsRandom),
        Ports {
            persistence: Box::new(store.handle.clone()),
            agent: Box::new(agent_channel),
            credentials: Box::new(credentials.clone()),
            links: Box::new(link_channel),
            system: Box::new(crate::adapters::host::Host::new(
                &options.data_dir,
                simulators.clone(),
                catalogue,
                crate::desktop_app::DesktopApp::new(data_dir, tokio::runtime::Handle::current()),
                replay_work,
                camera_definition,
                offload,
                picture,
            )),
            plugins: plugin_port,
        },
        loaded,
    );
    // This computer's policy files, before any client, plugin or agent
    // connects (ADR-0068 M9, M10), and watched from now on (M12).
    let policy_paths = crate::policy::paths();
    let policies = crate::policy::read_all(&policy_paths);
    engine.set_computer_policies(&policies);
    crate::logs::leave_out(engine.link_endpoints());
    let engine = EngineHandle::spawn(engine);
    crate::policy::watch(engine.clone(), policy_paths, policies);
    tokio::spawn(crate::replay::work(replay_works, engine.clone()));
    tokio::spawn(crate::pictures::work(pictures, engine.clone()));
    tokio::spawn(crate::camera_definitions::work(
        camera_definitions,
        engine.clone(),
    ));
    let places_dir = options.data_dir.clone();
    tokio::spawn(crate::flight_file::work(
        offloads,
        std::sync::Arc::new(move || {
            use uxduck_engine::runtime::Clock as _;
            crate::flight_file::Places {
                tlogs: places_dir.join("tlogs"),
                media: crate::video::hub()
                    .map_or_else(|| places_dir.join("media"), |hub| hub.dir().to_owned()),
                written_by: format!("UXDuck {}", env!("CARGO_PKG_VERSION")),
                now_us: crate::adapters::system::SystemClock.now_us(),
            }
        }),
        engine.clone(),
    ));
    #[cfg(feature = "plugins")]
    if let Some(host) = plugin_host {
        host.start(engine.clone());
    }
    let inputs = data_plane::inputs(&link_inbox);
    let input_end = data_plane::input_end(&link_inbox);
    if let Some(port) = options.controllers.fake
        && let Err(error) = controllers::fake(port, inputs.clone())
    {
        tracing::warn!(%error, port, "the fake controller could not listen");
    }
    #[cfg(feature = "gamepad")]
    if options.controllers.gamepads {
        controllers::gamepads(inputs);
    }
    #[cfg(not(feature = "gamepad"))]
    let _ = (inputs, options.controllers.gamepads);
    data_plane::start(
        link_inbox,
        engine.clone(),
        options.presence,
        data_dir.join("tlogs"),
        plugin_feed,
        simulators,
        credentials.clone(),
        options.onboard,
    );
    agent::start(
        agent_inbox,
        engine.clone(),
        options.agent.clone(),
        credentials,
        &options.data_dir,
    );
    (engine, input_end)
}

fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// The analytics outbox, told whether the switch is on; `--no-analytics`
/// switches it off first, so a new install with it sends nothing but its
/// update check.
/// What talks to UXDuck's API and R2: feedback, the account, cloud sync
/// and parameter definitions.
async fn start_online(
    engine: &EngineHandle,
    data_dir: &Path,
    terrain: Option<crate::terrain::Source>,
) -> crate::account::ShareMedia {
    let feedback = crate::feedback::start(data_dir, FileCredentials::new(data_dir), engine.clone());
    let _ = engine
        .run(move |e| e.set_feedback(Box::new(feedback)))
        .await;
    // The account (S27): signed in by this daemon, never by a page.
    let (account, share_media) =
        crate::account::start(data_dir, FileCredentials::new(data_dir), engine.clone());
    let _ = engine.run(move |e| e.set_account(Box::new(account))).await;
    let places = crate::places::Host::new(engine.clone());
    let _ = engine.run(move |e| e.set_places(Box::new(places))).await;
    // GPS receivers that live markers follow (S179).
    let marker_sources = crate::marker_sources::Host::new(engine.clone());
    let _ = engine
        .run(move |e| e.set_marker_sources(Box::new(marker_sources)))
        .await;
    // Cloud sync (S16): idle until it is on and UXDuck is signed in.
    let sync = crate::sync::start(data_dir, FileCredentials::new(data_dir), engine.clone());
    let _ = engine.run(move |e| e.set_sync(Box::new(sync))).await;
    // This computer's connection to its account (S78): idle until signed in.
    crate::edge::start(FileCredentials::new(data_dir), engine.clone());
    // Flights to the account (S82): the spool cuts, and uploads while signed in.
    crate::uploader::start(data_dir, FileCredentials::new(data_dir), engine.clone());
    // Parameter definitions (S67): the catalogue, fetched when a vehicle
    // first needs it.
    let definitions =
        crate::params::Host::new(data_dir, crate::params::Source::from_env(), engine.clone());
    let _ = engine
        .run(move |e| e.set_definitions(Box::new(definitions)))
        .await;
    // Companion computers over SSH (S296).
    let companions = crate::companions::Host::new(data_dir, engine.clone());
    let _ = engine
        .run(move |e| e.set_companions(Box::new(companions)))
        .await;
    // Firmware (S189): ArduPilot's list and releases fetched when asked,
    // and the board's bootloader on USB.
    let firmware = crate::firmware::Host::new(data_dir, engine.clone());
    let _ = engine
        .run(move |e| e.set_firmware(Box::new(firmware)))
        .await;
    // Terrain heights (S23): the manifest is read and fetched at once.
    if let Some(source) = terrain {
        let terrain = crate::terrain::Host::new(data_dir, source.base_url, engine.clone());
        let _ = engine
            .run(move |e| e.set_terrain(Box::new(terrain), source.key))
            .await;
    }
    // People's sets from a URL their CI publishes (S74): fetched again a
    // minute after start, then daily.
    let refresh = engine.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_mins(1)).await;
        loop {
            crate::wakes::count("parameter definitions: refresh");
            let _ = refresh.run(uxduck_engine::Engine::refresh_own_sets).await;
            tokio::time::sleep(std::time::Duration::from_hours(24)).await;
        }
    });
    share_media
}

/// Finding vehicles (S44): probes while someone looks, and USB plugs.
async fn start_finding(engine: &EngineHandle, options: &DaemonOptions) {
    let finder = crate::find::Finder::new(engine.clone(), options.find.clone());
    let _ = engine.run(move |e| e.set_discovery(Box::new(finder))).await;
    crate::find::watch_usb(engine.clone());
}

async fn start_analytics(engine: &EngineHandle, options: &DaemonOptions, fresh: bool) {
    let channel = crate::analytics::start(&options.data_dir, options.analytics.clone());
    let off = options.no_analytics;
    let _ = engine
        .run(move |e| {
            if off {
                e.turn_analytics_off();
            }
            e.set_analytics(Box::new(channel));
            if fresh {
                e.track(crate::analytics::install_completed());
            }
        })
        .await;
}

/// Where a link opens, written as its status names it, so a feedback report
/// can leave it out of the log (FB-267).
fn opens_at(kind: &uxduck_contracts::dto::link::LinkKind) -> String {
    use uxduck_contracts::dto::link::LinkKind as K;
    match kind {
        K::UdpListen { host, port }
        | K::UdpForward { host, port }
        | K::TcpServer { host, port }
        | K::TcpClient { host, port }
        | K::UdpClient { host, port }
            if host.contains(':') =>
        {
            format!("[{host}]:{port}")
        }
        K::UdpListen { host, port }
        | K::UdpForward { host, port }
        | K::TcpServer { host, port }
        | K::TcpClient { host, port }
        | K::UdpClient { host, port } => format!("{host}:{port}"),
        K::Serial { device, .. } => device.clone(),
        _ => String::new(),
    }
}

/// Makes sure the command line's links exist, applies the shutdown policy,
/// and waits for Ctrl-C, SIGTERM, the last window to close, or a restart.
async fn run_until_stopped(
    engine: &EngineHandle,
    options: &DaemonOptions,
    parent_closed: impl std::future::Future<Output = ()>,
) -> Stop {
    for params in options.links.clone() {
        let kind = format!("{:?}", params.kind);
        let at = opens_at(&params.kind);
        match engine.run(move |e| e.ensure_link(params)).await {
            Ok(Ok(id)) => tracing::info!(link = %id, %at, "link ready"),
            Ok(Err(error)) => {
                tracing::error!(%at, error = %error.message, "link refused");
                eprintln!("uxduck: {kind}: {}", error.message);
            }
            Err(_) => {}
        }
    }
    let policy = options.on_last_client_closed;
    let headless = options.headless;
    let _ = engine.run(move |e| e.set_shutdown(policy, headless)).await;

    tokio::select! {
        () = parent_closed => Stop::Quit,
        () = shutdown_signal() => Stop::Quit,
        () = last_window_closed(engine.clone()) => {
            tracing::info!("the last window closed; quitting (on-last-client-closed = quit)");
            Stop::Quit
        }
        () = restart_requested(engine.clone()) => Stop::Restart,
        () = stop_requested(engine.clone()) => {
            tracing::info!("stopping, as a client asked");
            Stop::Quit
        }
        () = panic_requested(engine.clone()) => {
            // The panic hook records it; it is sent after the next start (S32).
            panic!("uxduck debug panic: a test of error reporting");
        }
    }
}

/// Resolves when a client has asked for a restart (and been answered).
async fn restart_requested(engine: EngineHandle) {
    engine.requested(|r| r.restart).await;
    // Let the answer leave before the connections close.
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
}

/// Resolves when a client has asked a development build to panic (and been
/// answered).
async fn panic_requested(engine: EngineHandle) {
    engine.requested(|r| r.panic).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
}

/// Resolves when a client has asked the daemon to stop (and been answered).
async fn stop_requested(engine: EngineHandle) {
    engine.requested(|r| r.stop).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
}

/// Free space and the storage policy: shortly after start, then every
/// minute.
/// The interface (S109): downloaded and kept, or the copy built in.
fn open_interfaces(
    options: &DaemonOptions,
    engine: &EngineHandle,
) -> Result<std::sync::Arc<crate::interface::Interfaces>, DaemonError> {
    let interfaces = std::sync::Arc::new(
        crate::interface::Interfaces::open(
            &options.data_dir,
            options.ui_dir.clone(),
            crate::interface::Config::from_env(options.dev_origin.clone()),
        )
        .map_err(|source| DaemonError::DataDir {
            path: options.data_dir.join("interface").display().to_string(),
            source,
        })?,
    );
    interfaces.start(engine);
    Ok(interfaces)
}

/// The engine's chores: approvals that expire, storage, and on a computer
/// with a person at it, Open at login.
fn watch(engine: &EngineHandle, headless: bool) {
    tokio::spawn(expire_approvals(engine.clone()));
    tokio::spawn(check_storage(engine.clone()));
    tokio::spawn(crate::replay::clock(engine.clone()));
    if !headless {
        tokio::spawn(check_login_item(engine.clone()));
    }
}

/// What the system says of Open at login (S108): at start, then every
/// minute, so a switch turned off in System Settings or Task Manager shows
/// off in UXDuck too.
async fn check_login_item(engine: EngineHandle) {
    loop {
        let Ok(item) = tokio::task::spawn_blocking(crate::adapters::login_item::status).await
        else {
            break;
        };
        if engine
            .run(move |e| e.login_item_changed(item))
            .await
            .is_err()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        crate::wakes::count("open at login: check (1/min)");
    }
}

async fn check_storage(engine: EngineHandle) {
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    loop {
        if engine.run(Engine::check_storage).await.is_err() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    }
}

/// Applies the safe default to approvals nobody answered in time.
async fn expire_approvals(engine: EngineHandle) {
    use uxduck_engine::runtime::Clock;
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tick.tick().await;
        crate::wakes::count("approvals: expiry (1 Hz)");
        let now = SystemClock.now_us();
        // And who supervises each vehicle (S81).
        if engine
            .run(move |e| {
                e.expire_approvals(now);
                // Watch links still to end after an unreachable account (UXD-44).
                e.watch_links_end_tick();
                // Vehicle links that keep failing say so (FB-267).
                e.links_keep_failing();
                // Motors whose press stopped coming (S188).
                e.expire_spins(now);
                // Firmware installs waiting for the vehicle (S189).
                e.expire_firmware(now);
                // Airspeed checks and ratios, and autocal left on (S190).
                e.expire_airspeed(now);
                // PX4 calibrations gone silent (S191).
                e.expire_setups(now);
                // Preflight checks that change with time alone (S192).
                e.review_preflights();
                e.expire_display_pulls(now);
                e.expire_video_watches(now);
                // Terminals nobody attached to (S422).
                e.expire_terminal_tickets(now);
                // Commands agents ran that are past their deadlines (S425).
                e.stop_runs_at_deadline(now);
                e.connectivity_tick(now);
                // A vehicle's computer running an older UXDuck (S297).
                e.review_companion_software();
                e.expire_pairings();
                // Aircraft not heard for a minute (S168).
                e.expire_traffic(now);
                // Controllers no reloaded window took back.
                e.expire_detached_claims(now);
                e.supervise(now);
                // Manual control a vehicle drops for UXDuck's id (FB-259).
                e.review_ground_station_ids();
                // Downloads waiting for a vehicle that is back (S121).
                e.resume_waiting_files(now);
                e.review_idle_simulations();
                // Take-offs whose simulator has gone quiet.
                e.drive_launches();
                // Refills whose simulated battery didn't fill (FB-343).
                e.drive_sim_refills();
                // Plans flown in simulation (S293).
                e.drive_plan_runs();
                // Gimbals the mission has, and ones to give back (S406).
                e.review_gimbals(now);
                // A power-saving mode turned on or off while connected (FB-254).
                e.review_power_saving();
                // Zoom and focus stops owed to a camera (S416).
                e.review_camera_drives();
                // Offline areas' terrain that could not be fetched before.
                e.retry_terrain_areas();
            })
            .await
            .is_err()
        {
            break;
        }
    }
}

/// Resolves once the engine has wanted to quit for the whole grace period.
async fn last_window_closed(engine: EngineHandle) {
    let step = std::time::Duration::from_secs(1);
    let mut quiet = std::time::Duration::ZERO;
    loop {
        tokio::time::sleep(step).await;
        crate::wakes::count("last window closed: check (1 Hz)");
        if engine.run(|e| e.should_quit()).await.unwrap_or(false) {
            quiet += step;
            if quiet >= QUIT_GRACE {
                return;
            }
        } else {
            quiet = std::time::Duration::ZERO;
        }
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = async { match terminate.as_mut() { Some(s) => { s.recv().await; } None => std::future::pending().await } } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod port_tests {
    use super::*;

    #[tokio::test]
    async fn installer_stop_start_reuses_the_fallback_while_the_default_remains_busy() {
        let directory = tempfile::tempdir().unwrap();
        let busy = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let default = busy.local_addr().unwrap().port();
        let first = bind_profile_port(directory.path(), default, true)
            .await
            .unwrap();
        let selected = first.local_addr().unwrap().port();
        assert_ne!(selected, default);
        crate::listener_port::write(directory.path(), selected).unwrap();
        drop(first);
        // A clean stop removes daemon.json, but the reconnect hint survives.
        assert!(!directory.path().join("daemon.json").exists());
        let second = bind_profile_port(directory.path(), default, true)
            .await
            .unwrap();
        assert_eq!(second.local_addr().unwrap().port(), selected);
    }

    #[tokio::test]
    async fn explicit_ports_override_the_cache_and_an_occupied_cache_can_fall_back() {
        let directory = tempfile::tempdir().unwrap();
        let cached = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let cached_port = cached.local_addr().unwrap().port();
        crate::listener_port::write(directory.path(), cached_port).unwrap();
        let explicit = bind_profile_port(directory.path(), 0, false).await.unwrap();
        assert_ne!(explicit.local_addr().unwrap().port(), cached_port);
        let next = bind_profile_port(directory.path(), cached_port, true)
            .await
            .unwrap();
        assert_ne!(next.local_addr().unwrap().port(), cached_port);
        assert!(next.local_addr().unwrap().ip().is_loopback());
        assert!(
            bind_profile_port(directory.path(), cached_port, false)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn only_an_implicit_port_can_fall_back_to_a_private_listener() {
        let busy = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = busy.local_addr().unwrap().port();
        assert!(
            matches!(bind_port(port, false).await, Err(DaemonError::Port { port: p, .. }) if p == port)
        );
        let other = bind_port(port, true).await.unwrap();
        assert_ne!(other.local_addr().unwrap().port(), port);
        assert!(other.local_addr().unwrap().ip().is_loopback());
        assert_eq!(busy.local_addr().unwrap().port(), port);
    }
}
