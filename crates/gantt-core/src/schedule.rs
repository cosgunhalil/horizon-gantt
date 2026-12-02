//! Scheduling engine: forward pass (early dates), backward pass (late dates),
//! total slack and the critical path.
//!
//! The dependency graph has one node per leaf task and two nodes per summary task:
//! an *in* node that pushes start constraints from links into the summary down to its
//! children, and an *out* node that rolls the children's dates up. That lets links
//! target or originate from summary tasks (phases) without expanding them to every
//! child pair, so the graph stays O(tasks + links).
//!
//! All arithmetic happens on working-day indices (see [`crate::calendar`]); spans are
//! half-open `[es, ef)`.

use chrono::NaiveDate;

use crate::calendar::Calendar;
use crate::model::{Constraint, LinkId, LinkKind, Project, ScheduleMode, Task, TaskId};

/// Computed dates for one task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskTimes {
    /// Early start / exclusive early finish (working-day indices).
    pub es: i64,
    pub ef: i64,
    /// Late start / exclusive late finish.
    pub ls: i64,
    pub lf: i64,
    pub start: NaiveDate,
    pub finish: NaiveDate,
    pub critical: bool,
}

impl TaskTimes {
    /// Total slack (float) in working days. Negative means a constraint or deadline
    /// cannot be met.
    pub fn total_slack(&self) -> i64 {
        self.ls - self.es
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleWarning {
    /// These tasks are part of a dependency loop; their dates are approximate.
    Cycle(Vec<TaskId>),
    /// The link is not schedulable (e.g. it connects a summary with its own child).
    IgnoredLink(LinkId),
    DeadlineMissed(TaskId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    /// Indexed by task row (same order as `project.tasks`).
    pub times: Vec<TaskTimes>,
    pub project_start: NaiveDate,
    pub project_finish: NaiveDate,
    pub warnings: Vec<ScheduleWarning>,
}

/// Why a link cannot be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LinkProblem {
    #[error("a task cannot depend on itself")]
    SameTask,
    #[error("a summary task cannot be linked to one of its own subtasks")]
    SummaryAndChild,
    #[error("finish-to-finish and start-to-finish links cannot target a summary task")]
    FinishLinkToSummary,
    #[error("these tasks are already linked")]
    Duplicate,
    #[error("the link would create a dependency loop")]
    Cycle,
    #[error("unknown task")]
    UnknownTask,
}

struct Outline {
    parent: Vec<Option<usize>>,
    end: Vec<usize>,
    summary: Vec<bool>,
    children: Vec<Vec<usize>>,
}

impl Outline {
    fn new(tasks: &[Task]) -> Self {
        let n = tasks.len();
        let mut parent = vec![None; n];
        let mut end = vec![n; n];
        let mut children = vec![Vec::new(); n];
        let mut stack: Vec<usize> = Vec::new();
        for (p, t) in tasks.iter().enumerate() {
            while let Some(&top) = stack.last() {
                if tasks[top].level >= t.level {
                    end[top] = p;
                    stack.pop();
                } else {
                    break;
                }
            }
            parent[p] = stack.last().copied();
            if let Some(par) = parent[p] {
                children[par].push(p);
            }
            stack.push(p);
        }
        let summary = children.iter().map(|c| !c.is_empty()).collect();
        Self {
            parent,
            end,
            summary,
            children,
        }
    }

    fn is_ancestor(&self, a: usize, d: usize) -> bool {
        d > a && d < self.end[a]
    }
}

fn link_shape_problem(ol: &Outline, pred: usize, succ: usize, kind: LinkKind) -> Option<LinkProblem> {
    if pred == succ {
        Some(LinkProblem::SameTask)
    } else if ol.is_ancestor(pred, succ) || ol.is_ancestor(succ, pred) {
        Some(LinkProblem::SummaryAndChild)
    } else if ol.summary[succ] && kind.constrains_successor_finish() {
        Some(LinkProblem::FinishLinkToSummary)
    } else {
        None
    }
}

/// Node `p` is the in-node of row `p` (the only node of a leaf); `n + p` is the out-node
/// of summary row `p`.
struct Graph {
    n: usize,
    adj: Vec<Vec<usize>>,
    active: Vec<bool>,
    /// (link index, pred row, succ row) of schedulable links.
    links: Vec<(usize, usize, usize)>,
    /// Per row: indices into `links` entering / leaving that row.
    link_in: Vec<Vec<usize>>,
    link_out: Vec<Vec<usize>>,
}

impl Graph {
    fn out_node(ol: &Outline, n: usize, p: usize) -> usize {
        if ol.summary[p] { n + p } else { p }
    }

    fn build(project: &Project, ol: &Outline, extra: Option<(usize, usize)>) -> (Self, Vec<LinkId>) {
        let n = project.tasks.len();
        let mut adj = vec![Vec::new(); 2 * n];
        let mut active = vec![false; 2 * n];
        for p in 0..n {
            active[p] = true;
            if ol.summary[p] {
                active[n + p] = true;
                for &c in &ol.children[p] {
                    adj[p].push(c);
                    adj[Self::out_node(ol, n, c)].push(n + p);
                }
            }
        }
        let mut links = Vec::new();
        let mut link_in = vec![Vec::new(); n];
        let mut link_out = vec![Vec::new(); n];
        let mut ignored = Vec::new();
        for (li, l) in project.links.iter().enumerate() {
            let (Some(a), Some(b)) = (project.position(l.pred), project.position(l.succ)) else {
                ignored.push(l.id);
                continue;
            };
            if link_shape_problem(ol, a, b, l.kind).is_some() {
                ignored.push(l.id);
                continue;
            }
            adj[Self::out_node(ol, n, a)].push(b);
            link_in[b].push(links.len());
            link_out[a].push(links.len());
            links.push((li, a, b));
        }
        if let Some((a, b)) = extra {
            adj[Self::out_node(ol, n, a)].push(b);
        }
        (
            Self {
                n,
                adj,
                active,
                links,
                link_in,
                link_out,
            },
            ignored,
        )
    }

    /// Kahn's algorithm. Returns the topological order of active nodes; nodes missing
    /// from it are on (or behind) a cycle.
    fn topo(&self) -> Vec<usize> {
        let mut indeg = vec![0u32; 2 * self.n];
        for (u, targets) in self.adj.iter().enumerate() {
            if self.active[u] {
                for &v in targets {
                    indeg[v] += 1;
                }
            }
        }
        let mut queue: Vec<usize> = (0..2 * self.n).filter(|&u| self.active[u] && indeg[u] == 0).collect();
        // Process in reverse so pops come out in ascending node order (stable, row-ordered).
        queue.reverse();
        let mut order = Vec::with_capacity(2 * self.n);
        while let Some(u) = queue.pop() {
            order.push(u);
            for &v in &self.adj[u] {
                indeg[v] -= 1;
                if indeg[v] == 0 {
                    queue.push(v);
                }
            }
        }
        order
    }

    fn active_count(&self) -> usize {
        self.active.iter().filter(|a| **a).count()
    }
}

/// Checks whether a new link `pred → succ` would be valid.
pub fn link_problem(project: &Project, pred: TaskId, succ: TaskId, kind: LinkKind) -> Option<LinkProblem> {
    let (Some(a), Some(b)) = (project.position(pred), project.position(succ)) else {
        return Some(LinkProblem::UnknownTask);
    };
    if project.links.iter().any(|l| l.pred == pred && l.succ == succ) {
        return Some(LinkProblem::Duplicate);
    }
    let ol = Outline::new(&project.tasks);
    if let Some(p) = link_shape_problem(&ol, a, b, kind) {
        return Some(p);
    }
    let (g, _) = Graph::build(project, &ol, Some((a, b)));
    // Only report a loop the new link introduces, not one that already existed.
    let (g0, _) = Graph::build(project, &ol, None);
    (g.topo().len() < g0.topo().len()).then_some(LinkProblem::Cycle)
}

fn rollup_percent(tasks: &[Task], ol: &Outline) -> Vec<u8> {
    let n = tasks.len();
    // (duration-weighted percent sum, duration sum, plain percent sum, leaf count)
    let mut acc = vec![(0u64, 0u64, 0u64, 0u64); n];
    let mut out = vec![0u8; n];
    for p in (0..n).rev() {
        if ol.summary[p] {
            let mut a = (0, 0, 0, 0);
            for &c in &ol.children[p] {
                a.0 += acc[c].0;
                a.1 += acc[c].1;
                a.2 += acc[c].2;
                a.3 += acc[c].3;
            }
            acc[p] = a;
            out[p] = (a.0 + a.1 / 2).checked_div(a.1).unwrap_or(a.2 / a.3.max(1)) as u8;
        } else {
            let t = &tasks[p];
            let pct = u64::from(t.percent_complete.min(100));
            acc[p] = (u64::from(t.duration) * pct, u64::from(t.duration), pct, 1);
            out[p] = t.percent_complete;
        }
    }
    out
}

/// Schedules the project, writes computed dates back into auto-scheduled and summary
/// tasks, and returns early/late dates for every task.
pub fn schedule(project: &mut Project) -> Schedule {
    let cal: Calendar = project.calendar.clone();
    let start_idx = cal.index(project.start);
    let n = project.tasks.len();
    if n == 0 {
        let d = cal.date(start_idx);
        return Schedule {
            times: Vec::new(),
            project_start: d,
            project_finish: d,
            warnings: Vec::new(),
        };
    }

    let ol = Outline::new(&project.tasks);
    let (g, ignored) = Graph::build(project, &ol, None);
    let mut warnings: Vec<ScheduleWarning> = ignored.into_iter().map(ScheduleWarning::IgnoredLink).collect();

    let mut order = g.topo();
    if order.len() < g.active_count() {
        let mut done = vec![false; 2 * n];
        for &u in &order {
            done[u] = true;
        }
        let mut cyc: Vec<TaskId> = (0..n)
            .filter(|&p| !done[p] || (ol.summary[p] && !done[n + p]))
            .map(|p| project.tasks[p].id)
            .collect();
        cyc.dedup();
        warnings.push(ScheduleWarning::Cycle(cyc));
        // Approximate the rest: in-nodes top-down, then summary roll-ups bottom-up.
        order.extend((0..n).filter(|&p| !done[p]));
        order.extend((0..n).rev().filter(|&p| ol.summary[p] && !done[n + p]).map(|p| n + p));
    }

    let tasks = &project.tasks;
    let links = &project.links;
    let lag_of = |li: usize| i64::from(links[g.links[li].0].lag);
    let kind_of = |li: usize| links[g.links[li].0].kind;

    // ---------- forward pass ----------
    let mut es = vec![start_idx; n];
    let mut ef = vec![start_idx; n];
    let mut in_bound = vec![start_idx; n];
    for &u in &order {
        if u >= n {
            let p = u - n;
            es[p] = ol.children[p].iter().map(|&c| es[c]).min().unwrap_or(start_idx);
            ef[p] = ol.children[p].iter().map(|&c| ef[c]).max().unwrap_or(start_idx);
            continue;
        }
        let p = u;
        let t = &tasks[p];
        let inherited = ol.parent[p].map_or(start_idx, |par| in_bound[par]);
        if ol.summary[p] {
            let mut bound = inherited;
            for &li in &g.link_in[p] {
                let q = g.links[li].1;
                match kind_of(li) {
                    LinkKind::FinishToStart => bound = bound.max(ef[q] + lag_of(li)),
                    LinkKind::StartToStart => bound = bound.max(es[q] + lag_of(li)),
                    _ => {}
                }
            }
            if let Constraint::StartNoEarlierThan(d) | Constraint::MustStartOn(d) = t.constraint {
                bound = bound.max(cal.index(d));
            }
            in_bound[p] = bound;
            continue;
        }
        let dur = i64::from(t.duration);
        let s = if t.mode == ScheduleMode::Manual {
            cal.index(t.start)
        } else {
            let mut s = inherited;
            for &li in &g.link_in[p] {
                let q = g.links[li].1;
                let lag = lag_of(li);
                let req = match kind_of(li) {
                    LinkKind::FinishToStart => ef[q] + lag,
                    LinkKind::StartToStart => es[q] + lag,
                    LinkKind::FinishToFinish => ef[q] + lag - dur,
                    LinkKind::StartToFinish => es[q] + lag - dur,
                };
                s = s.max(req);
            }
            match t.constraint {
                Constraint::StartNoEarlierThan(d) => s = s.max(cal.index(d)),
                Constraint::FinishNoEarlierThan(d) => s = s.max(cal.end_index_for_finish(d, dur) - dur),
                Constraint::MustStartOn(d) => s = cal.index(d),
                Constraint::MustFinishOn(d) => s = cal.end_index_for_finish(d, dur) - dur,
                _ => {}
            }
            s
        };
        es[p] = s;
        ef[p] = s + dur;
    }

    let finish_idx = (0..n)
        .filter(|&p| !ol.summary[p])
        .map(|p| ef[p])
        .max()
        .unwrap_or(start_idx)
        .max(start_idx);
    let first_idx = es.iter().copied().min().unwrap_or(start_idx).min(start_idx);

    // ---------- backward pass ----------
    let mut ls = vec![finish_idx; n];
    let mut lf = vec![finish_idx; n];
    let mut out_lf_bound = vec![finish_idx; n];
    let mut out_ls_bound = vec![i64::MAX; n];
    let mut in_ls = vec![i64::MAX; n];
    for &u in order.iter().rev() {
        if u >= n {
            let p = u - n;
            let mut lf_b = finish_idx;
            let mut ls_b = i64::MAX;
            if let Some(gp) = ol.parent[p] {
                lf_b = lf_b.min(out_lf_bound[gp]);
                if es[p] == es[gp] {
                    ls_b = ls_b.min(out_ls_bound[gp]);
                }
            }
            for &li in &g.link_out[p] {
                let s = g.links[li].2;
                let (sls, slf) = if ol.summary[s] {
                    (in_ls[s], i64::MAX)
                } else {
                    (ls[s], lf[s])
                };
                let lag = lag_of(li);
                match kind_of(li) {
                    LinkKind::FinishToStart => lf_b = lf_b.min(sls.saturating_sub(lag)),
                    LinkKind::StartToStart => ls_b = ls_b.min(sls.saturating_sub(lag)),
                    LinkKind::FinishToFinish => lf_b = lf_b.min(slf.saturating_sub(lag)),
                    LinkKind::StartToFinish => ls_b = ls_b.min(slf.saturating_sub(lag)),
                }
            }
            if let Some(dl) = tasks[p].deadline {
                lf_b = lf_b.min(cal.end_index_for_finish(dl, ef[p] - es[p]));
            }
            out_lf_bound[p] = lf_b;
            out_ls_bound[p] = ls_b;
        } else if ol.summary[u] {
            let p = u;
            in_ls[p] = ol.children[p]
                .iter()
                .map(|&c| if ol.summary[c] { in_ls[c] } else { ls[c] })
                .min()
                .unwrap_or(finish_idx);
        } else {
            let p = u;
            let t = &tasks[p];
            let dur = i64::from(t.duration);
            let mut f = finish_idx;
            if let Some(par) = ol.parent[p] {
                f = f.min(out_lf_bound[par]);
                if es[p] == es[par] {
                    f = f.min(out_ls_bound[par].saturating_add(dur));
                }
            }
            for &li in &g.link_out[p] {
                let s = g.links[li].2;
                let (sls, slf) = if ol.summary[s] {
                    (in_ls[s], i64::MAX)
                } else {
                    (ls[s], lf[s])
                };
                let lag = lag_of(li);
                let bound = match kind_of(li) {
                    LinkKind::FinishToStart => sls.saturating_sub(lag),
                    LinkKind::StartToStart => sls.saturating_sub(lag).saturating_add(dur),
                    LinkKind::FinishToFinish => slf.saturating_sub(lag),
                    LinkKind::StartToFinish => slf.saturating_sub(lag).saturating_add(dur),
                };
                f = f.min(bound);
            }
            match t.constraint {
                Constraint::FinishNoLaterThan(d) | Constraint::MustFinishOn(d) => {
                    f = f.min(cal.end_index_for_finish(d, dur));
                }
                Constraint::StartNoLaterThan(d) | Constraint::MustStartOn(d) => {
                    f = f.min(cal.index(d) + dur);
                }
                _ => {}
            }
            if let Some(dl) = t.deadline {
                f = f.min(cal.end_index_for_finish(dl, dur));
            }
            lf[p] = f;
            ls[p] = f - dur;
        }
    }
    // Summary slack = the smallest slack among its children.
    for p in (0..n).rev() {
        if ol.summary[p] {
            let slack = ol.children[p].iter().map(|&c| ls[c] - es[c]).min().unwrap_or(0);
            ls[p] = es[p] + slack;
            lf[p] = ef[p] + slack;
        }
    }

    for (p, t) in tasks.iter().enumerate() {
        if let Some(dl) = t.deadline
            && ef[p] > cal.end_index_for_finish(dl, ef[p] - es[p])
        {
            warnings.push(ScheduleWarning::DeadlineMissed(t.id));
        }
    }

    let percent = rollup_percent(tasks, &ol);
    let times: Vec<TaskTimes> = (0..n)
        .map(|p| TaskTimes {
            es: es[p],
            ef: ef[p],
            ls: ls[p],
            lf: lf[p],
            start: cal.date(es[p]),
            finish: cal.finish_date(es[p], ef[p]),
            critical: ls[p] - es[p] <= 0,
        })
        .collect();

    // ---------- write back ----------
    let data = project.data_mut();
    for (p, t) in data.tasks.iter_mut().enumerate() {
        if ol.summary[p] {
            t.start = times[p].start;
            t.duration = (ef[p] - es[p]).max(0) as u32;
            t.percent_complete = percent[p];
        } else if t.mode == ScheduleMode::Auto {
            t.start = times[p].start;
        }
    }

    Schedule {
        times,
        project_start: cal.date(first_idx),
        project_finish: cal.finish_date(first_idx, finish_idx),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Link, Task};

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    /// Builds a project starting Monday 2026-01-05 from (name, level, duration).
    fn project(tasks: &[(&str, u32, u32)]) -> Project {
        let mut data = Project::new("Test", d(1, 5)).data().clone();
        for (i, (name, level, dur)) in tasks.iter().enumerate() {
            let mut t = Task::new(TaskId(i as u64 + 1), *name, d(1, 5), *dur);
            t.level = *level;
            data.tasks.push(t);
        }
        Project::from_data(data).unwrap()
    }

    fn link(p: &mut Project, pred: u64, succ: u64, kind: LinkKind, lag: i32) {
        let id = p.alloc_id();
        p.data_mut().links.push(Link {
            id: LinkId(id),
            pred: TaskId(pred),
            succ: TaskId(succ),
            kind,
            lag,
        });
    }

    fn dates(s: &Schedule, row: usize) -> (NaiveDate, NaiveDate) {
        (s.times[row].start, s.times[row].finish)
    }

    #[test]
    fn finish_to_start_chain_and_slack() {
        let mut p = project(&[("A", 0, 3), ("B", 0, 2), ("C", 0, 1)]);
        link(&mut p, 1, 2, LinkKind::FinishToStart, 0);
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 0), (d(1, 5), d(1, 7)));
        assert_eq!(dates(&s, 1), (d(1, 8), d(1, 9)));
        assert!(s.times[0].critical && s.times[1].critical);
        assert_eq!(s.times[2].total_slack(), 4);
        assert!(!s.times[2].critical);
        assert_eq!(s.project_finish, d(1, 9));
        assert_eq!(p.tasks[1].start, d(1, 8), "auto task start is written back");
    }

    #[test]
    fn lag_skips_weekend() {
        let mut p = project(&[("A", 0, 3), ("B", 0, 2)]);
        link(&mut p, 1, 2, LinkKind::FinishToStart, 2);
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 1), (d(1, 12), d(1, 13)));
    }

    #[test]
    fn other_link_kinds() {
        let mut p = project(&[("A", 0, 5), ("SS", 0, 2), ("FF", 0, 2), ("SF", 0, 2)]);
        link(&mut p, 1, 2, LinkKind::StartToStart, 1);
        link(&mut p, 1, 3, LinkKind::FinishToFinish, 0);
        link(&mut p, 1, 4, LinkKind::StartToFinish, 3);
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 1), (d(1, 6), d(1, 7)));
        assert_eq!(dates(&s, 2), (d(1, 8), d(1, 9)));
        // SF: finish ≥ A.start + 3 → exclusive end at Jan 8 → Jan 6..7
        assert_eq!(dates(&s, 3), (d(1, 6), d(1, 7)));
    }

    #[test]
    fn summary_rollup_and_links_on_summaries() {
        // Phase 1 { A(2), B(4) } → FS → C(1); X(3) → FS → Phase 1
        let mut p = project(&[("X", 0, 3), ("Phase", 0, 0), ("A", 1, 2), ("B", 1, 4), ("C", 0, 1)]);
        link(&mut p, 1, 2, LinkKind::FinishToStart, 0); // X → Phase
        link(&mut p, 2, 5, LinkKind::FinishToStart, 0); // Phase → C
        let s = schedule(&mut p);
        // X: Jan 5–7; children start Jan 8; B ends Jan 13 (Thu, Fri, Mon, Tue)
        assert_eq!(dates(&s, 2), (d(1, 8), d(1, 9)));
        assert_eq!(dates(&s, 3), (d(1, 8), d(1, 13)));
        assert_eq!(dates(&s, 1), (d(1, 8), d(1, 13)));
        assert_eq!(p.tasks[1].duration, 4);
        assert_eq!(dates(&s, 4), (d(1, 14), d(1, 14)));
        // A has 2 days of slack, B is critical, summary is critical.
        assert_eq!(s.times[2].total_slack(), 2);
        assert!(s.times[3].critical && s.times[1].critical && s.times[0].critical);
    }

    #[test]
    fn manual_task_drives_successors() {
        let mut p = project(&[("M", 0, 2), ("B", 0, 1)]);
        {
            let t = &mut p.data_mut().tasks[0];
            t.mode = ScheduleMode::Manual;
            t.start = d(1, 14);
        }
        link(&mut p, 1, 2, LinkKind::FinishToStart, 0);
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 0), (d(1, 14), d(1, 15)));
        assert_eq!(dates(&s, 1), (d(1, 16), d(1, 16)));
    }

    #[test]
    fn constraints_and_deadlines() {
        let mut p = project(&[("SNET", 0, 2), ("MFO", 0, 3), ("DL", 0, 5)]);
        p.data_mut().tasks[0].constraint = Constraint::StartNoEarlierThan(d(1, 10)); // Saturday
        p.data_mut().tasks[1].constraint = Constraint::MustFinishOn(d(1, 16));
        p.data_mut().tasks[2].deadline = Some(d(1, 7));
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 0), (d(1, 12), d(1, 13)));
        assert_eq!(dates(&s, 1), (d(1, 14), d(1, 16)));
        assert_eq!(s.times[1].total_slack(), 0);
        assert!(s.times[2].total_slack() < 0);
        assert!(s.warnings.contains(&ScheduleWarning::DeadlineMissed(TaskId(3))));
    }

    #[test]
    fn milestone_is_zero_length() {
        let mut p = project(&[("A", 0, 2), ("Done", 0, 0), ("B", 0, 1)]);
        link(&mut p, 1, 2, LinkKind::FinishToStart, 0);
        link(&mut p, 2, 3, LinkKind::FinishToStart, 0);
        let s = schedule(&mut p);
        assert_eq!(dates(&s, 1), (d(1, 7), d(1, 7)));
        assert_eq!(dates(&s, 2), (d(1, 7), d(1, 7)));
    }

    #[test]
    fn detects_cycles() {
        let mut p = project(&[("A", 0, 1), ("B", 0, 1), ("C", 0, 1)]);
        link(&mut p, 1, 2, LinkKind::FinishToStart, 0);
        link(&mut p, 2, 3, LinkKind::FinishToStart, 0);
        assert_eq!(
            link_problem(&p, TaskId(3), TaskId(1), LinkKind::FinishToStart),
            Some(LinkProblem::Cycle)
        );
        assert_eq!(link_problem(&p, TaskId(1), TaskId(3), LinkKind::FinishToStart), None);
        assert_eq!(
            link_problem(&p, TaskId(1), TaskId(2), LinkKind::FinishToStart),
            Some(LinkProblem::Duplicate)
        );
        link(&mut p, 3, 1, LinkKind::FinishToStart, 0);
        let s = schedule(&mut p);
        assert!(
            s.warnings
                .iter()
                .any(|w| matches!(w, ScheduleWarning::Cycle(ids) if ids.len() == 3))
        );
    }

    #[test]
    fn rejects_summary_child_links() {
        let p = project(&[("Phase", 0, 0), ("A", 1, 2)]);
        assert_eq!(
            link_problem(&p, TaskId(1), TaskId(2), LinkKind::FinishToStart),
            Some(LinkProblem::SummaryAndChild)
        );
        let p = project(&[("X", 0, 1), ("Phase", 0, 0), ("A", 1, 2)]);
        assert_eq!(
            link_problem(&p, TaskId(1), TaskId(2), LinkKind::FinishToFinish),
            Some(LinkProblem::FinishLinkToSummary)
        );
    }

    #[test]
    fn percent_rollup_is_duration_weighted() {
        let mut p = project(&[("Phase", 0, 0), ("A", 1, 1), ("B", 1, 3)]);
        p.data_mut().tasks[1].percent_complete = 100;
        p.data_mut().tasks[2].percent_complete = 0;
        schedule(&mut p);
        assert_eq!(p.tasks[0].percent_complete, 25);
    }

    #[test]
    fn ten_thousand_tasks_schedule_quickly() {
        let mut spec = Vec::new();
        for i in 0..10_000u32 {
            spec.push(("T", if i % 10 == 0 { 0 } else { 1 }, 1 + i % 5));
        }
        let mut p = project(&spec);
        for i in 1..10_000u64 {
            if i % 10 != 0 {
                link(&mut p, i, i + 1, LinkKind::FinishToStart, 0);
            }
        }
        let t = std::time::Instant::now();
        let s = schedule(&mut p);
        assert_eq!(s.times.len(), 10_000);
        assert!(t.elapsed().as_millis() < 2_000, "took {:?}", t.elapsed());
    }
}
