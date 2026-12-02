//! Microsoft Project XML (MSPDI) import/export.
//!
//! Durations are written as 8-hour working days (`PT40H0M0S` = 5 days), lags in
//! tenths of a minute, as MS Project expects. Elements are emitted in schema order
//! because MS Project validates it.

use std::collections::HashMap;
use std::fmt::Display;

use chrono::{NaiveDate, TimeDelta};
use gantt_core::model::{
    Assignment, BASELINE_SLOTS, Baseline, BaselineEntry, Constraint, Link, LinkId, LinkKind, Resource, ResourceId,
    ScheduleMode, Task, TaskId,
};
use gantt_core::ops::Op;
use gantt_core::schedule::{self, LinkProblem};
use gantt_core::{Calendar, Document, Project};
use roxmltree::Node;

use crate::{ImportResult, IoError};

const NAMESPACE: &str = "http://schemas.microsoft.com/project";
const MINUTES_PER_DAY: i64 = 480;

// ------------------------------------------------------------------ export

struct Xml {
    out: String,
    depth: usize,
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\n' | '\r' | '\t') => {}
            c => o.push(c),
        }
    }
    o
}

impl Xml {
    fn indent(&mut self) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
    }

    fn open(&mut self, tag: &str) {
        self.indent();
        self.out.push_str(&format!("<{tag}>\n"));
        self.depth += 1;
    }

    fn close(&mut self, tag: &str) {
        self.depth -= 1;
        self.indent();
        self.out.push_str(&format!("</{tag}>\n"));
    }

    fn leaf(&mut self, tag: &str, value: impl Display) {
        self.indent();
        self.out
            .push_str(&format!("<{tag}>{}</{tag}>\n", escape(&value.to_string())));
    }
}

fn dt(d: NaiveDate, hour: u32) -> String {
    format!("{}T{hour:02}:00:00", d.format("%Y-%m-%d"))
}

fn duration(days: i64) -> String {
    format!("PT{}H0M0S", days * MINUTES_PER_DAY / 60)
}

fn bool01(b: bool) -> u8 {
    u8::from(b)
}

fn constraint_parts(c: &Constraint) -> (u8, Option<String>) {
    match *c {
        Constraint::AsSoonAsPossible => (0, None),
        Constraint::MustStartOn(d) => (2, Some(dt(d, 8))),
        Constraint::MustFinishOn(d) => (3, Some(dt(d, 17))),
        Constraint::StartNoEarlierThan(d) => (4, Some(dt(d, 8))),
        Constraint::StartNoLaterThan(d) => (5, Some(dt(d, 8))),
        Constraint::FinishNoEarlierThan(d) => (6, Some(dt(d, 17))),
        Constraint::FinishNoLaterThan(d) => (7, Some(dt(d, 17))),
    }
}

fn link_type(k: LinkKind) -> u8 {
    match k {
        LinkKind::FinishToFinish => 0,
        LinkKind::FinishToStart => 1,
        LinkKind::StartToFinish => 2,
        LinkKind::StartToStart => 3,
    }
}

fn working_times(x: &mut Xml) {
    x.open("WorkingTimes");
    for (from, to) in [("08:00:00", "12:00:00"), ("13:00:00", "17:00:00")] {
        x.open("WorkingTime");
        x.leaf("FromTime", from);
        x.leaf("ToTime", to);
        x.close("WorkingTime");
    }
    x.close("WorkingTimes");
}

pub fn export(doc: &Document) -> String {
    let p = doc.project();
    let s = doc.schedule();
    let cal = &p.calendar;
    let per_week = cal.working_weekdays().iter().filter(|w| **w).count() as i64;
    let mut x = Xml {
        out: String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n"),
        depth: 0,
    };
    x.out.push_str(&format!("<Project xmlns=\"{NAMESPACE}\">\n"));
    x.depth = 1;
    x.leaf("SaveVersion", 14);
    x.leaf("Name", format!("{}.xml", p.name));
    x.leaf("Title", &p.name);
    x.leaf("ScheduleFromStart", 1);
    x.leaf("StartDate", dt(s.project_start, 8));
    x.leaf("FinishDate", dt(s.project_finish, 17));
    x.leaf("FYStartDate", 1);
    x.leaf("CriticalSlackLimit", 0);
    x.leaf("CalendarUID", 1);
    x.leaf("DefaultStartTime", "08:00:00");
    x.leaf("DefaultFinishTime", "17:00:00");
    x.leaf("MinutesPerDay", MINUTES_PER_DAY);
    x.leaf("MinutesPerWeek", MINUTES_PER_DAY * per_week);
    x.leaf("DaysPerMonth", 20);
    x.leaf("DefaultTaskType", 0);
    x.leaf("DurationFormat", 7);
    x.leaf("WorkFormat", 2);
    x.leaf("HonorConstraints", 0);

    // Calendar: DayType 1 = Sunday … 7 = Saturday.
    x.open("Calendars");
    x.open("Calendar");
    x.leaf("UID", 1);
    x.leaf("Name", "Standard");
    x.leaf("IsBaseCalendar", 1);
    x.leaf("BaseCalendarUID", -1);
    x.open("WeekDays");
    let wd = cal.working_weekdays();
    for day_type in 1..=7usize {
        let working = wd[(day_type + 5) % 7];
        x.open("WeekDay");
        x.leaf("DayType", day_type);
        x.leaf("DayWorking", bool01(working));
        if working {
            working_times(&mut x);
        }
        x.close("WeekDay");
    }
    x.close("WeekDays");
    if !cal.holidays().is_empty() {
        x.open("Exceptions");
        for h in cal.holidays() {
            x.open("Exception");
            x.leaf("EnteredByOccurrences", 0);
            x.open("TimePeriod");
            x.leaf("FromDate", dt(*h, 0));
            x.leaf("ToDate", format!("{}T23:59:00", h.format("%Y-%m-%d")));
            x.close("TimePeriod");
            x.leaf("Occurrences", 1);
            x.leaf("Name", "Holiday");
            x.leaf("Type", 1);
            x.leaf("DayWorking", 0);
            x.close("Exception");
        }
        x.close("Exceptions");
    }
    x.close("Calendar");
    x.close("Calendars");

    // Tasks: UID 0 is the project summary task MS Project expects.
    let wbs = p.wbs_codes();
    x.open("Tasks");
    x.open("Task");
    x.leaf("UID", 0);
    x.leaf("ID", 0);
    x.leaf("Name", &p.name);
    x.leaf("Type", 1);
    x.leaf("IsNull", 0);
    x.leaf("WBS", 0);
    x.leaf("OutlineNumber", 0);
    x.leaf("OutlineLevel", 0);
    x.leaf("Start", dt(s.project_start, 8));
    x.leaf("Finish", dt(s.project_finish, 17));
    x.leaf(
        "Duration",
        duration(cal.working_days_between(s.project_start, s.project_finish)),
    );
    x.leaf("DurationFormat", 7);
    x.leaf("Milestone", 0);
    x.leaf("Summary", 1);
    x.close("Task");
    for (pos, t) in p.tasks.iter().enumerate() {
        let times = &s.times[pos];
        let summary = p.is_summary(pos);
        let milestone = !summary && t.duration == 0;
        let manual = t.mode == ScheduleMode::Manual && !summary;
        let finish = if milestone {
            dt(times.start, 8)
        } else {
            dt(times.finish, 17)
        };
        x.open("Task");
        x.leaf("UID", t.id.0);
        x.leaf("ID", pos + 1);
        x.leaf("Name", &t.name);
        x.leaf("Active", 1);
        x.leaf("Manual", bool01(manual));
        x.leaf("Type", 0);
        x.leaf("IsNull", 0);
        x.leaf("WBS", &wbs[pos]);
        x.leaf("OutlineNumber", &wbs[pos]);
        x.leaf("OutlineLevel", t.level + 1);
        x.leaf("Priority", 500);
        x.leaf("Start", dt(times.start, 8));
        x.leaf("Finish", &finish);
        x.leaf("Duration", duration(i64::from(t.duration)));
        if manual {
            x.leaf("ManualStart", dt(times.start, 8));
            x.leaf("ManualFinish", &finish);
            x.leaf("ManualDuration", duration(i64::from(t.duration)));
        }
        x.leaf("DurationFormat", 7);
        x.leaf("Milestone", bool01(milestone));
        x.leaf("Summary", bool01(summary));
        x.leaf("Critical", bool01(times.critical));
        x.leaf("TotalSlack", times.total_slack() * MINUTES_PER_DAY * 10);
        x.leaf("PercentComplete", t.percent_complete);
        let (ctype, cdate) = constraint_parts(&t.constraint);
        x.leaf("ConstraintType", ctype);
        if let Some(d) = cdate {
            x.leaf("ConstraintDate", d);
        }
        if let Some(d) = t.deadline {
            x.leaf("Deadline", dt(d, 17));
        }
        if !t.notes.is_empty() {
            x.leaf("Notes", &t.notes);
        }
        for l in p.links_into(t.id) {
            x.open("PredecessorLink");
            x.leaf("PredecessorUID", l.pred.0);
            x.leaf("Type", link_type(l.kind));
            x.leaf("CrossProject", 0);
            x.leaf("LinkLag", i64::from(l.lag) * MINUTES_PER_DAY * 10);
            x.leaf("LagFormat", 7);
            x.close("PredecessorLink");
        }
        for (slot, b) in &p.baselines {
            if let Some(e) = b.entries.get(&t.id) {
                x.open("Baseline");
                x.leaf("Number", slot);
                x.leaf("Start", dt(e.start, 8));
                x.leaf(
                    "Finish",
                    if e.duration == 0 {
                        dt(e.start, 8)
                    } else {
                        dt(e.finish, 17)
                    },
                );
                x.leaf("Duration", duration(i64::from(e.duration)));
                x.leaf("DurationFormat", 7);
                x.close("Baseline");
            }
        }
        x.close("Task");
    }
    x.close("Tasks");

    x.open("Resources");
    for (i, r) in p.resources.iter().enumerate() {
        x.open("Resource");
        x.leaf("UID", r.id.0);
        x.leaf("ID", i + 1);
        x.leaf("Name", &r.name);
        x.leaf("Type", 1);
        x.leaf("IsNull", 0);
        if !r.initials.is_empty() {
            x.leaf("Initials", &r.initials);
        }
        x.leaf("MaxUnits", format!("{:.2}", f64::from(r.max_units) / 100.0));
        x.close("Resource");
    }
    x.close("Resources");

    x.open("Assignments");
    for (i, a) in p.assignments.iter().enumerate() {
        let Some(pos) = p.position(a.task) else { continue };
        let times = &s.times[pos];
        let hours = i64::from(p.tasks[pos].duration) * MINUTES_PER_DAY / 60 * i64::from(a.units) / 100;
        x.open("Assignment");
        x.leaf("UID", i + 1);
        x.leaf("TaskUID", a.task.0);
        x.leaf("ResourceUID", a.resource.0);
        x.leaf("Finish", dt(times.finish, 17));
        x.leaf("Start", dt(times.start, 8));
        x.leaf("Units", format!("{:.2}", f64::from(a.units) / 100.0));
        x.leaf("Work", format!("PT{hours}H0M0S"));
        x.close("Assignment");
    }
    x.close("Assignments");
    x.depth = 0;
    x.out.push_str("</Project>\n");
    x.out
}

// ------------------------------------------------------------------ import

fn child<'a, 'i>(n: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && c.tag_name().name() == name)
}

fn children<'a, 'i: 'a>(n: Node<'a, 'i>, name: &'a str) -> impl Iterator<Item = Node<'a, 'i>> + 'a {
    n.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}

fn text<'a>(n: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(n, name)
        .and_then(|c| c.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn num<T: std::str::FromStr>(n: Node<'_, '_>, name: &str) -> Option<T> {
    text(n, name).and_then(|s| s.parse().ok())
}

fn flag(n: Node<'_, '_>, name: &str) -> bool {
    matches!(text(n, name), Some("1") | Some("true"))
}

fn date(n: Node<'_, '_>, name: &str) -> Option<NaiveDate> {
    text(n, name).and_then(|s| NaiveDate::parse_from_str(s.get(..10)?, "%Y-%m-%d").ok())
}

/// `PT40H0M0S`, `P5DT0H0M0S`, `PT7H30M0S` → working days (rounded).
fn parse_duration(s: &str, minutes_per_day: i64) -> Option<u32> {
    let s = s.trim().trim_start_matches('-').strip_prefix('P')?;
    let (date_part, time_part) = s.split_once('T').unwrap_or((s, ""));
    let mut minutes = 0f64;
    let mut take = |part: &str, units: &[(char, f64)]| -> Option<()> {
        let mut num = String::new();
        for c in part.chars() {
            if c.is_ascii_digit() || c == '.' {
                num.push(c);
            } else {
                let factor = units.iter().find(|(u, _)| *u == c)?.1;
                minutes += num.parse::<f64>().ok()? * factor;
                num.clear();
            }
        }
        Some(())
    };
    take(
        date_part,
        &[
            ('D', minutes_per_day as f64),
            ('W', minutes_per_day as f64 * 5.0),
            ('Y', 0.0),
            ('M', minutes_per_day as f64 * 20.0),
        ],
    )?;
    take(time_part, &[('H', 60.0), ('M', 1.0), ('S', 1.0 / 60.0)])?;
    Some((minutes / minutes_per_day as f64).round().max(0.0) as u32)
}

struct XTask {
    uid: i64,
    name: String,
    level: i64,
    duration: u32,
    start: Option<NaiveDate>,
    manual: bool,
    percent: u8,
    constraint: Constraint,
    deadline: Option<NaiveDate>,
    notes: String,
    preds: Vec<(i64, LinkKind, i32)>,
    baselines: Vec<(u8, BaselineEntry)>,
}

fn read_calendar(root: Node<'_, '_>, uid: Option<i64>, warnings: &mut Vec<String>) -> Calendar {
    let calendars: Vec<Node> = child(root, "Calendars")
        .map(|c| children(c, "Calendar").collect())
        .unwrap_or_default();
    let by_uid = |u: i64| calendars.iter().copied().find(|c| num::<i64>(*c, "UID") == Some(u));
    let Some(cal) = uid.and_then(by_uid).or_else(|| calendars.first().copied()) else {
        return Calendar::standard();
    };
    let mut weekdays = Calendar::standard().working_weekdays();
    // Days not defined here are inherited from the base calendar.
    let mut chain = vec![cal];
    if let Some(base) = num::<i64>(cal, "BaseCalendarUID").filter(|b| *b >= 0).and_then(by_uid) {
        chain.insert(0, base);
    }
    let mut holidays = Vec::new();
    let add_range = |from: NaiveDate, to: NaiveDate, holidays: &mut Vec<NaiveDate>| {
        let mut d = from;
        let mut n = 0;
        while d <= to && n < 3660 {
            holidays.push(d);
            d += TimeDelta::days(1);
            n += 1;
        }
    };
    for c in chain {
        if let Some(wds) = child(c, "WeekDays") {
            for wd in children(wds, "WeekDay") {
                let day_type: i64 = num(wd, "DayType").unwrap_or(-1);
                let working = flag(wd, "DayWorking");
                if (1..=7).contains(&day_type) {
                    weekdays[((day_type + 5) % 7) as usize] = working;
                } else if day_type == 0 && !working {
                    // Pre-2007 exception format.
                    if let Some(tp) = child(wd, "TimePeriod")
                        && let (Some(f), Some(t)) = (date(tp, "FromDate"), date(tp, "ToDate"))
                    {
                        add_range(f, t, &mut holidays);
                    }
                }
            }
        }
        if let Some(exs) = child(c, "Exceptions") {
            for ex in children(exs, "Exception") {
                if flag(ex, "DayWorking") {
                    continue;
                }
                if num::<i64>(ex, "Occurrences").unwrap_or(1) > 1 {
                    let name = text(ex, "Name").unwrap_or("?");
                    warnings.push(format!(
                        "Recurring calendar exception '{name}' imported as a single date range"
                    ));
                }
                if let Some(tp) = child(ex, "TimePeriod")
                    && let (Some(f), Some(t)) = (date(tp, "FromDate"), date(tp, "ToDate"))
                {
                    add_range(f, t, &mut holidays);
                }
            }
        }
    }
    Calendar::new(weekdays, holidays).unwrap_or_else(|_| {
        warnings.push("The calendar has no working days; using Monday–Friday".to_string());
        Calendar::standard()
    })
}

pub fn import(xml: &str, default_name: &str, today: NaiveDate) -> Result<ImportResult, IoError> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| IoError::Xml(e.to_string()))?;
    let root = doc.root_element();
    if root.tag_name().name() != "Project" {
        return Err(IoError::Xml("this is not a Microsoft Project XML file".into()));
    }
    let mut warnings = Vec::new();
    let mpd: i64 = num(root, "MinutesPerDay")
        .filter(|m: &i64| *m > 0)
        .unwrap_or(MINUTES_PER_DAY);
    let name = text(root, "Title")
        .or_else(|| text(root, "Name").map(|n| n.trim_end_matches(".xml").trim_end_matches(".mpp")))
        .unwrap_or(default_name)
        .to_string();
    let calendar = read_calendar(root, num(root, "CalendarUID"), &mut warnings);

    let mut tasks: Vec<XTask> = Vec::new();
    if let Some(ts) = child(root, "Tasks") {
        for t in children(ts, "Task") {
            let level: i64 = num(t, "OutlineLevel").unwrap_or(1);
            if flag(t, "IsNull") || level == 0 || (num::<i64>(t, "UID") == Some(0) && flag(t, "Summary")) {
                continue;
            }
            let uid: i64 = num(t, "UID").ok_or_else(|| IoError::Xml("a task has no UID".into()))?;
            let name = text(t, "Name").unwrap_or("").to_string();
            let manual = flag(t, "Manual");
            let milestone = flag(t, "Milestone");
            let dur_text = if manual {
                text(t, "ManualDuration").or_else(|| text(t, "Duration"))
            } else {
                text(t, "Duration")
            };
            let duration = if milestone {
                0
            } else {
                dur_text.and_then(|d| parse_duration(d, mpd)).unwrap_or(1)
            };
            let start = if manual {
                date(t, "ManualStart").or_else(|| date(t, "Start"))
            } else {
                date(t, "Start")
            };
            let cdate = date(t, "ConstraintDate");
            let constraint = match (num::<u8>(t, "ConstraintType").unwrap_or(0), cdate) {
                (2, Some(d)) => Constraint::MustStartOn(d),
                (3, Some(d)) => Constraint::MustFinishOn(d),
                (4, Some(d)) => Constraint::StartNoEarlierThan(d),
                (5, Some(d)) => Constraint::StartNoLaterThan(d),
                (6, Some(d)) => Constraint::FinishNoEarlierThan(d),
                (7, Some(d)) => Constraint::FinishNoLaterThan(d),
                (1, _) => {
                    warnings.push(format!(
                        "'{name}': 'As late as possible' imported as 'As soon as possible'"
                    ));
                    Constraint::AsSoonAsPossible
                }
                _ => Constraint::AsSoonAsPossible,
            };
            let mut preds = Vec::new();
            for pl in children(t, "PredecessorLink") {
                let Some(pred) = num::<i64>(pl, "PredecessorUID") else {
                    continue;
                };
                if flag(pl, "CrossProject") {
                    warnings.push(format!("'{name}': link to another project skipped"));
                    continue;
                }
                let kind = match num::<u8>(pl, "Type").unwrap_or(1) {
                    0 => LinkKind::FinishToFinish,
                    2 => LinkKind::StartToFinish,
                    3 => LinkKind::StartToStart,
                    _ => LinkKind::FinishToStart,
                };
                let raw: i64 = num(pl, "LinkLag").unwrap_or(0);
                let format: i64 = num(pl, "LagFormat").unwrap_or(7);
                let lag = if matches!(format, 19 | 20 | 51 | 52) {
                    if raw != 0 {
                        warnings.push(format!("'{name}': percentage lag imported as 0 days"));
                    }
                    0
                } else {
                    (raw as f64 / 10.0 / mpd as f64).round() as i32
                };
                preds.push((pred, kind, lag));
            }
            let mut baselines = Vec::new();
            for b in children(t, "Baseline") {
                let slot: u8 = num(b, "Number").unwrap_or(0);
                if let (Some(s), Some(f)) = (date(b, "Start"), date(b, "Finish"))
                    && slot < BASELINE_SLOTS
                {
                    let duration = text(b, "Duration").and_then(|d| parse_duration(d, mpd)).unwrap_or(0);
                    baselines.push((
                        slot,
                        BaselineEntry {
                            start: s,
                            finish: f,
                            duration,
                        },
                    ));
                }
            }
            tasks.push(XTask {
                uid,
                name,
                level: level - 1,
                duration,
                start,
                manual,
                percent: num::<f64>(t, "PercentComplete").map_or(0, |p| p.round().clamp(0.0, 100.0) as u8),
                constraint,
                deadline: date(t, "Deadline"),
                notes: text(t, "Notes").unwrap_or("").to_string(),
                preds,
                baselines,
            });
        }
    }
    if tasks.is_empty() {
        return Err(IoError::Empty);
    }

    let start = calendar.next_working(
        date(root, "StartDate")
            .or_else(|| tasks.iter().filter_map(|t| t.start).min())
            .unwrap_or(today),
    );
    let mut data = Project::new(name, start).data().clone();
    data.calendar = calendar;
    let mut uid_to_task: HashMap<i64, TaskId> = HashMap::new();
    let mut prev_level = -1i64;
    for (i, xt) in tasks.iter().enumerate() {
        let id = TaskId(i as u64 + 1);
        uid_to_task.insert(xt.uid, id);
        let level = xt.level.clamp(0, prev_level + 1);
        prev_level = level;
        let mut t = Task::new(id, xt.name.clone(), xt.start.unwrap_or(start), xt.duration);
        t.level = level as u32;
        t.mode = if xt.manual {
            ScheduleMode::Manual
        } else {
            ScheduleMode::Auto
        };
        t.percent_complete = xt.percent;
        t.constraint = xt.constraint;
        t.deadline = xt.deadline;
        t.notes = xt.notes.clone();
        data.tasks.push(t);
    }
    data.next_id = tasks.len() as u64 + 1;
    let mut project = Project::from_data(data).map_err(|e| IoError::Invalid(e.to_string()))?;

    for xt in &tasks {
        let succ = uid_to_task[&xt.uid];
        for &(pred_uid, kind, lag) in &xt.preds {
            let Some(&pred) = uid_to_task.get(&pred_uid) else {
                warnings.push(format!("'{}': predecessor UID {pred_uid} not found", xt.name));
                continue;
            };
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
                Some(p) => warnings.push(format!("'{}': link skipped ({p})", xt.name)),
            }
        }
    }

    let mut res_map: HashMap<i64, ResourceId> = HashMap::new();
    if let Some(rs) = child(root, "Resources") {
        for r in children(rs, "Resource") {
            let Some(name) = text(r, "Name") else { continue };
            if flag(r, "IsNull") {
                continue;
            }
            match num::<u8>(r, "Type").unwrap_or(1) {
                1 => {}
                _ => {
                    warnings.push(format!("Material/cost resource '{name}' skipped"));
                    continue;
                }
            }
            let id = ResourceId(project.alloc_id());
            let max_units = num::<f64>(r, "MaxUnits").map_or(100, |m| (m * 100.0).round().max(1.0) as u32);
            let at = project.resources.len();
            Op::InsertResource {
                at,
                resource: Resource {
                    id,
                    name: name.to_string(),
                    initials: text(r, "Initials").unwrap_or("").to_string(),
                    max_units,
                },
            }
            .apply(&mut project)
            .map_err(|e| IoError::Invalid(e.to_string()))?;
            if let Some(uid) = num::<i64>(r, "UID") {
                res_map.insert(uid, id);
            }
        }
    }
    if let Some(asg) = child(root, "Assignments") {
        for a in children(asg, "Assignment") {
            let (Some(t), Some(r)) = (num::<i64>(a, "TaskUID"), num::<i64>(a, "ResourceUID")) else {
                continue;
            };
            let (Some(&task), Some(&resource)) = (uid_to_task.get(&t), res_map.get(&r)) else {
                continue;
            };
            let pos = project.position(task).expect("mapped task");
            if project.is_summary(pos)
                || project
                    .assignments
                    .iter()
                    .any(|x| x.task == task && x.resource == resource)
            {
                continue;
            }
            let units = num::<f64>(a, "Units").map_or(100, |u| (u * 100.0).round().max(1.0) as u32);
            Op::AddAssignment(Assignment { task, resource, units })
                .apply(&mut project)
                .map_err(|e| IoError::Invalid(e.to_string()))?;
        }
    }

    let mut baselines: HashMap<u8, HashMap<TaskId, BaselineEntry>> = HashMap::new();
    for xt in &tasks {
        for (slot, e) in &xt.baselines {
            baselines.entry(*slot).or_default().insert(uid_to_task[&xt.uid], *e);
        }
    }
    for (slot, entries) in baselines {
        let name = if slot == 0 {
            "Baseline".to_string()
        } else {
            format!("Baseline {slot}")
        };
        Op::SetBaseline {
            slot,
            baseline: Some(Baseline {
                name,
                saved_on: today,
                entries,
            }),
        }
        .apply(&mut project)
        .map_err(|e| IoError::Invalid(e.to_string()))?;
    }

    Ok(ImportResult { project, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("PT40H0M0S", 480), Some(5));
        assert_eq!(parse_duration("P2DT0H0M0S", 480), Some(2));
        assert_eq!(parse_duration("PT4H0M0S", 480), Some(1));
        assert_eq!(parse_duration("PT0H0M0S", 480), Some(0));
        assert_eq!(parse_duration("garbage", 480), None);
    }

    #[test]
    fn reads_ms_project_style_file() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Project xmlns="http://schemas.microsoft.com/project">
  <Title>Office move</Title>
  <StartDate>2026-11-16T08:00:00</StartDate>
  <MinutesPerDay>480</MinutesPerDay>
  <CalendarUID>3</CalendarUID>
  <Calendars>
    <Calendar><UID>1</UID><Name>Standard</Name><IsBaseCalendar>1</IsBaseCalendar><BaseCalendarUID>-1</BaseCalendarUID>
      <WeekDays>
        <WeekDay><DayType>1</DayType><DayWorking>0</DayWorking></WeekDay>
        <WeekDay><DayType>7</DayType><DayWorking>0</DayWorking></WeekDay>
      </WeekDays>
    </Calendar>
    <Calendar><UID>3</UID><Name>Project</Name><IsBaseCalendar>0</IsBaseCalendar><BaseCalendarUID>1</BaseCalendarUID>
      <Exceptions><Exception><TimePeriod><FromDate>2026-11-26T00:00:00</FromDate><ToDate>2026-11-27T23:59:00</ToDate></TimePeriod><Occurrences>1</Occurrences><DayWorking>0</DayWorking></Exception></Exceptions>
    </Calendar>
  </Calendars>
  <Tasks>
    <Task><UID>0</UID><ID>0</ID><Name>Office move</Name><OutlineLevel>0</OutlineLevel><Summary>1</Summary></Task>
    <Task><UID>7</UID><ID>1</ID><Name>Pack &amp; label</Name><OutlineLevel>1</OutlineLevel><Duration>PT24H0M0S</Duration><Start>2026-11-16T08:00:00</Start><PercentComplete>50</PercentComplete></Task>
    <Task><UID>9</UID><ID>2</ID><Name>Move</Name><OutlineLevel>1</OutlineLevel><Duration>PT16H0M0S</Duration>
      <PredecessorLink><PredecessorUID>7</PredecessorUID><Type>1</Type><LinkLag>4800</LinkLag><LagFormat>7</LagFormat></PredecessorLink></Task>
    <Task><UID>12</UID><ID>3</ID><Name>Done</Name><OutlineLevel>1</OutlineLevel><Milestone>1</Milestone><Duration>PT0H0M0S</Duration>
      <PredecessorLink><PredecessorUID>9</PredecessorUID></PredecessorLink></Task>
  </Tasks>
  <Resources>
    <Resource><UID>0</UID><ID>0</ID><IsNull>0</IsNull></Resource>
    <Resource><UID>1</UID><ID>1</ID><Name>Movers Inc</Name><Type>1</Type><MaxUnits>3.00</MaxUnits></Resource>
  </Resources>
  <Assignments>
    <Assignment><UID>1</UID><TaskUID>9</TaskUID><ResourceUID>1</ResourceUID><Units>2</Units></Assignment>
    <Assignment><UID>2</UID><TaskUID>9</TaskUID><ResourceUID>-65535</ResourceUID><Units>1</Units></Assignment>
  </Assignments>
</Project>"#;
        let r = import(xml, "x", d(1, 1)).unwrap();
        let p = r.project;
        assert_eq!(p.name, "Office move");
        assert_eq!(p.tasks.len(), 3);
        assert_eq!(p.tasks[0].name, "Pack & label");
        assert_eq!(p.tasks[0].duration, 3);
        assert_eq!(p.tasks[2].duration, 0);
        assert_eq!(p.links.len(), 2);
        assert_eq!(p.links[0].lag, 1);
        assert_eq!(p.resources[0].max_units, 300);
        assert_eq!(p.assignments[0].units, 200);
        assert!(!p.calendar.is_working(d(11, 26)) && !p.calendar.is_working(d(11, 22)));
        // Pack Mon–Wed, 1 day lag, Move Fri + Mon, milestone Tue.
        let doc = Document::new(p);
        let s = doc.schedule();
        assert_eq!(s.times[1].start, d(11, 20));
        assert_eq!(s.times[1].finish, d(11, 23));
        assert_eq!(s.times[2].start, d(11, 24));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }
}
