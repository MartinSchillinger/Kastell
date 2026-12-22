//! How the message list looks: density, quick filter, grouping and the
//! quick actions that show on a row under the mouse. The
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

/// A small button that takes the place of a row's time while the mouse is
/// over the row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Reply,
    ReplyAll,
    Read,
    Flag,
    Pin,
    Archive,
    Junk,
    Delete,
}

impl QuickAction {
    /// Every action, in the order the row shows them.
    pub const ALL: [QuickAction; 8] = [
        QuickAction::Reply,
        QuickAction::ReplyAll,
        QuickAction::Read,
        QuickAction::Flag,
        QuickAction::Pin,
        QuickAction::Archive,
        QuickAction::Junk,
        QuickAction::Delete,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            QuickAction::Reply => "reply",
            QuickAction::ReplyAll => "reply-all",
            QuickAction::Read => "read",
            QuickAction::Flag => "flag",
            QuickAction::Pin => "pin",
            QuickAction::Archive => "archive",
            QuickAction::Junk => "junk",
            QuickAction::Delete => "delete",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == value.trim())
    }

    /// The translation key of its name in the settings.
    pub fn label_key(self) -> &'static str {
        match self {
            QuickAction::Reply => "reader-reply",
            QuickAction::ReplyAll => "reader-reply-all",
            QuickAction::Read => "quick-action-read",
            QuickAction::Flag => "action-flag",
            QuickAction::Pin => "action-pin",
            QuickAction::Archive => "action-archive",
            QuickAction::Junk => "action-junk",
            QuickAction::Delete => "action-delete",
        }
    }
}

/// The chosen quick actions, always in the order of [`QuickAction::ALL`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickActions(Vec<QuickAction>);

impl Default for QuickActions {
    fn default() -> Self {
        Self(vec![QuickAction::Flag, QuickAction::Pin, QuickAction::Delete])
    }
}

impl QuickActions {
    pub fn new(actions: impl IntoIterator<Item = QuickAction>) -> Self {
        let chosen: Vec<QuickAction> = actions.into_iter().collect();
        Self(QuickAction::ALL.into_iter().filter(|a| chosen.contains(a)).collect())
    }

    pub fn contains(&self, action: QuickAction) -> bool {
        self.0.contains(&action)
    }

    pub fn iter(&self) -> impl Iterator<Item = QuickAction> + '_ {
        self.0.iter().copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Adds the action, or takes it away.
    pub fn toggle(&mut self, action: QuickAction) {
        let on = !self.contains(action);
        *self = Self::new(self.iter().filter(|a| *a != action).chain(on.then_some(action)));
    }

    pub(crate) fn parse(value: &str) -> Self {
        Self::new(value.split(',').filter_map(QuickAction::parse))
    }

    pub(crate) fn to_text(&self) -> String {
        self.iter().map(QuickAction::as_str).collect::<Vec<_>>().join(",")
    }
}

/// The user's list choices, and where they are saved. Tests run without a
/// file, so their choice lasts only as long as the app.
#[derive(Debug, Clone, Default)]
pub struct ListSettings {
    pub density: Density,
    pub options: ListOptions,
    pub quick_actions: QuickActions,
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
        let mut offered: Option<Vec<QuickAction>> = None;
        let mut chosen = false;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "density" => settings.density = Density::parse(value).unwrap_or_default(),
                "filter" => settings.options.filter = QuickFilter::parse(value).unwrap_or_default(),
                "grouped" => settings.options.grouped = value.trim() != "false",
                "quick_actions" => {
                    settings.quick_actions = QuickActions::parse(value);
                    chosen = true;
                }
                "quick_actions_offered" => {
                    offered = Some(value.split(',').filter_map(QuickAction::parse).collect());
                }
                _ => {}
            }
        }
        // A quick action that is new since the choice was saved shows like
        // on a first start, if it is one shown from the start.
        if chosen {
            let offered =
                offered.unwrap_or_else(|| QuickAction::ALL.into_iter().filter(|a| *a != QuickAction::Pin).collect());
            for action in QuickActions::default().iter().filter(|a| !offered.contains(a)) {
                if !settings.quick_actions.contains(action) {
                    settings.quick_actions.toggle(action);
                }
            }
        }
        settings
    }

    pub fn to_text(&self) -> String {
        format!(
            "density={}\nfilter={}\ngrouped={}\nquick_actions={}\nquick_actions_offered={}\n",
            self.density.as_str(),
            self.options.filter.as_str(),
            self.options.grouped,
            self.quick_actions.to_text(),
            QuickActions::new(QuickAction::ALL).to_text()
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
            quick_actions: QuickActions::new([QuickAction::Delete, QuickAction::ReplyAll]),
            path: None,
        };
        let read = ListSettings::parse(&settings.to_text());
        assert_eq!((read.density, read.options), (settings.density, settings.options));
        assert_eq!(read.quick_actions, settings.quick_actions);
        assert_eq!(read.quick_actions.iter().collect::<Vec<_>>(), [QuickAction::ReplyAll, QuickAction::Delete]);
    }

    #[test]
    fn quick_actions_can_be_chosen_and_all_turned_off() {
        let mut actions = QuickActions::default();
        assert_eq!(actions.iter().collect::<Vec<_>>(), [QuickAction::Flag, QuickAction::Pin, QuickAction::Delete]);
        actions.toggle(QuickAction::Reply);
        actions.toggle(QuickAction::Flag);
        assert_eq!(actions.iter().collect::<Vec<_>>(), [QuickAction::Reply, QuickAction::Pin, QuickAction::Delete]);
        actions.toggle(QuickAction::Reply);
        actions.toggle(QuickAction::Pin);
        actions.toggle(QuickAction::Delete);
        assert!(actions.is_empty());
        let settings = ListSettings { quick_actions: actions, ..Default::default() };
        assert!(ListSettings::parse(&settings.to_text()).quick_actions.is_empty());
    }

    #[test]
    fn unknown_or_missing_values_keep_the_defaults() {
        let read = ListSettings::parse("density=huge\nsomething=else\n");
        assert_eq!(read.density, Density::Medium);
        assert_eq!(read.options, ListOptions::default());
        assert_eq!(read.quick_actions, QuickActions::default());
    }

    #[test]
    fn a_new_default_quick_action_shows_once_for_saved_choices() {
        // Saved before pinning came: the pin is added to the choice.
        let old = ListSettings::parse("quick_actions=flag,delete\n");
        assert_eq!(
            old.quick_actions.iter().collect::<Vec<_>>(),
            [QuickAction::Flag, QuickAction::Pin, QuickAction::Delete]
        );
        // Turned off later: it stays off.
        let mut settings = old;
        settings.quick_actions.toggle(QuickAction::Pin);
        let read = ListSettings::parse(&settings.to_text());
        assert_eq!(read.quick_actions.iter().collect::<Vec<_>>(), [QuickAction::Flag, QuickAction::Delete]);
    }
}
