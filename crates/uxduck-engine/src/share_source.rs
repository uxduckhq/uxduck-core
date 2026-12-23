use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_core::domain::flight::FlightEnd;

use crate::Engine;
use crate::runtime::{ReplayRead, VideoAt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSource {
    pub flight_id: String,
    pub name: String,
    pub vehicle_name: String,
    pub system_id: Option<u8>,
    pub armed_at_us: u64,
    pub ended_at_us: u64,
    pub simulated: bool,
    pub log: ReplayRead,
    pub videos: Vec<ShareVideo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareVideo {
    pub from: VideoAt,
    pub started_at_us: u64,
    pub duration_us: u64,
    pub bytes: u64,
}

impl Engine {
    /// Resolves one Logbook entry for the local exporter. Never sent over RPC.
    ///
    /// # Errors
    /// The flight is missing, unfinished or has no local log of its own.
    pub fn share_source(&self, flight_id: &str) -> Result<ShareSource, ApiError> {
        let flight = self.state.flights.get(flight_id).ok_or_else(|| {
            ApiError::new(ErrorKind::NotFound, "This flight is not in the Logbook.")
        })?;
        let ended_at_us = flight
            .ended_at_us
            .filter(|&end| flight.end != FlightEnd::Open && end > flight.armed_at_us)
            .ok_or_else(|| ApiError::new(ErrorKind::InvalidValue, "Share a finished flight."))?;
        let unavailable = || {
            ApiError::new(
                ErrorKind::NotFound,
                "Share a flight recorded on this computer or imported from an autopilot log.",
            )
        };
        let log = match &flight.autopilot_log {
            Some(file)
                if flight.id == crate::log_entries::entry_id(&file.path, flight.armed_at_us) =>
            {
                ReplayRead::File {
                    path: file.path.clone(),
                }
            }
            None if flight.recorded_here && flight.link_id.is_some() => self
                .flight_replay_read(flight, Some((flight.armed_at_us, ended_at_us)))
                .ok_or_else(unavailable)?,
            _ => return Err(unavailable()),
        };
        let videos = self
            .flight_videos(flight)
            .into_iter()
            .filter_map(|recording| {
                if recording.vehicle_id.as_deref() != Some(&flight.vehicle_id) {
                    return None;
                }
                let added = recording.alignment.is_some();
                if added {
                    if recording.flight_id.as_deref() != Some(flight_id) {
                        return None;
                    }
                } else if recording.flight_id.is_some() || recording.file.is_some() {
                    return None;
                }
                let from = match &recording.packed {
                    Some(packed) => VideoAt::Packed(packed.clone()),
                    None if added => VideoAt::Added {
                        path: recording.file(),
                    },
                    None => VideoAt::Media {
                        file: recording.file(),
                    },
                };
                Some(ShareVideo {
                    from,
                    started_at_us: recording.started_at_us,
                    duration_us: recording.duration_us,
                    bytes: recording.bytes,
                })
            })
            .collect();
        Ok(ShareSource {
            flight_id: flight.id.clone(),
            name: flight.name.as_ref().unwrap_or(&flight.vehicle_name).clone(),
            vehicle_name: flight.vehicle_name.clone(),
            system_id: flight.system_id,
            armed_at_us: flight.armed_at_us,
            ended_at_us,
            simulated: flight.simulated,
            log,
            videos,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uxduck_core::domain::flight::{Flight, FlightLogFile};
    use uxduck_core::domain::video::VideoRecording;

    fn flight() -> Flight {
        serde_json::from_value(json!({
            "id": "fl1", "vehicleId": "v1", "vehicleName": "Plane", "vehicleType": "Plane",
            "name": "Landing", "systemId": 7, "recordedHere": true, "linkId": "radio",
            "otherLinks": [{"linkId": "cell"}], "armedAtUs": 100, "endedAtUs": 200,
            "end": "disarmed", "version": 1
        }))
        .unwrap()
    }

    #[test]
    fn all_links_are_bounded_and_only_this_flights_videos_are_kept() {
        let (mut engine, ..) = crate::mission_reads::fixtures::setup();
        let flight = flight();
        engine.state.flights.insert(flight.id.clone(), flight);
        for (id, vehicle, owner, at) in [
            ("camera", "v1", None, 50),
            ("adjacent", "v1", None, 200),
            ("earlier", "v1", None, 0),
            ("other", "v2", None, 130),
            ("manual", "v1", Some("fl1"), 120),
            ("not-ours", "v1", Some("fl2"), 130),
        ] {
            let mut record = json!({
                "id": id, "vehicleId": vehicle, "sourceId": "camera", "flightId": owner,
                "state": "done", "startedAtUs": at, "endedAtUs": at + 100,
                "durationUs": 100, "bytes": 500, "version": 1, "trigger": "by-hand",
                "fileName": format!("{id}.ts")
            });
            if owner.is_some() {
                record["alignment"] = json!({"by": "hand", "ownStartUs": 1});
                record["fileName"] = json!("/private/video.mp4");
            }
            let recording: VideoRecording = serde_json::from_value(record).unwrap();
            engine.state.video_recordings.insert(id.into(), recording);
        }
        let source = engine.share_source("fl1").unwrap();
        let link = |id: &str| ReplayRead::Link {
            link_id: id.into(),
            from_us: 100,
            to_us: 200,
            start: None,
        };
        assert_eq!(
            source.log,
            ReplayRead::Merged {
                reads: vec![link("radio"), link("cell")]
            }
        );
        assert_eq!(source.videos.len(), 2);
        assert_eq!(
            source.videos[0].from,
            VideoAt::Media {
                file: "camera.ts".into()
            }
        );
        assert_eq!(
            source.videos[1].from,
            VideoAt::Added {
                path: "/private/video.mp4".into()
            }
        );
        assert_eq!(source.videos[1].started_at_us, 120);
    }

    #[test]
    fn only_a_finished_local_flight_or_its_own_import_can_supply_a_log() {
        let (mut engine, ..) = crate::mission_reads::fixtures::setup();
        assert_eq!(
            engine.share_source("/tmp/log").unwrap_err().kind(),
            ErrorKind::NotFound
        );
        let mut flight = flight();
        flight.end = FlightEnd::Open;
        engine
            .state
            .flights
            .insert(flight.id.clone(), flight.clone());
        assert!(engine.share_source("fl1").is_err());
        flight.end = FlightEnd::Disarmed;
        flight.recorded_here = false;
        engine
            .state
            .flights
            .insert(flight.id.clone(), flight.clone());
        assert!(engine.share_source("fl1").is_err());
        flight.link_id = None;
        let path = "/logs-from-cards/Imported/flight.BIN".to_owned();
        flight.autopilot_log = Some(FlightLogFile { path: path.clone() });
        engine
            .state
            .flights
            .insert(flight.id.clone(), flight.clone());
        assert!(engine.share_source("fl1").is_err());
        let id = crate::log_entries::entry_id(&path, flight.armed_at_us);
        flight.id.clone_from(&id);
        engine.state.flights.insert(id.clone(), flight);
        assert_eq!(
            engine.share_source(&id).unwrap().log,
            ReplayRead::File { path }
        );
    }
}
