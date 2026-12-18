//! Calendars and events (JMAP for Calendars, JSCalendar events per RFC 8984).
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

use super::client::{GetResponse, response_args};
use super::{JmapClient, MethodCall, capability};
use crate::{Error, Result};

const USING: &[&str] = &[capability::CORE, capability::CALENDARS];

/// Stop expanding a rule after this many periods, whatever it says.
const MAX_PERIODS: usize = 20_000;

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

impl Event {
    pub fn title(&self) -> String {
        text(self.data.get("title"))
    }

    pub fn description(&self) -> String {
        text(self.data.get("description"))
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

    pub fn repeat(&self) -> Repeat {
        let Some(rules) = self.data.get("recurrenceRules").and_then(Value::as_array) else { return Repeat::Never };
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
    pub description: String,
    pub repeat: Repeat,
}

impl EventDraft {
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
            description: event.description(),
            repeat: event.repeat(),
        }
    }

    /// The JSCalendar properties the form edits, for creating an event or
    /// as the patch that updates one. `null` removes a property.
    pub fn properties(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        properties.insert("title".into(), json!(self.title.trim()));
        let description = self.description.trim();
        properties.insert("description".into(), if description.is_empty() { Value::Null } else { json!(description) });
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
}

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

impl JmapClient {
    /// The same connection, with mail, calendar and contact calls going to
    /// the account `owner` (another user's, shared with this one). Empty
    /// means the own account.
    pub fn owned_by(&self, owner: &str) -> Self {
        let mut client = self.clone();
        client.shared_owner = (!owner.is_empty()).then(|| owner.to_owned());
        client
    }

    pub fn calendars_account_id(&self) -> Result<String> {
        if let Some(owner) = &self.shared_owner {
            return Ok(owner.clone());
        }
        self.session()
            .primary_account(capability::CALENDARS)
            .map(str::to_owned)
            .ok_or_else(|| Error::MissingCapability(capability::CALENDARS.into()))
    }

    pub async fn calendars(&self) -> Result<Vec<Calendar>> {
        let account = self.calendars_account_id()?;
        let mut list: Vec<Calendar> = self.get_all(USING, "Calendar/get", &account).await?;
        list.sort_by(|a, b| {
            b.is_default.cmp(&a.is_default).then(a.sort_order.cmp(&b.sort_order)).then(a.name.cmp(&b.name))
        });
        Ok(list)
    }

    async fn calendar_set(&self, mut args: Value) -> Result<Value> {
        args["accountId"] = json!(self.calendars_account_id()?);
        let responses = self.call(USING, &[MethodCall("Calendar/set".into(), args, "s".into())]).await?;
        Ok(response_args(&responses, "s")?.clone())
    }

    /// Creates a calendar and returns its id. With `default`, it becomes the
    /// calendar new events go to.
    pub async fn create_calendar(&self, name: &str, color: Option<&str>, default: bool) -> Result<String> {
        let mut calendar = json!({"name": name});
        if let Some(color) = color {
            calendar["color"] = json!(color);
        }
        let mut args = json!({"create": {"new": calendar}});
        if default {
            args["onSuccessSetIsDefault"] = json!("#new");
        }
        let response = self.calendar_set(args).await?;
        if let Some(error) = response["notCreated"].get("new") {
            return Err(set_error(error));
        }
        response["created"]["new"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new calendar".into() })
    }

    pub async fn update_calendar(&self, id: &str, change: &CalendarChange) -> Result<()> {
        let response = self.calendar_set(json!({"update": { id: change.patch() }})).await?;
        match response["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Makes a calendar the one new events go to.
    pub async fn set_default_calendar(&self, id: &str) -> Result<()> {
        self.calendar_set(json!({"onSuccessSetIsDefault": id})).await.map(drop)
    }

    /// The principal (user) with an address. Servers may forbid looking up
    /// users; Stalwart does unless its admin allows directory queries.
    pub async fn find_principal(&self, email: &str) -> Result<String> {
        let account = self.calendars_account_id()?;
        let using = [capability::CORE, capability::PRINCIPALS];
        let call = MethodCall(
            "Principal/query".into(),
            json!({"accountId": account, "filter": {"email": email.trim()}}),
            "q".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        response_args(&responses, "q")?["ids"]
            .as_array()
            .and_then(|ids| ids.first())
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "notFound".into(), description: format!("no user {email}") })
    }

    /// Names (addresses where known) of principals by id.
    pub async fn principal_names(&self, ids: &[String]) -> Result<BTreeMap<String, String>> {
        if ids.is_empty() {
            return Ok(BTreeMap::new());
        }
        let account = self.calendars_account_id()?;
        let using = [capability::CORE, capability::PRINCIPALS];
        let call = MethodCall(
            "Principal/get".into(),
            json!({"accountId": account, "ids": ids, "properties": ["name", "email"]}),
            "g".into(),
        );
        let responses = self.call(&using, &[call]).await?;
        let mut names = BTreeMap::new();
        for principal in response_args(&responses, "g")?["list"].as_array().into_iter().flatten() {
            let id = principal["id"].as_str().unwrap_or_default().to_owned();
            let name = principal["email"].as_str().or_else(|| principal["name"].as_str()).unwrap_or(&id).to_owned();
            names.insert(id, name);
        }
        Ok(names)
    }

    /// Shares a calendar with a principal, changes their rights, or stops
    /// sharing with `None`.
    pub async fn share_calendar(&self, id: &str, principal: &str, rights: Option<ShareRights>) -> Result<()> {
        let value = rights.map_or(Value::Null, ShareRights::to_json);
        let path = format!("shareWith/{}", principal.replace('~', "~0").replace('/', "~1"));
        let response = self.calendar_set(json!({"update": { id: { path: value } }})).await?;
        match response["notUpdated"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Deletes a calendar with all its events.
    pub async fn destroy_calendar(&self, id: &str) -> Result<()> {
        let response = self.calendar_set(json!({"destroy": [id], "onDestroyRemoveEvents": true})).await?;
        match response["notDestroyed"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    /// Every event and the state to sync on from.
    pub async fn all_events(&self) -> Result<(String, Vec<Event>)> {
        let account = self.calendars_account_id()?;
        let calls = [MethodCall("CalendarEvent/get".into(), json!({"accountId": account, "ids": null}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let args = response_args(&responses, "g")?;
        let state = args["state"].as_str().unwrap_or_default().to_owned();
        let events: GetResponse<Event> = serde_json::from_value(args.clone())?;
        Ok((state, events.list))
    }

    pub async fn events(&self, ids: &[String]) -> Result<Vec<Event>> {
        let account = self.calendars_account_id()?;
        let calls = [MethodCall("CalendarEvent/get".into(), json!({"accountId": account, "ids": ids}), "g".into())];
        let responses = self.call(USING, &calls).await?;
        let events: GetResponse<Event> = serde_json::from_value(response_args(&responses, "g")?.clone())?;
        Ok(events.list)
    }

    pub async fn event_changes(&self, since_state: &str, max_changes: u64) -> Result<EventChanges> {
        let account = self.calendars_account_id()?;
        let get = |path: &str, id: &str| {
            MethodCall(
                "CalendarEvent/get".into(),
                json!({
                    "accountId": account,
                    "#ids": {"resultOf": "c", "name": "CalendarEvent/changes", "path": path}
                }),
                id.into(),
            )
        };
        let calls = [
            MethodCall(
                "CalendarEvent/changes".into(),
                json!({"accountId": account, "sinceState": since_state, "maxChanges": max_changes}),
                "c".into(),
            ),
            get("/created", "n"),
            get("/updated", "u"),
        ];
        let responses = self.call(USING, &calls).await?;
        let changes = response_args(&responses, "c")?;
        let created: GetResponse<Event> = serde_json::from_value(response_args(&responses, "n")?.clone())?;
        let updated: GetResponse<Event> = serde_json::from_value(response_args(&responses, "u")?.clone())?;
        Ok(EventChanges {
            new_state: changes["newState"].as_str().unwrap_or_default().to_owned(),
            has_more: changes["hasMoreChanges"].as_bool().unwrap_or(false),
            changed: created.list.into_iter().chain(updated.list).collect(),
            destroyed: serde_json::from_value(changes["destroyed"].clone()).unwrap_or_default(),
        })
    }

    pub async fn create_event(&self, draft: &EventDraft) -> Result<String> {
        let account = self.calendars_account_id()?;
        let call = MethodCall(
            "CalendarEvent/set".into(),
            json!({"accountId": account, "create": {"new": draft.new_event()}}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        let args = response_args(&responses, "s")?;
        if let Some(error) = args["notCreated"].get("new") {
            return Err(set_error(error));
        }
        args["created"]["new"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::Jmap { kind: "serverFail".into(), description: "no id for new event".into() })
    }

    /// Updates the edited properties, and moves the event if its calendar changed.
    pub async fn update_event(&self, event: &Event, draft: &EventDraft) -> Result<()> {
        let account = self.calendars_account_id()?;
        let mut patch = draft.properties();
        if event.calendar_id() != draft.calendar_id && !draft.calendar_id.is_empty() {
            patch.insert("calendarIds".into(), json!({ draft.calendar_id.clone(): true }));
        }
        let call = MethodCall(
            "CalendarEvent/set".into(),
            json!({"accountId": account, "update": { event.id.clone(): patch }}),
            "s".into(),
        );
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notUpdated"].get(&event.id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }

    pub async fn destroy_event(&self, id: &str) -> Result<()> {
        let account = self.calendars_account_id()?;
        let call = MethodCall("CalendarEvent/set".into(), json!({"accountId": account, "destroy": [id]}), "s".into());
        let responses = self.call(USING, &[call]).await?;
        match response_args(&responses, "s")?["notDestroyed"].get(id) {
            Some(error) => Err(set_error(error)),
            None => Ok(()),
        }
    }
}

pub(super) fn set_error(error: &Value) -> Error {
    Error::Jmap {
        kind: error["type"].as_str().unwrap_or("serverFail").to_owned(),
        description: error["description"].as_str().unwrap_or_default().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
