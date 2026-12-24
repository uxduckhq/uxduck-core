//! Terrain on this computer (S23, ADR-0026 T3): the files the cache keeps
//! under `<data dir>/terrain/`, by their path in the bucket, and fetches
//! from `https://terrain.uxduck.com`. Nothing is checked here; the engine's
//! cache checks every file against the signed manifest before it is used
//! or kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures::StreamExt;
use uxduck_engine::terrain::TerrainPort;
use uxduck_terrain::manifest::DEFAULT_BASE_URL;
use uxduck_terrain::{Arrived, FetchError, Order};

use crate::daemon::engine_task::EngineHandle;

/// No terrain file is near this large.
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;

/// Where terrain comes from, and the key its manifest must be signed with.
#[derive(Clone, Debug)]
pub struct Source {
    pub base_url: String,
    pub key: Option<String>,
}

impl Source {
    /// `UXDUCK_TERRAIN_URL` serves it from elsewhere (a test fixture), and
    /// `none` turns terrain off (tests fetch nothing). The public key is
    /// the release key (`crate::update::data_key`). A development build
    /// takes `UXDUCK_TERRAIN_KEY` instead.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let base_url = match crate::update::url_override("UXDUCK_TERRAIN_URL") {
            Some(url) if url == "none" => return None,
            Some(url) if !url.trim().is_empty() => url,
            _ => DEFAULT_BASE_URL.to_owned(),
        };
        let key = std::env::var("UXDUCK_TERRAIN_KEY")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .unwrap_or_else(crate::update::data_key);
        Some(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            key: Some(key),
        })
    }
}

/// The engine's port: each order on its own task.
pub struct Host {
    dir: PathBuf,
    base_url: String,
    engine: EngineHandle,
}

impl Host {
    #[must_use]
    pub fn new(data_dir: &Path, base_url: String, engine: EngineHandle) -> Self {
        Self {
            dir: data_dir.join("terrain"),
            base_url,
            engine,
        }
    }
}

/// A key as a path under the folder; `None` for one that would leave it.
fn path(dir: &Path, key: &str) -> Option<PathBuf> {
    let plain = !key.is_empty()
        && key.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        });
    plain.then(|| dir.join(key))
}

impl TerrainPort for Host {
    fn order(&mut self, order: Order) {
        let dir = self.dir.clone();
        let base_url = self.base_url.clone();
        let engine = self.engine.clone();
        tokio::spawn(async move {
            let arrived = match order {
                Order::Read { key } => {
                    let bytes = path(&dir, &key).and_then(|p| std::fs::read(p).ok());
                    Some(Arrived::Read { key, bytes })
                }
                Order::Fetch { key } => {
                    // A full address (the seabed's, ADR-0043) as it is; else the bucket's.
                    let url = if key.starts_with("https://") {
                        key.clone()
                    } else {
                        format!("{base_url}/{key}")
                    };
                    let result = fetch(&url).await;
                    Some(Arrived::Fetched { key, result })
                }
                Order::Write { key, bytes } => {
                    let result = write(&dir, &key, &bytes);
                    Some(Arrived::Written { key, result })
                }
                Order::Remove { prefix } => {
                    if let Some(folder) = path(&dir, prefix.trim_end_matches('/')) {
                        let _ = std::fs::remove_dir_all(folder);
                    }
                    None
                }
                Order::List { prefix } => {
                    // A folder of thousands of files, off the daemon's own threads.
                    let named = tokio::task::spawn_blocking({
                        let prefix = prefix.clone();
                        move || list(&dir, &prefix)
                    });
                    let result = named.await.unwrap_or_else(|e| Err(e.to_string()));
                    Some(Arrived::Listed { prefix, result })
                }
            };
            if let Some(arrived) = arrived {
                let _ = engine.run(move |e| e.terrain_arrived(arrived)).await;
            }
        });
    }
}

/// The keys of the files kept under a prefix; none when its folder is not
/// there. A file still being written has another name (`write`).
fn list(dir: &Path, prefix: &str) -> Result<Vec<String>, String> {
    let prefix = prefix.trim_end_matches('/');
    let root = path(dir, prefix).ok_or_else(|| format!("{prefix} is not a terrain folder"))?;
    let mut keys = Vec::new();
    let mut folders = vec![(root, prefix.to_owned())];
    while let Some((folder, key)) = folders.pop() {
        let failed = |e: std::io::Error| format!("{}: {e}", folder.display());
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
        };
        for entry in entries {
            let entry = entry.map_err(failed)?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let key = format!("{key}/{name}");
            if entry.file_type().map_err(failed)?.is_dir() {
                folders.push((entry.path(), key));
            } else if entry.path().extension().is_none_or(|e| e != "part") {
                keys.push(key);
            }
        }
    }
    Ok(keys)
}

fn write(dir: &Path, key: &str, bytes: &[u8]) -> Result<(), String> {
    let path = path(dir, key).ok_or_else(|| format!("{key} is not a terrain file"))?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    let part = path.with_extension("part");
    std::fs::write(&part, bytes)
        .and_then(|()| std::fs::rename(&part, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

async fn fetch(url: &str) -> Result<Vec<u8>, FetchError> {
    let failed = |offline: bool, message: String| FetchError { offline, message };
    let client = crate::sim::catalogue::client().map_err(|e| failed(false, e))?;
    let response = client
        .get(url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| {
            let offline = e.is_connect() || e.is_timeout();
            let why = if e.is_request() && !offline {
                "the connection was lost before it answered".to_owned()
            } else {
                e.without_url().to_string()
            };
            failed(offline, format!("cannot fetch {url}: {why}"))
        })?;
    if !response.status().is_success() {
        return Err(failed(
            false,
            format!("cannot fetch {url}: {}", response.status()),
        ));
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_FILE_BYTES as u64)
    {
        return Err(failed(false, format!("{url} is too large")));
    }

    // Content-Length is only an early rejection: chunked and close-delimited
    // responses need the same cap while their body is being read.
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| {
            failed(
                e.is_timeout(),
                format!("cannot fetch {url}: {}", e.without_url()),
            )
        })?;
        if chunk.len() > MAX_FILE_BYTES - bytes.len() {
            return Err(failed(false, format!("{url} is too large")));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Response, header};
    use axum::routing::get;

    const LIMIT: usize = 16 * 1024 * 1024;

    fn chunks(length: usize) -> impl futures::Stream<Item = Result<Vec<u8>, std::io::Error>> {
        const CHUNK: usize = 64 * 1024;
        futures::stream::iter(
            (0..length.div_ceil(CHUNK))
                .map(move |index| Ok(vec![b'x'; CHUNK.min(length - index * CHUNK)])),
        )
    }

    async fn fetch_body(body: Body, length: Option<usize>) -> Result<Vec<u8>, FetchError> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let mut response = Response::builder();
        if let Some(length) = length {
            response = response.header(header::CONTENT_LENGTH, length);
        }
        let response = Arc::new(tokio::sync::Mutex::new(Some(response.body(body).unwrap())));
        let app = axum::Router::new().route(
            "/",
            get(move || {
                let response = response.clone();
                async move {
                    response
                        .lock()
                        .await
                        .take()
                        .expect("only one terrain fetch")
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result = tokio::time::timeout(Duration::from_secs(5), fetch(&url)).await;
        server.abort();
        result.expect("terrain fetching must not wait for an oversized stream to end")
    }

    #[tokio::test]
    async fn fetch_accepts_a_small_file_with_content_length() {
        let bytes = fetch_body(Body::from("terrain"), Some(7)).await.unwrap();
        assert_eq!(bytes, b"terrain");
    }

    #[tokio::test]
    async fn fetch_accepts_exactly_the_limit_with_content_length() {
        let bytes = fetch_body(Body::from_stream(chunks(LIMIT)), Some(LIMIT))
            .await
            .unwrap();
        assert_eq!(bytes, vec![b'x'; LIMIT]);
    }

    #[tokio::test]
    async fn fetch_rejects_an_oversized_content_length_before_reading_the_body() {
        let body = Body::from_stream(futures::stream::pending::<Result<Vec<u8>, std::io::Error>>());
        let error = fetch_body(body, Some(LIMIT + 1)).await.unwrap_err();
        assert!(error.message.ends_with("is too large"), "{error:?}");
        assert!(!error.offline);
    }

    #[tokio::test]
    async fn fetch_accepts_a_small_chunked_file() {
        let bytes = fetch_body(Body::from_stream(chunks(123)), None)
            .await
            .unwrap();
        assert_eq!(bytes, vec![b'x'; 123]);
    }

    #[tokio::test]
    async fn fetch_accepts_exactly_the_limit_without_content_length() {
        let bytes = fetch_body(Body::from_stream(chunks(LIMIT)), None)
            .await
            .unwrap();
        assert_eq!(bytes, vec![b'x'; LIMIT]);
    }

    #[tokio::test]
    async fn fetch_rejects_an_oversized_chunked_file() {
        let Err(error) = fetch_body(Body::from_stream(chunks(LIMIT + 1)), None).await else {
            panic!("a chunked body above the terrain limit must be rejected");
        };
        assert!(error.message.ends_with("is too large"), "{error:?}");
        assert!(!error.offline);
    }

    #[tokio::test]
    async fn fetch_rejects_a_chunked_file_one_byte_over_the_limit_before_eof() {
        let body = Body::from_stream(chunks(LIMIT + 1).chain(futures::stream::pending()));
        let error = fetch_body(body, None).await.unwrap_err();
        assert!(error.message.ends_with("is too large"), "{error:?}");
        assert!(!error.offline);
    }

    #[tokio::test]
    async fn fetch_reports_a_truncated_body_as_an_error() {
        let body = Body::from_stream(futures::stream::once(async {
            Err::<Vec<u8>, _>(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated",
            ))
        }));
        let error = fetch_body(body, None).await.unwrap_err();
        assert!(error.message.contains("cannot fetch"), "{error:?}");
        assert!(!error.offline);
    }

    #[tokio::test]
    async fn fetch_tells_no_connection_from_one_lost_before_the_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/manifest.json", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                drop(listener.accept().await.unwrap());
            }
        });
        let lost = fetch(&url).await.unwrap_err();
        assert_eq!(
            lost.message,
            format!("cannot fetch {url}: the connection was lost before it answered")
        );
        assert!(!lost.offline);
        server.abort();
        let _ = server.await;
        let none = fetch(&url).await.unwrap_err();
        assert!(none.offline, "{none:?}");
        assert_eq!(none.message.matches("http://").count(), 1, "{none:?}");
    }

    #[test]
    fn keys_stay_in_the_folder() {
        let dir = Path::new("/data/terrain");
        assert_eq!(
            path(dir, "alos/2026-10-14/N53W005/34.uxdt"),
            Some(dir.join("alos/2026-10-14/N53W005/34.uxdt"))
        );
        assert_eq!(path(dir, "manifest.json"), Some(dir.join("manifest.json")));
        assert_eq!(path(dir, "../etc/passwd"), None);
        assert_eq!(path(dir, "alos//x"), None);
        assert_eq!(path(dir, "/etc/passwd"), None);
        assert_eq!(path(dir, ""), None);
    }

    #[test]
    fn a_file_is_kept_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "alos/r/N53W005/00.uxdt", b"x").unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("alos/r/N53W005/00.uxdt")).unwrap(),
            b"x"
        );
        assert!(write(dir.path(), "../x", b"x").is_err());
    }

    #[test]
    fn kept_files_are_named_by_their_keys() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(list(dir.path(), "alos/r/"), Ok(vec![]), "nothing kept yet");
        for key in [
            "alos/r/N53W005/00.uxdt",
            "alos/r/N53W005/01.uxdt",
            "alos/r/cells/N50W005.json",
            "alos/older/N53W005/00.uxdt",
            "copernicus/r/N53W005/00.uxdt",
        ] {
            write(dir.path(), key, b"x").unwrap();
        }
        std::fs::write(dir.path().join("alos/r/N53W005/02.part"), b"half").unwrap();
        let mut keys = list(dir.path(), "alos/r/").unwrap();
        keys.sort();
        assert_eq!(
            keys,
            [
                "alos/r/N53W005/00.uxdt",
                "alos/r/N53W005/01.uxdt",
                "alos/r/cells/N50W005.json"
            ]
        );
        assert!(list(dir.path(), "../").is_err());
        std::fs::write(dir.path().join("file"), b"x").unwrap();
        assert!(list(dir.path(), "file").is_err(), "not a folder");
    }
}
