use serde::Deserialize;
use uxduck_contracts::dto::share::{
    FlightShare, FlightShareDraft, ShareFile, ShareFileKind, ShareReadTrackResult,
};
use uxduck_contracts::errors::ApiError;
use uxduck_contracts::safe::MAX_SAFE_INTEGER;

use super::{Shares, invalid, unreachable, unreadable_reply, upload::PART};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    #[serde(rename = "origin")]
    _origin: (),
    reference: String,
    frames: Vec<Frame>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    #[serde(rename = "elapsedUs")]
    elapsed_us: u64,
    #[serde(rename = "gap")]
    _gap: bool,
    x: f64,
    y: f64,
    #[serde(rename = "heading", deserialize_with = "Deserialize::deserialize")]
    _heading: Option<f64>,
    #[serde(rename = "roll", deserialize_with = "Deserialize::deserialize")]
    _roll: Option<f64>,
    #[serde(rename = "pitch", deserialize_with = "Deserialize::deserialize")]
    _pitch: Option<f64>,
    #[serde(default, deserialize_with = "height")]
    height: Option<f64>,
}

fn height<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    f64::deserialize(d).map(Some)
}

fn duration(text: &str) -> Result<u64, ApiError> {
    if text.len() > PART {
        return Err(invalid(format!(
            "This replay is {} bytes. To check the whole track before sharing, the server accepts one 4 MiB part. Download a replay file instead.",
            text.len()
        )));
    }
    let bad =
        || invalid("Expected a location-hidden replay on a local grid. Open the preview again.");
    let track: Track = serde_json::from_str(text).map_err(|_| bad())?;
    let first = track.frames.first().ok_or_else(bad)?;
    let end = track.frames.last().ok_or_else(bad)?.elapsed_us;
    if !matches!(
        track.reference.as_str(),
        "arming" | "first-heading" | "farthest-point" | "stationary" | "custom" | "north"
    ) || first.x != 0.0
        || first.y != 0.0
        || first.elapsed_us != 0
        || first.height.unwrap_or_default() != 0.0
        || (first.height.is_none() && track.frames.iter().any(|frame| frame.height.is_some()))
        || end == 0
        || end > MAX_SAFE_INTEGER
        || track
            .frames
            .windows(2)
            .any(|pair| pair[0].elapsed_us >= pair[1].elapsed_us)
        || text.matches('[').count() != 1
    {
        return Err(bad());
    }
    Ok(end)
}

fn manifest(flight_id: String, simulated: bool, size: u64, duration_us: u64) -> FlightShareDraft {
    FlightShareDraft {
        flight_id,
        simulated,
        name: "Location-hidden replay".into(),
        vehicle_name: "Vehicle".into(),
        armed_at_us: 0,
        ended_at_us: duration_us,
        files: vec![ShareFile {
            kind: ShareFileKind::Track,
            name: "Replay.json".into(),
            size,
            started_at_us: 0,
            duration_us,
        }],
    }
}

pub(super) fn draft(
    flight_id: String,
    simulated: bool,
    text: &str,
) -> Result<FlightShareDraft, ApiError> {
    Ok(manifest(
        flight_id,
        simulated,
        text.len() as u64,
        duration(text)?,
    ))
}

pub(super) fn validate_draft(draft: &FlightShareDraft) -> Result<(), ApiError> {
    let file = draft.files.first().ok_or_else(unreadable_reply)?;
    if !(1..=PART as u64).contains(&file.size)
        || !(1..=MAX_SAFE_INTEGER).contains(&file.duration_us)
        || *draft
            != manifest(
                draft.flight_id.clone(),
                draft.simulated,
                file.size,
                file.duration_us,
            )
    {
        return Err(unreadable_reply());
    }
    Ok(())
}

impl Shares<'_> {
    pub(super) async fn read_track(
        &self,
        share: &FlightShare,
    ) -> Result<ShareReadTrackResult, ApiError> {
        validate_draft(&share.draft)?;
        let size = share.draft.files[0].size;
        let request = self
            .client
            .get(format!("{}/{}/files/0", self.base, share.id));
        let mut response = self.send(request, Some(&share.id)).await?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
            if (bytes.len() + chunk.len()) as u64 > size {
                return Err(unreadable_reply());
            }
            bytes.extend_from_slice(&chunk);
        }
        let track = String::from_utf8(bytes).map_err(|_| unreadable_reply())?;
        if track.len() as u64 != size || duration(&track)? != share.draft.ended_at_us {
            return Err(unreadable_reply());
        }
        Ok(ShareReadTrackResult { track })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"origin":null,"reference":"arming","frames":[{"elapsedUs":0,"x":0,"y":0,"gap":false,"heading":0,"pitch":null,"roll":null},{"elapsedUs":10,"x":1,"y":2,"gap":false,"heading":null,"pitch":null,"roll":null}]}"#;

    #[test]
    fn tracks_only_contain_ordered_motion_on_a_zero_based_grid() {
        assert_eq!(duration(SAMPLE).unwrap(), 10);
        assert_eq!(
            duration(&SAMPLE.replace("\"gap\"", "\"height\":0,\"gap\"")).unwrap(),
            10
        );
        for bad in [
            SAMPLE.replace("\"origin\":null", "\"origin\":[42,45]"),
            SAMPLE.replace("\"origin\":null", "\"origin\":[42,45],\"origin\":null"),
            SAMPLE.replace("\"x\":0", "\"x\":1"),
            SAMPLE.replace("\"x\":0", "\"x\":0,\"height\":42"),
            SAMPLE.replace("\"x\":1", "\"x\":1,\"gps\":[42,45]"),
            SAMPLE.replace(",\"roll\":null", ""),
            SAMPLE.replace("\"pitch\":null,", ""),
            SAMPLE.replace("\"elapsedUs\":10", "\"elapsedUs\":0"),
            SAMPLE.replace("\"heading\":0", "\"heading\":1e999"),
            SAMPLE.replace("\"reference\"", "\"name\":\"Radio\",\"reference\""),
            " ".repeat(PART + 1),
        ] {
            assert!(duration(&bad).is_err());
        }
    }
}
