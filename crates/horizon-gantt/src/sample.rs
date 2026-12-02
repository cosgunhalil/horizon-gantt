//! A small, realistic sample plan shown on first launch.

use chrono::{Datelike, NaiveDate, TimeDelta};
use gantt_core::Document;
use gantt_core::model::{LinkKind, Project, ScheduleMode, Task, TaskId};

/// "Website relaunch": phases, milestones, all link types, resources and a baseline.
pub fn sample_document(today: NaiveDate) -> Document {
    // Start two weeks ago on a Monday so "today" falls inside the plan.
    let start = today - TimeDelta::days(i64::from(today.weekday().num_days_from_monday()) + 14);
    let mut project = Project::new("Website relaunch", start);
    let mut data = project.data().clone();
    let spec: &[(&str, u32, u32, u8)] = &[
        ("Website relaunch", 0, 0, 0),
        ("Discovery", 1, 0, 0),
        ("Kickoff meeting", 2, 1, 100),
        ("Stakeholder interviews", 2, 5, 100),
        ("Requirements signed off", 2, 0, 100),
        ("Design", 1, 0, 0),
        ("Information architecture", 2, 4, 80),
        ("Visual design", 2, 8, 20),
        ("Design review", 2, 0, 0),
        ("Build", 1, 0, 0),
        ("Frontend development", 2, 12, 0),
        ("CMS integration", 2, 8, 0),
        ("Content migration", 2, 6, 0),
        ("Launch", 1, 0, 0),
        ("QA and testing", 2, 5, 0),
        ("Go live", 2, 0, 0),
        ("Post-launch support", 2, 10, 0),
    ];
    for (i, (name, level, dur, pct)) in spec.iter().enumerate() {
        let mut t = Task::new(TaskId(i as u64 + 1), *name, start, *dur);
        t.level = *level;
        t.percent_complete = *pct;
        data.tasks.push(t);
    }
    project = Project::from_data(data).expect("sample is valid");
    let mut doc = Document::new(project);
    let id = |n: u64| TaskId(n);
    let links = [
        (3, 4, LinkKind::FinishToStart, 0),
        (4, 5, LinkKind::FinishToStart, 0),
        (5, 7, LinkKind::FinishToStart, 0),
        (7, 8, LinkKind::FinishToStart, -1),
        (8, 9, LinkKind::FinishToStart, 0),
        (9, 11, LinkKind::FinishToStart, 0),
        (9, 12, LinkKind::FinishToStart, 2),
        (12, 13, LinkKind::StartToStart, 3),
        (11, 15, LinkKind::FinishToStart, 0),
        (13, 15, LinkKind::FinishToStart, 0),
        (15, 16, LinkKind::FinishToStart, 0),
        (16, 17, LinkKind::FinishToStart, 0),
    ];
    for (a, b, kind, lag) in links {
        doc.add_link(id(a), id(b), kind, lag).expect("sample link");
    }
    let ada = doc.add_resource("Ada Lovelace").expect("resource");
    let grace = doc.add_resource("Grace Hopper").expect("resource");
    let linus = doc.add_resource("Linus Torvalds").expect("resource");
    let margaret = doc.add_resource("Margaret Hamilton").expect("resource");
    for (task, res, units) in [
        (3, ada, 100),
        (4, ada, 100),
        (7, grace, 100),
        (8, grace, 100),
        (11, linus, 100),
        (12, margaret, 100),
        (13, margaret, 50),
        (13, ada, 50),
        (15, linus, 100),
        (15, margaret, 100),
        (17, linus, 50),
    ] {
        doc.assign(id(task), res, units).expect("assignment");
    }
    doc.set_baseline(0, "Baseline", start).expect("baseline");
    // After the baseline the design slipped a little — the chart shows the variance.
    doc.set_duration(id(8), 10).expect("slip");
    let golive = doc.schedule().times[15].finish;
    doc.set_deadline(id(16), Some(golive + TimeDelta::days(7)))
        .expect("deadline");
    doc.set_mode(id(17), ScheduleMode::Manual).expect("manual");
    // Start with an empty history so "Undo" doesn't take the sample apart.
    Document::new(doc.project().clone())
}
