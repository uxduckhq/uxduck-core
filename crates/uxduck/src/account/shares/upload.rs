use std::path::PathBuf;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{Client, RequestBuilder, StatusCode, Url, header};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use uxduck_contracts::dto::share::{FlightShare, FlightShareDraft, ShareAccess, ShareFileKind};
use uxduck_contracts::errors::ApiError;

use super::{
    Shares, invalid, read_json, unreachable, unreadable_reply, validate_draft, validate_id,
    validate_share,
};

/// The v1 flight-share protocol's part size. Only the tail can be shorter.
pub(super) const PART: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Payload<'a> {
    Files(&'a [PathBuf]),
    Track(&'a [u8]),
}

#[derive(Deserialize)]
struct Created {
    id: String,
    #[serde(default)]
    reused: bool,
}

#[derive(Deserialize)]
struct Grant {
    url: Option<String>,
    checksum: String,
}

impl Shares<'_> {
    pub(super) async fn create(
        &self,
        draft: &FlightShareDraft,
        payload: Payload<'_>,
        email: &str,
        access: Option<ShareAccess>,
    ) -> Result<FlightShare, ApiError> {
        validate_draft(draft)?;
        let track = draft.files[0].kind == ShareFileKind::Track;
        if match payload {
            Payload::Files(paths) => track || draft.files.len() != paths.len(),
            Payload::Track(bytes) => !track || draft.files[0].size != bytes.len() as u64,
        } {
            return Err(invalid(
                "A file is missing from the prepared flight. Try sharing it again.",
            ));
        }
        self.require_owner()?;
        let content_hash = self.transfer(draft, payload, None).await?;
        self.require_owner()?;
        let mut body = json!(draft);
        body["email"] = json!(email);
        if let Some(access) = access {
            body["access"] = json!(access);
        }
        body["contentSha256"] = json!(content_hash);
        let request = self.client.post(&self.base).json(&body);
        let Created { id, reused } = read_json(self.send(request, None).await?).await?;
        validate_id(&id)?;
        if !reused {
            let uploaded = self.transfer(draft, payload, Some(&id)).await;
            if uploaded.as_ref() != Ok(&content_hash) {
                let _ = self.revoke(&id).await;
                return Err(uploaded.err().unwrap_or_else(|| {
                    invalid("The flight's files changed during upload. Share it again.")
                }));
            }
        }
        self.require_owner()?;
        let request = self
            .client
            .post(format!("{}/{id}/publish", self.base))
            .json(&json!({}));
        let share = read_json(self.send(request, Some(&id)).await?).await?;
        validate_share(&share, &id)?;
        Ok(share)
    }

    async fn transfer(
        &self,
        draft: &FlightShareDraft,
        payload: Payload<'_>,
        upload: Option<&str>,
    ) -> Result<String, ApiError> {
        let changed = || {
            invalid("A file changed or went missing. Check the flight's files and share it again.")
        };
        let mut content = Sha256::new();
        let paths = match payload {
            Payload::Files(paths) => paths,
            Payload::Track(bytes) => {
                let hash = Sha256::digest(bytes).into();
                content.update(hash);
                if let Some(id) = upload {
                    let url = format!("{}/{id}/files/0/0", self.base);
                    self.upload_part(&url, &hash, bytes.to_vec()).await?;
                }
                return Ok(crate::spool::hex(&content.finalize()));
            }
        };
        for (index, (entry, path)) in draft.files.iter().zip(paths).enumerate() {
            let mut file = tokio::fs::File::open(path).await.map_err(|_| changed())?;
            let info = file.metadata().await.map_err(|_| changed())?;
            if !info.is_file() || info.len() != entry.size {
                return Err(changed());
            }
            let mut left = entry.size;
            for part in 0..entry.size.div_ceil(PART as u64) {
                self.require_owner()?;
                let count = usize::try_from(left).unwrap_or(usize::MAX).min(PART);
                let mut bytes = vec![0; count];
                file.read_exact(&mut bytes).await.map_err(|_| changed())?;
                let hash: [u8; 32] = Sha256::digest(&bytes).into();
                content.update(hash);
                if let Some(id) = upload {
                    let url = format!("{}/{id}/files/{index}/{part}", self.base);
                    self.upload_part(&url, &hash, bytes).await?;
                }
                left -= count as u64;
            }
            if file.read(&mut [0]).await.map_err(|_| changed())? != 0 {
                return Err(changed());
            }
        }
        Ok(crate::spool::hex(&content.finalize()))
    }

    async fn upload_part(
        &self,
        url: &str,
        hash: &[u8; 32],
        bytes: Vec<u8>,
    ) -> Result<(), ApiError> {
        let hex = crate::spool::hex(hash);
        let request = self.client.post(url).json(&json!({ "sha256": hex }));
        let grant: Grant = read_json(self.send(request, None).await?).await?;
        if grant.checksum != STANDARD.encode(hash) {
            return Err(invalid(
                "The upload checksum does not match. Try sharing the flight again.",
            ));
        }
        self.require_owner()?;
        if let Some(signed) = grant.url {
            let put = storage_put(self.client, &signed, &grant.checksum, bytes)?;
            let status = put.send().await.map_err(|_| unreachable())?.status();
            if !status.is_success() && status != StatusCode::PRECONDITION_FAILED {
                return Err(invalid(format!(
                    "Storage refused the upload ({status}). Try sharing the flight again."
                )));
            }
            let complete = self.client.post(format!("{url}/complete")).json(&json!({}));
            self.send(complete, None).await?;
        } else {
            let put = self
                .client
                .put(url)
                .timeout(Duration::from_mins(5))
                .header("x-content-sha256", hex)
                .header(header::CONTENT_TYPE, "application/octet-stream")
                .body(bytes);
            self.send(put, None).await?;
        }
        Ok(())
    }
}

fn storage_put(
    client: &Client,
    signed: &str,
    checksum: &str,
    bytes: Vec<u8>,
) -> Result<RequestBuilder, ApiError> {
    let url = Url::parse(signed).map_err(|_| unreadable_reply())?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !url
            .host_str()
            .is_some_and(|host| host.ends_with(".r2.cloudflarestorage.com"))
    {
        return Err(invalid(
            "The server did not provide a secure storage address. Try sharing the flight again.",
        ));
    }
    Ok(client
        .put(url)
        .timeout(Duration::from_mins(5))
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::IF_NONE_MATCH, "*")
        .header("x-amz-checksum-sha256", checksum)
        .body(bytes))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn signed_storage_puts_are_credential_free_and_pinned_to_https_r2() {
        let client = crate::online::reading_client(Duration::from_secs(1)).unwrap();
        for bad in [
            "http://acct.r2.cloudflarestorage.com/o",
            "https://evil.example.org/o",
            "https://acct.r2.cloudflarestorage.com.evil.example.org/o",
            "https://secret@acct.r2.cloudflarestorage.com/o",
            "file:///etc/hosts",
        ] {
            let why = storage_put(&client, bad, "checksum", vec![]).unwrap_err();
            assert!(!why.message.contains(bad));
        }
        let url = "https://acct.r2.cloudflarestorage.com/o?signature=private";
        let request = storage_put(&client, url, "checksum", vec![1, 2, 3])
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(request.url().as_str(), url);
        assert_eq!(request.method(), reqwest::Method::PUT);
        let headers = request.headers();
        assert_eq!(headers[header::CONTENT_LENGTH], "3");
        assert_eq!(headers[header::IF_NONE_MATCH], "*");
        assert_eq!(headers["x-amz-checksum-sha256"], "checksum");
        assert!(!headers.contains_key(header::AUTHORIZATION));
        assert!(!headers.contains_key(header::COOKIE));
    }
}
