//! A fake Google (sign-in + Drive) on `127.0.0.1`, enough for the tests: tokens,
//! about, files list/get/download, folder and multipart create, media update.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::json;

pub const CODE: &str = "the-one-time-code";

#[derive(Default)]
pub struct State {
    /// id → (name, mime, contents, revision)
    pub files: BTreeMap<String, (String, String, Vec<u8>, u32)>,
    next_id: u32,
    issued: u32,
    /// Answer the next Drive call with 401 (an access token that expired early).
    pub reject_next: bool,
    /// Refresh tokens that were revoked.
    pub revoked: Vec<String>,
    pub requests: Vec<String>,
}

impl State {
    fn new_id(&mut self) -> String {
        self.next_id += 1;
        format!("file{}", self.next_id)
    }

    fn meta(&self, id: &str) -> serde_json::Value {
        let (name, _, data, rev) = &self.files[id];
        json!({
            "id": id, "name": name, "modifiedTime": "2026-12-03T09:15:00.000Z",
            "headRevisionId": format!("rev{rev}"), "size": data.len().to_string()
        })
    }
}

pub struct Fake {
    pub base: String,
    pub state: Arc<Mutex<State>>,
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn param(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| crate::oauth::decode(v))
}

impl Fake {
    pub fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let shared = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, &state));
            }
        });
        Self { base, state }
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let len = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
    })
}

fn serve(mut stream: TcpStream, state: &Mutex<State>) {
    let Some(req) = read_request(&mut stream) else { return };
    let (status, content_type, body) = route(&req, &mut state.lock().unwrap());
    let _ = write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(&body);
}

fn ok(v: serde_json::Value) -> (u16, &'static str, Vec<u8>) {
    (200, "application/json", v.to_string().into_bytes())
}

fn error(status: u16, message: &str) -> (u16, &'static str, Vec<u8>) {
    (
        status,
        "application/json",
        json!({"error": {"code": status, "message": message}})
            .to_string()
            .into_bytes(),
    )
}

fn route(req: &Request, st: &mut State) -> (u16, &'static str, Vec<u8>) {
    st.requests.push(format!("{} {}", req.method, req.path));
    if req.path == "/token" {
        let form = String::from_utf8_lossy(&req.body).to_string();
        let grant = param(&form, "grant_type").unwrap_or_default();
        if grant == "authorization_code" {
            if param(&form, "code").as_deref() != Some(CODE) || param(&form, "code_verifier").is_none() {
                return (400, "application/json", br#"{"error":"invalid_grant"}"#.to_vec());
            }
            st.issued += 1;
            return ok(json!({
                "access_token": format!("access-{}", st.issued), "expires_in": 3599,
                "refresh_token": "refresh-1", "scope": crate::SCOPE, "token_type": "Bearer"
            }));
        }
        let refresh = param(&form, "refresh_token").unwrap_or_default();
        if st.revoked.contains(&refresh) {
            return (
                400,
                "application/json",
                br#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#.to_vec(),
            );
        }
        st.issued += 1;
        return ok(json!({"access_token": format!("access-{}", st.issued), "expires_in": 3599, "scope": crate::SCOPE}));
    }
    if req.path == "/revoke" {
        let form = String::from_utf8_lossy(&req.body).to_string();
        if let Some(t) = param(&form, "token") {
            st.revoked.push(t);
        }
        return ok(json!({}));
    }
    let authorized = req
        .headers
        .iter()
        .any(|(k, v)| k == "authorization" && v.starts_with("Bearer access-"));
    if !authorized || std::mem::take(&mut st.reject_next) {
        return error(401, "Invalid Credentials");
    }
    let folder_mime = "application/vnd.google-apps.folder";
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/drive/v3/about") => ok(json!({"user": {"displayName": "Ada", "emailAddress": "ada@example.com"}})),
        ("GET", "/drive/v3/files") => {
            let q = param(&req.query, "q").unwrap_or_default();
            let want_folders = q.contains(&format!("mimeType = '{folder_mime}'"));
            let files: Vec<_> = st
                .files
                .iter()
                .filter(|(_, (_, mime, _, _))| (mime == folder_mime) == want_folders)
                .map(|(id, _)| st.meta(id))
                .collect();
            ok(json!({ "files": files }))
        }
        ("POST", "/drive/v3/files") => {
            let meta: serde_json::Value = serde_json::from_slice(&req.body).unwrap();
            let id = st.new_id();
            let name = meta["name"].as_str().unwrap().to_string();
            st.files.insert(id.clone(), (name, folder_mime.into(), Vec::new(), 1));
            ok(st.meta(&id))
        }
        ("POST", "/upload/drive/v3/files") => {
            // multipart/related: JSON metadata part, then the contents part.
            let boundary = req
                .headers
                .iter()
                .find(|(k, _)| k == "content-type")
                .and_then(|(_, v)| v.split("boundary=").nth(1))
                .unwrap()
                .to_string();
            let body = &req.body;
            let find =
                |from: usize, pat: &[u8]| body[from..].windows(pat.len()).position(|w| w == pat).map(|p| p + from);
            let json_start = find(0, b"\r\n\r\n").unwrap() + 4;
            let json_end = find(json_start, format!("\r\n--{boundary}").as_bytes()).unwrap();
            let meta: serde_json::Value = serde_json::from_slice(&body[json_start..json_end]).unwrap();
            let data_start = find(json_end + 2, b"\r\n\r\n").unwrap() + 4;
            let data_end = find(data_start, format!("\r\n--{boundary}--").as_bytes()).unwrap();
            let parent = meta["parents"][0].as_str().unwrap();
            assert!(
                st.files.get(parent).is_some_and(|f| f.1 == folder_mime),
                "uploaded into the app folder"
            );
            let id = st.new_id();
            st.files.insert(
                id.clone(),
                (
                    meta["name"].as_str().unwrap().to_string(),
                    meta["mimeType"].as_str().unwrap().to_string(),
                    body[data_start..data_end].to_vec(),
                    1,
                ),
            );
            ok(st.meta(&id))
        }
        ("GET", path) if path.starts_with("/drive/v3/files/") => {
            let id = &path["/drive/v3/files/".len()..];
            if !st.files.contains_key(id) {
                return error(404, "File not found");
            }
            if param(&req.query, "alt").as_deref() == Some("media") {
                return (200, "application/octet-stream", st.files[id].2.clone());
            }
            ok(st.meta(id))
        }
        ("PATCH", path) if path.starts_with("/upload/drive/v3/files/") => {
            let id = path["/upload/drive/v3/files/".len()..].to_string();
            let Some(file) = st.files.get_mut(&id) else {
                return error(404, "File not found");
            };
            file.2 = req.body.clone();
            file.3 += 1;
            ok(st.meta(&id))
        }
        _ => error(404, "no such endpoint"),
    }
}
