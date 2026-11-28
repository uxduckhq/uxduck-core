//! MAVLink: framing, decoding, identity, presence and tlog, as logic over
//! bytes and time (ADR-0004, ADR-0010). Only [`links`], behind the `native`
//! feature, touches sockets, so the rest builds for `wasm32-unknown-unknown`
//! and the browser simulator (S20) can run it.
//!
//! The only crate that sees MAVLink library types (`mavio` today, Maviola
//! for serial and TCP links from S7).

pub mod autopilot;
pub mod autopilot_log;
pub mod bootloader;
pub mod camera;
pub mod camera_control;
pub mod camera_definition;
pub mod camera_file;
pub mod camera_params;
pub mod camera_tracking;
pub mod commands;
pub mod computer;
pub mod computer_clock;
pub mod custom;
pub mod dataflash;
pub mod decode;
pub mod dialect;
pub mod fake_accel;
pub mod fake_airspeed;
pub mod fake_bootloader;
pub mod fake_files;
pub mod fake_motors;
pub mod fake_px4;
pub mod fake_radio;
pub mod fake_terrain;
pub mod files;
pub mod firmware;
pub mod framing;
pub mod gimbal;
pub mod ground_traffic;
pub mod identity;
pub mod link_health;
pub mod mission_log;
#[cfg(feature = "named")]
pub mod named;
pub mod onboard_camera;
pub mod param_log;
pub mod payload;
/// ArduPilot modes, shared with the engine.
pub use uxduck_core::domain::modes;
pub mod producers;
pub mod px4_cal;
pub mod px4_events;
pub mod px4_metadata;
mod rc_input;
pub mod router;
pub mod session;
pub mod signing;
pub mod sim;
pub mod terrain;
pub mod tlog;
pub mod traffic;
pub mod transfers;
mod tuning;
pub mod ulog;
pub mod usb_ids;
pub mod xz;

#[cfg(feature = "native")]
pub mod links;
#[cfg(feature = "native")]
pub mod probe;
#[cfg(feature = "native")]
pub mod serial_access;

/// The daemon's own MAVLink identity when it sends: system 255, the
/// conventional ground station, and component 190 (`MAV_COMP_ID_MISSIONPLANNER`).
pub const GCS_SYSTEM_ID: u8 = 255;
pub const GCS_COMPONENT_ID: u8 = 190;
