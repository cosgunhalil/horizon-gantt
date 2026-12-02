//! Formatting/parsing helpers and small reusable widgets.

use chrono::{Datelike, NaiveDate};
use eframe::egui::{self, DragValue, Id, Response, TextEdit, Ui};
use gantt_core::model::LinkKind;

use crate::i18n::tr;

pub fn weekday_short(monday_based: u32) -> &'static str {
    [tr("Mo"), tr("Tu"), tr("We"), tr("Th"), tr("Fr"), tr("Sa"), tr("Su")][monday_based as usize % 7]
}

pub fn weekday_long(monday_based: usize) -> &'static str {
    [
        tr("Monday"),
        tr("Tuesday"),
        tr("Wednesday"),
        tr("Thursday"),
        tr("Friday"),
        tr("Saturday"),
        tr("Sunday"),
    ][monday_based % 7]
}

pub fn month_short(month1: u32) -> &'static str {
    [
        tr("Jan"),
        tr("Feb"),
        tr("Mar"),
        tr("Apr"),
        tr("May"),
        tr("Jun"),
        tr("Jul"),
        tr("Aug"),
        tr("Sep"),
        tr("Oct"),
        tr("Nov"),
        tr("Dec"),
    ][(month1 as usize + 11) % 12]
}

pub fn month_long(month1: u32) -> &'static str {
    [
        tr("January"),
        tr("February"),
        tr("March"),
        tr("April"),
        tr("May"),
        tr("June"),
        tr("July"),
        tr("August"),
        tr("September"),
        tr("October"),
        tr("November"),
        tr("December"),
    ][(month1 as usize + 11) % 12]
}

/// Dates are shown as ISO `YYYY-MM-DD`: compact, sortable and locale-neutral.
pub fn format_date(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Accepts `YYYY-MM-DD`, `DD.MM.YYYY` and `DD/MM/YYYY`.
pub fn parse_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    ["%Y-%m-%d", "%d.%m.%Y", "%d/%m/%Y", "%Y/%m/%d"]
        .iter()
        .find_map(|f| NaiveDate::parse_from_str(s, f).ok())
}

pub fn format_duration(days: u32) -> String {
    if days == 1 {
        format!("1 {}", tr("day"))
    } else {
        format!("{days} {}", tr("days"))
    }
}

/// Parses "5", "5d", "5 days", "2w" (weeks of `per_week` working days).
pub fn parse_duration(s: &str, per_week: u32) -> Option<u32> {
    let s = s.trim().to_lowercase();
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let n: u32 = digits.parse().ok()?;
    let unit = s[digits.len()..].trim();
    match unit {
        "" | "d" | "day" | "days" => Some(n),
        "w" | "wk" | "week" | "weeks" => n.checked_mul(per_week),
        _ => None,
    }
}

pub use gantt_core::text::format_predecessor;

/// Parses a predecessor list such as `2, 5SS+1d`, with translated error messages.
pub fn parse_predecessors(s: &str) -> Result<Vec<(usize, LinkKind, i32)>, String> {
    use gantt_core::text::PredecessorParseError as E;
    gantt_core::text::parse_predecessors(s).map_err(|e| match e {
        E::BadRow(t) => format!("{} '{t}'", tr("Expected a row number in")),
        E::BadLag(t) => format!("{} '{t}'", tr("Cannot read the lag in")),
    })
}

pub fn to_jiff(d: NaiveDate) -> jiff::civil::Date {
    jiff::civil::Date::new(d.year() as i16, d.month() as i8, d.day() as i8)
        .unwrap_or_else(|_| jiff::civil::Date::constant(2000, 1, 1))
}

pub fn from_jiff(d: jiff::civil::Date) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::from(d.year()), d.month() as u32, d.day() as u32)
}

/// A date picker button; returns the new date when the user picks one.
pub fn date_picker(ui: &mut Ui, id_salt: &str, date: NaiveDate) -> Option<NaiveDate> {
    let mut jd = to_jiff(date);
    let r = ui.add(
        egui_extras::DatePickerButton::new(&mut jd)
            .id_salt(id_salt)
            .calendar_week(true)
            .highlight_weekends(true)
            .format("%Y-%m-%d"),
    );
    if r.changed() {
        from_jiff(jd).filter(|d| *d != date)
    } else {
        None
    }
}

/// A `DragValue` that only reports a value once the user has finished dragging or
/// typing, so one gesture becomes one undo step.
pub fn buffered_drag<T>(
    ui: &mut Ui,
    id: Id,
    current: T,
    build: impl FnOnce(DragValue<'_>) -> DragValue<'_>,
) -> Option<T>
where
    T: egui::emath::Numeric + Default + Send + Sync + 'static,
{
    let mut value: T = ui.data(|d| d.get_temp(id)).unwrap_or(current);
    let r: Response = ui.add(build(DragValue::new(&mut value)));
    if r.dragged() || r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, value));
        None
    } else {
        ui.data_mut(|d| d.remove_temp::<T>(id));
        (value != current).then_some(value)
    }
}

/// A text field that reports its text once editing ends (Enter or focus lost).
pub fn buffered_text(ui: &mut Ui, id: Id, current: &str, multiline: bool, width: f32) -> Option<String> {
    let mut text: String = ui.data(|d| d.get_temp(id)).unwrap_or_else(|| current.to_string());
    let edit = if multiline {
        TextEdit::multiline(&mut text).desired_rows(4)
    } else {
        TextEdit::singleline(&mut text)
    };
    let r = ui.add(edit.desired_width(width));
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, text));
        None
    } else {
        ui.data_mut(|d| d.remove_temp::<String>(id));
        (r.lost_focus() && text != current).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("5", 5), Some(5));
        assert_eq!(parse_duration(" 3 days", 5), Some(3));
        assert_eq!(parse_duration("2w", 5), Some(10));
        assert_eq!(parse_duration("x", 5), None);
        assert_eq!(parse_duration("4h", 5), None);
    }

    #[test]
    fn predecessor_errors_are_readable() {
        assert!(parse_predecessors("x").unwrap_err().contains("'x'"));
        assert_eq!(parse_predecessors("2").unwrap(), vec![(2, LinkKind::FinishToStart, 0)]);
    }

    #[test]
    fn dates() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
        assert_eq!(parse_date("2026-12-07"), Some(d));
        assert_eq!(parse_date("07.12.2026"), Some(d));
        assert_eq!(from_jiff(to_jiff(d)), Some(d));
    }
}
