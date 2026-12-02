//! The project data model.
//!
//! Tasks are stored as a flat list in outline (display) order, each with an outline
//! `level`, exactly like MS Project. A task is a *summary* when the next task has a
//! deeper level; its subtree is the contiguous run of following tasks with a deeper
//! level. Invariant: the first task has level 0 and every task's level is at most
//! one deeper than the previous task's.

use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;

use chrono::NaiveDate;

use crate::calendar::Calendar;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u64);
    };
}
id_type!(TaskId);
id_type!(LinkId);
id_type!(ResourceId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScheduleMode {
    /// Dates are computed from dependencies and constraints.
    #[default]
    Auto,
    /// Dates are pinned by the user; the task still drives its successors.
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Constraint {
    #[default]
    AsSoonAsPossible,
    StartNoEarlierThan(NaiveDate),
    StartNoLaterThan(NaiveDate),
    FinishNoEarlierThan(NaiveDate),
    FinishNoLaterThan(NaiveDate),
    MustStartOn(NaiveDate),
    MustFinishOn(NaiveDate),
}

impl Constraint {
    pub fn date(&self) -> Option<NaiveDate> {
        match *self {
            Constraint::AsSoonAsPossible => None,
            Constraint::StartNoEarlierThan(d)
            | Constraint::StartNoLaterThan(d)
            | Constraint::FinishNoEarlierThan(d)
            | Constraint::FinishNoLaterThan(d)
            | Constraint::MustStartOn(d)
            | Constraint::MustFinishOn(d) => Some(d),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub id: TaskId,
    pub name: String,
    pub level: u32,
    pub mode: ScheduleMode,
    /// For manual tasks: the user's start date. For auto tasks and summaries: the
    /// last computed start (kept so files show sensible dates in other tools).
    pub start: NaiveDate,
    /// Working days. 0 means milestone. For summaries this is computed.
    pub duration: u32,
    /// 0–100. For summaries this is computed.
    pub percent_complete: u8,
    pub constraint: Constraint,
    pub deadline: Option<NaiveDate>,
    pub notes: String,
    /// UI state: summary is collapsed in the outline.
    pub collapsed: bool,
}

impl Task {
    pub fn new(id: TaskId, name: impl Into<String>, start: NaiveDate, duration: u32) -> Self {
        Self {
            id,
            name: name.into(),
            level: 0,
            mode: ScheduleMode::Auto,
            start,
            duration,
            percent_complete: 0,
            constraint: Constraint::AsSoonAsPossible,
            deadline: None,
            notes: String::new(),
            collapsed: false,
        }
    }

    pub fn is_milestone(&self) -> bool {
        self.duration == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkKind {
    #[default]
    FinishToStart,
    StartToStart,
    FinishToFinish,
    StartToFinish,
}

impl LinkKind {
    pub const ALL: [LinkKind; 4] = [
        LinkKind::FinishToStart,
        LinkKind::StartToStart,
        LinkKind::FinishToFinish,
        LinkKind::StartToFinish,
    ];

    pub fn code(self) -> &'static str {
        match self {
            LinkKind::FinishToStart => "FS",
            LinkKind::StartToStart => "SS",
            LinkKind::FinishToFinish => "FF",
            LinkKind::StartToFinish => "SF",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.code() == code)
    }

    /// Does the successor side of the link constrain the successor's *finish*?
    pub fn constrains_successor_finish(self) -> bool {
        matches!(self, LinkKind::FinishToFinish | LinkKind::StartToFinish)
    }
}

/// A dependency between two tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub id: LinkId,
    pub pred: TaskId,
    pub succ: TaskId,
    pub kind: LinkKind,
    /// Working days; negative = lead.
    pub lag: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resource {
    pub id: ResourceId,
    pub name: String,
    pub initials: String,
    /// Availability in percent (100 = one full-time person).
    pub max_units: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assignment {
    pub task: TaskId,
    pub resource: ResourceId,
    /// Percent of the resource's time spent on the task.
    pub units: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaselineEntry {
    pub start: NaiveDate,
    pub finish: NaiveDate,
    pub duration: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Baseline {
    pub name: String,
    pub saved_on: NaiveDate,
    pub entries: HashMap<TaskId, BaselineEntry>,
}

/// Number of baseline slots (like MS Project: Baseline, Baseline 1 … 10).
pub const BASELINE_SLOTS: u8 = 11;

/// All persistent project data. Read it through [`Project`] (which derefs to it);
/// change it through [`crate::ops::Op`] so edits are undoable.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectData {
    pub name: String,
    pub start: NaiveDate,
    pub calendar: Calendar,
    pub tasks: Vec<Task>,
    pub links: Vec<Link>,
    pub resources: Vec<Resource>,
    pub assignments: Vec<Assignment>,
    pub baselines: BTreeMap<u8, Baseline>,
    /// Next free id (shared by tasks, links and resources).
    pub next_id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("duplicate id {0}")]
    DuplicateId(u64),
    #[error("invalid outline at row {0}: the first task must be at level 0 and levels may only grow by one")]
    InvalidOutline(usize),
    #[error("link {0} refers to a missing task")]
    DanglingLink(u64),
    #[error("an assignment refers to a missing task or resource")]
    DanglingAssignment,
    #[error("percent complete must be between 0 and 100")]
    InvalidPercent,
}

/// A validated project with a fast id → row index.
#[derive(Debug, Clone)]
pub struct Project {
    data: ProjectData,
    index: HashMap<TaskId, usize>,
}

impl Deref for Project {
    type Target = ProjectData;
    fn deref(&self) -> &ProjectData {
        &self.data
    }
}

impl Project {
    pub fn new(name: impl Into<String>, start: NaiveDate) -> Self {
        Self {
            data: ProjectData {
                name: name.into(),
                start,
                calendar: Calendar::standard(),
                tasks: Vec::new(),
                links: Vec::new(),
                resources: Vec::new(),
                assignments: Vec::new(),
                baselines: BTreeMap::new(),
                next_id: 1,
            },
            index: HashMap::new(),
        }
    }

    /// Validates `data` (unique ids, outline, references) and builds the index.
    pub fn from_data(mut data: ProjectData) -> Result<Self, ModelError> {
        let mut seen = std::collections::HashSet::new();
        let mut max_id = 0;
        let ids = data
            .tasks
            .iter()
            .map(|t| t.id.0)
            .chain(data.links.iter().map(|l| l.id.0))
            .chain(data.resources.iter().map(|r| r.id.0));
        for id in ids {
            if !seen.insert(id) {
                return Err(ModelError::DuplicateId(id));
            }
            max_id = max_id.max(id);
        }
        data.next_id = data.next_id.max(max_id + 1);
        if data.tasks.iter().any(|t| t.percent_complete > 100) {
            return Err(ModelError::InvalidPercent);
        }
        let project = Self { index: HashMap::new(), data };
        let mut project = project;
        project.rebuild_index();
        project.check_outline()?;
        for l in &project.links {
            if project.position(l.pred).is_none() || project.position(l.succ).is_none() {
                return Err(ModelError::DanglingLink(l.id.0));
            }
        }
        for a in &project.assignments {
            if project.position(a.task).is_none() || project.resource(a.resource).is_none() {
                return Err(ModelError::DanglingAssignment);
            }
        }
        Ok(project)
    }

    pub fn data(&self) -> &ProjectData {
        &self.data
    }

    pub(crate) fn data_mut(&mut self) -> &mut ProjectData {
        &mut self.data
    }

    pub(crate) fn rebuild_index(&mut self) {
        self.index.clear();
        self.index
            .extend(self.data.tasks.iter().enumerate().map(|(i, t)| (t.id, i)));
    }

    pub fn check_outline(&self) -> Result<(), ModelError> {
        let mut prev: Option<u32> = None;
        for (i, t) in self.data.tasks.iter().enumerate() {
            let ok = match prev {
                None => t.level == 0,
                Some(p) => t.level <= p + 1,
            };
            if !ok {
                return Err(ModelError::InvalidOutline(i));
            }
            prev = Some(t.level);
        }
        Ok(())
    }

    /// Reserves a fresh id for a task, link or resource.
    pub fn alloc_id(&mut self) -> u64 {
        let id = self.data.next_id;
        self.data.next_id += 1;
        id
    }

    pub fn position(&self, id: TaskId) -> Option<usize> {
        self.index.get(&id).copied()
    }

    pub fn task(&self, id: TaskId) -> Option<&Task> {
        self.position(id).map(|p| &self.data.tasks[p])
    }

    pub fn link(&self, id: LinkId) -> Option<&Link> {
        self.data.links.iter().find(|l| l.id == id)
    }

    pub fn resource(&self, id: ResourceId) -> Option<&Resource> {
        self.data.resources.iter().find(|r| r.id == id)
    }

    pub fn is_summary(&self, pos: usize) -> bool {
        let tasks = &self.data.tasks;
        pos + 1 < tasks.len() && tasks[pos + 1].level > tasks[pos].level
    }

    /// One past the last row of `pos`'s subtree.
    pub fn subtree_end(&self, pos: usize) -> usize {
        let tasks = &self.data.tasks;
        let level = tasks[pos].level;
        let mut end = pos + 1;
        while end < tasks.len() && tasks[end].level > level {
            end += 1;
        }
        end
    }

    pub fn parent(&self, pos: usize) -> Option<usize> {
        let tasks = &self.data.tasks;
        let level = tasks[pos].level;
        if level == 0 {
            return None;
        }
        (0..pos).rev().find(|&p| tasks[p].level < level)
    }

    /// True if `descendant` is inside `ancestor`'s subtree.
    pub fn is_ancestor(&self, ancestor: usize, descendant: usize) -> bool {
        descendant > ancestor && descendant < self.subtree_end(ancestor)
    }

    /// Outline numbers such as `1`, `1.2`, `1.2.3`.
    pub fn wbs_codes(&self) -> Vec<String> {
        let mut counters: Vec<u32> = Vec::new();
        self.data
            .tasks
            .iter()
            .map(|t| {
                let lvl = t.level as usize;
                counters.truncate(lvl + 1);
                while counters.len() <= lvl {
                    counters.push(0);
                }
                counters[lvl] += 1;
                counters
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .collect()
    }

    /// Rows that are not hidden inside a collapsed summary.
    pub fn visible_rows(&self) -> Vec<usize> {
        let mut rows = Vec::with_capacity(self.data.tasks.len());
        let mut p = 0;
        while p < self.data.tasks.len() {
            rows.push(p);
            p = if self.data.tasks[p].collapsed && self.is_summary(p) {
                self.subtree_end(p)
            } else {
                p + 1
            };
        }
        rows
    }

    pub fn links_into(&self, id: TaskId) -> impl Iterator<Item = &Link> {
        self.data.links.iter().filter(move |l| l.succ == id)
    }

    pub fn links_from(&self, id: TaskId) -> impl Iterator<Item = &Link> {
        self.data.links.iter().filter(move |l| l.pred == id)
    }

    pub fn assignments_of(&self, id: TaskId) -> impl Iterator<Item = &Assignment> {
        self.data.assignments.iter().filter(move |a| a.task == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, 5).unwrap()
    }

    fn project_with_levels(levels: &[u32]) -> ProjectData {
        let mut p = Project::new("t", d()).data().clone();
        for (i, l) in levels.iter().enumerate() {
            let mut t = Task::new(TaskId(i as u64 + 1), format!("T{i}"), d(), 1);
            t.level = *l;
            p.tasks.push(t);
        }
        p
    }

    #[test]
    fn outline_and_wbs() {
        let p = Project::from_data(project_with_levels(&[0, 1, 2, 1, 0])).unwrap();
        assert_eq!(p.wbs_codes(), ["1", "1.1", "1.1.1", "1.2", "2"]);
        assert!(p.is_summary(0) && p.is_summary(1) && !p.is_summary(2));
        assert_eq!(p.subtree_end(0), 4);
        assert_eq!(p.parent(3), Some(0));
        assert!(p.is_ancestor(0, 2) && !p.is_ancestor(1, 3));
        assert_eq!(p.next_id, 6);
    }

    #[test]
    fn rejects_bad_outline() {
        assert!(matches!(
            Project::from_data(project_with_levels(&[0, 2])),
            Err(ModelError::InvalidOutline(1))
        ));
        assert!(Project::from_data(project_with_levels(&[1])).is_err());
    }
}
