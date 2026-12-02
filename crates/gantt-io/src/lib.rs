//! Import and export of projects in other formats.
//!
//! * [`markdown`] – Markdown documents: readable tables that import back losslessly,
//!   plus plain/checkbox lists as a quick way to sketch a plan.
//! * [`mspdi`] – Microsoft Project XML (MSPDI), readable by MS Project, ProjectLibre,
//!   GanttProject and most planning tools.
//! * [`csv_io`] – CSV task lists (Excel, Google Sheets, Jira/Asana exports).
//! * [`xlsx`] – Excel workbooks with Tasks, Resources and Project sheets.
//!
//! CSV and Excel share one column mapping in [`table`].

pub mod csv_io;
pub mod markdown;
pub mod mspdi;
pub mod table;
pub mod xlsx;

use std::path::Path;

use chrono::NaiveDate;
use gantt_core::{Document, Project};

#[derive(Debug, thiserror::Error)]
pub enum IoError {
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
    #[error("cannot read the CSV file: {0}")]
    Csv(String),
    #[error("Excel error: {0}")]
    Excel(String),
    #[error("cannot read the XML file: {0}")]
    Xml(String),
    #[error("the file has no '{0}' column")]
    MissingColumn(&'static str),
    #[error("the file contains no tasks")]
    Empty,
    #[error("unsupported file type (use .md, .xml, .csv or .xlsx)")]
    UnsupportedFormat,
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Markdown,
    MsProjectXml,
    Csv,
    Excel,
}

impl Format {
    /// In menu order: Markdown first.
    pub const ALL: [Format; 4] = [Format::Markdown, Format::MsProjectXml, Format::Excel, Format::Csv];

    pub fn from_path(path: &Path) -> Option<Format> {
        let ext = path.extension()?.to_string_lossy().to_lowercase();
        match ext.as_str() {
            "md" | "markdown" => Some(Format::Markdown),
            "xml" => Some(Format::MsProjectXml),
            "csv" | "txt" => Some(Format::Csv),
            "xlsx" | "xlsm" | "xls" | "ods" => Some(Format::Excel),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Markdown => "md",
            Format::MsProjectXml => "xml",
            Format::Csv => "csv",
            Format::Excel => "xlsx",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Format::Markdown => "Markdown",
            Format::MsProjectXml => "Microsoft Project XML",
            Format::Csv => "CSV",
            Format::Excel => "Excel workbook",
        }
    }
}

/// A freshly imported project plus anything that could not be imported exactly.
#[derive(Debug)]
pub struct ImportResult {
    pub project: Project,
    pub warnings: Vec<String>,
}

/// Imports a file, choosing the format from its extension. `today` is used for
/// defaults such as the project start when the file has no dates.
pub fn import(path: &Path, today: NaiveDate) -> Result<ImportResult, IoError> {
    let default_name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Imported project".to_string());
    match Format::from_path(path).ok_or(IoError::UnsupportedFormat)? {
        Format::Markdown => markdown::import(&std::fs::read_to_string(path)?, &default_name, today),
        Format::MsProjectXml => mspdi::import(&std::fs::read_to_string(path)?, &default_name, today),
        Format::Csv => csv_io::import(&std::fs::read(path)?, &default_name, today),
        Format::Excel => xlsx::import(path, &default_name, today),
    }
}

/// Exports the document (with its current schedule) in the given format.
pub fn export(doc: &Document, path: &Path, format: Format) -> Result<(), IoError> {
    match format {
        Format::Markdown => std::fs::write(path, markdown::export(doc))?,
        Format::MsProjectXml => std::fs::write(path, mspdi::export(doc))?,
        Format::Csv => std::fs::write(path, csv_io::export(doc)?)?,
        Format::Excel => xlsx::export(doc, path)?,
    }
    Ok(())
}
