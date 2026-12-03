//! `.hgantt` project files: a SQLite database.
//!
//! Saving writes a complete new database next to the target and atomically renames it
//! over the old file, so a crash mid-save never corrupts an existing project.
//! The schema version is kept in `PRAGMA user_version`; older files are migrated on load.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use gantt_core::calendar::Calendar;
use gantt_core::model::{
    Assignment, Baseline, BaselineEntry, Constraint, Link, LinkId, LinkKind, ModelError, Project, ProjectData,
    Resource, ResourceId, ScheduleMode, Task, TaskId,
};
use rusqlite::{Connection, OpenFlags, params};

pub mod recovery;
pub mod sync;

/// File extension (without the dot).
pub const EXTENSION: &str = "hgantt";
/// 'HGNT' — identifies Horizon Gantt files.
const APPLICATION_ID: i32 = 0x4847_4E54;
const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("this is not a Horizon Gantt file")]
    NotAProjectFile,
    #[error("this file was made by a newer version of Horizon Gantt (format {0})")]
    TooNew(i32),
    #[error("the file is damaged: {0}")]
    Corrupt(String),
    #[error("the file contains an invalid project: {0}")]
    Model(#[from] ModelError),
}

const SCHEMA: &str = "
CREATE TABLE project (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    name TEXT NOT NULL,
    start_date TEXT NOT NULL,
    next_id INTEGER NOT NULL,
    working_weekdays TEXT NOT NULL
);
CREATE TABLE holidays (date TEXT PRIMARY KEY);
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL UNIQUE,
    level INTEGER NOT NULL,
    name TEXT NOT NULL,
    mode TEXT NOT NULL,
    start_date TEXT NOT NULL,
    duration INTEGER NOT NULL,
    percent_complete INTEGER NOT NULL,
    constraint_kind TEXT NOT NULL,
    constraint_date TEXT,
    deadline TEXT,
    notes TEXT NOT NULL,
    collapsed INTEGER NOT NULL
);
CREATE TABLE links (
    id INTEGER PRIMARY KEY,
    pred INTEGER NOT NULL REFERENCES tasks(id),
    succ INTEGER NOT NULL REFERENCES tasks(id),
    kind TEXT NOT NULL,
    lag INTEGER NOT NULL
);
CREATE TABLE resources (
    id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    initials TEXT NOT NULL,
    max_units INTEGER NOT NULL
);
CREATE TABLE assignments (
    task INTEGER NOT NULL REFERENCES tasks(id),
    resource INTEGER NOT NULL REFERENCES resources(id),
    units INTEGER NOT NULL,
    PRIMARY KEY (task, resource)
);
CREATE TABLE baselines (
    slot INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    saved_on TEXT NOT NULL
);
CREATE TABLE baseline_entries (
    slot INTEGER NOT NULL REFERENCES baselines(slot),
    task INTEGER NOT NULL,
    start_date TEXT NOT NULL,
    finish_date TEXT NOT NULL,
    duration INTEGER NOT NULL,
    PRIMARY KEY (slot, task)
);
";

fn date_str(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn parse_date(s: &str) -> Result<NaiveDate, StoreError> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|_| StoreError::Corrupt(format!("bad date '{s}'")))
}

fn constraint_parts(c: Constraint) -> (&'static str, Option<String>) {
    let kind = match c {
        Constraint::AsSoonAsPossible => "ASAP",
        Constraint::StartNoEarlierThan(_) => "SNET",
        Constraint::StartNoLaterThan(_) => "SNLT",
        Constraint::FinishNoEarlierThan(_) => "FNET",
        Constraint::FinishNoLaterThan(_) => "FNLT",
        Constraint::MustStartOn(_) => "MSO",
        Constraint::MustFinishOn(_) => "MFO",
    };
    (kind, c.date().map(date_str))
}

fn constraint_from(kind: &str, date: Option<String>) -> Result<Constraint, StoreError> {
    if kind == "ASAP" {
        return Ok(Constraint::AsSoonAsPossible);
    }
    let d = parse_date(&date.ok_or_else(|| StoreError::Corrupt("constraint without date".into()))?)?;
    Ok(match kind {
        "SNET" => Constraint::StartNoEarlierThan(d),
        "SNLT" => Constraint::StartNoLaterThan(d),
        "FNET" => Constraint::FinishNoEarlierThan(d),
        "FNLT" => Constraint::FinishNoLaterThan(d),
        "MSO" => Constraint::MustStartOn(d),
        "MFO" => Constraint::MustFinishOn(d),
        other => return Err(StoreError::Corrupt(format!("unknown constraint '{other}'"))),
    })
}

fn temp_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Saves the project to `path` atomically.
pub fn save(project: &Project, path: &Path) -> Result<(), StoreError> {
    let tmp = temp_path(path);
    if tmp.exists() {
        std::fs::remove_file(&tmp)?;
    }
    {
        let mut conn = Connection::open(&tmp)?;
        conn.pragma_update(None, "application_id", APPLICATION_ID)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        write_project(&tx, project)?;
        tx.commit()?;
        conn.close().map_err(|(_, e)| e)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn write_project(tx: &rusqlite::Transaction, p: &ProjectData) -> Result<(), StoreError> {
    let weekdays: String = p
        .calendar
        .working_weekdays()
        .iter()
        .map(|w| if *w { '1' } else { '0' })
        .collect();
    tx.execute(
        "INSERT INTO project (id, name, start_date, next_id, working_weekdays) VALUES (1, ?1, ?2, ?3, ?4)",
        params![p.name, date_str(p.start), p.next_id as i64, weekdays],
    )?;
    {
        let mut st = tx.prepare("INSERT INTO holidays (date) VALUES (?1)")?;
        for h in p.calendar.holidays() {
            st.execute([date_str(*h)])?;
        }
    }
    {
        let mut st = tx.prepare(
            "INSERT INTO tasks (id, position, level, name, mode, start_date, duration, percent_complete,
             constraint_kind, constraint_date, deadline, notes, collapsed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for (pos, t) in p.tasks.iter().enumerate() {
            let (ck, cd) = constraint_parts(t.constraint);
            st.execute(params![
                t.id.0 as i64,
                pos as i64,
                t.level,
                t.name,
                match t.mode {
                    ScheduleMode::Auto => "auto",
                    ScheduleMode::Manual => "manual",
                },
                date_str(t.start),
                t.duration,
                t.percent_complete,
                ck,
                cd,
                t.deadline.map(date_str),
                t.notes,
                t.collapsed,
            ])?;
        }
    }
    {
        let mut st = tx.prepare("INSERT INTO links (id, pred, succ, kind, lag) VALUES (?1, ?2, ?3, ?4, ?5)")?;
        for l in &p.links {
            st.execute(params![
                l.id.0 as i64,
                l.pred.0 as i64,
                l.succ.0 as i64,
                l.kind.code(),
                l.lag
            ])?;
        }
    }
    {
        let mut st =
            tx.prepare("INSERT INTO resources (id, position, name, initials, max_units) VALUES (?1, ?2, ?3, ?4, ?5)")?;
        for (pos, r) in p.resources.iter().enumerate() {
            st.execute(params![r.id.0 as i64, pos as i64, r.name, r.initials, r.max_units])?;
        }
    }
    {
        let mut st = tx.prepare("INSERT INTO assignments (task, resource, units) VALUES (?1, ?2, ?3)")?;
        for a in &p.assignments {
            st.execute(params![a.task.0 as i64, a.resource.0 as i64, a.units])?;
        }
    }
    {
        let mut bl = tx.prepare("INSERT INTO baselines (slot, name, saved_on) VALUES (?1, ?2, ?3)")?;
        let mut be = tx.prepare(
            "INSERT INTO baseline_entries (slot, task, start_date, finish_date, duration) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (slot, b) in &p.baselines {
            bl.execute(params![slot, b.name, date_str(b.saved_on)])?;
            for (task, e) in &b.entries {
                be.execute(params![
                    slot,
                    task.0 as i64,
                    date_str(e.start),
                    date_str(e.finish),
                    e.duration
                ])?;
            }
        }
    }
    Ok(())
}

/// Opens a `.hgantt` file.
pub fn load(path: &Path) -> Result<Project, StoreError> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let app_id: i32 = conn
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .map_err(|_| StoreError::NotAProjectFile)?;
    if app_id != APPLICATION_ID {
        return Err(StoreError::NotAProjectFile);
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoreError::TooNew(version));
    }
    // Future: migrate older versions here (read-only connection → migrate in memory).
    read_project(&conn)
}

fn read_project(conn: &Connection) -> Result<Project, StoreError> {
    let (name, start, next_id, weekdays): (String, String, i64, String) = conn.query_row(
        "SELECT name, start_date, next_id, working_weekdays FROM project WHERE id = 1",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    let wd: Vec<bool> = weekdays.chars().map(|c| c == '1').collect();
    let wd: [bool; 7] = wd
        .try_into()
        .map_err(|_| StoreError::Corrupt("bad working weekdays".into()))?;
    let holidays = conn
        .prepare("SELECT date FROM holidays")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|s| parse_date(&s?))
        .collect::<Result<Vec<_>, _>>()?;
    let calendar = Calendar::new(wd, holidays).map_err(|e| StoreError::Corrupt(e.to_string()))?;

    type TaskRow = (
        i64,
        u32,
        String,
        String,
        String,
        u32,
        u8,
        String,
        Option<String>,
        Option<String>,
        String,
        bool,
    );
    let mut tasks = Vec::new();
    let rows = conn
        .prepare(
            "SELECT id, level, name, mode, start_date, duration, percent_complete, constraint_kind,
             constraint_date, deadline, notes, collapsed FROM tasks ORDER BY position",
        )?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
            ))
        })?
        .collect::<Result<Vec<TaskRow>, _>>()?;
    for (id, level, name, mode, start, duration, pct, ck, cd, deadline, notes, collapsed) in rows {
        tasks.push(Task {
            id: TaskId(id as u64),
            name,
            level,
            mode: if mode == "manual" {
                ScheduleMode::Manual
            } else {
                ScheduleMode::Auto
            },
            start: parse_date(&start)?,
            duration,
            percent_complete: pct,
            constraint: constraint_from(&ck, cd)?,
            deadline: deadline.as_deref().map(parse_date).transpose()?,
            notes,
            collapsed,
        });
    }

    let links = conn
        .prepare("SELECT id, pred, succ, kind, lag FROM links ORDER BY id")?
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
                r.get(4)?,
            ))
        })?
        .map(|row| {
            let (id, pred, succ, kind, lag) = row?;
            Ok(Link {
                id: LinkId(id as u64),
                pred: TaskId(pred as u64),
                succ: TaskId(succ as u64),
                kind: LinkKind::from_code(&kind)
                    .ok_or_else(|| StoreError::Corrupt(format!("unknown link type '{kind}'")))?,
                lag,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;

    let resources = conn
        .prepare("SELECT id, name, initials, max_units FROM resources ORDER BY position")?
        .query_map([], |r| {
            Ok(Resource {
                id: ResourceId(r.get::<_, i64>(0)? as u64),
                name: r.get(1)?,
                initials: r.get(2)?,
                max_units: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let assignments = conn
        .prepare("SELECT task, resource, units FROM assignments")?
        .query_map([], |r| {
            Ok(Assignment {
                task: TaskId(r.get::<_, i64>(0)? as u64),
                resource: ResourceId(r.get::<_, i64>(1)? as u64),
                units: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut baselines = BTreeMap::new();
    let heads = conn
        .prepare("SELECT slot, name, saved_on FROM baselines")?
        .query_map([], |r| {
            Ok((r.get::<_, u8>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    for (slot, name, saved_on) in heads {
        let mut entries = HashMap::new();
        let rows = conn
            .prepare("SELECT task, start_date, finish_date, duration FROM baseline_entries WHERE slot = ?1")?
            .query_map([slot], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (task, s, f, duration) in rows {
            entries.insert(
                TaskId(task as u64),
                BaselineEntry {
                    start: parse_date(&s)?,
                    finish: parse_date(&f)?,
                    duration,
                },
            );
        }
        baselines.insert(
            slot,
            Baseline {
                name,
                saved_on: parse_date(&saved_on)?,
                entries,
            },
        );
    }

    Ok(Project::from_data(ProjectData {
        name,
        start: parse_date(&start)?,
        calendar,
        tasks,
        links,
        resources,
        assignments,
        baselines,
        next_id: next_id as u64,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gantt_core::Document;

    #[test]
    fn save_and_load_round_trip() {
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        let mut doc = Document::new(Project::new("Round trip ✓", d(1, 5)));
        let a = doc.insert_task(0, "Design").unwrap();
        let b = doc.insert_task(1, "Build").unwrap();
        let m = doc.insert_task(2, "Launch").unwrap();
        doc.set_duration(a, 4).unwrap();
        doc.set_duration(m, 0).unwrap();
        doc.add_link(a, b, LinkKind::FinishToStart, 1).unwrap();
        doc.add_link(b, m, LinkKind::FinishToFinish, 0).unwrap();
        doc.set_constraint(b, Constraint::StartNoEarlierThan(d(1, 14))).unwrap();
        doc.set_deadline(m, Some(d(2, 1))).unwrap();
        doc.set_notes(a, "multi\nline").unwrap();
        doc.set_mode(m, ScheduleMode::Manual).unwrap();
        let r = doc.add_resource("Ada").unwrap();
        doc.assign(a, r, 50).unwrap();
        doc.set_baseline(0, "Baseline", d(1, 5)).unwrap();
        doc.set_calendar(Calendar::new([true, true, true, true, false, false, true], [d(1, 19)]).unwrap())
            .unwrap();

        let dir = std::env::temp_dir().join(format!("hgantt-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.hgantt");
        save(doc.project(), &path).unwrap();
        save(doc.project(), &path).unwrap(); // overwriting works
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.data(), doc.project().data());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_foreign_sqlite_files() {
        let dir = std::env::temp_dir().join(format!("hgantt-test2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("other.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE x(a);")
            .unwrap();
        assert!(matches!(load(&path), Err(StoreError::NotAProjectFile)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
