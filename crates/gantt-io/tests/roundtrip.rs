//! Export a project with every feature to each format, import it back and check
//! that the plan (and its computed schedule) survives.

use chrono::NaiveDate;
use gantt_core::model::{Constraint, LinkKind, Project, ScheduleMode, Task, TaskId};
use gantt_core::{Calendar, Document};
use gantt_io::{Format, export, import};

fn d(m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, day).unwrap()
}

fn sample() -> Document {
    let mut data = Project::new("Round trip, \"quoted\" & <special>", d(11, 16))
        .data()
        .clone();
    let spec: &[(&str, u32, u32)] = &[
        ("Phase 1", 0, 0),
        ("Design, draft", 1, 4),
        ("Review", 1, 2),
        ("Sign-off", 1, 0),
        ("Phase 2", 0, 0),
        ("Build", 1, 8),
        ("Ünïcödé tëst 日本", 1, 3),
        ("Pinned", 0, 2),
    ];
    for (i, (name, level, dur)) in spec.iter().enumerate() {
        let mut t = Task::new(TaskId(i as u64 + 1), *name, d(11, 16), *dur);
        t.level = *level;
        data.tasks.push(t);
    }
    data.calendar = Calendar::new([true, true, true, true, true, false, false], [d(11, 26), d(12, 25)]).unwrap();
    let mut doc = Document::new(Project::from_data(data).unwrap());
    let id = TaskId;
    doc.add_link(id(2), id(3), LinkKind::FinishToStart, 1).unwrap();
    doc.add_link(id(3), id(4), LinkKind::FinishToStart, 0).unwrap();
    doc.add_link(id(1), id(5), LinkKind::FinishToStart, 0).unwrap();
    doc.add_link(id(6), id(7), LinkKind::StartToStart, 2).unwrap();
    doc.add_link(id(4), id(8), LinkKind::FinishToFinish, -1).unwrap();
    doc.set_percent_complete(id(2), 60).unwrap();
    doc.set_constraint(id(6), Constraint::StartNoEarlierThan(d(12, 9)))
        .unwrap();
    doc.set_deadline(id(7), Some(d(12, 31))).unwrap();
    doc.set_notes(id(2), "Line one\nline \"two\", with comma").unwrap();
    doc.set_baseline(0, "Baseline", d(11, 16)).unwrap();
    doc.set_duration(TaskId(6), 9).unwrap();
    doc.set_baseline(3, "After | re-plan", d(11, 20)).unwrap();
    doc.set_duration(TaskId(6), 8).unwrap();
    doc.set_mode(id(8), ScheduleMode::Manual).unwrap();
    doc.move_task_to(id(8), d(12, 14)).unwrap();
    let ada = doc.add_resource("Ada Lovelace").unwrap();
    let bob = doc.add_resource("Bob").unwrap();
    doc.assign(id(2), ada, 100).unwrap();
    doc.assign(id(6), ada, 50).unwrap();
    doc.assign(id(6), bob, 100).unwrap();
    doc
}

fn check(original: &Document, path: &std::path::Path, format: Format) {
    export(original, path, format).unwrap_or_else(|e| panic!("{format:?} export: {e}"));
    let result = import(path, d(1, 1)).unwrap_or_else(|e| panic!("{format:?} import: {e}"));
    assert!(result.warnings.is_empty(), "{format:?} warnings: {:?}", result.warnings);
    let imported = Document::new(result.project);
    let (a, b) = (original.project(), imported.project());

    assert_eq!(a.tasks.len(), b.tasks.len(), "{format:?}");
    for (pos, (ta, tb)) in a.tasks.iter().zip(&b.tasks).enumerate() {
        assert_eq!(ta.name, tb.name, "{format:?}");
        assert_eq!(ta.level, tb.level, "{format:?} {}", ta.name);
        assert_eq!(ta.mode, tb.mode, "{format:?} {}", ta.name);
        assert_eq!(ta.percent_complete, tb.percent_complete, "{format:?} {}", ta.name);
        assert_eq!(ta.deadline, tb.deadline, "{format:?} {}", ta.name);
        assert_eq!(
            ta.notes.replace('\r', ""),
            tb.notes.replace('\r', ""),
            "{format:?} {}",
            ta.name
        );
        if !a.is_summary(pos) {
            assert_eq!(ta.duration, tb.duration, "{format:?} {}", ta.name);
            assert_eq!(ta.constraint, tb.constraint, "{format:?} {}", ta.name);
        }
        let (sa, sb) = (&original.schedule().times[pos], &imported.schedule().times[pos]);
        assert_eq!(
            (sa.start, sa.finish),
            (sb.start, sb.finish),
            "{format:?} dates of {}",
            ta.name
        );
    }
    let links = |p: &Project| {
        let mut v: Vec<(usize, usize, LinkKind, i32)> = p
            .links
            .iter()
            .map(|l| (p.position(l.pred).unwrap(), p.position(l.succ).unwrap(), l.kind, l.lag))
            .collect();
        v.sort_by_key(|x| (x.0, x.1));
        v
    };
    assert_eq!(links(a), links(b), "{format:?}");
    let res = |p: &Project| {
        let mut v: Vec<(String, usize, u32)> = p
            .assignments
            .iter()
            .map(|x| {
                (
                    p.resource(x.resource).unwrap().name.clone(),
                    p.position(x.task).unwrap(),
                    x.units,
                )
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(res(a), res(b), "{format:?}");

    if format != Format::Csv {
        // CSV has no place for project settings.
        assert_eq!(a.name, b.name, "{format:?}");
        assert_eq!(a.calendar, b.calendar, "{format:?}");
    }
    if matches!(format, Format::MsProjectXml | Format::Markdown) {
        assert_eq!(
            a.baselines.keys().collect::<Vec<_>>(),
            b.baselines.keys().collect::<Vec<_>>(),
            "{format:?}"
        );
        if format == Format::Markdown {
            // Markdown keeps baseline names and save dates too.
            for (slot, ba) in &a.baselines {
                assert_eq!(
                    (&ba.name, ba.saved_on),
                    (&b.baselines[slot].name, b.baselines[slot].saved_on)
                );
            }
        }
        for (slot, ba) in &a.baselines {
            let bb = &b.baselines[slot];
            assert_eq!(ba.entries.len(), bb.entries.len(), "{format:?} baseline {slot}");
            for (pos, t) in a.tasks.iter().enumerate() {
                assert_eq!(
                    ba.entries.get(&t.id),
                    bb.entries.get(&b.tasks[pos].id),
                    "{format:?} baseline {slot} of {}",
                    t.name
                );
            }
        }
    }
}

#[test]
fn round_trip_all_formats() {
    let doc = sample();
    let dir = std::env::temp_dir().join(format!("hgantt-io-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for f in Format::ALL {
        check(&doc, &dir.join(format!("plan.{}", f.extension())), f);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// File → New gives an empty project: every export must work, and importing an
/// empty task list reports "no tasks" instead of failing badly.
#[test]
fn empty_project_exports() {
    let doc = Document::new(Project::new("Untitled project", d(12, 7)));
    let dir = std::env::temp_dir().join(format!("hgantt-io-empty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for f in Format::ALL {
        let path = dir.join(format!("empty.{}", f.extension()));
        export(&doc, &path, f).unwrap_or_else(|e| panic!("{f:?} export: {e}"));
        assert!(matches!(import(&path, d(1, 1)), Err(gantt_io::IoError::Empty)), "{f:?}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
