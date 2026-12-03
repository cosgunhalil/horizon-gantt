//! Google Drive in the app: File → Google Drive (sign in, open, save, sign out).
//!
//! Every Drive call runs on one background thread ([`Job`] in, [`Event`] out), so a
//! slow network never freezes the window. The app keeps a working copy of each Drive
//! project under `%LOCALAPPDATA%\HorizonGantt\Drive`; saving writes that copy and
//! then uploads it.
//!
//! The app's OAuth client comes from the build (`HORIZON_GANTT_GOOGLE_CLIENT_ID` and
//! `HORIZON_GANTT_GOOGLE_CLIENT_SECRET`, see docs/google-drive.md); the same variables
//! at run time override it. Without one, the Google Drive menu explains that this
//! build has no Drive support.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui::{self, Context, RichText, Ui};
use gantt_drive::oauth::SignIn;
use gantt_drive::{Account, Config, Drive, DriveError, RemoteFile, credentials};

use crate::i18n::tr;

const CLIENT_ID_VAR: &str = "HORIZON_GANTT_GOOGLE_CLIENT_ID";
const CLIENT_SECRET_VAR: &str = "HORIZON_GANTT_GOOGLE_CLIENT_SECRET";
/// How long the app waits for the user to finish signing in in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// The app's OAuth client: from the environment at run time, else from the build.
fn config() -> Option<Config> {
    let from = |var: &str, built: Option<&'static str>| {
        std::env::var(var)
            .ok()
            .or(built.map(String::from))
            .filter(|v| !v.trim().is_empty())
    };
    let id = from(CLIENT_ID_VAR, option_env!("HORIZON_GANTT_GOOGLE_CLIENT_ID"))?;
    let secret = from(CLIENT_SECRET_VAR, option_env!("HORIZON_GANTT_GOOGLE_CLIENT_SECRET")).unwrap_or_default();
    Some(Config::google(id, secret))
}

/// Where working copies of Drive projects are kept.
pub fn cache_dir() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("XDG_CACHE_HOME"))
        .map(PathBuf::from)?;
    Some(base.join("HorizonGantt").join("Drive"))
}

/// Keeps file names usable on Windows (Drive allows any character).
pub fn safe_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if r#"<>:"/\|?*"#.contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        "project.hgantt".into()
    } else {
        trimmed.to_string()
    }
}

enum Job {
    SignIn,
    SignOut,
    List,
    Open(RemoteFile),
    /// `file`: replace that Drive file (checking `expected` revision unless `force`);
    /// `None`: upload a new file called `name`.
    Upload {
        file: Option<RemoteFile>,
        name: String,
        bytes: Vec<u8>,
        force: bool,
    },
}

pub enum Event {
    SignedIn(Account),
    SignedOut(Option<String>),
    Files(Vec<RemoteFile>),
    Opened(RemoteFile, Vec<u8>),
    Uploaded(RemoteFile),
    /// Someone else saved `latest` since this copy was opened; nothing was uploaded.
    Conflict {
        latest: RemoteFile,
        bytes: Vec<u8>,
    },
    Error(String),
}

fn worker(cfg: Config, jobs: Receiver<Job>, events: Sender<Event>, cancel: Arc<AtomicBool>, ctx: Context) {
    let send = |e: Event| {
        let _ = events.send(e);
        ctx.request_repaint();
    };
    let mut drive: Option<Drive> = credentials::load().map(|token| Drive::new(cfg.clone(), token));
    // Show who is signed in from the last session.
    if let Some(d) = drive.as_mut() {
        match d.account() {
            Ok(account) => send(Event::SignedIn(account)),
            Err(DriveError::SignedOut) => {
                let _ = credentials::delete();
                drive = None;
                send(Event::SignedOut(Some(DriveError::SignedOut.to_string())));
            }
            // Offline: stay signed in, the account shows up later.
            Err(_) => send(Event::SignedIn(Account {
                display_name: String::new(),
                email_address: String::new(),
            })),
        }
    }
    for job in jobs {
        let result: Result<Option<Event>, DriveError> = (|| match job {
            Job::SignIn => {
                cancel.store(false, Ordering::Relaxed);
                let sign_in = SignIn::start(&cfg)?;
                if webbrowser::open(&sign_in.url).is_err() {
                    return Err(DriveError::Protocol(tr("could not open the web browser").into()));
                }
                let tokens = sign_in.finish(&cfg, &cancel, SIGN_IN_TIMEOUT)?;
                let mut d = Drive::from_tokens(cfg.clone(), tokens)?;
                let stored = credentials::save(d.refresh_token());
                let account = d.account()?;
                drive = Some(d);
                stored.map_err(|e| {
                    DriveError::Protocol(format!("{}: {e}", tr("signed in, but could not remember the sign-in")))
                })?;
                Ok(Some(Event::SignedIn(account)))
            }
            Job::SignOut => {
                if let Some(d) = drive.take() {
                    d.revoke();
                }
                credentials::delete()?;
                Ok(Some(Event::SignedOut(None)))
            }
            Job::List => {
                let d = drive.as_mut().ok_or(DriveError::SignedOut)?;
                Ok(Some(Event::Files(d.list_projects()?)))
            }
            Job::Open(file) => {
                let d = drive.as_mut().ok_or(DriveError::SignedOut)?;
                // Fresh metadata, so the revision matches what was downloaded.
                let meta = d.file(&file.id)?;
                let bytes = d.download(&file.id)?;
                Ok(Some(Event::Opened(meta, bytes)))
            }
            Job::Upload {
                file,
                name,
                bytes,
                force,
            } => {
                let d = drive.as_mut().ok_or(DriveError::SignedOut)?;
                let uploaded = match &file {
                    None => d.create(&name, &bytes),
                    Some(f) => {
                        let expected = if force { None } else { f.head_revision_id.as_deref() };
                        d.update(&f.id, &bytes, expected)
                    }
                };
                match uploaded {
                    Ok(f) => Ok(Some(Event::Uploaded(f))),
                    Err(DriveError::Conflict(latest)) => Ok(Some(Event::Conflict { latest, bytes })),
                    Err(e) => Err(e),
                }
            }
        })();
        match result {
            Ok(Some(e)) => send(e),
            Ok(None) => {}
            Err(DriveError::SignedOut) => {
                drive = None;
                let _ = credentials::delete();
                send(Event::SignedOut(Some(DriveError::SignedOut.to_string())));
            }
            Err(DriveError::Cancelled) => send(Event::SignedOut(None)),
            Err(e) => send(Event::Error(format!("{}: {e}", tr("Google Drive")))),
        }
    }
}

/// What the user asked for in the Drive menu or windows; the app carries it out.
pub enum Command {
    Open(RemoteFile),
    Save,
}

/// The Drive state the window shows.
pub struct DriveUi {
    ctx: Context,
    cfg: Option<Config>,
    jobs: Option<Sender<Job>>,
    events: Option<Receiver<Event>>,
    cancel: Arc<AtomicBool>,
    /// Signed in (account may be blank while offline).
    pub account: Option<Account>,
    signing_in: bool,
    /// A job is running; its description.
    busy: Option<String>,
    /// An upload is running (closing the window waits for it).
    uploading: bool,
    /// The "Open from Google Drive" window: `None` closed, `Some(None)` loading.
    browser: Option<Option<Vec<RemoteFile>>>,
    selected: Option<usize>,
}

impl DriveUi {
    pub fn new(ctx: &Context) -> Self {
        let mut ui = Self {
            ctx: ctx.clone(),
            cfg: config(),
            jobs: None,
            events: None,
            cancel: Arc::new(AtomicBool::new(false)),
            account: None,
            signing_in: false,
            busy: None,
            uploading: false,
            browser: None,
            selected: None,
        };
        // Start right away if a sign-in is stored, to show the account.
        if ui.cfg.is_some() && credentials::load().is_some() {
            ui.start();
        }
        ui
    }

    pub fn available(&self) -> bool {
        self.cfg.is_some()
    }

    fn start(&mut self) {
        if self.jobs.is_some() {
            return;
        }
        let Some(cfg) = self.cfg.clone() else { return };
        let (job_tx, job_rx) = channel();
        let (event_tx, event_rx) = channel();
        let cancel = self.cancel.clone();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("google-drive".into())
            .spawn(move || worker(cfg, job_rx, event_tx, cancel, ctx));
        if spawned.is_ok() {
            self.jobs = Some(job_tx);
            self.events = Some(event_rx);
        }
    }

    fn send(&mut self, job: Job, busy: &str) {
        self.start();
        if let Some(tx) = &self.jobs
            && tx.send(job).is_ok()
        {
            self.busy = Some(busy.to_string());
        }
    }

    /// An upload is still running.
    pub fn is_uploading(&self) -> bool {
        self.uploading
    }

    /// Stops waiting for the browser (e.g. when the app closes).
    pub fn cancel_sign_in(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn sign_in(&mut self) {
        self.signing_in = true;
        self.send(Job::SignIn, tr("Signing in…"));
    }

    pub fn open_browser(&mut self) {
        self.browser = Some(None);
        self.selected = None;
        self.send(Job::List, tr("Loading your projects…"));
    }

    pub fn open(&mut self, file: RemoteFile) {
        let label = format!("{} {}…", tr("Opening"), file.name);
        self.send(Job::Open(file), &label);
    }

    /// Uploads a saved project: replaces `file`, or creates a new file called `name`.
    pub fn upload(&mut self, file: Option<RemoteFile>, name: String, bytes: Vec<u8>, force: bool) {
        self.uploading = true;
        self.send(
            Job::Upload {
                file,
                name,
                bytes,
                force,
            },
            tr("Saving to Google Drive…"),
        );
    }

    /// Events from the background thread since the last frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let Some(rx) = &self.events else { return Vec::new() };
        let events: Vec<Event> = rx.try_iter().collect();
        for e in &events {
            match e {
                Event::SignedIn(account) => {
                    self.account = Some(account.clone());
                    self.signing_in = false;
                    self.busy = None;
                }
                Event::SignedOut(_) => {
                    self.account = None;
                    self.signing_in = false;
                    self.browser = None;
                    self.busy = None;
                    self.uploading = false;
                }
                Event::Files(files) => {
                    if self.browser.is_some() {
                        self.browser = Some(Some(files.clone()));
                    }
                    self.busy = None;
                }
                Event::Error(_) => {
                    self.signing_in = false;
                    self.busy = None;
                    self.uploading = false;
                    if matches!(self.browser, Some(None)) {
                        self.browser = Some(Some(Vec::new()));
                    }
                }
                Event::Opened(..) => self.busy = None,
                Event::Uploaded(_) | Event::Conflict { .. } => {
                    self.busy = None;
                    self.uploading = false;
                }
            }
        }
        events
    }

    /// The File → Google Drive submenu.
    pub fn menu(&mut self, ui: &mut Ui, can_save: bool) -> Option<Command> {
        let mut command = None;
        ui.menu_button(tr("Google Drive"), |ui| {
            if !self.available() {
                ui.label(RichText::new(tr("Not set up in this build (see docs/google-drive.md)")).weak());
                return;
            }
            let idle = self.busy.is_none();
            match &self.account {
                None => {
                    if ui.add_enabled(idle, egui::Button::new(tr("Sign in…"))).clicked() {
                        ui.close();
                        self.sign_in();
                    }
                }
                Some(account) => {
                    let who = if account.email_address.is_empty() {
                        tr("Signed in").to_string()
                    } else {
                        format!("{} {}", tr("Signed in as"), account.email_address)
                    };
                    ui.label(RichText::new(who).weak());
                    ui.separator();
                    if ui
                        .add_enabled(idle, egui::Button::new(tr("Open from Google Drive…")))
                        .clicked()
                    {
                        ui.close();
                        self.open_browser();
                    }
                    if ui
                        .add_enabled(idle && can_save, egui::Button::new(tr("Save to Google Drive")))
                        .clicked()
                    {
                        ui.close();
                        command = Some(Command::Save);
                    }
                    ui.separator();
                    if ui.add_enabled(idle, egui::Button::new(tr("Sign out"))).clicked() {
                        ui.close();
                        self.send(Job::SignOut, tr("Signing out…"));
                    }
                }
            }
        });
        command
    }

    /// The sign-in and "Open from Google Drive" windows, and a busy note.
    pub fn windows(&mut self, ctx: &Context) -> Option<Command> {
        let mut command = None;
        if self.signing_in {
            egui::Window::new(tr("Sign in to Google Drive"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(ctx, |ui| {
                    ui.label(tr("Finish signing in in your web browser, then come back here."));
                    ui.label(
                        RichText::new(tr(
                            "Horizon Gantt only gets access to the projects it saves in your Drive.",
                        ))
                        .weak(),
                    );
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if ui.button(tr("Cancel")).clicked() {
                            self.cancel.store(true, Ordering::Relaxed);
                        }
                    });
                });
        }
        if let Some(listing) = &self.browser {
            let mut open = true;
            let mut chosen = None;
            let mut refresh = false;
            egui::Window::new(tr("Open from Google Drive"))
                .open(&mut open)
                .collapsible(false)
                .default_width(520.0)
                .show(ctx, |ui| match listing {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr("Loading your projects…"));
                        });
                    }
                    Some(files) if files.is_empty() => {
                        ui.label(tr(
                            "No projects yet. Use File → Google Drive → Save to Google Drive to add one.",
                        ));
                        ui.label(RichText::new(tr("Only projects saved from Horizon Gantt are listed here.")).weak());
                    }
                    Some(files) => {
                        egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                            egui::Grid::new("drive-files")
                                .striped(true)
                                .num_columns(3)
                                .show(ui, |ui| {
                                    ui.label(RichText::new(tr("Name")).strong());
                                    ui.label(RichText::new(tr("Modified")).strong());
                                    ui.label(RichText::new(tr("Size")).strong());
                                    ui.end_row();
                                    for (i, f) in files.iter().enumerate() {
                                        let r = ui.selectable_label(self.selected == Some(i), &f.name);
                                        if r.clicked() {
                                            self.selected = Some(i);
                                        }
                                        if r.double_clicked() {
                                            chosen = Some(f.clone());
                                        }
                                        ui.label(modified_text(f));
                                        ui.label(size_text(f));
                                        ui.end_row();
                                    }
                                });
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let pick = self.selected.and_then(|i| files.get(i));
                            if ui.add_enabled(pick.is_some(), egui::Button::new(tr("Open"))).clicked() {
                                chosen = pick.cloned();
                            }
                            if ui.button(tr("Refresh")).clicked() {
                                refresh = true;
                            }
                        });
                    }
                });
            if let Some(file) = chosen {
                self.browser = None;
                command = Some(Command::Open(file));
            } else if !open {
                self.browser = None;
            } else if refresh {
                self.open_browser();
            }
        }
        command
    }

    /// A short note for the status bar while something runs.
    pub fn status(&self) -> Option<&str> {
        self.busy.as_deref().filter(|_| !self.signing_in)
    }
}

fn modified_text(f: &RemoteFile) -> String {
    // RFC 3339 in UTC; shown in local time.
    f.modified_time
        .as_deref()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

fn size_text(f: &RemoteFile) -> String {
    match f.size.as_deref().and_then(|s| s.parse::<u64>().ok()) {
        Some(b) if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
        Some(b) => format!("{} KB", b.div_ceil(1024)),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_names_become_windows_file_names() {
        assert_eq!(safe_file_name("Q1: plan/v2?.hgantt"), "Q1_ plan_v2_.hgantt");
        assert_eq!(safe_file_name("  ...  "), "project.hgantt");
        assert_eq!(safe_file_name("Website relaunch.hgantt"), "Website relaunch.hgantt");
    }

    #[test]
    fn file_details_for_the_list() {
        let f = RemoteFile {
            id: "1".into(),
            name: "a.hgantt".into(),
            modified_time: Some("2026-12-03T09:15:00.000Z".into()),
            head_revision_id: None,
            size: Some("53248".into()),
        };
        assert_eq!(size_text(&f), "52 KB");
        assert!(modified_text(&f).starts_with("2026-12-03"));
    }
}
