//! What is on this computer: the chunks' own files, for a map to draw the
//! heights from, and which chunks are kept here at all.
//!
//! The host names a release's kept files once, when first asked, and the
//! cache follows what is written, found missing and removed from then on. A
//! file is taken by its name; its checksum is checked when it is read, and
//! one that does not match is fetched again as for any lookup.

use std::collections::BTreeSet;
use std::sync::Arc;

use super::{Order, RETRY_US, Slot, Terrain, Unavailable, Wanted, current, want};
use crate::cover::{Bounds, MAX_CHUNKS, chunks_in};
use crate::dataset::{CHUNKS_PER_SIDE, Cell, ChunkKey, Dataset};
use crate::manifest::{Release, TileKind};

/// One release's files on this computer.
#[derive(Debug)]
pub(super) struct Files {
    listing: Listing,
    chunks: BTreeSet<ChunkKey>,
    cells: BTreeSet<Cell>,
}

#[derive(Debug)]
enum Listing {
    Asked,
    Done,
    Failed { why: String, at_us: u64 },
}

/// A square's file, or why it has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Held {
    /// The chunk's file, checked against the manifest ([`crate::chunk`]).
    File(Arc<[u8]>),
    /// Sea all over, by the tile grid: 0 m.
    Sea,
    /// The dataset has no height anywhere in it.
    NoData,
}

/// The answer for a square.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Square {
    /// The release answered from, when there is a manifest.
    pub release: Option<String>,
    pub held: Result<Held, Unavailable>,
}

/// Which squares of a view are on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Downloaded {
    pub release: String,
    pub squares: Vec<ChunkKey>,
    /// Squares known to have nothing to download: sea, or no data. Only for
    /// a view of at most [`MAX_CHUNKS`] squares.
    pub empty: Vec<ChunkKey>,
}

/// Whether two rectangles share more than an edge.
fn overlaps(a: Bounds, b: Bounds) -> bool {
    a.south < b.north && b.south < a.north && a.west < b.east && b.west < a.east
}

fn square(south: f64, west: f64, side: f64) -> Bounds {
    Bounds {
        south,
        west,
        north: south + side,
        east: west + side,
    }
}

/// How many squares a rectangle touches, at most.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "at most 1441 by 2881"
)]
fn squares_across(bounds: Bounds) -> usize {
    let per = f64::from(CHUNKS_PER_SIDE);
    let side = |from: f64, to: f64| ((to * per).ceil() - (from * per).floor()).max(0.0) as usize;
    side(bounds.south, bounds.north) * side(bounds.west, bounds.east)
}

impl Terrain {
    /// A square's own file from a dataset's current release, or `None`
    /// while what it needs is read or fetched: ask again after the next
    /// [`arrived`](Self::arrived). Fetched, it is kept, as for a lookup.
    pub fn square(&mut self, dataset: Dataset, key: ChunkKey, now_us: u64) -> Option<Square> {
        self.refresh_if_due(now_us);
        let manifest = match self.manifest_or_why()? {
            Ok(manifest) => manifest,
            Err(why) => {
                return Some(Square {
                    release: None,
                    held: Err(why),
                });
            }
        };
        let release = match current(&manifest, dataset) {
            Ok(release) => release,
            Err(why) => {
                return Some(Square {
                    release: None,
                    held: Err(why),
                });
            }
        };
        let answer = |held| {
            Some(Square {
                release: Some(release.id.clone()),
                held,
            })
        };
        if let Some(empty) = self.empty(release, key) {
            return answer(Ok(empty));
        }
        let cell_path = release.cell_path(key.tile.cell());
        if !matches!(self.cells.get(&cell_path), Some(Slot::Ready(_))) {
            return match want(&mut self.cells, cell_path, &mut self.orders, now_us) {
                Wanted::Failed(why) => answer(Err(why)),
                Wanted::Waiting | Wanted::Ready => None,
            };
        }
        let path = release.chunk_path(key);
        if let Some(Slot::Ready(loaded)) = self.chunks.get(&path) {
            return answer(Ok(Held::File(loaded.file.clone())));
        }
        match want(&mut self.chunks, path, &mut self.orders, now_us) {
            Wanted::Failed(why) => answer(Err(why)),
            Wanted::Waiting | Wanted::Ready => None,
        }
    }

    /// What a square without a file is, as far as the manifest and the cell
    /// indexes here say; `None` for one with a file, or not known yet.
    fn empty(&self, release: &Release, key: ChunkKey) -> Option<Held> {
        let cell = key.tile.cell();
        if release.is_sea_cell(cell) {
            return Some(Held::Sea);
        }
        if !release.cells.contains_key(&cell.name()) {
            return Some(Held::NoData);
        }
        let Some(Slot::Ready(index)) = self.cells.get(&release.cell_path(cell)) else {
            return None;
        };
        match index.tile(key.tile) {
            TileKind::Sea => Some(Held::Sea),
            TileKind::NoData => Some(Held::NoData),
            TileKind::Data(entry) => entry.chunks[key.index()].is_empty().then_some(Held::NoData),
        }
    }

    /// Which squares of a view are on this computer, from a dataset's
    /// current release, or `None` while the host names them. A view across
    /// the antimeridian is two rectangles. Fetches no terrain.
    ///
    /// # Errors
    /// When there is no manifest to say which release is current, or the
    /// host could not name its files.
    pub fn downloaded(
        &mut self,
        dataset: Dataset,
        view: &[Bounds],
        now_us: u64,
    ) -> Option<Result<Downloaded, Unavailable>> {
        self.refresh_if_due(now_us);
        let manifest = match self.manifest_or_why()? {
            Ok(manifest) => manifest,
            Err(why) => return Some(Err(why)),
        };
        let release = match current(&manifest, dataset) {
            Ok(release) => release,
            Err(why) => return Some(Err(why)),
        };
        if let Err(why) = self.list(release, now_us)? {
            return Some(Err(why));
        }
        let prefix = release.prefix();
        let files = self.on_disk.get(&prefix)?;
        let side = 1.0 / f64::from(CHUNKS_PER_SIDE);
        let squares = files
            .chunks
            .iter()
            .copied()
            .filter(|key| {
                let (south, west) = key.south_west();
                let square = square(south, west, side);
                view.iter().any(|bounds| overlaps(square, *bounds))
            })
            .collect();
        // Past that, squares are too small on a map to tell apart.
        let small = view.iter().map(|b| squares_across(*b)).sum::<usize>() <= MAX_CHUNKS;
        let mut empty = Vec::new();
        if small {
            let keys: BTreeSet<ChunkKey> = view.iter().flat_map(|b| chunks_in(*b)).collect();
            let kept_cells: BTreeSet<Cell> = keys
                .iter()
                .map(|key| key.tile.cell())
                .filter(|cell| files.cells.contains(cell))
                .collect();
            let mut reading = false;
            for cell in kept_cells {
                let path = release.cell_path(cell);
                if !self.cells.contains_key(&path) {
                    want(&mut self.cells, path.clone(), &mut self.orders, now_us);
                }
                reading |= matches!(self.cells.get(&path), Some(Slot::Reading));
            }
            if reading {
                return None;
            }
            empty = keys
                .into_iter()
                .filter(|key| self.empty(release, *key).is_some())
                .collect();
        }
        Some(Ok(Downloaded {
            release: release.id.clone(),
            squares,
            empty,
        }))
    }

    /// Whether a release's files are known, asking the host for them when
    /// they are not; `None` while it names them.
    pub(super) fn list(
        &mut self,
        release: &Release,
        now_us: u64,
    ) -> Option<Result<(), Unavailable>> {
        let prefix = release.prefix();
        match self.on_disk.get(&prefix).map(|files| &files.listing) {
            Some(Listing::Done) => return Some(Ok(())),
            Some(Listing::Asked) => return None,
            Some(Listing::Failed { why, at_us }) if now_us.saturating_sub(*at_us) < RETRY_US => {
                return Some(Err(Unavailable::Failed(why.clone())));
            }
            Some(Listing::Failed { .. }) | None => {}
        }
        self.on_disk.insert(
            prefix.clone(),
            Files {
                listing: Listing::Asked,
                chunks: BTreeSet::new(),
                cells: BTreeSet::new(),
            },
        );
        self.orders.push(Order::List { prefix });
        None
    }

    /// Whether a chunk's file is here, once [`list`](Self::list) says so.
    pub(super) fn is_on_disk(&self, release: &Release, key: ChunkKey) -> bool {
        self.on_disk
            .get(&release.prefix())
            .is_some_and(|files| files.chunks.contains(&key))
    }

    /// The host named a release's files; those written meanwhile are here too.
    pub(super) fn listed(
        &mut self,
        prefix: &str,
        result: Result<Vec<String>, String>,
        now_us: u64,
    ) {
        let Some(files) = self.on_disk.get_mut(prefix) else {
            return;
        };
        match result {
            Ok(keys) => {
                files.listing = Listing::Done;
                for name in keys.iter().filter_map(|key| key.strip_prefix(prefix)) {
                    files.add(name);
                }
            }
            Err(why) => {
                files.listing = Listing::Failed {
                    why: format!("the terrain on this computer could not be listed: {why}"),
                    at_us: now_us,
                };
            }
        }
    }

    fn files_of(&mut self, key: &str) -> Option<(&mut Files, String)> {
        let prefix = self.release_for(key)?.prefix();
        let name = key.strip_prefix(&prefix)?.to_owned();
        Some((self.on_disk.get_mut(&prefix)?, name))
    }

    /// A file finished writing.
    pub(super) fn now_on_disk(&mut self, key: &str) {
        if let Some((files, name)) = self.files_of(key) {
            files.add(&name);
        }
    }

    /// A file was missing, or not what the manifest says.
    pub(super) fn not_on_disk(&mut self, key: &str) {
        if let Some((files, name)) = self.files_of(key) {
            if let Some(chunk) = chunk_named(&name) {
                files.chunks.remove(&chunk);
            } else if let Some(cell) = cell_named(&name) {
                files.cells.remove(&cell);
            }
        }
    }
}

impl Files {
    fn add(&mut self, name: &str) {
        if let Some(chunk) = chunk_named(name) {
            self.chunks.insert(chunk);
        } else if let Some(cell) = cell_named(name) {
            self.cells.insert(cell);
        }
    }
}

fn chunk_named(name: &str) -> Option<ChunkKey> {
    ChunkKey::parse(name.strip_suffix(".uxdt")?)
}

fn cell_named(name: &str) -> Option<Cell> {
    Cell::parse(name.strip_prefix("cells/")?.strip_suffix(".json")?)
}
