#![allow(clippy::expect_used, clippy::unwrap_used, reason = "tests")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderMap, Method, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::json;
use sha2::{Digest, Sha256};
use uxduck_contracts::dto::account::AccountState;
use uxduck_engine::runtime::Credentials as _;

use super::media::account_video_path;
use super::*;
use crate::adapters::credentials::FileCredentials;

const ID: &str = "4acc0c5a-c0c1-4909-a5d2-791ecba86970";
const SESSION: &str = "test-desktop-session";
const PART_BYTES: usize = 4 * 1024 * 1024;

struct Test {
    _dir: tempfile::TempDir,
    account: Arc<Account>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Test {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Test {
    fn shares(&self) -> Shares<'_> {
        Shares::new(
            &self.account,
            self.account.api.as_deref().unwrap(),
            0,
            SESSION,
        )
        .unwrap()
    }

    async fn open(&self) -> Result<Value, ApiError> {
        self.account
            .act(AccountAction::ShareOpen { id: ID.into() })
            .await
    }
}

async fn setup(
    reply: impl Fn(Method, &str, HeaderMap, Bytes) -> Response + Send + Sync + 'static,
) -> Test {
    let reply = Arc::new(reply);
    let app = Router::new()
        .fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, bytes: Bytes| {
                let reply = Arc::clone(&reply);
                async move {
                    assert_eq!(headers[header::AUTHORIZATION], format!("Bearer {SESSION}"));
                    let full = uri.path_and_query().map_or(uri.path(), |p| p.as_str());
                    let path = full.strip_prefix("/v1/flight-shares").unwrap_or(full);
                    reply(method, path, headers, bytes)
                }
            },
        )
        .layer(DefaultBodyLimit::max(PART_BYTES));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let mut credentials = FileCredentials::new(dir.path());
    credentials.set(TOKEN, SESSION).unwrap();
    assert!(credentials.remember_person(SESSION, "owner").unwrap());
    let account = Arc::new(Account {
        api: Some(api),
        client: crate::online::client(Duration::from_secs(5)),
        credentials,
        session_change: Mutex::new(()),
        challenge: Mutex::new(None),
        generation: AtomicU64::new(0),
        last: Mutex::new(AccountState::default()),
        analytics_internal: Mutex::new(None),
        hosted_models: Mutex::new(None),
        refused: Mutex::new(None),
        shared_dir: dir.path().join("shared"),
        data_dir: dir.path().to_owned(),
        shares: Replays::default(),
    });
    Test {
        _dir: dir,
        account,
        server,
    }
}

fn share() -> Value {
    json!({
        "id": ID, "owner": "ana", "flightId": "fl1", "vehicleName": "Bravo", "name": "Circuit",
        "armedAtUs": 1_700_000_000_000_000_u64, "endedAtUs": 1_700_000_001_000_000_u64, "simulated": false,
        "files": [
            {"kind":"tlog", "name":"Flight.tlog", "size":3, "startedAtUs":1_700_000_000_000_000_u64,"durationUs":1_000_000},
            {"kind":"mp4", "name":"Camera.mp4", "size":5, "startedAtUs":1_700_000_000_001_000_u64,"durationUs":999_000}
        ]
    })
}

#[tokio::test]
async fn upload_parts_are_verified_and_in_order_before_publishing() {
    let log = vec![7; PART_BYTES + 3];
    let mut published = share();
    published["files"][0]["size"] = json!(log.len());
    published["recipient"] = json!("viewer@example.org");
    let draft: FlightShareDraft = serde_json::from_value(published.clone()).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = seen.clone();
    let test = setup(move |method, path, headers, bytes| {
        recorded.lock().unwrap().push(format!("{method} {path}"));
        if path.is_empty() {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["email"], "viewer@example.org");
            assert_eq!(body["files"], published["files"]);
            let mut content = Sha256::new();
            content.update(Sha256::digest(vec![7; PART_BYTES]));
            content.update(Sha256::digest([7; 3]));
            content.update(Sha256::digest(b"video"));
            assert_eq!(
                body["contentSha256"],
                crate::spool::hex(&content.finalize())
            );
            assert!(body.get("paths").is_none());
            assert!(body.get("includeGroundLog").is_none());
            return Json(json!({"id":ID,"reused":false})).into_response();
        }
        if path.ends_with("/publish") {
            assert_eq!(bytes, "{}");
            return Json(published.clone()).into_response();
        }
        let expected = if path.ends_with("/0/0") {
            vec![7; PART_BYTES]
        } else if path.ends_with("/0/1") {
            vec![7; 3]
        } else {
            b"video".to_vec()
        };
        let hash = Sha256::digest(&expected);
        let hex = crate::spool::hex(&hash);
        if method == Method::POST {
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"sha256":hex})
            );
            Json(json!({"url":null,"checksum":STANDARD.encode(hash)})).into_response()
        } else {
            assert_eq!(headers["x-content-sha256"], hex);
            assert_eq!(bytes, expected);
            StatusCode::NO_CONTENT.into_response()
        }
    })
    .await;
    let paths = [
        test.account.data_dir.join("private-log"),
        test.account.data_dir.join("private-video"),
    ];
    std::fs::write(&paths[0], log).unwrap();
    std::fs::write(&paths[1], b"video").unwrap();
    let result = test
        .shares()
        .create(&draft, Payload::Files(&paths), "viewer@example.org", None)
        .await
        .unwrap();
    assert_eq!(result.id, ID);
    assert_eq!(result.draft, draft);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            "POST ".to_owned(),
            format!("POST /{ID}/files/0/0"),
            format!("PUT /{ID}/files/0/0"),
            format!("POST /{ID}/files/0/1"),
            format!("PUT /{ID}/files/0/1"),
            format!("POST /{ID}/files/1/0"),
            format!("PUT /{ID}/files/1/0"),
            format!("POST /{ID}/publish"),
        ]
    );
}

#[tokio::test]
async fn reused_bytes_are_published_without_asking_for_writes() {
    let test = setup(|method, path, _, _| {
        assert_eq!(method, Method::POST);
        if path.is_empty() {
            return Json(json!({"id":ID,"reused":true})).into_response();
        }
        assert_eq!(path, format!("/{ID}/publish"));
        Json(share()).into_response()
    })
    .await;
    let draft = serde_json::from_value(share()).unwrap();
    let paths = [
        test.account.data_dir.join("log"),
        test.account.data_dir.join("clip"),
    ];
    std::fs::write(&paths[0], b"log").unwrap();
    std::fs::write(&paths[1], b"video").unwrap();
    let result = test
        .shares()
        .create(&draft, Payload::Files(&paths), "viewer@example.org", None)
        .await
        .unwrap();
    assert_eq!(result.id, ID);
}

#[tokio::test]
async fn an_ambiguous_publish_never_revokes_a_new_or_reused_invitation() {
    for reused in [true, false] {
        let deleted = Arc::new(AtomicBool::new(false));
        let revoked = deleted.clone();
        let test = setup(move |method, path, _, _| {
            if method == Method::DELETE {
                revoked.store(true, Ordering::SeqCst);
                return Json(json!({"removed":true})).into_response();
            }
            if path.is_empty() {
                return Json(json!({"id":ID, "reused":reused})).into_response();
            }
            if path.ends_with("/publish") {
                return StatusCode::BAD_GATEWAY.into_response();
            }
            assert!(!reused);
            if method == Method::PUT {
                return StatusCode::NO_CONTENT.into_response();
            }
            Json(json!({"url":null, "checksum":STANDARD.encode(Sha256::digest(b"log"))}))
                .into_response()
        })
        .await;
        let mut draft: FlightShareDraft = serde_json::from_value(share()).unwrap();
        draft.files.pop();
        let path = test.account.data_dir.join("log");
        std::fs::write(&path, b"log").unwrap();
        let why = test
            .shares()
            .create(&draft, Payload::Files(&[path]), "viewer@example.org", None)
            .await
            .unwrap_err();
        assert!(why.message.contains("502"));
        assert!(!deleted.load(Ordering::SeqCst));
    }
}

#[tokio::test]
async fn failed_checksums_never_send_bytes_or_publish_and_the_draft_is_removed() {
    let removed = Arc::new(AtomicBool::new(false));
    let deleted = removed.clone();
    let test = setup(move |method, path, _, _| {
        if path.is_empty() {
            return Json(json!({"id":ID})).into_response();
        }
        if method == Method::DELETE && path == format!("/{ID}") {
            deleted.store(true, Ordering::SeqCst);
            return Json(json!({"removed":true})).into_response();
        }
        assert_eq!(method, Method::POST);
        assert_eq!(path, format!("/{ID}/files/0/0"));
        Json(json!({"url":null,"checksum":"wrong"})).into_response()
    })
    .await;
    let mut draft: FlightShareDraft = serde_json::from_value(share()).unwrap();
    draft.files.pop();
    let path = test.account.data_dir.join("log");
    std::fs::write(&path, b"log").unwrap();
    let why = test
        .shares()
        .create(&draft, Payload::Files(&[path]), "viewer@example.org", None)
        .await
        .unwrap_err();
    assert!(why.message.contains("checksum"));
    assert!(removed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn desktop_video_needs_the_grant_file_index_and_online_access_on_every_range() {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let test = setup(move |method, path, headers, _| {
        assert_eq!(method, Method::GET);
        if path == format!("/{ID}") {
            return Json(share()).into_response();
        }
        if path.ends_with("/files/0") {
            return "log".into_response();
        }
        assert_eq!(path, format!("/{ID}/files/1"));
        assert_eq!(headers[header::RANGE], "bytes=2-4");
        if counter.fetch_add(1, Ordering::SeqCst) == 0 {
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    ("content-range", "bytes 2-4/5"),
                    ("accept-ranges", "bytes"),
                    ("set-cookie", "private=secret"),
                    ("authorization", "private"),
                ],
                "deo",
            )
                .into_response()
        } else {
            (StatusCode::FORBIDDEN, Json(json!({"error":"revoked"}))).into_response()
        }
    })
    .await;
    let media = ShareMedia::start(&test.account);
    let opened = test.open().await.unwrap();
    let path = Path::new(opened["logPath"].as_str().unwrap());
    assert!(path.starts_with(cache(&test.account.data_dir)));
    assert_eq!(path.extension().unwrap(), "tlog");
    assert_eq!(std::fs::read(path).unwrap(), b"log");
    test.account.shares.release("a different file");
    assert!(path.exists());
    test.account.shares.release(path.to_str().unwrap());
    assert!(!path.exists());
    assert!(!opened.to_string().contains(SESSION));
    let grant = opened["videoPaths"][0]
        .as_str()
        .unwrap()
        .strip_prefix("/api/flight-shares/")
        .unwrap()
        .strip_suffix("/1")
        .unwrap();
    assert!(!grant.contains(ID));
    assert_eq!(
        media.play("unknown", 1, None).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        media.play(grant, 0, None).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        media.play(grant, 2, None).await.status(),
        StatusCode::FORBIDDEN
    );
    let range = || Some("bytes=2-4".parse().unwrap());
    let response = media.play(grant, 1, range()).await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 2-4/5");
    assert_eq!(response.headers()[header::CONTENT_TYPE], "video/mp4");
    assert!(!response.headers().contains_key(header::SET_COOKIE));
    assert!(!response.headers().contains_key(header::AUTHORIZATION));
    assert_eq!(
        axum::body::to_bytes(response.into_body(), 3).await.unwrap(),
        "deo"
    );
    assert_eq!(
        media.play(grant, 1, range()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert!(!path.exists());
    assert_eq!(
        media.play(grant, 1, range()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(requests.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn signing_out_stops_an_in_flight_video_and_discards_the_log() {
    let test = setup(|_, path, _, _| {
        if path.ends_with("/files/0") {
            return "log".into_response();
        }
        if path.ends_with("/files/1") {
            return "video".into_response();
        }
        Json(share()).into_response()
    })
    .await;
    let media = ShareMedia::start(&test.account);
    let opened = test.open().await.unwrap();
    let log = Path::new(opened["logPath"].as_str().unwrap());
    let grant = opened["videoPaths"][0]
        .as_str()
        .unwrap()
        .split('/')
        .nth(3)
        .unwrap();
    let response = media.play(grant, 1, None).await;
    assert_eq!(response.status(), StatusCode::OK);
    test.account
        .act(AccountAction::SignOut { device: None })
        .await
        .unwrap();
    assert!(!log.exists());
    assert!(
        axum::body::to_bytes(response.into_body(), 5)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        media.play(grant, 1, None).await.status(),
        StatusCode::FORBIDDEN
    );
}

#[test]
fn startup_removes_only_stale_share_logs() {
    let dir = tempfile::tempdir().unwrap();
    let folder = cache(dir.path());
    std::fs::create_dir_all(&folder).unwrap();
    let stale = folder.join("replay-unfinished.bin");
    let other = folder.join("other.bin");
    std::fs::write(&stale, b"partial").unwrap();
    std::fs::write(&other, b"keep").unwrap();
    ShareMedia::clear_stale(dir.path()).unwrap();
    assert!(!stale.exists());
    assert_eq!(std::fs::read(other).unwrap(), b"keep");
}

#[tokio::test]
async fn checking_listing_revoking_and_signing_out_invalidate_local_log_access() {
    let gone = Arc::new(AtomicBool::new(false));
    let revoked = gone.clone();
    let test = setup(move |method, path, _, _| {
        if method == Method::DELETE {
            return Json(json!({"removed":true})).into_response();
        }
        if path.is_empty() {
            return Json(json!({"received":[],"sent":[]})).into_response();
        }
        if path.ends_with("/files/0") {
            return "log".into_response();
        }
        if revoked.load(Ordering::SeqCst) {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"This flight is no longer shared."})),
            )
                .into_response();
        }
        Json(share()).into_response()
    })
    .await;
    let id = || ID.to_owned();
    let opened = test.open().await.unwrap();
    let path = Path::new(opened["logPath"].as_str().unwrap());
    assert_eq!(
        test.account
            .act(AccountAction::ShareCheck { id: id() })
            .await
            .unwrap(),
        share()
    );
    assert!(path.exists());
    gone.store(true, Ordering::SeqCst);
    let why = test
        .account
        .act(AccountAction::ShareCheck { id: id() })
        .await
        .unwrap_err();
    assert_eq!(why.message, "This flight is no longer shared.");
    assert!(!path.exists());
    gone.store(false, Ordering::SeqCst);
    for action in [
        AccountAction::ShareList,
        AccountAction::ShareRevoke { id: id() },
        AccountAction::SignOut { device: None },
    ] {
        let opened = test.open().await.unwrap();
        let path = Path::new(opened["logPath"].as_str().unwrap());
        assert!(path.exists());
        test.account.act(action).await.unwrap();
        assert!(!path.exists());
    }
    assert!(test.open().await.is_err());
}

#[tokio::test]
async fn wrong_account_stale_session_and_untrusted_paths_are_refused() {
    let test = setup(|_, _, _, _| panic!("must not contact server")).await;
    for id in [
        "",
        "../me",
        "a/b",
        "x?grant=1",
        "4acc0c5a-c0c1-4909-a5d2-791ecba86970/files/0",
    ] {
        assert!(test.shares().check(id).await.is_err());
        assert!(test.shares().revoke(id).await.is_err());
    }
    let mut credentials = test.account.credentials.clone();
    credentials.set(TOKEN, "another-session").unwrap();
    assert!(
        !credentials
            .remember_person("another-session", "another-account")
            .unwrap()
    );
    assert!(test.shares().current().is_err());
    let other = Shares::new(
        &test.account,
        test.account.api.as_ref().unwrap(),
        0,
        "another-session",
    )
    .unwrap();
    assert!(
        other
            .require_owner()
            .unwrap_err()
            .message
            .contains("cloud owner")
    );
    test.account.generation.fetch_add(1, Ordering::SeqCst);
    assert!(other.current().is_err());
}

#[tokio::test]
async fn invalid_or_short_logs_do_not_leave_a_file_or_issue_a_video_grant() {
    for (name, size) in [
        ("../private", 3),
        ("Camera.tlog", 1),
        ("Short.bin", 4),
        ("Huge.ulg", crate::replay::most() + 1),
    ] {
        let test = setup(move |_, path, _, _| {
            if path.ends_with("/files/0") {
                return "log".into_response();
            }
            let mut data = share();
            data["files"][0]["name"] = json!(name);
            data["files"][0]["size"] = json!(size);
            Json(data).into_response()
        })
        .await;
        assert!(test.open().await.is_err());
        let folder = cache(&test.account.data_dir);
        assert!(!folder.exists() || std::fs::read_dir(folder).unwrap().next().is_none());
    }
}

/// S436: a replay here reads the account's own video through this computer,
/// only the three things it needs, with ids checked.
#[test]
fn only_a_stretch_its_segments_and_the_video_during_a_span_leave() {
    let own = "dv0123456789abcdef";
    let q = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>()
    };
    assert_eq!(
        account_video_path("during", &q(&[("fromUs", "10"), ("toUs", "20")]), own).as_deref(),
        Some("during?fromUs=10&toUs=20&device=dv0123456789abcdef")
    );
    assert_eq!(
        account_video_path(
            "during",
            &q(&[
                ("fromUs", "10"),
                ("toUs", "20"),
                ("device", "dvffffffffffffffff")
            ]),
            own
        )
        .as_deref(),
        Some("during?fromUs=10&toUs=20&device=dvffffffffffffffff")
    );
    assert_eq!(
        account_video_path(
            "dv0123456789abcdef/vr-1.a/playlist.m3u8",
            &q(&[("from", "5"), ("to", "9")]),
            own
        )
        .as_deref(),
        Some("dv0123456789abcdef/vr-1.a/playlist.m3u8?from=5&to=9")
    );
    assert_eq!(
        account_video_path("dv0123456789abcdef/vr1/segments/3", &q(&[]), own).as_deref(),
        Some("dv0123456789abcdef/vr1/segments/3")
    );
    for (rest, query) in [
        ("during", q(&[("fromUs", "x"), ("toUs", "1")])),
        (
            "during",
            q(&[("fromUs", "1"), ("toUs", "2"), ("device", "../me")]),
        ),
        ("dv0123456789abcdef/vr1/playlist.m3u8", q(&[])),
        (
            "dv0123456789abcdef/../playlist.m3u8",
            q(&[("from", "1"), ("to", "2")]),
        ),
        ("dvZZ/vr1/segments/3", q(&[])),
        ("dv0123456789abcdef/vr1/segments/-1", q(&[])),
        ("dv0123456789abcdef/vr1", q(&[])),
        ("", q(&[])),
    ] {
        assert_eq!(account_video_path(rest, &query, own), None, "{rest}");
    }
}

#[tokio::test]
async fn the_accounts_video_is_read_under_this_computers_sign_in() {
    let test = setup(|method, path, _, _| {
        assert_eq!(method, Method::GET);
        match path {
            "/v1/recordings/during?fromUs=1&toUs=2&device=dv0123456789abcdef" => {
                Json(json!({ "recordings": [] })).into_response()
            }
            "/v1/recordings/dv0123456789abcdef/vr1/segments/2" => (
                [
                    (header::CONTENT_TYPE, "video/iso.segment"),
                    (header::SET_COOKIE, "private=1"),
                ],
                "m4s",
            )
                .into_response(),
            _ => (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"no such stretch"})),
            )
                .into_response(),
        }
    })
    .await;
    let media = ShareMedia::start(&test.account);
    let own = "dv0123456789abcdef";
    let none = HashMap::new();
    let during: HashMap<String, String> = [
        ("fromUs".to_owned(), "1".to_owned()),
        ("toUs".to_owned(), "2".to_owned()),
    ]
    .into();
    let listed = media.account_video(own, "during", &during).await;
    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(listed.into_body(), 100).await.unwrap(),
        r#"{"recordings":[]}"#
    );
    let segment = media
        .account_video(own, "dv0123456789abcdef/vr1/segments/2", &none)
        .await;
    assert_eq!(segment.status(), StatusCode::OK);
    assert_eq!(segment.headers()[header::CONTENT_TYPE], "video/iso.segment");
    assert!(!segment.headers().contains_key(header::SET_COOKIE));
    assert_eq!(
        axum::body::to_bytes(segment.into_body(), 3).await.unwrap(),
        "m4s"
    );
    assert_eq!(
        media
            .account_video(own, "dv0123456789abcdef/vr1/segments/4", &none)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        media.account_video(own, "flights", &none).await.status(),
        StatusCode::NOT_FOUND
    );
    // Signed out, nothing is read.
    test.account
        .act(AccountAction::SignOut { device: None })
        .await
        .unwrap();
    assert_eq!(
        media
            .account_video(own, "dv0123456789abcdef/vr1/segments/2", &none)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
}
