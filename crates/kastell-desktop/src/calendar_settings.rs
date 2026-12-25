//! How the calendar looks: the view (day, week, month or year) the user
//! chose last, and whether the event dialog takes the colour of its
//! calendar.

use gpui_kit::{App, Global};

use crate::calendar_period::CalendarMode;
use crate::settings_file::{self, Section, Setting};

/// The user's calendar choices.
#[derive(Debug, Clone, Default)]
pub struct CalendarSettings {
    pub mode: CalendarMode,
    /// The event dialog in the colour of the event's calendar.
    pub tinted_editor: bool,
}

impl Global for CalendarSettings {}

impl Setting for CalendarSettings {
    const SECTION: &'static str = "calendar";

    fn read(section: &Section) -> Self {
        Self {
            mode: section.text("mode").and_then(CalendarMode::parse).unwrap_or_default(),
            tinted_editor: section.flag("tinted_editor").unwrap_or_default(),
        }
    }

    fn write(&self, section: &mut Section) {
        section.set("mode", self.mode.as_str());
        section.set("tinted_editor", self.tinted_editor);
    }
}

/// The current calendar choices.
pub fn calendar_settings(cx: &App) -> CalendarSettings {
    settings_file::get(cx)
}

/// Changes the calendar choices and remembers them. Returns whether they are
/// saved.
pub fn update_calendar_settings(cx: &mut App, change: impl FnOnce(&mut CalendarSettings)) -> bool {
    settings_file::update(cx, change)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_missing_values_keep_the_defaults() {
        let read = |text: &str| CalendarSettings::read(&Section::from_lines(text));
        assert!(!read("mode=day\n").tinted_editor, "plain dialogs by default");
        assert_eq!(read("mode=century\n").mode, CalendarMode::Week);
        assert_eq!(read("").mode, CalendarMode::Week);
    }
}
