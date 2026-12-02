//! Task details panel: edit every field of the selected task.

use chrono::NaiveDate;
use eframe::egui::{self, ComboBox, Id, RichText, Ui};
use gantt_core::Document;
use gantt_core::model::{Constraint, LinkKind, ScheduleMode, TaskId};

use crate::i18n::tr;
use crate::state::{Action, Derived};
use crate::theme::Palette;
use crate::util::{buffered_drag, buffered_text, date_picker, format_date};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Predecessors,
    Successors,
    Resources,
    Notes,
}

pub fn link_kind_name(k: LinkKind) -> &'static str {
    match k {
        LinkKind::FinishToStart => tr("Finish-to-Start (FS)"),
        LinkKind::StartToStart => tr("Start-to-Start (SS)"),
        LinkKind::FinishToFinish => tr("Finish-to-Finish (FF)"),
        LinkKind::StartToFinish => tr("Start-to-Finish (SF)"),
    }
}

fn constraint_name(c: &Constraint) -> &'static str {
    match c {
        Constraint::AsSoonAsPossible => tr("As soon as possible"),
        Constraint::StartNoEarlierThan(_) => tr("Start no earlier than"),
        Constraint::StartNoLaterThan(_) => tr("Start no later than"),
        Constraint::FinishNoEarlierThan(_) => tr("Finish no earlier than"),
        Constraint::FinishNoLaterThan(_) => tr("Finish no later than"),
        Constraint::MustStartOn(_) => tr("Must start on"),
        Constraint::MustFinishOn(_) => tr("Must finish on"),
    }
}

fn all_constraints(d: NaiveDate) -> [Constraint; 7] {
    [
        Constraint::AsSoonAsPossible,
        Constraint::StartNoEarlierThan(d),
        Constraint::StartNoLaterThan(d),
        Constraint::FinishNoEarlierThan(d),
        Constraint::FinishNoLaterThan(d),
        Constraint::MustStartOn(d),
        Constraint::MustFinishOn(d),
    ]
}

fn with_date(c: Constraint, d: NaiveDate) -> Constraint {
    match c {
        Constraint::AsSoonAsPossible => c,
        Constraint::StartNoEarlierThan(_) => Constraint::StartNoEarlierThan(d),
        Constraint::StartNoLaterThan(_) => Constraint::StartNoLaterThan(d),
        Constraint::FinishNoEarlierThan(_) => Constraint::FinishNoEarlierThan(d),
        Constraint::FinishNoLaterThan(_) => Constraint::FinishNoLaterThan(d),
        Constraint::MustStartOn(_) => Constraint::MustStartOn(d),
        Constraint::MustFinishOn(_) => Constraint::MustFinishOn(d),
    }
}

/// Label for a task in pickers: "12 · Design review".
fn task_label(doc: &Document, id: TaskId) -> String {
    let p = doc.project();
    p.position(id)
        .map(|pos| format!("{} · {}", pos + 1, p.tasks[pos].name))
        .unwrap_or_default()
}

pub fn show(
    ui: &mut Ui,
    doc: &Document,
    derived: &Derived,
    selected: Option<TaskId>,
    tab: &mut Tab,
    palette: Palette,
    actions: &mut Vec<Action>,
) {
    // Safety net: never index with a row cache built for another task list.
    let fresh;
    let derived = if derived.matches(doc) {
        derived
    } else {
        fresh = Derived::compute(doc);
        &fresh
    };
    let project = doc.project();
    let Some((id, pos)) = selected.and_then(|id| project.position(id).map(|p| (id, p))) else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(tr("Select a task to see and edit its details.")).color(palette.weak_text));
        });
        return;
    };
    let task = &project.tasks[pos];
    let times = &doc.schedule().times[pos];
    let summary = project.is_summary(pos);
    let salt = |s: &str| Id::unique(("details", id.0, s.to_string()));

    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{} {}", tr("Task"), pos + 1)).strong());
        ui.label(RichText::new(format!("WBS {}", derived.wbs[pos])).color(palette.weak_text));
        if let Some(name) = buffered_text(ui, salt("name"), &task.name, false, 320.0) {
            actions.push(Action::Rename(id, name));
        }
        if summary {
            ui.label(RichText::new(tr("Summary task — dates roll up from its subtasks")).color(palette.weak_text));
        }
    });
    ui.add_space(4.0);

    ui.horizontal_top(|ui| {
        egui::Grid::new(("details-left", id.0))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label(tr("Mode"));
                ui.add_enabled_ui(!summary, |ui| {
                    let mut mode = task.mode;
                    ComboBox::from_id_salt(salt("mode"))
                        .selected_text(if mode == ScheduleMode::Auto {
                            tr("Auto scheduled")
                        } else {
                            tr("Manually scheduled")
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut mode, ScheduleMode::Auto, tr("Auto scheduled"));
                            ui.selectable_value(&mut mode, ScheduleMode::Manual, tr("Manually scheduled"));
                        });
                    if mode != task.mode {
                        actions.push(Action::SetMode(id, mode));
                    }
                });
                ui.end_row();

                ui.label(tr("Duration"));
                ui.add_enabled_ui(!summary, |ui| {
                    if let Some(v) = buffered_drag(ui, salt("dur"), task.duration, |d| {
                        d.range(0..=10_000).speed(0.1).suffix(format!(" {}", tr("days")))
                    }) {
                        actions.push(Action::SetDuration(id, v));
                    }
                });
                ui.end_row();

                ui.label(tr("% complete"));
                ui.add_enabled_ui(!summary, |ui| {
                    if let Some(v) = buffered_drag(ui, salt("pct"), u32::from(task.percent_complete), |d| {
                        d.range(0..=100).speed(0.5).suffix("%")
                    }) {
                        actions.push(Action::SetPercent(id, v.min(100) as u8));
                    }
                });
                ui.end_row();
            });

        ui.add_space(24.0);

        egui::Grid::new(("details-mid", id.0))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label(tr("Start"));
                ui.add_enabled_ui(!summary, |ui| {
                    if let Some(d) = date_picker(ui, &format!("start-{}", id.0), times.start) {
                        actions.push(Action::MoveTo(id, d));
                    }
                });
                ui.end_row();

                ui.label(tr("Finish"));
                ui.label(format_date(times.finish));
                ui.end_row();

                ui.label(tr("Constraint"));
                ui.horizontal(|ui| {
                    let mut c = task.constraint;
                    let date = c.date().unwrap_or(times.start);
                    ComboBox::from_id_salt(salt("constraint"))
                        .width(170.0)
                        .selected_text(constraint_name(&c))
                        .show_ui(ui, |ui| {
                            for option in all_constraints(date) {
                                if summary
                                    && !matches!(
                                        option,
                                        Constraint::AsSoonAsPossible | Constraint::StartNoEarlierThan(_)
                                    )
                                {
                                    continue;
                                }
                                let selected = std::mem::discriminant(&option) == std::mem::discriminant(&c);
                                if ui.selectable_label(selected, constraint_name(&option)).clicked() {
                                    c = option;
                                }
                            }
                        });
                    if let Some(d) = c.date()
                        && let Some(nd) = date_picker(ui, &format!("constraint-{}", id.0), d)
                    {
                        c = with_date(c, nd);
                    }
                    if c != task.constraint {
                        actions.push(Action::SetConstraint(id, c));
                    }
                });
                ui.end_row();

                ui.label(tr("Deadline"));
                ui.horizontal(|ui| {
                    let mut has = task.deadline.is_some();
                    if ui.checkbox(&mut has, "").changed() {
                        actions.push(Action::SetDeadline(id, has.then_some(times.finish)));
                    }
                    if let Some(dl) = task.deadline
                        && let Some(nd) = date_picker(ui, &format!("deadline-{}", id.0), dl)
                    {
                        actions.push(Action::SetDeadline(id, Some(nd)));
                    }
                });
                ui.end_row();
            });

        ui.add_space(24.0);

        egui::Grid::new(("details-right", id.0))
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label(tr("Total slack"));
                let slack = times.total_slack();
                let text = format!("{slack} {}", tr("days"));
                ui.label(if slack < 0 {
                    RichText::new(text).color(palette.warning)
                } else {
                    RichText::new(text)
                });
                ui.end_row();

                ui.label(tr("Critical"));
                ui.label(if times.critical {
                    RichText::new(tr("Yes")).color(palette.bar_critical)
                } else {
                    RichText::new(tr("No"))
                });
                ui.end_row();

                if let Some(e) = project.baselines.get(&0).and_then(|b| b.entries.get(&id)) {
                    let start_var = project.calendar.index(times.start) - project.calendar.index(e.start);
                    let finish_var = project.calendar.index(times.finish) - project.calendar.index(e.finish);
                    ui.label(tr("Baseline start"));
                    ui.label(format!("{}  ({start_var:+} {})", format_date(e.start), tr("days")));
                    ui.end_row();
                    ui.label(tr("Baseline finish"));
                    let t = format!("{}  ({finish_var:+} {})", format_date(e.finish), tr("days"));
                    ui.label(if finish_var > 0 {
                        RichText::new(t).color(palette.warning)
                    } else {
                        RichText::new(t)
                    });
                    ui.end_row();
                }
            });
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        for (t, label) in [
            (Tab::Predecessors, tr("Predecessors")),
            (Tab::Successors, tr("Successors")),
            (Tab::Resources, tr("Resources")),
            (Tab::Notes, tr("Notes")),
        ] {
            ui.selectable_value(tab, t, label);
        }
    });
    ui.separator();

    match tab {
        Tab::Predecessors => predecessors(ui, doc, id, actions),
        Tab::Successors => successors(ui, doc, id),
        Tab::Resources => resources(ui, doc, derived, id, summary, palette, actions),
        Tab::Notes => {
            if let Some(n) = buffered_text(ui, salt("notes"), &task.notes, true, ui.available_width() - 8.0) {
                actions.push(Action::SetNotes(id, n));
            }
        }
    }
}

fn predecessors(ui: &mut Ui, doc: &Document, id: TaskId, actions: &mut Vec<Action>) {
    let project = doc.project();
    egui::Grid::new(("preds", id.0))
        .num_columns(4)
        .striped(true)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            ui.strong(tr("Predecessor"));
            ui.strong(tr("Type"));
            ui.strong(tr("Lag"));
            ui.label("");
            ui.end_row();
            for l in project.links_into(id) {
                ui.label(task_label(doc, l.pred));
                let mut kind = l.kind;
                ComboBox::from_id_salt(("link-kind", l.id.0))
                    .width(170.0)
                    .selected_text(link_kind_name(kind))
                    .show_ui(ui, |ui| {
                        for k in LinkKind::ALL {
                            ui.selectable_value(&mut kind, k, link_kind_name(k));
                        }
                    });
                if kind != l.kind {
                    actions.push(Action::UpdateLink {
                        id: l.id,
                        kind,
                        lag: l.lag,
                    });
                }
                if let Some(lag) = buffered_drag(ui, Id::unique(("link-lag", l.id.0)), l.lag, |d| {
                    d.range(-1000..=1000).speed(0.1).suffix(format!(" {}", tr("days")))
                }) {
                    actions.push(Action::UpdateLink {
                        id: l.id,
                        kind: l.kind,
                        lag,
                    });
                }
                if ui.small_button(tr("Remove")).clicked() {
                    actions.push(Action::RemoveLink(l.id));
                }
                ui.end_row();
            }
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let key = Id::unique(("add-pred", id.0));
        let mut chosen: Option<TaskId> = ui.data(|d| d.get_temp(key)).flatten();
        ComboBox::from_id_salt(key)
            .width(260.0)
            .selected_text(
                chosen
                    .map(|c| task_label(doc, c))
                    .unwrap_or_else(|| tr("Choose a task…").to_string()),
            )
            .height(320.0)
            .show_ui(ui, |ui| {
                for t in &project.tasks {
                    if t.id != id && !project.links.iter().any(|l| l.pred == t.id && l.succ == id) {
                        ui.selectable_value(&mut chosen, Some(t.id), task_label(doc, t.id));
                    }
                }
            });
        ui.data_mut(|d| d.insert_temp(key, chosen));
        if ui
            .add_enabled(chosen.is_some(), egui::Button::new(tr("Add predecessor")))
            .clicked()
            && let Some(pred) = chosen
        {
            actions.push(Action::AddLink {
                pred,
                succ: id,
                kind: LinkKind::FinishToStart,
                lag: 0,
            });
            ui.data_mut(|d| d.insert_temp::<Option<TaskId>>(key, None));
        }
    });
}

fn successors(ui: &mut Ui, doc: &Document, id: TaskId) {
    egui::Grid::new(("succs", id.0))
        .num_columns(3)
        .striped(true)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            ui.strong(tr("Successor"));
            ui.strong(tr("Type"));
            ui.strong(tr("Lag"));
            ui.end_row();
            for l in doc.project().links_from(id) {
                ui.label(task_label(doc, l.succ));
                ui.label(link_kind_name(l.kind));
                ui.label(format!("{} {}", l.lag, tr("days")));
                ui.end_row();
            }
        });
}

fn resources(
    ui: &mut Ui,
    doc: &Document,
    derived: &Derived,
    id: TaskId,
    summary: bool,
    palette: Palette,
    actions: &mut Vec<Action>,
) {
    let project = doc.project();
    if summary {
        ui.label(RichText::new(tr("Assign resources to subtasks, not to summary tasks.")).color(palette.weak_text));
        return;
    }
    if project.resources.is_empty() {
        ui.label(RichText::new(tr("No resources yet. Add people in Project → Resources…")).color(palette.weak_text));
        return;
    }
    egui::Grid::new(("assign", id.0))
        .num_columns(3)
        .striped(true)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            ui.strong(tr("Resource"));
            ui.strong(tr("Units"));
            ui.label("");
            ui.end_row();
            for a in project.assignments_of(id) {
                let Some(r) = project.resource(a.resource) else {
                    continue;
                };
                let over = derived.loads.iter().any(|l| l.resource == r.id && l.overallocated);
                if over {
                    ui.label(RichText::new(format!("{}  ⚠ {}", r.name, tr("overallocated"))).color(palette.warning));
                } else {
                    ui.label(&r.name);
                }
                if let Some(units) = buffered_drag(ui, Id::unique(("units", id.0, r.id.0)), a.units, |d| {
                    d.range(1..=1000).speed(1.0).suffix("%")
                }) {
                    actions.push(Action::Assign {
                        task: id,
                        resource: r.id,
                        units,
                    });
                }
                if ui.small_button(tr("Remove")).clicked() {
                    actions.push(Action::Unassign {
                        task: id,
                        resource: r.id,
                    });
                }
                ui.end_row();
            }
        });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.label(tr("Assign:"));
        for r in &project.resources {
            if project.assignments_of(id).any(|a| a.resource == r.id) {
                continue;
            }
            if ui.button(format!("+ {}", r.name)).clicked() {
                actions.push(Action::Assign {
                    task: id,
                    resource: r.id,
                    units: 100,
                });
            }
        }
    });
}
