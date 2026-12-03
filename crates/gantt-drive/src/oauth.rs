//! Signing in through the user's browser: OAuth 2.0 for desktop apps.
//!
//! [`SignIn::start`] listens on a random port of `127.0.0.1` and builds the Google
//! sign-in URL; the app opens it in the browser. After the user agrees, Google sends
//! the browser back to that port with a one-time code, which [`SignIn::finish`]
//! exchanges for tokens. PKCE ties the code to this app instance, and `state` to this
//! very sign-in.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Config, DriveError, SCOPE};

/// Tokens from a sign-in or a refresh.
#[derive(Debug, Clone)]
pub struct Tokens {
    pub access_token: String,
    pub expires_at: Instant,
    /// Long-lived; only sent on the first sign-in (kept in Credential Manager).
    pub refresh_token: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    expires_in: Option<u64>,
    refresh_token: Option<String>,
    scope: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

impl TokenResponse {
    fn into_tokens(self) -> Result<Tokens, DriveError> {
        if let Some(error) = self.error {
            // `invalid_grant`: the refresh token was revoked or has expired.
            return Err(if error == "invalid_grant" {
                DriveError::SignedOut
            } else {
                DriveError::Denied(self.error_description.unwrap_or(error))
            });
        }
        // The user can untick Drive access on Google's consent screen.
        if self.scope.is_some_and(|s| !s.split(' ').any(|s| s == SCOPE)) {
            return Err(DriveError::ScopeNotGranted);
        }
        let access_token = self
            .access_token
            .ok_or_else(|| DriveError::Protocol("no access token".into()))?;
        // A minute early, so a token never runs out mid-request.
        let lifetime = self.expires_in.unwrap_or(3600).saturating_sub(60);
        Ok(Tokens {
            access_token,
            expires_at: Instant::now() + Duration::from_secs(lifetime),
            refresh_token: self.refresh_token,
        })
    }
}

fn random_token(bytes: usize) -> Result<String, DriveError> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| DriveError::Protocol(format!("no randomness: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

/// Percent-encodes a query value.
pub(crate) fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = bytes
                    .get(i + 1..i + 3)
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| decode(v))
}

/// A sign-in in progress: open [`SignIn::url`] in the browser, then call
/// [`SignIn::finish`].
pub struct SignIn {
    listener: TcpListener,
    redirect_uri: String,
    verifier: String,
    state: String,
    pub url: String,
}

impl SignIn {
    pub fn start(cfg: &Config) -> Result<Self, DriveError> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let redirect_uri = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
        let verifier = random_token(48)?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state = random_token(16)?;
        let url = format!(
            "{}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}\
             &code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
            cfg.auth_url,
            encode(&cfg.client_id),
            encode(&redirect_uri),
            encode(SCOPE),
        );
        Ok(Self {
            listener,
            redirect_uri,
            verifier,
            state,
            url,
        })
    }

    /// Waits for the browser to come back (until `timeout`, or until `cancel` is set),
    /// then exchanges the code for tokens.
    pub fn finish(self, cfg: &Config, cancel: &AtomicBool, timeout: Duration) -> Result<Tokens, DriveError> {
        let deadline = Instant::now() + timeout;
        let code = loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(DriveError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(DriveError::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = self.handle(stream) {
                        break result?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(e.into()),
            }
        };
        let response: TokenResponse = crate::agent()
            .post(&cfg.token_url)
            .send_form([
                ("code", code.as_str()),
                ("client_id", cfg.client_id.as_str()),
                ("client_secret", cfg.client_secret.as_str()),
                ("redirect_uri", self.redirect_uri.as_str()),
                ("grant_type", "authorization_code"),
                ("code_verifier", self.verifier.as_str()),
            ])?
            .body_mut()
            .read_json()
            .map_err(|e| DriveError::Protocol(e.to_string()))?;
        let tokens = response.into_tokens()?;
        if tokens.refresh_token.is_none() {
            return Err(DriveError::Protocol("no refresh token".into()));
        }
        Ok(tokens)
    }

    /// Answers one browser request. `None` for requests that aren't the sign-in's
    /// answer (the browser also asks for `/favicon.ico`).
    fn handle(&self, mut stream: TcpStream) -> Option<Result<String, DriveError>> {
        stream.set_nonblocking(false).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let request = String::from_utf8_lossy(&buf);
        let target = request.lines().next()?.split(' ').nth(1)?.to_string();
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        if path != "/" {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return None;
        }
        let result = if query_param(query, "state").as_deref() != Some(self.state.as_str()) {
            Err(DriveError::Denied("the answer didn't match this sign-in".into()))
        } else if let Some(error) = query_param(query, "error") {
            Err(if error == "access_denied" {
                DriveError::Cancelled
            } else {
                DriveError::Denied(error)
            })
        } else {
            query_param(query, "code").ok_or_else(|| DriveError::Protocol("no code in the answer".into()))
        };
        let message = match &result {
            Ok(_) => "You're signed in. You can close this tab and go back to Horizon Gantt.",
            Err(_) => "Sign-in didn't complete. You can close this tab and try again in Horizon Gantt.",
        };
        let body = format!(
            "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Horizon Gantt</title></head>\
             <body style=\"font-family:sans-serif;margin:3em\"><h2>Horizon Gantt</h2><p>{message}</p></body></html>"
        );
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        Some(result)
    }
}

/// A new access token from the stored refresh token.
pub fn refresh(cfg: &Config, refresh_token: &str) -> Result<Tokens, DriveError> {
    let response: TokenResponse = crate::agent()
        .post(&cfg.token_url)
        .send_form([
            ("client_id", cfg.client_id.as_str()),
            ("client_secret", cfg.client_secret.as_str()),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])?
        .body_mut()
        .read_json()
        .map_err(|e| DriveError::Protocol(e.to_string()))?;
    response.into_tokens()
}

/// Withdraws the app's access (Sign out). Best effort: signing out locally works
/// even when Google can't be reached.
pub fn revoke(cfg: &Config, refresh_token: &str) {
    let _ = crate::agent()
        .post(&cfg.revoke_url)
        .send_form([("token", refresh_token)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_values_round_trip() {
        let raw = "a b&c=d/é?";
        assert_eq!(decode(&encode(raw)), raw);
        assert_eq!(
            query_param("state=x%2Fy&code=4%2F0Ab", "code").as_deref(),
            Some("4/0Ab")
        );
        assert_eq!(query_param("code=1", "state"), None);
        assert_eq!(decode("100%"), "100%");
    }

    #[test]
    fn missing_scope_and_revoked_tokens_are_reported() {
        let parse = |json: &str| serde_json::from_str::<TokenResponse>(json).unwrap().into_tokens();
        assert!(matches!(
            parse(r#"{"access_token":"a","expires_in":3599,"scope":"openid"}"#),
            Err(DriveError::ScopeNotGranted)
        ));
        assert!(matches!(
            parse(r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#),
            Err(DriveError::SignedOut)
        ));
        let t = parse(&format!(
            r#"{{"access_token":"a","expires_in":3599,"scope":"{SCOPE}","refresh_token":"r"}}"#
        ))
        .unwrap();
        assert_eq!(t.refresh_token.as_deref(), Some("r"));
    }
}
