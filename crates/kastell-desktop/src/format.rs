//! Display helpers for dates and addresses.

use jiff::{Timestamp, tz::TimeZone};
use kastell_core::jmap::Address;

/// A short date for the message list: the time for today, else the date.
pub fn short_date(received_at: &str, language: &str, now: Timestamp, tz: &TimeZone) -> String {
    let Ok(timestamp) = received_at.parse::<Timestamp>() else { return String::new() };
    let local = timestamp.to_zoned(tz.clone());
    let today = now.to_zoned(tz.clone());
    if local.date() == today.date() {
        local.strftime("%H:%M").to_string()
    } else if language == "de" {
        local.strftime("%d.%m.%y").to_string()
    } else {
        local.strftime("%Y-%m-%d").to_string()
    }
}

/// A full date and time for the reader.
pub fn long_date(received_at: &str, language: &str, tz: &TimeZone) -> String {
    let Ok(timestamp) = received_at.parse::<Timestamp>() else { return String::new() };
    let local = timestamp.to_zoned(tz.clone());
    if language == "de" {
        local.strftime("%d.%m.%Y, %H:%M").to_string()
    } else {
        local.strftime("%Y-%m-%d %H:%M").to_string()
    }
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

    #[test]
    fn short_date_shows_time_for_today() {
        let tz = TimeZone::get("Europe/Berlin").unwrap();
        let now: Timestamp = "2026-12-16T21:00:00Z".parse().unwrap();
        assert_eq!(short_date("2026-12-16T08:30:00Z", "de", now, &tz), "09:30");
        assert_eq!(short_date("2026-12-15T08:30:00Z", "de", now, &tz), "15.12.26");
        assert_eq!(short_date("2026-12-15T08:30:00Z", "en", now, &tz), "2026-12-15");
        assert_eq!(short_date("kaputt", "de", now, &tz), "");
    }

    #[test]
    fn long_date_and_addresses() {
        let tz = TimeZone::UTC;
        assert_eq!(long_date("2026-12-16T08:30:00Z", "de", &tz), "16.12.2026, 08:30");
        let list = vec![
            Address { name: Some("Ada".into()), email: "ada@example.org".into() },
            Address { name: None, email: "bob@example.org".into() },
        ];
        assert_eq!(address_list(Some(&list)), "Ada <ada@example.org>, bob@example.org");
        assert_eq!(address_list(None), "");
    }
}
