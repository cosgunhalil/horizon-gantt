//! Reversible edit operations.
//!
//! Every change to a project goes through [`Op::apply`], which returns the inverse
//! operation. The undo stack is simply a stack of inverses, so undo/redo costs memory
//! proportional to the edit, not to the project size (important for 10k-task plans).

use std::mem;

use chrono::NaiveDate;

use crate::calendar::Calendar;
use crate::model::{Assignment, BASELINE_SLOTS, Baseline, Link, LinkId, Project, Resource, ResourceId, Task, TaskId};

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// Replace the task with the same id (its outline level must not change).
    UpdateTask(Task),
    InsertTasks {
        at: usize,
        tasks: Vec<Task>,
    },
    /// Remove rows `at..at+count`. No links or assignments may refer to them.
    RemoveTasks {
        at: usize,
        count: usize,
    },
    SetLevels {
        at: usize,
        levels: Vec<u32>,
    },
    /// Remove rows `from..from+len` and re-insert them so they start at row `to`.
    MoveBlock {
        from: usize,
        len: usize,
        to: usize,
    },
    /// Like `MoveBlock`, and also gives the moved rows new outline levels (one per
    /// row), so a drag-and-drop between levels is a single valid step.
    MoveBlockToLevels {
        from: usize,
        to: usize,
        levels: Vec<u32>,
    },
    AddLink(Link),
    RemoveLink(LinkId),
    UpdateLink(Link),
    InsertResource {
        at: usize,
        resource: Resource,
    },
    RemoveResource(ResourceId),
    UpdateResource(Resource),
    AddAssignment(Assignment),
    RemoveAssignment {
        task: TaskId,
        resource: ResourceId,
    },
    UpdateAssignment(Assignment),
    SetCalendar(Calendar),
    SetProjectInfo {
        name: String,
        start: NaiveDate,
    },
    SetBaseline {
        slot: u8,
        baseline: Option<Baseline>,
    },
    /// Applied in order; if one fails the earlier ones are rolled back.
    Batch(Vec<Op>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpError {
    #[error("unknown task")]
    UnknownTask,
    #[error("unknown link")]
    UnknownLink,
    #[error("unknown resource")]
    UnknownResource,
    #[error("unknown assignment")]
    UnknownAssignment,
    #[error("row out of range")]
    OutOfRange,
    #[error("the change would break the outline structure")]
    InvalidOutline,
    #[error("duplicate id")]
    DuplicateId,
    #[error("the task is still referenced by links or assignments")]
    StillReferenced,
    #[error("invalid value")]
    InvalidValue,
}

fn check_outline(p: &Project) -> Result<(), OpError> {
    p.check_outline().map_err(|_| OpError::InvalidOutline)
}

impl Op {
    /// Applies the operation and returns its inverse. On error the project is unchanged.
    pub fn apply(self, p: &mut Project) -> Result<Op, OpError> {
        match self {
            Op::UpdateTask(task) => {
                let pos = p.position(task.id).ok_or(OpError::UnknownTask)?;
                if task.percent_complete > 100 || task.level != p.tasks[pos].level {
                    return Err(OpError::InvalidValue);
                }
                let old = mem::replace(&mut p.data_mut().tasks[pos], task);
                Ok(Op::UpdateTask(old))
            }
            Op::InsertTasks { at, tasks } => {
                if at > p.tasks.len() {
                    return Err(OpError::OutOfRange);
                }
                let mut ids = std::collections::HashSet::new();
                for t in &tasks {
                    if p.position(t.id).is_some() || !ids.insert(t.id) {
                        return Err(OpError::DuplicateId);
                    }
                    if t.percent_complete > 100 {
                        return Err(OpError::InvalidValue);
                    }
                }
                let count = tasks.len();
                p.data_mut().tasks.splice(at..at, tasks);
                p.rebuild_index();
                if let Err(e) = check_outline(p) {
                    p.data_mut().tasks.drain(at..at + count);
                    p.rebuild_index();
                    return Err(e);
                }
                Ok(Op::RemoveTasks { at, count })
            }
            Op::RemoveTasks { at, count } => {
                if at + count > p.tasks.len() {
                    return Err(OpError::OutOfRange);
                }
                let ids: std::collections::HashSet<TaskId> = p.tasks[at..at + count].iter().map(|t| t.id).collect();
                if p.links.iter().any(|l| ids.contains(&l.pred) || ids.contains(&l.succ))
                    || p.assignments.iter().any(|a| ids.contains(&a.task))
                {
                    return Err(OpError::StillReferenced);
                }
                let removed: Vec<Task> = p.data_mut().tasks.drain(at..at + count).collect();
                p.rebuild_index();
                if let Err(e) = check_outline(p) {
                    p.data_mut().tasks.splice(at..at, removed);
                    p.rebuild_index();
                    return Err(e);
                }
                Ok(Op::InsertTasks { at, tasks: removed })
            }
            Op::SetLevels { at, levels } => {
                if at + levels.len() > p.tasks.len() {
                    return Err(OpError::OutOfRange);
                }
                let swap = |p: &mut Project, levels: &[u32]| -> Vec<u32> {
                    p.data_mut().tasks[at..at + levels.len()]
                        .iter_mut()
                        .zip(levels)
                        .map(|(t, l)| mem::replace(&mut t.level, *l))
                        .collect()
                };
                let old = swap(p, &levels);
                if let Err(e) = check_outline(p) {
                    swap(p, &old);
                    return Err(e);
                }
                Ok(Op::SetLevels { at, levels: old })
            }
            Op::MoveBlock { from, len, to } => {
                let n = p.tasks.len();
                if from + len > n || to + len > n {
                    return Err(OpError::OutOfRange);
                }
                let mv = |p: &mut Project, from: usize, to: usize| {
                    let block: Vec<Task> = p.data_mut().tasks.drain(from..from + len).collect();
                    p.data_mut().tasks.splice(to..to, block);
                    p.rebuild_index();
                };
                mv(p, from, to);
                if let Err(e) = check_outline(p) {
                    mv(p, to, from);
                    return Err(e);
                }
                Ok(Op::MoveBlock {
                    from: to,
                    len,
                    to: from,
                })
            }
            Op::MoveBlockToLevels { from, to, levels } => {
                let n = p.tasks.len();
                let len = levels.len();
                if from + len > n || to + len > n {
                    return Err(OpError::OutOfRange);
                }
                let mv = |p: &mut Project, from: usize, to: usize, levels: &[u32]| -> Vec<u32> {
                    let mut block: Vec<Task> = p.data_mut().tasks.drain(from..from + len).collect();
                    let old = block
                        .iter_mut()
                        .zip(levels)
                        .map(|(t, l)| mem::replace(&mut t.level, *l))
                        .collect();
                    p.data_mut().tasks.splice(to..to, block);
                    p.rebuild_index();
                    old
                };
                let old = mv(p, from, to, &levels);
                if let Err(e) = check_outline(p) {
                    mv(p, to, from, &old);
                    return Err(e);
                }
                Ok(Op::MoveBlockToLevels {
                    from: to,
                    to: from,
                    levels: old,
                })
            }
            Op::AddLink(link) => {
                if p.position(link.pred).is_none() || p.position(link.succ).is_none() {
                    return Err(OpError::UnknownTask);
                }
                if p.link(link.id).is_some() {
                    return Err(OpError::DuplicateId);
                }
                p.data_mut().links.push(link);
                Ok(Op::RemoveLink(link.id))
            }
            Op::RemoveLink(id) => {
                let i = p.links.iter().position(|l| l.id == id).ok_or(OpError::UnknownLink)?;
                Ok(Op::AddLink(p.data_mut().links.remove(i)))
            }
            Op::UpdateLink(link) => {
                if p.position(link.pred).is_none() || p.position(link.succ).is_none() {
                    return Err(OpError::UnknownTask);
                }
                let i = p
                    .links
                    .iter()
                    .position(|l| l.id == link.id)
                    .ok_or(OpError::UnknownLink)?;
                Ok(Op::UpdateLink(mem::replace(&mut p.data_mut().links[i], link)))
            }
            Op::InsertResource { at, resource } => {
                if at > p.resources.len() {
                    return Err(OpError::OutOfRange);
                }
                if p.resource(resource.id).is_some() {
                    return Err(OpError::DuplicateId);
                }
                let id = resource.id;
                p.data_mut().resources.insert(at, resource);
                Ok(Op::RemoveResource(id))
            }
            Op::RemoveResource(id) => {
                let at = p
                    .resources
                    .iter()
                    .position(|r| r.id == id)
                    .ok_or(OpError::UnknownResource)?;
                if p.assignments.iter().any(|a| a.resource == id) {
                    return Err(OpError::StillReferenced);
                }
                let resource = p.data_mut().resources.remove(at);
                Ok(Op::InsertResource { at, resource })
            }
            Op::UpdateResource(resource) => {
                let i = p
                    .resources
                    .iter()
                    .position(|r| r.id == resource.id)
                    .ok_or(OpError::UnknownResource)?;
                Ok(Op::UpdateResource(mem::replace(
                    &mut p.data_mut().resources[i],
                    resource,
                )))
            }
            Op::AddAssignment(a) => {
                if p.position(a.task).is_none() {
                    return Err(OpError::UnknownTask);
                }
                if p.resource(a.resource).is_none() {
                    return Err(OpError::UnknownResource);
                }
                if p.assignments
                    .iter()
                    .any(|x| x.task == a.task && x.resource == a.resource)
                {
                    return Err(OpError::DuplicateId);
                }
                p.data_mut().assignments.push(a);
                Ok(Op::RemoveAssignment {
                    task: a.task,
                    resource: a.resource,
                })
            }
            Op::RemoveAssignment { task, resource } => {
                let i = p
                    .assignments
                    .iter()
                    .position(|a| a.task == task && a.resource == resource)
                    .ok_or(OpError::UnknownAssignment)?;
                Ok(Op::AddAssignment(p.data_mut().assignments.remove(i)))
            }
            Op::UpdateAssignment(a) => {
                let i = p
                    .assignments
                    .iter()
                    .position(|x| x.task == a.task && x.resource == a.resource)
                    .ok_or(OpError::UnknownAssignment)?;
                Ok(Op::UpdateAssignment(mem::replace(&mut p.data_mut().assignments[i], a)))
            }
            Op::SetCalendar(cal) => Ok(Op::SetCalendar(mem::replace(&mut p.data_mut().calendar, cal))),
            Op::SetProjectInfo { name, start } => {
                let data = p.data_mut();
                let old_name = mem::replace(&mut data.name, name);
                let old_start = mem::replace(&mut data.start, start);
                Ok(Op::SetProjectInfo {
                    name: old_name,
                    start: old_start,
                })
            }
            Op::SetBaseline { slot, baseline } => {
                if slot >= BASELINE_SLOTS {
                    return Err(OpError::OutOfRange);
                }
                let baselines = &mut p.data_mut().baselines;
                let old = match baseline {
                    Some(b) => baselines.insert(slot, b),
                    None => baselines.remove(&slot),
                };
                Ok(Op::SetBaseline { slot, baseline: old })
            }
            Op::Batch(ops) => {
                let mut inverses = Vec::with_capacity(ops.len());
                for op in ops {
                    match op.apply(p) {
                        Ok(inv) => inverses.push(inv),
                        Err(e) => {
                            for inv in inverses.into_iter().rev() {
                                inv.apply(p).expect("rolling back a just-applied op cannot fail");
                            }
                            return Err(e);
                        }
                    }
                }
                inverses.reverse();
                Ok(Op::Batch(inverses))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{LinkKind, ProjectData};

    fn base() -> Project {
        let d = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
        let mut data: ProjectData = Project::new("t", d).data().clone();
        for i in 1..=4 {
            data.tasks.push(Task::new(TaskId(i), format!("T{i}"), d, 1));
        }
        Project::from_data(data).unwrap()
    }

    #[test]
    fn every_op_round_trips() {
        let mut p = base();
        let original = p.data().clone();
        let ops = vec![
            Op::SetLevels {
                at: 1,
                levels: vec![1, 1],
            },
            // Move the whole subtree T1 { T2, T3 } below T4.
            Op::MoveBlock { from: 0, len: 3, to: 1 },
            // Make that subtree a child of T4: T4 { T1 { T2, T3 } }.
            Op::MoveBlockToLevels {
                from: 1,
                to: 1,
                levels: vec![1, 2, 2],
            },
            Op::AddLink(Link {
                id: LinkId(100),
                pred: TaskId(1),
                succ: TaskId(2),
                kind: LinkKind::FinishToStart,
                lag: 0,
            }),
            Op::InsertTasks {
                at: 4,
                tasks: vec![Task::new(TaskId(50), "new", original.start, 3)],
            },
        ];
        let mut inverses = Vec::new();
        for op in ops {
            inverses.push(op.apply(&mut p).unwrap());
        }
        assert_ne!(p.data(), &original);
        for inv in inverses.into_iter().rev() {
            inv.apply(&mut p).unwrap();
        }
        assert_eq!(p.data(), &original);
    }

    #[test]
    fn invalid_outline_is_rejected_and_rolled_back() {
        let mut p = base();
        let original = p.data().clone();
        assert_eq!(
            Op::SetLevels { at: 1, levels: vec![2] }.apply(&mut p),
            Err(OpError::InvalidOutline)
        );
        let batch = Op::Batch(vec![
            Op::SetLevels { at: 1, levels: vec![1] },
            Op::RemoveTasks { at: 9, count: 1 },
        ]);
        assert_eq!(batch.apply(&mut p), Err(OpError::OutOfRange));
        assert_eq!(p.data(), &original);
    }
}
