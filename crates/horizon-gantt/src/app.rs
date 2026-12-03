//! The application shell: menus, toolbar, status bar, panels, keyboard shortcuts,
//! file handling and applying [`Action`]s to the document.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{self, Context, Key, KeyboardShortcut, Modifiers, RichText, Ui};
use gantt_core::model::{Project, TaskId};
use gantt_core::schedule::ScheduleWarning;
use gantt_core::{CommandError, Document};
use gantt_store::sync::{Fingerprint, LockOwner, ProjectLock};

use crate::autosave::{Autosave, AutosaveEvent};
use crate::chart::{self, CellEdit, ChartCtx, ChartState};
use crate::details::{self, Tab};
use crate::dialogs::Dialogs;
use crate::drive_ui::{self, DriveUi};
use crate::i18n::tr;
use crate::output_dialog::{OutputDialog, OutputKind};
use crate::splash::Splash;
use crate::state::{Action, Column, Derived, Selection, ViewState};
use crate::theme::Palette;
use crate::util::{parse_date, parse_duration, parse_predecessors};

const ZOOM_PRESETS: [(&str, f64); 5] = [
    ("Days", 28.0),
    ("Weeks", 10.0),
    ("Months", 3.2),
    ("Quarters", 1.1),
    ("Years", 0.4),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pending {
    New,
    Open,
    OpenSample,
    Import,
    /// Open the project picked in the Google Drive window (`drive_pick`).
    OpenDrive,
    Exit,
}

/// A question about the project file shared through a sync folder.
enum SyncPrompt {
    /// The file was replaced since it was opened or saved; `then` runs after saving.
    ChangedOnDisk { then: Option<Pending> },
    /// The lock file says the project is open somewhere else.
    OpenElsewhere { path: PathBuf, owner: LockOwner },
}

struct Status {
    text: String,
    error: bool,
    at: Instant,
}

pub struct HorizonApp {
    doc: Document,
    path: Option<PathBuf>,
    view: ViewState,
    chart: ChartState,
    selection: Selection,
    derived: Derived,
    derived_dirty: bool,
    details_tab: Tab,
    show_details: bool,
    dialogs: Dialogs,
    status: Option<Status>,
    pending: Option<Pending>,
    allow_close: bool,
    title: String,
    output: Option<OutputDialog>,
    autosave: Autosave,
    /// The start-up splash screen, while it's showing.
    splash: Option<Splash>,
    /// The project file as last read or written, to notice changes made elsewhere.
    disk: Option<Fingerprint>,
    /// Tells other computers sharing the folder that the project is open here.
    lock: Option<ProjectLock>,
    sync_prompt: Option<SyncPrompt>,
    drive: DriveUi,
    /// The Drive file this project was opened from or uploaded to; saving uploads to it.
    drive_file: Option<gantt_drive::RemoteFile>,
    /// The project picked in the Google Drive window, while unsaved changes are asked about.
    drive_pick: Option<gantt_drive::RemoteFile>,
    /// The local file an upload was started for (to link the result to the right project).
    drive_upload_of: Option<PathBuf>,
    /// Someone else saved in Drive since this copy was opened: the latest version there
    /// and the bytes that weren't uploaded.
    drive_conflict: Option<(gantt_drive::RemoteFile, Vec<u8>)>,
    /// The window was closed during an upload; close once it's done.
    close_after_upload: bool,
}

fn shortcut(mods: Modifiers, key: Key) -> KeyboardShortcut {
    KeyboardShortcut::new(mods, key)
}

impl HorizonApp {
    pub fn new(cc: &eframe::CreationContext<'_>, path: Option<PathBuf>, show_splash: bool) -> Self {
        // Ctrl +/- zoom the timeline instead of the whole UI.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        // Load system fonts for print/export in the background so the first preview is quick.
        std::thread::spawn(gantt_render::output::warm_up_fonts);
        let (autosave, autosave_warning) = Autosave::start();
        let mut app = Self {
            doc: crate::sample::sample_document(chart::today()),
            path: None,
            view: ViewState::default(),
            chart: ChartState::default(),
            selection: Selection::default(),
            derived: Derived::default(),
            derived_dirty: true,
            details_tab: Tab::default(),
            show_details: true,
            dialogs: Dialogs::default(),
            status: None,
            pending: None,
            allow_close: false,
            title: String::new(),
            output: None,
            autosave,
            splash: show_splash.then(Splash::new),
            disk: None,
            lock: None,
            sync_prompt: None,
            drive: DriveUi::new(&cc.egui_ctx),
            drive_file: None,
            drive_pick: None,
            drive_upload_of: None,
            drive_conflict: None,
            close_after_upload: false,
        };
        if let Some(w) = autosave_warning {
            app.error(w);
        }
        app.view.grid_width = app.autosave.settings.grid_width;
        app.view.column_widths = app.autosave.settings.column_widths;
        app.view.scroll_to_date = Some(app.doc.schedule().project_start);
        if let Some(p) = path {
            app.open_path(&p);
        }
        app
    }

    // ------------------------------------------------------------ documents

    fn set_document(&mut self, doc: Document, path: Option<PathBuf>) {
        self.view.scroll_to_date = Some(doc.schedule().project_start);
        self.view.scroll_y = 0.0;
        self.doc = doc;
        self.track_file(path.as_deref());
        self.path = path;
        self.drive_file = None;
        self.selection = Selection::default();
        self.chart = ChartState::default();
        // Rebuild the row cache now: this can run in the middle of a frame (from a
        // menu), and the chart drawn later in the same frame must see the new rows.
        self.derived = Derived::compute(&self.doc);
        self.derived_dirty = false;
    }

    /// Remembers what `path` holds now and marks it as open here (a project that is
    /// no longer open has its lock removed). Unreadable files or read-only folders
    /// simply go without.
    fn track_file(&mut self, path: Option<&Path>) {
        self.disk = path.and_then(|p| Fingerprint::of(p).ok());
        if self.lock.as_ref().map(ProjectLock::project) != path {
            self.lock = None;
            self.lock = path.and_then(|p| ProjectLock::acquire(p).ok());
        }
    }

    fn new_document(&mut self) {
        let start = self_next_working(chart::today());
        self.set_document(Document::new(Project::new(tr("Untitled project"), start)), None);
    }

    fn open_path(&mut self, path: &Path) {
        if path.extension().is_some_and(|e| e != gantt_store::EXTENSION) && gantt_io::Format::from_path(path).is_some()
        {
            self.import_path(path);
            return;
        }
        if let Some(owner) = gantt_store::sync::other_owner(path) {
            self.sync_prompt = Some(SyncPrompt::OpenElsewhere {
                path: path.to_path_buf(),
                owner,
            });
            return;
        }
        self.load_path(path);
    }

    fn load_path(&mut self, path: &Path) {
        match gantt_store::load(path) {
            Ok(project) => {
                self.set_document(Document::new(project), Some(path.to_path_buf()));
                self.info(format!("{} {}", tr("Opened"), path.display()));
            }
            Err(e) => self.error(format!("{} {}: {e}", tr("Could not open"), path.display())),
        }
    }

    fn import_dialog(&mut self) {
        let all = ["md", "markdown", "xml", "xlsx", "xls", "ods", "csv"];
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(tr("All supported files"), &all)
            .add_filter("Markdown", &["md", "markdown"])
            .add_filter("Microsoft Project XML", &["xml"])
            .add_filter("CSV", &["csv"])
            .add_filter("Excel", &["xlsx", "xls", "ods"])
            .pick_file()
        {
            self.import_path(&path);
        }
    }

    fn import_path(&mut self, path: &Path) {
        match gantt_io::import(path, chart::today()) {
            Ok(result) => {
                let mut doc = Document::new(result.project);
                // Imported data is not saved as .hgantt yet.
                doc.mark_unsaved();
                self.set_document(doc, None);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if result.warnings.is_empty() {
                    self.info(format!("{} {name}", tr("Imported")));
                } else {
                    self.info(format!(
                        "{} {name} ({} {})",
                        tr("Imported"),
                        result.warnings.len(),
                        tr("warnings")
                    ));
                    self.dialogs.import_report = Some((name, result.warnings));
                }
            }
            Err(e) => self.error(format!("{} {}: {e}", tr("Could not import"), path.display())),
        }
    }

    fn export_dialog(&mut self, format: gantt_io::Format) {
        let name = format!("{}.{}", self.doc.project().name, format.extension());
        let Some(mut path) = rfd::FileDialog::new()
            .add_filter(format.display_name(), &[format.extension()])
            .set_file_name(name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(format.extension());
        }
        match gantt_io::export(&self.doc, &path, format) {
            Ok(()) => self.info(format!("{} {}", tr("Exported"), path.display())),
            Err(e) => self.error(format!("{}: {e}", tr("Could not export"))),
        }
    }

    /// Opens a recovered snapshot as an unsaved document.
    fn recover(&mut self, entry: gantt_store::recovery::RecoveryEntry) {
        match entry.load() {
            Ok(project) => {
                let mut doc = Document::new(project);
                doc.mark_unsaved();
                let original = entry.original.clone();
                self.set_document(doc, original.clone());
                // Protect the recovered work under this session before deleting the old copy.
                match self.autosave.snapshot_now(&self.doc, original.as_deref()) {
                    Ok(()) => entry.discard(),
                    Err(e) => self.error(e),
                }
                self.info(format!(
                    "{} \"{}\" — {}",
                    tr("Recovered"),
                    entry_name(&self.doc),
                    tr("save it to keep the changes")
                ));
            }
            Err(e) => self.error(format!("{}: {e}", tr("Could not open the recovery copy"))),
        }
    }

    fn open_output(&mut self, kind: OutputKind) {
        self.output = Some(OutputDialog::new(
            kind,
            &self.doc,
            self.view.px_per_day,
            self.view.show_critical,
            self.view.baseline_slot.is_some(),
        ));
    }

    fn open_dialog(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Horizon Gantt", &[gantt_store::EXTENSION])
            .pick_file()
        {
            self.open_path(&path);
        }
    }

    /// Saves the grid and column widths to the settings once a resize has finished,
    /// so the next start shows the grid the way the user left it.
    fn remember_layout(&mut self, ctx: &Context) {
        let s = &self.autosave.settings;
        if (s.grid_width, s.column_widths) == (self.view.grid_width, self.view.column_widths)
            || ctx.input(|i| i.pointer.any_down())
        {
            return;
        }
        let s = &mut self.autosave.settings;
        s.grid_width = self.view.grid_width;
        s.column_widths = self.view.column_widths;
        // Kept in memory even if writing fails, so a broken folder doesn't retry every frame.
        if let Err(e) = s.save() {
            self.error(format!("{}: {e}", tr("Could not save the options")));
        }
    }

    /// Returns true if the document was saved. If the file was changed elsewhere since
    /// it was opened or last saved, asks first (and returns false).
    fn save(&mut self) -> bool {
        if self.sync_prompt.is_some() {
            return false;
        }
        match self.path.clone() {
            Some(p) if self.disk.is_some_and(|d| d.changed(&p)) => {
                self.sync_prompt = Some(SyncPrompt::ChangedOnDisk { then: None });
                false
            }
            Some(p) => self.save_to(p),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) -> bool {
        let name = format!("{}.{}", self.doc.project().name, gantt_store::EXTENSION);
        match rfd::FileDialog::new()
            .add_filter("Horizon Gantt", &[gantt_store::EXTENSION])
            .set_file_name(name)
            .save_file()
        {
            Some(p) => {
                // A new file of its own, no longer the Drive one.
                self.drive_file = None;
                self.save_to(p)
            }
            None => false,
        }
    }

    fn save_to(&mut self, mut path: PathBuf) -> bool {
        if path.extension().is_none_or(|e| e != gantt_store::EXTENSION) {
            path.set_extension(gantt_store::EXTENSION);
        }
        match gantt_store::save(self.doc.project(), &path) {
            Ok(()) => {
                self.doc.mark_saved();
                self.info(format!("{} {}", tr("Saved"), path.display()));
                self.track_file(Some(&path));
                if let Some(file) = self.drive_file.clone() {
                    self.upload(&path, Some(file), false);
                }
                self.path = Some(path);
                true
            }
            Err(e) => {
                self.error(format!("{}: {e}", tr("Could not save")));
                false
            }
        }
    }

    // ------------------------------------------------------------ Google Drive

    /// Starts uploading the saved file at `path` (replacing `file`, or as a new file).
    fn upload(&mut self, path: &Path, file: Option<gantt_drive::RemoteFile>, force: bool) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.drive_upload_of = Some(path.to_path_buf());
                self.drive.upload(file, name, bytes, force);
            }
            Err(e) => self.error(format!("{}: {e}", tr("Could not read the project to upload it"))),
        }
    }

    /// File → Google Drive → Save to Google Drive: saves, then uploads (a project not
    /// yet in Drive becomes a new file there).
    fn save_to_drive(&mut self) {
        if self.drive_file.is_some() {
            self.save();
            return;
        }
        let saved = if self.path.is_some() {
            self.save()
        } else {
            // Never saved: keep the working copy with the other Drive projects.
            let Some(dir) = drive_ui::cache_dir() else {
                self.error(tr("No folder for Google Drive projects").to_string());
                return;
            };
            let stamp = chrono::Local::now().format("new-%Y%m%d-%H%M%S").to_string();
            let name = format!("{}.{}", self.doc.project().name, gantt_store::EXTENSION);
            let path = dir.join(stamp).join(drive_ui::safe_file_name(&name));
            if let Err(e) = path.parent().map_or(Ok(()), std::fs::create_dir_all) {
                self.error(format!("{}: {e}", tr("Could not save")));
                return;
            }
            self.save_to(path)
        };
        if saved && let Some(path) = self.path.clone() {
            self.upload(&path, None, false);
        }
    }

    fn drive_command(&mut self, command: drive_ui::Command, ctx: &Context) {
        match command {
            drive_ui::Command::Open(file) => {
                self.drive_pick = Some(file);
                self.request(Pending::OpenDrive, ctx);
            }
            drive_ui::Command::Save => self.save_to_drive(),
        }
    }

    /// Writes a downloaded project to its working copy and opens it.
    fn open_downloaded(&mut self, file: gantt_drive::RemoteFile, bytes: &[u8]) {
        let Some(dir) = drive_ui::cache_dir().map(|d| d.join(drive_ui::safe_file_name(&file.id))) else {
            self.error(tr("No folder for Google Drive projects").to_string());
            return;
        };
        let path = dir.join(drive_ui::safe_file_name(&file.name));
        let written = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, bytes));
        if let Err(e) = written {
            self.error(format!("{} {}: {e}", tr("Could not open"), file.name));
            return;
        }
        match gantt_store::load(&path) {
            Ok(project) => {
                self.set_document(Document::new(project), Some(path));
                self.info(format!("{} {} {}", tr("Opened"), file.name, tr("from Google Drive")));
                self.drive_file = Some(file);
            }
            Err(e) => self.error(format!("{} {}: {e}", tr("Could not open"), file.name)),
        }
    }

    fn drive_events(&mut self) {
        for event in self.drive.poll() {
            match event {
                drive_ui::Event::SignedIn(account) => {
                    if !account.email_address.is_empty() {
                        self.info(format!(
                            "{} {}",
                            tr("Google Drive: signed in as"),
                            account.email_address
                        ));
                    }
                }
                drive_ui::Event::SignedOut(Some(reason)) => self.error(reason),
                drive_ui::Event::SignedOut(None) | drive_ui::Event::Files(_) => {}
                drive_ui::Event::Opened(file, bytes) => self.open_downloaded(file, &bytes),
                drive_ui::Event::Uploaded(file) => {
                    let of = self.drive_upload_of.take();
                    if of.is_some() && of == self.path {
                        self.info(format!("{} {}", tr("Saved to Google Drive:"), file.name));
                        self.drive_file = Some(file);
                    }
                }
                drive_ui::Event::Conflict { latest, bytes } => {
                    let of = self.drive_upload_of.take();
                    if of.is_some() && of == self.path {
                        self.drive_conflict = Some((latest, bytes));
                    }
                }
                drive_ui::Event::Error(e) => {
                    self.drive_upload_of = None;
                    self.error(e);
                }
            }
        }
    }

    /// Someone else saved the project in Drive since this copy was opened.
    fn drive_conflict_modal(&mut self, ctx: &Context) {
        let Some((latest, _)) = &self.drive_conflict else {
            return;
        };
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("drive-conflict")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading(tr("Changed in Google Drive"));
            ui.label(format!(
                "\"{}\" {}",
                latest.name,
                tr(
                    "was changed in Google Drive since you opened it, on another computer or by someone else. \
                    Your changes are saved on this computer but not in Drive yet."
                )
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Save as a new file in Drive")).clicked() {
                    choice = Some(0);
                }
                if ui.button(tr("Overwrite")).clicked() {
                    choice = Some(1);
                }
                if ui.button(tr("Not now")).clicked() {
                    choice = Some(2);
                }
            });
        });
        let Some(choice) = choice else { return };
        let (latest, _) = self.drive_conflict.take().expect("open");
        let Some(path) = self.path.clone() else { return };
        match choice {
            0 => self.upload(&path, None, false),
            1 => self.upload(&path, Some(latest), true),
            _ => {}
        }
    }

    fn request(&mut self, p: Pending, ctx: &Context) {
        if self.doc.is_dirty() {
            self.pending = Some(p);
        } else {
            self.perform(p, ctx);
        }
    }

    fn perform(&mut self, p: Pending, ctx: &Context) {
        self.pending = None;
        match p {
            Pending::New => self.new_document(),
            Pending::Open => self.open_dialog(),
            Pending::OpenSample => {
                let doc = crate::sample::sample_document(chart::today());
                self.set_document(doc, None);
            }
            Pending::Import => self.import_dialog(),
            Pending::OpenDrive => {
                if let Some(file) = self.drive_pick.take() {
                    self.drive.open(file);
                }
            }
            Pending::Exit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn info(&mut self, text: String) {
        self.status = Some(Status {
            text,
            error: false,
            at: Instant::now(),
        });
    }

    fn error(&mut self, text: String) {
        self.status = Some(Status {
            text,
            error: true,
            at: Instant::now(),
        });
    }

    fn display_name(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.doc.project().name.clone());
        match self.drive_file {
            Some(_) => format!("{name} ({})", tr("Google Drive")),
            None => name,
        }
    }

    // ------------------------------------------------------------ actions

    fn selected_rows(&self) -> Vec<usize> {
        let p = self.doc.project();
        let mut rows: Vec<usize> = self.selection.tasks.iter().filter_map(|id| p.position(*id)).collect();
        rows.sort_unstable();
        rows
    }

    fn start_editing_name(&mut self, id: TaskId) {
        if let Some(t) = self.doc.project().task(id) {
            self.chart.editing = Some(CellEdit {
                task: id,
                column: Column::Name,
                text: t.name.clone(),
                focus_requested: true,
            });
        }
    }

    fn insert_at(&mut self, at: usize) -> Result<(), CommandError> {
        let id = self.doc.insert_task(at, tr("New task"))?;
        self.selection.set_only(id);
        self.derived = Derived::compute(&self.doc);
        self.derived_dirty = false;
        self.scroll_to(id);
        self.start_editing_name(id);
        Ok(())
    }

    fn scroll_to(&mut self, id: TaskId) {
        let p = self.doc.project();
        if let Some(pos) = p.position(id) {
            // Expand collapsed ancestors so the task is visible.
            let mut anc = p.parent(pos);
            let mut to_expand = Vec::new();
            while let Some(a) = anc {
                if p.tasks[a].collapsed {
                    to_expand.push(p.tasks[a].id);
                }
                anc = p.parent(a);
            }
            for a in to_expand {
                self.doc.set_collapsed(a, false);
                self.derived_dirty = true;
            }
            if self.derived_dirty {
                self.derived = Derived::compute(&self.doc);
                self.derived_dirty = false;
            }
            self.view.scroll_to_row = self.derived.row_of_pos[pos];
        }
    }

    fn apply(&mut self, action: Action, ctx: &Context) {
        let ids = self.selection.tasks.clone();
        let result: Result<(), CommandError> = match action {
            Action::Select { task, ctrl, shift } => {
                if shift {
                    if let Some(anchor) = self.selection.anchor {
                        let p = self.doc.project();
                        let (a, b) = (p.position(anchor), p.position(task));
                        if let (Some(a), Some(b)) = (a, b) {
                            let (ra, rb) = (self.derived.row_of_pos[a], self.derived.row_of_pos[b]);
                            if let (Some(ra), Some(rb)) = (ra, rb) {
                                let (lo, hi) = (ra.min(rb), ra.max(rb));
                                self.selection.tasks = self.derived.visible[lo..=hi]
                                    .iter()
                                    .map(|&pos| p.tasks[pos].id)
                                    .collect();
                            }
                        }
                    } else {
                        self.selection.set_only(task);
                    }
                } else if ctrl {
                    if let Some(i) = self.selection.tasks.iter().position(|t| *t == task) {
                        self.selection.tasks.remove(i);
                    } else {
                        self.selection.tasks.push(task);
                    }
                    self.selection.anchor = Some(task);
                } else {
                    self.selection.set_only(task);
                }
                return;
            }
            Action::SelectOnly(task) => {
                self.selection.set_only(task);
                return;
            }
            Action::ToggleCollapse(id) => {
                let collapsed = self.doc.project().task(id).is_some_and(|t| t.collapsed);
                self.doc.set_collapsed(id, !collapsed);
                Ok(())
            }
            Action::SetAllCollapsed(c) => {
                let summaries: Vec<TaskId> = (0..self.doc.project().tasks.len())
                    .filter(|&p| self.doc.project().is_summary(p))
                    .map(|p| self.doc.project().tasks[p].id)
                    .collect();
                for id in summaries {
                    self.doc.set_collapsed(id, c);
                }
                Ok(())
            }
            Action::InsertTaskAt(at) => self.insert_at(at),
            Action::InsertTask => {
                let at = self
                    .selected_rows()
                    .first()
                    .copied()
                    .unwrap_or(self.doc.project().tasks.len());
                self.insert_at(at)
            }
            Action::DeleteSelected => {
                let r = self.doc.delete_tasks(&ids);
                if r.is_ok() {
                    self.selection = Selection::default();
                }
                r
            }
            Action::Indent => self.doc.indent(&ids),
            Action::Outdent => self.doc.outdent(&ids),
            Action::MoveUp => match self.selection.single() {
                Some(id) => self.doc.move_up(id).inspect(|_| self.scroll_after_move(id)),
                None => Err(CommandError::NothingToDo),
            },
            Action::MoveDown => match self.selection.single() {
                Some(id) => self.doc.move_down(id).inspect(|_| self.scroll_after_move(id)),
                None => Err(CommandError::NothingToDo),
            },
            Action::MoveBefore(id, before) => self.doc.move_task_before(id, before),
            Action::LinkSelected => self.doc.link_tasks(&ids),
            Action::UnlinkSelected => self.doc.unlink_tasks(&ids),
            Action::CommitCell { task, column, text } => self.commit_cell(task, column, &text),
            Action::Rename(id, name) => self.doc.rename_task(id, &name),
            Action::SetDuration(id, d) => self.doc.set_duration(id, d),
            Action::SetPercent(id, p) => self.doc.set_percent_complete(id, p),
            Action::MoveTo(id, d) => self.doc.move_task_to(id, d),
            Action::SetStart(id, d) => self.doc.set_start_keep_finish(id, d),
            Action::SetMode(id, m) => self.doc.set_mode(id, m),
            Action::SetConstraint(id, c) => self.doc.set_constraint(id, c),
            Action::SetDeadline(id, d) => self.doc.set_deadline(id, d),
            Action::SetNotes(id, n) => self.doc.set_notes(id, &n),
            Action::AddLink { pred, succ, kind, lag } => self.doc.add_link(pred, succ, kind, lag).map(|_| ()),
            Action::UpdateLink { id, kind, lag } => self.doc.update_link(id, kind, lag),
            Action::RemoveLink(id) => self.doc.remove_link(id),
            Action::Assign { task, resource, units } => self.doc.assign(task, resource, units),
            Action::Unassign { task, resource } => self.doc.unassign(task, resource),
            Action::SetProjectInfo { name, start } => self.doc.set_project_info(&name, start),
            Action::SetCalendar(c) => self.doc.set_calendar(c),
            Action::AddResource(name) => self.doc.add_resource(&name).map(|_| ()),
            Action::UpdateResource(r) => self.doc.update_resource(r),
            Action::RemoveResource(id) => self.doc.remove_resource(id),
            Action::SetBaseline(slot) => {
                let name = if slot == 0 {
                    tr("Baseline").to_string()
                } else {
                    format!("{} {slot}", tr("Baseline"))
                };
                self.doc.set_baseline(slot, &name, chart::today()).inspect(|_| {
                    self.view.baseline_slot = Some(slot);
                })
            }
            Action::ClearBaseline(slot) => self.doc.clear_baseline(slot),
            Action::ScrollToSelection => {
                if let Some(&id) = self.selection.tasks.first() {
                    self.scroll_to(id);
                    if let Some(pos) = self.doc.project().position(id) {
                        self.view.scroll_to_date = Some(self.doc.schedule().times[pos].start);
                    }
                }
                Ok(())
            }
            Action::ScrollToToday => {
                self.view.scroll_to_date = Some(chart::today());
                Ok(())
            }
            Action::Undo => {
                if self.doc.undo() {
                    Ok(())
                } else {
                    Err(CommandError::NothingToDo)
                }
            }
            Action::Redo => {
                if self.doc.redo() {
                    Ok(())
                } else {
                    Err(CommandError::NothingToDo)
                }
            }
        };
        match result {
            Ok(()) | Err(CommandError::NothingToDo) => {}
            Err(e) => self.error(e.to_string()),
        }
        let p = self.doc.project();
        self.selection.tasks.retain(|id| p.position(*id).is_some());
        self.derived_dirty = true;
        ctx.request_repaint();
    }

    fn scroll_after_move(&mut self, _id: TaskId) {
        self.derived_dirty = true;
    }

    fn commit_cell(&mut self, task: TaskId, column: Column, text: &str) -> Result<(), CommandError> {
        match column {
            Column::Name => self.doc.rename_task(task, text.trim()),
            Column::Duration => {
                let per_week = self
                    .doc
                    .project()
                    .calendar
                    .working_weekdays()
                    .iter()
                    .filter(|w| **w)
                    .count() as u32;
                match parse_duration(text, per_week) {
                    Some(d) => self.doc.set_duration(task, d),
                    None => {
                        self.error(format!(
                            "{} '{text}'. {}",
                            tr("Cannot read the duration"),
                            tr("Use e.g. 5, 5d or 2w.")
                        ));
                        Err(CommandError::NothingToDo)
                    }
                }
            }
            Column::Start => match parse_date(text) {
                Some(d) => self.doc.move_task_to(task, d),
                None => {
                    self.error(format!(
                        "{} '{text}'. {}",
                        tr("Cannot read the date"),
                        tr("Use YYYY-MM-DD.")
                    ));
                    Err(CommandError::NothingToDo)
                }
            },
            Column::Percent => match text.trim().trim_end_matches('%').trim().parse::<u8>() {
                Ok(p) if p <= 100 => self.doc.set_percent_complete(task, p),
                _ => {
                    self.error(tr("% complete must be a number from 0 to 100.").to_string());
                    Err(CommandError::NothingToDo)
                }
            },
            Column::Predecessors => match parse_predecessors(text) {
                Ok(list) => {
                    let tasks = &self.doc.project().tasks;
                    let mut preds = Vec::new();
                    for (row, kind, lag) in list {
                        match row.checked_sub(1).and_then(|r| tasks.get(r)) {
                            Some(t) => preds.push((t.id, kind, lag)),
                            None => {
                                self.error(format!("{} {row}", tr("There is no task number")));
                                return Err(CommandError::NothingToDo);
                            }
                        }
                    }
                    self.doc.set_predecessors(task, &preds)
                }
                Err(msg) => {
                    self.error(msg);
                    Err(CommandError::NothingToDo)
                }
            },
            Column::Id | Column::Finish | Column::Resources => Err(CommandError::NothingToDo),
        }
    }

    // ------------------------------------------------------------ input

    fn shortcuts(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let alt_shift = Modifiers::ALT | Modifiers::SHIFT;
        let consume = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&shortcut(m, k)));

        // File shortcuts work even while typing.
        if consume(cmd_shift, Key::S) {
            self.save_as();
        } else if consume(cmd, Key::S) {
            self.save();
        }
        if consume(cmd, Key::O) {
            self.request(Pending::Open, ctx);
        }
        if consume(cmd, Key::N) {
            self.request(Pending::New, ctx);
        }
        if consume(cmd, Key::P) {
            self.open_output(OutputKind::Print);
        }
        if ctx.egui_wants_keyboard_input() || self.chart.editing.is_some() {
            return;
        }
        let consume = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_shortcut(&shortcut(m, k)));
        if consume(cmd_shift, Key::Z) || consume(cmd, Key::Y) {
            actions.push(Action::Redo);
        } else if consume(cmd, Key::Z) {
            actions.push(Action::Undo);
        }
        if consume(Modifiers::NONE, Key::Insert) {
            actions.push(Action::InsertTask);
        }
        if consume(Modifiers::NONE, Key::Delete) {
            actions.push(Action::DeleteSelected);
        }
        if consume(alt_shift, Key::ArrowRight) {
            actions.push(Action::Indent);
        }
        if consume(alt_shift, Key::ArrowLeft) {
            actions.push(Action::Outdent);
        }
        if consume(alt_shift, Key::ArrowUp) {
            actions.push(Action::MoveUp);
        }
        if consume(alt_shift, Key::ArrowDown) {
            actions.push(Action::MoveDown);
        }
        if consume(cmd_shift, Key::F2) {
            actions.push(Action::UnlinkSelected);
        } else if consume(cmd, Key::F2) {
            actions.push(Action::LinkSelected);
        } else if consume(Modifiers::NONE, Key::F2)
            && let Some(id) = self.selection.single()
        {
            self.start_editing_name(id);
        }
        if consume(cmd_shift, Key::F5) {
            actions.push(Action::ScrollToSelection);
        }
        if consume(cmd, Key::Plus) || consume(cmd, Key::Equals) {
            chart::zoom_at(&mut self.view, 1.5, 400.0);
        }
        if consume(cmd, Key::Minus) {
            chart::zoom_at(&mut self.view, 1.0 / 1.5, 400.0);
        }
        for (key, step) in [(Key::ArrowUp, -1i64), (Key::ArrowDown, 1)] {
            if consume(Modifiers::NONE, key) {
                let rows = &self.derived.visible;
                let current = self
                    .selection
                    .tasks
                    .last()
                    .and_then(|id| self.doc.project().position(*id))
                    .and_then(|p| self.derived.row_of_pos[p]);
                let next = match current {
                    Some(r) => (r as i64 + step).clamp(0, rows.len() as i64 - 1),
                    None => 0,
                };
                if let Some(&pos) = rows.get(next as usize) {
                    let id = self.doc.project().tasks[pos].id;
                    self.selection.set_only(id);
                    self.view.scroll_to_row = Some(next as usize);
                }
            }
        }
        if consume(Modifiers::NONE, Key::Enter)
            && let Some(id) = self.selection.single()
        {
            self.start_editing_name(id);
        }
    }

    // ------------------------------------------------------------ panels

    fn menu_bar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button(tr("File"), |ui| {
                if ui.add(egui::Button::new(tr("New")).shortcut_text("Ctrl+N")).clicked() {
                    self.request(Pending::New, &ctx);
                }
                if ui.add(egui::Button::new(tr("Open…")).shortcut_text("Ctrl+O")).clicked() {
                    self.request(Pending::Open, &ctx);
                }
                if ui.button(tr("Open sample project")).clicked() {
                    self.request(Pending::OpenSample, &ctx);
                }
                ui.separator();
                if ui
                    .button(tr("Import…"))
                    .on_hover_text(tr("Markdown, MS Project XML, Excel or CSV"))
                    .clicked()
                {
                    self.request(Pending::Import, &ctx);
                }
                ui.menu_button(tr("Export"), |ui| {
                    for (format, label) in [
                        (gantt_io::Format::Markdown, tr("Markdown…")),
                        (gantt_io::Format::MsProjectXml, tr("Microsoft Project XML…")),
                        (gantt_io::Format::Excel, tr("Excel workbook…")),
                        (gantt_io::Format::Csv, tr("CSV…")),
                    ] {
                        if ui.button(label).clicked() {
                            ui.close();
                            self.export_dialog(format);
                        }
                    }
                    ui.separator();
                    for (kind, label) in [
                        (OutputKind::Pdf, tr("Chart as PDF…")),
                        (OutputKind::Png, tr("Chart as PNG image…")),
                        (OutputKind::Svg, tr("Chart as SVG image…")),
                    ] {
                        if ui.button(label).clicked() {
                            ui.close();
                            self.open_output(kind);
                        }
                    }
                });
                if ui
                    .add(egui::Button::new(tr("Print…")).shortcut_text("Ctrl+P"))
                    .clicked()
                {
                    ui.close();
                    self.open_output(OutputKind::Print);
                }
                ui.separator();
                if ui.add(egui::Button::new(tr("Save")).shortcut_text("Ctrl+S")).clicked() {
                    self.save();
                }
                if ui
                    .add(egui::Button::new(tr("Save as…")).shortcut_text("Ctrl+Shift+S"))
                    .clicked()
                {
                    self.save_as();
                }
                if let Some(command) = self.drive.menu(ui, true) {
                    self.drive_command(command, &ctx);
                }
                ui.separator();
                if ui.button(tr("Recover unsaved work…")).clicked() {
                    ui.close();
                    self.autosave.open_recovery();
                }
                if ui.button(tr("Options…")).clicked() {
                    ui.close();
                    self.autosave.open_options();
                }
                ui.separator();
                if ui.button(tr("Exit")).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button(tr("Edit"), |ui| {
                let undo = match self.doc.undo_label() {
                    Some(l) => format!("{} {l}", tr("Undo")),
                    None => tr("Undo").to_string(),
                };
                let redo = match self.doc.redo_label() {
                    Some(l) => format!("{} {l}", tr("Redo")),
                    None => tr("Redo").to_string(),
                };
                if ui
                    .add_enabled(self.doc.can_undo(), egui::Button::new(undo).shortcut_text("Ctrl+Z"))
                    .clicked()
                {
                    actions.push(Action::Undo);
                }
                if ui
                    .add_enabled(self.doc.can_redo(), egui::Button::new(redo).shortcut_text("Ctrl+Y"))
                    .clicked()
                {
                    actions.push(Action::Redo);
                }
                ui.separator();
                chart::task_context_menu(ui, !self.selection.tasks.is_empty(), actions);
            });
            ui.menu_button(tr("View"), |ui| {
                for (name, ppd) in ZOOM_PRESETS {
                    if ui.button(tr(name)).clicked() {
                        let f = ppd / self.view.px_per_day;
                        chart::zoom_at(&mut self.view, f, 400.0);
                        ui.close();
                    }
                }
                ui.separator();
                if ui
                    .add(egui::Button::new(tr("Zoom in")).shortcut_text("Ctrl++"))
                    .clicked()
                {
                    chart::zoom_at(&mut self.view, 1.5, 400.0);
                }
                if ui
                    .add(egui::Button::new(tr("Zoom out")).shortcut_text("Ctrl+-"))
                    .clicked()
                {
                    chart::zoom_at(&mut self.view, 1.0 / 1.5, 400.0);
                }
                if ui.button(tr("Go to today")).clicked() {
                    actions.push(Action::ScrollToToday);
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Expand all")).clicked() {
                    actions.push(Action::SetAllCollapsed(false));
                    ui.close();
                }
                if ui.button(tr("Collapse all")).clicked() {
                    actions.push(Action::SetAllCollapsed(true));
                    ui.close();
                }
                // Also puts the splitter back, since widening a column widens the grid.
                // The new widths are saved by `remember_layout`.
                let reset = egui::Button::new(tr("Reset column widths"));
                if ui.add_enabled(!self.view.has_default_widths(), reset).clicked() {
                    self.view.reset_widths();
                    ui.close();
                }
                ui.separator();
                ui.checkbox(&mut self.view.show_critical, tr("Critical path"));
                let mut show_baseline = self.view.baseline_slot.is_some();
                if ui.checkbox(&mut show_baseline, tr("Baseline")).changed() {
                    self.view.baseline_slot = show_baseline.then_some(0);
                }
                ui.checkbox(&mut self.show_details, tr("Task details"));
                ui.separator();
                ui.menu_button(tr("Theme"), |ui| {
                    if ui.button(tr("Follow system")).clicked() {
                        ui.ctx().set_theme(egui::ThemePreference::System);
                    }
                    if ui.button(tr("Light")).clicked() {
                        ui.ctx().set_theme(egui::ThemePreference::Light);
                    }
                    if ui.button(tr("Dark")).clicked() {
                        ui.ctx().set_theme(egui::ThemePreference::Dark);
                    }
                });
            });
            ui.menu_button(tr("Project"), |ui| {
                if ui.button(tr("Project information…")).clicked() {
                    self.dialogs.open_project_info(&self.doc);
                    ui.close();
                }
                if ui.button(tr("Working time…")).clicked() {
                    self.dialogs.open_calendar(&self.doc);
                    ui.close();
                }
                if ui.button(tr("Resources…")).clicked() {
                    self.dialogs.resources = true;
                    ui.close();
                }
                if ui.button(tr("Baselines…")).clicked() {
                    self.dialogs.baselines = true;
                    ui.close();
                }
            });
            ui.menu_button(tr("Help"), |ui| {
                if ui.button(tr("About Horizon Gantt")).clicked() {
                    self.dialogs.about = true;
                    ui.close();
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            let has_sel = !self.selection.tasks.is_empty();
            let mut b = |ui: &mut Ui, text: &str, tip: &str, enabled: bool, a: Action| {
                if ui
                    .add_enabled(enabled, egui::Button::new(text))
                    .on_hover_text(tip)
                    .clicked()
                {
                    actions.push(a);
                }
            };
            b(ui, "⟲", tr("Undo (Ctrl+Z)"), self.doc.can_undo(), Action::Undo);
            b(ui, "⟳", tr("Redo (Ctrl+Y)"), self.doc.can_redo(), Action::Redo);
            ui.separator();
            b(
                ui,
                &format!("+ {}", tr("Task")),
                tr("Insert task (Ins)"),
                true,
                Action::InsertTask,
            );
            b(
                ui,
                tr("Delete"),
                tr("Delete task (Del)"),
                has_sel,
                Action::DeleteSelected,
            );
            ui.separator();
            b(ui, "⇤", tr("Outdent (Alt+Shift+Left)"), has_sel, Action::Outdent);
            b(ui, "⇥", tr("Indent (Alt+Shift+Right)"), has_sel, Action::Indent);
            b(ui, "⬆", tr("Move up (Alt+Shift+Up)"), has_sel, Action::MoveUp);
            b(ui, "⬇", tr("Move down (Alt+Shift+Down)"), has_sel, Action::MoveDown);
            ui.separator();
            b(
                ui,
                tr("Link"),
                tr("Link selected tasks finish-to-start (Ctrl+F2)"),
                self.selection.tasks.len() >= 2,
                Action::LinkSelected,
            );
            b(
                ui,
                tr("Unlink"),
                tr("Remove links between selected tasks (Ctrl+Shift+F2)"),
                has_sel,
                Action::UnlinkSelected,
            );
            ui.separator();
            ui.label(tr("Zoom"));
            let current = ZOOM_PRESETS
                .iter()
                .min_by(|a, b| {
                    (a.1.ln() - self.view.px_per_day.ln())
                        .abs()
                        .total_cmp(&(b.1.ln() - self.view.px_per_day.ln()).abs())
                })
                .map_or("Days", |z| z.0);
            egui::ComboBox::from_id_salt("zoom")
                .selected_text(tr(current))
                .width(90.0)
                .show_ui(ui, |ui| {
                    for (name, ppd) in ZOOM_PRESETS {
                        if ui.selectable_label(current == name, tr(name)).clicked() {
                            let f = ppd / self.view.px_per_day;
                            chart::zoom_at(&mut self.view, f, 400.0);
                        }
                    }
                });
            b(
                ui,
                tr("Today"),
                tr("Scroll the timeline to today"),
                true,
                Action::ScrollToToday,
            );
            b(
                ui,
                tr("Go to task"),
                tr("Scroll to the selected task (Ctrl+Shift+F5)"),
                has_sel,
                Action::ScrollToSelection,
            );
            ui.separator();
            ui.toggle_value(&mut self.view.show_critical, tr("Critical path"));
            let mut show_baseline = self.view.baseline_slot.is_some();
            if ui.toggle_value(&mut show_baseline, tr("Baseline")).changed() {
                self.view.baseline_slot = show_baseline.then_some(0);
            }
        });
    }

    fn status_bar(&mut self, ui: &mut Ui, palette: Palette) {
        let sched = self.doc.schedule();
        let project = self.doc.project();
        ui.horizontal(|ui| {
            ui.label(format!("{} {}", project.tasks.len(), tr("tasks")));
            ui.separator();
            ui.label(format!(
                "{} {}  →  {} {}",
                tr("Start"),
                crate::util::format_date(sched.project_start),
                tr("Finish"),
                crate::util::format_date(sched.project_finish)
            ));
            for w in &sched.warnings {
                let text = match w {
                    ScheduleWarning::Cycle(ids) => {
                        format!("⚠ {} ({} {})", tr("Dependency loop"), ids.len(), tr("tasks"))
                    }
                    ScheduleWarning::DeadlineMissed(id) => {
                        let name = project.task(*id).map(|t| t.name.as_str()).unwrap_or("?");
                        format!("⚠ {}: {name}", tr("Deadline missed"))
                    }
                    ScheduleWarning::IgnoredLink(_) => format!("⚠ {}", tr("A link was ignored")),
                };
                ui.separator();
                ui.label(RichText::new(text).color(palette.warning));
            }
            let over = self.derived.loads.iter().filter(|l| l.overallocated).count();
            if over > 0 {
                ui.separator();
                ui.label(RichText::new(format!("⚠ {over} {}", tr("overallocated resource(s)"))).color(palette.warning));
            }
            if let Some(note) = self.drive.status() {
                ui.separator();
                ui.spinner();
                ui.label(RichText::new(note).color(palette.weak_text));
            }
            if let Some(t) = &self.autosave.last_snapshot {
                ui.separator();
                ui.label(RichText::new(format!("{} {t}", tr("Recovery copy saved"))).color(palette.weak_text))
                    .on_hover_text(tr(
                        "Unsaved changes are copied in the background so they survive a crash.",
                    ));
            }
            if let Some(s) = &self.status {
                let age = s.at.elapsed();
                if age < Duration::from_secs(8) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let rt = RichText::new(&s.text);
                        ui.label(if s.error {
                            rt.color(palette.warning)
                        } else {
                            rt.color(palette.weak_text)
                        });
                    });
                    ui.ctx().request_repaint_after(Duration::from_secs(1));
                }
            }
        });
    }

    fn unsaved_modal(&mut self, ctx: &Context) {
        let Some(pending) = self.pending else { return };
        let name = self.display_name();
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("unsaved-changes")).show(ctx, |ui| {
            ui.set_width(360.0);
            ui.heading(tr("Unsaved changes"));
            ui.label(format!("{} \"{name}\"?", tr("Do you want to save the changes to")));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Save")).clicked() {
                    choice = Some(0);
                }
                if ui.button(tr("Don't save")).clicked() {
                    choice = Some(1);
                }
                if ui.button(tr("Cancel")).clicked() {
                    choice = Some(2);
                }
            });
        });
        match choice {
            Some(0) => {
                if self.save() {
                    self.perform(pending, ctx);
                } else if let Some(SyncPrompt::ChangedOnDisk { then }) = &mut self.sync_prompt {
                    // Carry on once the clash is settled.
                    *then = Some(pending);
                    self.pending = None;
                }
            }
            Some(1) => self.perform(pending, ctx),
            Some(2) => self.pending = None,
            _ => {}
        }
    }

    /// Questions about a project file shared through a sync folder.
    fn sync_modal(&mut self, ctx: &Context) {
        let Some(prompt) = &self.sync_prompt else { return };
        let mut choice = None;
        egui::Modal::new(egui::Id::unique("sync-prompt")).show(ctx, |ui| {
            ui.set_width(440.0);
            match prompt {
                SyncPrompt::ChangedOnDisk { .. } => {
                    ui.heading(tr("File changed elsewhere"));
                    ui.label(format!(
                        "\"{}\" {}",
                        self.display_name(),
                        tr(
                            "has changed since you opened or last saved it: on another computer, by someone else, \
                            or by a sync service. Saving now would replace those changes."
                        )
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Save a copy…")).clicked() {
                            choice = Some(0);
                        }
                        if ui.button(tr("Overwrite")).clicked() {
                            choice = Some(1);
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            choice = Some(2);
                        }
                    });
                }
                SyncPrompt::OpenElsewhere { path, owner } => {
                    let file = path.file_name().unwrap_or_default().to_string_lossy();
                    ui.heading(tr("Project already open"));
                    let place = if owner.is_this_computer() {
                        tr("in another Horizon Gantt window on this computer").to_string()
                    } else {
                        format!("{} {} {} {}", tr("by"), owner.user, tr("on"), owner.host)
                    };
                    ui.label(format!(
                        "\"{file}\" {} {place} {} {}.",
                        tr("is open"),
                        tr("since"),
                        owner.since
                    ));
                    ui.label(tr(
                        "If you both make changes, one of you will lose them. If that app was closed \
                         without saving or the computer crashed, it is safe to open.",
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Open anyway")).clicked() {
                            choice = Some(0);
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            choice = Some(2);
                        }
                    });
                }
            }
        });
        let Some(choice) = choice else { return };
        let prompt = self.sync_prompt.take().expect("open");
        match (prompt, choice) {
            (SyncPrompt::ChangedOnDisk { then }, 0 | 1) => {
                let saved = if choice == 0 {
                    self.save_as()
                } else {
                    let path = self.path.clone().expect("a file to overwrite");
                    self.save_to(path)
                };
                if saved && let Some(p) = then {
                    self.perform(p, ctx);
                }
            }
            (SyncPrompt::OpenElsewhere { path, .. }, 0) => self.load_path(&path),
            _ => {}
        }
    }

    fn update_title(&mut self, ctx: &Context) {
        let title = format!(
            "{}{} — Horizon Gantt",
            self.display_name(),
            if self.doc.is_dirty() { " *" } else { "" }
        );
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

fn self_next_working(d: chrono::NaiveDate) -> chrono::NaiveDate {
    gantt_core::Calendar::standard().next_working(d)
}

impl eframe::App for HorizonApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) {
            if !self.allow_close && self.doc.is_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.pending = Some(Pending::Exit);
            } else if self.drive.is_uploading() {
                // Closing now would lose the upload: wait for it, then close.
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_after_upload = true;
            }
        }
        self.drive_events();
        if self.close_after_upload && !self.drive.is_uploading() && self.drive_conflict.is_none() {
            self.close_after_upload = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }

        if let Some(splash) = &mut self.splash {
            if !splash.show(ui) {
                return;
            }
            self.splash = None;
        }

        let mut actions = Vec::new();
        self.shortcuts(&ctx, &mut actions);
        if self.derived_dirty {
            self.derived = Derived::compute(&self.doc);
            self.derived_dirty = false;
        }
        let palette = Palette::for_visuals(ui.visuals());

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui, &mut actions));
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(2.0);
            self.toolbar(ui, &mut actions);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui, palette));
        // Menus and the toolbar above may have changed the document this frame.
        if self.derived_dirty {
            self.derived = Derived::compute(&self.doc);
            self.derived_dirty = false;
        }
        if self.show_details {
            egui::Panel::bottom("details")
                .resizable(true)
                .default_size(250.0)
                .size_range(120.0..=600.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add_space(4.0);
                        details::show(
                            ui,
                            &self.doc,
                            &self.derived,
                            self.selection.single(),
                            &mut self.details_tab,
                            palette,
                            &mut actions,
                        );
                    });
                });
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let cx = ChartCtx {
                doc: &self.doc,
                derived: &self.derived,
                selection: &self.selection,
                palette,
            };
            chart::show(ui, &cx, &mut self.view, &mut self.chart, &mut actions);
        });

        self.dialogs.show(&ctx, &self.doc, &self.derived, palette, &mut actions);
        if let Some(entry) = self.autosave.recovery_ui(&ctx, self.doc.is_dirty()) {
            self.recover(entry);
        }
        if let Some(e) = self.autosave.options_ui(&ctx) {
            self.error(e);
        }
        if let Some(dialog) = &mut self.output
            && let Some(message) = dialog.show(&ctx, &self.doc)
        {
            self.output = None;
            if !message.is_empty() {
                self.info(message);
            }
        }
        self.unsaved_modal(&ctx);
        self.sync_modal(&ctx);
        self.drive_conflict_modal(&ctx);
        if let Some(command) = self.drive.windows(&ctx) {
            self.drive_command(command, &ctx);
        }

        for a in actions {
            self.apply(a, &ctx);
        }
        match self.autosave.tick(&ctx, &self.doc, self.path.as_deref()) {
            Some(AutosaveEvent::SaveFile) => {
                self.save();
            }
            Some(AutosaveEvent::Error(e)) => self.error(e),
            None => {}
        }
        self.remember_layout(&ctx);
        self.update_title(&ctx);
    }

    fn on_exit(&mut self) {
        // Reached only after the user saved or chose "Don't save": nothing to recover.
        self.autosave.close();
        self.lock = None;
        self.drive.cancel_sign_in();
    }
}

fn entry_name(doc: &Document) -> String {
    doc.project().name.clone()
}
