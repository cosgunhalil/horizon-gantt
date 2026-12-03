//! Autosave and crash recovery.
//!
//! * Every `interval` minutes while the document has unsaved changes, a recovery
//!   snapshot is written on a background thread (the UI never waits for it).
//! * Optionally, documents that already have a file are saved to that file instead.
//! * When the document is clean again (saved, or changes discarded), the snapshot is
//!   deleted. A normal exit deletes it too; after a crash it is offered on next start.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, RichText, Window};
use gantt_core::Document;
use gantt_store::recovery::{RecoveryEntry, RecoveryStore, Session};

use crate::i18n::tr;
use crate::settings::Settings;

pub enum AutosaveEvent {
    /// Time to save the project file (the app does it, with its usual messages).
    SaveFile,
    Error(String),
}

pub struct Autosave {
    pub settings: Settings,
    store: Option<RecoveryStore>,
    session: Option<Arc<Session>>,
    /// Document revision contained in the current snapshot (None = no snapshot).
    snapshot_rev: Option<u64>,
    /// A snapshot being written: its revision and the result channel.
    writing: Option<(u64, Receiver<Result<(), String>>)>,
    /// When the document last became dirty or was last autosaved.
    since: Instant,
    /// Local time of the last snapshot, for the status bar.
    pub last_snapshot: Option<String>,
    entries: Vec<RecoveryEntry>,
    show_recovery: bool,
    options: Option<Settings>,
}

impl Autosave {
    /// Opens the recovery folder, collects snapshots of crashed sessions and starts
    /// this session. Problems (e.g. no writable folder) just disable recovery.
    pub fn start() -> (Self, Option<String>) {
        let settings = Settings::load();
        let mut warning = None;
        let store = RecoveryStore::default_dir().and_then(|d| match RecoveryStore::new(&d) {
            Ok(s) => Some(s),
            Err(e) => {
                warning = Some(format!(
                    "{} {}: {e}",
                    tr("Crash recovery is off; cannot use"),
                    d.display()
                ));
                None
            }
        });
        let entries = store.as_ref().map(RecoveryStore::orphans).unwrap_or_default();
        let session = store.as_ref().and_then(|s| s.start_session().ok()).map(Arc::new);
        let a = Self {
            settings,
            store,
            session,
            snapshot_rev: None,
            writing: None,
            since: Instant::now(),
            last_snapshot: None,
            show_recovery: !entries.is_empty(),
            entries,
            options: None,
        };
        (a, warning)
    }

    fn interval(&self) -> Duration {
        Duration::from_secs(u64::from(self.settings.interval_minutes.max(1)) * 60)
    }

    fn spawn_write(&mut self, doc: &Document, path: Option<&Path>) {
        let Some(session) = self.session.clone() else { return };
        let project = doc.project().clone();
        let path = path.map(Path::to_path_buf);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = session.write(&project, path.as_deref()).map_err(|e| e.to_string());
            let _ = tx.send(r);
        });
        self.writing = Some((doc.revision(), rx));
    }

    /// Writes a snapshot right away, on this thread (used right after recovering).
    pub fn snapshot_now(&mut self, doc: &Document, path: Option<&Path>) -> Result<(), String> {
        let Some(session) = &self.session else { return Ok(()) };
        session.write(doc.project(), path).map_err(|e| e.to_string())?;
        self.snapshot_rev = Some(doc.revision());
        self.last_snapshot = Some(chrono::Local::now().format("%H:%M").to_string());
        Ok(())
    }

    /// Call once per frame.
    pub fn tick(&mut self, ctx: &Context, doc: &Document, path: Option<&Path>) -> Option<AutosaveEvent> {
        let mut event = None;
        if let Some((rev, rx)) = &self.writing {
            match rx.try_recv() {
                Ok(Ok(())) => {
                    self.snapshot_rev = Some(*rev);
                    self.last_snapshot = Some(chrono::Local::now().format("%H:%M").to_string());
                    self.writing = None;
                    ctx.request_repaint(); // show the new time in the status bar
                }
                Ok(Err(e)) => {
                    event = Some(AutosaveEvent::Error(format!(
                        "{}: {e}",
                        tr("Could not write the recovery copy")
                    )));
                    self.writing = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(200)),
                Err(TryRecvError::Disconnected) => self.writing = None,
            }
        }

        if !doc.is_dirty() {
            // Nothing to recover: drop the snapshot and restart the clock.
            if self.snapshot_rev.is_some() && self.writing.is_none() {
                if let Some(s) = &self.session {
                    s.clear();
                }
                self.snapshot_rev = None;
                self.last_snapshot = None;
            }
            self.since = Instant::now();
            return event;
        }

        let interval = self.interval();
        let elapsed = self.since.elapsed();
        if elapsed < interval {
            ctx.request_repaint_after(interval - elapsed + Duration::from_millis(50));
            return event;
        }
        self.since = Instant::now();
        if self.settings.autosave_file && path.is_some() {
            return event.or(Some(AutosaveEvent::SaveFile));
        }
        if self.settings.recovery && self.writing.is_none() && self.snapshot_rev != Some(doc.revision()) {
            self.spawn_write(doc, path);
            // Wake up to collect the result even if the user isn't touching anything.
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        event
    }

    /// Normal exit: finish any write, then delete this session's snapshot and lock.
    pub fn close(&mut self) {
        if let Some((_, rx)) = self.writing.take() {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        if let Some(session) = self.session.take() {
            match Arc::try_unwrap(session) {
                Ok(s) => s.close(),
                Err(shared) => shared.clear(),
            }
        }
    }

    pub fn open_recovery(&mut self) {
        // Release the entries we hold, then look again (another instance may have
        // taken some, or new ones may exist).
        self.entries.clear();
        if let Some(store) = &self.store {
            self.entries = store.orphans();
        }
        self.show_recovery = true;
    }

    pub fn open_options(&mut self) {
        self.options = Some(self.settings.clone());
    }

    pub fn recovery_folder(&self) -> Option<PathBuf> {
        self.store.as_ref().map(|s| s.dir().to_path_buf())
    }

    /// The recovery dialog. Returns the entry the user chose to open.
    pub fn recovery_ui(&mut self, ctx: &Context, doc_dirty: bool) -> Option<RecoveryEntry> {
        if !self.show_recovery {
            return None;
        }
        let mut open = None;
        let mut discard = None;
        let mut close = false;
        egui::Modal::new(egui::Id::unique("recovery")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(tr("Recover unsaved work"));
            if self.entries.is_empty() {
                ui.label(tr("There is no unsaved work to recover."));
            } else {
                ui.label(tr(
                    "Horizon Gantt closed before these changes were saved. Open a project to get its changes back.",
                ));
            }
            if doc_dirty && !self.entries.is_empty() {
                ui.label(
                    RichText::new(tr(
                        "Save or close the current project first; opening a recovered project replaces it.",
                    ))
                    .color(ui.visuals().warn_fg_color),
                );
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for (i, e) in self.entries.iter().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&e.name).strong());
                                let file = e
                                    .original
                                    .as_ref()
                                    .map_or_else(|| tr("Never saved").to_string(), |p| p.display().to_string());
                                ui.label(RichText::new(file).small());
                                ui.label(
                                    RichText::new(format!("{} {}", tr("Last recovery copy:"), e.saved_at)).small(),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.button(tr("Delete")).clicked() {
                                    discard = Some(i);
                                }
                                if ui
                                    .add_enabled(!doc_dirty, egui::Button::new(RichText::new(tr("Open")).strong()))
                                    .clicked()
                                {
                                    open = Some(i);
                                }
                            });
                        });
                    });
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let label = if self.entries.is_empty() {
                    tr("Close")
                } else {
                    tr("Decide later")
                };
                if ui.button(label).clicked() {
                    close = true;
                }
                if !self.entries.is_empty() {
                    ui.label(
                        RichText::new(tr(
                            "Kept copies are offered again next time, or via File → Recover unsaved work…",
                        ))
                        .small(),
                    );
                }
            });
        });
        if let Some(i) = discard {
            self.entries.remove(i).discard();
        }
        if close {
            self.show_recovery = false;
            self.entries.clear(); // releases the locks so they're offered again later
        }
        open.map(|i| {
            self.show_recovery = false;
            let e = self.entries.remove(i);
            self.entries.clear();
            e
        })
    }

    /// The Options window. Returns an error message if the settings can't be saved.
    pub fn options_ui(&mut self, ctx: &Context) -> Option<String> {
        let folder = self.recovery_folder();
        let draft = self.options.as_mut()?;
        let mut keep_open = true;
        let mut apply = false;
        let mut cancel = false;
        Window::new(tr("Options"))
            .open(&mut keep_open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.heading(tr("Autosave"));
                ui.checkbox(&mut draft.recovery, tr("Keep a recovery copy of unsaved work"));
                ui.checkbox(&mut draft.autosave_file, tr("Save the project file automatically"));
                ui.label(
                    RichText::new(tr("Only for projects that already have a file; new projects get a recovery copy until you save them."))
                        .small(),
                );
                ui.horizontal(|ui| {
                    ui.label(tr("Every"));
                    ui.add(egui::DragValue::new(&mut draft.interval_minutes).range(1..=60));
                    ui.label(tr("minutes"));
                });
                if let Some(f) = &folder {
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{} {}", tr("Recovery copies are kept in"), f.display())).small());
                }
                ui.add_space(8.0);
                ui.heading(tr("Startup"));
                ui.checkbox(&mut draft.splash, tr("Show the splash screen"));
                ui.separator();
                ui.horizontal(|ui| {
                    apply = ui.button(tr("OK")).clicked();
                    cancel = ui.button(tr("Cancel")).clicked();
                });
            });
        if apply {
            let mut new = self.options.take().expect("open");
            // The window isn't modal: keep column widths changed while it was open.
            new.grid_width = self.settings.grid_width;
            new.column_widths = self.settings.column_widths;
            let changed = new != self.settings;
            self.settings = new;
            if changed {
                return self
                    .settings
                    .save()
                    .err()
                    .map(|e| format!("{}: {e}", tr("Could not save the options")));
            }
        } else if cancel || !keep_open {
            self.options = None;
        }
        None
    }
}
