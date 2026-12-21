//! How the calendar looks: the view (day, week, month or year) the user
//! chose last, and whether the event dialog takes the colour of its
//! calendar. Kept next to the database, like the message list settings.

use std::path::PathBuf;

use gpui_kit::{App, Global};

use crate::calendar_period::CalendarMode;

/// The user's calendar choices, and where they are saved. Tests run
/// without a file, so their choice lasts only as long as the app.
#[derive(Debug, Clone, Default)]
pub struct CalendarSettings {
    pub mode: CalendarMode,
    /// The event dialog in the colour of the event's calendar.
    pub tinted_editor: bool,
    pub path: Option<PathBuf>,
}

impl Global for CalendarSettings {}

impl CalendarSettings {
    /// Reads the saved choices; missing or unknown lines keep the defaults.
    pub fn load(path: PathBuf) -> Self {
        let mut settings = std::fs::read_to_string(&path).map(|text| Self::parse(&text)).unwrap_or_default();
        settings.path = Some(path);
        settings
    }

    /// The file next to the database that keeps the choices.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("calendar")
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "mode" => settings.mode = CalendarMode::parse(value).unwrap_or_default(),
                "tinted_editor" => settings.tinted_editor = value.trim() == "true",
                _ => {}
            }
        }
        settings
    }

    pub fn to_text(&self) -> String {
        format!("mode={}\ntinted_editor={}\n", self.mode.as_str(), self.tinted_editor)
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.to_text()) {
            tracing::warn!(%error, "could not save the calendar settings");
        }
    }
}

/// The current calendar choices.
pub fn calendar_settings(cx: &App) -> CalendarSettings {
    cx.try_global::<CalendarSettings>().cloned().unwrap_or_default()
}

/// Changes the calendar choices and remembers them.
pub fn update_calendar_settings(cx: &mut App, change: impl FnOnce(&mut CalendarSettings)) {
    let mut settings = calendar_settings(cx);
    change(&mut settings);
    settings.save();
    cx.set_global(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_the_file_format() {
        let settings = CalendarSettings { mode: CalendarMode::Month, tinted_editor: true, path: None };
        let parsed = CalendarSettings::parse(&settings.to_text());
        assert_eq!(parsed.mode, CalendarMode::Month);
        assert!(parsed.tinted_editor);
        assert!(!CalendarSettings::parse("mode=day\n").tinted_editor, "plain dialogs by default");
        assert_eq!(CalendarSettings::parse("mode=century\n").mode, CalendarMode::Week);
        assert_eq!(CalendarSettings::parse("").mode, CalendarMode::Week);
    }
}
