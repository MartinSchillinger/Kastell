//! Calendars and events: JSCalendar events (RFC 8984), as JMAP for
//! Calendars sends them and as Kastell converts CalDAV's iCalendar to.
//!
//! Like contacts, an [`Event`] keeps the whole JSCalendar object and only
//! the properties the form edits are written back. Recurring events are
//! expanded here (see [`Event::occurrences`]), because servers may return
//! only the master event.

use std::collections::BTreeMap;

use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use jiff::{Span, Timestamp, ToSpan};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Stop expanding a rule after this many periods, whatever it says.
const MAX_PERIODS: usize = 20_000;

/// The rules of the series an event belongs to when the server sends each
/// occurrence on its own (Microsoft Graph): shown as the event's
/// repetition, but never expanded, because the server already did that.
pub const SERIES_RULES: &str = "kastell:seriesRecurrenceRules";

/// A calendar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calendar {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub sort_order: u32,
    #[serde(default = "yes")]
    pub is_visible: bool,
    /// Off for a calendar the user switched off: Kastell then hides its
    /// events and greys it out in the list.
    #[serde(default = "yes")]
    pub is_subscribed: bool,
    #[serde(default)]
    pub my_rights: Option<CalendarRights>,
    /// Who it is shared with: principal id and rights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_with: Option<BTreeMap<String, Value>>,
    /// The JMAP account of another user who shares this calendar; empty
    /// for the user's own calendars. Kastell's own field, never sent.
    #[serde(default, rename = "kastellOwner", skip_serializing_if = "String::is_empty")]
    pub owner: String,
    /// The name of that account, such as the other user's address.
    #[serde(default, rename = "kastellOwnerName", skip_serializing_if = "String::is_empty")]
    pub owner_name: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarRights {
    #[serde(default)]
    pub may_write_all: bool,
    #[serde(default)]
    pub may_write_own: bool,
    /// Missing means yes: servers without rights own all their calendars.
    #[serde(default = "yes")]
    pub may_delete: bool,
}

impl Calendar {
    pub fn may_write(&self) -> bool {
        self.my_rights.as_ref().is_none_or(|r| r.may_write_all || r.may_write_own)
    }

    pub fn may_delete(&self) -> bool {
        self.my_rights.as_ref().is_none_or(|r| r.may_delete)
    }

    /// Whether its events show: switched on and not hidden.
    pub fn shows_events(&self) -> bool {
        self.is_visible && self.is_subscribed
    }
}

/// What another user may do with a shared calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareRights {
    /// See the events.
    Read,
    /// See, add, change and delete events.
    Write,
}

impl ShareRights {
    /// The JMAP `CalendarRights` object for `shareWith`.
    pub fn to_json(self) -> Value {
        let write = self == ShareRights::Write;
        json!({
            "mayReadFreeBusy": true,
            "mayReadItems": true,
            "mayWriteAll": write,
            "mayWriteOwn": write,
            "mayUpdatePrivate": write,
            "mayRSVP": write,
            "mayShare": false,
            "mayDelete": false,
            "maySetMetadata": false,
        })
    }

    /// Reads rights from `shareWith`: writing counts when all may be written.
    pub fn from_json(value: &Value) -> Self {
        if value["mayWriteAll"].as_bool() == Some(true) { ShareRights::Write } else { ShareRights::Read }
    }
}

/// What to change about a calendar; `None` leaves a property as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CalendarChange {
    pub name: Option<String>,
    /// A CSS colour such as `#3366cc`.
    pub color: Option<String>,
    pub is_visible: Option<bool>,
    pub is_subscribed: Option<bool>,
    pub sort_order: Option<u32>,
}

impl CalendarChange {
    /// The JMAP patch for `Calendar/set`.
    pub fn patch(&self) -> Map<String, Value> {
        let mut patch = Map::new();
        if let Some(name) = &self.name {
            patch.insert("name".into(), json!(name));
        }
        if let Some(color) = &self.color {
            patch.insert("color".into(), json!(color));
        }
        if let Some(visible) = self.is_visible {
            patch.insert("isVisible".into(), json!(visible));
        }
        if let Some(subscribed) = self.is_subscribed {
            patch.insert("isSubscribed".into(), json!(subscribed));
        }
        if let Some(order) = self.sort_order {
            patch.insert("sortOrder".into(), json!(order));
        }
        patch
    }
}

/// The calendar new events go to: the default one if it may be written,
/// else the first writable one.
pub fn default_calendar(calendars: &[Calendar]) -> Option<&Calendar> {
    calendars.iter().find(|c| c.is_default && c.may_write()).or_else(|| calendars.iter().find(|c| c.may_write()))
}

/// An event as the server has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub id: String,
    #[serde(default)]
    pub calendar_ids: BTreeMap<String, bool>,
    /// As [`Calendar::owner`]: empty for the user's own events.
    #[serde(default, rename = "kastellOwner", skip_serializing_if = "String::is_empty")]
    pub owner: String,
    /// The version of the CalDAV/CardDAV resource this was read from, so that a
    /// change does not overwrite a newer one. Set by Kastell.
    #[serde(rename = "kastellEtag", default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// All other JSCalendar properties, unchanged.
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

/// One time an event takes place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub event_id: String,
    /// The original start of this instance for recurring events, as the
    /// JSCalendar `recurrenceId` (a local date-time).
    pub recurrence_id: Option<String>,
    pub title: String,
    pub location: String,
    pub calendar_id: String,
    pub all_day: bool,
    pub start: Timestamp,
    pub end: Timestamp,
}

fn text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).unwrap_or_default().trim().to_owned()
}

/// Parses a JSCalendar `LocalDateTime`, also accepting a plain date.
pub fn parse_local(value: &str) -> Option<DateTime> {
    value
        .parse::<DateTime>()
        .ok()
        .or_else(|| value.parse::<Date>().ok().map(|d| d.to_datetime(jiff::civil::Time::midnight())))
}

fn weekday(code: &str) -> Option<Weekday> {
    Some(match code {
        "mo" => Weekday::Monday,
        "tu" => Weekday::Tuesday,
        "we" => Weekday::Wednesday,
        "th" => Weekday::Thursday,
        "fr" => Weekday::Friday,
        "sa" => Weekday::Saturday,
        "su" => Weekday::Sunday,
        _ => return None,
    })
}

/// How often an event repeats, as the form offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Repeat {
    #[default]
    Never,
    Daily,
    Weekly,
    Monthly,
    Yearly,
    /// A rule the form cannot show; it is kept as it is.
    Custom,
}

/// Whether a text is an HTML page rather than text: it starts with a
/// doctype or an `<html>` element.
fn is_html_page(text: &str) -> bool {
    let start: String = text.trim_start().chars().take(14).collect::<String>().to_ascii_lowercase();
    start.starts_with("<!doctype html") || start.starts_with("<html")
}

impl Event {
    pub fn title(&self) -> String {
        text(self.data.get("title"))
    }

    /// The description as stored: text, or HTML when
    /// [`Self::description_html`] says so.
    pub fn description(&self) -> String {
        text(self.data.get("description"))
    }

    /// The description, if it is HTML (`descriptionContentType`
    /// `text/html`, as Microsoft 365 events have it). A description without
    /// a content type that is a whole HTML page counts as HTML too: events
    /// cached before 0.10.0 and some servers leave the type out.
    pub fn description_html(&self) -> Option<String> {
        let kind = self.data.get("descriptionContentType").and_then(Value::as_str);
        let description = self.description();
        let html = match kind {
            Some(kind) => kind.trim().to_ascii_lowercase().starts_with("text/html"),
            None => is_html_page(&description),
        };
        html.then_some(description)
    }

    /// The description as plain text.
    pub fn description_text(&self) -> String {
        match self.description_html() {
            Some(html) => crate::richtext::html_to_text(&html).trim().to_owned(),
            None => self.description(),
        }
    }

    pub fn location(&self) -> String {
        let locations = self.data.get("locations").and_then(Value::as_object);
        let mut names: Vec<(&String, String)> = locations
            .into_iter()
            .flatten()
            .map(|(key, value)| (key, text(value.get("name"))))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        names.sort();
        names.into_iter().next().map(|(_, name)| name).unwrap_or_default()
    }

    pub fn calendar_id(&self) -> String {
        self.calendar_ids.iter().find(|(_, on)| **on).map(|(id, _)| id.clone()).unwrap_or_default()
    }

    pub fn is_all_day(&self) -> bool {
        self.data.get("showWithoutTime").and_then(Value::as_bool).unwrap_or(false)
    }

    /// Whether others are invited to the event (or the user was invited).
    pub fn has_participants(&self) -> bool {
        self.data.get("participants").and_then(Value::as_object).is_some_and(|p| !p.is_empty())
    }

    /// The start as written, in the event's own time zone.
    pub fn local_start(&self) -> Option<DateTime> {
        parse_local(self.data.get("start")?.as_str()?)
    }

    /// The time zone of the event; floating events use `fallback`.
    pub fn time_zone(&self, fallback: &TimeZone) -> TimeZone {
        self.data
            .get("timeZone")
            .and_then(Value::as_str)
            .and_then(|name| TimeZone::get(name).ok())
            .unwrap_or_else(|| fallback.clone())
    }

    pub fn duration(&self) -> Span {
        let parsed = self.data.get("duration").and_then(Value::as_str).and_then(|d| d.parse::<Span>().ok());
        parsed.unwrap_or_else(|| if self.is_all_day() { 1.day() } else { Span::new() })
    }

    /// How the event repeats; for an occurrence the server sent on its
    /// own, how its series does (see [`SERIES_RULES`]).
    pub fn repeat(&self) -> Repeat {
        let rules = self.data.get("recurrenceRules").or_else(|| self.data.get(SERIES_RULES));
        let Some(rules) = rules.and_then(Value::as_array) else { return Repeat::Never };
        match rules.as_slice() {
            [] => Repeat::Never,
            [rule] => {
                let simple = rule.as_object().is_some_and(|r| {
                    r.keys().all(|k| matches!(k.as_str(), "@type" | "frequency" | "interval" | "rscale" | "skip"))
                        && r.get("interval").and_then(Value::as_u64).unwrap_or(1) == 1
                });
                match (simple, rule.get("frequency").and_then(Value::as_str)) {
                    (true, Some("daily")) => Repeat::Daily,
                    (true, Some("weekly")) => Repeat::Weekly,
                    (true, Some("monthly")) => Repeat::Monthly,
                    (true, Some("yearly")) => Repeat::Yearly,
                    _ => Repeat::Custom,
                }
            }
            _ => Repeat::Custom,
        }
    }

    /// The occurrence that matters most now: the one that is running or
    /// comes next, else the last one. `None` without a readable start.
    pub fn nearest_occurrence(&self, now: Timestamp, zone: &TimeZone) -> Option<Occurrence> {
        // Longer than any gap the form can make, and than leap years.
        const AHEAD: jiff::SignedDuration = jiff::SignedDuration::from_hours(24 * 366 * 5);
        let recurring =
            self.data.get("recurrenceRules").and_then(Value::as_array).is_some_and(|rules| !rules.is_empty());
        if !recurring {
            return self.occurrences(Timestamp::MIN, Timestamp::MAX, zone).into_iter().next();
        }
        let first = self.local_start()?.to_zoned_datetime(self.time_zone(zone)).ok()?.timestamp();
        let horizon = now.max(first).checked_add(AHEAD).unwrap_or(Timestamp::MAX);
        let next = self.occurrences(now, horizon, zone).into_iter().min_by_key(|o| o.start);
        next.or_else(|| self.occurrences(Timestamp::MIN, now, zone).into_iter().max_by_key(|o| o.start))
    }

    /// Every occurrence that overlaps `from..to`, ordered by start.
    /// Floating times and all-day events are placed in `zone`.
    pub fn occurrences(&self, from: Timestamp, to: Timestamp, zone: &TimeZone) -> Vec<Occurrence> {
        let Some(start) = self.local_start() else { return Vec::new() };
        let all_day = self.is_all_day();
        let tz = if all_day { zone.clone() } else { self.time_zone(zone) };
        let duration = self.duration();
        let overrides = self.data.get("recurrenceOverrides").and_then(Value::as_object);
        let rules = self.data.get("recurrenceRules").and_then(Value::as_array).filter(|r| !r.is_empty());
        let to_local = to.to_zoned_datetime(tz.clone()).datetime();

        let mut starts: Vec<DateTime> = match rules {
            None => vec![start],
            Some(rules) => {
                let mut all = Vec::new();
                for rule in rules {
                    all.extend(expand(rule, start, to_local));
                }
                all
            }
        };
        // Extra instances only listed as overrides (RDATE).
        if rules.is_some() {
            for key in overrides.into_iter().flatten().map(|(k, _)| k) {
                if let Some(extra) = parse_local(key)
                    && !starts.contains(&extra)
                {
                    starts.push(extra);
                }
            }
        }
        starts.sort();
        starts.dedup();

        let mut list = Vec::new();
        for original in starts {
            let recurrence_id = rules.is_some().then(|| original.to_string());
            let patch =
                recurrence_id.as_ref().and_then(|id| overrides.and_then(|o| o.get(id))).and_then(Value::as_object);
            if patch.is_some_and(|p| p.get("excluded").and_then(Value::as_bool) == Some(true)) {
                continue;
            }
            let get = |key: &str| patch.and_then(|p| p.get(key));
            let local = get("start").and_then(Value::as_str).and_then(parse_local).unwrap_or(original);
            let span = get("duration").and_then(Value::as_str).and_then(|d| d.parse::<Span>().ok()).unwrap_or(duration);
            let Ok(zoned) = local.to_zoned_datetime(tz.clone()) else { continue };
            let Ok(end) = zoned.checked_add(span) else { continue };
            let (start_ts, end_ts) = (zoned.timestamp(), end.timestamp().max(zoned.timestamp()));
            // Zero-length events still show at their start.
            let overlaps = start_ts < to && (end_ts > from || (end_ts == start_ts && start_ts >= from));
            if !overlaps {
                continue;
            }
            list.push(Occurrence {
                event_id: self.id.clone(),
                recurrence_id,
                title: get("title").map(|t| text(Some(t))).unwrap_or_else(|| self.title()),
                location: self.location(),
                calendar_id: self.calendar_id(),
                all_day,
                start: start_ts,
                end: end_ts,
            });
        }
        list
    }
}

/// The local start times a recurrence rule produces, from the first one up
/// to `until` (exclusive), honouring `count` and the rule's own `until`.
fn expand(rule: &Value, start: DateTime, limit: DateTime) -> Vec<DateTime> {
    let frequency = rule.get("frequency").and_then(Value::as_str).unwrap_or("");
    let interval = rule.get("interval").and_then(Value::as_i64).unwrap_or(1).max(1);
    let count = rule.get("count").and_then(Value::as_u64).map(|c| c as usize);
    let until = rule.get("until").and_then(Value::as_str).and_then(parse_local);
    let by_day: Vec<(Weekday, Option<i64>)> = rule
        .get("byDay")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let day = weekday(d.get("day")?.as_str()?)?;
            Some((day, d.get("nthOfPeriod").and_then(Value::as_i64)))
        })
        .collect();
    let by_month_day: Vec<i64> =
        rule.get("byMonthDay").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64).collect();
    let by_month: Vec<i8> = rule
        .get("byMonth")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str()?.trim_end_matches('L').parse().ok())
        .collect();
    let time = start.time();
    let mut found = Vec::new();

    for period in 0..MAX_PERIODS {
        let step = interval * period as i64;
        let mut candidates: Vec<Date> = match frequency {
            "daily" => start.date().checked_add(step.days()).ok().into_iter().collect(),
            "weekly" => {
                // Weeks start on Monday unless the rule says otherwise.
                let first =
                    rule.get("firstDayOfWeek").and_then(Value::as_str).and_then(weekday).unwrap_or(Weekday::Monday);
                let Ok(anchor) = start.date().checked_add((step * 7).days()) else { break };
                let back = anchor.weekday().since(first);
                let Ok(week_start) = anchor.checked_sub((back as i64).days()) else { break };
                let days: Vec<Weekday> =
                    if by_day.is_empty() { vec![start.weekday()] } else { by_day.iter().map(|(d, _)| *d).collect() };
                (0..7)
                    .filter_map(|i| week_start.checked_add((i as i64).days()).ok())
                    .filter(|d| days.contains(&d.weekday()))
                    .collect()
            }
            "monthly" => {
                let Ok(month) = start.date().first_of_month().checked_add(step.months()) else { break };
                month_days(month, &by_day, &by_month_day, start.day())
            }
            "yearly" => {
                let Ok(year) = Date::new(start.year(), 1, 1).and_then(|d| d.checked_add(step.years())) else { break };
                let months: Vec<i8> = if by_month.is_empty() { vec![start.month()] } else { by_month.clone() };
                months
                    .into_iter()
                    .filter_map(|m| Date::new(year.year(), m, 1).ok())
                    .flat_map(|month| month_days(month, &by_day, &by_month_day, start.day()))
                    .collect()
            }
            _ => {
                // Unsupported frequency: show the first occurrence only.
                return vec![start];
            }
        };
        candidates.sort();
        for date in candidates {
            let at = date.to_datetime(time);
            if at < start {
                continue;
            }
            if until.is_some_and(|u| at > u) || at >= limit || count.is_some_and(|c| found.len() >= c) {
                return found;
            }
            found.push(at);
        }
    }
    found
}

/// The days of a month a monthly rule picks: by weekday (optionally the
/// nth or nth-to-last), by day of month, or the start's day of month.
fn month_days(month: Date, by_day: &[(Weekday, Option<i64>)], by_month_day: &[i64], default_day: i8) -> Vec<Date> {
    let length = month.days_in_month();
    let all: Vec<Date> = (1..=length).filter_map(|d| Date::new(month.year(), month.month(), d).ok()).collect();
    let mut days = Vec::new();
    for &(weekday, nth) in by_day {
        let matching: Vec<Date> = all.iter().copied().filter(|d| d.weekday() == weekday).collect();
        match nth {
            None => days.extend(matching),
            Some(n) if n > 0 => days.extend(matching.get(n as usize - 1)),
            Some(n) => days.extend(matching.len().checked_sub(n.unsigned_abs() as usize).and_then(|i| matching.get(i))),
        }
    }
    for &day in by_month_day {
        let index = if day > 0 { day } else { i64::from(length) + day + 1 };
        if let Ok(day) = i8::try_from(index)
            && (1..=length).contains(&day)
        {
            days.extend(Date::new(month.year(), month.month(), day).ok());
        }
    }
    if by_day.is_empty() && by_month_day.is_empty() {
        // Months without that day (the 31st) are skipped, as RFC 5545 says.
        days.extend(Date::new(month.year(), month.month(), default_day).ok());
    }
    days.sort();
    days.dedup();
    days
}

/// An event as the edit form holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDraft {
    pub title: String,
    pub calendar_id: String,
    pub all_day: bool,
    /// Local start in `time_zone` (for all-day events only the date counts).
    pub start: DateTime,
    /// Local end; for all-day events the last day (inclusive).
    pub end: DateTime,
    /// IANA name, `None` for floating times.
    pub time_zone: Option<String>,
    pub location: String,
    /// The description as plain text.
    pub description: String,
    /// The description as HTML, which wins over [`Self::description`].
    pub description_html: Option<String>,
    pub repeat: Repeat,
}

impl EventDraft {
    /// The HTML description, unless it holds no text.
    pub fn html_description(&self) -> Option<&str> {
        self.description_html.as_deref().filter(|html| !crate::richtext::html_to_text(html).trim().is_empty())
    }

    pub fn from_event(event: &Event, zone: &TimeZone) -> Self {
        let all_day = event.is_all_day();
        let start = event.local_start().unwrap_or_default();
        let end = start.checked_add(event.duration()).unwrap_or(start);
        let end = if all_day { end.checked_sub(1.day()).unwrap_or(start).max(start) } else { end };
        // Floating events stay floating; new events get the local zone.
        let _ = zone;
        let time_zone = event.data.get("timeZone").and_then(Value::as_str).map(str::to_owned);
        Self {
            title: event.title(),
            calendar_id: event.calendar_id(),
            all_day,
            start,
            end,
            time_zone,
            location: event.location(),
            description: event.description_text(),
            description_html: event.description_html(),
            repeat: event.repeat(),
        }
    }

    /// The JSCalendar properties the form edits, for creating an event or
    /// as the patch that updates one. `null` removes a property.
    pub fn properties(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        properties.insert("title".into(), json!(self.title.trim()));
        let (description, content_type) = match self.html_description() {
            Some(html) => (json!(html), json!("text/html")),
            None => {
                let text = self.description.trim();
                (if text.is_empty() { Value::Null } else { json!(text) }, Value::Null)
            }
        };
        properties.insert("description".into(), description);
        properties.insert("descriptionContentType".into(), content_type);
        let location = self.location.trim();
        properties.insert(
            "locations".into(),
            if location.is_empty() { Value::Null } else { json!({"l1": {"@type": "Location", "name": location}}) },
        );
        if self.all_day {
            let first = self.start.date();
            let last = self.end.date().max(first);
            let days = first.until(last).map(|s| s.get_days()).unwrap_or(0) + 1;
            properties.insert("showWithoutTime".into(), json!(true));
            properties.insert("start".into(), json!(first.to_datetime(jiff::civil::Time::midnight()).to_string()));
            properties.insert("duration".into(), json!(format!("P{days}D")));
            properties.insert("timeZone".into(), Value::Null);
        } else {
            let end = self.end.max(self.start);
            let minutes =
                self.start.until(end).ok().and_then(|s| s.total(jiff::Unit::Minute).ok()).unwrap_or(0.0) as i64;
            properties.insert("showWithoutTime".into(), json!(false));
            properties.insert("start".into(), json!(self.start.to_string()));
            properties.insert("duration".into(), json!(iso_minutes(minutes)));
            properties.insert("timeZone".into(), self.time_zone.as_ref().map_or(Value::Null, |tz| json!(tz)));
        }
        let rule = |frequency: &str| json!([{"@type": "RecurrenceRule", "frequency": frequency}]);
        match self.repeat {
            Repeat::Never => {
                properties.insert("recurrenceRules".into(), Value::Null);
            }
            Repeat::Daily => {
                properties.insert("recurrenceRules".into(), rule("daily"));
            }
            Repeat::Weekly => {
                properties.insert("recurrenceRules".into(), rule("weekly"));
            }
            Repeat::Monthly => {
                properties.insert("recurrenceRules".into(), rule("monthly"));
            }
            Repeat::Yearly => {
                properties.insert("recurrenceRules".into(), rule("yearly"));
            }
            // Left out: the event keeps its own rule.
            Repeat::Custom => {}
        }
        properties
    }

    pub fn new_event(&self) -> Value {
        let mut event = Map::new();
        event.insert("@type".into(), json!("Event"));
        event.insert("calendarIds".into(), json!({ self.calendar_id.clone(): true }));
        for (key, value) in self.properties() {
            if !value.is_null() {
                event.insert(key, value);
            }
        }
        Value::Object(event)
    }

    /// The event to create when `original` moves to a calendar of another
    /// account or owner: the draft over the properties of `original` that
    /// mean the same everywhere (see [`PORTABLE`]), without `calendarIds`.
    /// Participants stay behind: the copy would invite them again from the
    /// new account. A rule the form can't show is kept, also one that came
    /// from a Microsoft series (see [`SERIES_RULES`]).
    pub fn copy_of(&self, original: &Event) -> Map<String, Value> {
        let mut data: Map<String, Value> = original
            .data
            .iter()
            .filter(|(key, _)| PORTABLE.contains(&key.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if self.repeat == Repeat::Custom
            && !data.contains_key("recurrenceRules")
            && let Some(rules) = original.data.get(SERIES_RULES)
        {
            data.insert("recurrenceRules".into(), rules.clone());
        }
        if let Some(Value::Object(overrides)) = data.get_mut("recurrenceOverrides") {
            for patch in overrides.values_mut().filter_map(Value::as_object_mut) {
                patch.retain(|key, _| !key.starts_with("participants") && !key.starts_with("replyTo"));
            }
        }
        for (key, value) in self.properties() {
            if value.is_null() {
                data.remove(&key);
            } else {
                data.insert(key, value);
            }
        }
        data.insert("@type".into(), json!("Event"));
        data
    }
}

/// The JSCalendar properties an event takes along to another account. Left
/// out: ids and server bookkeeping, participants and their scheduling, and
/// links, which may point to files of the old account.
pub const PORTABLE: [&str; 22] = [
    "title",
    "description",
    "descriptionContentType",
    "locations",
    "virtualLocations",
    "keywords",
    "categories",
    "color",
    "locale",
    "start",
    "duration",
    "timeZone",
    "showWithoutTime",
    "status",
    "freeBusyStatus",
    "privacy",
    "priority",
    "recurrenceRules",
    "excludedRecurrenceRules",
    "recurrenceOverrides",
    "alerts",
    "useDefaultAlerts",
];

/// `PT1H30M`-style duration for a number of minutes.
fn iso_minutes(minutes: i64) -> String {
    let minutes = minutes.max(0);
    let (days, rest) = (minutes / (24 * 60), minutes % (24 * 60));
    let (hours, minutes) = (rest / 60, rest % 60);
    let mut out = String::from("P");
    if days > 0 {
        out.push_str(&format!("{days}D"));
    }
    if hours > 0 || minutes > 0 || days == 0 {
        out.push('T');
        if hours > 0 {
            out.push_str(&format!("{hours}H"));
        }
        if minutes > 0 || hours == 0 {
            out.push_str(&format!("{minutes}M"));
        }
    }
    out
}

/// Changes to events since a known state.
#[derive(Debug, Clone, PartialEq)]
pub struct EventChanges {
    pub new_state: String,
    pub has_more: bool,
    pub changed: Vec<Event>,
    pub destroyed: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft_of(event: &Event) -> EventDraft {
        EventDraft::from_event(event, &TimeZone::UTC)
    }

    #[test]
    fn a_copy_for_another_account_keeps_portable_properties_only() {
        let event: Event = serde_json::from_value(json!({
            "id": "e1",
            "uid": "abc@old",
            "calendarIds": {"c1": true},
            "@type": "Event",
            "title": "Chorprobe",
            "start": "2027-01-06T19:00:00",
            "duration": "PT2H",
            "timeZone": "Europe/Berlin",
            "recurrenceRules": [{"@type": "RecurrenceRule", "frequency": "weekly", "byDay": [{"day": "we"}, {"day": "fr"}]}],
            "recurrenceOverrides": {"2027-01-13T19:00:00": {"title": "Generalprobe", "participants/p1/participationStatus": "accepted"}},
            "alerts": {"a1": {"@type": "Alert", "trigger": {"@type": "OffsetTrigger", "offset": "-PT15M"}}},
            "participants": {"p1": {"@type": "Participant", "email": "bea@kastell.test"}},
            "links": {"l1": {"href": "https://old.example/blob"}},
            "isOrigin": true,
        }))
        .unwrap();
        let draft = EventDraft { title: "Chorprobe (neu)".into(), calendar_id: "other".into(), ..draft_of(&event) };
        assert_eq!(draft.repeat, Repeat::Custom);
        let copy = draft.copy_of(&event);
        assert_eq!(copy["title"], "Chorprobe (neu)", "what the form shows wins");
        assert_eq!(copy["recurrenceRules"], event.data["recurrenceRules"], "a custom rule stays");
        assert_eq!(copy["alerts"], event.data["alerts"]);
        assert_eq!(copy["recurrenceOverrides"], json!({"2027-01-13T19:00:00": {"title": "Generalprobe"}}));
        for gone in ["id", "uid", "calendarIds", "participants", "links", "isOrigin"] {
            assert!(!copy.contains_key(gone), "{gone} stays behind");
        }
        assert_eq!(copy["@type"], "Event");
        assert!(event.has_participants());
    }

    #[test]
    fn a_copy_of_a_microsoft_occurrence_takes_the_series_rule() {
        let rule = json!([{"@type": "RecurrenceRule", "frequency": "weekly", "interval": 2}]);
        let event: Event = serde_json::from_value(json!({
            "id": "o1",
            "calendarIds": {"c1": true},
            "title": "Jour fixe",
            "start": "2027-01-04T09:00:00",
            "duration": "PT30M",
            SERIES_RULES: rule,
            "kastell:graphSeriesId": "m1",
        }))
        .unwrap();
        let copy = draft_of(&event).copy_of(&event);
        assert_eq!(copy["recurrenceRules"], rule);
        assert!(copy.keys().all(|k| !k.starts_with("kastell:")));
        // A rule the form shows is written from the form.
        let simple = EventDraft { repeat: Repeat::Daily, ..draft_of(&event) };
        assert_eq!(
            simple.copy_of(&event)["recurrenceRules"],
            json!([{"@type": "RecurrenceRule", "frequency": "daily"}])
        );
        let never = EventDraft { repeat: Repeat::Never, ..draft_of(&event) };
        assert!(!never.copy_of(&event).contains_key("recurrenceRules"));
    }

    #[test]
    fn calendar_changes_patch_only_what_changes() {
        let change = CalendarChange { color: Some("#336699".into()), is_visible: Some(false), ..Default::default() };
        assert_eq!(Value::Object(change.patch()), json!({"color": "#336699", "isVisible": false}));
        assert!(CalendarChange::default().patch().is_empty());
        let calendar: Calendar = serde_json::from_value(json!({"id": "c", "isSubscribed": false})).unwrap();
        assert!(calendar.is_visible && !calendar.is_subscribed && !calendar.shows_events());
        assert!(calendar.may_write() && calendar.may_delete());
    }

    fn event(json: Value) -> Event {
        serde_json::from_value(json).unwrap()
    }

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn html_pages_without_a_content_type_count_as_html() {
        let page = "<html><head>\n<meta name=\"Generator\" content=\"Microsoft Exchange Server\">\n<!-- converted from text -->\n<style><!-- .EmailQuote { margin-left: 1pt; } --></style></head>\n<body>\n<font size=\"2\"><span style=\"font-size:11pt;\"><div class=\"PlainText\">Kuchen mitbringen</div></span></font>\n</body>\n</html>";
        let cached = event(json!({"id": "e", "description": page}));
        assert_eq!(cached.description_html().as_deref(), Some(page));
        assert_eq!(cached.description_text(), "Kuchen mitbringen");
        let empty =
            event(json!({"id": "e", "description": "<!DOCTYPE html><html><body><div>&nbsp;</div></body></html>"}));
        assert_eq!(empty.description_text(), "");
        let text = event(json!({"id": "e", "description": "<b> bleibt Text"}));
        assert_eq!(text.description_html(), None);
        let typed = event(json!({"id": "e", "description": "<html>x</html>", "descriptionContentType": "text/plain"}));
        assert_eq!(typed.description_html(), None);
    }

    fn berlin() -> TimeZone {
        TimeZone::get("Europe/Berlin").unwrap()
    }

    fn starts(list: &[Occurrence]) -> Vec<String> {
        list.iter().map(|o| o.start.to_zoned_datetime(berlin()).datetime().to_string()).collect()
    }

    #[test]
    fn a_single_event_in_its_time_zone() {
        let e = event(json!({
            "id": "1", "calendarIds": {"c": true}, "title": "Planung",
            "start": "2026-12-18T10:00:00", "timeZone": "America/New_York", "duration": "PT1H30M",
            "locations": {"a": {"name": "Raum 3"}}
        }));
        let list = e.occurrences(ts("2026-12-01T00:00:00Z"), ts("2027-01-01T00:00:00Z"), &berlin());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].start, ts("2026-12-18T15:00:00Z"));
        assert_eq!(list[0].end, ts("2026-12-18T16:30:00Z"));
        assert_eq!(list[0].location, "Raum 3");
        assert_eq!(list[0].calendar_id, "c");
        assert!(e.occurrences(ts("2026-12-19T00:00:00Z"), ts("2027-01-01T00:00:00Z"), &berlin()).is_empty());
    }

    #[test]
    fn all_day_and_floating_events_use_the_local_zone() {
        let e = event(json!({"id": "1", "start": "2026-12-24T00:00:00", "showWithoutTime": true, "duration": "P2D"}));
        let list = e.occurrences(ts("2026-12-01T00:00:00Z"), ts("2027-01-01T00:00:00Z"), &berlin());
        assert!(list[0].all_day);
        assert_eq!(list[0].start, ts("2026-12-23T23:00:00Z"));
        assert_eq!(list[0].end, ts("2026-12-25T23:00:00Z"));
    }

    #[test]
    fn weekly_rule_with_days_count_and_exceptions() {
        let e = event(json!({
            "id": "1", "start": "2026-12-14T09:00:00", "timeZone": "Europe/Berlin", "duration": "PT30M",
            "recurrenceRules": [{"frequency": "weekly", "byDay": [{"day": "mo"}, {"day": "th"}], "count": 5}],
            "recurrenceOverrides": {
                "2026-12-17T09:00:00": {"excluded": true},
                "2026-12-21T09:00:00": {"start": "2026-12-21T11:00:00", "title": "Verschoben"}
            }
        }));
        let list = e.occurrences(ts("2026-12-01T00:00:00Z"), ts("2027-02-01T00:00:00Z"), &berlin());
        assert_eq!(
            starts(&list),
            ["2026-12-14T09:00:00", "2026-12-21T11:00:00", "2026-12-24T09:00:00", "2026-12-28T09:00:00"]
        );
        assert_eq!(list[1].title, "Verschoben");
        assert_eq!(list[1].recurrence_id.as_deref(), Some("2026-12-21T09:00:00"));
        assert_eq!(e.repeat(), Repeat::Custom);
    }

    #[test]
    fn daily_until_and_intervals() {
        let e = event(json!({
            "id": "1", "start": "2026-12-30T08:00:00", "timeZone": "Europe/Berlin",
            "recurrenceRules": [{"frequency": "daily", "interval": 2, "until": "2027-01-05T08:00:00"}]
        }));
        let list = e.occurrences(ts("2026-12-01T00:00:00Z"), ts("2027-02-01T00:00:00Z"), &berlin());
        assert_eq!(
            starts(&list),
            ["2026-12-30T08:00:00", "2027-01-01T08:00:00", "2027-01-03T08:00:00", "2027-01-05T08:00:00"]
        );
    }

    #[test]
    fn monthly_rules_by_day_of_month_and_weekday() {
        let last_friday = event(json!({
            "id": "1", "start": "2026-12-25T18:00:00", "timeZone": "Europe/Berlin",
            "recurrenceRules": [{"frequency": "monthly", "byDay": [{"day": "fr", "nthOfPeriod": -1}]}]
        }));
        let list = last_friday.occurrences(ts("2026-12-01T00:00:00Z"), ts("2027-03-01T00:00:00Z"), &berlin());
        assert_eq!(starts(&list), ["2026-12-25T18:00:00", "2027-01-29T18:00:00", "2027-02-26T18:00:00"]);

        let on_the_31st = event(json!({
            "id": "2", "start": "2027-01-31T12:00:00", "timeZone": "Europe/Berlin",
            "recurrenceRules": [{"frequency": "monthly"}]
        }));
        let list = on_the_31st.occurrences(ts("2027-01-01T00:00:00Z"), ts("2027-06-01T00:00:00Z"), &berlin());
        assert_eq!(starts(&list), ["2027-01-31T12:00:00", "2027-03-31T12:00:00", "2027-05-31T12:00:00"]);
        assert_eq!(on_the_31st.repeat(), Repeat::Monthly);
    }

    #[test]
    fn yearly_birthday_is_found_years_later() {
        let e = event(json!({
            "id": "1", "start": "1990-05-01T00:00:00", "showWithoutTime": true, "duration": "P1D",
            "recurrenceRules": [{"frequency": "yearly"}]
        }));
        let list = e.occurrences(ts("2027-04-01T00:00:00Z"), ts("2027-06-01T00:00:00Z"), &berlin());
        assert_eq!(starts(&list), ["2027-05-01T00:00:00"]);
        assert_eq!(e.repeat(), Repeat::Yearly);
    }

    #[test]
    fn draft_round_trip_and_patch() {
        let e = event(json!({
            "id": "1", "calendarIds": {"c": true}, "title": "Planung", "description": "Agenda",
            "start": "2026-12-18T10:00:00", "timeZone": "Europe/Berlin", "duration": "PT1H30M",
            "locations": {"a": {"name": "Raum 3"}}, "participants": {"p": {"name": "Ada"}}
        }));
        let draft = EventDraft::from_event(&e, &berlin());
        assert_eq!(draft.end.to_string(), "2026-12-18T11:30:00");
        assert_eq!(draft.time_zone.as_deref(), Some("Europe/Berlin"));
        let patch = draft.properties();
        assert_eq!(patch["duration"], "PT1H30M");
        assert_eq!(patch["recurrenceRules"], Value::Null);
        assert!(!patch.contains_key("participants"));
        let mut updated = e.clone();
        for (k, v) in patch {
            if v.is_null() {
                updated.data.remove(&k);
            } else {
                updated.data.insert(k, v);
            }
        }
        assert_eq!(EventDraft::from_event(&updated, &berlin()), draft);
    }

    #[test]
    fn all_day_drafts_use_whole_days() {
        let draft = EventDraft {
            title: "Urlaub".into(),
            calendar_id: "c".into(),
            all_day: true,
            start: "2026-12-24T00:00:00".parse().unwrap(),
            end: "2026-12-26T00:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: String::new(),
            description_html: None,
            repeat: Repeat::Yearly,
        };
        let created = draft.new_event();
        assert_eq!(created["duration"], "P3D");
        assert_eq!(created["showWithoutTime"], true);
        assert!(created.get("timeZone").is_none());
        assert_eq!(created["recurrenceRules"][0]["frequency"], "yearly");
        assert_eq!(created["calendarIds"], json!({"c": true}));
        let back = EventDraft::from_event(
            &event(
                json!({"id": "x", "calendarIds": {"c": true}})
                    .as_object()
                    .map(|o| {
                        let mut v = Value::Object(o.clone());
                        for (k, val) in created.as_object().unwrap() {
                            v[k] = val.clone();
                        }
                        v
                    })
                    .unwrap(),
            ),
            &berlin(),
        );
        assert_eq!(back.end.date().to_string(), "2026-12-26");
    }

    #[test]
    fn durations_in_iso_format() {
        assert_eq!(iso_minutes(0), "PT0M");
        assert_eq!(iso_minutes(45), "PT45M");
        assert_eq!(iso_minutes(90), "PT1H30M");
        assert_eq!(iso_minutes(120), "PT2H");
        assert_eq!(iso_minutes(24 * 60 + 30), "P1DT30M");
        assert_eq!(iso_minutes(2 * 24 * 60), "P2D");
    }
}
