//! Display helpers for dates and addresses.

use jiff::{
    Timestamp,
    civil::{Date, DateTime},
    tz::TimeZone,
};
use kastell_core::model::Address;

use crate::calendar_period::week_start;
use crate::calendar_view::month_key;
use crate::i18n::I18n;

/// The weekdays of the message list, Monday first.
const WEEKDAYS: [&str; 7] = ["list-mon", "list-tue", "list-wed", "list-thu", "list-fri", "list-sat", "list-sun"];

/// How a language writes dates and numbers.
struct Style {
    date: &'static str,
    /// For the message list, where space is short.
    short_date: &'static str,
    /// Between a date and a time.
    then: &'static str,
    decimal: char,
    /// The unit of a byte, which French calls "octet".
    byte: char,
}

impl Style {
    fn of(language: &str) -> Self {
        let dots = Self { date: "%d.%m.%Y", short_date: "%d.%m.%y", then: ", ", decimal: ',', byte: 'B' };
        let slashes = Self { date: "%d/%m/%Y", short_date: "%d/%m/%y", ..dots };
        match language {
            "de" | "pl" => dots,
            "es" | "it" | "pt-BR" => slashes,
            "fr" => Self { then: " ", byte: 'o', ..slashes },
            _ => Self { date: "%Y-%m-%d", short_date: "%Y-%m-%d", then: " ", decimal: '.', byte: 'B' },
        }
    }
}

/// A date as the language writes it: "24.12.2026", "24/12/2026" or "2026-12-24".
pub fn format_date(date: Date, language: &str) -> String {
    date.strftime(Style::of(language).date).to_string()
}

/// Reads "24.12.2026", "24.12.26", "24.12." (this year) or "2026-12-24", and
/// "24/12/2026" in languages that write it so. Elsewhere the slashes could
/// also mean the month first, so there they are no date.
pub fn parse_date(text: &str, language: &str, this_year: i16) -> Option<Date> {
    let text = text.trim();
    if let Ok(date) = text.parse::<Date>() {
        return Some(date);
    }
    let slashes = text.contains('/') && Style::of(language).date.contains('/');
    let mut parts = text.split(if slashes { '/' } else { '.' }).map(str::trim);
    let day: i8 = parts.next()?.parse().ok()?;
    let month: i8 = parts.next()?.parse().ok()?;
    let year = match parts.next() {
        None | Some("") => this_year,
        Some(year) if year.len() == 2 => 2000 + year.parse::<i16>().ok()?,
        Some(year) => year.parse().ok()?,
    };
    if parts.next().is_some() {
        return None;
    }
    Date::new(year, month, day).ok()
}

/// The heading of a month, such as "November 2026" or "Noviembre de 2026".
pub fn month_and_year(month: i8, year: i16, i18n: &I18n) -> String {
    let month = i18n.t(&month_key(month));
    i18n.t_args("calendar-month-year", &[("month", &month), ("year", &year.to_string())])
}

/// A short date for the message list: the time for today, then "Yesterday",
/// the weekday for the days before it, and the date for all others.
pub fn short_date(received_at: &str, i18n: &I18n, now: Timestamp, tz: &TimeZone) -> String {
    let Ok(timestamp) = received_at.parse::<Timestamp>() else { return String::new() };
    let local = timestamp.to_zoned_datetime(tz.clone());
    match days_ago(local.date(), now.to_zoned_datetime(tz.clone()).date()) {
        0 => local.strftime("%H:%M").to_string(),
        1 => i18n.t("list-yesterday"),
        2..=6 => i18n.t(WEEKDAYS[local.weekday().to_monday_zero_offset() as usize]),
        _ => local.strftime(Style::of(i18n.language()).short_date).to_string(),
    }
}

/// When a snoozed message comes back or came back: "Tomorrow 08:00", the
/// weekday for the days after it, and the date for all others.
pub fn return_time(until: DateTime, i18n: &I18n, now: Timestamp, tz: &TimeZone) -> String {
    let Style { short_date, then, .. } = Style::of(i18n.language());
    let day = match days_ago(until.date(), now.to_zoned_datetime(tz.clone()).date()) {
        0 => i18n.t("list-group-today"),
        1 => i18n.t("list-yesterday"),
        -1 => i18n.t("snooze-tomorrow"),
        -6..=-2 => i18n.t(WEEKDAYS[until.weekday().to_monday_zero_offset() as usize]),
        _ => until.strftime(short_date).to_string(),
    };
    format!("{day}{then}{}", until.strftime("%H:%M"))
}

/// The weekday and time of a day of the next week: "Fri 08:00".
pub fn weekday_and_time(at: DateTime, i18n: &I18n) -> String {
    let weekday = i18n.t(WEEKDAYS[at.weekday().to_monday_zero_offset() as usize]);
    format!("{weekday}{}{}", Style::of(i18n.language()).then, at.strftime("%H:%M"))
}

/// How many days before `today` a date is; negative for the future.
fn days_ago(date: Date, today: Date) -> i32 {
    today.duration_since(date).as_hours().div_euclid(24) as i32
}

/// The messages of a list that share a heading, the newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateGroup {
    /// After today: the clock of the server or of this device is wrong.
    Future,
    Today,
    Yesterday,
    /// Since Monday, but before yesterday.
    ThisWeek,
    LastWeek,
    /// Since the first of the month, but before last week.
    ThisMonth,
    /// The rest of an older month.
    Month {
        year: i16,
        month: i8,
    },
}

impl DateGroup {
    /// The group of a message; `None` if its date cannot be read.
    pub fn of(received_at: &str, now: Timestamp, tz: &TimeZone) -> Option<Self> {
        let date = received_at.parse::<Timestamp>().ok()?.to_zoned_datetime(tz.clone()).date();
        let today = now.to_zoned_datetime(tz.clone()).date();
        let monday = week_start(today);
        Some(match days_ago(date, today) {
            ..0 => Self::Future,
            0 => Self::Today,
            1 => Self::Yesterday,
            _ if date >= monday => Self::ThisWeek,
            _ if days_ago(date, monday) <= 7 => Self::LastWeek,
            _ if date >= today.first_of_month() => Self::ThisMonth,
            _ => Self::Month { year: date.year(), month: date.month() },
        })
    }

    /// Tells the headings of a list apart.
    pub fn key(self) -> String {
        match self {
            Self::Future => "future".into(),
            Self::Today => "today".into(),
            Self::Yesterday => "yesterday".into(),
            Self::ThisWeek => "this-week".into(),
            Self::LastWeek => "last-week".into(),
            Self::ThisMonth => "this-month".into(),
            Self::Month { year, month } => format!("{year}-{month:02}"),
        }
    }

    /// What its heading says, such as "Last week" or "November 2026".
    pub fn title(self, i18n: &I18n) -> String {
        match self {
            Self::Yesterday => i18n.t("list-yesterday"),
            Self::Month { year, month } => month_and_year(month, year, i18n),
            _ => i18n.t(&format!("list-group-{}", self.key())),
        }
    }
}

/// A full date and time for the reader.
pub fn long_date(received_at: &str, language: &str, tz: &TimeZone) -> String {
    let Ok(timestamp) = received_at.parse::<Timestamp>() else { return String::new() };
    let local = timestamp.to_zoned_datetime(tz.clone());
    let Style { date, then, .. } = Style::of(language);
    local.strftime(&format!("{date}{then}%H:%M")).to_string()
}

/// A date and time to the second with its offset, for the details of a
/// message.
pub fn full_date(date: &str, language: &str, tz: &TimeZone) -> String {
    let Ok(timestamp) = date.parse::<Timestamp>() else { return date.to_owned() };
    let local = timestamp.to_zoned_datetime(tz.clone());
    let Style { date, then, .. } = Style::of(language);
    local.strftime(&format!("{date}{then}%H:%M:%S (UTC%:z)")).to_string()
}

/// A file size such as "4,2 MB" (German), "4.2 MB" (English) or "4,2 Mo"
/// (French), in powers of 1000 like the file managers of all three platforms but Windows.
pub fn file_size(bytes: u64, language: &str) -> String {
    const UNITS: [char; 4] = ['K', 'M', 'G', 'T'];
    let Style { decimal, byte, .. } = Style::of(language);
    if bytes < 1000 {
        return format!("{bytes} {byte}");
    }
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    let text = if value < 10. { format!("{value:.1}") } else { format!("{value:.0}") };
    let text = text.replace('.', &decimal.to_string());
    format!("{text} {}{byte}", UNITS[unit])
}

/// "Ada Lovelace <ada@example.org>, bob@example.org"
pub fn address_list(addresses: Option<&Vec<Address>>) -> String {
    addresses
        .map(|list| {
            list.iter()
                .map(|a| match a.name.as_deref() {
                    Some(name) if !name.trim().is_empty() => format!("{name} <{}>", a.email),
                    _ => a.email.clone(),
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::LANGUAGES;

    #[test]
    fn file_sizes() {
        assert_eq!(file_size(512, "de"), "512 B");
        assert_eq!(file_size(4_404_019, "de"), "4,4 MB");
        assert_eq!(file_size(4_404_019, "en"), "4.4 MB");
        assert_eq!(file_size(18_600_000, "de"), "19 MB");
        assert_eq!(file_size(999_999, "en"), "1.0 MB");
        assert_eq!(file_size(1_000, "en"), "1.0 KB");
        assert_eq!(file_size(4_404_019, "pt-BR"), "4,4 MB");
        assert_eq!(file_size(512, "fr"), "512 o");
        assert_eq!(file_size(4_404_019, "fr"), "4,4 Mo");
    }

    #[test]
    fn short_dates_say_how_old_a_message_is() {
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        let (de, en) = (I18n::new("de"), I18n::new("en"));
        // A Wednesday.
        let now: Timestamp = "2026-12-16T21:00:00Z".parse().unwrap();
        let both = |at: &str| (short_date(at, &de, now, &tz), short_date(at, &en, now, &tz));
        let texts = |de: &str, en: &str| (de.to_owned(), en.to_owned());
        assert_eq!(both("2026-12-16T08:30:00Z"), texts("09:30", "09:30"));
        assert_eq!(both("2026-12-15T23:30:00Z"), texts("00:30", "00:30"), "today here, yesterday in UTC");
        assert_eq!(both("2026-12-15T22:30:00Z"), texts("Gestern", "Yesterday"));
        assert_eq!(both("2026-12-14T08:30:00Z"), texts("Mo.", "Mon"));
        assert_eq!(both("2026-12-10T08:30:00Z"), texts("Do.", "Thu"));
        assert_eq!(both("2026-12-09T08:30:00Z"), texts("09.12.26", "2026-12-09"), "not the same weekday as today");
        assert_eq!(both("2026-12-17T08:30:00Z"), texts("17.12.26", "2026-12-17"), "in the future");
        assert_eq!(both("kaputt"), texts("", ""));
    }

    #[test]
    fn return_times_say_how_soon_it_is() {
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        // Thursday, half past midnight in Berlin.
        let now: Timestamp = "2026-12-23T23:30:00Z".parse().unwrap();
        let text = |language: &str, until: &str| return_time(until.parse().unwrap(), &I18n::new(language), now, &tz);
        for (until, de, en) in [
            ("2026-12-24T18:00", "Heute, 18:00", "Today 18:00"),
            ("2026-12-25T08:00", "Morgen, 08:00", "Tomorrow 08:00"),
            ("2026-12-23T18:00", "Gestern, 18:00", "Yesterday 18:00"),
            ("2026-12-30T08:00", "Mi., 08:00", "Wed 08:00"),
            ("2026-12-31T08:00", "31.12.26, 08:00", "2026-12-31 08:00"),
            ("2026-12-22T08:00", "22.12.26, 08:00", "2026-12-22 08:00"),
        ] {
            assert_eq!((text("de", until), text("en", until)), (de.to_owned(), en.to_owned()));
        }
    }

    #[test]
    fn groups_end_with_the_day_the_week_the_month_and_the_year() {
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        let group = |now: &str, date: &str| {
            let now = format!("{now}T12:00:00Z").parse().unwrap();
            DateGroup::of(&format!("{date}T12:00:00Z"), now, &tz).unwrap()
        };
        let month = |year, month| DateGroup::Month { year, month };
        // A Thursday.
        for (date, expected) in [
            ("2026-12-25", DateGroup::Future),
            ("2026-12-24", DateGroup::Today),
            ("2026-12-23", DateGroup::Yesterday),
            ("2026-12-21", DateGroup::ThisWeek),
            ("2026-12-20", DateGroup::LastWeek),
            ("2026-12-14", DateGroup::LastWeek),
            ("2026-12-13", DateGroup::ThisMonth),
            ("2026-12-01", DateGroup::ThisMonth),
            ("2026-11-30", month(2026, 11)),
            ("2025-12-24", month(2025, 12)),
        ] {
            assert_eq!(group("2026-12-24", date), expected, "{date}");
        }
        // A Monday early in the year: this week has only today, and last
        // week began in the old year.
        for (date, expected) in [
            ("2027-01-03", DateGroup::Yesterday),
            ("2027-01-02", DateGroup::LastWeek),
            ("2026-12-28", DateGroup::LastWeek),
            ("2026-12-27", month(2026, 12)),
        ] {
            assert_eq!(group("2027-01-04", date), expected, "{date}");
        }
        assert_eq!(DateGroup::of("kaputt", Timestamp::UNIX_EPOCH, &tz), None);
    }

    #[test]
    fn groups_follow_the_local_day() {
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        let group = |now: &str, at: &str, tz: &TimeZone| DateGroup::of(at, now.parse().unwrap(), tz);
        let (before, after) = ("2026-12-16T22:59:59Z", "2026-12-16T23:00:00Z");
        assert_eq!(group(before, "2026-12-16T12:00:00Z", &berlin), Some(DateGroup::Today));
        assert_eq!(group(after, "2026-12-16T12:00:00Z", &berlin), Some(DateGroup::Yesterday));
        assert_eq!(group(after, "2026-12-16T12:00:00Z", &TimeZone::UTC), Some(DateGroup::Today));
        // The days on which the clocks change have 23 and 25 hours.
        assert_eq!(group("2026-03-29T22:30:00Z", "2026-03-28T23:30:00Z", &berlin), Some(DateGroup::Yesterday));
        assert_eq!(group("2026-10-25T22:30:00Z", "2026-10-24T22:30:00Z", &berlin), Some(DateGroup::Today));
    }

    #[test]
    fn dates_are_written_and_read_as_the_language_does() {
        let christmas = Date::new(2026, 12, 24).unwrap();
        for language in LANGUAGES {
            let written = format_date(christmas, language.id);
            assert_eq!(parse_date(&written, language.id, 2030), Some(christmas), "{}: {written}", language.id);
            assert_eq!(parse_date("2026-12-24", language.id, 2030), Some(christmas));
            assert_eq!(parse_date(" 24.12.26 ", language.id, 2030), Some(christmas));
        }
        assert_eq!(format_date(christmas, "de"), "24.12.2026");
        assert_eq!(format_date(christmas, "en"), "2026-12-24");
        assert_eq!(format_date(christmas, "es"), "24/12/2026");
        assert_eq!(format_date(christmas, "pl"), "24.12.2026");
        assert_eq!(parse_date("24.12.", "de", 2026), Some(christmas));
        assert_eq!(parse_date("24/12", "fr", 2026), Some(christmas));
        assert_eq!(parse_date("24/12/26", "it", 2030), Some(christmas));
        // Could be April or March, so Kastell asks instead of guessing.
        assert_eq!(parse_date("03/04/2026", "en", 2026), None);
        for wrong in ["31.02.2026", "31/02/2026", "morgen", "1.2.3.4", "1/2/3/4", "24/12.2026"] {
            assert_eq!(parse_date(wrong, "fr", 2026), None, "{wrong}");
        }
    }

    #[test]
    fn groups_have_titles_in_the_language() {
        let titles = |i18n: I18n| {
            let month = DateGroup::Month { year: 2026, month: 3 };
            [DateGroup::Today, DateGroup::Yesterday, DateGroup::LastWeek, month].map(|group| group.title(&i18n))
        };
        assert_eq!(titles(I18n::new("de")), ["Heute", "Gestern", "Letzte Woche", "März 2026"]);
        assert_eq!(titles(I18n::new("en")), ["Today", "Yesterday", "Last week", "March 2026"]);
        assert_eq!(titles(I18n::new("es")), ["Hoy", "Ayer", "La semana pasada", "Marzo de 2026"]);
        for group in [DateGroup::Future, DateGroup::ThisWeek, DateGroup::ThisMonth] {
            assert!(!group.title(&I18n::new("de")).starts_with("list-"), "{group:?}");
        }
    }

    #[test]
    fn long_date_and_addresses() {
        let tz = TimeZone::UTC;
        assert_eq!(long_date("2026-12-16T08:30:00Z", "de", &tz), "16.12.2026, 08:30");
        assert_eq!(long_date("2026-12-16T08:30:00Z", "fr", &tz), "16/12/2026 08:30");
        let list = vec![
            Address { name: Some("Ada".into()), email: "ada@example.org".into() },
            Address { name: None, email: "bob@example.org".into() },
        ];
        assert_eq!(address_list(Some(&list)), "Ada <ada@example.org>, bob@example.org");
        assert_eq!(address_list(None), "");
    }

    #[test]
    fn full_dates_show_seconds_and_offset() {
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        assert_eq!(full_date("2026-12-16T08:30:05Z", "de", &berlin), "16.12.2026, 09:30:05 (UTC+01:00)");
        assert_eq!(full_date("2026-07-01T08:30:05+02:00", "en", &TimeZone::UTC), "2026-07-01 06:30:05 (UTC+00:00)");
        assert_eq!(full_date("gestern", "de", &berlin), "gestern");
    }
}
