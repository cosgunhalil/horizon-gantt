//! Google Drive for Horizon Gantt: signing in, and keeping project files in the
//! user's Drive.
//!
//! * [`oauth`]: sign-in through the user's browser (OAuth 2.0 for desktop apps:
//!   PKCE and a one-off listener on `127.0.0.1`).
//! * [`Drive`]: list, download and upload project files.
//! * [`credentials`]: keeps the sign-in in Windows Credential Manager.
//!
//! Only the `drive.file` scope is used: the app sees the files it created itself
//! and nothing else in the user's Drive. Google rates that scope non-sensitive, so
//! the app needs no security assessment.
//!
//! Everything here blocks; the app runs it on a background thread.

pub mod credentials;
mod drive;
pub mod oauth;

pub use drive::{Account, Drive, RemoteFile};

use std::time::Duration;

/// The only scope the app asks for.
pub const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";

/// The folder new projects are uploaded to.
pub const FOLDER_NAME: &str = "Horizon Gantt";

/// The app's OAuth client and the endpoints it talks to (replaceable in tests).
#[derive(Debug, Clone)]
pub struct Config {
    pub client_id: String,
    /// Google issues a secret for desktop clients too. Shipped inside the app it is
    /// not a secret; Google's token endpoint still asks for it.
    pub client_secret: String,
    pub auth_url: String,
    pub token_url: String,
    pub revoke_url: String,
    pub api_url: String,
    pub upload_url: String,
}

impl Config {
    pub fn google(client_id: impl Into<String>, client_secret: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            revoke_url: "https://oauth2.googleapis.com/revoke".into(),
            api_url: "https://www.googleapis.com/drive/v3".into(),
            upload_url: "https://www.googleapis.com/upload/drive/v3".into(),
        }
    }

    /// The same endpoints, all under one base URL (a fake server in tests).
    pub fn at(base: &str, client_id: &str, client_secret: &str) -> Self {
        Self {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            auth_url: format!("{base}/auth"),
            token_url: format!("{base}/token"),
            revoke_url: format!("{base}/revoke"),
            api_url: format!("{base}/drive/v3"),
            upload_url: format!("{base}/upload/drive/v3"),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    #[error("could not reach Google: {0}")]
    Network(String),
    #[error("sign-in was cancelled")]
    Cancelled,
    #[error("sign-in timed out")]
    TimedOut,
    #[error("Google refused the sign-in: {0}")]
    Denied(String),
    #[error("Google Drive access wasn't granted; tick the Google Drive box when signing in")]
    ScopeNotGranted,
    /// The stored sign-in is no longer valid (revoked, expired or the password changed).
    #[error("the Google sign-in has expired; please sign in again")]
    SignedOut,
    /// The file in Drive was changed since it was opened or last saved.
    #[error("the file was changed in Google Drive")]
    Conflict(RemoteFile),
    #[error("Google Drive error {status}: {message}")]
    Api { status: u16, message: String },
    #[error("unexpected answer from Google: {0}")]
    Protocol(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl From<ureq::Error> for DriveError {
    fn from(e: ureq::Error) -> Self {
        DriveError::Network(e.to_string())
    }
}

/// The HTTP client: TLS through Windows (so company proxies and certificates work),
/// and HTTP errors returned as responses so their messages can be read.
pub(crate) fn agent() -> ureq::Agent {
    use ureq::tls::{TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(120)))
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).build())
        .build()
        .into()
}

#[cfg(test)]
mod fake;

#[cfg(test)]
mod tests;
