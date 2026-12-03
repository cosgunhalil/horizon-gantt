//! The Gantt chart: task grid on the left, timeline on the right, shared vertical
//! scrolling, a draggable splitter and custom scrollbars.
//!
//! Everything is painted directly and only the visible rows are drawn, so the cost
//! per frame depends on the window size, not the number of tasks.

use chrono::{Datelike, Months, NaiveDate, TimeDelta};
use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Id, LayerId, Order, Painter, Pos2, Rect, Sense, Shape, Stroke,
    StrokeKind, TextEdit, Ui, pos2, vec2,
};
use gantt_core::Document;
use gantt_core::model::{LinkKind, ScheduleMode, TaskId};

use crate::i18n::tr;
use crate::state::{Action, Column, Derived, MIN_COLUMN_WIDTH, MIN_GRID_WIDTH, Selection, ViewState};
use crate::theme::Palette;
use crate::util::{format_date, format_duration, month_long, month_short, weekday_short};

pub const HEADER_H: f32 = 44.0;
const SCROLLBAR: f32 = 12.0;
const SPLITTER: f32 = 5.0;
const INDENT: f32 = 16.0;
/// How long the pointer rests on a cut-off cell before its full text is shown.
const HOVER_TIP_DELAY: f64 = 2.0;
/// Pointer distance from a header column border that grabs it for resizing.
const BORDER_GRAB: f32 = 4.0;
/// The widest double-clicking a header border makes a column.
const MAX_FIT_WIDTH: f32 = 1200.0;
pub const MIN_PX_PER_DAY: f64 = 0.25;
pub const MAX_PX_PER_DAY: f64 = 120.0;

pub struct ColumnDef {
    pub column: Column,
    pub title: &'static str,
    pub right_align: bool,
}

/// The grid columns, in the order of `ViewState::column_widths`.
pub fn columns() -> [ColumnDef; 8] {
    let c = |column, title, right_align| ColumnDef {
        column,
        title,
        right_align,
    };
    [
        c(Column::Id, "#", true),
        c(Column::Name, tr("Task name"), false),
        c(Column::Duration, tr("Duration"), true),
        c(Column::Start, tr("Start"), false),
        c(Column::Finish, tr("Finish"), false),
        c(Column::Percent, "%", true),
        c(Column::Predecessors, tr("Predecessors"), false),
        c(Column::Resources, tr("Resources"), false),
    ]
}

/// Left edge and width of each grid column, as currently sized.
fn column_spans(lay: &Layout, view: &ViewState) -> [(f32, f32); 8] {
    let mut left = lay.grid.left();
    view.column_widths.map(|w| {
        let span = (left, w);
        left += w;
        span
    })
}

/// Origin of the timeline's world coordinates.
fn origin() -> NaiveDate {
    NaiveDate::from_ymd_opt(2000, 1, 3).expect("valid")
}

pub fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

#[derive(Debug, Clone)]
pub struct CellEdit {
    pub task: TaskId,
    pub column: Column,
    pub text: String,
    pub focus_requested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum BarZone {
    Body,
    ResizeStart,
    ResizeEnd,
    LinkHandle,
}

#[derive(Debug, Clone, Copy)]
enum Drag {
    /// `origin` is where the press started; `last` the latest pointer position
    /// (egui no longer reports the drag distance on the frame the button is released).
    Bar {
        task: TaskId,
        zone: BarZone,
        x0: f32,
        x1: f32,
        start: NaiveDate,
        origin: Pos2,
        last: Pos2,
    },
    Pan {
        scroll_x: f64,
        scroll_y: f32,
    },
    VScroll {
        scroll_y: f32,
    },
    HScroll {
        scroll_x: f64,
    },
    Splitter {
        width: f32,
    },
    /// Resizing grid column `index` by its right border.
    Column {
        index: usize,
        width: f32,
        grid_width: f32,
    },
    /// Reordering rows in the grid.
    Row {
        task: TaskId,
        last: Pos2,
    },
}

#[derive(Default)]
pub struct ChartState {
    pub editing: Option<CellEdit>,
    drag: Option<Drag>,
    hover: Option<Hover>,
}

/// The grid cell under the pointer and since when (`InputState::time`), for the full-text tooltip.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hover {
    task: TaskId,
    column: Column,
    since: f64,
}

/// Timeline coordinate mapping.
#[derive(Clone, Copy)]
struct Geo {
    left: f32,
    scroll_x: f64,
    ppd: f64,
}

impl Geo {
    fn world(&self, d: NaiveDate) -> f64 {
        (d - origin()).num_days() as f64 * self.ppd
    }

    fn x(&self, d: NaiveDate) -> f32 {
        self.left + (self.world(d) - self.scroll_x) as f32
    }

    fn date_at(&self, x: f32) -> NaiveDate {
        let days = ((f64::from(x - self.left) + self.scroll_x) / self.ppd).floor() as i64;
        origin() + TimeDelta::days(days)
    }
}

pub fn world_x(d: NaiveDate, ppd: f64) -> f64 {
    (d - origin()).num_days() as f64 * ppd
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

fn units_for(ppd: f64) -> (Unit, Unit) {
    if ppd >= 18.0 {
        (Unit::Week, Unit::Day)
    } else if ppd >= 5.0 {
        (Unit::Month, Unit::Week)
    } else if ppd >= 1.2 {
        (Unit::Quarter, Unit::Month)
    } else {
        (Unit::Year, Unit::Quarter)
    }
}

fn unit_floor(d: NaiveDate, u: Unit) -> NaiveDate {
    match u {
        Unit::Day => d,
        Unit::Week => d - TimeDelta::days(i64::from(d.weekday().num_days_from_monday())),
        Unit::Month => d.with_day(1).expect("day 1"),
        Unit::Quarter => NaiveDate::from_ymd_opt(d.year(), (d.month0() / 3) * 3 + 1, 1).expect("valid"),
        Unit::Year => NaiveDate::from_ymd_opt(d.year(), 1, 1).expect("valid"),
    }
}

fn unit_next(d: NaiveDate, u: Unit) -> NaiveDate {
    match u {
        Unit::Day => d + TimeDelta::days(1),
        Unit::Week => d + TimeDelta::days(7),
        Unit::Month => d + Months::new(1),
        Unit::Quarter => d + Months::new(3),
        Unit::Year => d + Months::new(12),
    }
}

fn unit_label(d: NaiveDate, u: Unit, width: f32, top: bool) -> String {
    match u {
        Unit::Day if width >= 34.0 => format!("{} {}", weekday_short(d.weekday().num_days_from_monday()), d.day()),
        Unit::Day if width >= 14.0 => d.day().to_string(),
        Unit::Day => String::new(),
        Unit::Week if top => format!(
            "{} {} · {} {} {}",
            tr("W"),
            d.iso_week().week(),
            d.day(),
            month_short(d.month()),
            d.year()
        ),
        Unit::Week if width >= 16.0 => d.day().to_string(),
        Unit::Week => String::new(),
        Unit::Month if top || width >= 90.0 => format!("{} {}", month_long(d.month()), d.year()),
        Unit::Month if width >= 26.0 => month_short(d.month()).to_string(),
        Unit::Month if width >= 9.0 => month_short(d.month())
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_default(),
        Unit::Month => String::new(),
        Unit::Quarter if top => format!("Q{} {}", d.month0() / 3 + 1, d.year()),
        Unit::Quarter if width >= 18.0 => format!("Q{}", d.month0() / 3 + 1),
        Unit::Quarter => String::new(),
        Unit::Year => d.year().to_string(),
    }
}

struct Layout {
    full: Rect,
    grid: Rect,
    grid_body: Rect,
    splitter: Rect,
    tl: Rect,
    tl_header: Rect,
    tl_body: Rect,
    vscroll: Rect,
    hscroll: Rect,
}

impl Layout {
    fn new(full: Rect, grid_width: f32) -> Self {
        let bottom = full.bottom() - SCROLLBAR;
        let body_top = full.top() + HEADER_H;
        let gw = grid_width.clamp(MIN_GRID_WIDTH, (full.width() - 160.0).max(MIN_GRID_WIDTH));
        let grid = Rect::from_min_max(full.min, pos2(full.left() + gw, bottom));
        let splitter = Rect::from_min_max(
            pos2(grid.right(), full.top()),
            pos2(grid.right() + SPLITTER, full.bottom()),
        );
        let tl = Rect::from_min_max(
            pos2(splitter.right(), full.top()),
            pos2(full.right() - SCROLLBAR, bottom),
        );
        Self {
            full,
            grid,
            grid_body: Rect::from_min_max(pos2(grid.left(), body_top), grid.max),
            splitter,
            tl,
            tl_header: Rect::from_min_max(tl.min, pos2(tl.right(), body_top)),
            tl_body: Rect::from_min_max(pos2(tl.left(), body_top), tl.max),
            vscroll: Rect::from_min_max(pos2(full.right() - SCROLLBAR, body_top), pos2(full.right(), bottom)),
            hscroll: Rect::from_min_max(pos2(tl.left(), bottom), pos2(tl.right(), full.bottom())),
        }
    }
}

pub struct ChartCtx<'a> {
    pub doc: &'a Document,
    pub derived: &'a Derived,
    pub selection: &'a Selection,
    pub palette: Palette,
}

/// Draws the chart and handles its interactions. Edits are pushed to `actions`.
pub fn show(ui: &mut Ui, cx: &ChartCtx<'_>, view: &mut ViewState, st: &mut ChartState, actions: &mut Vec<Action>) {
    // Safety net: never draw with a row cache built for another task list.
    let fresh;
    let checked;
    let cx = if cx.derived.matches(cx.doc) {
        cx
    } else {
        fresh = Derived::compute(cx.doc);
        checked = ChartCtx {
            doc: cx.doc,
            derived: &fresh,
            selection: cx.selection,
            palette: cx.palette,
        };
        &checked
    };
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let lay = Layout::new(full, view.grid_width);
    let row_h = view.row_height;
    let rows = cx.derived.visible.len() + 1; // + the "add a task" row
    let content_h = rows as f32 * row_h;
    let body_h = lay.grid_body.height();
    let max_scroll_y = (content_h - body_h).max(0.0);

    // ---- pending scroll requests ----
    if let Some(row) = view.scroll_to_row.take() {
        let top = row as f32 * row_h;
        if top < view.scroll_y {
            view.scroll_y = top;
        } else if top + row_h > view.scroll_y + body_h {
            view.scroll_y = top + row_h - body_h;
        }
    }
    if let Some(d) = view.scroll_to_date.take() {
        view.scroll_x = world_x(d, view.px_per_day) - f64::from(lay.tl.width()) * 0.15;
    }

    // ---- mouse wheel: scroll, Ctrl+wheel zooms the timeline at the pointer ----
    if ui.rect_contains_pointer(full) && st.editing.is_none() {
        let (delta, zoom, pointer) = ui.input(|i| (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos()));
        if zoom != 1.0 {
            let anchor = pointer
                .filter(|p| lay.tl.contains(*p))
                .map_or(lay.tl.center().x, |p| p.x);
            zoom_at(view, f64::from(zoom), f64::from(anchor - lay.tl.left()));
        } else {
            view.scroll_y -= delta.y;
            if pointer.is_some_and(|p| p.x >= lay.tl.left()) {
                view.scroll_x -= f64::from(delta.x);
            }
        }
    }
    view.scroll_y = view.scroll_y.clamp(0.0, max_scroll_y);

    let geo = Geo {
        left: lay.tl.left(),
        scroll_x: view.scroll_x,
        ppd: view.px_per_day,
    };
    let first_row = (view.scroll_y / row_h).floor() as usize;
    let last_row = (((view.scroll_y + body_h) / row_h).ceil() as usize).min(rows - 1);
    let painter = ui.painter_at(full);
    let pal = cx.palette;
    painter.rect_filled(full, 0.0, pal.grid_bg);

    draw_grid(&painter.with_clip_rect(lay.grid), cx, &lay, view, first_row, last_row);
    draw_timeline(
        ui,
        &painter.with_clip_rect(lay.tl),
        cx,
        &lay,
        view,
        geo,
        first_row,
        last_row,
        st,
    );

    // ---- splitter ----
    let split = ui.interact(lay.splitter, Id::unique("chart-splitter"), Sense::drag());
    if split.hovered() || split.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn);
    }
    if split.drag_started() {
        st.drag = Some(Drag::Splitter {
            width: lay.grid.width(),
        });
    }
    if let (Some(Drag::Splitter { width }), Some(d)) = (st.drag, split.total_drag_delta()) {
        view.grid_width = (width + d.x).max(MIN_GRID_WIDTH);
    }
    painter.rect_filled(lay.splitter, 0.0, pal.header_bg);
    painter.line_segment(
        [lay.splitter.center_top(), lay.splitter.center_bottom()],
        Stroke::new(1.0, pal.grid_line),
    );

    header_interaction(ui, cx, &lay, view, st);
    grid_interaction(ui, cx, &lay, view, st, actions);
    cell_tooltip(ui, cx, &lay, view, st);
    row_drag(ui, cx, &lay, view, st, actions);
    timeline_interaction(ui, cx, &lay, view, geo, st, actions);
    scrollbars(ui, &painter, cx, &lay, view, st, content_h, max_scroll_y);
    cell_editor(ui, cx, &lay, view, st, actions);

    if ui.input(|i| !i.pointer.any_down()) {
        st.drag = None;
    }
}

/// Zooms keeping the date under `anchor_px` (pixels from the timeline's left) fixed.
pub fn zoom_at(view: &mut ViewState, factor: f64, anchor_px: f64) {
    let new_ppd = (view.px_per_day * factor).clamp(MIN_PX_PER_DAY, MAX_PX_PER_DAY);
    let day = (view.scroll_x + anchor_px) / view.px_per_day;
    view.px_per_day = new_ppd;
    view.scroll_x = day * new_ppd - anchor_px;
}

// ===================================================================== grid

fn draw_grid(p: &Painter, cx: &ChartCtx<'_>, lay: &Layout, view: &ViewState, first: usize, last: usize) {
    let pal = cx.palette;
    let project = cx.doc.project();
    let font = FontId::proportional(13.0);
    let row_h = view.row_height;

    // header
    let header = Rect::from_min_max(lay.grid.min, pos2(lay.grid.right(), lay.grid_body.top()));
    p.rect_filled(header, 0.0, pal.header_bg);
    let spans = column_spans(lay, view);
    for (col, (left, width)) in columns().into_iter().zip(spans) {
        let r = Rect::from_min_size(pos2(left, header.top()), vec2(width, HEADER_H));
        let x = r.right();
        let cp = p.with_clip_rect(r.shrink2(vec2(1.0, 0.0)).intersect(lay.grid));
        cp.text(
            r.left_center() + vec2(6.0, 0.0),
            Align2::LEFT_CENTER,
            col.title,
            font.clone(),
            pal.header_text,
        );
        p.line_segment(
            [pos2(x, header.top()), pos2(x, lay.grid.bottom())],
            Stroke::new(1.0, pal.grid_line),
        );
    }
    p.line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0, pal.grid_line),
    );

    let body = p.with_clip_rect(lay.grid_body);
    for r in first..=last {
        let y = lay.grid_body.top() + r as f32 * row_h - view.scroll_y;
        let row_rect = Rect::from_min_size(pos2(lay.grid.left(), y), vec2(lay.grid.width(), row_h));
        let Some(&pos) = cx.derived.visible.get(r) else {
            body.text(
                pos2(lay.grid.left() + view.column_widths[0] + 8.0, row_rect.center().y),
                Align2::LEFT_CENTER,
                tr("Double-click to add a task"),
                font.clone(),
                pal.weak_text,
            );
            continue;
        };
        let task = &project.tasks[pos];
        let selected = cx.selection.contains(task.id);
        if selected {
            body.rect_filled(row_rect, 0.0, pal.row_selected);
        } else if r % 2 == 1 {
            body.rect_filled(row_rect, 0.0, pal.row_alt);
        }
        body.line_segment(
            [row_rect.left_bottom(), row_rect.right_bottom()],
            Stroke::new(1.0, pal.grid_line),
        );

        let summary = project.is_summary(pos);
        for (col, (left, width)) in columns().into_iter().zip(spans) {
            let cell = Rect::from_min_size(pos2(left, y), vec2(width, row_h));
            let cp = body.with_clip_rect(cell.shrink2(vec2(1.0, 0.0)).intersect(lay.grid_body));
            let mut color = pal.text;
            let text: String = match col.column {
                Column::Id => {
                    if cx.derived.overallocated.contains(&task.id) {
                        cp.text(
                            cell.left_center() + vec2(5.0, 0.0),
                            Align2::LEFT_CENTER,
                            "!",
                            font.clone(),
                            pal.warning,
                        );
                    }
                    color = pal.weak_text;
                    (pos + 1).to_string()
                }
                Column::Name => {
                    let indent = task.level as f32 * INDENT;
                    if summary {
                        draw_toggle(
                            &cp,
                            pos2(cell.left() + 6.0 + indent + 5.0, cell.center().y),
                            task.collapsed,
                            pal.text,
                        );
                    }
                    let tx = cell.left() + 6.0 + indent + INDENT;
                    let name_font = name_font(summary);
                    if task.mode == ScheduleMode::Manual && !summary {
                        // Pin marker for manually scheduled tasks.
                        let c = pos2(tx + 3.0, cell.center().y - 2.0);
                        cp.circle_filled(c, 3.0, pal.bar_manual);
                        cp.line_segment([c, c + vec2(0.0, 7.0)], Stroke::new(1.2, pal.bar_manual));
                        cp.text(
                            pos2(tx + 12.0, cell.center().y),
                            Align2::LEFT_CENTER,
                            &task.name,
                            name_font,
                            pal.text,
                        );
                    } else {
                        cp.text(
                            pos2(tx, cell.center().y),
                            Align2::LEFT_CENTER,
                            &task.name,
                            name_font,
                            pal.text,
                        );
                    }
                    continue;
                }
                column => cell_display(cx, pos, column),
            };
            if summary {
                color = if col.column == Column::Id {
                    pal.weak_text
                } else {
                    pal.text
                };
            }
            if col.right_align {
                cp.text(
                    cell.right_center() - vec2(6.0, 0.0),
                    Align2::RIGHT_CENTER,
                    text,
                    font.clone(),
                    color,
                );
            } else {
                cp.text(
                    cell.left_center() + vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    text,
                    font.clone(),
                    color,
                );
            }
        }
    }
}

fn draw_toggle(p: &Painter, c: Pos2, collapsed: bool, color: Color32) {
    let pts = if collapsed {
        vec![c + vec2(-3.0, -5.0), c + vec2(4.0, 0.0), c + vec2(-3.0, 5.0)]
    } else {
        vec![c + vec2(-5.0, -3.0), c + vec2(5.0, -3.0), c + vec2(0.0, 4.0)]
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn column_at(lay: &Layout, view: &ViewState, x: f32) -> Option<(Column, Rect)> {
    columns()
        .into_iter()
        .zip(column_spans(lay, view))
        .find(|(_, (left, width))| x >= *left && x < left + width)
        .map(|(col, (left, width))| (col.column, Rect::from_min_size(pos2(left, 0.0), vec2(width, 0.0))))
}

fn name_font(summary: bool) -> FontId {
    FontId::proportional(if summary { 13.5 } else { 13.0 })
}

/// The text a grid cell shows.
fn cell_display(cx: &ChartCtx<'_>, pos: usize, column: Column) -> String {
    let project = cx.doc.project();
    let task = &project.tasks[pos];
    let t = &cx.doc.schedule().times[pos];
    match column {
        Column::Id => (pos + 1).to_string(),
        Column::Name => task.name.clone(),
        Column::Duration => {
            if task.duration == 0 && !project.is_summary(pos) {
                tr("Milestone").to_string()
            } else {
                format_duration(task.duration)
            }
        }
        Column::Start => format_date(t.start),
        Column::Finish => format_date(t.finish),
        Column::Percent => format!("{}%", task.percent_complete),
        Column::Predecessors => cx.derived.pred_text[pos].clone(),
        Column::Resources => cx.derived.res_text[pos].clone(),
    }
}

/// A cell's text, its font, and the space before the text inside the cell
/// (in the Name column: the outline indent, the toggle and the manual-task pin).
fn cell_label(cx: &ChartCtx<'_>, pos: usize, column: Column) -> (String, FontId, f32) {
    let text = cell_display(cx, pos, column);
    if column != Column::Name {
        return (text, FontId::proportional(13.0), 6.0);
    }
    let project = cx.doc.project();
    let task = &project.tasks[pos];
    let summary = project.is_summary(pos);
    let pin = if task.mode == ScheduleMode::Manual && !summary {
        12.0
    } else {
        0.0
    };
    (
        text,
        name_font(summary),
        6.0 + task.level as f32 * INDENT + INDENT + pin,
    )
}

/// How far a cell's text reaches from the cell's left edge.
fn cell_text_extent(ui: &Ui, cx: &ChartCtx<'_>, pos: usize, column: Column) -> f32 {
    let (text, font, inset) = cell_label(cx, pos, column);
    inset + text_width(ui, text, font)
}

fn text_width(ui: &Ui, text: String, font: FontId) -> f32 {
    ui.painter().layout_no_wrap(text, font, Color32::WHITE).size().x
}

/// Sets a column's width and widens or narrows the grid by the same amount, so the
/// columns that were visible stay visible.
fn resize_column(view: &mut ViewState, index: usize, from_width: f32, from_grid_width: f32, to_width: f32) {
    let width = to_width.max(MIN_COLUMN_WIDTH);
    view.column_widths[index] = width;
    view.grid_width = (from_grid_width + width - from_width).max(MIN_GRID_WIDTH);
}

/// Drags the borders between the grid's column headers to resize the columns; a
/// double-click on a border fits the column to its widest text.
fn header_interaction(ui: &mut Ui, cx: &ChartCtx<'_>, lay: &Layout, view: &mut ViewState, st: &mut ChartState) {
    let header = Rect::from_min_max(lay.grid.min, pos2(lay.grid.right(), lay.grid_body.top()));
    let resp = ui.interact(header, Id::unique("chart-grid-header"), Sense::click_and_drag());
    let spans = column_spans(lay, view);
    let border_at = |x: f32| {
        spans
            .iter()
            .enumerate()
            .map(|(i, (left, width))| (i, (left + width - x).abs()))
            .filter(|(_, d)| *d <= BORDER_GRAB)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let on_border = resp.hover_pos().and_then(|p| border_at(p.x)).is_some();
    if on_border || matches!(st.drag, Some(Drag::Column { .. })) {
        ui.ctx().set_cursor_icon(CursorIcon::ResizeColumn);
    }
    if resp.drag_started()
        && let Some(index) = ui.input(|i| i.pointer.press_origin()).and_then(|p| border_at(p.x))
    {
        st.drag = Some(Drag::Column {
            index,
            width: view.column_widths[index],
            grid_width: lay.grid.width(),
        });
    }
    if let (
        Some(Drag::Column {
            index,
            width,
            grid_width,
        }),
        Some(d),
    ) = (st.drag, resp.total_drag_delta())
    {
        resize_column(view, index, width, grid_width, width + d.x);
    }
    if resp.double_clicked()
        && let Some(index) = resp.interact_pointer_pos().and_then(|p| border_at(p.x))
    {
        let col = &columns()[index];
        let title = 6.0 + text_width(ui, col.title.to_string(), FontId::proportional(13.0));
        let widest = cx
            .derived
            .visible
            .iter()
            .map(|&pos| cell_text_extent(ui, cx, pos, col.column))
            .fold(title, f32::max);
        let fit = (widest + 8.0).min(MAX_FIT_WIDTH);
        resize_column(view, index, view.column_widths[index], lay.grid.width(), fit);
    }
}

/// When the pointer has rested on a grid cell whose text is cut off for
/// `HOVER_TIP_DELAY` seconds, shows the cell's full text next to it.
fn cell_tooltip(ui: &Ui, cx: &ChartCtx<'_>, lay: &Layout, view: &ViewState, st: &mut ChartState) {
    let (pointer, pressed, now) = ui.input(|i| (i.pointer.hover_pos(), i.pointer.any_down(), i.time));
    let idle = !pressed && st.drag.is_none() && st.editing.is_none();
    let target = pointer
        .filter(|_| idle && ui.rect_contains_pointer(lay.grid_body))
        .and_then(|p| {
            let row = ((p.y - lay.grid_body.top() + view.scroll_y) / view.row_height).floor();
            let pos = *cx.derived.visible.get(row.max(0.0) as usize)?;
            let (column, rect) = column_at(lay, view, p.x)?;
            let visible = rect.right().min(lay.grid.right()) - rect.left();
            Some((p, pos, column, visible))
        });
    let Some((p, pos, column, visible)) = target else {
        st.hover = None;
        return;
    };
    let task = cx.doc.project().tasks[pos].id;
    let since = match st.hover {
        Some(h) if h.task == task && h.column == column => h.since,
        _ => now,
    };
    st.hover = Some(Hover { task, column, since });
    if cell_text_extent(ui, cx, pos, column) <= visible - 1.0 {
        return;
    }
    let waited = now - since;
    if waited >= HOVER_TIP_DELAY {
        tooltip_text(ui, p, &cell_display(cx, pos, column));
    } else {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(HOVER_TIP_DELAY - waited));
    }
}

fn cell_text(cx: &ChartCtx<'_>, pos: usize, column: Column) -> String {
    let task = &cx.doc.project().tasks[pos];
    match column {
        Column::Name => task.name.clone(),
        Column::Duration => task.duration.to_string(),
        Column::Start => format_date(cx.doc.schedule().times[pos].start),
        Column::Percent => task.percent_complete.to_string(),
        Column::Predecessors => cx.derived.pred_text[pos].clone(),
        _ => String::new(),
    }
}

fn grid_interaction(
    ui: &mut Ui,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &ViewState,
    st: &mut ChartState,
    actions: &mut Vec<Action>,
) {
    let resp = ui.interact(lay.grid_body, Id::unique("chart-grid"), Sense::click_and_drag());
    let row_at = |y: f32| ((y - lay.grid_body.top() + view.scroll_y) / view.row_height).floor() as usize;
    let mods = ui.input(|i| i.modifiers);
    if let Some(pos) = resp.interact_pointer_pos() {
        let r = row_at(pos.y);
        match cx.derived.visible.get(r) {
            Some(&task_pos) => {
                let task = &cx.doc.project().tasks[task_pos];
                let summary = cx.doc.project().is_summary(task_pos);
                let toggle_x = lay.grid.left() + view.column_widths[0] + 6.0 + task.level as f32 * INDENT;
                let on_toggle = summary && pos.x >= toggle_x && pos.x < toggle_x + INDENT;
                if resp.clicked() {
                    if on_toggle {
                        actions.push(Action::ToggleCollapse(task.id));
                    } else {
                        actions.push(Action::Select {
                            task: task.id,
                            ctrl: mods.command,
                            shift: mods.shift,
                        });
                    }
                }
                if resp.drag_started() && !on_toggle {
                    st.drag = Some(Drag::Row {
                        task: task.id,
                        last: pos,
                    });
                    if !cx.selection.contains(task.id) {
                        actions.push(Action::SelectOnly(task.id));
                    }
                }
                if resp.secondary_clicked() && !cx.selection.contains(task.id) {
                    actions.push(Action::SelectOnly(task.id));
                }
                if resp.double_clicked()
                    && !on_toggle
                    && let Some((column, _)) = column_at(lay, view, pos.x)
                {
                    let calc = summary && matches!(column, Column::Duration | Column::Start | Column::Percent);
                    if column.editable() && !calc {
                        st.editing = Some(CellEdit {
                            task: task.id,
                            column,
                            text: cell_text(cx, task_pos, column),
                            focus_requested: true,
                        });
                    }
                }
            }
            None if r == cx.derived.visible.len() && resp.double_clicked() => {
                actions.push(Action::InsertTaskAt(cx.doc.project().tasks.len()));
            }
            None => {}
        }
    }
    resp.context_menu(|ui| task_context_menu(ui, !cx.selection.tasks.is_empty(), actions));
}

/// The right-click menu shared by the grid and the timeline.
pub fn task_context_menu(ui: &mut Ui, has_selection: bool, actions: &mut Vec<Action>) {
    let mut item = |ui: &mut Ui, label: &str, shortcut: &str, enabled: bool, action: Action| {
        let button = egui::Button::new(label).shortcut_text(shortcut);
        if ui.add_enabled(enabled, button).clicked() {
            actions.push(action);
            ui.close();
        }
    };
    item(ui, tr("Insert task"), "Ins", true, Action::InsertTask);
    item(ui, tr("Delete task"), "Del", has_selection, Action::DeleteSelected);
    ui.separator();
    item(ui, tr("Indent"), "Alt+Shift+→", has_selection, Action::Indent);
    item(ui, tr("Outdent"), "Alt+Shift+←", has_selection, Action::Outdent);
    item(ui, tr("Move up"), "Alt+Shift+↑", has_selection, Action::MoveUp);
    item(ui, tr("Move down"), "Alt+Shift+↓", has_selection, Action::MoveDown);
    ui.separator();
    item(ui, tr("Link tasks"), "Ctrl+F2", has_selection, Action::LinkSelected);
    item(
        ui,
        tr("Unlink tasks"),
        "Ctrl+Shift+F2",
        has_selection,
        Action::UnlinkSelected,
    );
    ui.separator();
    item(
        ui,
        tr("Scroll to task"),
        "Ctrl+Shift+F5",
        has_selection,
        Action::ScrollToSelection,
    );
}

fn cell_editor(
    ui: &mut Ui,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &ViewState,
    st: &mut ChartState,
    actions: &mut Vec<Action>,
) {
    let Some(edit) = st.editing.as_mut() else { return };
    let project = cx.doc.project();
    let Some(pos) = project.position(edit.task) else {
        st.editing = None;
        return;
    };
    let Some(row) = cx.derived.row_of_pos[pos] else {
        st.editing = None;
        return;
    };
    let y = lay.grid_body.top() + row as f32 * view.row_height - view.scroll_y;
    let Some((_, (left, width))) = columns()
        .into_iter()
        .zip(column_spans(lay, view))
        .find(|(col, _)| col.column == edit.column)
    else {
        return;
    };
    let mut rect = Rect::from_min_size(pos2(left, y), vec2(width, view.row_height)).shrink(1.0);
    if edit.column == Column::Name {
        let indent = 6.0 + project.tasks[pos].level as f32 * INDENT + INDENT - 4.0;
        rect.min.x += indent;
        rect.max.x = rect.max.x.max(rect.min.x + 160.0);
    }
    if !lay.grid_body.contains_rect(rect.shrink(2.0)) && !lay.grid_body.intersects(rect) {
        st.editing = None;
        return;
    }
    let r = ui.put(rect, TextEdit::singleline(&mut edit.text).margin(vec2(4.0, 3.0)));
    if edit.focus_requested {
        r.request_focus();
        edit.focus_requested = false;
    } else if !r.has_focus() {
        let cancelled = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let edit = st.editing.take().expect("editing");
        if !cancelled {
            actions.push(Action::CommitCell {
                task: edit.task,
                column: edit.column,
                text: edit.text,
            });
        }
    }
}

// ===================================================================== timeline

struct BarGeo {
    x0: f32,
    x1: f32,
    yc: f32,
    h: f32,
    milestone: bool,
    summary: bool,
}

fn bar_geo(cx: &ChartCtx<'_>, geo: Geo, pos: usize, row_top: f32, row_h: f32, baseline: bool) -> BarGeo {
    let t = &cx.doc.schedule().times[pos];
    let project = cx.doc.project();
    let summary = project.is_summary(pos);
    let milestone = !summary && project.tasks[pos].duration == 0;
    let h = (row_h * 0.5).round();
    let yc = row_top + row_h / 2.0 - if baseline { 3.0 } else { 0.0 };
    let x0 = geo.x(t.start);
    let x1 = if milestone {
        x0
    } else {
        geo.x(t.finish + TimeDelta::days(1))
    };
    BarGeo {
        x0,
        x1,
        yc,
        h,
        milestone,
        summary,
    }
}

impl BarGeo {
    fn rect(&self) -> Rect {
        if self.milestone {
            Rect::from_center_size(pos2(self.x0, self.yc), vec2(self.h + 4.0, self.h + 4.0))
        } else {
            Rect::from_min_max(
                pos2(self.x0, self.yc - self.h / 2.0),
                pos2(self.x1.max(self.x0 + 2.0), self.yc + self.h / 2.0),
            )
        }
    }

    fn handle(&self) -> Pos2 {
        pos2(self.rect().right() + 9.0, self.yc)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_timeline(
    ui: &Ui,
    p: &Painter,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &ViewState,
    geo: Geo,
    first: usize,
    last: usize,
    st: &ChartState,
) {
    let pal = cx.palette;
    let project = cx.doc.project();
    let sched = cx.doc.schedule();
    let row_h = view.row_height;
    let font = FontId::proportional(12.0);
    let (top_u, bottom_u) = units_for(view.px_per_day);
    let first_date = geo.date_at(lay.tl.left()) - TimeDelta::days(1);
    let last_date = geo.date_at(lay.tl.right()) + TimeDelta::days(1);

    // non-working days
    let body = p.with_clip_rect(lay.tl_body);
    if view.px_per_day >= 4.0 {
        let mut d = first_date;
        while d <= last_date {
            if !project.calendar.is_working(d) {
                let r = Rect::from_min_max(
                    pos2(geo.x(d), lay.tl_body.top()),
                    pos2(geo.x(d + TimeDelta::days(1)), lay.tl_body.bottom()),
                );
                body.rect_filled(r, 0.0, pal.nonworking);
            }
            d += TimeDelta::days(1);
        }
    }

    // header (two tiers) and vertical grid lines
    p.rect_filled(lay.tl_header, 0.0, pal.header_bg);
    let mid = lay.tl_header.top() + HEADER_H / 2.0;
    for (unit, y0, y1, top) in [
        (top_u, lay.tl_header.top(), mid, true),
        (bottom_u, mid, lay.tl_header.bottom(), false),
    ] {
        let mut d = unit_floor(first_date, unit);
        while geo.x(d) < lay.tl.right() {
            let nd = unit_next(d, unit);
            let (xa, xb) = (geo.x(d), geo.x(nd));
            p.line_segment([pos2(xa, y0), pos2(xa, y1)], Stroke::new(1.0, pal.grid_line));
            if !top && xb - xa >= 6.0 {
                body.line_segment(
                    [pos2(xa, lay.tl_body.top()), pos2(xa, lay.tl_body.bottom())],
                    Stroke::new(1.0, pal.grid_line.gamma_multiply(0.6)),
                );
            }
            let label = unit_label(d, unit, xb - xa, top);
            if !label.is_empty() {
                let lx = xa.max(lay.tl.left()) + 4.0;
                if xb - lx > 12.0 {
                    let cell = Rect::from_min_max(pos2(xa, y0), pos2(xb, y1));
                    p.with_clip_rect(cell.intersect(lay.tl)).text(
                        pos2(lx, (y0 + y1) / 2.0),
                        Align2::LEFT_CENTER,
                        label,
                        font.clone(),
                        pal.header_text,
                    );
                }
            }
            d = nd;
        }
    }
    p.line_segment(
        [pos2(lay.tl.left(), mid), pos2(lay.tl.right(), mid)],
        Stroke::new(1.0, pal.grid_line),
    );
    p.line_segment(
        [lay.tl_header.left_bottom(), lay.tl_header.right_bottom()],
        Stroke::new(1.0, pal.grid_line),
    );

    // selected rows
    let row_top = |r: usize| lay.tl_body.top() + r as f32 * row_h - view.scroll_y;
    for r in first..=last {
        if let Some(&pos) = cx.derived.visible.get(r)
            && cx.selection.contains(project.tasks[pos].id)
        {
            let rr = Rect::from_min_size(pos2(lay.tl.left(), row_top(r)), vec2(lay.tl.width(), row_h));
            body.rect_filled(rr, 0.0, pal.row_selected.gamma_multiply(0.55));
        }
    }

    // today
    let tx = geo.x(today());
    body.line_segment(
        [pos2(tx, lay.tl_body.top()), pos2(tx, lay.tl_body.bottom())],
        Stroke::new(1.5, pal.today),
    );

    let baseline = view.baseline_slot.and_then(|s| project.baselines.get(&s));

    // dependency links (drawn under the bars)
    for l in &project.links {
        let (Some(a), Some(b)) = (project.position(l.pred), project.position(l.succ)) else {
            continue;
        };
        let (Some(ra), Some(rb)) = (cx.derived.row_of_pos[a], cx.derived.row_of_pos[b]) else {
            continue;
        };
        if (ra < first && rb < first) || (ra > last && rb > last) {
            continue;
        }
        let ga = bar_geo(cx, geo, a, row_top(ra), row_h, baseline.is_some());
        let gb = bar_geo(cx, geo, b, row_top(rb), row_h, baseline.is_some());
        let from_finish = matches!(l.kind, LinkKind::FinishToStart | LinkKind::FinishToFinish);
        let to_start = matches!(l.kind, LinkKind::FinishToStart | LinkKind::StartToStart);
        let start = pos2(
            if from_finish {
                ga.rect().right()
            } else {
                ga.rect().left()
            },
            ga.yc,
        );
        let end = pos2(if to_start { gb.rect().left() } else { gb.rect().right() }, gb.yc);
        let critical = view.show_critical && sched.times[a].critical && sched.times[b].critical;
        let color = if critical { pal.link_critical } else { pal.link };
        draw_link(&body, start, end, from_finish, to_start, ra < rb, row_h, color);
    }

    // bars
    let hovered_bar = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| lay.tl_body.contains(*p))
        .and_then(|p| hit_bar(cx, lay, view, geo, p).map(|(pos, _)| pos));
    for r in first..=last {
        let Some(&pos) = cx.derived.visible.get(r) else {
            continue;
        };
        let task = &project.tasks[pos];
        let t = &sched.times[pos];
        let g = bar_geo(cx, geo, pos, row_top(r), row_h, baseline.is_some());
        let critical = view.show_critical && t.critical;

        if let Some(e) = baseline.and_then(|b| b.entries.get(&task.id)) {
            let bx0 = geo.x(e.start);
            let bx1 = if e.duration == 0 {
                bx0 + 2.0
            } else {
                geo.x(e.finish + TimeDelta::days(1))
            };
            let by = g.yc + g.h / 2.0 + 2.0;
            body.rect_filled(
                Rect::from_min_max(pos2(bx0, by), pos2(bx1.max(bx0 + 2.0), by + 4.0)),
                1.0,
                pal.baseline,
            );
        }

        if g.summary {
            let top = g.yc - g.h / 2.0 + 1.0;
            let bar = Rect::from_min_max(pos2(g.x0, top), pos2(g.x1, top + 6.0));
            body.rect_filled(bar, 0.0, pal.summary);
            if task.percent_complete > 0 {
                let pw = (g.x1 - g.x0) * f32::from(task.percent_complete) / 100.0;
                body.rect_filled(
                    Rect::from_min_max(bar.min, pos2(g.x0 + pw, bar.max.y - 3.0)),
                    0.0,
                    pal.bar,
                );
            }
            for x in [g.x0, g.x1] {
                let dir = if x == g.x0 { 1.0 } else { -1.0 };
                body.add(Shape::convex_polygon(
                    vec![pos2(x, top), pos2(x + 6.0 * dir, top + 6.0), pos2(x, top + 11.0)],
                    pal.summary,
                    Stroke::NONE,
                ));
            }
            if g.x1 - g.x0 > 0.0 {
                body.text(
                    pos2(g.x1 + 10.0, g.yc),
                    Align2::LEFT_CENTER,
                    &task.name,
                    font.clone(),
                    pal.weak_text,
                );
            }
        } else if g.milestone {
            let c = pos2(g.x0, g.yc);
            let s = g.h / 2.0 + 2.0;
            let color = if critical { pal.bar_critical } else { pal.milestone };
            body.add(Shape::convex_polygon(
                vec![c + vec2(0.0, -s), c + vec2(s, 0.0), c + vec2(0.0, s), c + vec2(-s, 0.0)],
                color,
                Stroke::NONE,
            ));
            let label = format!("{}  {}", task.name, format_date(t.start));
            body.text(
                pos2(g.x0 + s + 6.0, g.yc),
                Align2::LEFT_CENTER,
                label,
                font.clone(),
                pal.weak_text,
            );
        } else {
            let rect = g.rect();
            let (fill, prog) = if critical {
                (pal.bar_critical, pal.bar_critical_progress)
            } else if task.mode == ScheduleMode::Manual {
                (pal.bar_manual, pal.bar_progress)
            } else {
                (pal.bar, pal.bar_progress)
            };
            body.rect_filled(rect, 3.0, fill);
            if task.percent_complete > 0 {
                let pw = rect.width() * f32::from(task.percent_complete) / 100.0;
                let pr = Rect::from_min_max(rect.min, pos2(rect.left() + pw, rect.max.y));
                body.rect_filled(
                    Rect::from_min_max(
                        pr.min + vec2(0.0, rect.height() * 0.3),
                        pr.max - vec2(0.0, rect.height() * 0.3),
                    ),
                    1.0,
                    prog,
                );
            }
            if task.mode == ScheduleMode::Manual {
                body.rect_stroke(rect, 3.0, Stroke::new(1.0, prog), StrokeKind::Inside);
            }
            let label = &cx.derived.res_text[pos];
            if !label.is_empty() {
                body.text(
                    pos2(rect.right() + 6.0, g.yc),
                    Align2::LEFT_CENTER,
                    label,
                    font.clone(),
                    pal.weak_text,
                );
            }
            if hovered_bar == Some(pos) && st.drag.is_none() {
                body.circle_stroke(g.handle(), 4.5, Stroke::new(1.5, pal.link));
            }
        }

        if let Some(dl) = task.deadline {
            let x = geo.x(dl + TimeDelta::days(1));
            let y = row_top(r) + 2.0;
            body.add(Shape::convex_polygon(
                vec![pos2(x - 5.0, y), pos2(x + 5.0, y), pos2(x, y + 7.0)],
                pal.deadline,
                Stroke::NONE,
            ));
        }
    }

    // drag feedback
    if let Some(Drag::Bar {
        task,
        zone,
        x0,
        x1,
        origin,
        last: now,
        ..
    }) = st.drag
        && let Some(pos) = project.position(task)
        && let Some(r) = cx.derived.row_of_pos[pos]
    {
        let g = bar_geo(cx, geo, pos, row_top(r), row_h, baseline.is_some());
        let dx = now.x - origin.x;
        match zone {
            BarZone::Body => {
                let snap = (f64::from(dx) / view.px_per_day).round() as f32 * view.px_per_day as f32;
                let rect = Rect::from_min_max(
                    pos2(x0 + snap, g.yc - g.h / 2.0),
                    pos2(x1.max(x0 + g.h) + snap, g.yc + g.h / 2.0),
                );
                body.rect_filled(rect, 3.0, pal.drag_ghost);
                tooltip_text(ui, now, &format_date(geo.date_at(x0 + snap + 1.0)));
            }
            BarZone::ResizeStart => {
                let start = snap_x(geo, x0 + dx).min(x1 - view.px_per_day as f32);
                let rect = Rect::from_min_max(pos2(start, g.yc - g.h / 2.0), pos2(x1, g.yc + g.h / 2.0));
                body.rect_filled(rect, 3.0, pal.drag_ghost);
                tooltip_text(ui, now, &format_date(geo.date_at(start + 1.0)));
            }
            BarZone::ResizeEnd => {
                let end = snap_x(geo, x1 + dx).max(x0 + view.px_per_day as f32);
                let rect = Rect::from_min_max(pos2(x0, g.yc - g.h / 2.0), pos2(end, g.yc + g.h / 2.0));
                body.rect_filled(rect, 3.0, pal.drag_ghost);
                tooltip_text(ui, now, &format_date(geo.date_at(end - 1.0)));
            }
            BarZone::LinkHandle => {
                body.line_segment([g.handle(), now], Stroke::new(1.5, pal.link));
                body.circle_filled(now, 3.0, pal.link);
            }
        }
    }
}

/// Where a dragged row would land with the pointer at `y`: the gap (in visible
/// rows) to draw the marker at, the task row to insert above, and the new level.
/// `None` where the drop is not allowed or would change nothing.
fn row_drop(cx: &ChartCtx<'_>, lay: &Layout, view: &ViewState, task: TaskId, y: f32) -> Option<(usize, usize, u32)> {
    let project = cx.doc.project();
    let from = project.position(task)?;
    let end = project.subtree_end(from);
    let visible = &cx.derived.visible;
    let gap = ((y - lay.grid_body.top() + view.scroll_y) / view.row_height)
        .round()
        .clamp(0.0, visible.len() as f32) as usize;
    let before = visible.get(gap).copied().unwrap_or(project.tasks.len());
    let level = project.tasks.get(before).map_or(0, |t| t.level);
    let inside = before > from && before < end;
    let unchanged = (before == from || before == end) && level == project.tasks[from].level;
    (!inside && !unchanged).then_some((gap, before, level))
}

/// Drag-and-drop reordering of grid rows: a marker line shows where the row lands.
fn row_drag(
    ui: &mut Ui,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &mut ViewState,
    st: &mut ChartState,
    actions: &mut Vec<Action>,
) {
    let Some(Drag::Row { task, last }) = &mut st.drag else {
        return;
    };
    let task = *task;
    let (pos, down) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.primary_down()));
    if let Some(p) = pos {
        *last = p;
    }
    let p = *last;
    if !down {
        if let Some((_, before, _)) = row_drop(cx, lay, view, task, p.y) {
            actions.push(Action::MoveBefore(task, before));
        }
        st.drag = None;
        return;
    }
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    // Scroll when the pointer is near the top or bottom edge.
    let edge = view.row_height;
    let step = if p.y < lay.grid_body.top() + edge {
        -(lay.grid_body.top() + edge - p.y).min(2.0 * edge) / 3.0
    } else if p.y > lay.grid_body.bottom() - edge {
        (p.y - (lay.grid_body.bottom() - edge)).min(2.0 * edge) / 3.0
    } else {
        0.0
    };
    if step != 0.0 {
        view.scroll_y = (view.scroll_y + step).max(0.0);
        ui.ctx().request_repaint();
    }
    let Some(name) = cx.doc.project().task(task).map(|t| t.name.clone()) else {
        return;
    };
    if let Some((gap, _, level)) = row_drop(cx, lay, view, task, p.y) {
        let y = lay.grid_body.top() + gap as f32 * view.row_height - view.scroll_y;
        let x = lay.grid.left() + view.column_widths[0] + 6.0 + level as f32 * INDENT;
        let painter = ui.painter().with_clip_rect(Rect::from_min_max(
            pos2(lay.grid.left(), lay.grid_body.top() - 2.0),
            pos2(lay.tl.right(), lay.grid_body.bottom() + 2.0),
        ));
        let color = cx.palette.link;
        painter.line_segment([pos2(x, y), pos2(lay.tl.right(), y)], Stroke::new(2.0, color));
        painter.circle_stroke(pos2(x, y), 3.5, Stroke::new(2.0, color));
    }
    tooltip_text(ui, p, &name);
}

fn snap_x(geo: Geo, x: f32) -> f32 {
    let world = f64::from(x - geo.left) + geo.scroll_x;
    let snapped = (world / geo.ppd).round() * geo.ppd;
    geo.left + (snapped - geo.scroll_x) as f32
}

#[allow(clippy::too_many_arguments)]
fn draw_link(p: &Painter, a: Pos2, b: Pos2, from_finish: bool, to_start: bool, down: bool, row_h: f32, color: Color32) {
    let stroke = Stroke::new(1.2, color);
    let exit = if from_finish { 1.0 } else { -1.0 };
    let entry = if to_start { 1.0 } else { -1.0 };
    let a1 = pos2(a.x + exit * 8.0, a.y);
    let tip = b;
    let b1 = pos2(b.x - entry * 8.0, b.y);
    let fits = if to_start { a1.x <= b.x - 4.0 } else { a1.x >= b.x + 4.0 };
    let pts = if fits && from_finish == to_start {
        vec![a, a1, pos2(a1.x, b.y), tip]
    } else {
        let ymid = a.y + if down { row_h / 2.0 } else { -row_h / 2.0 };
        vec![a, a1, pos2(a1.x, ymid), pos2(b1.x, ymid), b1, tip]
    };
    p.add(Shape::line(pts, stroke));
    let s = 4.0;
    p.add(Shape::convex_polygon(
        vec![
            tip,
            pos2(tip.x - entry * s * 1.4, tip.y - s),
            pos2(tip.x - entry * s * 1.4, tip.y + s),
        ],
        color,
        Stroke::NONE,
    ));
}

fn tooltip_text(ui: &Ui, at: Pos2, text: &str) {
    let painter = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::unique("chart-drag-tip")));
    // Very long texts wrap instead of running off the screen.
    let galley = painter.layout(
        text.to_string(),
        FontId::proportional(12.0),
        ui.visuals().text_color(),
        600.0,
    );
    let rect = Rect::from_min_size(at + vec2(14.0, 14.0), galley.size() + vec2(12.0, 8.0));
    painter.rect_filled(rect, 4.0, ui.visuals().window_fill);
    painter.rect_stroke(rect, 4.0, ui.visuals().window_stroke, StrokeKind::Inside);
    painter.galley(rect.min + vec2(6.0, 4.0), galley, ui.visuals().text_color());
}

fn hit_bar(cx: &ChartCtx<'_>, lay: &Layout, view: &ViewState, geo: Geo, p: Pos2) -> Option<(usize, BarZone)> {
    let r = ((p.y - lay.tl_body.top() + view.scroll_y) / view.row_height).floor();
    if r < 0.0 {
        return None;
    }
    let pos = *cx.derived.visible.get(r as usize)?;
    let row_top = lay.tl_body.top() + r * view.row_height - view.scroll_y;
    let baseline = view
        .baseline_slot
        .is_some_and(|s| cx.doc.project().baselines.contains_key(&s));
    let g = bar_geo(cx, geo, pos, row_top, view.row_height, baseline);
    let rect = g.rect();
    if !g.summary && g.handle().distance(p) <= 7.0 {
        return Some((pos, BarZone::LinkHandle));
    }
    if !g.summary && !g.milestone && (p.x - rect.right()).abs() <= 5.0 && (p.y - g.yc).abs() <= g.h / 2.0 + 2.0 {
        return Some((pos, BarZone::ResizeEnd));
    }
    if !g.summary && !g.milestone && (p.x - rect.left()).abs() <= 5.0 && (p.y - g.yc).abs() <= g.h / 2.0 + 2.0 {
        return Some((pos, BarZone::ResizeStart));
    }
    rect.expand2(vec2(2.0, 3.0)).contains(p).then_some((pos, BarZone::Body))
}

fn timeline_interaction(
    ui: &mut Ui,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &mut ViewState,
    geo: Geo,
    st: &mut ChartState,
    actions: &mut Vec<Action>,
) {
    let header = ui.interact(lay.tl_header, Id::unique("chart-tl-header"), Sense::drag());
    if header.drag_started() {
        st.drag = Some(Drag::Pan {
            scroll_x: view.scroll_x,
            scroll_y: view.scroll_y,
        });
    }
    if let (Some(Drag::Pan { scroll_x, .. }), Some(d)) = (st.drag, header.total_drag_delta())
        && header.dragged()
    {
        view.scroll_x = scroll_x - f64::from(d.x);
    }

    let resp = ui.interact(lay.tl_body, Id::unique("chart-timeline"), Sense::click_and_drag());
    let project = cx.doc.project();

    // cursor + tooltip on hover
    if let Some(hp) = resp.hover_pos()
        && st.drag.is_none()
        && let Some((pos, zone)) = hit_bar(cx, lay, view, geo, hp)
    {
        ui.ctx().set_cursor_icon(match zone {
            BarZone::ResizeStart | BarZone::ResizeEnd => CursorIcon::ResizeHorizontal,
            BarZone::LinkHandle => CursorIcon::Crosshair,
            BarZone::Body if project.is_summary(pos) => CursorIcon::Default,
            BarZone::Body => CursorIcon::Grab,
        });
        bar_tooltip(ui, cx, pos, hp);
    }

    if resp.drag_started() {
        let origin = ui.input(|i| i.pointer.press_origin()).unwrap_or_default();
        st.drag = match hit_bar(cx, lay, view, geo, origin) {
            Some((pos, zone)) if !project.is_summary(pos) => {
                let t = &cx.doc.schedule().times[pos];
                let row = cx.derived.row_of_pos[pos].unwrap_or(0);
                let rt = lay.tl_body.top() + row as f32 * view.row_height - view.scroll_y;
                let g = bar_geo(cx, geo, pos, rt, view.row_height, false);
                Some(Drag::Bar {
                    task: project.tasks[pos].id,
                    zone,
                    x0: g.x0,
                    x1: g.x1,
                    start: t.start,
                    origin,
                    last: origin,
                })
            }
            _ => Some(Drag::Pan {
                scroll_x: view.scroll_x,
                scroll_y: view.scroll_y,
            }),
        };
    }
    match st.drag {
        Some(Drag::Pan { scroll_x, scroll_y }) if resp.dragged() => {
            if let Some(d) = resp.total_drag_delta() {
                view.scroll_x = scroll_x - f64::from(d.x);
                view.scroll_y = scroll_y - d.y;
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        }
        Some(Drag::Bar { zone, ref mut last, .. }) if resp.dragged() => {
            if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                *last = p;
            }
            ui.ctx().set_cursor_icon(match zone {
                BarZone::Body => CursorIcon::Grabbing,
                BarZone::ResizeStart | BarZone::ResizeEnd => CursorIcon::ResizeHorizontal,
                BarZone::LinkHandle => CursorIcon::Crosshair,
            });
        }
        _ => {}
    }
    if resp.drag_stopped() {
        if let Some(Drag::Bar {
            task,
            zone,
            x0,
            x1,
            start,
            origin,
            last,
        }) = st.drag
        {
            let end_pos = resp.interact_pointer_pos().unwrap_or(last);
            let d = end_pos - origin;
            match zone {
                BarZone::Body => {
                    let days = (f64::from(d.x) / view.px_per_day).round() as i64;
                    if days != 0 {
                        actions.push(Action::MoveTo(task, start + TimeDelta::days(days)));
                    }
                }
                BarZone::ResizeStart => {
                    let new_x = snap_x(geo, x0 + d.x).min(x1 - view.px_per_day as f32);
                    let date = geo.date_at(new_x + 1.0);
                    if date != start {
                        actions.push(Action::SetStart(task, date));
                    }
                }
                BarZone::ResizeEnd => {
                    let end = snap_x(geo, x1 + d.x).max(x0 + view.px_per_day as f32);
                    let finish = geo.date_at(end - 1.0);
                    let days = project.calendar.working_days_between(start, finish).max(1) as u32;
                    actions.push(Action::SetDuration(task, days));
                }
                BarZone::LinkHandle => {
                    let r = ((end_pos.y - lay.tl_body.top() + view.scroll_y) / view.row_height).floor();
                    if r >= 0.0
                        && let Some(&target) = cx.derived.visible.get(r as usize)
                    {
                        let succ = project.tasks[target].id;
                        if succ != task {
                            actions.push(Action::AddLink {
                                pred: task,
                                succ,
                                kind: LinkKind::FinishToStart,
                                lag: 0,
                            });
                        }
                    }
                }
            }
        }
        st.drag = None;
    }

    if (resp.clicked() || resp.secondary_clicked())
        && let Some(p) = resp.interact_pointer_pos()
    {
        let r = ((p.y - lay.tl_body.top() + view.scroll_y) / view.row_height).floor();
        if let Some(&pos) = (r >= 0.0).then(|| cx.derived.visible.get(r as usize)).flatten() {
            let id = project.tasks[pos].id;
            if resp.clicked() {
                let mods = ui.input(|i| i.modifiers);
                actions.push(Action::Select {
                    task: id,
                    ctrl: mods.command,
                    shift: mods.shift,
                });
            } else if !cx.selection.contains(id) {
                actions.push(Action::SelectOnly(id));
            }
        }
    }
    resp.context_menu(|ui| task_context_menu(ui, !cx.selection.tasks.is_empty(), actions));
}

fn bar_tooltip(ui: &Ui, cx: &ChartCtx<'_>, pos: usize, at: Pos2) {
    let task = &cx.doc.project().tasks[pos];
    let t = &cx.doc.schedule().times[pos];
    let mut lines = vec![
        task.name.clone(),
        format!("{}: {}", tr("Start"), format_date(t.start)),
        format!("{}: {}", tr("Finish"), format_date(t.finish)),
        format!("{}: {}", tr("Duration"), format_duration(task.duration)),
        format!("{}: {}%", tr("Complete"), task.percent_complete),
        format!("{}: {} {}", tr("Total slack"), t.total_slack(), tr("days")),
    ];
    if t.critical {
        lines.push(tr("Critical").to_string());
    }
    tooltip_text(ui, at, &lines.join("\n"));
}

// ===================================================================== scrollbars

#[allow(clippy::too_many_arguments)]
fn scrollbars(
    ui: &mut Ui,
    p: &Painter,
    cx: &ChartCtx<'_>,
    lay: &Layout,
    view: &mut ViewState,
    st: &mut ChartState,
    content_h: f32,
    max_scroll_y: f32,
) {
    let pal = cx.palette;
    let thumb_color = pal.weak_text.gamma_multiply(0.6);
    p.rect_filled(lay.vscroll, 0.0, pal.header_bg);
    p.rect_filled(lay.hscroll, 0.0, pal.header_bg);
    p.rect_filled(
        Rect::from_min_max(
            pos2(lay.vscroll.left(), lay.full.top()),
            pos2(lay.full.right(), lay.vscroll.top()),
        ),
        0.0,
        pal.header_bg,
    );
    p.rect_filled(
        Rect::from_min_max(
            pos2(lay.full.left(), lay.hscroll.top()),
            lay.hscroll.left_bottom() + vec2(0.0, 0.0),
        ),
        0.0,
        pal.header_bg,
    );

    // vertical
    let track = lay.vscroll.shrink(2.0);
    let body_h = lay.grid_body.height();
    if max_scroll_y > 0.0 {
        let thumb_h = (track.height() * body_h / content_h).max(24.0).min(track.height());
        let free = (track.height() - thumb_h).max(1.0);
        let y = track.top() + free * (view.scroll_y / max_scroll_y);
        let thumb = Rect::from_min_size(pos2(track.left(), y), vec2(track.width(), thumb_h));
        p.rect_filled(thumb, 4.0, thumb_color);
        let resp = ui.interact(lay.vscroll, Id::unique("chart-vscroll"), Sense::click_and_drag());
        if resp.drag_started() {
            st.drag = Some(Drag::VScroll {
                scroll_y: view.scroll_y,
            });
        }
        if let (Some(Drag::VScroll { scroll_y }), Some(d)) = (st.drag, resp.total_drag_delta()) {
            view.scroll_y = (scroll_y + d.y * max_scroll_y / free).clamp(0.0, max_scroll_y);
        }
        if resp.clicked()
            && let Some(pp) = resp.interact_pointer_pos()
        {
            let page = if pp.y < thumb.top() { -body_h } else { body_h };
            view.scroll_y = (view.scroll_y + page).clamp(0.0, max_scroll_y);
        }
    }

    // horizontal: range covers the project plus margins and the current view
    let sched = cx.doc.schedule();
    let ppd = view.px_per_day;
    let tl_w = f64::from(lay.tl.width());
    let lo = (world_x(sched.project_start, ppd) - 60.0 * ppd).min(view.scroll_x);
    let hi = (world_x(sched.project_finish, ppd) + 120.0 * ppd).max(view.scroll_x + tl_w);
    let track = lay.hscroll.shrink(2.0);
    let span = (hi - lo).max(1.0);
    let thumb_w = ((f64::from(track.width()) * tl_w / span) as f32)
        .max(24.0)
        .min(track.width());
    let free = (track.width() - thumb_w).max(1.0);
    let frac = ((view.scroll_x - lo) / (span - tl_w).max(1.0)) as f32;
    let thumb = Rect::from_min_size(
        pos2(track.left() + free * frac.clamp(0.0, 1.0), track.top()),
        vec2(thumb_w, track.height()),
    );
    p.rect_filled(thumb, 4.0, thumb_color);
    let resp = ui.interact(lay.hscroll, Id::unique("chart-hscroll"), Sense::click_and_drag());
    if resp.drag_started() {
        st.drag = Some(Drag::HScroll {
            scroll_x: view.scroll_x,
        });
    }
    if let (Some(Drag::HScroll { scroll_x }), Some(d)) = (st.drag, resp.total_drag_delta()) {
        view.scroll_x = scroll_x + f64::from(d.x) * (span - tl_w).max(1.0) / f64::from(free);
    }
    if resp.clicked()
        && let Some(pp) = resp.interact_pointer_pos()
    {
        view.scroll_x += if pp.x < thumb.left() { -tl_w * 0.8 } else { tl_w * 0.8 };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::details;
    use crate::theme::Palette;
    use chrono::NaiveDate;
    use gantt_core::Project;

    /// Draws the chart and the details panel for one frame, headless.
    fn draw(doc: &Document, derived: &Derived, selection: &Selection) {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            ..Default::default()
        };
        let mut view = ViewState::default();
        let mut st = ChartState::default();
        let mut tab = details::Tab::default();
        let mut actions = Vec::new();
        // Two frames: the first lays out, the second draws with stored sizes.
        for _ in 0..2 {
            let out = ctx.run_ui(input.clone(), |ui| {
                let palette = Palette::for_visuals(ui.visuals());
                egui::Panel::bottom("details").show(ui, |ui| {
                    details::show(ui, doc, derived, selection.single(), &mut tab, palette, &mut actions);
                });
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let cx = ChartCtx {
                        doc,
                        derived,
                        selection,
                        palette,
                    };
                    show(ui, &cx, &mut view, &mut st, &mut actions);
                });
            });
            out.drop_without_applying_deltas();
        }
    }

    fn empty() -> Document {
        Document::new(Project::new(
            "Untitled project",
            NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
        ))
    }

    #[test]
    fn new_empty_project_draws() {
        let doc = empty();
        draw(&doc, &Derived::compute(&doc), &Selection::default());
    }

    /// Regression: File → New replaced the 17-task sample mid-frame and the chart was
    /// drawn with the sample's row cache → "index out of bounds: the len is 0".
    #[test]
    fn stale_row_cache_does_not_crash() {
        let sample = crate::sample::sample_document(NaiveDate::from_ymd_opt(2026, 12, 2).unwrap());
        let stale = Derived::compute(&sample);
        let mut selection = Selection::default();
        selection.set_only(sample.project().tasks[7].id);
        let doc = empty();
        assert!(!stale.matches(&doc));
        draw(&doc, &stale, &selection);
        // And the opposite direction: a bigger project with a smaller stale cache.
        draw(&sample, &Derived::compute(&doc), &selection);
    }

    #[test]
    fn sample_with_selection_draws() {
        let doc = crate::sample::sample_document(NaiveDate::from_ymd_opt(2026, 12, 2).unwrap());
        let mut selection = Selection::default();
        selection.set_only(doc.project().tasks[7].id);
        draw(&doc, &Derived::compute(&doc), &selection);
    }

    /// Presses the mouse at `from`, drags to `to` in small steps and releases,
    /// returning the actions the chart pushed.
    fn mouse_drag(doc: &Document, view: &mut ViewState, from: Pos2, to: Pos2) -> Vec<Action> {
        use egui::{Event, PointerButton};
        let ctx = egui::Context::default();
        let derived = Derived::compute(doc);
        let selection = Selection::default();
        let mut st = ChartState::default();
        let mut actions = Vec::new();
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let mut frames = vec![vec![], vec![Event::PointerMoved(from)], vec![button(from, true)]];
        for i in 1..=8 {
            frames.push(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 8.0))]);
        }
        frames.push(vec![button(to, false)]);
        frames.push(vec![]);
        for (i, events) in frames.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                time: Some(i as f64 * 0.05),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let palette = Palette::for_visuals(ui.visuals());
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let cx = ChartCtx {
                        doc,
                        derived: &derived,
                        selection: &selection,
                        palette,
                    };
                    show(ui, &cx, view, &mut st, &mut actions);
                });
            });
            out.drop_without_applying_deltas();
        }
        actions
    }

    /// One 5-day task starting Monday 7 Dec 2026, with the timeline scrolled so its
    /// bar is on screen. Returns the bar's ends and vertical centre.
    fn one_task() -> (Document, ViewState, TaskId, f32, f32, f32) {
        let mut doc = empty();
        let id = doc.insert_task(0, "Drag me").unwrap();
        doc.set_duration(id, 5).unwrap();
        let mut view = ViewState::default();
        let start = doc.schedule().times[0].start;
        assert_eq!(start, NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
        view.scroll_x = world_x(start, view.px_per_day) - 200.0;
        let lay = Layout::new(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0)), view.grid_width);
        let geo = Geo {
            left: lay.tl.left(),
            scroll_x: view.scroll_x,
            ppd: view.px_per_day,
        };
        let x0 = geo.x(start);
        let x1 = geo.x(doc.schedule().times[0].finish + TimeDelta::days(1));
        let yc = lay.tl_body.top() + view.row_height / 2.0;
        (doc, view, id, x0, x1, yc)
    }

    /// Regression: dropping a dragged bar did nothing (egui reports no drag distance
    /// on the frame the button is released).
    #[test]
    fn dragging_a_bar_moves_the_task() {
        let (doc, mut view, id, x0, x1, yc) = one_task();
        let from = pos2((x0 + x1) / 2.0, yc);
        let actions = mouse_drag(&doc, &mut view, from, from + vec2(2.0 * 24.0 + 5.0, 0.0));
        let moved: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::MoveTo(t, d) => Some((*t, *d)),
                _ => None,
            })
            .collect();
        assert_eq!(
            moved,
            vec![(id, NaiveDate::from_ymd_opt(2026, 12, 9).unwrap())],
            "{actions:?}"
        );
        assert_eq!(
            view.scroll_x,
            world_x(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(), 24.0) - 200.0,
            "no panning"
        );
    }

    #[test]
    fn dragging_the_bar_end_changes_the_duration() {
        let (doc, mut view, id, _, x1, yc) = one_task();
        // Fri 11 Dec → Mon 14 Dec: the weekend doesn't count, so 5 → 6 working days.
        let from = pos2(x1 - 1.0, yc);
        let actions = mouse_drag(&doc, &mut view, from, from + vec2(3.0 * 24.0, 0.0));
        let set: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::SetDuration(t, d) => Some((*t, *d)),
                _ => None,
            })
            .collect();
        assert_eq!(set, vec![(id, 6)], "{actions:?}");
    }

    #[test]
    fn dragging_the_bar_start_changes_start_and_keeps_finish() {
        let (doc, mut view, id, x0, _, yc) = one_task();
        // Mon 7 Dec → Wed 9 Dec.
        let from = pos2(x0 + 1.0, yc);
        let actions = mouse_drag(&doc, &mut view, from, from + vec2(2.0 * 24.0, 0.0));
        let set: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::SetStart(t, d) => Some((*t, *d)),
                _ => None,
            })
            .collect();
        assert_eq!(
            set,
            vec![(id, NaiveDate::from_ymd_opt(2026, 12, 9).unwrap())],
            "{actions:?}"
        );
        // Dragging past the finish leaves at least one day.
        let actions = mouse_drag(&doc, &mut view, from, from + vec2(20.0 * 24.0, 0.0));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::SetStart(_, d) if *d == NaiveDate::from_ymd_opt(2026, 12, 11).unwrap())),
            "{actions:?}"
        );
    }

    #[test]
    fn dragging_a_row_reorders_tasks() {
        let mut doc = empty();
        let ids: Vec<TaskId> = (0..3)
            .map(|i| doc.insert_task(i, &format!("Task {i}")).unwrap())
            .collect();
        let mut view = ViewState::default();
        let top = Layout::new(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0)), view.grid_width)
            .grid_body
            .top();
        let row_h = view.row_height;
        let row_y = |r: f32| top + (r + 0.5) * row_h;
        // Third row up to the top.
        let actions = mouse_drag(&doc, &mut view, pos2(150.0, row_y(2.0)), pos2(150.0, row_y(0.0) - 8.0));
        let moved: Vec<_> = actions
            .iter()
            .filter_map(|a| match a {
                Action::MoveBefore(t, b) => Some((*t, *b)),
                _ => None,
            })
            .collect();
        assert_eq!(moved, vec![(ids[2], 0)], "{actions:?}");
        doc.move_task_before(ids[2], 0).unwrap();
        let order: Vec<TaskId> = doc.project().tasks.iter().map(|t| t.id).collect();
        assert_eq!(order, [ids[2], ids[0], ids[1]]);
        // Dropping a row back where it was does nothing.
        let actions = mouse_drag(&doc, &mut view, pos2(150.0, row_y(1.0)), pos2(150.0, row_y(1.0) + 6.0));
        assert!(
            !actions.iter().any(|a| matches!(a, Action::MoveBefore(..))),
            "{actions:?}"
        );
    }

    /// Runs the chart for one frame per `(time, events)` and returns, per frame, how
    /// many painted texts are exactly `needle` (the cell plus, when shown, the tooltip).
    fn run_frames(
        doc: &Document,
        view: &mut ViewState,
        frames: Vec<(f64, Vec<egui::Event>)>,
        needle: &str,
    ) -> Vec<usize> {
        let ctx = egui::Context::default();
        let derived = Derived::compute(doc);
        let selection = Selection::default();
        let mut st = ChartState::default();
        let mut actions = Vec::new();
        let mut counts = Vec::new();
        for (time, events) in frames {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let palette = Palette::for_visuals(ui.visuals());
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    let cx = ChartCtx {
                        doc,
                        derived: &derived,
                        selection: &selection,
                        palette,
                    };
                    show(ui, &cx, view, &mut st, &mut actions);
                });
            });
            counts.push(
                out.shapes
                    .iter()
                    .filter(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text() == needle))
                    .count(),
            );
            out.drop_without_applying_deltas();
        }
        counts
    }

    const LONG_NAME: &str = "Prepare the detailed migration plan for every regional warehouse and its suppliers";

    fn named_task(name: &str) -> Document {
        let mut doc = empty();
        doc.insert_task(0, name).unwrap();
        doc
    }

    /// The middle of the first row's Name cell.
    fn name_cell(view: &ViewState) -> Pos2 {
        pos2(view.column_widths[0] + 100.0, HEADER_H + view.row_height / 2.0)
    }

    #[test]
    fn dragging_a_header_border_resizes_the_column_and_the_grid() {
        let doc = named_task(LONG_NAME);
        let mut view = ViewState::default();
        let border = view.column_widths[0] + view.column_widths[1];
        let from = pos2(border, HEADER_H / 2.0);
        mouse_drag(&doc, &mut view, from, from + vec2(150.0, 0.0));
        assert_eq!(view.column_widths[1], 230.0 + 150.0);
        assert_eq!(view.grid_width, 560.0 + 150.0);
        assert_eq!(view.column_widths[2], 72.0, "other columns keep their width");

        mouse_drag(&doc, &mut view, from + vec2(150.0, 0.0), from - vec2(400.0, 0.0));
        assert_eq!(
            view.column_widths[1], MIN_COLUMN_WIDTH,
            "never narrower than the minimum"
        );
    }

    #[test]
    fn double_clicking_a_header_border_fits_the_column() {
        use egui::{Event, PointerButton};
        let doc = named_task(LONG_NAME);
        let mut view = ViewState::default();
        let at = pos2(view.column_widths[0] + view.column_widths[1], HEADER_H / 2.0);
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let frames = vec![
            (0.0, vec![Event::PointerMoved(at)]),
            (0.05, vec![button(true)]),
            (0.08, vec![button(false)]),
            (0.12, vec![button(true)]),
            (0.15, vec![button(false)]),
            (0.2, vec![]),
        ];
        run_frames(&doc, &mut view, frames, LONG_NAME);
        let width = view.column_widths[1];
        assert!(width > 400.0 && width < MAX_FIT_WIDTH, "fitted width {width}");
        assert_eq!(view.grid_width, 560.0 + width - 230.0);

        // Fitted, the name is no longer cut off, so resting on it shows no tooltip.
        let p = name_cell(&view);
        let counts = run_frames(
            &doc,
            &mut view,
            vec![(0.0, vec![egui::Event::PointerMoved(p)]), (2.5, vec![])],
            LONG_NAME,
        );
        assert_eq!(counts, vec![1, 1]);
    }

    #[test]
    fn resting_on_a_cut_off_name_shows_it_in_full_after_two_seconds() {
        let doc = named_task(LONG_NAME);
        let mut view = ViewState::default();
        let p = name_cell(&view);
        let frames = vec![
            (0.0, vec![egui::Event::PointerMoved(p)]),
            (1.0, vec![]),
            (1.9, vec![]),
            (2.1, vec![]),
            // Moving within the same cell keeps the tooltip ...
            (2.2, vec![egui::Event::PointerMoved(p + vec2(20.0, 0.0))]),
            // ... moving to another cell restarts the wait.
            (2.3, vec![egui::Event::PointerMoved(p + vec2(200.0, 0.0))]),
            (2.4, vec![egui::Event::PointerMoved(p)]),
            (3.0, vec![]),
        ];
        let counts = run_frames(&doc, &mut view, frames, LONG_NAME);
        assert_eq!(counts, vec![1, 1, 1, 2, 2, 1, 1, 1]);
    }

    #[test]
    fn a_name_that_fits_gets_no_tooltip() {
        let doc = named_task("Short");
        let mut view = ViewState::default();
        let p = name_cell(&view);
        let counts = run_frames(
            &doc,
            &mut view,
            vec![(0.0, vec![egui::Event::PointerMoved(p)]), (2.5, vec![])],
            "Short",
        );
        assert_eq!(counts, vec![1, 1]);
    }
}
