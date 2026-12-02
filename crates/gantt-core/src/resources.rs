//! Resource load and over-allocation analysis.

use std::collections::{HashMap, HashSet};

use crate::model::{Project, ResourceId, TaskId};
use crate::schedule::Schedule;

/// A period `[start, end)` (working-day indices) with a constant total load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub start: i64,
    pub end: i64,
    /// Sum of assignment units in percent.
    pub units: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceLoad {
    pub resource: ResourceId,
    pub segments: Vec<LoadSegment>,
    pub peak: u32,
    pub overallocated: bool,
}

/// Computes each resource's load over time from assignments on leaf tasks.
pub fn resource_loads(project: &Project, schedule: &Schedule) -> Vec<ResourceLoad> {
    let mut events: HashMap<ResourceId, Vec<(i64, i64)>> = HashMap::new();
    for a in &project.assignments {
        let Some(p) = project.position(a.task) else { continue };
        if project.is_summary(p) {
            continue;
        }
        let t = &schedule.times[p];
        if t.ef <= t.es {
            continue;
        }
        let ev = events.entry(a.resource).or_default();
        ev.push((t.es, i64::from(a.units)));
        ev.push((t.ef, -i64::from(a.units)));
    }
    project
        .resources
        .iter()
        .map(|r| {
            let mut ev = events.remove(&r.id).unwrap_or_default();
            ev.sort_unstable();
            let mut segments = Vec::new();
            let mut load = 0i64;
            let mut i = 0;
            while i < ev.len() {
                let at = ev[i].0;
                while i < ev.len() && ev[i].0 == at {
                    load += ev[i].1;
                    i += 1;
                }
                if let Some(&(next, _)) = ev.get(i)
                    && load > 0
                {
                    segments.push(LoadSegment {
                        start: at,
                        end: next,
                        units: load as u32,
                    });
                }
            }
            let peak = segments.iter().map(|s| s.units).max().unwrap_or(0);
            ResourceLoad {
                resource: r.id,
                segments,
                peak,
                overallocated: peak > r.max_units,
            }
        })
        .collect()
}

/// Tasks that run while one of their assigned resources is over-allocated.
pub fn overallocated_tasks(project: &Project, schedule: &Schedule, loads: &[ResourceLoad]) -> HashSet<TaskId> {
    let mut out = HashSet::new();
    for load in loads.iter().filter(|l| l.overallocated) {
        let Some(res) = project.resource(load.resource) else {
            continue;
        };
        let hot: Vec<&LoadSegment> = load.segments.iter().filter(|s| s.units > res.max_units).collect();
        for a in project.assignments.iter().filter(|a| a.resource == load.resource) {
            let Some(p) = project.position(a.task) else { continue };
            let t = &schedule.times[p];
            if hot.iter().any(|s| t.es < s.end && s.start < t.ef) {
                out.insert(a.task);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::model::Project;
    use chrono::NaiveDate;

    #[test]
    fn detects_overallocation() {
        let mut doc = Document::new(Project::new("t", NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()));
        let a = doc.insert_task(0, "A").unwrap();
        let b = doc.insert_task(1, "B").unwrap();
        let c = doc.insert_task(2, "C").unwrap();
        doc.set_duration(a, 3).unwrap();
        doc.set_duration(b, 2).unwrap();
        doc.add_link(a, c, crate::model::LinkKind::FinishToStart, 0).unwrap();
        let r = doc.add_resource("Bob").unwrap();
        doc.assign(a, r, 100).unwrap();
        doc.assign(b, r, 50).unwrap();
        doc.assign(c, r, 100).unwrap();
        let loads = resource_loads(doc.project(), doc.schedule());
        assert_eq!(loads[0].peak, 150);
        assert!(loads[0].overallocated);
        assert_eq!(loads[0].segments.len(), 3);
        let hot = overallocated_tasks(doc.project(), doc.schedule(), &loads);
        assert!(hot.contains(&a) && hot.contains(&b) && !hot.contains(&c));
    }
}
