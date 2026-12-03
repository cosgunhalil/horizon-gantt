//! The Drive API calls the app needs: who is signed in, list the app's project
//! files, download one, upload a new one, and replace one.

use std::time::Instant;

use serde::Deserialize;
use ureq::http::Response;

use crate::oauth::{self, Tokens, encode};
use crate::{Config, DriveError, FOLDER_NAME};

/// Media type of `.hgantt` files in Drive.
const MIME: &str = "application/x-hgantt";
const FOLDER_MIME: &str = "application/vnd.google-apps.folder";
const FILE_FIELDS: &str = "id,name,modifiedTime,headRevisionId,size";
/// Largest file the app downloads.
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;

/// A project file in Drive.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub id: String,
    pub name: String,
    /// RFC 3339, e.g. `2026-12-03T09:15:00.000Z`.
    #[serde(default)]
    pub modified_time: Option<String>,
    /// Changes whenever the contents change (not on renames): used to notice that
    /// someone else saved in the meantime.
    #[serde(default)]
    pub head_revision_id: Option<String>,
    #[serde(default)]
    pub size: Option<String>,
}

/// The signed-in Google account.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub email_address: String,
}

#[derive(Deserialize)]
struct About {
    user: Account,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileList {
    #[serde(default)]
    files: Vec<RemoteFile>,
    next_page_token: Option<String>,
}

#[derive(Deserialize)]
struct ApiErrorBody {
    error: ApiError,
}

#[derive(Deserialize)]
struct ApiError {
    #[serde(default)]
    message: String,
}

/// A signed-in connection to the user's Drive.
pub struct Drive {
    cfg: Config,
    agent: ureq::Agent,
    refresh_token: String,
    access: Option<(String, Instant)>,
    folder: Option<String>,
}

type HttpResponse = Response<ureq::Body>;

impl Drive {
    /// From a stored refresh token; the access token is fetched on first use.
    pub fn new(cfg: Config, refresh_token: String) -> Self {
        Self {
            cfg,
            agent: crate::agent(),
            refresh_token,
            access: None,
            folder: None,
        }
    }

    /// Right after signing in.
    pub fn from_tokens(cfg: Config, tokens: Tokens) -> Result<Self, DriveError> {
        let refresh = tokens
            .refresh_token
            .ok_or_else(|| DriveError::Protocol("no refresh token".into()))?;
        let mut drive = Self::new(cfg, refresh);
        drive.access = Some((tokens.access_token, tokens.expires_at));
        Ok(drive)
    }

    pub fn refresh_token(&self) -> &str {
        &self.refresh_token
    }

    /// Signs out: withdraws the app's access at Google (best effort).
    pub fn revoke(self) {
        oauth::revoke(&self.cfg, &self.refresh_token);
    }

    fn bearer(&mut self) -> Result<String, DriveError> {
        if let Some((token, until)) = &self.access
            && Instant::now() < *until
        {
            return Ok(format!("Bearer {token}"));
        }
        let tokens = oauth::refresh(&self.cfg, &self.refresh_token)?;
        let bearer = format!("Bearer {}", tokens.access_token);
        self.access = Some((tokens.access_token, tokens.expires_at));
        Ok(bearer)
    }

    /// Sends a request with a valid access token; on 401 refreshes once and retries.
    /// Error statuses become [`DriveError::Api`].
    fn send(
        &mut self,
        request: impl Fn(&ureq::Agent, &str) -> Result<HttpResponse, ureq::Error>,
    ) -> Result<HttpResponse, DriveError> {
        let auth = self.bearer()?;
        let mut response = request(&self.agent, &auth)?;
        if response.status() == 401 {
            self.access = None;
            let auth = self.bearer()?;
            response = request(&self.agent, &auth)?;
        }
        let status = response.status().as_u16();
        if (200..300).contains(&status) {
            return Ok(response);
        }
        let body = response.body_mut().read_to_string().unwrap_or_default();
        let message = serde_json::from_str::<ApiErrorBody>(&body)
            .map(|b| b.error.message)
            .unwrap_or(body);
        Err(match status {
            401 => DriveError::SignedOut,
            _ => DriveError::Api { status, message },
        })
    }

    fn json<T: serde::de::DeserializeOwned>(mut response: HttpResponse) -> Result<T, DriveError> {
        response
            .body_mut()
            .read_json()
            .map_err(|e| DriveError::Protocol(e.to_string()))
    }

    pub fn account(&mut self) -> Result<Account, DriveError> {
        let url = format!("{}/about?fields=user(displayName,emailAddress)", self.cfg.api_url);
        let response = self.send(|a, auth| a.get(&url).header("Authorization", auth).call())?;
        Ok(Self::json::<About>(response)?.user)
    }

    fn query(&mut self, q: &str) -> Result<Vec<RemoteFile>, DriveError> {
        let mut files = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut url = format!(
                "{}/files?q={}&fields={}&orderBy=modifiedTime%20desc&pageSize=200&spaces=drive",
                self.cfg.api_url,
                encode(q),
                encode(&format!("nextPageToken,files({FILE_FIELDS})")),
            );
            if let Some(token) = &page {
                url.push_str(&format!("&pageToken={}", encode(token)));
            }
            let response = self.send(|a, auth| a.get(&url).header("Authorization", auth).call())?;
            let list: FileList = Self::json(response)?;
            files.extend(list.files);
            match list.next_page_token {
                Some(token) => page = Some(token),
                None => return Ok(files),
            }
        }
    }

    /// The project files the app can see (the ones it created), newest first.
    pub fn list_projects(&mut self) -> Result<Vec<RemoteFile>, DriveError> {
        let ext = format!(".{}", gantt_extension());
        let files = self.query(&format!(
            "trashed = false and mimeType != '{FOLDER_MIME}' and name contains '{ext}'"
        ))?;
        Ok(files.into_iter().filter(|f| f.name.ends_with(&ext)).collect())
    }

    pub fn file(&mut self, id: &str) -> Result<RemoteFile, DriveError> {
        let url = format!(
            "{}/files/{}?fields={}",
            self.cfg.api_url,
            encode(id),
            encode(FILE_FIELDS)
        );
        let response = self.send(|a, auth| a.get(&url).header("Authorization", auth).call())?;
        Self::json(response)
    }

    pub fn download(&mut self, id: &str) -> Result<Vec<u8>, DriveError> {
        let url = format!("{}/files/{}?alt=media", self.cfg.api_url, encode(id));
        let mut response = self.send(|a, auth| a.get(&url).header("Authorization", auth).call())?;
        response
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD)
            .read_to_vec()
            .map_err(|e| DriveError::Network(e.to_string()))
    }

    /// The app's folder, created on first use.
    fn folder(&mut self) -> Result<String, DriveError> {
        if let Some(id) = &self.folder {
            return Ok(id.clone());
        }
        let existing = self.query(&format!(
            "trashed = false and mimeType = '{FOLDER_MIME}' and name = '{FOLDER_NAME}'"
        ))?;
        let id = match existing.into_iter().next() {
            Some(f) => f.id,
            None => {
                let url = format!("{}/files?fields=id,name", self.cfg.api_url);
                let body = serde_json::json!({ "name": FOLDER_NAME, "mimeType": FOLDER_MIME });
                let response = self.send(|a, auth| a.post(&url).header("Authorization", auth).send_json(&body))?;
                Self::json::<RemoteFile>(response)?.id
            }
        };
        self.folder = Some(id.clone());
        Ok(id)
    }

    /// Uploads a new project file into the app's folder.
    pub fn create(&mut self, name: &str, bytes: &[u8]) -> Result<RemoteFile, DriveError> {
        let folder = self.folder()?;
        let metadata = serde_json::json!({ "name": name, "mimeType": MIME, "parents": [folder] });
        let boundary = format!("horizon-gantt-{}", std::process::id());
        let mut body = format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n\
             --{boundary}\r\nContent-Type: {MIME}\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let url = format!(
            "{}/files?uploadType=multipart&fields={}",
            self.cfg.upload_url,
            encode(FILE_FIELDS)
        );
        let content_type = format!("multipart/related; boundary={boundary}");
        let response = self.send(|a, auth| {
            a.post(&url)
                .header("Authorization", auth)
                .header("Content-Type", &content_type)
                .send(&body[..])
        })?;
        Self::json(response)
    }

    /// Replaces a project file's contents. With `expected_revision`, refuses with
    /// [`DriveError::Conflict`] if someone else saved it since that revision.
    pub fn update(
        &mut self,
        id: &str,
        bytes: &[u8],
        expected_revision: Option<&str>,
    ) -> Result<RemoteFile, DriveError> {
        if let Some(expected) = expected_revision {
            let now = self.file(id)?;
            if now.head_revision_id.as_deref() != Some(expected) {
                return Err(DriveError::Conflict(now));
            }
        }
        let url = format!(
            "{}/files/{}?uploadType=media&fields={}",
            self.cfg.upload_url,
            encode(id),
            encode(FILE_FIELDS)
        );
        let response = self.send(|a, auth| {
            a.patch(&url)
                .header("Authorization", auth)
                .header("Content-Type", MIME)
                .send(bytes)
        })?;
        Self::json(response)
    }
}

/// The project file extension, without the dot.
fn gantt_extension() -> &'static str {
    "hgantt"
}
