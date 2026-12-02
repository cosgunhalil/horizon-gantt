//! "Print / export chart" dialog: options, a live page preview, and PDF/PNG/SVG
//! export or printing.

use std::path::PathBuf;

use chrono::NaiveDate;
use eframe::egui::{self, ColorImage, ComboBox, Context, RichText, TextureHandle, TextureOptions};
use gantt_core::Document;
use gantt_render::output::{max_scale, pdf_bytes, png_bytes, rasterize};
use gantt_render::scene::{paginate, single_image};
use gantt_render::{ChartOptions, Labels, Page, PageSetup, Paper, PrintColumn};

use crate::chart::today;
use crate::i18n::tr;
use crate::util::{date_picker, month_short, weekday_short};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    Pdf,
    Png,
    Svg,
    Print,
}

impl OutputKind {
    fn title(self) -> &'static str {
        match self {
            OutputKind::Pdf => tr("Export chart as PDF"),
            OutputKind::Png => tr("Export chart as PNG image"),
            OutputKind::Svg => tr("Export chart as SVG image"),
            OutputKind::Print => tr("Print chart"),
        }
    }

    fn paged(self) -> bool {
        matches!(self, OutputKind::Pdf | OutputKind::Print)
    }
}

/// Timeline scales in points per day.
const TIMESCALES: [(&str, f64); 5] = [
    ("Days", 16.0),
    ("Weeks", 6.0),
    ("Months", 2.0),
    ("Quarters", 0.7),
    ("Years", 0.25),
];

#[derive(Debug, Clone, PartialEq)]
struct Settings {
    columns: [bool; 8],
    whole_project: bool,
    from: NaiveDate,
    to: NaiveDate,
    respect_collapsed: bool,
    show_critical: bool,
    show_baseline: bool,
    show_links: bool,
    show_today: bool,
    title: bool,
    paper: Paper,
    landscape: bool,
    fit_width: bool,
    timescale: usize,
    png_scale: f64,
}

pub struct OutputDialog {
    kind: OutputKind,
    s: Settings,
    page_index: usize,
    preview: Option<Preview>,
    error: Option<String>,
}

struct Preview {
    /// Settings and page the preview was made for.
    settings: Settings,
    page_index: usize,
    page_count: usize,
    /// Page size in points.
    page_size: (f64, f64),
    texture: TextureHandle,
}

fn labels() -> Labels {
    let s = |v: [&'static str; 8]| v.map(|x| tr(x).to_string());
    Labels {
        columns: s([
            "#",
            "Task name",
            "Duration",
            "Start",
            "Finish",
            "%",
            "Predecessors",
            "Resources",
        ]),
        months: std::array::from_fn(|i| month_short(i as u32 + 1).to_string()),
        weekdays: std::array::from_fn(|i| weekday_short(i as u32).to_string()),
        day_suffix: tr("d").to_string(),
        page: tr("Page").to_string(),
        of: tr("of").to_string(),
        printed: tr("Printed").to_string(),
    }
}

fn column_name(c: PrintColumn) -> &'static str {
    match c {
        PrintColumn::Id => tr("ID"),
        PrintColumn::Name => tr("Task name"),
        PrintColumn::Duration => tr("Duration"),
        PrintColumn::Start => tr("Start"),
        PrintColumn::Finish => tr("Finish"),
        PrintColumn::Percent => tr("% complete"),
        PrintColumn::Predecessors => tr("Predecessors"),
        PrintColumn::Resources => tr("Resources"),
    }
}

impl OutputDialog {
    /// `screen_px_per_day` picks a matching timescale; `baseline` mirrors the view toggle.
    pub fn new(kind: OutputKind, doc: &Document, screen_px_per_day: f64, show_critical: bool, baseline: bool) -> Self {
        let sched = doc.schedule();
        let timescale = TIMESCALES
            .iter()
            .enumerate()
            .min_by(|a, b| {
                let da = (a.1.1.ln() - (screen_px_per_day * 0.6).ln()).abs();
                let db = (b.1.1.ln() - (screen_px_per_day * 0.6).ln()).abs();
                da.total_cmp(&db)
            })
            .map_or(1, |(i, _)| i);
        Self {
            kind,
            s: Settings {
                columns: [true, true, true, true, true, false, false, false],
                whole_project: true,
                from: sched.project_start,
                to: sched.project_finish,
                respect_collapsed: true,
                show_critical,
                show_baseline: baseline,
                show_links: true,
                show_today: true,
                title: true,
                paper: Paper::A4,
                landscape: true,
                fit_width: true,
                timescale,
                png_scale: 2.0,
            },
            page_index: 0,
            preview: None,
            error: None,
        }
    }

    fn chart_options(&self) -> ChartOptions {
        let s = &self.s;
        ChartOptions {
            columns: PrintColumn::ALL
                .iter()
                .zip(s.columns)
                .filter(|(_, on)| *on)
                .map(|(c, _)| *c)
                .collect(),
            range: (!s.whole_project).then_some((s.from, s.to.max(s.from))),
            respect_collapsed: s.respect_collapsed,
            show_critical: s.show_critical,
            baseline_slot: s.show_baseline.then_some(0),
            show_links: s.show_links,
            today: s.show_today.then(today),
            title: s.title,
            labels: labels(),
        }
    }

    fn page_setup(&self, size_pt: Option<(f64, f64)>) -> PageSetup {
        let mut setup = PageSetup::paper(self.s.paper, self.s.landscape);
        if let Some((w, h)) = size_pt {
            // A printer's printable area already excludes the hardware margins.
            setup.width = w;
            setup.height = h;
            setup.margin = 12.0;
        }
        setup.fit_width = self.s.fit_width;
        setup.pt_per_day = TIMESCALES[self.s.timescale].1;
        setup
    }

    fn pages(&self, doc: &Document, size_pt: Option<(f64, f64)>) -> Vec<Page> {
        let opts = self.chart_options();
        if self.kind.paged() {
            paginate(doc, &opts, &self.page_setup(size_pt), today())
        } else {
            vec![single_image(doc, &opts, TIMESCALES[self.s.timescale].1)]
        }
    }

    /// Shows the dialog. Returns `Some(message)` once it should close (the message is
    /// empty when the user cancelled).
    pub fn show(&mut self, ctx: &Context, doc: &Document) -> Option<String> {
        let mut result = None;
        let mut close = false;
        let modal = egui::Modal::new(egui::Id::unique("chart-output")).show(ctx, |ui| {
            ui.set_width(980.0);
            ui.heading(self.kind.title());
            ui.add_space(6.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    self.settings_ui(ui);
                });
                ui.add_space(12.0);
                ui.vertical(|ui| self.preview_ui(ui, doc));
            });
            if let Some(e) = &self.error {
                ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            ui.horizontal(|ui| {
                let label = match self.kind {
                    OutputKind::Pdf => tr("Save PDF…"),
                    OutputKind::Png => tr("Save PNG…"),
                    OutputKind::Svg => tr("Save SVG…"),
                    OutputKind::Print => tr("Print…"),
                };
                if ui.button(RichText::new(label).strong()).clicked() {
                    match self.run(doc) {
                        Ok(Some(msg)) => result = Some(msg),
                        Ok(None) => {}
                        Err(e) => self.error = Some(e),
                    }
                }
                if ui.button(tr("Cancel")).clicked() {
                    close = true;
                }
            });
        });
        if modal.should_close() || close {
            result.get_or_insert_with(String::new);
        }
        result
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.s;
        ui.strong(tr("Columns"));
        ui.horizontal_wrapped(|ui| {
            for (i, c) in PrintColumn::ALL.iter().enumerate() {
                ui.checkbox(&mut s.columns[i], column_name(*c));
            }
        });
        ui.add_space(6.0);
        ui.strong(tr("Dates"));
        ui.radio_value(&mut s.whole_project, true, tr("Whole project"));
        ui.horizontal(|ui| {
            ui.radio_value(&mut s.whole_project, false, tr("From"));
            ui.add_enabled_ui(!s.whole_project, |ui| {
                if let Some(d) = date_picker(ui, "out-from", s.from) {
                    s.from = d;
                }
                ui.label(tr("to"));
                if let Some(d) = date_picker(ui, "out-to", s.to) {
                    s.to = d;
                }
            });
        });
        ui.add_space(6.0);
        ui.strong(tr("Show"));
        ui.checkbox(&mut s.title, tr("Title and dates"));
        ui.checkbox(&mut s.respect_collapsed, tr("Only rows that are expanded"));
        ui.checkbox(&mut s.show_critical, tr("Critical path"));
        ui.checkbox(&mut s.show_baseline, tr("Baseline"));
        ui.checkbox(&mut s.show_links, tr("Dependency links"));
        ui.checkbox(&mut s.show_today, tr("Today line"));
        ui.add_space(6.0);
        if self.kind.paged() {
            ui.strong(tr("Page"));
            if self.kind == OutputKind::Print {
                ui.label(RichText::new(tr("Printer, paper and orientation are chosen in the print dialog; the preview uses the paper below.")).small());
            }
            ui.horizontal(|ui| {
                ComboBox::from_id_salt("out-paper")
                    .selected_text(s.paper.name())
                    .width(80.0)
                    .show_ui(ui, |ui| {
                        for p in Paper::ALL {
                            ui.selectable_value(&mut s.paper, p, p.name());
                        }
                    });
                ui.radio_value(&mut s.landscape, true, tr("Landscape"));
                ui.radio_value(&mut s.landscape, false, tr("Portrait"));
            });
            ui.checkbox(&mut s.fit_width, tr("Fit the timeline to the page width"));
        }
        ui.add_enabled_ui(!(self.kind.paged() && s.fit_width), |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Timescale"));
                ComboBox::from_id_salt("out-scale")
                    .selected_text(tr(TIMESCALES[s.timescale].0))
                    .show_ui(ui, |ui| {
                        for (i, (name, _)) in TIMESCALES.iter().enumerate() {
                            ui.selectable_value(&mut s.timescale, i, tr(name));
                        }
                    });
            });
        });
        if self.kind == OutputKind::Png {
            ui.horizontal(|ui| {
                ui.label(tr("Resolution"));
                for (label, v) in [("1×", 1.0), ("2×", 2.0), ("3×", 3.0), ("4×", 4.0)] {
                    ui.radio_value(&mut s.png_scale, v, label);
                }
            });
        }
    }

    fn preview_ui(&mut self, ui: &mut egui::Ui, doc: &Document) {
        let stale = self
            .preview
            .as_ref()
            .is_none_or(|p| p.settings != self.s || p.page_index != self.page_index);
        if stale {
            let pages = self.pages(doc, None);
            self.page_index = self.page_index.min(pages.len().saturating_sub(1));
            let page = &pages[self.page_index];
            let scale = (620.0 / page.width).min(560.0 / page.height).min(max_scale(page));
            match rasterize(page, scale) {
                Ok(pm) => {
                    let img =
                        ColorImage::from_rgba_unmultiplied([pm.width() as usize, pm.height() as usize], pm.data());
                    let tex = ui
                        .ctx()
                        .load_texture("chart-output-preview", img, TextureOptions::LINEAR);
                    self.preview = Some(Preview {
                        settings: self.s.clone(),
                        page_index: self.page_index,
                        page_count: pages.len(),
                        page_size: (page.width, page.height),
                        texture: tex,
                    });
                    self.error = None;
                }
                Err(e) => self.error = Some(e.to_string()),
            }
        }
        if let Some(p) = &self.preview {
            let (idx, count, page_size) = (p.page_index, p.page_count, p.page_size);
            egui::Frame::new()
                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                .show(ui, |ui| {
                    ui.add(egui::Image::new((p.texture.id(), p.texture.resolution_vec2())))
                });
            ui.horizontal(|ui| {
                if self.kind.paged() {
                    if ui.add_enabled(idx > 0, egui::Button::new("◀")).clicked() {
                        self.page_index = idx - 1;
                    }
                    ui.label(format!("{} {} {} {count}", tr("Page"), idx + 1, tr("of")));
                    if ui.add_enabled(idx + 1 < count, egui::Button::new("▶")).clicked() {
                        self.page_index = idx + 1;
                    }
                } else if self.kind == OutputKind::Png {
                    let (w, h) = (page_size.0 * self.s.png_scale, page_size.1 * self.s.png_scale);
                    ui.label(format!("{} × {} px", w.round(), h.round()));
                }
            });
        }
    }

    /// Exports or prints. `Ok(None)` = user cancelled a file/print dialog.
    fn run(&self, doc: &Document) -> Result<Option<String>, String> {
        let name = doc.project().name.clone();
        let save = |ext: &str, filter: &str| -> Option<PathBuf> {
            let mut p = rfd::FileDialog::new()
                .add_filter(filter, &[ext])
                .set_file_name(format!("{name}.{ext}"))
                .save_file()?;
            if p.extension().is_none() {
                p.set_extension(ext);
            }
            Some(p)
        };
        let saved = |p: &PathBuf| format!("{} {}", tr("Exported"), p.display());
        match self.kind {
            OutputKind::Pdf => {
                let Some(path) = save("pdf", "PDF") else {
                    return Ok(None);
                };
                let bytes = pdf_bytes(&self.pages(doc, None), &name).map_err(|e| e.to_string())?;
                std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                Ok(Some(saved(&path)))
            }
            OutputKind::Png => {
                let Some(path) = save("png", "PNG") else {
                    return Ok(None);
                };
                let page = &self.pages(doc, None)[0];
                let bytes = png_bytes(page, self.s.png_scale).map_err(|e| e.to_string())?;
                std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
                Ok(Some(saved(&path)))
            }
            OutputKind::Svg => {
                let Some(path) = save("svg", "SVG") else {
                    return Ok(None);
                };
                std::fs::write(&path, &self.pages(doc, None)[0].svg).map_err(|e| e.to_string())?;
                Ok(Some(saved(&path)))
            }
            OutputKind::Print => self.print(doc, &name),
        }
    }

    #[cfg(windows)]
    fn print(&self, doc: &Document, name: &str) -> Result<Option<String>, String> {
        let Some(printer) = gantt_render::print::choose_printer().map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let pages = self.pages(doc, Some(printer.page_size_pt()));
        let n = pages.len();
        printer.print(&pages, name).map_err(|e| e.to_string())?;
        Ok(Some(format!("{} {n} {}", tr("Sent to the printer:"), tr("page(s)"))))
    }

    #[cfg(not(windows))]
    fn print(&self, _doc: &Document, _name: &str) -> Result<Option<String>, String> {
        Err(tr("Printing is only available on Windows; export a PDF instead.").to_string())
    }
}
