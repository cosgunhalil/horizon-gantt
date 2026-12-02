//! Excel workbooks: a "Tasks" sheet (same columns as CSV), a "Resources" sheet and a
//! "Project" sheet with name, start, working days and holidays. Import reads .xlsx,
//! .xls and .ods; sheets are found by name, falling back to the first sheet for tasks.

use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};
use chrono::{Datelike, NaiveDate};
use gantt_core::Document;
use rust_xlsxwriter::{Color, ExcelDateTime, Format, FormatBorder, Workbook, Worksheet, XlsxError};

use crate::table::{self, Cell, ProjectInfo, Table, excel_serial_to_date, norm};
use crate::{ImportResult, IoError};

fn xerr(e: XlsxError) -> IoError {
    IoError::Excel(e.to_string())
}

struct Formats {
    header: Format,
    date: Format,
    date_bold: Format,
    bold: Format,
    plain: Format,
}

fn write_cell(ws: &mut Worksheet, row: u32, col: u16, cell: &Cell, f: &Formats, bold: bool) -> Result<(), XlsxError> {
    let fmt = if bold { &f.bold } else { &f.plain };
    match cell {
        Cell::Empty => {}
        Cell::Text(s) => {
            ws.write_string_with_format(row, col, s, fmt)?;
        }
        Cell::Number(n) => {
            ws.write_number_with_format(row, col, *n, fmt)?;
        }
        Cell::Date(d) => {
            let dt = ExcelDateTime::from_ymd(d.year() as u16, d.month() as u8, d.day() as u8)?;
            ws.write_datetime_with_format(row, col, &dt, if bold { &f.date_bold } else { &f.date })?;
        }
    }
    Ok(())
}

fn write_header(ws: &mut Worksheet, headers: &[String], f: &Formats) -> Result<(), XlsxError> {
    for (c, h) in headers.iter().enumerate() {
        ws.write_string_with_format(0, c as u16, h, &f.header)?;
    }
    ws.set_freeze_panes(1, 0)?;
    Ok(())
}

pub fn export(doc: &Document, path: &Path) -> Result<(), IoError> {
    let project = doc.project();
    let f = Formats {
        header: Format::new()
            .set_bold()
            .set_background_color(Color::RGB(0xDCE6F2))
            .set_border_bottom(FormatBorder::Thin),
        date: Format::new().set_num_format("yyyy-mm-dd"),
        date_bold: Format::new().set_num_format("yyyy-mm-dd").set_bold(),
        bold: Format::new().set_bold(),
        plain: Format::new(),
    };
    let mut wb = Workbook::new();

    // Tasks
    let tasks = table::tasks_table(doc);
    let ws = wb.add_worksheet();
    ws.set_name("Tasks").map_err(xerr)?;
    write_header(ws, &tasks.headers, &f).map_err(xerr)?;
    let name_col = tasks.headers.iter().position(|h| h == "Name").unwrap_or(3) as u16;
    for (r, row) in tasks.rows.iter().enumerate() {
        let summary = project.is_summary(r);
        for (c, cell) in row.iter().enumerate() {
            let c = c as u16;
            if c == name_col {
                // Indent names by outline level, like MS Project.
                let level = project.tasks[r].level.min(15) as u8;
                let mut fmt = Format::new().set_indent(level);
                if summary {
                    fmt = fmt.set_bold();
                }
                ws.write_string_with_format(r as u32 + 1, c, cell.to_text(), &fmt)
                    .map_err(xerr)?;
            } else {
                write_cell(ws, r as u32 + 1, c, cell, &f, summary).map_err(xerr)?;
            }
        }
    }
    let widths = [
        6.0, 8.0, 8.0, 40.0, 9.0, 10.0, 12.0, 12.0, 11.0, 16.0, 28.0, 10.0, 13.0, 12.0, 40.0,
    ];
    for (c, w) in widths.iter().enumerate() {
        ws.set_column_width(c as u16, *w).map_err(xerr)?;
    }
    if !tasks.rows.is_empty() {
        ws.autofilter(0, 0, tasks.rows.len() as u32, tasks.headers.len() as u16 - 1)
            .map_err(xerr)?;
    }

    // Resources
    let res = table::resources_table(project);
    let ws = wb.add_worksheet();
    ws.set_name("Resources").map_err(xerr)?;
    write_header(ws, &res.headers, &f).map_err(xerr)?;
    for (r, row) in res.rows.iter().enumerate() {
        for (c, cell) in row.iter().enumerate() {
            write_cell(ws, r as u32 + 1, c as u16, cell, &f, false).map_err(xerr)?;
        }
    }
    ws.set_column_width(0, 28.0).map_err(xerr)?;
    ws.set_column_width(1, 10.0).map_err(xerr)?;
    ws.set_column_width(2, 14.0).map_err(xerr)?;

    // Project
    let ws = wb.add_worksheet();
    ws.set_name("Project").map_err(xerr)?;
    for (r, (key, value)) in table::project_info_rows(project).iter().enumerate() {
        ws.write_string_with_format(r as u32, 0, *key, &f.bold).map_err(xerr)?;
        write_cell(ws, r as u32, 1, value, &f, false).map_err(xerr)?;
    }
    ws.set_column_width(0, 16.0).map_err(xerr)?;
    ws.set_column_width(1, 50.0).map_err(xerr)?;

    wb.save(path).map_err(xerr)
}

fn to_cell(d: &Data) -> Cell {
    match d {
        Data::Empty | Data::Error(_) => Cell::Empty,
        Data::String(s) => Cell::Text(s.clone()),
        Data::Int(i) => Cell::Number(*i as f64),
        Data::Float(f) => Cell::Number(*f),
        Data::Bool(b) => Cell::Text(if *b { "TRUE" } else { "FALSE" }.to_string()),
        Data::DateTime(dt) => excel_serial_to_date(dt.as_f64()).map_or(Cell::Empty, Cell::Date),
        Data::DateTimeIso(s) | Data::DurationIso(s) => Cell::Text(s.clone()),
    }
}

fn sheet_table(rows: Vec<Vec<Cell>>) -> Table {
    let mut it = rows.into_iter();
    let headers = it
        .next()
        .map(|r| r.iter().map(Cell::to_text).collect())
        .unwrap_or_default();
    Table {
        headers,
        rows: it.collect(),
    }
}

pub fn import(path: &Path, default_name: &str, today: NaiveDate) -> Result<ImportResult, IoError> {
    let mut wb = open_workbook_auto(path).map_err(|e| IoError::Excel(e.to_string()))?;
    let names = wb.sheet_names();
    let find = |wanted: &[&str]| {
        names
            .iter()
            .find(|n| wanted.iter().any(|w| norm(n) == norm(w)))
            .cloned()
    };
    let mut read = |name: &str| -> Result<Vec<Vec<Cell>>, IoError> {
        let range = wb.worksheet_range(name).map_err(|e| IoError::Excel(e.to_string()))?;
        Ok(range.rows().map(|r| r.iter().map(to_cell).collect()).collect())
    };
    let task_sheet = find(&["Tasks", "Task", "Schedule", "Plan"])
        .or_else(|| names.first().cloned())
        .ok_or(IoError::Empty)?;
    let tasks = sheet_table(read(&task_sheet)?);
    let resources = match find(&["Resources", "Resource", "Team"]) {
        Some(n) if n != task_sheet => Some(sheet_table(read(&n)?)),
        _ => None,
    };
    let mut warnings = Vec::new();
    let info = match find(&["Project", "Project Info", "Settings"]) {
        Some(n) if n != task_sheet => {
            let rows: Vec<(String, Cell)> = read(&n)?
                .into_iter()
                .filter_map(|r| {
                    let mut it = r.into_iter();
                    Some((it.next()?.to_text(), it.next().unwrap_or(Cell::Empty)))
                })
                .collect();
            ProjectInfo::from_rows(&rows, &mut warnings)
        }
        _ => ProjectInfo::default(),
    };
    let mut result = table::project_from_tables(&tasks, resources.as_ref(), info, default_name, today)?;
    warnings.append(&mut result.warnings);
    result.warnings = warnings;
    Ok(result)
}
