//! Markdown (`.md`) import/export.
//!
//! Export writes a readable document that renders well on GitHub and in any Markdown
//! viewer and imports back without loss:
//!
//! ```markdown
//! # Website relaunch
//!
//! | Setting | Value |
//! |---|---|
//! | Start | 2026-11-16 |
//! ...
//!
//! ## Tasks
//!
//! | ID | WBS | Outline Level | Name | ... |
//! |---:|---|---:|---|...
//! | 1 | 1 | 1 | **Phase 1** | ... |
//!
//! ## Resources
//! ...
//!
//! ## Baselines
//!
//! | Slot | Baseline | Saved On | ID | Task | Start | Finish | Duration (days) |
//! ...
//! ```
//!
//! Import reads those tables (in any column order, using the same aliases as CSV).
//! Without a task table it falls back to plain or checkbox lists, where nesting
//! becomes the outline and `[x]` means 100 % complete:
//!
//! ```markdown
//! - [x] Design
//!   - [x] Wireframes
//!   - [ ] Visual design
//! - [ ] Build
//! ```

use chrono::NaiveDate;
use gantt_core::Document;

use crate::table::{self, Cell, ProjectInfo, Table, norm};
use crate::{ImportResult, IoError};

/// Non-breaking spaces indent names in rendered tables; `trim()` removes them on import.
const INDENT: &str = "\u{a0}\u{a0}\u{a0}\u{a0}";

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '|' => o.push_str("\\|"),
            '<' => o.push_str("&lt;"),
            '\r' => {}
            '\n' => o.push_str("<br>"),
            c => o.push(c),
        }
    }
    o
}

fn unescape(s: &str) -> String {
    let s = s
        .replace("<br />", "\n")
        .replace("<br/>", "\n")
        .replace("<br>", "\n")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let mut o = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some(n @ ('\\' | '|')) => o.push(n),
                Some(n) => {
                    o.push('\\');
                    o.push(n);
                }
                None => o.push('\\'),
            }
        } else {
            o.push(c);
        }
    }
    o
}

fn row(cells: impl IntoIterator<Item = String>) -> String {
    let cells: Vec<String> = cells.into_iter().collect();
    format!("| {} |\n", cells.join(" | "))
}

fn separator(right_aligned: impl Iterator<Item = bool>) -> String {
    row(right_aligned.map(|r| if r { "---:".to_string() } else { "---".to_string() }))
}

fn write_table(out: &mut String, t: &Table, right_aligned: &[&str]) {
    out.push_str(&row(t.headers.iter().map(|h| escape(h))));
    out.push_str(&separator(
        t.headers.iter().map(|h| right_aligned.contains(&h.as_str())),
    ));
    for r in &t.rows {
        out.push_str(&row(r.iter().map(|c| escape(&c.to_text()))));
    }
}

pub fn export(doc: &Document) -> String {
    let p = doc.project();
    let mut out = format!("# {}\n\n", escape(&p.name));

    out.push_str("| Setting | Value |\n|---|---|\n");
    for (key, value) in table::project_info_rows(p) {
        out.push_str(&row([key.to_string(), escape(&value.to_text())]));
    }
    let s = doc.schedule();
    out.push_str(&row([
        "Finish".to_string(),
        s.project_finish.format("%Y-%m-%d").to_string(),
    ]));

    out.push_str("\n## Tasks\n\n");
    let mut tasks = table::tasks_table(doc);
    let name_col = tasks.headers.iter().position(|h| h == "Name").unwrap_or(3);
    for (pos, r) in tasks.rows.iter_mut().enumerate() {
        let name = r[name_col].to_text();
        let indent = INDENT.repeat(p.tasks[pos].level as usize);
        let shown = if p.is_summary(pos) { format!("**{name}**") } else { name };
        r[name_col] = Cell::Text(format!("{indent}{shown}"));
    }
    write_table(
        &mut out,
        &tasks,
        &["ID", "Outline Level", "Duration (days)", "% Complete"],
    );

    if !p.resources.is_empty() {
        out.push_str("\n## Resources\n\n");
        write_table(&mut out, &table::resources_table(p), &["Max Units (%)"]);
    }
    if !p.baselines.is_empty() {
        out.push_str(
            "
## Baselines

",
        );
        write_table(&mut out, &table::baselines_table(p), &["Slot", "ID", "Duration (days)"]);
    }
    out
}

// ------------------------------------------------------------------ import

/// Splits `| a | b \| c |` into cells, honouring escaped pipes.
fn split_row(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                cur.push(c);
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '|' => cells.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        cells.push(cur);
    }
    cells
        .into_iter()
        .map(|c| unescape(c.trim()).trim().to_string())
        .collect()
}

fn is_separator(line: &str) -> bool {
    let cells = split_row(line);
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

/// Removes surrounding `**bold**` / `__bold__` / `*italic*` / `` `code` `` markers.
fn strip_emphasis(s: &str) -> String {
    let mut s = s.trim();
    for m in ["**", "__", "*", "_", "`", "~~"] {
        if s.len() > 2 * m.len() && s.starts_with(m) && s.ends_with(m) {
            s = &s[m.len()..s.len() - m.len()];
        }
    }
    s.trim().to_string()
}

struct MdTable {
    section: String,
    table: Table,
}

fn tables(text: &str) -> (Option<String>, Vec<MdTable>) {
    let lines: Vec<&str> = text.lines().collect();
    let mut title = None;
    let mut section = String::new();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i].trim();
        if let Some(h) = l.strip_prefix("# ") {
            title.get_or_insert_with(|| strip_emphasis(&unescape(h.trim())));
        } else if l.starts_with('#') {
            section = norm(l.trim_start_matches('#'));
        } else if l.starts_with('|') && i + 1 < lines.len() && is_separator(lines[i + 1]) {
            let headers = split_row(l);
            let mut rows = Vec::new();
            i += 2;
            while i < lines.len() && lines[i].trim().starts_with('|') {
                rows.push(
                    split_row(lines[i])
                        .into_iter()
                        .map(|c| if c.is_empty() { Cell::Empty } else { Cell::Text(c) })
                        .collect(),
                );
                i += 1;
            }
            out.push(MdTable {
                section: section.clone(),
                table: Table { headers, rows },
            });
            continue;
        }
        i += 1;
    }
    (title, out)
}

/// Fallback: nested bullet/numbered/checkbox lists become an outline.
fn list_table(text: &str) -> Table {
    let mut rows = Vec::new();
    let mut indents: Vec<usize> = Vec::new();
    for line in text.lines() {
        let expanded = line.replace('\t', "    ");
        let indent = expanded.len() - expanded.trim_start().len();
        let t = expanded.trim_start();
        let rest = if let Some(r) = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
        {
            r
        } else {
            let digits = t.chars().take_while(char::is_ascii_digit).count();
            match t[digits..]
                .strip_prefix(". ")
                .or_else(|| t[digits..].strip_prefix(") "))
            {
                Some(r) if digits > 0 => r,
                _ => continue,
            }
        };
        let (done, name) = match rest.get(..3) {
            Some("[x]") | Some("[X]") => (Some(true), &rest[3..]),
            Some("[ ]") => (Some(false), &rest[3..]),
            _ => (None, rest),
        };
        let name = strip_emphasis(&unescape(name.trim()));
        if name.is_empty() {
            continue;
        }
        while indents.last().is_some_and(|&i| i > indent) {
            indents.pop();
        }
        if indents.last() != Some(&indent) {
            indents.push(indent);
        }
        let level = indents.len() - 1;
        rows.push(vec![
            Cell::Number(level as f64),
            Cell::Text(name),
            match done {
                Some(true) => Cell::Number(100.0),
                _ => Cell::Empty,
            },
        ]);
    }
    Table {
        headers: vec!["Outline Level".into(), "Name".into(), "% Complete".into()],
        rows,
    }
}

pub fn import(text: &str, default_name: &str, today: NaiveDate) -> Result<ImportResult, IoError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let (title, found) = tables(text);
    let has = |t: &Table, aliases: &[&str]| t.headers.iter().any(|h| aliases.iter().any(|a| norm(h) == norm(a)));

    let resources_idx = found.iter().position(|t| t.section.contains("resource"));
    let baselines_idx = found.iter().position(|t| t.section.contains("baseline"));
    let tasks_idx = found
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != resources_idx && Some(*i) != baselines_idx)
        .find(|(_, t)| {
            t.section.contains("task")
                || has(&t.table, &["Name", "Task Name", "Task", "Title"]) && t.table.headers.len() > 2
        })
        .map(|(i, _)| i);
    let info_idx = found.iter().position(|t| {
        t.table.headers.len() == 2 && (has(&t.table, &["Setting", "Key", "Property"]) || t.section.contains("project"))
    });

    let mut warnings = Vec::new();
    let mut info = match info_idx {
        Some(i) => {
            let rows: Vec<(String, Cell)> = found[i]
                .table
                .rows
                .iter()
                .filter_map(|r| Some((r.first()?.to_text(), r.get(1).cloned().unwrap_or(Cell::Empty))))
                .collect();
            ProjectInfo::from_rows(&rows, &mut warnings)
        }
        None => ProjectInfo::default(),
    };
    if info.name.is_none() {
        info.name = title;
    }

    let mut task_table = match tasks_idx {
        Some(i) => found[i].table.clone(),
        None => list_table(text),
    };
    if task_table.rows.is_empty() {
        return Err(IoError::Empty);
    }
    // Names may be bold (summaries) or indented with non-breaking spaces.
    if let Some(c) = task_table
        .headers
        .iter()
        .position(|h| ["name", "taskname", "task", "title"].contains(&norm(h).as_str()))
    {
        for r in &mut task_table.rows {
            if let Some(Cell::Text(s)) = r.get_mut(c) {
                *s = strip_emphasis(s.trim());
            }
        }
    }
    let resources = resources_idx.map(|i| &found[i].table);
    let (mut result, ids) = table::project_from_tables_with_ids(&task_table, resources, info, default_name, today)?;
    if let Some(i) = baselines_idx {
        table::apply_baselines(&mut result.project, &found[i].table, &ids, today, &mut warnings)?;
    }
    warnings.append(&mut result.warnings);
    result.warnings = warnings;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
    }

    #[test]
    fn escaping_round_trips() {
        let s = "a | b \\ c\nline <two> & more";
        let cells = split_row(&format!("| {} | x |", escape(s)));
        assert_eq!(cells, vec![s.to_string(), "x".to_string()]);
    }

    #[test]
    fn checklist_becomes_outline() {
        let md = "# Garden\n\nSome intro text.\n\n- [x] Plan\n  - [x] Measure beds\n  - [ ] Buy seeds\n- [ ] **Plant**\n  1. Tomatoes\n  2. Herbs\n";
        let r = import(md, "x", today()).unwrap();
        let p = r.project;
        assert_eq!(p.name, "Garden");
        let names: Vec<&str> = p.tasks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            ["Plan", "Measure beds", "Buy seeds", "Plant", "Tomatoes", "Herbs"]
        );
        let levels: Vec<u32> = p.tasks.iter().map(|t| t.level).collect();
        assert_eq!(levels, [0, 1, 1, 0, 1, 1]);
        assert_eq!(p.tasks[1].percent_complete, 100);
        assert_eq!(p.tasks[2].percent_complete, 0);
    }

    #[test]
    fn hand_written_table() {
        let md = "## Plan\n\n| Task | Start | Duration | Depends on |\n|:--|--|--:|--|\n| Draft | 2026-12-07 | 3d | |\n| Review | | 2 | 1 |\n";
        let r = import(md, "fallback", today()).unwrap();
        assert_eq!(r.project.name, "fallback");
        assert_eq!(r.project.tasks.len(), 2);
        assert_eq!(r.project.links.len(), 1);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }

    #[test]
    fn hand_written_baselines() {
        let md = "## Tasks

| ID | Name | Duration |
|--|--|--|
| 10 | Draft | 3 |
| 20 | Review | 2 |

                  ## Baselines

| Baseline | ID | Start | Finish |
|--|--|--|--|
                  | Baseline 2 | 10 | 2026-12-07 | 2026-12-09 |
                  | Baseline 2 | 99 | 2026-12-07 | 2026-12-09 |
                  | Baseline 2 | 20 | soon | 2026-12-09 |
                  | Baseline 12 | 10 | 2026-12-07 | 2026-12-09 |
";
        let r = import(md, "x", today()).unwrap();
        let p = &r.project;
        assert_eq!(p.baselines.len(), 1);
        let b = &p.baselines[&2];
        assert_eq!(b.name, "Baseline 2");
        assert_eq!(b.entries.len(), 1);
        assert_eq!(
            b.entries[&p.tasks[0].id].duration, 3,
            "duration computed from the dates"
        );
        assert_eq!(r.warnings.len(), 3, "{:?}", r.warnings);
    }

    #[test]
    fn nothing_to_import() {
        assert!(matches!(
            import("# Empty\n\nJust prose.\n", "x", today()),
            Err(IoError::Empty)
        ));
    }
}
