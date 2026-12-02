//! Secondary windows: project information, working calendar, resource sheet,
//! baselines and about.

use chrono::NaiveDate;
use eframe::egui::{self, Context, Id, RichText, Window};
use gantt_core::model::{BASELINE_SLOTS, Resource};
use gantt_core::{Calendar, Document};

use crate::i18n::tr;
use crate::state::{Action, Derived};
use crate::theme::Palette;
use crate::util::{buffered_drag, buffered_text, date_picker, format_date, weekday_long};

#[derive(Default)]
pub struct Dialogs {
    pub project_info: Option<ProjectInfoDraft>,
    pub calendar: Option<CalendarDraft>,
    pub resources: bool,
    pub baselines: bool,
    pub about: bool,
    /// File name and warnings of the last import.
    pub import_report: Option<(String, Vec<String>)>,
    /// Loaded the first time the About box opens.
    logo: Option<egui::TextureHandle>,
}

pub struct ProjectInfoDraft {
    name: String,
    start: NaiveDate,
}

pub struct CalendarDraft {
    weekdays: [bool; 7],
    holidays: Vec<NaiveDate>,
    new_holiday: NaiveDate,
}

impl Dialogs {
    pub fn open_project_info(&mut self, doc: &Document) {
        let p = doc.project();
        self.project_info = Some(ProjectInfoDraft {
            name: p.name.clone(),
            start: p.start,
        });
    }

    pub fn open_calendar(&mut self, doc: &Document) {
        let c = &doc.project().calendar;
        self.calendar = Some(CalendarDraft {
            weekdays: c.working_weekdays(),
            holidays: c.holidays().to_vec(),
            new_holiday: doc.project().start,
        });
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        doc: &Document,
        derived: &Derived,
        palette: Palette,
        actions: &mut Vec<Action>,
    ) {
        self.project_info_window(ctx, actions);
        self.calendar_window(ctx, palette, actions);
        self.resources_window(ctx, doc, derived, palette, actions);
        self.baselines_window(ctx, doc, palette, actions);
        self.about_window(ctx);
        self.import_report_window(ctx, palette);
    }

    fn import_report_window(&mut self, ctx: &Context, palette: Palette) {
        let Some((name, warnings)) = &self.import_report else {
            return;
        };
        let mut open = true;
        let mut close = false;
        Window::new(tr("Import report"))
            .open(&mut open)
            .default_width(520.0)
            .show(ctx, |ui| {
                ui.label(format!(
                    "{name}: {} {}",
                    warnings.len(),
                    tr("items could not be imported exactly. The rest of the plan was imported.")
                ));
                ui.add_space(4.0);
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for w in warnings {
                        ui.label(RichText::new(format!("• {w}")).color(palette.warning));
                    }
                });
                ui.add_space(4.0);
                if ui.button(tr("OK")).clicked() {
                    close = true;
                }
            });
        if !open || close {
            self.import_report = None;
        }
    }

    fn project_info_window(&mut self, ctx: &Context, actions: &mut Vec<Action>) {
        let Some(draft) = self.project_info.as_mut() else {
            return;
        };
        let mut open = true;
        let mut close = false;
        Window::new(tr("Project information"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                egui::Grid::new("project-info")
                    .num_columns(2)
                    .spacing([10.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(tr("Name"));
                        ui.text_edit_singleline(&mut draft.name);
                        ui.end_row();
                        ui.label(tr("Start date"));
                        if let Some(d) = date_picker(ui, "project-start", draft.start) {
                            draft.start = d;
                        }
                        ui.end_row();
                    });
                ui.label(RichText::new(tr("Tasks without predecessors start on the project start date.")).small());
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(tr("OK")).clicked() {
                        actions.push(Action::SetProjectInfo {
                            name: draft.name.trim().to_string(),
                            start: draft.start,
                        });
                        close = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        close = true;
                    }
                });
            });
        if !open || close {
            self.project_info = None;
        }
    }

    fn calendar_window(&mut self, ctx: &Context, palette: Palette, actions: &mut Vec<Action>) {
        let Some(draft) = self.calendar.as_mut() else { return };
        let mut open = true;
        let mut close = false;
        Window::new(tr("Working time"))
            .open(&mut open)
            .collapsible(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.strong(tr("Working days"));
                ui.horizontal_wrapped(|ui| {
                    for (i, w) in draft.weekdays.iter_mut().enumerate() {
                        ui.checkbox(w, weekday_long(i));
                    }
                });
                ui.add_space(6.0);
                ui.strong(tr("Holidays and non-working days"));
                let mut remove = None;
                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                    if draft.holidays.is_empty() {
                        ui.label(RichText::new(tr("None")).color(palette.weak_text));
                    }
                    for (i, h) in draft.holidays.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(format!(
                                "{}  {}",
                                format_date(*h),
                                weekday_long(chrono::Datelike::weekday(h).num_days_from_monday() as usize)
                            ));
                            if ui.small_button(tr("Remove")).clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                });
                if let Some(i) = remove {
                    draft.holidays.remove(i);
                }
                ui.horizontal(|ui| {
                    if let Some(d) = date_picker(ui, "new-holiday", draft.new_holiday) {
                        draft.new_holiday = d;
                    }
                    if ui.button(tr("Add holiday")).clicked() && !draft.holidays.contains(&draft.new_holiday) {
                        draft.holidays.push(draft.new_holiday);
                        draft.holidays.sort_unstable();
                    }
                });
                ui.separator();
                let valid = draft.weekdays.iter().any(|w| *w);
                if !valid {
                    ui.label(RichText::new(tr("Choose at least one working day.")).color(palette.warning));
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(valid, egui::Button::new(tr("OK"))).clicked() {
                        if let Ok(cal) = Calendar::new(draft.weekdays, draft.holidays.iter().copied()) {
                            actions.push(Action::SetCalendar(cal));
                        }
                        close = true;
                    }
                    if ui.button(tr("Cancel")).clicked() {
                        close = true;
                    }
                });
            });
        if !open || close {
            self.calendar = None;
        }
    }

    fn resources_window(
        &mut self,
        ctx: &Context,
        doc: &Document,
        derived: &Derived,
        palette: Palette,
        actions: &mut Vec<Action>,
    ) {
        if !self.resources {
            return;
        }
        let project = doc.project();
        Window::new(tr("Resources"))
            .open(&mut self.resources)
            .default_width(560.0)
            .show(ctx, |ui| {
                egui::Grid::new("resource-sheet").num_columns(6).striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.strong(tr("Name"));
                    ui.strong(tr("Initials"));
                    ui.strong(tr("Max units"));
                    ui.strong(tr("Peak load"));
                    ui.strong(tr("Status"));
                    ui.label("");
                    ui.end_row();
                    for r in &project.resources {
                        let load = derived.loads.iter().find(|l| l.resource == r.id);
                        if let Some(name) = buffered_text(ui, Id::unique(("res-name", r.id.0)), &r.name, false, 160.0) {
                            actions.push(Action::UpdateResource(Resource { name, ..r.clone() }));
                        }
                        if let Some(initials) = buffered_text(ui, Id::unique(("res-ini", r.id.0)), &r.initials, false, 50.0) {
                            actions.push(Action::UpdateResource(Resource { initials, ..r.clone() }));
                        }
                        if let Some(max_units) = buffered_drag(ui, Id::unique(("res-max", r.id.0)), r.max_units, |d| {
                            d.range(1..=10_000).speed(1.0).suffix("%")
                        }) {
                            actions.push(Action::UpdateResource(Resource { max_units, ..r.clone() }));
                        }
                        ui.label(format!("{}%", load.map_or(0, |l| l.peak)));
                        if load.is_some_and(|l| l.overallocated) {
                            ui.label(RichText::new(tr("Overallocated")).color(palette.warning));
                        } else {
                            ui.label(RichText::new(tr("OK")).color(palette.weak_text));
                        }
                        if ui.small_button(tr("Delete")).clicked() {
                            actions.push(Action::RemoveResource(r.id));
                        }
                        ui.end_row();
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    let key = Id::unique("new-resource-name");
                    let mut name: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
                    let r = ui.add(egui::TextEdit::singleline(&mut name).hint_text(tr("New resource name")).desired_width(200.0));
                    let submit = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button(tr("Add resource")).clicked() || submit) && !name.trim().is_empty() {
                        actions.push(Action::AddResource(name.trim().to_string()));
                        name.clear();
                    }
                    ui.data_mut(|d| d.insert_temp(key, name));
                });
                ui.label(
                    RichText::new(tr("A resource is overallocated when its assignments add up to more than its max units on any day."))
                        .small()
                        .color(palette.weak_text),
                );
            });
    }

    fn baselines_window(&mut self, ctx: &Context, doc: &Document, palette: Palette, actions: &mut Vec<Action>) {
        if !self.baselines {
            return;
        }
        let project = doc.project();
        Window::new(tr("Baselines"))
            .open(&mut self.baselines)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(tr("A baseline is a snapshot of the planned dates. The chart draws Baseline as a thin grey bar under each task."))
                        .color(palette.weak_text),
                );
                ui.add_space(4.0);
                egui::Grid::new("baselines").num_columns(3).striped(true).spacing([10.0, 6.0]).show(ui, |ui| {
                    for slot in 0..BASELINE_SLOTS {
                        let name = if slot == 0 { tr("Baseline").to_string() } else { format!("{} {slot}", tr("Baseline")) };
                        ui.label(&name);
                        match project.baselines.get(&slot) {
                            Some(b) => {
                                ui.label(format!("{} {}", tr("Saved on"), format_date(b.saved_on)));
                                ui.horizontal(|ui| {
                                    if ui.small_button(tr("Update")).clicked() {
                                        actions.push(Action::SetBaseline(slot));
                                    }
                                    if ui.small_button(tr("Clear")).clicked() {
                                        actions.push(Action::ClearBaseline(slot));
                                    }
                                });
                            }
                            None => {
                                ui.label(RichText::new(tr("Not set")).color(palette.weak_text));
                                if ui.small_button(tr("Set")).clicked() {
                                    actions.push(Action::SetBaseline(slot));
                                }
                            }
                        }
                        ui.end_row();
                    }
                });
            });
    }

    fn about_window(&mut self, ctx: &Context) {
        if !self.about {
            return;
        }
        let logo = self.logo.get_or_insert_with(|| crate::logo::texture(ctx)).clone();
        Window::new(tr("About Horizon Gantt"))
            .open(&mut self.about)
            .min_width(380.0)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Image::new(&logo).fit_to_exact_size(egui::vec2(72.0, 72.0)));
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.add_space(6.0);
                        ui.heading("Horizon Gantt");
                        ui.label(format!("{} {}", tr("Version"), env!("CARGO_PKG_VERSION")));
                        ui.label(tr("A fast Gantt chart planner written in Rust."));
                    });
                });
            });
    }
}
