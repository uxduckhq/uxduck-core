//! The terrain vehicles are sent, for a map to draw (ADR-0026 T6): a
//! dataset's squares as their own checked files, and which of them are on
//! this computer. Both come from the cache that answers heights and
//! vehicles, so a map never shows ground a vehicle would not be sent.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use uxduck_contracts::dto::terrain::{
    TerrainDownloadedParams, TerrainDownloadedResult, TerrainMissing, TerrainSquareParams,
    TerrainSquareResult,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::rpc::ClientRequest;
use uxduck_core::domain::client::Capability;
use uxduck_terrain::cache::{Held, Square};
use uxduck_terrain::cover::Bounds;
use uxduck_terrain::{ChunkKey, Dataset, Unavailable};

use crate::terrain::{OFF, dataset, setting, wire};
use crate::{ConnectionId, Engine};

/// A request waiting for the cache, and where to answer it.
#[derive(Debug)]
pub(crate) struct Waiting {
    connection: ConnectionId,
    request_id: Value,
    dataset: Dataset,
    asked: Asked,
}

#[derive(Debug)]
enum Asked {
    Square(ChunkKey),
    Downloaded(Vec<Bounds>),
}

/// The view as rectangles: two across the antimeridian.
fn view(params: &TerrainDownloadedParams) -> Result<Vec<Bounds>, ApiError> {
    let part = |west, east| Bounds {
        south: params.south_deg,
        west,
        north: params.north_deg,
        east,
    };
    let parts = if params.west_deg > params.east_deg {
        vec![part(params.west_deg, 180.0), part(-180.0, params.east_deg)]
    } else {
        vec![part(params.west_deg, params.east_deg)]
    };
    // A view that ends on the antimeridian has nothing on its other side.
    let parts: Vec<Bounds> = parts.into_iter().filter(|b| b.west < b.east).collect();
    if parts.is_empty() || !parts.iter().all(Bounds::valid) {
        return Err(ApiError::new(
            ErrorKind::InvalidValue,
            "a view goes from south to north within ±90°, and from west to east within ±180°",
        ));
    }
    Ok(parts)
}

pub(crate) fn handle(
    engine: &mut Engine,
    request: ClientRequest,
    granted: &[Capability],
) -> Result<Value, ApiError> {
    if !granted.contains(&Capability::Read) {
        return Err(ApiError::new(
            ErrorKind::CapabilityDenied,
            Capability::Read.denied_message(),
        ));
    }
    let (chosen, asked) = match request {
        ClientRequest::TerrainSquare(TerrainSquareParams { square, dataset }) => {
            let key = ChunkKey::parse(&square).ok_or_else(|| {
                ApiError::new(
                    ErrorKind::InvalidValue,
                    "a square is named by its degree, then its row and column in it, such as N53W005/34",
                )
            })?;
            (dataset, Asked::Square(key))
        }
        ClientRequest::TerrainDownloaded(params) => {
            (params.dataset, Asked::Downloaded(view(&params)?))
        }
        _ => return Err(ApiError::new(ErrorKind::Internal, "not a terrain method")),
    };
    let dataset = chosen.map_or_else(|| setting(engine.state.settings.terrain_dataset), dataset);
    // Every answer goes the same way, so a square's file stays out of the trace.
    if let Some((connection, request_id)) = engine.replying_to.take() {
        engine.terrain.squares.push(Waiting {
            connection,
            request_id,
            dataset,
            asked,
        });
    }
    engine.settle_terrain_squares();
    engine.terrain_flush();
    Ok(Value::Null)
}

fn square_result(dataset: Dataset, key: ChunkKey, square: Square) -> TerrainSquareResult {
    let mut result = TerrainSquareResult {
        square: key.name(),
        dataset: wire(dataset),
        release: square.release,
        geoid: dataset.geoid().into(),
        file: None,
        sea: false,
        missing: None,
        detail: None,
    };
    match square.held {
        Ok(Held::File(file)) => result.file = Some(STANDARD.encode(&file)),
        Ok(Held::Sea) => result.sea = true,
        Ok(Held::NoData) => {
            result.missing = Some(TerrainMissing::NoData);
            result.detail = Some(format!("{dataset} has no height here"));
        }
        Err(Unavailable::Offline) => {
            result.missing = Some(TerrainMissing::Offline);
            result.detail = Some("Not available offline: this place was never fetched".into());
        }
        Err(Unavailable::Failed(why)) => {
            result.missing = Some(TerrainMissing::Unavailable);
            result.detail = Some(why);
        }
    }
    result
}

impl Engine {
    /// Answers the squares and views whose files are here, or cannot be had.
    pub(crate) fn settle_terrain_squares(&mut self) {
        for waiting in std::mem::take(&mut self.terrain.squares) {
            if let Some(result) = self.terrain_squares_answer(&waiting) {
                self.answer_terrain_squares(&waiting, &result);
            } else {
                self.terrain.squares.push(waiting);
            }
        }
    }

    fn terrain_squares_answer(&mut self, waiting: &Waiting) -> Option<Value> {
        let now = self.clock.now_us();
        let dataset = waiting.dataset;
        let off = || Unavailable::Failed(OFF.into());
        let result = match &waiting.asked {
            Asked::Square(key) => {
                let square = match &mut self.terrain.cache {
                    Some(cache) => cache.square(dataset, *key, now)?,
                    None => Square {
                        release: None,
                        held: Err(off()),
                    },
                };
                serde_json::to_value(square_result(dataset, *key, square))
            }
            Asked::Downloaded(view) => {
                let downloaded = match &mut self.terrain.cache {
                    Some(cache) => cache.downloaded(dataset, view, now)?,
                    None => Err(off()),
                };
                let names = |keys: Vec<ChunkKey>| keys.into_iter().map(ChunkKey::name).collect();
                serde_json::to_value(match downloaded {
                    Ok(here) => TerrainDownloadedResult {
                        dataset: wire(dataset),
                        release: Some(here.release),
                        squares: names(here.squares),
                        empty: names(here.empty),
                        detail: None,
                    },
                    Err(why) => TerrainDownloadedResult {
                        dataset: wire(dataset),
                        release: None,
                        squares: Vec::new(),
                        empty: Vec::new(),
                        detail: Some(match why {
                            Unavailable::Offline => {
                                "No terrain was ever fetched here, and there is no connection"
                                    .into()
                            }
                            Unavailable::Failed(why) => why,
                        }),
                    },
                })
            }
        };
        Some(result.unwrap_or_default())
    }

    /// Sends an answer, whose trace leaves a square's file out.
    fn answer_terrain_squares(&mut self, waiting: &Waiting, result: &Value) {
        let mut frame = json!({ "jsonrpc": "2.0", "id": waiting.request_id, "result": result });
        let text = frame.to_string();
        if let Some(file) = frame["result"].get_mut("file")
            && let Some(length) = file.as_str().map(str::len)
        {
            *file = format!("({length} characters of terrain left out)").into();
        }
        self.send_text(waiting.connection, text, &frame);
    }
}
