//! Builds the Gantt chart as SVG — one image, or a set of printable pages.
//!
//! Units are PDF points (1/72 inch); raster output scales them. The chart is drawn
//! independently of the UI so it can be printed/exported at any size: a column grid
//! on the left, a two-tier timescale, bars, baselines, links and a page footer.

use std::fmt::Write as _;
use std::ops::Range;

use chrono::{Datelike, Months, NaiveDate, TimeDelta};
use gantt_core::Document;
use gantt_core::model::{LinkKind, ScheduleMode};
use gantt_core::text::format_predecessor;

const ROW_H: f64 = 16.0;
const HEADER_H: f64 = 30.0;
const TITLE_H: f64 = 34.0;
const FOOTER_H: f64 = 16.0;
const FONT: f64 = 7.5;
const FONT_FAMILY: &str = "Segoe UI, Arial, Helvetica, sans-serif";
const INDENT: f64 = 9.0;

// Print palette (light).
const C_TEXT: &str = "#1e2024";
const C_WEAK: &str = "#6e7480";
const C_LINE: &str = "#dfe2e7";
const C_HEADER: &str = "#eef0f4";
const C_STRIPE: &str = "#f7f8fa";
const C_NONWORK: &str = "#f1f2f5";
const C_BAR: &str = "#5c98ec";
const C_PROGRESS: &str = "#2860b8";
const C_MANUAL: &str = "#40a89c";
const C_CRIT: &str = "#e86060";
const C_CRIT_PROGRESS: &str = "#aa2828";
const C_SUMMARY: &str = "#32363e";
const C_BASELINE: &str = "#aaaeb6";
const C_LINK: &str = "#6e7480";
const C_TODAY: &str = "#f06428";
const C_DEADLINE: &str = "#289646";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintColumn {
    Id,
    Name,
    Duration,
    Start,
    Finish,
    Percent,
    Predecessors,
    Resources,
}

impl PrintColumn {
    pub const ALL: [PrintColumn; 8] = [
        PrintColumn::Id,
        PrintColumn::Name,
        PrintColumn::Duration,
        PrintColumn::Start,
        PrintColumn::Finish,
        PrintColumn::Percent,
        PrintColumn::Predecessors,
        PrintColumn::Resources,
    ];

    fn width(self) -> f64 {
        match self {
            PrintColumn::Id => 22.0,
            PrintColumn::Name => 150.0,
            PrintColumn::Duration => 40.0,
            PrintColumn::Start | PrintColumn::Finish => 46.0,
            PrintColumn::Percent => 26.0,
            PrintColumn::Predecessors => 54.0,
            PrintColumn::Resources => 80.0,
        }
    }

    fn right_aligned(self) -> bool {
        matches!(self, PrintColumn::Id | PrintColumn::Duration | PrintColumn::Percent)
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

/// All text the renderer prints, so the app can translate it.
#[derive(Debug, Clone)]
pub struct Labels {
    /// In [`PrintColumn::ALL`] order.
    pub columns: [String; 8],
    pub months: [String; 12],
    pub weekdays: [String; 7],
    pub day_suffix: String,
    pub page: String,
    pub of: String,
    pub printed: String,
}

impl Default for Labels {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        Self {
            columns: s(&[
                "#",
                "Task name",
                "Duration",
                "Start",
                "Finish",
                "%",
                "Predecessors",
                "Resources",
            ])
            .try_into()
            .expect("8"),
            months: s(&[
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ])
            .try_into()
            .expect("12"),
            weekdays: s(&["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"]).try_into().expect("7"),
            day_suffix: "d".into(),
            page: "Page".into(),
            of: "of".into(),
            printed: "Printed".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChartOptions {
    pub columns: Vec<PrintColumn>,
    /// Inclusive date range; `None` = the whole project plus a small margin.
    pub range: Option<(NaiveDate, NaiveDate)>,
    /// Skip tasks hidden inside collapsed summaries (print what you see).
    pub respect_collapsed: bool,
    pub show_critical: bool,
    pub baseline_slot: Option<u8>,
    pub show_links: bool,
    pub today: Option<NaiveDate>,
    /// Project name and dates above the chart.
    pub title: bool,
    pub labels: Labels,
}

impl Default for ChartOptions {
    fn default() -> Self {
        Self {
            columns: vec![
                PrintColumn::Id,
                PrintColumn::Name,
                PrintColumn::Duration,
                PrintColumn::Start,
                PrintColumn::Finish,
            ],
            range: None,
            respect_collapsed: true,
            show_critical: true,
            baseline_slot: Some(0),
            show_links: true,
            today: None,
            title: true,
            labels: Labels::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paper {
    A4,
    A3,
    Letter,
    Legal,
    Tabloid,
}

impl Paper {
    pub const ALL: [Paper; 5] = [Paper::A4, Paper::A3, Paper::Letter, Paper::Legal, Paper::Tabloid];

    /// Portrait size in points.
    pub fn size_pt(self) -> (f64, f64) {
        match self {
            Paper::A4 => (595.28, 841.89),
            Paper::A3 => (841.89, 1190.55),
            Paper::Letter => (612.0, 792.0),
            Paper::Legal => (612.0, 1008.0),
            Paper::Tabloid => (792.0, 1224.0),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Paper::A4 => "A4",
            Paper::A3 => "A3",
            Paper::Letter => "Letter",
            Paper::Legal => "Legal",
            Paper::Tabloid => "Tabloid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSetup {
    /// Page size in points.
    pub width: f64,
    pub height: f64,
    pub margin: f64,
    /// Scale the timeline so the whole date range fits the page width.
    pub fit_width: bool,
    /// Timeline scale (points per day) when not fitting; pages then continue to the right.
    pub pt_per_day: f64,
}

impl PageSetup {
    pub fn paper(paper: Paper, landscape: bool) -> Self {
        let (w, h) = paper.size_pt();
        let (width, height) = if landscape { (h, w) } else { (w, h) };
        Self {
            width,
            height,
            margin: 28.0,
            fit_width: true,
            pt_per_day: 12.0,
        }
    }
}

/// One SVG page (or a whole image).
#[derive(Debug, Clone)]
pub struct Page {
    pub svg: String,
    pub width: f64,
    pub height: f64,
}

// ------------------------------------------------------------------ svg builder

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o
}

struct Svg {
    body: String,
    defs: String,
    next_clip: usize,
}

impl Svg {
    fn new() -> Self {
        Self {
            body: String::new(),
            defs: String::new(),
            next_clip: 0,
        }
    }

    fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, fill: &str) {
        if w > 0.0 && h > 0.0 {
            let _ = writeln!(
                self.body,
                r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" fill="{fill}"/>"#
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rrect(&mut self, x: f64, y: f64, w: f64, h: f64, r: f64, fill: &str, stroke: Option<&str>) {
        if w > 0.0 && h > 0.0 {
            let stroke = stroke.map_or(String::new(), |s| format!(r#" stroke="{s}" stroke-width="0.6""#));
            let _ = writeln!(
                self.body,
                r#"<rect x="{x:.2}" y="{y:.2}" width="{w:.2}" height="{h:.2}" rx="{r}" fill="{fill}"{stroke}/>"#
            );
        }
    }

    fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, color: &str, width: f64) {
        let _ = writeln!(
            self.body,
            r#"<line x1="{x1:.2}" y1="{y1:.2}" x2="{x2:.2}" y2="{y2:.2}" stroke="{color}" stroke-width="{width}"/>"#
        );
    }

    fn polyline(&mut self, pts: &[(f64, f64)], color: &str, width: f64) {
        let p: Vec<String> = pts.iter().map(|(x, y)| format!("{x:.2},{y:.2}")).collect();
        let _ = writeln!(
            self.body,
            r#"<polyline points="{}" fill="none" stroke="{color}" stroke-width="{width}"/>"#,
            p.join(" ")
        );
    }

    fn polygon(&mut self, pts: &[(f64, f64)], fill: &str) {
        let p: Vec<String> = pts.iter().map(|(x, y)| format!("{x:.2},{y:.2}")).collect();
        let _ = writeln!(self.body, r#"<polygon points="{}" fill="{fill}"/>"#, p.join(" "));
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, x: f64, y: f64, s: &str, size: f64, anchor: &str, bold: bool, fill: &str) {
        if s.is_empty() {
            return;
        }
        let weight = if bold { r#" font-weight="bold""# } else { "" };
        let _ = writeln!(
            self.body,
            r#"<text x="{x:.2}" y="{y:.2}" font-size="{size}" text-anchor="{anchor}" fill="{fill}"{weight}>{}</text>"#,
            esc(s)
        );
    }

    /// Starts a group clipped to the rectangle; close with [`Svg::end_group`].
    fn begin_clip(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let id = self.next_clip;
        self.next_clip += 1;
        let _ = writeln!(
            self.defs,
            r#"<clipPath id="c{id}"><rect x="{x:.2}" y="{y:.2}" width="{:.2}" height="{:.2}"/></clipPath>"#,
            w.max(0.0),
            h.max(0.0)
        );
        let _ = writeln!(self.body, r#"<g clip-path="url(#c{id})">"#);
    }

    fn end_group(&mut self) {
        self.body.push_str("</g>\n");
    }

    fn finish(self, w: f64, h: f64) -> Page {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w:.2}" height="{h:.2}" viewBox="0 0 {w:.2} {h:.2}" font-family="{FONT_FAMILY}">
<defs>
{}</defs>
<rect width="100%" height="100%" fill="#ffffff"/>
{}</svg>
"##,
            self.defs, self.body
        );
        Page {
            svg,
            width: w,
            height: h,
        }
    }
}

// ------------------------------------------------------------------ plan

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

fn units_for(ppd: f64) -> (Unit, Unit) {
    if ppd >= 14.0 {
        (Unit::Week, Unit::Day)
    } else if ppd >= 3.5 {
        (Unit::Month, Unit::Week)
    } else if ppd >= 0.9 {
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
        Unit::Quarter => NaiveDate::from_ymd_opt(d.year(), d.month0() / 3 * 3 + 1, 1).expect("valid"),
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

fn unit_label(d: NaiveDate, u: Unit, width: f64, top: bool, l: &Labels) -> String {
    let month = &l.months[d.month0() as usize];
    match u {
        Unit::Day if width >= 22.0 => format!(
            "{} {}",
            l.weekdays[d.weekday().num_days_from_monday() as usize],
            d.day()
        ),
        Unit::Day if width >= 9.0 => d.day().to_string(),
        Unit::Week if top => format!("{} {} {}", d.day(), month, d.year()),
        Unit::Week if width >= 11.0 => d.day().to_string(),
        Unit::Month if top || width >= 60.0 => format!("{month} {}", d.year()),
        Unit::Month if width >= 18.0 => month.clone(),
        Unit::Month if width >= 7.0 => month.chars().next().map(String::from).unwrap_or_default(),
        Unit::Quarter if top => format!("Q{} {}", d.month0() / 3 + 1, d.year()),
        Unit::Quarter if width >= 14.0 => format!("Q{}", d.month0() / 3 + 1),
        Unit::Year if width >= 22.0 => d.year().to_string(),
        _ => String::new(),
    }
}

struct Plan<'a> {
    doc: &'a Document,
    opts: &'a ChartOptions,
    rows: Vec<usize>,
    row_of_pos: Vec<Option<usize>>,
    /// First day shown and number of days.
    start: NaiveDate,
    days: i64,
    grid_w: f64,
    ppd: f64,
    preds: Vec<String>,
    res: Vec<String>,
}

impl<'a> Plan<'a> {
    fn new(doc: &'a Document, opts: &'a ChartOptions) -> Self {
        let p = doc.project();
        let s = doc.schedule();
        let rows: Vec<usize> = if opts.respect_collapsed {
            p.visible_rows()
        } else {
            (0..p.tasks.len()).collect()
        };
        let mut row_of_pos = vec![None; p.tasks.len()];
        for (i, &pos) in rows.iter().enumerate() {
            row_of_pos[pos] = Some(i);
        }
        let (start, end) = opts.range.unwrap_or((
            s.project_start - TimeDelta::days(2),
            s.project_finish + TimeDelta::days(4),
        ));
        let days = ((end - start).num_days() + 1).max(1);
        let mut preds = vec![Vec::new(); p.tasks.len()];
        for l in &p.links {
            if let (Some(a), Some(b)) = (p.position(l.pred), p.position(l.succ)) {
                preds[b].push(format_predecessor(a + 1, l.kind, l.lag));
            }
        }
        let mut res = vec![Vec::new(); p.tasks.len()];
        for a in &p.assignments {
            if let (Some(pos), Some(r)) = (p.position(a.task), p.resource(a.resource)) {
                res[pos].push(if a.units == 100 {
                    r.name.clone()
                } else {
                    format!("{} [{}%]", r.name, a.units)
                });
            }
        }
        Self {
            doc,
            opts,
            rows,
            row_of_pos,
            start,
            days,
            grid_w: opts.columns.iter().map(|c| c.width()).sum(),
            ppd: 12.0,
            preds: preds.into_iter().map(|v| v.join(", ")).collect(),
            res: res.into_iter().map(|v| v.join(", ")).collect(),
        }
    }

    fn day_of(&self, d: NaiveDate) -> f64 {
        (d - self.start).num_days() as f64
    }

    fn cell(&self, pos: usize, c: PrintColumn) -> String {
        let t = &self.doc.project().tasks[pos];
        let times = &self.doc.schedule().times[pos];
        match c {
            PrintColumn::Id => (pos + 1).to_string(),
            PrintColumn::Name => t.name.clone(),
            PrintColumn::Duration => format!("{}{}", t.duration, self.opts.labels.day_suffix),
            PrintColumn::Start => times.start.format("%Y-%m-%d").to_string(),
            PrintColumn::Finish => times.finish.format("%Y-%m-%d").to_string(),
            PrintColumn::Percent => format!("{}%", t.percent_complete),
            PrintColumn::Predecessors => self.preds[pos].clone(),
            PrintColumn::Resources => self.res[pos].clone(),
        }
    }

    /// Draws rows `rows` and the days `day_from .. day_from + day_count` with the
    /// top-left corner at (x, y). Returns the height used.
    fn draw(&self, svg: &mut Svg, x: f64, y: f64, rows: Range<usize>, day_from: f64, day_count: f64) -> f64 {
        let p = self.doc.project();
        let sched = self.doc.schedule();
        let l = &self.opts.labels;
        let body_y = y + HEADER_H;
        let body_h = rows.len() as f64 * ROW_H;
        let tl_x = x + self.grid_w;
        let tl_w = day_count * self.ppd;
        let total_w = self.grid_w + tl_w;
        let x_of = |d: NaiveDate| tl_x + (self.day_of(d) - day_from) * self.ppd;
        let row_y = |i: usize| body_y + (i as f64 - rows.start as f64) * ROW_H;

        // Header backgrounds and stripes.
        svg.rect(x, y, total_w, HEADER_H, C_HEADER);
        for i in rows.clone().filter(|i| i % 2 == 1) {
            svg.rect(x, row_y(i), total_w, ROW_H, C_STRIPE);
        }

        // ---- grid ----
        let mut cx = x;
        for &c in &self.opts.columns {
            let w = c.width();
            svg.begin_clip(cx, y, w - 2.0, HEADER_H);
            svg.text(
                cx + 3.0,
                y + HEADER_H - 6.0,
                &l.columns[c.index()],
                FONT,
                "start",
                true,
                C_TEXT,
            );
            svg.end_group();
            svg.begin_clip(cx, body_y, w - 2.0, body_h);
            for i in rows.clone() {
                let pos = self.rows[i];
                let summary = p.is_summary(pos);
                let ty = row_y(i) + ROW_H / 2.0 + FONT * 0.35;
                let text = self.cell(pos, c);
                match c {
                    PrintColumn::Name => {
                        let indent = p.tasks[pos].level as f64 * INDENT;
                        svg.text(cx + 3.0 + indent, ty, &text, FONT, "start", summary, C_TEXT);
                    }
                    _ if c.right_aligned() => svg.text(cx + w - 3.0, ty, &text, FONT, "end", summary, C_TEXT),
                    _ => svg.text(cx + 3.0, ty, &text, FONT, "start", summary, C_TEXT),
                }
            }
            svg.end_group();
            cx += w;
            svg.line(cx, y, cx, body_y + body_h, C_LINE, 0.5);
        }

        // ---- timeline ----
        svg.begin_clip(tl_x, y, tl_w, HEADER_H + body_h);
        let first = self.start + TimeDelta::days(day_from.floor() as i64);
        let last = first + TimeDelta::days(day_count.ceil() as i64 + 1);
        if self.ppd >= 3.0 {
            let mut d = first;
            while d <= last {
                if !p.calendar.is_working(d) {
                    svg.rect(x_of(d), body_y, self.ppd, body_h, C_NONWORK);
                }
                d += TimeDelta::days(1);
            }
        }
        let (top_u, bottom_u) = units_for(self.ppd);
        let mid = y + HEADER_H / 2.0;
        for (unit, y0, y1, top) in [(top_u, y, mid, true), (bottom_u, mid, body_y, false)] {
            let mut d = unit_floor(first, unit);
            while d <= last {
                let nd = unit_next(d, unit);
                let (xa, xb) = (x_of(d), x_of(nd));
                svg.line(xa, y0, xa, y1, C_LINE, 0.5);
                if !top && xb - xa >= 5.0 {
                    svg.line(xa, body_y, xa, body_y + body_h, C_LINE, 0.3);
                }
                let label = unit_label(d, unit, xb - xa, top, l);
                let lx = xa.max(tl_x) + 2.5;
                if !label.is_empty() && xb - lx > 8.0 {
                    svg.text(lx, y1 - 4.5, &label, FONT - 0.5, "start", false, C_TEXT);
                }
                d = nd;
            }
        }
        svg.line(tl_x, mid, tl_x + tl_w, mid, C_LINE, 0.5);
        if let Some(today) = self.opts.today {
            let tx = x_of(today);
            svg.line(tx, body_y, tx, body_y + body_h, C_TODAY, 0.9);
        }

        let baseline = self.opts.baseline_slot.and_then(|s| p.baselines.get(&s));
        let bar_h = ROW_H * 0.5;
        let yc_of = |i: usize| row_y(i) + ROW_H / 2.0 - if baseline.is_some() { 1.5 } else { 0.0 };
        let geom = |pos: usize, i: usize| {
            let t = &sched.times[pos];
            let x0 = x_of(t.start);
            let milestone = !p.is_summary(pos) && p.tasks[pos].duration == 0;
            let x1 = if milestone {
                x0
            } else {
                x_of(t.finish + TimeDelta::days(1))
            };
            (x0, x1, yc_of(i), milestone)
        };

        // Links (under bars), including ones that leave the page.
        if self.opts.show_links {
            for link in &p.links {
                let (Some(a), Some(b)) = (p.position(link.pred), p.position(link.succ)) else {
                    continue;
                };
                let (Some(ra), Some(rb)) = (self.row_of_pos[a], self.row_of_pos[b]) else {
                    continue;
                };
                if !(rows.contains(&ra) || rows.contains(&rb)) {
                    continue;
                }
                let (ax0, ax1, ay, am) = geom(a, ra);
                let (bx0, bx1, by, bm) = geom(b, rb);
                let half = bar_h / 2.0 + 1.0;
                let (ax0, ax1) = if am { (ax0 - half, ax0 + half) } else { (ax0, ax1) };
                let (bx0, bx1) = if bm { (bx0 - half, bx0 + half) } else { (bx0, bx1) };
                let from_finish = matches!(link.kind, LinkKind::FinishToStart | LinkKind::FinishToFinish);
                let to_start = matches!(link.kind, LinkKind::FinishToStart | LinkKind::StartToStart);
                let start = (if from_finish { ax1 } else { ax0 }, ay);
                let end = (if to_start { bx0 } else { bx1 }, by);
                let exit = if from_finish { 1.0 } else { -1.0 };
                let entry = if to_start { 1.0 } else { -1.0 };
                let a1 = start.0 + exit * 5.0;
                let fits = if to_start { a1 <= end.0 - 3.0 } else { a1 >= end.0 + 3.0 };
                let pts = if fits && from_finish == to_start {
                    vec![start, (a1, start.1), (a1, end.1), end]
                } else {
                    let ymid = start.1 + if rb > ra { ROW_H / 2.0 } else { -ROW_H / 2.0 };
                    let b1 = end.0 - entry * 5.0;
                    vec![start, (a1, start.1), (a1, ymid), (b1, ymid), (b1, end.1), end]
                };
                let critical = self.opts.show_critical && sched.times[a].critical && sched.times[b].critical;
                let color = if critical { C_CRIT } else { C_LINK };
                svg.polyline(&pts, color, 0.6);
                let s = 2.5;
                svg.polygon(
                    &[
                        end,
                        (end.0 - entry * s * 1.4, end.1 - s),
                        (end.0 - entry * s * 1.4, end.1 + s),
                    ],
                    color,
                );
            }
        }

        // Bars.
        for i in rows.clone() {
            let pos = self.rows[i];
            let task = &p.tasks[pos];
            let t = &sched.times[pos];
            let (x0, x1, yc, milestone) = geom(pos, i);
            let critical = self.opts.show_critical && t.critical;
            if let Some(e) = baseline.and_then(|b| b.entries.get(&task.id)) {
                let bx0 = x_of(e.start);
                let bx1 = if e.duration == 0 {
                    bx0 + 1.5
                } else {
                    x_of(e.finish + TimeDelta::days(1))
                };
                svg.rrect(
                    bx0,
                    yc + bar_h / 2.0 + 1.0,
                    (bx1 - bx0).max(1.5),
                    2.5,
                    0.8,
                    C_BASELINE,
                    None,
                );
            }
            if p.is_summary(pos) {
                let top = yc - bar_h / 2.0;
                svg.rect(x0, top, x1 - x0, 3.5, C_SUMMARY);
                if task.percent_complete > 0 {
                    svg.rect(
                        x0,
                        top,
                        (x1 - x0) * f64::from(task.percent_complete) / 100.0,
                        1.8,
                        C_BAR,
                    );
                }
                svg.polygon(&[(x0, top), (x0 + 4.0, top + 3.5), (x0, top + 7.0)], C_SUMMARY);
                svg.polygon(&[(x1, top), (x1 - 4.0, top + 3.5), (x1, top + 7.0)], C_SUMMARY);
                svg.text(
                    x1 + 6.0,
                    yc + FONT * 0.35,
                    &task.name,
                    FONT - 0.5,
                    "start",
                    false,
                    C_WEAK,
                );
            } else if milestone {
                let s = bar_h / 2.0 + 1.0;
                let color = if critical { C_CRIT } else { C_SUMMARY };
                svg.polygon(&[(x0, yc - s), (x0 + s, yc), (x0, yc + s), (x0 - s, yc)], color);
                let label = format!("{}  {}", task.name, t.start.format("%Y-%m-%d"));
                svg.text(
                    x0 + s + 3.0,
                    yc + FONT * 0.35,
                    &label,
                    FONT - 0.5,
                    "start",
                    false,
                    C_WEAK,
                );
            } else {
                let (fill, prog) = if critical {
                    (C_CRIT, C_CRIT_PROGRESS)
                } else if task.mode == ScheduleMode::Manual {
                    (C_MANUAL, C_PROGRESS)
                } else {
                    (C_BAR, C_PROGRESS)
                };
                let w = (x1 - x0).max(1.5);
                let manual = (task.mode == ScheduleMode::Manual).then_some(prog);
                svg.rrect(x0, yc - bar_h / 2.0, w, bar_h, 1.5, fill, manual);
                if task.percent_complete > 0 {
                    let pw = w * f64::from(task.percent_complete) / 100.0;
                    svg.rect(x0, yc - bar_h * 0.2, pw, bar_h * 0.4, prog);
                }
                svg.text(
                    x0 + w + 3.0,
                    yc + FONT * 0.35,
                    &self.res[pos],
                    FONT - 0.5,
                    "start",
                    false,
                    C_WEAK,
                );
            }
            if let Some(dl) = task.deadline {
                let dx = x_of(dl + TimeDelta::days(1));
                let ty = row_y(i) + 1.0;
                svg.polygon(&[(dx - 3.0, ty), (dx + 3.0, ty), (dx, ty + 4.5)], C_DEADLINE);
            }
        }
        svg.end_group();

        // Outer lines.
        svg.line(x, body_y, x + total_w, body_y, C_LINE, 0.6);
        svg.line(x, body_y + body_h, x + total_w, body_y + body_h, C_LINE, 0.6);
        svg.line(x, y, x + total_w, y, C_LINE, 0.6);
        svg.line(x, y, x, body_y + body_h, C_LINE, 0.6);
        svg.line(x + total_w, y, x + total_w, body_y + body_h, C_LINE, 0.6);
        HEADER_H + body_h
    }

    fn title(&self, svg: &mut Svg, x: f64, y: f64) {
        let p = self.doc.project();
        let s = self.doc.schedule();
        svg.text(x, y + 14.0, &p.name, 13.0, "start", true, C_TEXT);
        let sub = format!(
            "{} – {}",
            s.project_start.format("%Y-%m-%d"),
            s.project_finish.format("%Y-%m-%d")
        );
        svg.text(x, y + 26.0, &sub, FONT, "start", false, C_WEAK);
    }
}

/// The whole chart as one image at `pt_per_day` (for PNG/SVG export).
pub fn single_image(doc: &Document, opts: &ChartOptions, pt_per_day: f64) -> Page {
    let mut plan = Plan::new(doc, opts);
    plan.ppd = pt_per_day.max(0.05);
    let margin = 12.0;
    let mut svg = Svg::new();
    let mut y = margin;
    if opts.title {
        plan.title(&mut svg, margin, y);
        y += TITLE_H;
    }
    let h = plan.draw(&mut svg, margin, y, 0..plan.rows.len(), 0.0, plan.days as f64);
    let width = plan.grid_w + plan.days as f64 * plan.ppd + 2.0 * margin;
    svg.finish(width, y + h + margin)
}

/// Splits the chart into printable pages: rows top to bottom, and (when not fitting
/// to width) the timeline left to right, repeating the grid columns on every page.
pub fn paginate(doc: &Document, opts: &ChartOptions, setup: &PageSetup, printed_on: NaiveDate) -> Vec<Page> {
    let mut plan = Plan::new(doc, opts);
    let m = setup.margin;
    let content_w = (setup.width - 2.0 * m).max(50.0);
    // The grid may not take more than ~60 % of the page.
    let grid_w = plan.grid_w.min(content_w * 0.6);
    if grid_w < plan.grid_w {
        plan.grid_w = grid_w;
    }
    let tl_w = (content_w - plan.grid_w).max(20.0);
    let (ppd, days_per_page) = if setup.fit_width {
        let ppd = tl_w / plan.days as f64;
        (ppd, plan.days as f64)
    } else {
        let ppd = setup.pt_per_day.max(0.05);
        (ppd, (tl_w / ppd).floor().max(1.0))
    };
    plan.ppd = ppd;
    let across = ((plan.days as f64) / days_per_page).ceil().max(1.0) as usize;

    let first_rows_h = setup.height - 2.0 * m - FOOTER_H - HEADER_H - if opts.title { TITLE_H } else { 0.0 };
    let other_rows_h = setup.height - 2.0 * m - FOOTER_H - HEADER_H;
    let first_n = ((first_rows_h / ROW_H).floor() as usize).max(1);
    let other_n = ((other_rows_h / ROW_H).floor() as usize).max(1);
    let mut chunks: Vec<Range<usize>> = Vec::new();
    let n = plan.rows.len();
    let mut start = 0;
    let mut first = true;
    loop {
        let take = if first { first_n } else { other_n };
        let end = (start + take).min(n);
        chunks.push(start..end);
        first = false;
        start = end;
        if start >= n {
            break;
        }
    }

    let total = chunks.len() * across;
    let mut pages = Vec::with_capacity(total);
    let l = &opts.labels;
    for a in 0..across {
        let day_from = a as f64 * days_per_page;
        let day_count = days_per_page.min(plan.days as f64 - day_from);
        for (ci, rows) in chunks.iter().enumerate() {
            let mut svg = Svg::new();
            let mut y = m;
            if ci == 0 && opts.title {
                plan.title(&mut svg, m, y);
                y += TITLE_H;
            }
            plan.draw(&mut svg, m, y, rows.clone(), day_from, day_count);
            let number = pages.len() + 1;
            let fy = setup.height - m + 2.0;
            svg.text(m, fy, &doc.project().name, FONT - 0.5, "start", false, C_WEAK);
            svg.text(
                setup.width / 2.0,
                fy,
                &format!("{} {number} {} {total}", l.page, l.of),
                FONT - 0.5,
                "middle",
                false,
                C_WEAK,
            );
            svg.text(
                setup.width - m,
                fy,
                &format!("{} {}", l.printed, printed_on.format("%Y-%m-%d")),
                FONT - 0.5,
                "end",
                false,
                C_WEAK,
            );
            pages.push(svg.finish(setup.width, setup.height));
        }
    }
    pages
}
