//! Sign-in and file transfer against the fake Google in `fake.rs`.

use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::fake::{CODE, Fake};
use crate::oauth::{SignIn, decode};
use crate::{Config, Drive, DriveError, SCOPE};

fn config(fake: &Fake) -> Config {
    Config::at(&fake.base, "client-id.apps.googleusercontent.com", "client-secret")
}

fn url_param(url: &str, key: &str) -> String {
    let query = url.split_once('?').unwrap().1;
    query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == key)
        .map(|(_, v)| decode(v))
        .unwrap()
}

/// Plays the browser: Google sends it back to the app with `query`.
fn browser_returns(sign_in: &SignIn, query: String) {
    let redirect = url_param(&sign_in.url, "redirect_uri");
    std::thread::spawn(move || {
        let agent = crate::agent();
        // Browsers also ask for an icon; that must not end the sign-in.
        let _ = agent.get(format!("{redirect}/favicon.ico")).call();
        let page = agent
            .get(format!("{redirect}/?{query}"))
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap();
        assert!(page.contains("Horizon Gantt"));
    });
}

fn signed_in(fake: &Fake) -> Drive {
    let cfg = config(fake);
    let sign_in = SignIn::start(&cfg).unwrap();
    let state = url_param(&sign_in.url, "state");
    browser_returns(&sign_in, format!("state={state}&code={CODE}&scope={SCOPE}"));
    let tokens = sign_in
        .finish(&cfg, &AtomicBool::new(false), Duration::from_secs(10))
        .unwrap();
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
    Drive::from_tokens(cfg, tokens).unwrap()
}

#[test]
fn sign_in_url_asks_only_for_drive_file_with_pkce() {
    let fake = Fake::start();
    let sign_in = SignIn::start(&config(&fake)).unwrap();
    assert!(sign_in.url.starts_with(&format!("{}/auth?", fake.base)));
    assert_eq!(url_param(&sign_in.url, "scope"), SCOPE);
    assert_eq!(url_param(&sign_in.url, "code_challenge_method"), "S256");
    assert_eq!(url_param(&sign_in.url, "access_type"), "offline");
    assert!(url_param(&sign_in.url, "redirect_uri").starts_with("http://127.0.0.1:"));
    assert!(url_param(&sign_in.url, "code_challenge").len() >= 43);
}

#[test]
fn sign_in_and_account() {
    let fake = Fake::start();
    let mut drive = signed_in(&fake);
    let account = drive.account().unwrap();
    assert_eq!(account.email_address, "ada@example.com");
    assert_eq!(drive.refresh_token(), "refresh-1");
}

#[test]
fn a_sign_in_answer_for_another_sign_in_is_refused() {
    let fake = Fake::start();
    let cfg = config(&fake);
    let sign_in = SignIn::start(&cfg).unwrap();
    browser_returns(&sign_in, format!("state=forged&code={CODE}"));
    let result = sign_in.finish(&cfg, &AtomicBool::new(false), Duration::from_secs(10));
    assert!(matches!(result, Err(DriveError::Denied(_))), "{result:?}");
}

#[test]
fn declining_or_cancelling_the_sign_in() {
    let fake = Fake::start();
    let cfg = config(&fake);
    let sign_in = SignIn::start(&cfg).unwrap();
    let state = url_param(&sign_in.url, "state");
    browser_returns(&sign_in, format!("state={state}&error=access_denied"));
    let result = sign_in.finish(&cfg, &AtomicBool::new(false), Duration::from_secs(10));
    assert!(matches!(result, Err(DriveError::Cancelled)), "{result:?}");

    let sign_in = SignIn::start(&cfg).unwrap();
    let result = sign_in.finish(&cfg, &AtomicBool::new(true), Duration::from_secs(10));
    assert!(matches!(result, Err(DriveError::Cancelled)), "{result:?}");
    let sign_in = SignIn::start(&cfg).unwrap();
    let result = sign_in.finish(&cfg, &AtomicBool::new(false), Duration::from_millis(200));
    assert!(matches!(result, Err(DriveError::TimedOut)), "{result:?}");
}

#[test]
fn upload_list_download_and_replace() {
    let fake = Fake::start();
    let mut drive = signed_in(&fake);
    assert!(drive.list_projects().unwrap().is_empty());

    let created = drive.create("Website relaunch.hgantt", b"version one").unwrap();
    assert_eq!(created.name, "Website relaunch.hgantt");
    assert_eq!(created.head_revision_id.as_deref(), Some("rev1"));
    // A second upload reuses the app folder.
    drive.create("Other.hgantt", b"other").unwrap();
    let folders = fake
        .state
        .lock()
        .unwrap()
        .files
        .values()
        .filter(|f| f.1 == "application/vnd.google-apps.folder")
        .count();
    assert_eq!(folders, 1);

    let listed = drive.list_projects().unwrap();
    assert_eq!(listed.len(), 2, "the folder isn't listed: {listed:?}");
    assert_eq!(drive.download(&created.id).unwrap(), b"version one");

    let saved = drive.update(&created.id, b"version two", Some("rev1")).unwrap();
    assert_eq!(saved.head_revision_id.as_deref(), Some("rev2"));
    assert_eq!(drive.download(&created.id).unwrap(), b"version two");
}

#[test]
fn saving_over_someone_elses_changes_is_refused_unless_forced() {
    let fake = Fake::start();
    let mut drive = signed_in(&fake);
    let file = drive.create("Plan.hgantt", b"mine").unwrap();
    // Someone else saves on another computer.
    drive.update(&file.id, b"theirs", None).unwrap();

    match drive.update(&file.id, b"mine, changed", file.head_revision_id.as_deref()) {
        Err(DriveError::Conflict(now)) => assert_eq!(now.head_revision_id.as_deref(), Some("rev2")),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(drive.download(&file.id).unwrap(), b"theirs", "nothing was overwritten");

    drive.update(&file.id, b"mine, changed", None).unwrap();
    assert_eq!(drive.download(&file.id).unwrap(), b"mine, changed");
}

#[test]
fn an_expired_access_token_is_refreshed() {
    let fake = Fake::start();
    let mut drive = signed_in(&fake);
    fake.state.lock().unwrap().reject_next = true;
    assert_eq!(drive.account().unwrap().display_name, "Ada");
    let token_calls = fake
        .state
        .lock()
        .unwrap()
        .requests
        .iter()
        .filter(|r| r.ends_with("/token"))
        .count();
    assert_eq!(token_calls, 2, "the sign-in, then one refresh");
}

#[test]
fn a_revoked_sign_in_reports_signed_out() {
    let fake = Fake::start();
    let cfg = config(&fake);
    fake.state.lock().unwrap().revoked.push("gone".into());
    let mut drive = Drive::new(cfg.clone(), "gone".into());
    assert!(matches!(drive.account(), Err(DriveError::SignedOut)));

    // Signing out revokes the token at Google.
    let drive = signed_in(&fake);
    drive.revoke();
    let mut again = Drive::new(cfg, "refresh-1".into());
    assert!(matches!(again.account(), Err(DriveError::SignedOut)));
}

#[test]
fn missing_files_are_api_errors() {
    let fake = Fake::start();
    let mut drive = signed_in(&fake);
    match drive.download("nope") {
        Err(DriveError::Api { status, message }) => {
            assert_eq!(status, 404);
            assert_eq!(message, "File not found");
        }
        other => panic!("{other:?}"),
    }
}
