//! Display helpers for dates and addresses.

use jiff::{Timestamp, tz::TimeZone};
use kastell_core::model::Address;

/// A short date for the message list: the time for today, else the date.
pub fn short_date(received_at: &str, language: &str, now: Timestamp, tz: &TimeZone) -> String {
    let Ok(timestamp) = received_at.parse::<Timestamp>() else { return String::new() };
    let local = timestamp.to_zoned_datetime(tz.clone());
    let today = now.to_zoned_datetime(tz.clone());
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
    let local = timestamp.to_zoned_datetime(tz.clone());
    if language == "de" {
        local.strftime("%d.%m.%Y, %H:%M").to_string()
    } else {
        local.strftime("%Y-%m-%d %H:%M").to_string()
    }
}

/// A date and time to the second with its offset, for the details of a
/// message.
pub fn full_date(date: &str, language: &str, tz: &TimeZone) -> String {
    let Ok(timestamp) = date.parse::<Timestamp>() else { return date.to_owned() };
    let local = timestamp.to_zoned_datetime(tz.clone());
    if language == "de" {
        local.strftime("%d.%m.%Y, %H:%M:%S (UTC%:z)").to_string()
    } else {
        local.strftime("%Y-%m-%d %H:%M:%S (UTC%:z)").to_string()
    }
}

/// A file size such as "4,2 MB" (German) or "4.2 MB" (English), in powers of
/// 1000 like the file managers of all three platforms but Windows.
pub fn file_size(bytes: u64, language: &str) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1000.;
    let mut unit = 0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    let text = if value < 10. { format!("{value:.1}") } else { format!("{value:.0}") };
    let text = if language == "de" { text.replace('.', ",") } else { text };
    format!("{text} {}", UNITS[unit])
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
    fn file_sizes() {
        assert_eq!(file_size(512, "de"), "512 B");
        assert_eq!(file_size(4_404_019, "de"), "4,4 MB");
        assert_eq!(file_size(4_404_019, "en"), "4.4 MB");
        assert_eq!(file_size(18_600_000, "de"), "19 MB");
        assert_eq!(file_size(999_999, "en"), "1.0 MB");
        assert_eq!(file_size(1_000, "en"), "1.0 KB");
    }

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

    #[test]
    fn full_dates_show_seconds_and_offset() {
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        assert_eq!(full_date("2026-12-16T08:30:05Z", "de", &berlin), "16.12.2026, 09:30:05 (UTC+01:00)");
        assert_eq!(full_date("2026-07-01T08:30:05+02:00", "en", &TimeZone::UTC), "2026-07-01 06:30:05 (UTC+00:00)");
        assert_eq!(full_date("gestern", "de", &berlin), "gestern");
    }
}
