//! Tabular task lists shared by CSV and Excel: one row per task, MS Project-like
//! column names. Import is forgiving: column order doesn't matter, common header
//! aliases are recognised and missing columns get sensible defaults.

use std::collections::HashMap;

use chrono::{NaiveDate, TimeDelta};
use gantt_core::model::{
    Assignment, BASELINE_SLOTS, Baseline, BaselineEntry, Constraint, Link, LinkId, Resource, ResourceId, ScheduleMode,
    Task, TaskId,
};
use gantt_core::ops::Op;
use gantt_core::schedule::{self, LinkProblem};
use gantt_core::text::{format_predecessor, parse_predecessors};
use gantt_core::{Calendar, Document, Project};

use crate::{ImportResult, IoError};

#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Empty,
    Text(String),
    Number(f64),
    Date(NaiveDate),
}

impl Cell {
    pub fn is_empty(&self) -> bool {
        match self {
            Cell::Empty => true,
            Cell::Text(s) => s.trim().is_empty(),
            _ => false,
        }
    }

    /// Plain-text form (used for CSV).
    pub fn to_text(&self) -> String {
        match self {
            Cell::Empty => String::new(),
            Cell::Text(s) => s.clone(),
            Cell::Number(n) if n.fract() == 0.0 => format!("{}", *n as i64),
            Cell::Number(n) => n.to_string(),
            Cell::Date(d) => d.format("%Y-%m-%d").to_string(),
        }
    }

    fn text_trimmed(&self) -> String {
        self.to_text().trim().to_string()
    }
}

fn text<S: Into<String>>(s: S) -> Cell {
    let s = s.into();
    if s.is_empty() { Cell::Empty } else { Cell::Text(s) }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
}

pub const TASK_HEADERS: [&str; 15] = [
    "ID",
    "WBS",
    "Outline Level",
    "Name",
    "Mode",
    "Duration (days)",
    "Start",
    "Finish",
    "% Complete",
    "Predecessors",
    "Resources",
    "Constraint Type",
    "Constraint Date",
    "Deadline",
    "Notes",
];

pub const RESOURCE_HEADERS: [&str; 3] = ["Name", "Initials", "Max Units (%)"];

fn constraint_code(c: &Constraint) -> &'static str {
    match c {
        Constraint::AsSoonAsPossible => "ASAP",
        Constraint::StartNoEarlierThan(_) => "SNET",
        Constraint::StartNoLaterThan(_) => "SNLT",
        Constraint::FinishNoEarlierThan(_) => "FNET",
        Constraint::FinishNoLaterThan(_) => "FNLT",
        Constraint::MustStartOn(_) => "MSO",
        Constraint::MustFinishOn(_) => "MFO",
    }
}

fn constraint_from(code: &str, date: Option<NaiveDate>) -> Option<Constraint> {
    let n = norm(code);
    let kind = match n.as_str() {
        "" | "asap" | "assoonaspossible" | "alap" | "aslateaspossible" => return Some(Constraint::AsSoonAsPossible),
        "snet" | "startnoearlierthan" => 1,
        "snlt" | "startnolaterthan" => 2,
        "fnet" | "finishnoearlierthan" => 3,
        "fnlt" | "finishnolaterthan" => 4,
        "mso" | "muststarton" => 5,
        "mfo" | "mustfinishon" => 6,
        _ => return None,
    };
    let d = date?;
    Some(match kind {
        1 => Constraint::StartNoEarlierThan(d),
        2 => Constraint::StartNoLaterThan(d),
        3 => Constraint::FinishNoEarlierThan(d),
        4 => Constraint::FinishNoLaterThan(d),
        5 => Constraint::MustStartOn(d),
        _ => Constraint::MustFinishOn(d),
    })
}

/// One row per task, in outline order.
pub fn tasks_table(doc: &Document) -> Table {
    let p = doc.project();
    let wbs = p.wbs_codes();
    let mut preds: Vec<Vec<String>> = vec![Vec::new(); p.tasks.len()];
    for l in &p.links {
        if let (Some(a), Some(b)) = (p.position(l.pred), p.position(l.succ)) {
            preds[b].push(format_predecessor(a + 1, l.kind, l.lag));
        }
    }
    let rows = p
        .tasks
        .iter()
        .enumerate()
        .map(|(pos, t)| {
            let times = &doc.schedule().times[pos];
            let resources: Vec<String> = p
                .assignments_of(t.id)
                .filter_map(|a| {
                    p.resource(a.resource).map(|r| {
                        if a.units == 100 {
                            r.name.clone()
                        } else {
                            format!("{} [{}%]", r.name, a.units)
                        }
                    })
                })
                .collect();
            vec![
                Cell::Number((pos + 1) as f64),
                text(wbs[pos].clone()),
                Cell::Number(f64::from(t.level + 1)),
                text(t.name.clone()),
                text(if t.mode == ScheduleMode::Manual {
                    "Manual"
                } else {
                    "Auto"
                }),
                Cell::Number(f64::from(t.duration)),
                Cell::Date(times.start),
                Cell::Date(times.finish),
                Cell::Number(f64::from(t.percent_complete)),
                text(preds[pos].join(", ")),
                text(resources.join("; ")),
                text(constraint_code(&t.constraint)),
                t.constraint.date().map_or(Cell::Empty, Cell::Date),
                t.deadline.map_or(Cell::Empty, Cell::Date),
                text(t.notes.clone()),
            ]
        })
        .collect();
    Table {
        headers: TASK_HEADERS.iter().map(|s| s.to_string()).collect(),
        rows,
    }
}

pub fn resources_table(p: &Project) -> Table {
    Table {
        headers: RESOURCE_HEADERS.iter().map(|s| s.to_string()).collect(),
        rows: p
            .resources
            .iter()
            .map(|r| {
                vec![
                    text(r.name.clone()),
                    text(r.initials.clone()),
                    Cell::Number(f64::from(r.max_units)),
                ]
            })
            .collect(),
    }
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Key/value rows describing the project (Excel "Project" sheet).
pub fn project_info_rows(p: &Project) -> Vec<(&'static str, Cell)> {
    let days: Vec<&str> = p
        .calendar
        .working_weekdays()
        .iter()
        .zip(WEEKDAYS)
        .filter(|(w, _)| **w)
        .map(|(_, d)| d)
        .collect();
    let holidays: Vec<String> = p
        .calendar
        .holidays()
        .iter()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .collect();
    vec![
        ("Name", text(p.name.clone())),
        ("Start", Cell::Date(p.start)),
        ("Working Days", text(days.join(", "))),
        ("Holidays", text(holidays.join(", "))),
    ]
}

/// Project-level settings read from a file (all optional).
#[derive(Debug, Clone, Default)]
pub struct ProjectInfo {
    pub name: Option<String>,
    pub start: Option<NaiveDate>,
    pub calendar: Option<Calendar>,
}

impl ProjectInfo {
    pub fn from_rows(rows: &[(String, Cell)], warnings: &mut Vec<String>) -> Self {
        let mut info = ProjectInfo::default();
        let mut weekdays: Option<[bool; 7]> = None;
        let mut holidays = Vec::new();
        for (key, value) in rows {
            match norm(key).as_str() {
                "name" | "projectname" => info.name = Some(value.text_trimmed()).filter(|s| !s.is_empty()),
                "start" | "startdate" | "projectstart" => info.start = parse_date_cell(value),
                "workingdays" => {
                    let mut w = [false; 7];
                    for part in value.text_trimmed().split([',', ';', ' ']).filter(|s| !s.is_empty()) {
                        match WEEKDAYS
                            .iter()
                            .position(|d| part.to_lowercase().starts_with(&d.to_lowercase()))
                        {
                            Some(i) => w[i] = true,
                            None => warnings.push(format!("Unknown working day '{part}'")),
                        }
                    }
                    weekdays = Some(w);
                }
                "holidays" => {
                    for part in value
                        .text_trimmed()
                        .split([',', ';'])
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        match parse_date_text(part) {
                            Some(d) => holidays.push(d),
                            None => warnings.push(format!("Cannot read holiday '{part}'")),
                        }
                    }
                }
                _ => {}
            }
        }
        if weekdays.is_some() || !holidays.is_empty() {
            let w = weekdays.unwrap_or(Calendar::standard().working_weekdays());
            match Calendar::new(w, holidays) {
                Ok(c) => info.calendar = Some(c),
                Err(_) => warnings.push("The working days list is empty; using Monday–Friday".to_string()),
            }
        }
        info
    }
}

// ------------------------------------------------------------------ parsing

/// Lower-case, alphanumerics and `%` only: "% Complete" → "%complete".
pub(crate) fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || *c == '%')
        .flat_map(char::to_lowercase)
        .collect()
}

fn find_column(headers: &[String], aliases: &[&str]) -> Option<usize> {
    let hs: Vec<String> = headers.iter().map(|h| norm(h)).collect();
    aliases.iter().find_map(|a| {
        let a = norm(a);
        hs.iter().position(|h| *h == a)
    })
}

/// Parses dates in the formats spreadsheets and other tools commonly produce.
pub fn parse_date_text(s: &str) -> Option<NaiveDate> {
    let mut s = s.trim();
    // "Mon 11/16/26" (MS Project) → drop a leading weekday name.
    if let Some((first, rest)) = s.split_once(' ') {
        let f = first.trim_end_matches(',').to_lowercase();
        let weekday = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
            .iter()
            .any(|w| f.starts_with(w));
        if weekday && f.chars().all(char::is_alphabetic) {
            s = rest.trim();
        }
    }
    // Ignore a time part.
    let date_part = s.split(['T', ' ']).next().unwrap_or(s);
    for f in ["%Y-%m-%d", "%Y/%m/%d", "%d.%m.%Y", "%d.%m.%y", "%Y%m%d"] {
        if let Ok(d) = NaiveDate::parse_from_str(date_part, f) {
            return Some(d);
        }
    }
    for f in ["%d %b %Y", "%d %B %Y", "%b %d, %Y", "%B %d, %Y", "%d-%b-%Y", "%d-%b-%y"] {
        if let Ok(d) = NaiveDate::parse_from_str(s, f) {
            return Some(d);
        }
    }
    // a/b/y: day-first if the first number can't be a month, US month-first otherwise.
    let parts: Vec<&str> = date_part.split(['/', '-']).collect();
    if parts.len() == 3 {
        let nums: Option<Vec<i32>> = parts.iter().map(|p| p.parse().ok()).collect();
        let n = nums?;
        let year = if n[2] < 100 { 2000 + n[2] } else { n[2] };
        let (m, d) = if n[0] > 12 { (n[1], n[0]) } else { (n[0], n[1]) };
        return NaiveDate::from_ymd_opt(year, m as u32, d as u32);
    }
    None
}

/// Excel serial day number (1900 date system) → date.
pub fn excel_serial_to_date(serial: f64) -> Option<NaiveDate> {
    if !(1.0..2_958_466.0).contains(&serial) {
        return None;
    }
    NaiveDate::from_ymd_opt(1899, 12, 30).map(|base| base + TimeDelta::days(serial.floor() as i64))
}

fn parse_date_cell(c: &Cell) -> Option<NaiveDate> {
    match c {
        Cell::Date(d) => Some(*d),
        Cell::Number(n) if (20_000.0..80_000.0).contains(n) => excel_serial_to_date(*n),
        Cell::Text(s) => parse_date_text(s),
        _ => None,
    }
}

/// "5", "5d", "5 days", "2w", "16h", "1mo", "Milestone", "5 days?".
pub fn parse_duration_text(s: &str, hours_per_day: f64) -> Option<u32> {
    let s = s.trim().trim_end_matches('?').trim().to_lowercase();
    if s == "milestone" {
        return Some(0);
    }
    let num: String = s
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let n: f64 = num.replace(',', ".").parse().ok()?;
    let unit = s[num.len()..].trim().trim_start_matches('e');
    let days = match unit {
        "" | "d" | "day" | "days" | "ed" | "edays" | "t" | "g" => n,
        "w" | "wk" | "wks" | "week" | "weeks" => n * 5.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => n / hours_per_day,
        "mo" | "mon" | "month" | "months" => n * 20.0,
        _ => return None,
    };
    (days >= 0.0).then(|| days.ceil() as u32)
}

fn parse_duration_cell(c: &Cell) -> Option<u32> {
    match c {
        Cell::Number(n) if *n >= 0.0 => Some(n.ceil() as u32),
        Cell::Text(s) => parse_duration_text(s, 8.0),
        _ => None,
    }
}

/// Parses "Ada Lovelace; Bob [50%]" (or comma-separated when no ';' is present).
fn parse_assignments(s: &str) -> Vec<(String, u32)> {
    let sep = if s.contains(';') { ';' } else { ',' };
    s.split(sep)
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| {
            if let (Some(open), true) = (p.rfind('['), p.ends_with(']')) {
                let units = p[open + 1..p.len() - 1]
                    .trim()
                    .trim_end_matches('%')
                    .trim()
                    .parse::<f64>()
                    .ok();
                if let Some(u) = units {
                    return (p[..open].trim().to_string(), u.round().max(1.0) as u32);
                }
            }
            (p.to_string(), 100)
        })
        .collect()
}

struct RowData {
    line: usize,
    id_ref: Option<String>,
    level: Option<i64>,
    wbs: Option<String>,
    name: String,
    manual: bool,
    duration: Option<u32>,
    start: Option<NaiveDate>,
    finish: Option<NaiveDate>,
    percent: Option<f64>,
    preds: String,
    resources: String,
    constraint: Option<(String, Option<NaiveDate>)>,
    deadline: Option<NaiveDate>,
    notes: String,
}

/// Builds a project from a task table (plus optional resource sheet and project info).
pub fn project_from_tables(
    tasks: &Table,
    resources: Option<&Table>,
    info: ProjectInfo,
    default_name: &str,
    today: NaiveDate,
) -> Result<ImportResult, IoError> {
    project_from_tables_with_ids(tasks, resources, info, default_name, today).map(|(r, _)| r)
}

/// Like [`project_from_tables`], also returning how the file's task IDs (the ID
/// column, or 1-based row numbers when there is none) map to the imported tasks.
pub(crate) fn project_from_tables_with_ids(
    tasks: &Table,
    resources: Option<&Table>,
    info: ProjectInfo,
    default_name: &str,
    today: NaiveDate,
) -> Result<(ImportResult, HashMap<String, TaskId>), IoError> {
    let h = &tasks.headers;
    let col = |aliases: &[&str]| find_column(h, aliases);
    let c_name =
        col(&["Name", "Task Name", "Task", "Title", "Summary", "Activity"]).ok_or(IoError::MissingColumn("Name"))?;
    let c_id = col(&["ID", "#", "Task ID", "Row"]);
    let c_wbs = col(&["WBS", "Outline Number", "WBS Code"]);
    let c_level = col(&["Outline Level", "Level", "Indent", "Indent Level"]);
    let c_mode = col(&["Mode", "Task Mode", "Scheduling Mode"]);
    let c_dur = col(&["Duration (days)", "Duration", "Duration Days", "Days", "Work Days"]);
    let c_start = col(&["Start", "Start Date", "Begin", "Planned Start", "Begin Date"]);
    let c_finish = col(&[
        "Finish",
        "Finish Date",
        "End",
        "End Date",
        "Due Date",
        "Due",
        "Planned Finish",
    ]);
    let c_pct = col(&[
        "% Complete",
        "Percent Complete",
        "Progress",
        "Complete",
        "%",
        "% Done",
        "Done",
    ]);
    let c_preds = col(&["Predecessors", "Predecessor", "Depends On", "Dependencies"]);
    let c_res = col(&[
        "Resources",
        "Resource Names",
        "Resource",
        "Assigned To",
        "Assignee",
        "Owner",
    ]);
    let c_ctype = col(&["Constraint Type", "Constraint"]);
    let c_cdate = col(&["Constraint Date"]);
    let c_deadline = col(&["Deadline"]);
    let c_notes = col(&["Notes", "Note", "Description", "Comments"]);

    let mut warnings = Vec::new();
    let cell =
        |row: &Vec<Cell>, c: Option<usize>| -> Cell { c.and_then(|i| row.get(i).cloned()).unwrap_or(Cell::Empty) };

    let mut rows: Vec<RowData> = Vec::new();
    for (i, row) in tasks.rows.iter().enumerate() {
        let line = i + 2; // 1-based, after the header line
        let name = cell(row, Some(c_name)).text_trimmed();
        if name.is_empty() {
            if row.iter().any(|c| !c.is_empty()) {
                warnings.push(format!("Row {line}: skipped (no task name)"));
            }
            continue;
        }
        let dur_cell = cell(row, c_dur);
        let duration = parse_duration_cell(&dur_cell);
        if duration.is_none() && !dur_cell.is_empty() {
            warnings.push(format!(
                "Row {line}: cannot read duration '{}'",
                dur_cell.text_trimmed()
            ));
        }
        let date_of = |c: Option<usize>, what: &str, warnings: &mut Vec<String>| {
            let v = cell(row, c);
            let d = parse_date_cell(&v);
            if d.is_none() && !v.is_empty() {
                warnings.push(format!("Row {line}: cannot read {what} '{}'", v.text_trimmed()));
            }
            d
        };
        let start = date_of(c_start, "start date", &mut warnings);
        let finish = date_of(c_finish, "finish date", &mut warnings);
        let deadline = date_of(c_deadline, "deadline", &mut warnings);
        let cdate = date_of(c_cdate, "constraint date", &mut warnings);
        let percent = match cell(row, c_pct) {
            Cell::Number(n) => Some(n),
            Cell::Text(s) => s.trim().trim_end_matches('%').trim().replace(',', ".").parse().ok(),
            _ => None,
        };
        let level = match cell(row, c_level) {
            Cell::Number(n) => Some(n as i64),
            Cell::Text(s) => s.trim().parse().ok(),
            _ => None,
        };
        let mode = norm(&cell(row, c_mode).text_trimmed());
        rows.push(RowData {
            line,
            id_ref: Some(cell(row, c_id).text_trimmed()).filter(|s| !s.is_empty()),
            level,
            wbs: Some(cell(row, c_wbs).text_trimmed()).filter(|s| !s.is_empty()),
            name,
            manual: mode.starts_with("manual"),
            duration,
            start,
            finish,
            percent,
            preds: cell(row, c_preds).text_trimmed(),
            resources: cell(row, c_res).text_trimmed(),
            constraint: c_ctype.map(|_| (cell(row, c_ctype).text_trimmed(), cdate)),
            deadline,
            notes: cell(row, c_notes).to_text(),
        });
    }
    if rows.is_empty() {
        return Err(IoError::Empty);
    }

    // Outline levels: explicit column (0- or 1-based), else WBS depth, else flat.
    let mut levels: Vec<i64> = if rows.iter().any(|r| r.level.is_some()) {
        let min = rows.iter().filter_map(|r| r.level).min().unwrap_or(0);
        rows.iter().map(|r| r.level.unwrap_or(min) - min).collect()
    } else if rows.iter().any(|r| r.wbs.is_some()) {
        rows.iter()
            .map(|r| {
                r.wbs
                    .as_deref()
                    .map_or(0, |w| w.trim_end_matches('.').matches('.').count() as i64)
            })
            .collect()
    } else {
        vec![0; rows.len()]
    };
    for i in 0..levels.len() {
        let max = if i == 0 { 0 } else { levels[i - 1] + 1 };
        if levels[i] > max {
            warnings.push(format!("Row {}: outline level adjusted", rows[i].line));
            levels[i] = max;
        }
        levels[i] = levels[i].max(0);
    }

    // Percent stored as fractions (0–1) by spreadsheets?
    let pcts: Vec<f64> = rows.iter().filter_map(|r| r.percent).collect();
    let fractions = !pcts.is_empty() && pcts.iter().all(|p| *p <= 1.0) && pcts.iter().any(|p| *p > 0.0 && *p < 1.0);

    let calendar = info.calendar.unwrap_or_default();
    let start = calendar.next_working(
        info.start
            .or_else(|| rows.iter().filter_map(|r| r.start).min())
            .unwrap_or(today),
    );
    let mut data = Project::new(info.name.unwrap_or_else(|| default_name.to_string()), start)
        .data()
        .clone();
    data.calendar = calendar.clone();

    let mut given_start: Vec<Option<NaiveDate>> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let id = TaskId(i as u64 + 1);
        let duration = r.duration.unwrap_or_else(|| match (r.start, r.finish) {
            (Some(s), Some(f)) if f >= s => calendar.working_days_between(s, f).max(1) as u32,
            _ => 1,
        });
        let mut t = Task::new(id, r.name.clone(), r.start.unwrap_or(start), duration);
        t.level = levels[i] as u32;
        t.mode = if r.manual {
            ScheduleMode::Manual
        } else {
            ScheduleMode::Auto
        };
        t.percent_complete = r
            .percent
            .map(|p| if fractions { p * 100.0 } else { p })
            .map_or(0, |p| p.round().clamp(0.0, 100.0) as u8);
        if let Some((code, date)) = &r.constraint {
            match constraint_from(code, *date) {
                Some(c) => t.constraint = c,
                None => warnings.push(format!("Row {}: unknown or undated constraint '{code}'", r.line)),
            }
        }
        t.deadline = r.deadline;
        t.notes = r.notes.clone();
        given_start.push(r.start);
        data.tasks.push(t);
    }
    data.next_id = rows.len() as u64 + 1;
    let mut project = Project::from_data(data).map_err(|e| IoError::Invalid(e.to_string()))?;

    // Resources sheet.
    let mut res_by_name: HashMap<String, ResourceId> = HashMap::new();
    if let Some(rt) = resources {
        let rc = |aliases: &[&str]| find_column(&rt.headers, aliases);
        if let Some(c_rname) = rc(&["Name", "Resource Name", "Resource"]) {
            let c_ini = rc(&["Initials"]);
            let c_max = rc(&["Max Units (%)", "Max Units", "Capacity", "Availability"]);
            for row in &rt.rows {
                let name = cell(row, Some(c_rname)).text_trimmed();
                if name.is_empty() || res_by_name.contains_key(&name.to_lowercase()) {
                    continue;
                }
                let max_units = match cell(row, c_max) {
                    Cell::Number(n) if (n <= 10.0 && n.fract() != 0.0) || n == 1.0 => (n * 100.0).round() as u32,
                    Cell::Number(n) => n.round() as u32,
                    Cell::Text(s) => s
                        .trim()
                        .trim_end_matches('%')
                        .trim()
                        .parse::<f64>()
                        .map_or(100, |n| n.round() as u32),
                    _ => 100,
                }
                .max(1);
                let initials = cell(row, c_ini).text_trimmed();
                let id = add_resource(&mut project, &name, initials, max_units);
                res_by_name.insert(name.to_lowercase(), id);
            }
        }
    }

    // Links: predecessors refer to the ID column when present, else to row numbers.
    let id_to_row: HashMap<String, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| r.id_ref.clone().map(|id| (id, i)))
        .collect();
    for (i, r) in rows.iter().enumerate() {
        if r.preds.is_empty() {
            continue;
        }
        let succ = TaskId(i as u64 + 1);
        match parse_predecessors(&r.preds) {
            Ok(list) => {
                for (reference, kind, lag) in list {
                    let target = if id_to_row.is_empty() {
                        reference.checked_sub(1).filter(|t| *t < rows.len())
                    } else {
                        id_to_row.get(&reference.to_string()).copied()
                    };
                    let Some(target) = target else {
                        warnings.push(format!("Row {}: predecessor {reference} not found", r.line));
                        continue;
                    };
                    let pred = TaskId(target as u64 + 1);
                    match schedule::link_problem(&project, pred, succ, kind) {
                        None => {
                            let id = LinkId(project.alloc_id());
                            Op::AddLink(Link {
                                id,
                                pred,
                                succ,
                                kind,
                                lag,
                            })
                            .apply(&mut project)
                            .map_err(|e| IoError::Invalid(e.to_string()))?;
                        }
                        Some(LinkProblem::Duplicate) => {}
                        Some(p) => warnings.push(format!("Row {}: link from {reference} skipped ({p})", r.line)),
                    }
                }
            }
            Err(e) => warnings.push(format!("Row {}: {e}", r.line)),
        }
    }

    // Assignments.
    for (i, r) in rows.iter().enumerate() {
        if r.resources.is_empty() {
            continue;
        }
        if project.is_summary(i) {
            warnings.push(format!("Row {}: resources on summary tasks are not imported", r.line));
            continue;
        }
        for (name, units) in parse_assignments(&r.resources) {
            let id = match res_by_name.get(&name.to_lowercase()) {
                Some(id) => *id,
                None => {
                    let id = add_resource(&mut project, &name, String::new(), 100);
                    res_by_name.insert(name.to_lowercase(), id);
                    id
                }
            };
            let task = TaskId(i as u64 + 1);
            if project.assignments.iter().any(|a| a.task == task && a.resource == id) {
                continue;
            }
            Op::AddAssignment(Assignment {
                task,
                resource: id,
                units,
            })
            .apply(&mut project)
            .map_err(|e| IoError::Invalid(e.to_string()))?;
        }
    }

    keep_given_starts(&mut project, &given_start);
    let ids: HashMap<String, TaskId> = if id_to_row.is_empty() {
        (0..rows.len())
            .map(|i| ((i + 1).to_string(), TaskId(i as u64 + 1)))
            .collect()
    } else {
        id_to_row
            .into_iter()
            .map(|(id, i)| (id, TaskId(i as u64 + 1)))
            .collect()
    };
    Ok((ImportResult { project, warnings }, ids))
}

pub const BASELINE_HEADERS: [&str; 8] = [
    "Slot",
    "Baseline",
    "Saved On",
    "ID",
    "Task",
    "Start",
    "Finish",
    "Duration (days)",
];

/// One row per saved baseline entry, by slot then task order.
pub fn baselines_table(p: &Project) -> Table {
    let mut rows = Vec::new();
    for (slot, b) in &p.baselines {
        for (pos, t) in p.tasks.iter().enumerate() {
            if let Some(e) = b.entries.get(&t.id) {
                rows.push(vec![
                    Cell::Number(f64::from(*slot)),
                    text(b.name.clone()),
                    Cell::Date(b.saved_on),
                    Cell::Number((pos + 1) as f64),
                    text(t.name.clone()),
                    Cell::Date(e.start),
                    Cell::Date(e.finish),
                    Cell::Number(f64::from(e.duration)),
                ]);
            }
        }
    }
    Table {
        headers: BASELINE_HEADERS.iter().map(|s| s.to_string()).collect(),
        rows,
    }
}

/// Reads a baselines table (see [`baselines_table`]) into the project. `ids` maps
/// the file's task IDs to imported tasks.
pub(crate) fn apply_baselines(
    project: &mut Project,
    t: &Table,
    ids: &HashMap<String, TaskId>,
    today: NaiveDate,
    warnings: &mut Vec<String>,
) -> Result<(), IoError> {
    let col = |aliases: &[&str]| find_column(&t.headers, aliases);
    let c_slot = col(&["Slot", "Number", "Baseline Number"]);
    let c_name = col(&["Baseline", "Baseline Name"]);
    let c_saved = col(&["Saved On", "Saved", "Date Saved"]);
    let c_id = col(&["ID", "Task ID", "#"]).ok_or(IoError::MissingColumn("ID"))?;
    let c_start = col(&["Start", "Baseline Start"]).ok_or(IoError::MissingColumn("Start"))?;
    let c_finish = col(&["Finish", "Baseline Finish"]).ok_or(IoError::MissingColumn("Finish"))?;
    let c_dur = col(&["Duration (days)", "Duration", "Baseline Duration"]);
    let get = |row: &Vec<Cell>, c: Option<usize>| c.and_then(|i| row.get(i).cloned()).unwrap_or(Cell::Empty);

    let mut baselines: std::collections::BTreeMap<u8, Baseline> = std::collections::BTreeMap::new();
    for (i, row) in t.rows.iter().enumerate() {
        let line = i + 2;
        if row.iter().all(Cell::is_empty) {
            continue;
        }
        let name = get(row, c_name).text_trimmed();
        // Slot column, else "Baseline 3" → 3, "Baseline" → 0.
        let slot = match get(row, c_slot) {
            Cell::Number(n) => Some(n as i64),
            c => c.text_trimmed().parse().ok(),
        }
        .or_else(|| {
            let digits: String = name.chars().filter(char::is_ascii_digit).collect();
            Some(digits.parse().unwrap_or(0))
        })
        .unwrap_or(0);
        if !(0..i64::from(BASELINE_SLOTS)).contains(&slot) {
            warnings.push(format!(
                "Baselines row {line}: baseline number {slot} is out of range (0–10)"
            ));
            continue;
        }
        let id_text = get(row, Some(c_id)).text_trimmed();
        let Some(&task) = ids.get(&id_text) else {
            warnings.push(format!("Baselines row {line}: task {id_text} not found"));
            continue;
        };
        let (Some(start), Some(finish)) = (
            parse_date_cell(&get(row, Some(c_start))),
            parse_date_cell(&get(row, Some(c_finish))),
        ) else {
            warnings.push(format!("Baselines row {line}: cannot read the start or finish date"));
            continue;
        };
        let duration = parse_duration_cell(&get(row, c_dur))
            .unwrap_or_else(|| project.calendar.working_days_between(start, finish).max(0) as u32);
        let b = baselines.entry(slot as u8).or_insert_with(|| Baseline {
            name: if name.is_empty() {
                if slot == 0 {
                    "Baseline".to_string()
                } else {
                    format!("Baseline {slot}")
                }
            } else {
                name.clone()
            },
            saved_on: parse_date_cell(&get(row, c_saved)).unwrap_or(today),
            entries: HashMap::new(),
        });
        b.entries.insert(
            task,
            BaselineEntry {
                start,
                finish,
                duration,
            },
        );
    }
    for (slot, baseline) in baselines {
        Op::SetBaseline {
            slot,
            baseline: Some(baseline),
        }
        .apply(project)
        .map_err(|e| IoError::Invalid(e.to_string()))?;
    }
    Ok(())
}

fn add_resource(project: &mut Project, name: &str, initials: String, max_units: u32) -> ResourceId {
    let id = ResourceId(project.alloc_id());
    let initials = if initials.is_empty() {
        name.split_whitespace()
            .filter_map(|w| w.chars().next())
            .flat_map(char::to_uppercase)
            .collect()
    } else {
        initials
    };
    let at = project.resources.len();
    Op::InsertResource {
        at,
        resource: Resource {
            id,
            name: name.to_string(),
            initials,
            max_units,
        },
    }
    .apply(project)
    .expect("fresh resource id");
    id
}

/// Auto-scheduled tasks whose file start is later than their dependencies allow
/// get a "Start no earlier than" constraint, so imported plans keep their dates.
pub(crate) fn keep_given_starts(project: &mut Project, given: &[Option<NaiveDate>]) {
    let mut scratch = project.clone();
    let sched = schedule::schedule(&mut scratch);
    let cal = project.calendar.clone();
    let updates: Vec<Task> = project
        .tasks
        .iter()
        .enumerate()
        .filter_map(|(pos, t)| {
            let g = cal.next_working((*given.get(pos)?)?);
            let leaf = !project.is_summary(pos);
            let auto = t.mode == ScheduleMode::Auto && t.constraint == Constraint::AsSoonAsPossible;
            (leaf && auto && sched.times[pos].start < g).then(|| Task {
                constraint: Constraint::StartNoEarlierThan(g),
                ..t.clone()
            })
        })
        .collect();
    for t in updates {
        Op::UpdateTask(t).apply(project).expect("same task, same level");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    #[test]
    fn date_formats() {
        assert_eq!(parse_date_text("2026-11-16"), Some(d(11, 16)));
        assert_eq!(parse_date_text("2026-11-16T08:00:00"), Some(d(11, 16)));
        assert_eq!(parse_date_text("16.11.2026"), Some(d(11, 16)));
        assert_eq!(parse_date_text("Mon 11/16/26"), Some(d(11, 16)));
        assert_eq!(parse_date_text("16/11/2026"), Some(d(11, 16)));
        assert_eq!(parse_date_text("Nov 16, 2026"), Some(d(11, 16)));
        assert_eq!(excel_serial_to_date(46342.0), Some(d(11, 16)));
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration_text("5 days?", 8.0), Some(5));
        assert_eq!(parse_duration_text("2w", 8.0), Some(10));
        assert_eq!(parse_duration_text("12h", 8.0), Some(2));
        assert_eq!(parse_duration_text("Milestone", 8.0), Some(0));
        assert_eq!(parse_duration_text("2,5d", 8.0), Some(3));
        assert_eq!(parse_duration_text("soon", 8.0), None);
    }

    #[test]
    fn assignments_text() {
        assert_eq!(
            parse_assignments("Ada; Bob [50%]"),
            vec![("Ada".into(), 100), ("Bob".into(), 50)]
        );
        assert_eq!(
            parse_assignments("Ada, Bob"),
            vec![("Ada".into(), 100), ("Bob".into(), 100)]
        );
    }

    #[test]
    fn foreign_sheet_with_aliases() {
        let t = |s: &str| Cell::Text(s.to_string());
        let table = Table {
            headers: vec![
                "Task".into(),
                "Begin".into(),
                "End".into(),
                "Progress".into(),
                "Depends on".into(),
                "Assignee".into(),
            ],
            rows: vec![
                vec![
                    t("Plan"),
                    t("2026-11-16"),
                    t("2026-11-18"),
                    Cell::Number(0.5),
                    Cell::Empty,
                    t("Ada"),
                ],
                vec![
                    t("Build"),
                    t("2026-11-23"),
                    t("2026-11-27"),
                    Cell::Number(0.0),
                    t("1"),
                    t("Ada"),
                ],
                vec![
                    Cell::Empty,
                    Cell::Empty,
                    Cell::Empty,
                    Cell::Empty,
                    Cell::Empty,
                    Cell::Empty,
                ],
            ],
        };
        let r = project_from_tables(&table, None, ProjectInfo::default(), "x", d(1, 1)).unwrap();
        let p = r.project;
        assert_eq!(p.name, "x");
        assert_eq!(p.start, d(11, 16));
        assert_eq!(p.tasks.len(), 2);
        assert_eq!(p.tasks[0].duration, 3);
        assert_eq!(p.tasks[0].percent_complete, 50);
        assert_eq!(p.links.len(), 1);
        assert_eq!(p.resources.len(), 1);
        assert_eq!(p.assignments.len(), 2);
        // Build would start on Nov 19 after Plan, but the sheet says Nov 23 → SNET keeps it.
        assert_eq!(p.tasks[1].constraint, Constraint::StartNoEarlierThan(d(11, 23)));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }

    #[test]
    fn missing_name_column_is_an_error() {
        let table = Table {
            headers: vec!["Start".into()],
            rows: vec![],
        };
        assert!(matches!(
            project_from_tables(&table, None, ProjectInfo::default(), "x", d(1, 1)),
            Err(IoError::MissingColumn("Name"))
        ));
    }
}
