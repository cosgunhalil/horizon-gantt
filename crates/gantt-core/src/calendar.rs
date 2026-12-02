//! Working-day calendar.
//!
//! Scheduling works on *working-day indices*: every working day gets a consecutive
//! integer, so "add 5 working days" is just `+ 5`. [`Calendar::index`] maps a date to
//! its index (a non-working date maps to the index of the next working day) and
//! [`Calendar::date`] maps an index back to the working date.
//!
//! Task spans use a half-open range `[es, ef)` of indices: a 3-day task starting on
//! index 10 occupies 10, 11, 12 and has `ef = 13`. A milestone has `ef == es`.

use chrono::{Datelike, NaiveDate, TimeDelta};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CalendarError {
    #[error("a calendar needs at least one working weekday")]
    NoWorkingDays,
}

/// A weekly working pattern plus a list of holidays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Calendar {
    /// Monday = 0 … Sunday = 6.
    working_weekdays: [bool; 7],
    /// All holidays the user entered (sorted, unique).
    holidays: Vec<NaiveDate>,
    /// Holidays that fall on a working weekday (the only ones that change indices).
    effective_holidays: Vec<NaiveDate>,
    /// `prefix[k]` = number of working weekdays in Monday..k (exclusive).
    prefix: [i64; 8],
    per_week: i64,
}

impl Default for Calendar {
    fn default() -> Self {
        Self::standard()
    }
}

fn epoch() -> NaiveDate {
    // 2001-01-01 is a Monday.
    NaiveDate::from_ymd_opt(2001, 1, 1).expect("valid epoch")
}

fn weekday_index(d: NaiveDate) -> usize {
    d.weekday().num_days_from_monday() as usize
}

impl Calendar {
    /// Monday–Friday, no holidays.
    pub fn standard() -> Self {
        Self::new([true, true, true, true, true, false, false], [])
            .expect("standard calendar is valid")
    }

    pub fn new(
        working_weekdays: [bool; 7],
        holidays: impl IntoIterator<Item = NaiveDate>,
    ) -> Result<Self, CalendarError> {
        let mut prefix = [0i64; 8];
        for k in 0..7 {
            prefix[k + 1] = prefix[k] + i64::from(working_weekdays[k]);
        }
        let per_week = prefix[7];
        if per_week == 0 {
            return Err(CalendarError::NoWorkingDays);
        }
        let mut holidays: Vec<NaiveDate> = holidays.into_iter().collect();
        holidays.sort_unstable();
        holidays.dedup();
        let effective_holidays = holidays
            .iter()
            .copied()
            .filter(|d| working_weekdays[weekday_index(*d)])
            .collect();
        Ok(Self {
            working_weekdays,
            holidays,
            effective_holidays,
            prefix,
            per_week,
        })
    }

    pub fn working_weekdays(&self) -> [bool; 7] {
        self.working_weekdays
    }

    pub fn holidays(&self) -> &[NaiveDate] {
        &self.holidays
    }

    pub fn is_working(&self, d: NaiveDate) -> bool {
        self.working_weekdays[weekday_index(d)] && self.effective_holidays.binary_search(&d).is_err()
    }

    /// Number of working days strictly before `d` (relative to an internal origin).
    /// For a working day this is its index; for a non-working day it is the index of
    /// the next working day.
    pub fn index(&self, d: NaiveDate) -> i64 {
        let days = (d - epoch()).num_days();
        let raw = days.div_euclid(7) * self.per_week + self.prefix[days.rem_euclid(7) as usize];
        let holidays_before = self.effective_holidays.partition_point(|h| *h < d) as i64;
        raw - holidays_before
    }

    /// The working date with the given index.
    pub fn date(&self, idx: i64) -> NaiveDate {
        let week = idx.div_euclid(self.per_week);
        let rem = idx.rem_euclid(self.per_week);
        let k = (0..7)
            .find(|&k| self.working_weekdays[k] && self.prefix[k] == rem)
            .expect("per_week > 0 guarantees a match");
        // Ignoring holidays the guess can only be too early, never too late.
        let mut d = epoch() + TimeDelta::days(week * 7 + k as i64);
        loop {
            let cur = self.index(d);
            if cur == idx && self.is_working(d) {
                return d;
            }
            // The index grows by at most one per calendar day, so this never overshoots.
            d += TimeDelta::days((idx - cur).max(1));
        }
    }

    /// First working day on or after `d`.
    pub fn next_working(&self, d: NaiveDate) -> NaiveDate {
        self.date(self.index(d))
    }

    /// Exclusive end index for a task of `duration` days that must finish on `finish`.
    /// Milestones (duration 0) "finish" on the day they occur.
    pub fn end_index_for_finish(&self, finish: NaiveDate, duration: i64) -> i64 {
        if duration == 0 {
            self.index(finish)
        } else {
            self.index(finish + TimeDelta::days(1))
        }
    }

    /// Displayed finish date of a span `[es, ef)`.
    pub fn finish_date(&self, es: i64, ef: i64) -> NaiveDate {
        if ef <= es { self.date(es) } else { self.date(ef - 1) }
    }

    /// Working days in the inclusive range `start..=finish` (0 if finish < start).
    pub fn working_days_between(&self, start: NaiveDate, finish: NaiveDate) -> i64 {
        (self.index(finish + TimeDelta::days(1)) - self.index(start)).max(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    #[test]
    fn index_and_date_round_trip_standard() {
        let cal = Calendar::standard();
        let mut day = d(1999, 12, 20);
        while day < d(2003, 1, 10) {
            if cal.is_working(day) {
                assert_eq!(cal.date(cal.index(day)), day, "round trip {day}");
            }
            day += TimeDelta::days(1);
        }
    }

    #[test]
    fn weekend_maps_to_next_monday() {
        let cal = Calendar::standard();
        // 2026-12-05 is a Saturday, 2026-12-07 a Monday.
        assert_eq!(cal.next_working(d(2026, 12, 5)), d(2026, 12, 7));
        assert_eq!(cal.index(d(2026, 12, 4)) + 1, cal.index(d(2026, 12, 7)));
    }

    #[test]
    fn holidays_are_skipped() {
        let cal = Calendar::new(
            [true, true, true, true, true, false, false],
            [d(2026, 12, 25), d(2026, 12, 26)], // Fri + Sat
        )
        .unwrap();
        assert!(!cal.is_working(d(2026, 12, 25)));
        // Thursday 24th + 1 working day = Monday 28th.
        let i = cal.index(d(2026, 12, 24));
        assert_eq!(cal.date(i + 1), d(2026, 12, 28));
        // Round trip across many holidays.
        for i in -500..2000 {
            let date = cal.date(i);
            assert!(cal.is_working(date));
            assert_eq!(cal.index(date), i);
        }
    }

    #[test]
    fn custom_week() {
        // Sunday–Thursday work week.
        let cal = Calendar::new([true, true, true, true, false, false, true], []).unwrap();
        assert!(cal.is_working(d(2026, 12, 6))); // Sunday
        assert!(!cal.is_working(d(2026, 12, 4))); // Friday
        assert_eq!(cal.working_days_between(d(2026, 12, 6), d(2026, 12, 12)), 5);
    }

    #[test]
    fn finish_helpers() {
        let cal = Calendar::standard();
        let mon = d(2026, 12, 7);
        let es = cal.index(mon);
        assert_eq!(cal.finish_date(es, es + 5), d(2026, 12, 11));
        assert_eq!(cal.finish_date(es, es), mon);
        assert_eq!(cal.end_index_for_finish(d(2026, 12, 11), 5), es + 5);
        assert_eq!(cal.end_index_for_finish(mon, 0), es);
    }

    #[test]
    fn rejects_empty_week() {
        assert_eq!(Calendar::new([false; 7], []), Err(CalendarError::NoWorkingDays));
    }
}
