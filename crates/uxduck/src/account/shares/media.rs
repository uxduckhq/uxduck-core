use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tempfile::TempPath;
use tokio::io::AsyncWriteExt;
use uxduck_contracts::dto::share::{
    FlightShare, ShareFile, ShareFileKind, ShareListResult, ShareOpenResult,
};
use uxduck_contracts::errors::ApiError;

use super::{Account, Shares, cache, invalid, unreachable, unreadable_reply};

/// A successful online `share/check` keeps a viewer's local grant alive.
/// Abandoned windows lose their private log and media access after this long.
const GRANT_LIFETIME: Duration = Duration::from_mins(5);

#[derive(Debug)]
struct Replay {
    id: String,
    generation: u64,
    session: [u8; 32],
    videos: usize,
    until: Instant,
    log: Option<TempPath>,
    active: Arc<()>,
}

#[derive(Clone, Debug, Default)]
pub(in crate::account) struct Replays(Arc<Mutex<HashMap<String, Replay>>>);

impl Replays {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Replay>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(in crate::account) fn clear(&self) {
        self.lock().clear();
    }

    pub(in crate::account) fn release(&self, path: &str) {
        if let Some(replay) = self
            .lock()
            .values_mut()
            .find(|r| r.log.as_deref() == Some(Path::new(path)))
        {
            replay.log = None;
        }
    }

    pub(super) fn reconcile(&self, list: &ShareListResult, generation: u64) {
        let ids: HashSet<_> = list
            .received
            .iter()
            .chain(&list.sent)
            .map(|s| &s.id)
            .collect();
        self.lock()
            .retain(|_, r| r.generation != generation || ids.contains(&r.id));
    }

    pub(super) fn remove(&self, id: &str, generation: u64) {
        self.lock()
            .retain(|_, r| r.generation != generation || r.id != id);
    }

    pub(super) fn refused(&self, status: StatusCode, id: Option<&str>, generation: u64) {
        match (status, id) {
            (StatusCode::UNAUTHORIZED, _) => self.lock().retain(|_, r| r.generation != generation),
            (StatusCode::FORBIDDEN | StatusCode::NOT_FOUND | StatusCode::GONE, Some(id)) => {
                self.remove(id, generation);
            }
            _ => {}
        }
    }

    pub(super) fn renew(&self, id: &str, generation: u64) {
        let now = Instant::now();
        for replay in self.lock().values_mut() {
            if replay.generation == generation && replay.id == id && replay.until > now {
                replay.until = now + GRANT_LIFETIME;
            }
        }
    }
}

impl Shares<'_> {
    pub(super) async fn open(&self, share: FlightShare) -> Result<ShareOpenResult, ApiError> {
        let log = self.download(&share.id, &share.draft.files[0]).await?;
        let current = self.check(&share.id).await?;
        if current.draft != share.draft {
            return Err(invalid("The shared flight changed. Open it again."));
        }
        let mut secret = [0; 32];
        getrandom::fill(&mut secret)
            .map_err(|_| invalid("Could not secure this replay. Try again."))?;
        let grant = crate::spool::hex(&secret);
        let video_paths = (1..share.draft.files.len())
            .map(|index| format!("/api/flight-shares/{grant}/{index}"))
            .collect::<Vec<_>>();
        let log_path = log
            .to_str()
            .ok_or_else(|| invalid("The replay folder's name is not valid text."))?
            .to_owned();
        let mut entries = self.account.shares.lock();
        self.current()?;
        entries.insert(
            grant,
            Replay {
                id: share.id.clone(),
                generation: self.generation,
                session: Sha256::digest(self.token).into(),
                videos: video_paths.len(),
                until: Instant::now() + GRANT_LIFETIME,
                log: Some(log),
                active: Arc::new(()),
            },
        );
        Ok(ShareOpenResult {
            share: current,
            log_path,
            video_paths,
        })
    }

    async fn download(&self, id: &str, log: &ShareFile) -> Result<TempPath, ApiError> {
        let extension = match log.kind {
            ShareFileKind::Tlog => ".tlog",
            ShareFileKind::Bin => ".bin",
            ShareFileKind::Ulg => ".ulg",
            ShareFileKind::Mp4 | ShareFileKind::Track => return Err(unreadable_reply()),
        };
        if log.size > crate::replay::most() {
            return Err(invalid(crate::replay::too_long("shared log", log.size)));
        }
        let request = self.client.get(format!("{}/{id}/files/0", self.base));
        let mut response = self.send(request, Some(id)).await?;
        let incomplete =
            || invalid("The shared log does not match its expected size. Open the flight again.");
        if response.status() != StatusCode::OK
            || response.content_length().is_some_and(|n| n != log.size)
        {
            return Err(incomplete());
        }
        let dir = cache(&self.account.data_dir);
        let io_error = |e| invalid(format!("Could not save the shared log for replay: {e}"));
        tokio::fs::create_dir_all(&dir).await.map_err(io_error)?;
        let (file, path) = tempfile::Builder::new()
            .prefix("replay-")
            .rand_bytes(32)
            .suffix(extension)
            .tempfile_in(dir)
            .map_err(io_error)?
            .into_parts();
        let mut file = tokio::fs::File::from_std(file);
        let mut remaining = log.size;
        while let Some(bytes) = response.chunk().await.map_err(|_| unreachable())? {
            if self.account.generation.load(Ordering::SeqCst) != self.generation {
                return Err(super::session_changed());
            }
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or_else(incomplete)?;
            file.write_all(&bytes).await.map_err(io_error)?;
        }
        if remaining != 0 {
            return Err(incomplete());
        }
        file.flush().await.map_err(io_error)?;
        Ok(path)
    }
}

#[derive(Clone)]
pub(crate) struct ShareMedia(Arc<Account>);

impl ShareMedia {
    pub(in crate::account) fn start(account: &Arc<Account>) -> Self {
        let weak = Arc::downgrade(account);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(GRANT_LIFETIME).await;
                let Some(account) = weak.upgrade() else {
                    return;
                };
                let now = Instant::now();
                account.shares.lock().retain(|_, r| r.until > now);
            }
        });
        Self(account.clone())
    }

    pub(crate) fn clear_stale(data_dir: &Path) -> std::io::Result<()> {
        let dir = cache(data_dir);
        if dir.try_exists()? {
            if !dir.symlink_metadata()?.is_dir() {
                return Err(std::io::Error::other(
                    "The private replay cache must be a directory.",
                ));
            }
            for file in std::fs::read_dir(dir)? {
                let file = file?;
                if file.file_name().to_string_lossy().starts_with("replay-") {
                    std::fs::remove_file(file.path())?;
                }
            }
        }
        Ok(())
    }

    /// The account's own camera video, for a replay on this computer whose
    /// recording is not here (S436): `during` lists it, and a stretch plays
    /// as `<device>/<id>/playlist.m3u8?from=&to=` and its `segments/<seq>`,
    /// read from the account under this computer's sign-in. `during` asks
    /// for this computer's video unless the page names another computer.
    pub(crate) async fn account_video(
        &self,
        own_device: &str,
        rest: &str,
        query: &HashMap<String, String>,
    ) -> Response {
        let account = &self.0;
        let Some(upstream_path) = account_video_path(rest, query, own_device) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let Some(token) = account.token() else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let (Some(api), Some(client)) = (account.api.as_ref(), super::transfer_client()) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let Ok(upstream) = client
            .get(format!("{api}/v1/recordings/{upstream_path}"))
            .bearer_auth(&token)
            .send()
            .await
        else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        if account.token().as_deref() != Some(&token) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let status = upstream.status();
        if status != StatusCode::OK {
            return if status.is_client_error() {
                status
            } else {
                StatusCode::BAD_GATEWAY
            }
            .into_response();
        }
        let mut response = Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, "private, no-store")
            .header("cross-origin-resource-policy", "same-origin")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
        for name in [header::CONTENT_TYPE, header::CONTENT_LENGTH] {
            if let Some(value) = upstream.headers().get(&name) {
                response = response.header(name, value);
            }
        }
        response
            .body(Body::from_stream(upstream.bytes_stream()))
            .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
    }

    pub(crate) async fn play(
        &self,
        grant: &str,
        file: usize,
        range: Option<HeaderValue>,
    ) -> Response {
        let account = &self.0;
        let generation = account.generation.load(Ordering::SeqCst);
        let (id, session, active) = {
            let entries = account.shares.lock();
            let Some(r) = entries.get(grant).filter(|r| {
                (1..=r.videos).contains(&file)
                    && r.until > Instant::now()
                    && r.generation == generation
            }) else {
                return StatusCode::FORBIDDEN.into_response();
            };
            (r.id.clone(), r.session, Arc::downgrade(&r.active))
        };
        let Some(token) = account
            .token()
            .filter(|token| session == <[u8; 32]>::from(Sha256::digest(token)))
        else {
            return StatusCode::FORBIDDEN.into_response();
        };
        let (Some(api), Some(client)) = (account.api.as_ref(), super::transfer_client()) else {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        };
        let mut request = client
            .get(format!("{api}/v1/flight-shares/{id}/files/{file}"))
            .bearer_auth(&token);
        if let Some(value) = range {
            request = request.header(header::RANGE, value);
        }
        let Ok(upstream) = request.send().await else {
            return StatusCode::BAD_GATEWAY.into_response();
        };
        if active.strong_count() == 0 || account.token().as_deref() != Some(&token) {
            return StatusCode::FORBIDDEN.into_response();
        }
        let status = upstream.status();
        if status == StatusCode::RANGE_NOT_SATISFIABLE {
            let mut response = status.into_response();
            if let Some(value) = upstream.headers().get(header::CONTENT_RANGE) {
                response
                    .headers_mut()
                    .insert(header::CONTENT_RANGE, value.clone());
            }
            return response;
        }
        if !matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT) {
            account.shares.refused(status, Some(&id), generation);
            return if status.is_client_error() {
                status
            } else {
                StatusCode::BAD_GATEWAY
            }
            .into_response();
        }
        let mut response = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "video/mp4")
            .header(header::CACHE_CONTROL, "private, no-store")
            .header("cross-origin-resource-policy", "same-origin")
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
        for name in [
            header::CONTENT_LENGTH,
            header::CONTENT_RANGE,
            header::ACCEPT_RANGES,
        ] {
            if let Some(value) = upstream.headers().get(&name) {
                response = response.header(name, value);
            }
        }
        let stream = upstream
            .bytes_stream()
            .take_while(move |_| futures::future::ready(active.strong_count() > 0));
        response
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
    }
}

/// The API's path for what the page asked of the account's video (S436),
/// or none when it is not one of the three: a stretch's playlist, one of
/// its segments, or the video during a span. Only these leave, with ids
/// checked, so the page cannot reach anything else of the account.
pub(crate) fn account_video_path(
    rest: &str,
    query: &HashMap<String, String>,
    own_device: &str,
) -> Option<String> {
    let device_ok = |d: &str| {
        d.len() == 18
            && d.starts_with("dv")
            && d[2..]
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    let id_ok = |id: &str| {
        (1..=120).contains(&id.len())
            && id != "."
            && id != ".."
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    let number = |key: &str| query.get(key)?.parse::<u64>().ok();
    match rest.split('/').collect::<Vec<_>>().as_slice() {
        ["during"] => {
            let (from, to) = (number("fromUs")?, number("toUs")?);
            let device = query.get("device").map_or(own_device, String::as_str);
            device_ok(device).then(|| format!("during?fromUs={from}&toUs={to}&device={device}"))
        }
        [device, id, "playlist.m3u8"] if device_ok(device) && id_ok(id) => {
            let (from, to) = (number("from")?, number("to")?);
            Some(format!("{device}/{id}/playlist.m3u8?from={from}&to={to}"))
        }
        [device, id, "segments", seq] if device_ok(device) && id_ok(id) => {
            let seq = seq.parse::<u32>().ok()?;
            Some(format!("{device}/{id}/segments/{seq}"))
        }
        _ => None,
    }
}
