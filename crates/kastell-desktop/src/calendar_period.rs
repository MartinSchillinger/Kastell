//! The time spans the calendar shows: a day, a week, a month or a year,
//! and how to page between them. Kept free of UI so it can be tested on
//! its own.

use jiff::ToSpan;
use jiff::civil::Date;

/// What the calendar shows at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CalendarMode {
    Day,
    #[default]
    Week,
    Month,
    Year,
}

impl CalendarMode {
    pub const ALL: [CalendarMode; 4] = [CalendarMode::Day, CalendarMode::Week, CalendarMode::Month, CalendarMode::Year];

    pub fn as_str(self) -> &'static str {
        match self {
            CalendarMode::Day => "day",
            CalendarMode::Week => "week",
            CalendarMode::Month => "month",
            CalendarMode::Year => "year",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == value.trim())
    }

    /// The translation key of the mode's name.
    pub fn label_key(self) -> &'static str {
        match self {
            CalendarMode::Day => "calendar-mode-day",
            CalendarMode::Week => "calendar-mode-week",
            CalendarMode::Month => "calendar-mode-month",
            CalendarMode::Year => "calendar-mode-year",
        }
    }

    /// The translation keys for "previous …" and "next …".
    pub fn step_keys(self) -> (&'static str, &'static str) {
        match self {
            CalendarMode::Day => ("calendar-prev-day", "calendar-next-day"),
            CalendarMode::Week => ("calendar-prev", "calendar-next"),
            CalendarMode::Month => ("calendar-prev-month", "calendar-next-month"),
            CalendarMode::Year => ("calendar-prev-year", "calendar-next-year"),
        }
    }

    /// The first day on screen for a mode when `date` is the day in focus.
    pub fn start(self, date: Date) -> Date {
        match self {
            CalendarMode::Day => date,
            CalendarMode::Week => week_start(date),
            CalendarMode::Month => date.first_of_month(),
            CalendarMode::Year => date.first_of_year(),
        }
    }

    /// The day after the last day on screen.
    pub fn end(self, date: Date) -> Date {
        let start = self.start(date);
        let next = match self {
            CalendarMode::Day => start.checked_add(1.day()),
            CalendarMode::Week => start.checked_add(1.week()),
            CalendarMode::Month => start.checked_add(1.month()),
            CalendarMode::Year => start.checked_add(1.year()),
        };
        next.unwrap_or(start)
    }

    /// The day in focus after paging `steps` spans forward (or back, when
    /// negative). Months and years keep the day of the month where they can
    /// and clamp it otherwise, so 31 January goes to 28 February.
    pub fn step(self, date: Date, steps: i32) -> Date {
        let moved = match self {
            CalendarMode::Day => date.checked_add(steps.days()),
            CalendarMode::Week => date.checked_add(steps.weeks()),
            CalendarMode::Month => date.checked_add(steps.months()),
            CalendarMode::Year => date.checked_add(steps.years()),
        };
        moved.unwrap_or(date)
    }
}

/// The Monday of the week that holds `date`.
pub fn week_start(date: Date) -> Date {
    let offset = i64::from(date.weekday().to_monday_zero_offset());
    date.checked_sub(offset.days()).unwrap_or(date)
}

/// The weeks of a month grid, Monday first, from the week that holds the
/// first of the month to the week that holds its last day.
pub fn month_weeks(date: Date) -> Vec<[Date; 7]> {
    let first = date.first_of_month();
    let last = date.last_of_month();
    let mut weeks = Vec::new();
    let mut monday = week_start(first);
    while monday <= last {
        let mut week = [monday; 7];
        for (offset, day) in week.iter_mut().enumerate() {
            *day = monday.checked_add((offset as i64).days()).unwrap_or(monday);
        }
        weeks.push(week);
        monday = monday.checked_add(1.week()).unwrap_or(last.tomorrow().unwrap_or(last));
    }
    weeks
}

/// The ISO week number, as calendars in Germany print it.
pub fn week_number(date: Date) -> i8 {
    date.iso_week_date().week()
}

/// Where timed events of one day sit side by side: for each span (start and
/// end in minutes) its column and the number of columns of its group.
/// Events that overlap share the width of the day; others get all of it.
pub fn lay_out_side_by_side(spans: &[(i32, i32)]) -> Vec<(usize, usize)> {
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&i| (spans[i].0, -spans[i].1));
    let mut result = vec![(0, 1); spans.len()];
    let mut group: Vec<usize> = Vec::new();
    let mut column_ends: Vec<i32> = Vec::new();
    let mut group_end = i32::MIN;
    let close = |group: &mut Vec<usize>, columns: usize, result: &mut Vec<(usize, usize)>| {
        for &i in group.iter() {
            result[i].1 = columns;
        }
        group.clear();
    };
    for i in order {
        let (start, end) = spans[i];
        let end = end.max(start + 1);
        if start >= group_end && !group.is_empty() {
            close(&mut group, column_ends.len(), &mut result);
            column_ends.clear();
        }
        let column = match column_ends.iter().position(|&column_end| column_end <= start) {
            Some(column) => {
                column_ends[column] = end;
                column
            }
            None => {
                column_ends.push(end);
                column_ends.len() - 1
            }
        };
        result[i].0 = column;
        group.push(i);
        group_end = if group.len() == 1 { end } else { group_end.max(end) };
    }
    close(&mut group, column_ends.len(), &mut result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i16, month: i8, day: i8) -> Date {
        Date::new(year, month, day).unwrap()
    }

    #[test]
    fn weeks_start_on_monday() {
        assert_eq!(week_start(date(2026, 12, 24)), date(2026, 12, 21));
        assert_eq!(week_start(date(2026, 12, 21)), date(2026, 12, 21));
        assert_eq!(week_start(date(2027, 1, 3)), date(2026, 12, 28));
    }

    #[test]
    fn every_mode_has_its_span() {
        let christmas = date(2026, 12, 24);
        let span = |mode: CalendarMode| (mode.start(christmas), mode.end(christmas));
        assert_eq!(span(CalendarMode::Day), (christmas, date(2026, 12, 25)));
        assert_eq!(span(CalendarMode::Week), (date(2026, 12, 21), date(2026, 12, 28)));
        assert_eq!(span(CalendarMode::Month), (date(2026, 12, 1), date(2027, 1, 1)));
        assert_eq!(span(CalendarMode::Year), (date(2026, 1, 1), date(2027, 1, 1)));
    }

    #[test]
    fn pages_by_the_span_of_the_mode() {
        let day = date(2026, 12, 31);
        assert_eq!(CalendarMode::Day.step(day, 1), date(2027, 1, 1));
        assert_eq!(CalendarMode::Week.step(day, -1), date(2026, 12, 24));
        assert_eq!(CalendarMode::Month.step(day, 2), date(2027, 2, 28));
        assert_eq!(CalendarMode::Month.step(day, -1), date(2026, 11, 30));
        assert_eq!(CalendarMode::Year.step(date(2028, 2, 29), 1), date(2029, 2, 28));
        assert_eq!(CalendarMode::Year.step(day, -3), date(2023, 12, 31));
    }

    #[test]
    fn month_grids_cover_whole_weeks() {
        // February 2027 starts on a Monday and ends on a Sunday: four weeks.
        let february = month_weeks(date(2027, 2, 10));
        assert_eq!(february.len(), 4);
        assert_eq!(february[0][0], date(2027, 2, 1));
        assert_eq!(february[3][6], date(2027, 2, 28));
        // March 2026 starts on a Sunday: six weeks, from 23 February.
        let march = month_weeks(date(2026, 3, 1));
        assert_eq!(march.len(), 6);
        assert_eq!(march[0][0], date(2026, 2, 23));
        assert_eq!(march[5][6], date(2026, 4, 5));
    }

    #[test]
    fn week_numbers_follow_iso() {
        assert_eq!(week_number(date(2026, 12, 31)), 53);
        assert_eq!(week_number(date(2027, 1, 4)), 1);
    }

    #[test]
    fn modes_survive_the_settings_file() {
        for mode in CalendarMode::ALL {
            assert_eq!(CalendarMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(CalendarMode::parse("decade"), None);
    }

    #[test]
    fn overlapping_events_share_the_day() {
        // 9–10 and 9:30–11 overlap; 10:30–12 overlaps the second only and
        // takes the first column again; 13–14 stands alone.
        let spans = [(540, 600), (570, 660), (630, 720), (780, 840)];
        assert_eq!(lay_out_side_by_side(&spans), vec![(0, 2), (1, 2), (0, 2), (0, 1)]);
        // Back to back is no overlap.
        assert_eq!(lay_out_side_by_side(&[(540, 600), (600, 660)]), vec![(0, 1), (0, 1)]);
        assert!(lay_out_side_by_side(&[]).is_empty());
    }
}
