//! Graph's events, contacts and automatic replies as Kastell's types
//! (JSCalendar events, JSContact cards, [`Vacation`]), and back.
//!
//! Pure functions, so they can be tested without a server.

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};

use crate::model::{Contact, ContactDraft, Event, EventDraft, Label, Repeat, SERIES_RULES, Vacation};

/// Marks the cached copy of a series as created by Kastell: the series
/// itself, which the next sync replaces with its occurrences.
pub const SERIES_MASTER: &str = "kastell:graphSeriesMaster";

/// The series an occurrence takes its title, description and place from.
/// Exceptions (occurrences changed on their own) carry their own.
pub const SERIES_ID: &str = "kastell:graphSeriesId";

/// What occurrences in a `calendarView/delta` leave out and take from their
/// series master; Graph sends little more than their id, start and end.
const INHERITED: [&str; 6] = ["subject", "body", "location", "isAllDay", "isCancelled", "recurrence"];

/// A Graph `dateTimeTimeZone` as a moment. Graph writes the local time
/// with up to seven decimals and the zone's name; Kastell asks for UTC.
fn moment(value: &Value) -> Option<Timestamp> {
    let text = value["dateTime"].as_str()?;
    let civil: DateTime = text.parse().ok()?;
    let zone = value["timeZone"].as_str().unwrap_or("UTC");
    let tz = match zone {
        "UTC" | "tzone://Microsoft/Utc" | "Etc/UTC" => TimeZone::UTC,
        other => TimeZone::get(other).unwrap_or(TimeZone::UTC),
    };
    civil.to_zoned_datetime(tz).ok().map(|z| z.timestamp())
}

/// The calendar day of a `dateTimeTimeZone`, for all-day events.
fn day(value: &Value) -> Option<Date> {
    value["dateTime"].as_str()?.parse::<DateTime>().ok().map(|d| d.date())
}

/// An event from Graph (`calendarView/delta` or a single event), in the
/// calendar `calendar_id`. Times are shown in `zone`, the user's zone.
pub fn event_from_graph(value: &Value, calendar_id: &str, zone: &TimeZone) -> Option<Event> {
    let id = value["id"].as_str()?.to_owned();
    let mut data = Map::new();
    data.insert("@type".into(), json!("Event"));
    data.insert("uid".into(), json!(value["iCalUId"].as_str().unwrap_or(&id)));
    describe(&mut data, value);
    if value["isAllDay"].as_bool() == Some(true) {
        let first = day(&value["start"])?;
        let after = day(&value["end"]).unwrap_or(first);
        let days = first.until(after).map(|s| s.get_days()).unwrap_or(1).max(1);
        data.insert("showWithoutTime".into(), json!(true));
        data.insert("start".into(), json!(first.to_datetime(jiff::civil::Time::midnight()).to_string()));
        data.insert("duration".into(), json!(format!("P{days}D")));
    } else {
        let start = moment(&value["start"])?;
        let end = moment(&value["end"]).unwrap_or(start).max(start);
        let local = start.to_zoned_datetime(zone.clone()).datetime();
        let minutes = (end.as_second() - start.as_second()) / 60;
        data.insert("showWithoutTime".into(), json!(false));
        data.insert("start".into(), json!(local.to_string()));
        data.insert("duration".into(), json!(duration(minutes)));
        if let Some(name) = zone.iana_name() {
            data.insert("timeZone".into(), json!(name));
        }
    }
    if value["isCancelled"].as_bool() == Some(true) {
        data.insert("status".into(), json!("cancelled"));
    }
    if value["type"].as_str() == Some("seriesMaster") {
        data.insert(SERIES_MASTER.into(), json!(true));
        if let Some(rule) = recurrence_rule(&value["recurrence"]) {
            data.insert("recurrenceRules".into(), json!([rule]));
        }
    }
    Some(Event { id, calendar_ids: [(calendar_id.to_owned(), true)].into(), owner: String::new(), etag: None, data })
}

/// Title, description and place of a Graph event.
fn describe(data: &mut Map<String, Value>, value: &Value) {
    data.insert("title".into(), json!(value["subject"].as_str().unwrap_or_default()));
    // Outlook keeps descriptions as HTML; an empty one is a bare page.
    let body = value["body"]["content"].as_str().unwrap_or_default().trim();
    let html = value["body"]["contentType"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("html"));
    let has_text = if html { !crate::richtext::html_to_text(body).trim().is_empty() } else { !body.is_empty() };
    data.remove("descriptionContentType");
    match has_text {
        true => data.insert("description".into(), json!(body)),
        false => data.remove("description"),
    };
    if has_text && html {
        data.insert("descriptionContentType".into(), json!("text/html"));
    }
    let location = value["location"]["displayName"].as_str().unwrap_or_default().trim();
    match location.is_empty() {
        true => data.remove("locations"),
        false => data.insert("locations".into(), json!({"l1": {"@type": "Location", "name": location}})),
    };
}

/// The part of a series master Kastell keeps to fill in its occurrences.
pub fn series_summary(master: &Value) -> Value {
    let kept =
        INHERITED.iter().filter_map(|&key| Some((key.to_owned(), master.get(key).filter(|v| !v.is_null())?.clone())));
    Value::Object(kept.collect())
}

/// An event from Graph that may belong to a series, with what Graph left
/// out taken from the series (`master`, as [`series_summary`] keeps it):
/// an occurrence gets the series' title, description and place, and every
/// member of a series shows the series' repetition (see [`SERIES_RULES`]).
pub fn event_in_series(value: &Value, master: Option<&Value>, calendar_id: &str, zone: &TimeZone) -> Option<Event> {
    let (Some(series), Some(master)) = (value["seriesMasterId"].as_str(), master) else {
        return event_from_graph(value, calendar_id, zone);
    };
    let mut value = value.clone();
    for key in ["isAllDay", "isCancelled"] {
        if value[key].is_null() && !master[key].is_null() {
            value[key] = master[key].clone();
        }
    }
    let mut event = event_from_graph(&value, calendar_id, zone)?;
    if value["type"].as_str() != Some("exception") {
        event.data.insert(SERIES_ID.into(), json!(series));
    }
    apply_series(&mut event, master);
    Some(event)
}

/// Brings a cached member of a series up to date with its series master.
pub fn apply_series(event: &mut Event, master: &Value) {
    if event.data.contains_key(SERIES_ID) {
        describe(&mut event.data, master);
    }
    match recurrence_rule(&master["recurrence"]) {
        Some(rule) => event.data.insert(SERIES_RULES.into(), json!([rule])),
        None => event.data.remove(SERIES_RULES),
    };
}

/// `PT1H30M`-style duration.
fn duration(minutes: i64) -> String {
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

/// The JSCalendar rule of a simple Graph recurrence pattern.
fn recurrence_rule(recurrence: &Value) -> Option<Value> {
    let frequency = match recurrence["pattern"]["type"].as_str()? {
        "daily" => "daily",
        "weekly" => "weekly",
        "absoluteMonthly" | "relativeMonthly" => "monthly",
        "absoluteYearly" | "relativeYearly" => "yearly",
        _ => return None,
    };
    let pattern = &recurrence["pattern"];
    let mut rule = json!({"@type": "RecurrenceRule", "frequency": frequency});
    if let Some(interval) = pattern["interval"].as_u64().filter(|&i| i > 1) {
        rule["interval"] = json!(interval);
    }
    let days: Vec<&str> = pattern["daysOfWeek"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let day = |name: &str| name.get(..2).map(str::to_lowercase);
    let relative = pattern["type"].as_str().is_some_and(|t| t.starts_with("relative"));
    if relative {
        // "The last Friday", "the second Monday and Tuesday", ...
        let nth = match pattern["index"].as_str().unwrap_or("first") {
            "second" => 2,
            "third" => 3,
            "fourth" => 4,
            "last" => -1,
            _ => 1,
        };
        let by_day: Vec<Value> = days
            .iter()
            .filter_map(|d| day(d))
            .map(|d| json!({"@type": "NDay", "day": d, "nthOfPeriod": nth}))
            .collect();
        rule["byDay"] = json!(by_day);
        if frequency == "yearly"
            && let Some(month) = pattern["month"].as_u64().filter(|m| (1..=12).contains(m))
        {
            rule["byMonth"] = json!([month.to_string()]);
        }
    } else if frequency == "weekly" && days.len() > 1 {
        // Several days a week, such as every working day.
        let by_day: Vec<Value> =
            days.iter().filter_map(|d| day(d)).map(|d| json!({"@type": "NDay", "day": d})).collect();
        rule["byDay"] = json!(by_day);
    }
    Some(rule)
}

/// The Graph `dateTimeTimeZone` of a local time in `zone` (UTC if none).
fn graph_time(local: DateTime, zone: Option<&str>) -> Value {
    let tz = zone.and_then(|z| TimeZone::get(z).ok()).unwrap_or(TimeZone::UTC);
    let utc =
        local.to_zoned_datetime(tz).map(|z| z.timestamp().to_zoned_datetime(TimeZone::UTC).datetime()).unwrap_or(local);
    json!({"dateTime": utc.strftime("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"})
}

/// The Graph event for a draft: everything to create one, or the PATCH
/// that updates one (`new` is false: the repetition stays as it is).
pub fn event_to_graph(draft: &EventDraft, new: bool) -> Value {
    let mut event = json!({
        "subject": draft.title.trim(),
        "body": match draft.html_description() {
            Some(html) => json!({"contentType": "html", "content": html}),
            None => json!({"contentType": "text", "content": draft.description.trim()}),
        },
        "location": {"displayName": draft.location.trim()},
        "isAllDay": draft.all_day,
    });
    if draft.all_day {
        let first = draft.start.date();
        let last = draft.end.date().max(first);
        let after = last.checked_add(1.day()).unwrap_or(last);
        let midnight = |d: Date| json!({"dateTime": format!("{d}T00:00:00"), "timeZone": "UTC"});
        event["start"] = midnight(first);
        event["end"] = midnight(after);
    } else {
        let end = draft.end.max(draft.start);
        event["start"] = graph_time(draft.start, draft.time_zone.as_deref());
        event["end"] = graph_time(end, draft.time_zone.as_deref());
    }
    if new {
        let date = draft.start.date();
        let pattern = match draft.repeat {
            Repeat::Never | Repeat::Custom => None,
            Repeat::Daily => Some(json!({"type": "daily", "interval": 1})),
            Repeat::Weekly => Some(json!({
                "type": "weekly", "interval": 1,
                "daysOfWeek": [format!("{:?}", date.weekday()).to_lowercase()],
            })),
            Repeat::Monthly => Some(json!({"type": "absoluteMonthly", "interval": 1, "dayOfMonth": date.day()})),
            Repeat::Yearly => Some(json!({
                "type": "absoluteYearly", "interval": 1, "dayOfMonth": date.day(), "month": date.month(),
            })),
        };
        if let Some(pattern) = pattern {
            event["recurrence"] =
                json!({"pattern": pattern, "range": {"type": "noEnd", "startDate": date.to_string()}});
        }
    }
    event
}

/// The Graph event for an event moved here from another account: the
/// draft, with a repetition the form can't show taken from `copy` (what
/// [`EventDraft::copy_of`] keeps of the original). `None` when Graph can't
/// repeat the event like that.
pub fn event_copy_to_graph(draft: &EventDraft, copy: &Map<String, Value>) -> Option<Value> {
    let mut event = event_to_graph(draft, true);
    if draft.repeat == Repeat::Custom {
        let rule = match copy.get("recurrenceRules").and_then(Value::as_array).map(Vec::as_slice) {
            Some([rule]) => rule,
            _ => return None,
        };
        event["recurrence"] = graph_recurrence(rule, draft.start.date())?;
    }
    Some(event)
}

/// The Graph `recurrence` of a JSCalendar rule for a series that starts on
/// `start`, if Graph has a pattern for it.
pub fn graph_recurrence(rule: &Value, start: Date) -> Option<Value> {
    const KNOWN: [&str; 11] = [
        "@type",
        "frequency",
        "interval",
        "rscale",
        "skip",
        "firstDayOfWeek",
        "byDay",
        "byMonthDay",
        "byMonth",
        "count",
        "until",
    ];
    let rule = rule.as_object()?;
    if rule.keys().any(|k| !KNOWN.contains(&k.as_str()))
        || rule.get("rscale").and_then(Value::as_str).is_some_and(|r| r != "gregorian")
    {
        return None;
    }
    let name = |code: &str| {
        Some(match code {
            "mo" => "monday",
            "tu" => "tuesday",
            "we" => "wednesday",
            "th" => "thursday",
            "fr" => "friday",
            "sa" => "saturday",
            "su" => "sunday",
            _ => return None,
        })
    };
    let start_day = format!("{:?}", start.weekday()).to_lowercase();
    // Days with their place in the period ("the last Friday"), if any.
    let mut days = Vec::new();
    let mut nth = None;
    for entry in rule.get("byDay").and_then(Value::as_array).into_iter().flatten() {
        days.push(name(entry.get("day")?.as_str()?)?.to_owned());
        let place = entry.get("nthOfPeriod").and_then(Value::as_i64);
        if days.len() > 1 && place != nth {
            return None;
        }
        nth = place;
    }
    let index = match nth {
        None => None,
        Some(1) => Some("first"),
        Some(2) => Some("second"),
        Some(3) => Some("third"),
        Some(4) => Some("fourth"),
        Some(-1) => Some("last"),
        Some(_) => return None,
    };
    let month_days: Vec<i64> =
        rule.get("byMonthDay").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_i64).collect();
    let month_day = match month_days.as_slice() {
        [] => None,
        [day] if (1..=31).contains(day) => Some(*day),
        _ => return None,
    };
    let months: Vec<&str> =
        rule.get("byMonth").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let month = match months.as_slice() {
        [] => None,
        [month] => Some(month.parse::<u8>().ok().filter(|m| (1..=12).contains(m))?),
        _ => return None,
    };
    let interval = rule.get("interval").and_then(Value::as_u64).unwrap_or(1).max(1);
    let mut pattern = match rule.get("frequency")?.as_str()? {
        "daily" if days.is_empty() && month_day.is_none() && month.is_none() => json!({"type": "daily"}),
        "weekly" if index.is_none() && month_day.is_none() && month.is_none() => {
            let days = if days.is_empty() { vec![start_day] } else { days };
            json!({"type": "weekly", "daysOfWeek": days})
        }
        "monthly" if month.is_none() => match (index, month_day) {
            (Some(index), None) => json!({"type": "relativeMonthly", "daysOfWeek": days, "index": index}),
            (None, _) if days.is_empty() => {
                json!({"type": "absoluteMonthly", "dayOfMonth": month_day.unwrap_or(i64::from(start.day()))})
            }
            _ => return None,
        },
        "yearly" => {
            let month = month.unwrap_or(start.month() as u8);
            match (index, month_day) {
                (Some(index), None) => {
                    json!({"type": "relativeYearly", "daysOfWeek": days, "index": index, "month": month})
                }
                (None, _) if days.is_empty() => json!({
                    "type": "absoluteYearly",
                    "dayOfMonth": month_day.unwrap_or(i64::from(start.day())),
                    "month": month,
                }),
                _ => return None,
            }
        }
        _ => return None,
    };
    pattern["interval"] = json!(interval);
    if let Some(first) = rule.get("firstDayOfWeek").and_then(Value::as_str) {
        pattern["firstDayOfWeek"] = json!(name(first)?);
    }
    let range = if let Some(count) = rule.get("count").and_then(Value::as_u64) {
        json!({"type": "numbered", "startDate": start.to_string(), "numberOfOccurrences": count})
    } else if let Some(until) = rule.get("until").and_then(Value::as_str) {
        let last = crate::model::parse_local(until)?.date();
        json!({"type": "endDate", "startDate": start.to_string(), "endDate": last.to_string()})
    } else {
        json!({"type": "noEnd", "startDate": start.to_string()})
    };
    Some(json!({"pattern": pattern, "range": range}))
}

/// A contact from Graph, in the address book `book`.
pub fn contact_from_graph(value: &Value, book: &str) -> Option<Contact> {
    let id = value["id"].as_str()?.to_owned();
    let text = |key: &str| value[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let mut card = Map::new();
    card.insert("@type".into(), json!("Card"));
    card.insert("version".into(), json!("1.0"));
    card.insert("uid".into(), json!(id));
    let given = text("givenName");
    let surname = text("surname");
    let mut components = Vec::new();
    if let Some(given) = &given {
        components.push(json!({"kind": "given", "value": given}));
    }
    if let Some(surname) = &surname {
        components.push(json!({"kind": "surname", "value": surname}));
    }
    let full = text("displayName").or_else(|| {
        let joined = format!("{} {}", given.clone().unwrap_or_default(), surname.clone().unwrap_or_default());
        Some(joined.trim().to_owned()).filter(|s| !s.is_empty())
    });
    if let Some(full) = full {
        card.insert("name".into(), json!({"components": components, "isOrdered": true, "full": full}));
    }
    let mut emails = Map::new();
    for address in value["emailAddresses"].as_array().into_iter().flatten() {
        if let Some(address) = address["address"].as_str().filter(|a| !a.is_empty()) {
            emails.insert(format!("e{}", emails.len() + 1), json!({"address": address}));
        }
    }
    if !emails.is_empty() {
        card.insert("emails".into(), Value::Object(emails));
    }
    let mut phones = Map::new();
    let mut phone = |number: &str, entry: Value| {
        let mut entry = entry;
        entry["number"] = json!(number);
        phones.insert(format!("p{}", phones.len() + 1), entry);
    };
    for number in value["businessPhones"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        phone(number, json!({"contexts": {"work": true}}));
    }
    for number in value["homePhones"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        phone(number, json!({"contexts": {"private": true}}));
    }
    if let Some(number) = text("mobilePhone") {
        phone(&number, json!({"features": {"mobile": true}}));
    }
    if !phones.is_empty() {
        card.insert("phones".into(), Value::Object(phones));
    }
    if let Some(company) = text("companyName") {
        card.insert("organizations".into(), json!({"o1": {"name": company}}));
    }
    if let Some(note) = text("personalNotes") {
        card.insert("notes".into(), json!({"n1": {"note": note}}));
    }
    Some(Contact { id, address_book_ids: [(book.to_owned(), true)].into(), owner: String::new(), etag: None, card })
}

/// The Graph contact for a draft, to create one or as the PATCH that
/// updates one. Graph keeps at most three addresses.
pub fn contact_to_graph(draft: &ContactDraft) -> Value {
    let given = draft.given.trim();
    let surname = draft.surname.trim();
    let emails: Vec<Value> = draft
        .emails
        .iter()
        .map(|e| e.address.trim())
        .filter(|a| !a.is_empty())
        .take(3)
        .map(|a| json!({"address": a, "name": format!("{given} {surname}").trim()}))
        .collect();
    let numbers = |wanted: &[Label]| -> Vec<&str> {
        draft
            .phones
            .iter()
            .filter(|p| wanted.contains(&p.label) && !p.number.trim().is_empty())
            .map(|p| p.number.trim())
            .collect()
    };
    let mobile = numbers(&[Label::Mobile]).first().map(|n| n.to_string());
    json!({
        "givenName": given,
        "surname": surname,
        "displayName": format!("{given} {surname}").trim(),
        "companyName": draft.organization.trim(),
        "emailAddresses": emails,
        "businessPhones": numbers(&[Label::Work, Label::Other]),
        "homePhones": numbers(&[Label::Home]),
        "mobilePhone": mobile,
        "personalNotes": draft.note.trim(),
    })
}

/// Text from the HTML Outlook keeps automatic replies in.
fn plain_text(html: &str) -> String {
    if !html.contains('<') {
        return html.trim().to_owned();
    }
    let breaks = html.replace("<br>", "\n").replace("<br/>", "\n").replace("<br />", "\n").replace("</p>", "\n");
    let mut text = String::new();
    let mut in_tag = false;
    for c in breaks.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = text.replace("&nbsp;", " ").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_owned()
}

/// The vacation reply from `mailboxSettings/automaticRepliesSetting`.
pub fn vacation_from_graph(value: &Value) -> Vacation {
    let status = value["status"].as_str().unwrap_or("disabled");
    let scheduled = status == "scheduled";
    let date = |key: &str| {
        scheduled.then(|| moment(&value[key])).flatten().map(|t| t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
    };
    let message = value["internalReplyMessage"].as_str().or(value["externalReplyMessage"].as_str());
    Vacation {
        is_enabled: status != "disabled",
        from_date: date("scheduledStartDateTime"),
        to_date: date("scheduledEndDateTime"),
        subject: None,
        text_body: message.map(plain_text).filter(|t| !t.is_empty()),
        html_body: message.filter(|m| m.contains('<') && !plain_text(m).is_empty()).map(str::to_owned),
    }
}

/// The `automaticRepliesSetting` for a vacation reply. Graph has no
/// subject for automatic replies; the same text goes to everyone.
pub fn vacation_to_graph(vacation: &Vacation) -> Value {
    let utc = |date: &Option<String>| {
        date.as_deref().and_then(|d| d.parse::<Timestamp>().ok()).map(|t| {
            json!({"dateTime": t.to_zoned_datetime(TimeZone::UTC).datetime().strftime("%Y-%m-%dT%H:%M:%S").to_string(), "timeZone": "UTC"})
        })
    };
    let (start, end) = (utc(&vacation.from_date), utc(&vacation.to_date));
    let status = match (vacation.is_enabled, &start, &end) {
        (false, _, _) => "disabled",
        (true, Some(_), Some(_)) => "scheduled",
        (true, _, _) => "alwaysEnabled",
    };
    let html = vacation.html_body.clone().unwrap_or_else(|| {
        let text = vacation.text_body.clone().unwrap_or_default();
        text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").lines().collect::<Vec<_>>().join("<br>")
    });
    let mut setting = json!({
        "status": status,
        "externalAudience": "all",
        "internalReplyMessage": html,
        "externalReplyMessage": html,
    });
    if let (Some(start), Some(end)) = (start, end) {
        setting["scheduledStartDateTime"] = start;
        setting["scheduledEndDateTime"] = end;
    }
    json!({"automaticRepliesSetting": setting})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jscalendar_rules_become_graph_recurrences() {
        let start: Date = "2027-01-06".parse().unwrap(); // a Wednesday
        let rule = |r: Value| graph_recurrence(&r, start);
        assert_eq!(
            rule(json!({"frequency": "weekly", "interval": 2, "byDay": [{"day": "mo"}, {"day": "we"}], "count": 10})),
            Some(json!({
                "pattern": {"type": "weekly", "daysOfWeek": ["monday", "wednesday"], "interval": 2},
                "range": {"type": "numbered", "startDate": "2027-01-06", "numberOfOccurrences": 10},
            }))
        );
        assert_eq!(
            rule(
                json!({"frequency": "monthly", "byDay": [{"day": "fr", "nthOfPeriod": -1}], "until": "2027-06-30T00:00:00"})
            ),
            Some(json!({
                "pattern": {"type": "relativeMonthly", "daysOfWeek": ["friday"], "index": "last", "interval": 1},
                "range": {"type": "endDate", "startDate": "2027-01-06", "endDate": "2027-06-30"},
            }))
        );
        assert_eq!(
            rule(json!({"frequency": "yearly", "byMonth": ["3"], "byMonthDay": [15]})).map(|r| r["pattern"].clone()),
            Some(json!({"type": "absoluteYearly", "dayOfMonth": 15, "month": 3, "interval": 1}))
        );
        assert_eq!(
            rule(json!({"frequency": "weekly"})).map(|r| r["pattern"]["daysOfWeek"].clone()),
            Some(json!(["wednesday"])),
            "the start's weekday"
        );
        // Graph has no pattern for these.
        assert_eq!(rule(json!({"frequency": "hourly"})), None);
        assert_eq!(rule(json!({"frequency": "monthly", "byMonthDay": [1, 15]})), None);
        assert_eq!(
            rule(
                json!({"frequency": "monthly", "byDay": [{"day": "mo", "nthOfPeriod": 1}, {"day": "fr", "nthOfPeriod": -1}]})
            ),
            None
        );
        assert_eq!(rule(json!({"frequency": "daily", "bySetPosition": [1]})), None);
    }

    #[test]
    fn copies_for_graph_keep_a_custom_rule_or_give_up() {
        let draft = EventDraft {
            title: "Chorprobe".into(),
            calendar_id: String::new(),
            all_day: false,
            start: "2027-01-06T19:00:00".parse().unwrap(),
            end: "2027-01-06T21:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: String::new(),
            description_html: None,
            repeat: Repeat::Custom,
        };
        let mut copy = Map::new();
        copy.insert(
            "recurrenceRules".into(),
            json!([{"frequency": "weekly", "byDay": [{"day": "we"}, {"day": "fr"}]}]),
        );
        let event = event_copy_to_graph(&draft, &copy).unwrap();
        assert_eq!(event["recurrence"]["pattern"]["daysOfWeek"], json!(["wednesday", "friday"]));
        assert_eq!(event["subject"], "Chorprobe");
        copy.insert("recurrenceRules".into(), json!([{"frequency": "secondly"}]));
        assert!(event_copy_to_graph(&draft, &copy).is_none());
        let simple = EventDraft { repeat: Repeat::Never, ..draft };
        assert!(event_copy_to_graph(&simple, &copy).unwrap().get("recurrence").is_none());
    }
    use crate::model::{ContactEmail, ContactPhone};

    fn berlin() -> TimeZone {
        TimeZone::get("Europe/Berlin").unwrap()
    }

    #[test]
    fn timed_events_are_shown_in_the_users_zone() {
        let event = event_from_graph(
            &json!({
                "id": "ev1", "iCalUId": "uid-1", "subject": "Planung", "type": "singleInstance",
                "body": {"contentType": "text", "content": "Agenda "},
                "location": {"displayName": "Raum 2"},
                "isAllDay": false,
                "start": {"dateTime": "2026-12-21T09:00:00.0000000", "timeZone": "UTC"},
                "end": {"dateTime": "2026-12-21T10:30:00.0000000", "timeZone": "UTC"}
            }),
            "cal-1",
            &berlin(),
        )
        .unwrap();
        assert_eq!(event.title(), "Planung");
        assert_eq!(event.location(), "Raum 2");
        assert_eq!(event.description(), "Agenda");
        assert_eq!(event.calendar_id(), "cal-1");
        assert_eq!(event.data["start"], "2026-12-21T10:00:00");
        assert_eq!(event.data["timeZone"], "Europe/Berlin");
        assert_eq!(event.data["duration"], "PT1H30M");
        assert_eq!(event.data["uid"], "uid-1");
    }

    #[test]
    fn all_day_events_keep_their_days() {
        let event = event_from_graph(
            &json!({
                "id": "ev2", "subject": "Urlaub", "isAllDay": true,
                "start": {"dateTime": "2026-12-24T00:00:00.0000000", "timeZone": "UTC"},
                "end": {"dateTime": "2026-12-27T00:00:00.0000000", "timeZone": "UTC"}
            }),
            "cal-1",
            &berlin(),
        )
        .unwrap();
        assert!(event.is_all_day());
        assert_eq!(event.data["start"], "2026-12-24T00:00:00");
        assert_eq!(event.data["duration"], "P3D");
        assert!(event.data.get("timeZone").is_none());
    }

    #[test]
    fn drafts_become_graph_events_in_utc() {
        let draft = EventDraft {
            title: "Planung".into(),
            calendar_id: "cal-1".into(),
            all_day: false,
            start: "2026-12-21T10:00:00".parse().unwrap(),
            end: "2026-12-21T11:00:00".parse().unwrap(),
            time_zone: Some("Europe/Berlin".into()),
            location: String::new(),
            description: "Agenda".into(),
            description_html: None,
            repeat: Repeat::Weekly,
        };
        let event = event_to_graph(&draft, true);
        assert_eq!(event["start"], json!({"dateTime": "2026-12-21T09:00:00", "timeZone": "UTC"}));
        assert_eq!(event["end"]["dateTime"], "2026-12-21T10:00:00");
        assert_eq!(event["recurrence"]["pattern"]["daysOfWeek"], json!(["monday"]));
        assert!(event_to_graph(&draft, false).get("recurrence").is_none(), "an update keeps the series");

        let all_day = EventDraft { all_day: true, end: "2026-12-22T00:00:00".parse().unwrap(), ..draft };
        let event = event_to_graph(&all_day, false);
        assert_eq!(event["start"]["dateTime"], "2026-12-21T00:00:00");
        assert_eq!(event["end"]["dateTime"], "2026-12-23T00:00:00", "Graph's end is the day after");
    }

    #[test]
    fn series_masters_are_marked_with_their_rule() {
        let event = event_from_graph(
            &json!({
                "id": "m1", "subject": "Jour fixe", "type": "seriesMaster", "isAllDay": false,
                "start": {"dateTime": "2026-12-21T09:00:00", "timeZone": "UTC"},
                "end": {"dateTime": "2026-12-21T09:30:00", "timeZone": "UTC"},
                "recurrence": {"pattern": {"type": "weekly", "interval": 2}}
            }),
            "cal-1",
            &TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(event.data[SERIES_MASTER], true);
        assert_eq!(event.data["recurrenceRules"][0]["frequency"], "weekly");
        assert_eq!(event.data["recurrenceRules"][0]["interval"], 2);
    }

    #[test]
    fn occurrences_take_title_place_and_repetition_from_their_series() {
        let master = series_summary(&json!({
            "id": "m1", "type": "seriesMaster", "subject": "Stand-up", "isAllDay": false,
            "body": {"contentType": "text", "content": "Kurz"}, "location": {"displayName": "Raum 3"},
            "start": {"dateTime": "2026-12-01T07:00:00", "timeZone": "UTC"},
            "recurrence": {"pattern": {"type": "daily", "interval": 1, "firstDayOfWeek": "sunday"},
                           "range": {"type": "noEnd", "startDate": "2026-12-01"}}
        }));
        assert!(master.get("start").is_none(), "only what occurrences lack is kept");
        // What calendarView/delta sends for an occurrence.
        let occurrence = json!({
            "id": "o1", "type": "occurrence", "seriesMasterId": "m1",
            "start": {"dateTime": "2026-12-21T07:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-21T07:15:00.0000000", "timeZone": "UTC"}
        });
        let event = event_in_series(&occurrence, Some(&master), "cal-1", &berlin()).unwrap();
        assert_eq!(event.title(), "Stand-up");
        assert_eq!(event.location(), "Raum 3");
        assert_eq!(event.description(), "Kurz");
        assert_eq!(event.data["start"], "2026-12-21T08:00:00");
        assert_eq!(event.repeat(), Repeat::Daily);
        assert_eq!(event.data[SERIES_ID], "m1");
        // Graph already lists every occurrence: none is repeated again.
        let day = |d: &str| format!("{d}T00:00:00Z").parse::<Timestamp>().unwrap();
        assert_eq!(event.occurrences(day("2026-12-01"), day("2027-01-01"), &berlin()).len(), 1);

        // A changed series renames its occurrences; exceptions keep their own title.
        let mut renamed = event.clone();
        apply_series(&mut renamed, &series_summary(&json!({"subject": "Daily", "recurrence": master["recurrence"]})));
        assert_eq!(renamed.title(), "Daily");
        assert_eq!(renamed.location(), "", "the place was removed from the series");
        let exception = json!({
            "id": "o2", "type": "exception", "seriesMasterId": "m1", "subject": "Stand-up (verlegt)",
            "isAllDay": false, "recurrence": null,
            "start": {"dateTime": "2026-12-22T09:00:00", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-22T09:15:00", "timeZone": "UTC"}
        });
        let mut moved = event_in_series(&exception, Some(&master), "cal-1", &berlin()).unwrap();
        apply_series(&mut moved, &master);
        assert_eq!(moved.title(), "Stand-up (verlegt)");
        assert_eq!(moved.repeat(), Repeat::Daily);
        assert!(!moved.data.contains_key(SERIES_ID));
    }

    #[test]
    fn occurrences_of_all_day_series_stay_all_day() {
        let master = series_summary(&json!({
            "subject": "Geburtstag", "isAllDay": true,
            "recurrence": {"pattern": {"type": "absoluteYearly", "interval": 1, "month": 1, "dayOfMonth": 4}}
        }));
        let occurrence = json!({
            "id": "o1", "type": "occurrence", "seriesMasterId": "m1",
            "start": {"dateTime": "2027-01-04T00:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2027-01-05T00:00:00.0000000", "timeZone": "UTC"}
        });
        let event = event_in_series(&occurrence, Some(&master), "cal-1", &berlin()).unwrap();
        assert!(event.is_all_day(), "not 01:00 to 01:00 the next day");
        assert_eq!(event.data["start"], "2027-01-04T00:00:00");
        assert_eq!(event.data["duration"], "P1D");
        assert_eq!(event.repeat(), Repeat::Yearly);
    }

    #[test]
    fn graph_patterns_become_rules() {
        let rule = |pattern: Value| recurrence_rule(&json!({"pattern": pattern})).unwrap();
        let workdays = rule(json!({"type": "weekly", "interval": 1,
            "daysOfWeek": ["monday", "tuesday", "wednesday", "thursday", "friday"], "firstDayOfWeek": "sunday"}));
        assert_eq!(workdays["byDay"].as_array().unwrap().len(), 5);
        assert_eq!(workdays["byDay"][0]["day"], "mo");
        let monday = rule(json!({"type": "weekly", "interval": 1, "daysOfWeek": ["monday"]}));
        assert!(monday.get("byDay").is_none(), "one day a week is plain weekly");
        let last_friday =
            rule(json!({"type": "relativeMonthly", "interval": 1, "daysOfWeek": ["friday"], "index": "last"}));
        assert_eq!(last_friday["byDay"], json!([{"@type": "NDay", "day": "fr", "nthOfPeriod": -1}]));
        let thanksgiving = rule(json!({"type": "relativeYearly", "interval": 1, "daysOfWeek": ["thursday"],
            "index": "fourth", "month": 11}));
        assert_eq!(thanksgiving["byMonth"], json!(["11"]));
        assert_eq!(thanksgiving["byDay"][0]["nthOfPeriod"], 4);
    }

    #[test]
    fn contacts_round_trip() {
        let contact = contact_from_graph(
            &json!({
                "id": "c1", "givenName": "Bea", "surname": "Beispiel", "displayName": "Bea Beispiel",
                "emailAddresses": [{"name": "Bea", "address": "bea@example.org"}],
                "businessPhones": ["+49 30 1"], "homePhones": [], "mobilePhone": "+49 170 2",
                "companyName": "Kastell GmbH", "personalNotes": "Kennt Martin"
            }),
            "contacts",
        )
        .unwrap();
        assert_eq!(contact.name_parts(), ("Bea".to_owned(), "Beispiel".to_owned()));
        assert_eq!(contact.organization().as_deref(), Some("Kastell GmbH"));
        assert_eq!(contact.note(), "Kennt Martin");
        let draft = ContactDraft::from_contact(&contact);
        assert_eq!(draft.emails, vec![ContactEmail { address: "bea@example.org".into(), label: Label::Other }]);
        assert!(draft.phones.contains(&ContactPhone { number: "+49 170 2".into(), label: Label::Mobile }));
        let back = contact_to_graph(&draft);
        assert_eq!(back["givenName"], "Bea");
        assert_eq!(back["mobilePhone"], "+49 170 2");
        assert_eq!(back["businessPhones"], json!(["+49 30 1"]));
        assert_eq!(back["emailAddresses"][0]["address"], "bea@example.org");
    }

    #[test]
    fn event_descriptions_stay_html() {
        let zone = TimeZone::UTC;
        let base = json!({
            "id": "e1", "subject": "Planung",
            "start": {"dateTime": "2026-12-21T09:00:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-21T10:00:00.0000000", "timeZone": "UTC"},
        });
        let mut value = base.clone();
        value["body"] =
            json!({"contentType": "html", "content": "<html><body><p>Agenda <b>wichtig</b></p></body></html>"});
        let event = event_from_graph(&value, "cal", &zone).unwrap();
        assert!(event.description_html().unwrap().contains("<b>wichtig</b>"));
        assert_eq!(event.description_text(), "Agenda wichtig");
        let draft = EventDraft::from_event(&event, &zone);
        assert_eq!(event_to_graph(&draft, false)["body"]["contentType"], "html");

        // Outlook sends a bare page for an event without description.
        let mut empty = base.clone();
        empty["body"] = json!({"contentType": "html", "content": "<html><head><meta charset=\"utf-8\"></head><body></body></html>"});
        let event = event_from_graph(&empty, "cal", &zone).unwrap();
        assert_eq!(event.description(), "");
        assert!(event.description_html().is_none());
        let draft = EventDraft::from_event(&event, &zone);
        assert_eq!(event_to_graph(&draft, false)["body"]["contentType"], "text");
    }

    #[test]
    fn vacation_replies_map_both_ways() {
        let vacation = vacation_from_graph(&json!({
            "status": "scheduled",
            "scheduledStartDateTime": {"dateTime": "2026-12-23T00:00:00.0000000", "timeZone": "UTC"},
            "scheduledEndDateTime": {"dateTime": "2027-01-06T00:00:00.0000000", "timeZone": "UTC"},
            "internalReplyMessage": "<html><body><p>Bin im Urlaub.</p>Ab 6.1. wieder da &amp; erreichbar</body></html>"
        }));
        assert!(vacation.is_enabled);
        assert_eq!(vacation.from_date.as_deref(), Some("2026-12-23T00:00:00Z"));
        assert_eq!(vacation.text_body.as_deref(), Some("Bin im Urlaub.\nAb 6.1. wieder da & erreichbar"));

        // The HTML is kept and goes back as it came.
        assert!(vacation.html_body.as_deref().unwrap().contains("<p>Bin im Urlaub.</p>"));
        let setting = vacation_to_graph(&vacation);
        assert_eq!(setting["automaticRepliesSetting"]["status"], "scheduled");
        assert_eq!(setting["automaticRepliesSetting"]["scheduledEndDateTime"]["dateTime"], "2027-01-06T00:00:00");
        assert_eq!(setting["automaticRepliesSetting"]["externalReplyMessage"], vacation.html_body.clone().unwrap());
        let plain = Vacation { html_body: None, ..vacation.clone() };
        assert_eq!(
            vacation_to_graph(&plain)["automaticRepliesSetting"]["externalReplyMessage"],
            "Bin im Urlaub.<br>Ab 6.1. wieder da &amp; erreichbar"
        );
        let open = Vacation { from_date: None, to_date: None, ..vacation.clone() };
        assert_eq!(vacation_to_graph(&open)["automaticRepliesSetting"]["status"], "alwaysEnabled");
        let off = Vacation { is_enabled: false, ..vacation };
        assert_eq!(vacation_to_graph(&off)["automaticRepliesSetting"]["status"], "disabled");
        assert!(!vacation_from_graph(&json!({"status": "disabled"})).is_enabled);
    }
}
