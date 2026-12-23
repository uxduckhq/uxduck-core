//! A private, read-only flight shared with one verified email address (ADR-0041).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ShareFileKind {
    Tlog,
    Bin,
    Ulg,
    Mp4,
}

/// A display label, not a path. A video's start includes its alignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareFile {
    pub kind: ShareFileKind,
    pub name: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub size: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub started_at_us: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub duration_us: u64,
}

/// One raw log first, then any MP4 recordings. Times are UTC microseconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlightShareDraft {
    pub flight_id: String,
    pub name: String,
    pub vehicle_name: String,
    #[schemars(schema_with = "crate::safe::integer")]
    pub armed_at_us: u64,
    #[schemars(schema_with = "crate::safe::integer")]
    pub ended_at_us: u64,
    pub simulated: bool,
    pub files: Vec<ShareFile>,
}

/// The owner is a username. Only the owner sees the recipient's email.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlightShare {
    pub id: String,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub recipient: Option<String>,
    #[serde(flatten)]
    pub draft: FlightShareDraft,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareListResult {
    pub received: Vec<FlightShare>,
    pub sent: Vec<FlightShare>,
}

/// The daemon chooses the files from this flight, never from client paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShareCreateParams {
    pub flight_id: String,
    pub email: String,
    pub include_video: bool,
    /// Ground time alone never authorizes other armings in the same log.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_ground_log: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_armings: Option<super::replay::LogArmings>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShareParams {
    pub id: String,
}

/// Open `logPath` with `replay/open`. The short-lived local playback URLs
/// follow the MP4s in the manifest and require online access.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShareOpenResult {
    pub share: FlightShare,
    pub log_path: String,
    pub video_paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ShareRevokeResult {
    pub removed: bool,
}
