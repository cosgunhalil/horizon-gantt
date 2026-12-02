//! A [`Document`] is an open project: the data, its current schedule and the
//! undo/redo history. All UI edits go through the commands defined here.

use std::collections::BTreeSet;

use chrono::NaiveDate;

use crate::calendar::Calendar;
use crate::model::{
    Assignment, Baseline, BaselineEntry, Constraint, Link, LinkId, LinkKind, Project, Resource, ResourceId,
    ScheduleMode, Task, TaskId,
};
use crate::ops::{Op, OpError};
use crate::schedule::{self, LinkProblem, Schedule};

const HISTORY_LIMIT: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error(transparent)]
    Op(#[from] OpError),
    #[error(transparent)]
    Link(#[from] LinkProblem),
    #[error("nothing to change")]
    NothingToDo,
    #[error("summary task dates are calculated from their subtasks")]
    SummaryIsCalculated,
}

#[derive(Debug, Clone)]
struct Entry {
    id: u64,
    label: String,
    op: Op,
}

#[derive(Debug, Clone)]
pub struct Document {
    project: Project,
    schedule: Schedule,
    undo: Vec<Entry>,
    redo: Vec<Entry>,
    next_entry: u64,
    saved_state: u64,
}

impl Document {
    pub fn new(mut project: Project) -> Self {
        let schedule = schedule::schedule(&mut project);
        Self {
            project,
            schedule,
            undo: Vec::new(),
            redo: Vec::new(),
            next_entry: 1,
            saved_state: 0,
        }
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn schedule(&self) -> &Schedule {
        &self.schedule
    }

    // ---------------------------------------------------------------- history

    /// Applies `op` as one undoable step and reschedules.
    pub fn execute(&mut self, label: impl Into<String>, op: Op) -> Result<(), CommandError> {
        let inverse = op.apply(&mut self.project)?;
        let id = self.next_entry;
        self.next_entry += 1;
        self.undo.push(Entry {
            id,
            label: label.into(),
            op: inverse,
        });
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.reschedule();
        Ok(())
    }

    fn reschedule(&mut self) {
        self.schedule = schedule::schedule(&mut self.project);
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    pub fn undo(&mut self) -> bool {
        Self::shift(&mut self.project, &mut self.undo, &mut self.redo) && {
            self.reschedule();
            true
        }
    }

    pub fn redo(&mut self) -> bool {
        Self::shift(&mut self.project, &mut self.redo, &mut self.undo) && {
            self.reschedule();
            true
        }
    }

    fn shift(project: &mut Project, from: &mut Vec<Entry>, to: &mut Vec<Entry>) -> bool {
        let Some(entry) = from.pop() else { return false };
        match entry.op.apply(project) {
            Ok(op) => {
                to.push(Entry { op, ..entry });
                true
            }
            Err(_) => false,
        }
    }

    fn state(&self) -> u64 {
        self.undo.last().map_or(0, |e| e.id)
    }

    /// Identifies the current content: changes with every edit, undo and redo, and
    /// returns to an earlier value when undo gets back to that state.
    pub fn revision(&self) -> u64 {
        self.state()
    }

    pub fn is_dirty(&self) -> bool {
        self.state() != self.saved_state
    }

    pub fn mark_saved(&mut self) {
        self.saved_state = self.state();
    }

    /// Marks the content as of `revision` as saved (for saves that captured a
    /// snapshot earlier, e.g. on a background thread).
    pub fn mark_saved_at(&mut self, revision: u64) {
        self.saved_state = revision;
    }

    /// Marks a document as unsaved (e.g. after importing from another format).
    pub fn mark_unsaved(&mut self) {
        self.saved_state = u64::MAX;
    }

    // ---------------------------------------------------------------- tasks

    fn pos(&self, id: TaskId) -> Result<usize, CommandError> {
        self.project.position(id).ok_or(CommandError::Op(OpError::UnknownTask))
    }

    /// Inserts a new task so that it occupies row `at` (clamped to the end), at the
    /// outline level of the task that was there.
    pub fn insert_task(&mut self, at: usize, name: &str) -> Result<TaskId, CommandError> {
        let tasks = &self.project.tasks;
        let at = at.min(tasks.len());
        let level = tasks.get(at).or_else(|| tasks.last()).map_or(0, |t| t.level);
        let id = TaskId(self.project.alloc_id());
        let mut task = Task::new(id, name, self.project.start, 1);
        task.level = level;
        self.execute("Insert task", Op::InsertTasks { at, tasks: vec![task] })?;
        Ok(id)
    }

    /// Deletes the given tasks together with their subtasks, links and assignments.
    pub fn delete_tasks(&mut self, ids: &[TaskId]) -> Result<(), CommandError> {
        let mut rows = BTreeSet::new();
        for &id in ids {
            let p = self.pos(id)?;
            rows.extend(p..self.project.subtree_end(p));
        }
        if rows.is_empty() {
            return Err(CommandError::NothingToDo);
        }
        let doomed: std::collections::HashSet<TaskId> = rows.iter().map(|&r| self.project.tasks[r].id).collect();
        let mut ops: Vec<Op> = self
            .project
            .links
            .iter()
            .filter(|l| doomed.contains(&l.pred) || doomed.contains(&l.succ))
            .map(|l| Op::RemoveLink(l.id))
            .collect();
        ops.extend(
            self.project
                .assignments
                .iter()
                .filter(|a| doomed.contains(&a.task))
                .map(|a| Op::RemoveAssignment {
                    task: a.task,
                    resource: a.resource,
                }),
        );
        // Contiguous ranges, removed bottom-up so earlier row numbers stay valid.
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        for r in rows {
            match ranges.last_mut() {
                Some((start, count)) if *start + *count == r => *count += 1,
                _ => ranges.push((r, 1)),
            }
        }
        ops.extend(
            ranges
                .into_iter()
                .rev()
                .map(|(at, count)| Op::RemoveTasks { at, count }),
        );
        let label = if doomed.len() == 1 {
            "Delete task"
        } else {
            "Delete tasks"
        };
        self.execute(label, Op::Batch(ops))
    }

    /// Selected rows that are not inside another selected row's subtree.
    fn selection_roots(&self, ids: &[TaskId]) -> Result<Vec<usize>, CommandError> {
        let mut rows: Vec<usize> = ids.iter().map(|&id| self.pos(id)).collect::<Result<_, _>>()?;
        rows.sort_unstable();
        rows.dedup();
        let mut roots: Vec<usize> = Vec::new();
        for r in rows {
            if roots.last().is_none_or(|&last| r >= self.project.subtree_end(last)) {
                roots.push(r);
            }
        }
        Ok(roots)
    }

    fn change_levels(&mut self, label: &str, ids: &[TaskId], delta: i32) -> Result<(), CommandError> {
        let roots = self.selection_roots(ids)?;
        let mut levels: Vec<u32> = self.project.tasks.iter().map(|t| t.level).collect();
        let mut changed: Option<(usize, usize)> = None;
        for r in roots {
            let end = self.project.subtree_end(r);
            let allowed = if delta > 0 {
                r > 0 && levels[r - 1] >= levels[r]
            } else {
                levels[r] > 0
            };
            if !allowed {
                continue;
            }
            for l in &mut levels[r..end] {
                *l = l.saturating_add_signed(delta);
            }
            changed = Some(changed.map_or((r, end), |(a, b)| (a.min(r), b.max(end))));
        }
        let (a, b) = changed.ok_or(CommandError::NothingToDo)?;
        self.execute(
            label,
            Op::SetLevels {
                at: a,
                levels: levels[a..b].to_vec(),
            },
        )
    }

    pub fn indent(&mut self, ids: &[TaskId]) -> Result<(), CommandError> {
        self.change_levels("Indent", ids, 1)
    }

    pub fn outdent(&mut self, ids: &[TaskId]) -> Result<(), CommandError> {
        self.change_levels("Outdent", ids, -1)
    }

    /// Swaps the task (with its subtasks) with the previous sibling.
    pub fn move_up(&mut self, id: TaskId) -> Result<(), CommandError> {
        let r = self.pos(id)?;
        let tasks = &self.project.tasks;
        let level = tasks[r].level;
        let mut q = r;
        while q > 0 && tasks[q - 1].level > level {
            q -= 1;
        }
        if q == 0 || tasks[q - 1].level < level {
            return Err(CommandError::NothingToDo);
        }
        let prev = q - 1;
        let len = self.project.subtree_end(r) - r;
        self.execute("Move up", Op::MoveBlock { from: r, len, to: prev })
    }

    /// Swaps the task (with its subtasks) with the next sibling.
    pub fn move_down(&mut self, id: TaskId) -> Result<(), CommandError> {
        let r = self.pos(id)?;
        let end = self.project.subtree_end(r);
        let tasks = &self.project.tasks;
        if end >= tasks.len() || tasks[end].level != tasks[r].level {
            return Err(CommandError::NothingToDo);
        }
        let next_len = self.project.subtree_end(end) - end;
        self.execute(
            "Move down",
            Op::MoveBlock {
                from: r,
                len: end - r,
                to: r + next_len,
            },
        )
    }

    /// Drag-and-drop: moves the task (with its subtasks) so it lands just above
    /// the task now at row `before` (`tasks.len()` = the end), taking that task's
    /// outline level (level 0 at the end). Dropping into its own subtree is refused.
    pub fn move_task_before(&mut self, id: TaskId, before: usize) -> Result<(), CommandError> {
        let from = self.pos(id)?;
        let tasks = &self.project.tasks;
        let end = self.project.subtree_end(from);
        if before > tasks.len() || (before > from && before < end) {
            return Err(CommandError::NothingToDo);
        }
        let level = tasks.get(before).map_or(0, |t| t.level);
        let old_level = tasks[from].level;
        let levels: Vec<u32> = tasks[from..end].iter().map(|t| t.level - old_level + level).collect();
        let len = end - from;
        let to = if before >= end { before - len } else { before };
        if to == from && level == old_level {
            return Err(CommandError::NothingToDo);
        }
        self.execute("Move task", Op::MoveBlockToLevels { from, to, levels })
    }

    /// Edits a task through a closure as one undoable step.
    pub fn update_task(&mut self, id: TaskId, label: &str, f: impl FnOnce(&mut Task)) -> Result<(), CommandError> {
        let old = self.project.task(id).ok_or(OpError::UnknownTask)?;
        let mut task = old.clone();
        f(&mut task);
        task.level = old.level;
        if &task == old {
            return Err(CommandError::NothingToDo);
        }
        self.execute(label, Op::UpdateTask(task))
    }

    pub fn rename_task(&mut self, id: TaskId, name: &str) -> Result<(), CommandError> {
        self.update_task(id, "Rename task", |t| t.name = name.to_string())
    }

    fn ensure_leaf(&self, id: TaskId) -> Result<(), CommandError> {
        if self.project.is_summary(self.pos(id)?) {
            Err(CommandError::SummaryIsCalculated)
        } else {
            Ok(())
        }
    }

    pub fn set_duration(&mut self, id: TaskId, days: u32) -> Result<(), CommandError> {
        self.ensure_leaf(id)?;
        self.update_task(id, "Change duration", |t| t.duration = days)
    }

    pub fn set_percent_complete(&mut self, id: TaskId, pct: u8) -> Result<(), CommandError> {
        self.ensure_leaf(id)?;
        self.update_task(id, "Change % complete", |t| t.percent_complete = pct.min(100))
    }

    /// Moves a task to start on `date`. Auto-scheduled tasks get a
    /// "Start No Earlier Than" constraint (like MS Project); manual tasks are pinned.
    pub fn move_task_to(&mut self, id: TaskId, date: NaiveDate) -> Result<(), CommandError> {
        self.ensure_leaf(id)?;
        let date = self.project.calendar.next_working(date);
        self.update_task(id, "Move task", |t| match t.mode {
            ScheduleMode::Manual => t.start = date,
            ScheduleMode::Auto => t.constraint = Constraint::StartNoEarlierThan(date),
        })
    }

    /// Moves a task's start to `date` and keeps its current finish, so the
    /// duration changes (dragging the left end of a bar). One undo step.
    pub fn set_start_keep_finish(&mut self, id: TaskId, date: NaiveDate) -> Result<(), CommandError> {
        self.ensure_leaf(id)?;
        let pos = self.pos(id)?;
        let finish = self.schedule().times[pos].finish;
        let cal = &self.project.calendar;
        let date = cal.next_working(date);
        let days = cal.working_days_between(date, finish).max(1) as u32;
        self.update_task(id, "Change start", |t| {
            t.duration = days;
            match t.mode {
                ScheduleMode::Manual => t.start = date,
                ScheduleMode::Auto => t.constraint = Constraint::StartNoEarlierThan(date),
            }
        })
    }

    pub fn set_mode(&mut self, id: TaskId, mode: ScheduleMode) -> Result<(), CommandError> {
        self.ensure_leaf(id)?;
        self.update_task(id, "Change task mode", |t| t.mode = mode)
    }

    pub fn set_constraint(&mut self, id: TaskId, c: Constraint) -> Result<(), CommandError> {
        self.update_task(id, "Change constraint", |t| t.constraint = c)
    }

    pub fn set_deadline(&mut self, id: TaskId, d: Option<NaiveDate>) -> Result<(), CommandError> {
        self.update_task(id, "Change deadline", |t| t.deadline = d)
    }

    pub fn set_notes(&mut self, id: TaskId, notes: &str) -> Result<(), CommandError> {
        self.update_task(id, "Edit notes", |t| t.notes = notes.to_string())
    }

    /// Expands/collapses a summary. This is view state: not undoable, not "dirty".
    pub fn set_collapsed(&mut self, id: TaskId, collapsed: bool) {
        if let Some(p) = self.project.position(id) {
            self.project.data_mut().tasks[p].collapsed = collapsed;
        }
    }

    // ---------------------------------------------------------------- links

    pub fn link_problem(&self, pred: TaskId, succ: TaskId, kind: LinkKind) -> Option<LinkProblem> {
        schedule::link_problem(&self.project, pred, succ, kind)
    }

    pub fn add_link(&mut self, pred: TaskId, succ: TaskId, kind: LinkKind, lag: i32) -> Result<LinkId, CommandError> {
        if let Some(problem) = self.link_problem(pred, succ, kind) {
            return Err(problem.into());
        }
        let id = LinkId(self.project.alloc_id());
        self.execute(
            "Link tasks",
            Op::AddLink(Link {
                id,
                pred,
                succ,
                kind,
                lag,
            }),
        )?;
        Ok(id)
    }

    /// Changes a link's type and lag.
    pub fn update_link(&mut self, id: LinkId, kind: LinkKind, lag: i32) -> Result<(), CommandError> {
        let old = *self.project.link(id).ok_or(OpError::UnknownLink)?;
        if old.kind == kind && old.lag == lag {
            return Err(CommandError::NothingToDo);
        }
        if kind.constrains_successor_finish() && self.project.is_summary(self.pos(old.succ)?) {
            return Err(LinkProblem::FinishLinkToSummary.into());
        }
        self.execute("Edit link", Op::UpdateLink(Link { kind, lag, ..old }))
    }

    pub fn remove_link(&mut self, id: LinkId) -> Result<(), CommandError> {
        self.execute("Remove link", Op::RemoveLink(id))
    }

    /// Runs several ops as one undo step. `f` applies ops through the given closure,
    /// so later checks see earlier changes; any error rolls everything back.
    fn transaction(
        &mut self,
        label: &str,
        f: impl FnOnce(
            &mut Project,
            &mut dyn FnMut(&mut Project, Op) -> Result<(), CommandError>,
        ) -> Result<(), CommandError>,
    ) -> Result<(), CommandError> {
        let mut inverses: Vec<Op> = Vec::new();
        let result = {
            let mut apply = |p: &mut Project, op: Op| -> Result<(), CommandError> {
                inverses.push(op.apply(p)?);
                Ok(())
            };
            f(&mut self.project, &mut apply)
        };
        if let Err(e) = result {
            for inv in inverses.into_iter().rev() {
                inv.apply(&mut self.project).expect("rollback cannot fail");
            }
            self.reschedule();
            return Err(e);
        }
        if inverses.is_empty() {
            return Err(CommandError::NothingToDo);
        }
        inverses.reverse();
        let id = self.next_entry;
        self.next_entry += 1;
        self.undo.push(Entry {
            id,
            label: label.to_string(),
            op: Op::Batch(inverses),
        });
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.reschedule();
        Ok(())
    }

    /// Links the tasks finish-to-start in row order (MS Project's "Link Tasks").
    pub fn link_tasks(&mut self, ids: &[TaskId]) -> Result<(), CommandError> {
        let mut rows: Vec<usize> = ids.iter().map(|&id| self.pos(id)).collect::<Result<_, _>>()?;
        rows.sort_unstable();
        rows.dedup();
        let chain: Vec<TaskId> = rows.iter().map(|&r| self.project.tasks[r].id).collect();
        self.transaction("Link tasks", |p, apply| {
            for pair in chain.windows(2) {
                match schedule::link_problem(p, pair[0], pair[1], LinkKind::FinishToStart) {
                    None => {}
                    Some(LinkProblem::Duplicate) => continue,
                    Some(problem) => return Err(problem.into()),
                }
                let id = LinkId(p.alloc_id());
                apply(
                    p,
                    Op::AddLink(Link {
                        id,
                        pred: pair[0],
                        succ: pair[1],
                        kind: LinkKind::FinishToStart,
                        lag: 0,
                    }),
                )?;
            }
            Ok(())
        })
    }

    /// Removes links among the given tasks, or all links of a single task.
    pub fn unlink_tasks(&mut self, ids: &[TaskId]) -> Result<(), CommandError> {
        let set: std::collections::HashSet<TaskId> = ids.iter().copied().collect();
        let single = set.len() == 1;
        let ops: Vec<Op> = self
            .project
            .links
            .iter()
            .filter(|l| {
                if single {
                    set.contains(&l.pred) || set.contains(&l.succ)
                } else {
                    set.contains(&l.pred) && set.contains(&l.succ)
                }
            })
            .map(|l| Op::RemoveLink(l.id))
            .collect();
        if ops.is_empty() {
            return Err(CommandError::NothingToDo);
        }
        self.execute("Unlink tasks", Op::Batch(ops))
    }

    /// Replaces all predecessors of `task` with the given list (pred, kind, lag).
    pub fn set_predecessors(&mut self, task: TaskId, preds: &[(TaskId, LinkKind, i32)]) -> Result<(), CommandError> {
        self.pos(task)?;
        let preds = preds.to_vec();
        self.transaction("Edit predecessors", |p, apply| {
            let existing: Vec<Link> = p.links_into(task).copied().collect();
            for l in &existing {
                match preds.iter().find(|(pred, _, _)| *pred == l.pred) {
                    None => apply(p, Op::RemoveLink(l.id))?,
                    Some(&(_, kind, lag)) if kind != l.kind || lag != l.lag => {
                        apply(p, Op::RemoveLink(l.id))?;
                    }
                    Some(_) => {}
                }
            }
            for &(pred, kind, lag) in &preds {
                if p.links.iter().any(|l| l.pred == pred && l.succ == task) {
                    continue; // unchanged
                }
                if let Some(problem) = schedule::link_problem(p, pred, task, kind) {
                    return Err(problem.into());
                }
                let id = LinkId(p.alloc_id());
                apply(
                    p,
                    Op::AddLink(Link {
                        id,
                        pred,
                        succ: task,
                        kind,
                        lag,
                    }),
                )?;
            }
            Ok(())
        })
    }

    // ---------------------------------------------------------------- resources

    pub fn add_resource(&mut self, name: &str) -> Result<ResourceId, CommandError> {
        let id = ResourceId(self.project.alloc_id());
        let initials = name
            .split_whitespace()
            .filter_map(|w| w.chars().next())
            .flat_map(char::to_uppercase)
            .collect();
        self.execute(
            "Add resource",
            Op::InsertResource {
                at: self.project.resources.len(),
                resource: Resource {
                    id,
                    name: name.to_string(),
                    initials,
                    max_units: 100,
                },
            },
        )?;
        Ok(id)
    }

    pub fn update_resource(&mut self, resource: Resource) -> Result<(), CommandError> {
        if self.project.resource(resource.id) == Some(&resource) {
            return Err(CommandError::NothingToDo);
        }
        self.execute("Edit resource", Op::UpdateResource(resource))
    }

    pub fn remove_resource(&mut self, id: ResourceId) -> Result<(), CommandError> {
        let mut ops: Vec<Op> = self
            .project
            .assignments
            .iter()
            .filter(|a| a.resource == id)
            .map(|a| Op::RemoveAssignment {
                task: a.task,
                resource: a.resource,
            })
            .collect();
        ops.push(Op::RemoveResource(id));
        self.execute("Remove resource", Op::Batch(ops))
    }

    /// Assigns a resource to a task (or changes its units if already assigned).
    pub fn assign(&mut self, task: TaskId, resource: ResourceId, units: u32) -> Result<(), CommandError> {
        let a = Assignment { task, resource, units };
        match self
            .project
            .assignments
            .iter()
            .find(|x| x.task == task && x.resource == resource)
        {
            Some(existing) if existing.units == units => Err(CommandError::NothingToDo),
            Some(_) => self.execute("Change assignment", Op::UpdateAssignment(a)),
            None => self.execute("Assign resource", Op::AddAssignment(a)),
        }
    }

    pub fn unassign(&mut self, task: TaskId, resource: ResourceId) -> Result<(), CommandError> {
        self.execute("Remove assignment", Op::RemoveAssignment { task, resource })
    }

    // ---------------------------------------------------------------- project

    pub fn set_calendar(&mut self, calendar: Calendar) -> Result<(), CommandError> {
        if self.project.calendar == calendar {
            return Err(CommandError::NothingToDo);
        }
        self.execute("Change calendar", Op::SetCalendar(calendar))
    }

    pub fn set_project_info(&mut self, name: &str, start: NaiveDate) -> Result<(), CommandError> {
        if self.project.name == name && self.project.start == start {
            return Err(CommandError::NothingToDo);
        }
        self.execute(
            "Project information",
            Op::SetProjectInfo {
                name: name.to_string(),
                start,
            },
        )
    }

    /// Saves the current schedule into a baseline slot.
    pub fn set_baseline(&mut self, slot: u8, name: &str, today: NaiveDate) -> Result<(), CommandError> {
        let entries = self
            .project
            .tasks
            .iter()
            .zip(&self.schedule.times)
            .map(|(t, tt)| {
                (
                    t.id,
                    BaselineEntry {
                        start: tt.start,
                        finish: tt.finish,
                        duration: (tt.ef - tt.es).max(0) as u32,
                    },
                )
            })
            .collect();
        self.execute(
            "Set baseline",
            Op::SetBaseline {
                slot,
                baseline: Some(Baseline {
                    name: name.to_string(),
                    saved_on: today,
                    entries,
                }),
            },
        )
    }

    pub fn clear_baseline(&mut self, slot: u8) -> Result<(), CommandError> {
        if !self.project.baselines.contains_key(&slot) {
            return Err(CommandError::NothingToDo);
        }
        self.execute("Clear baseline", Op::SetBaseline { slot, baseline: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    fn doc_with(n: usize) -> (Document, Vec<TaskId>) {
        let mut doc = Document::new(Project::new("Test", d(5)));
        let ids = (0..n)
            .map(|i| doc.insert_task(i, &format!("Task {}", i + 1)).unwrap())
            .collect();
        doc.mark_saved();
        (doc, ids)
    }

    #[test]
    fn undo_redo_and_dirty_tracking() {
        let (mut doc, ids) = doc_with(2);
        assert!(!doc.is_dirty());
        doc.set_duration(ids[0], 5).unwrap();
        doc.add_link(ids[0], ids[1], LinkKind::FinishToStart, 0).unwrap();
        assert!(doc.is_dirty());
        assert_eq!(doc.schedule().times[1].start, d(12));
        assert!(doc.undo());
        assert_eq!(doc.schedule().times[1].start, d(5));
        assert!(doc.undo());
        assert!(!doc.is_dirty());
        assert!(doc.redo() && doc.redo());
        assert_eq!(doc.schedule().times[1].start, d(12));
        assert_eq!(doc.redo_label(), None);
        assert_eq!(doc.undo_label(), Some("Link tasks"));
    }

    #[test]
    fn set_start_keeps_the_finish() {
        let (mut doc, ids) = doc_with(1);
        doc.set_duration(ids[0], 5).unwrap();
        doc.move_task_to(ids[0], d(12)).unwrap(); // Mon 12 – Fri 16
        let times = |doc: &Document| (doc.schedule().times[0].start, doc.schedule().times[0].finish);
        assert_eq!(times(&doc), (d(12), d(16)));
        // Earlier start: Wed 7 → Fri 16 is 8 working days (the weekend doesn't count).
        doc.set_start_keep_finish(ids[0], d(7)).unwrap();
        assert_eq!(times(&doc), (d(7), d(16)));
        assert_eq!(doc.project().tasks[0].duration, 8);
        // Later start: Wed 14 → Fri 16.
        doc.set_start_keep_finish(ids[0], d(14)).unwrap();
        assert_eq!(times(&doc), (d(14), d(16)));
        assert_eq!(doc.project().tasks[0].duration, 3);
        // Each change is a single undo step.
        assert_eq!(doc.undo_label(), Some("Change start"));
        assert!(doc.undo());
        assert_eq!(times(&doc), (d(7), d(16)));
        assert!(doc.undo());
        assert_eq!(times(&doc), (d(12), d(16)));
        // Manual tasks move their own start.
        doc.set_mode(ids[0], ScheduleMode::Manual).unwrap();
        doc.set_start_keep_finish(ids[0], d(13)).unwrap();
        assert_eq!(times(&doc), (d(13), d(16)));
        assert_eq!(doc.project().tasks[0].start, d(13));
    }

    #[test]
    fn move_task_before_a_row() {
        let (mut doc, ids) = doc_with(5);
        doc.indent(&[ids[1], ids[2]]).unwrap(); // T1 { T2, T3 }, T4, T5
        let outline =
            |doc: &Document| -> Vec<(TaskId, u32)> { doc.project().tasks.iter().map(|t| (t.id, t.level)).collect() };
        let start = outline(&doc);
        // T5 dropped above T2 becomes T1's first child.
        doc.move_task_before(ids[4], 1).unwrap();
        assert_eq!(
            outline(&doc),
            [(ids[0], 0), (ids[4], 1), (ids[1], 1), (ids[2], 1), (ids[3], 0)]
        );
        assert_eq!(doc.undo_label(), Some("Move task"));
        assert!(doc.undo());
        assert_eq!(outline(&doc), start);
        // A summary moves with its subtasks; dropping at the end makes it top level.
        doc.move_task_before(ids[0], 5).unwrap();
        assert_eq!(
            outline(&doc),
            [(ids[3], 0), (ids[4], 0), (ids[0], 0), (ids[1], 1), (ids[2], 1)]
        );
        assert!(doc.undo());
        // Not into its own subtree, and not onto itself.
        assert_eq!(doc.move_task_before(ids[0], 2), Err(CommandError::NothingToDo));
        assert_eq!(doc.move_task_before(ids[0], 0), Err(CommandError::NothingToDo));
        assert_eq!(doc.move_task_before(ids[0], 3), Err(CommandError::NothingToDo));
        assert_eq!(doc.move_task_before(ids[3], 3), Err(CommandError::NothingToDo));
        // A subtask dropped above a top-level task leaves its summary.
        doc.move_task_before(ids[1], 3).unwrap();
        assert_eq!(
            outline(&doc),
            [(ids[0], 0), (ids[2], 1), (ids[1], 0), (ids[3], 0), (ids[4], 0)]
        );
    }

    #[test]
    fn indent_outdent_and_move() {
        let (mut doc, ids) = doc_with(4);
        assert_eq!(doc.indent(&[ids[0]]), Err(CommandError::NothingToDo));
        doc.indent(&[ids[1], ids[2]]).unwrap();
        let levels: Vec<u32> = doc.project().tasks.iter().map(|t| t.level).collect();
        assert_eq!(levels, [0, 1, 1, 0]);
        doc.move_down(ids[1]).unwrap();
        let order: Vec<TaskId> = doc.project().tasks.iter().map(|t| t.id).collect();
        assert_eq!(order, [ids[0], ids[2], ids[1], ids[3]]);
        // Moving the summary moves its children with it.
        doc.move_down(ids[0]).unwrap();
        let order: Vec<TaskId> = doc.project().tasks.iter().map(|t| t.id).collect();
        assert_eq!(order, [ids[3], ids[0], ids[2], ids[1]]);
        doc.outdent(&[ids[2]]).unwrap();
        let levels: Vec<u32> = doc.project().tasks.iter().map(|t| t.level).collect();
        assert_eq!(levels, [0, 0, 0, 1]);
    }

    #[test]
    fn delete_removes_subtree_links_and_assignments() {
        let (mut doc, ids) = doc_with(4);
        doc.indent(&[ids[1]]).unwrap();
        doc.add_link(ids[1], ids[2], LinkKind::FinishToStart, 0).unwrap();
        let r = doc.add_resource("Ada Lovelace").unwrap();
        assert_eq!(doc.project().resource(r).unwrap().initials, "AL");
        doc.assign(ids[1], r, 50).unwrap();
        doc.delete_tasks(&[ids[0]]).unwrap();
        assert_eq!(doc.project().tasks.len(), 2);
        assert!(doc.project().links.is_empty() && doc.project().assignments.is_empty());
        doc.undo();
        assert_eq!(doc.project().tasks.len(), 4);
        assert_eq!(doc.project().links.len(), 1);
        assert_eq!(doc.project().assignments.len(), 1);
    }

    #[test]
    fn link_chain_and_predecessor_editing() {
        let (mut doc, ids) = doc_with(3);
        doc.add_link(ids[2], ids[0], LinkKind::FinishToStart, 0).unwrap();
        // A→B→C would close the loop with C→A: rejected and fully rolled back.
        assert_eq!(doc.link_tasks(&ids), Err(CommandError::Link(LinkProblem::Cycle)));
        assert_eq!(doc.project().links.len(), 1);
        doc.unlink_tasks(&[ids[2]]).unwrap();
        doc.link_tasks(&ids).unwrap();
        assert_eq!(doc.project().links.len(), 2);
        doc.set_predecessors(ids[2], &[(ids[0], LinkKind::StartToStart, 2)])
            .unwrap();
        let preds: Vec<_> = doc
            .project()
            .links_into(ids[2])
            .map(|l| (l.pred, l.kind, l.lag))
            .collect();
        assert_eq!(preds, [(ids[0], LinkKind::StartToStart, 2)]);
        doc.undo();
        assert_eq!(doc.project().links_into(ids[2]).count(), 1);
        assert_eq!(doc.project().links_into(ids[2]).next().unwrap().pred, ids[1]);
    }

    #[test]
    fn moving_auto_task_sets_constraint() {
        let (mut doc, ids) = doc_with(1);
        doc.move_task_to(ids[0], d(10)).unwrap(); // Saturday → Monday
        assert_eq!(doc.project().tasks[0].constraint, Constraint::StartNoEarlierThan(d(12)));
        assert_eq!(doc.schedule().times[0].start, d(12));
    }

    #[test]
    fn baseline_snapshot() {
        let (mut doc, ids) = doc_with(1);
        doc.set_baseline(0, "Baseline", d(5)).unwrap();
        doc.set_duration(ids[0], 3).unwrap();
        let b = &doc.project().baselines[&0];
        assert_eq!(b.entries[&ids[0]].duration, 1);
        assert_eq!(doc.schedule().times[0].finish, d(7));
    }
}
