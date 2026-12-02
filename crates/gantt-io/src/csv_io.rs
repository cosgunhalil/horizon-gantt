//! CSV task lists. Export writes UTF-8 with a BOM so Excel shows non-ASCII names
//! correctly; import sniffs the delimiter (`,` `;` or tab — European Excel uses `;`).

use chrono::NaiveDate;
use gantt_core::Document;

use crate::table::{self, Cell, ProjectInfo, Table};
use crate::{ImportResult, IoError};

pub fn export(doc: &Document) -> Result<Vec<u8>, IoError> {
    let t = table::tasks_table(doc);
    let mut out = vec![0xEF, 0xBB, 0xBF];
    {
        let mut w = csv::Writer::from_writer(&mut out);
        w.write_record(&t.headers).map_err(|e| IoError::Csv(e.to_string()))?;
        for row in &t.rows {
            w.write_record(row.iter().map(Cell::to_text))
                .map_err(|e| IoError::Csv(e.to_string()))?;
        }
        w.flush()?;
    }
    Ok(out)
}

fn sniff_delimiter(text: &str) -> u8 {
    let first = text.lines().next().unwrap_or("");
    b",;\t"
        .iter()
        .copied()
        .max_by_key(|d| first.matches(*d as char).count())
        .unwrap_or(b',')
}

pub fn import(bytes: &[u8], default_name: &str, today: NaiveDate) -> Result<ImportResult, IoError> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    // Accept UTF-8; fall back to Windows-1252-ish Latin-1 for older Excel exports.
    let text: String = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => bytes.iter().map(|&b| b as char).collect(),
    };
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(sniff_delimiter(&text))
        .flexible(true)
        .trim(csv::Trim::Fields)
        .from_reader(text.as_bytes());
    let headers: Vec<String> = reader
        .headers()
        .map_err(|e| IoError::Csv(e.to_string()))?
        .iter()
        .map(str::to_string)
        .collect();
    let mut rows = Vec::new();
    for rec in reader.records() {
        let rec = rec.map_err(|e| IoError::Csv(e.to_string()))?;
        rows.push(
            rec.iter()
                .map(|s| {
                    if s.is_empty() {
                        Cell::Empty
                    } else {
                        Cell::Text(s.to_string())
                    }
                })
                .collect(),
        );
    }
    table::project_from_tables(
        &Table { headers, rows },
        None,
        ProjectInfo::default(),
        default_name,
        today,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semicolon_csv_with_bom() {
        let csv =
            "\u{feff}Name;Duration;Start;Predecessors;Outline Level\nPhase;;;;1\nA;3;16.11.2026;;2\nB;2;;2SS+1;2\n";
        let r = import(csv.as_bytes(), "Plan", NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()).unwrap();
        let p = &r.project;
        assert_eq!(p.tasks.len(), 3);
        assert!(p.is_summary(0));
        assert_eq!(p.links.len(), 1);
        assert_eq!(p.links[0].lag, 1);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }
}
