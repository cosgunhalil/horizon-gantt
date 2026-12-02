//! Chart output for Horizon Gantt: SVG scenes ([`scene`]), PNG/PDF files
//! ([`output`]) and Windows printing ([`print`]).

pub mod output;
#[cfg(windows)]
pub mod print;
pub mod scene;

pub use scene::{ChartOptions, Labels, Page, PageSetup, Paper, PrintColumn};

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("cannot draw the chart: {0}")]
    Svg(String),
    #[error("the image would be too large; use a smaller scale or export a PDF instead")]
    TooLarge,
    #[error("cannot encode the file: {0}")]
    Encode(String),
    #[error("printing failed: {0}")]
    Print(String),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}
