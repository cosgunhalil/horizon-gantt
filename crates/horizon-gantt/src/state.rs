//! UI state shared between the chart, the details panel and the app shell.

use std::collections::HashSet;

use chrono::NaiveDate;
use gantt_core::Calendar;
use gantt_core::Document;
use gantt_core::model::{Constraint, LinkId, LinkKind, Resource, ResourceId, ScheduleMode, TaskId};
use gantt_core::resources::{self, ResourceLoad};

use crate::util::format_predecessor;

/// Everything the UI can ask the app to do. Widgets only read the document and push
/// actions; the app applies them after drawing, which keeps borrowing simple and
/// puts every edit through one place (undo, error reporting, cache invalidation).
#[derive(Debug, Clone)]
pub enum Action {
    Select {
        task: TaskId,
        ctrl: bool,
        shift: bool,
    },
    SelectOnly(TaskId),
    ToggleCollapse(TaskId),
    SetAllCollapsed(bool),
    /// Insert a new task at this row and start editing its name.
    InsertTaskAt(usize),
    InsertTask,
    DeleteSelected,
    Indent,
    Outdent,
    MoveUp,
    MoveDown,
    /// Drag-and-drop in the grid: move the task (and subtasks) above row `before`.
    MoveBefore(TaskId, usize),
    LinkSelected,
    UnlinkSelected,
    CommitCell {
        task: TaskId,
        column: Column,
        text: String,
    },
    Rename(TaskId, String),
    SetDuration(TaskId, u32),
    SetPercent(TaskId, u8),
    MoveTo(TaskId, NaiveDate),
    /// New start, same finish (dragging a bar's left end).
    SetStart(TaskId, NaiveDate),
    SetMode(TaskId, ScheduleMode),
    SetConstraint(TaskId, Constraint),
    SetDeadline(TaskId, Option<NaiveDate>),
    SetNotes(TaskId, String),
    AddLink {
        pred: TaskId,
        succ: TaskId,
        kind: LinkKind,
        lag: i32,
    },
    UpdateLink {
        id: LinkId,
        kind: LinkKind,
        lag: i32,
    },
    RemoveLink(LinkId),
    Assign {
        task: TaskId,
        resource: ResourceId,
        units: u32,
    },
    Unassign {
        task: TaskId,
        resource: ResourceId,
    },
    SetProjectInfo {
        name: String,
        start: NaiveDate,
    },
    SetCalendar(Calendar),
    AddResource(String),
    UpdateResource(Resource),
    RemoveResource(ResourceId),
    SetBaseline(u8),
    ClearBaseline(u8),
    ScrollToSelection,
    ScrollToToday,
    Undo,
    Redo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Id,
    Name,
    Duration,
    Start,
    Finish,
    Percent,
    Predecessors,
    Resources,
}

impl Column {
    pub fn editable(self) -> bool {
        !matches!(self, Column::Id | Column::Finish | Column::Resources)
    }
}

/// Grid column widths in pixels, in the order of `chart::columns()`.
pub const DEFAULT_COLUMN_WIDTHS: [f32; 8] = [42.0, 230.0, 72.0, 88.0, 88.0, 44.0, 96.0, 140.0];

/// The narrowest a grid column can be dragged.
pub const MIN_COLUMN_WIDTH: f32 = 24.0;

/// Width of the task grid (left of the splitter): by default, and at the least.
pub const DEFAULT_GRID_WIDTH: f32 = 560.0;
pub const MIN_GRID_WIDTH: f32 = 120.0;

#[derive(Debug, Clone)]
pub struct ViewState {
    /// Timeline scale.
    pub px_per_day: f64,
    /// World x (pixels from the timeline origin) at the left edge of the timeline.
    pub scroll_x: f64,
    pub scroll_y: f32,
    pub grid_width: f32,
    /// Width of each grid column; resized by dragging the header borders.
    pub column_widths: [f32; 8],
    pub row_height: f32,
    pub show_critical: bool,
    pub baseline_slot: Option<u8>,
    /// Requests handled by the chart on its next frame.
    pub scroll_to_row: Option<usize>,
    pub scroll_to_date: Option<NaiveDate>,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            px_per_day: 24.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            grid_width: DEFAULT_GRID_WIDTH,
            column_widths: DEFAULT_COLUMN_WIDTHS,
            row_height: 26.0,
            show_critical: true,
            baseline_slot: Some(0),
            scroll_to_row: None,
            scroll_to_date: None,
        }
    }
}

impl ViewState {
    /// Whether the grid and its columns have their default widths.
    pub fn has_default_widths(&self) -> bool {
        self.grid_width == DEFAULT_GRID_WIDTH && self.column_widths == DEFAULT_COLUMN_WIDTHS
    }

    /// Puts the grid and its columns back to their default widths.
    pub fn reset_widths(&mut self) {
        self.grid_width = DEFAULT_GRID_WIDTH;
        self.column_widths = DEFAULT_COLUMN_WIDTHS;
    }
}

#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// In click order.
    pub tasks: Vec<TaskId>,
    pub anchor: Option<TaskId>,
}

impl Selection {
    pub fn contains(&self, id: TaskId) -> bool {
        self.tasks.contains(&id)
    }

    pub fn single(&self) -> Option<TaskId> {
        (self.tasks.len() == 1).then(|| self.tasks[0])
    }

    pub fn set_only(&mut self, id: TaskId) {
        self.tasks = vec![id];
        self.anchor = Some(id);
    }
}

/// Values derived from the document, recomputed only after it changes.
#[derive(Debug, Clone, Default)]
pub struct Derived {
    /// Rows shown (not inside a collapsed summary), in order.
    pub visible: Vec<usize>,
    /// Task row → index in `visible`.
    pub row_of_pos: Vec<Option<usize>>,
    pub wbs: Vec<String>,
    pub pred_text: Vec<String>,
    pub res_text: Vec<String>,
    pub loads: Vec<ResourceLoad>,
    pub overallocated: HashSet<TaskId>,
}

impl Derived {
    /// False if this cache was built for a different version of the document's
    /// task list (wrong length), which would make row lookups go out of bounds.
    pub fn matches(&self, doc: &Document) -> bool {
        let n = doc.project().tasks.len();
        self.row_of_pos.len() == n && self.wbs.len() == n && self.pred_text.len() == n && self.res_text.len() == n
    }

    pub fn compute(doc: &Document) -> Self {
        let p = doc.project();
        let n = p.tasks.len();
        let visible = p.visible_rows();
        let mut row_of_pos = vec![None; n];
        for (i, &pos) in visible.iter().enumerate() {
            row_of_pos[pos] = Some(i);
        }
        let mut pred_parts: Vec<Vec<String>> = vec![Vec::new(); n];
        for l in &p.links {
            if let (Some(a), Some(b)) = (p.position(l.pred), p.position(l.succ)) {
                pred_parts[b].push(format_predecessor(a + 1, l.kind, l.lag));
            }
        }
        let mut res_parts: Vec<Vec<String>> = vec![Vec::new(); n];
        for a in &p.assignments {
            if let (Some(pos), Some(r)) = (p.position(a.task), p.resource(a.resource)) {
                res_parts[pos].push(if a.units == 100 {
                    r.name.clone()
                } else {
                    format!("{} [{}%]", r.name, a.units)
                });
            }
        }
        let loads = resources::resource_loads(p, doc.schedule());
        let overallocated = resources::overallocated_tasks(p, doc.schedule(), &loads);
        Self {
            visible,
            row_of_pos,
            wbs: p.wbs_codes(),
            pred_text: pred_parts.into_iter().map(|v| v.join(", ")).collect(),
            res_text: res_parts.into_iter().map(|v| v.join(", ")).collect(),
            loads,
            overallocated,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reset_widths_restores_the_defaults() {
        let mut view = ViewState::default();
        assert!(view.has_default_widths());
        view.column_widths[1] = 430.0;
        view.grid_width = 760.0;
        assert!(!view.has_default_widths());
        view.reset_widths();
        assert!(view.has_default_widths());
        assert_eq!(view.column_widths, DEFAULT_COLUMN_WIDTHS);
        assert_eq!(view.grid_width, DEFAULT_GRID_WIDTH);
    }
}
