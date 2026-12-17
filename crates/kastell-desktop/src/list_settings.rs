//! How the message list looks: density, quick filter and grouping. The
//! choice holds for every mailbox and is kept next to the database.

use std::path::PathBuf;

use gpui_kit::{App, Global};
use kastell_core::list_view::{ListOptions, QuickFilter};

/// How much each row of the message list shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Density {
    /// Sender, date and subject; no avatar, no preview.
    Compact,
    /// Avatar, sender, subject and one line of preview.
    #[default]
    Medium,
    /// Like medium, with two lines of preview.
    Informative,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Medium, Density::Informative];

    pub fn as_str(self) -> &'static str {
        match self {
            Density::Compact => "compact",
            Density::Medium => "medium",
            Density::Informative => "informative",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.as_str() == value.trim())
    }
}

/// The user's list choices, and where they are saved. Tests run without a
/// file, so their choice lasts only as long as the app.
#[derive(Debug, Clone, Default)]
pub struct ListSettings {
    pub density: Density,
    pub options: ListOptions,
    pub path: Option<PathBuf>,
}

impl Global for ListSettings {}

impl ListSettings {
    /// Reads the saved choices; missing or unknown lines keep the defaults.
    pub fn load(path: PathBuf) -> Self {
        let mut settings = std::fs::read_to_string(&path).map(|text| Self::parse(&text)).unwrap_or_default();
        settings.path = Some(path);
        settings
    }

    /// The file next to the database that keeps the choices.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("message-list")
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "density" => settings.density = Density::parse(value).unwrap_or_default(),
                "filter" => settings.options.filter = QuickFilter::parse(value).unwrap_or_default(),
                "grouped" => settings.options.grouped = value.trim() != "false",
                _ => {}
            }
        }
        settings
    }

    pub fn to_text(&self) -> String {
        format!(
            "density={}\nfilter={}\ngrouped={}\n",
            self.density.as_str(),
            self.options.filter.as_str(),
            self.options.grouped
        )
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.to_text()) {
            tracing::warn!(%error, "could not save the message list settings");
        }
    }
}

/// The current list choices.
pub fn list_settings(cx: &App) -> ListSettings {
    cx.try_global::<ListSettings>().cloned().unwrap_or_default()
}

/// Changes the list choices and remembers them.
pub fn update_list_settings(cx: &mut App, change: impl FnOnce(&mut ListSettings)) {
    let mut settings = list_settings(cx);
    change(&mut settings);
    settings.save();
    cx.set_global(settings);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_through_the_file_format() {
        let settings = ListSettings {
            density: Density::Compact,
            options: ListOptions { filter: QuickFilter::Flagged, grouped: false },
            path: None,
        };
        let read = ListSettings::parse(&settings.to_text());
        assert_eq!((read.density, read.options), (settings.density, settings.options));
    }

    #[test]
    fn unknown_or_missing_values_keep_the_defaults() {
        let read = ListSettings::parse("density=huge\nsomething=else\n");
        assert_eq!(read.density, Density::Medium);
        assert_eq!(read.options, ListOptions::default());
    }
}
