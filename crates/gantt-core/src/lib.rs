//! Core of Horizon Gantt: everything that does not depend on the UI or on storage.
//!
//! * [`calendar`] – working-day calendar (weekly pattern + holidays) with O(log n) date ⇄ index math.
//! * [`model`] – the project: tasks in outline order, dependency links, resources, baselines.
//! * [`schedule`] – forward/backward pass scheduler, critical path and slack.
//! * [`ops`] – reversible edit operations (the basis of undo/redo).
//! * [`document`] – a project plus its schedule and undo history; high-level editing commands.
//! * [`resources`] – resource load and over-allocation analysis.

pub mod calendar;
pub mod document;
pub mod model;
pub mod ops;
pub mod resources;
pub mod schedule;
pub mod text;

pub use calendar::Calendar;
pub use document::{CommandError, Document};
pub use model::*;
pub use schedule::{Schedule, TaskTimes};
