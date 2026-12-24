//! Desktop's private flight shares (ADR-0041). Only the daemon holds the
//! account session, upload grants and the local files behind a replay.

mod media;
mod track;
mod upload;

use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use upload::Payload;
use uxduck_contracts::dto::share::{
    FlightShare, FlightShareDraft, ShareFileKind, ShareListResult, ShareRevokeResult,
};
use uxduck_contracts::errors::{ApiError, ErrorKind};
use uxduck_contracts::safe::MAX_SAFE_INTEGER;
use uxduck_engine::account::AccountAction;

use super::{Account, TOKEN, session_changed, to_json, unreachable, unreadable_reply};
pub(super) use media::Replays;
pub(crate) use media::ShareMedia;

struct Shares<'a> {
    account: &'a Account,
    generation: u64,
    token: &'a str,
    base: String,
    client: &'static Client,
}

impl Account {
    pub(super) async fn share_action(
        &self,
        api: &str,
        action: AccountAction,
        generation: u64,
        token: &str,
    ) -> Result<Value, ApiError> {
        let shares = Shares::new(self, api, generation, token)?;
        let result = match action {
            AccountAction::ShareList => {
                let response = shares.send(shares.client.get(&shares.base), None).await?;
                let mut list: ShareListResult = read_json(response).await?;
                for share in &mut list.received {
                    share.recipient = None;
                    share.access = None;
                    share.link = None;
                }
                for share in list.received.iter().chain(&list.sent) {
                    validate_share(share, &share.id)?;
                }
                self.shares.reconcile(&list, generation);
                to_json(&list)
            }
            AccountAction::ShareCreate {
                source,
                email,
                access,
                include_video,
                include_ground_log,
                confirmed_armings,
            } => {
                shares.require_owner()?;
                let dir = self.data_dir.clone();
                let prepared = tokio::task::spawn_blocking(move || {
                    crate::share_export::prepare(
                        &dir,
                        *source,
                        include_video,
                        include_ground_log,
                        confirmed_armings,
                    )
                })
                .await
                .map_err(|_| invalid("Could not prepare the flight. Try sharing it again."))?
                .map_err(invalid)?;
                let draft = FlightShareDraft::deserialize(&prepared.draft)
                    .map_err(|_| invalid("Could not read the prepared flight."))?;
                if !include_video && draft.files.len() != 1 {
                    return Err(invalid("This flight could not be prepared without video."));
                }
                to_json(
                    &shares
                        .create(&draft, Payload::Files(&prepared.paths), &email, access)
                        .await?,
                )
            }
            AccountAction::ShareTrack { params, simulated } => {
                shares.require_owner()?;
                let draft = track::draft(params.flight_id, simulated, &params.track)?;
                to_json(
                    &shares
                        .create(
                            &draft,
                            Payload::Track(params.track.as_bytes()),
                            &params.email,
                            Some(params.access),
                        )
                        .await?,
                )
            }
            AccountAction::ShareReadTrack { id } => {
                let share = shares.check(&id).await?;
                to_json(&shares.read_track(&share).await?)
            }
            AccountAction::ShareAccess(params) => {
                shares.require_owner()?;
                validate_id(&params.id)?;
                let request = shares
                    .client
                    .post(format!("{}/{}/access", shares.base, params.id))
                    .json(&serde_json::json!({"access": params.access, "email": params.email}));
                let share = read_json(shares.send(request, Some(&params.id)).await?).await?;
                validate_share(&share, &params.id)?;
                to_json(&share)
            }
            AccountAction::ShareOpen { id } => {
                let share = shares.check(&id).await?;
                to_json(&shares.open(share).await?)
            }
            AccountAction::ShareCheck { id } => {
                let share = shares.check(&id).await?;
                self.shares.renew(&id, generation);
                to_json(&share)
            }
            AccountAction::ShareRevoke { id } => {
                shares.revoke(&id).await?;
                to_json(&ShareRevokeResult { removed: true })
            }
            _ => unreachable!(),
        };
        shares.current()?;
        result
    }
}

impl<'a> Shares<'a> {
    fn new(
        account: &'a Account,
        api: &str,
        generation: u64,
        token: &'a str,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            account,
            generation,
            token,
            base: format!("{api}/v1/flight-shares"),
            client: transfer_client().ok_or_else(unreachable)?,
        })
    }

    fn current(&self) -> Result<(), ApiError> {
        if self.account.generation.load(Ordering::SeqCst) != self.generation
            || self.account.token().as_deref() != Some(self.token)
        {
            return Err(session_changed());
        }
        Ok(())
    }

    fn require_owner(&self) -> Result<(), ApiError> {
        self.current()?;
        if self.account.credentials.get(TOKEN).as_deref() != Some(self.token) {
            return Err(invalid(
                "Sign in as this computer's cloud owner to share its flights.",
            ));
        }
        Ok(())
    }

    async fn send(&self, request: RequestBuilder, id: Option<&str>) -> Result<Response, ApiError> {
        self.current()?;
        let response = request
            .bearer_auth(self.token)
            .send()
            .await
            .map_err(|_| unreachable())?;
        self.current()?;
        if response.status().is_success() {
            return Ok(response);
        }
        self.account
            .shares
            .refused(response.status(), id, self.generation);
        if let Some(why) = crate::online::redirected(&response) {
            return Err(invalid(why));
        }
        let status = response.status();
        let error = read_json::<Value>(response)
            .await
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| format!("The server could not access this flight ({status})."));
        Err(ApiError::new(
            if status == StatusCode::NOT_FOUND {
                ErrorKind::NotFound
            } else {
                ErrorKind::InvalidValue
            },
            error,
        ))
    }

    async fn check(&self, id: &str) -> Result<FlightShare, ApiError> {
        validate_id(id)?;
        let request = self.client.get(format!("{}/{id}", self.base));
        let share = read_json(self.send(request, Some(id)).await?).await?;
        validate_share(&share, id)?;
        Ok(share)
    }

    async fn revoke(&self, id: &str) -> Result<(), ApiError> {
        validate_id(id)?;
        let request = self.client.delete(format!("{}/{id}", self.base));
        let result: ShareRevokeResult = read_json(self.send(request, Some(id)).await?).await?;
        if !result.removed {
            return Err(invalid("The share is still active. Try revoking it again."));
        }
        self.account.shares.remove(id, self.generation);
        Ok(())
    }
}

fn invalid(why: impl Into<String>) -> ApiError {
    ApiError::new(ErrorKind::InvalidValue, why)
}

fn transfer_client() -> Option<&'static Client> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| crate::online::reading_client(Duration::from_mins(1)))
        .as_ref()
}

fn validate_id(id: &str) -> Result<(), ApiError> {
    let bytes = id.as_bytes();
    if bytes.len() == 36
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase(),
        })
    {
        return Ok(());
    }
    Err(invalid(
        "Invalid shared flight ID. Open the invitation again.",
    ))
}

fn validate_share(share: &FlightShare, id: &str) -> Result<(), ApiError> {
    validate_id(&share.id)?;
    if share.id != id || share.owner.is_empty() || share.owner.contains('@') {
        return Err(unreadable_reply());
    }
    validate_draft(&share.draft)
}

fn validate_draft(draft: &FlightShareDraft) -> Result<(), ApiError> {
    if draft
        .files
        .first()
        .is_some_and(|file| file.kind == ShareFileKind::Track)
    {
        return track::validate_draft(draft);
    }
    if draft.files.is_empty()
        || draft.armed_at_us > draft.ended_at_us
        || draft.ended_at_us > MAX_SAFE_INTEGER
        || draft.files.iter().enumerate().any(|(index, file)| {
            (file.kind == ShareFileKind::Mp4) != (index != 0)
                || file.size == 0
                || file.size > MAX_SAFE_INTEGER
                || file.started_at_us > MAX_SAFE_INTEGER
                || file.duration_us > MAX_SAFE_INTEGER
                || file.name.is_empty()
                || file.name.contains(['/', '\\'])
                || file.name.chars().any(char::is_control)
        })
    {
        return Err(invalid(
            "The shared flight needs one valid log followed by any MP4 recordings.",
        ));
    }
    Ok(())
}

async fn read_json<T: DeserializeOwned>(mut response: Response) -> Result<T, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unreachable())? {
        if bytes.len() + chunk.len() > crate::api::listeners::http::RPC_MESSAGE {
            return Err(invalid(
                "The flight list exceeds the daemon's 48 MB message limit.",
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| unreadable_reply())
}

fn cache(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("cache").join("flight-shares")
}

#[cfg(test)]
mod tests;
