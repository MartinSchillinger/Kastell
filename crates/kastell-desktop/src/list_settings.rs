//! How the message list looks: density, quick filter, grouping and the
//! quick actions that show on a row under the mouse. The
//! choice holds for every mailbox.

use gpui_kit::{App, Global};
use kastell_core::list_view::{ListOptions, QuickFilter};

use crate::settings_file::{self, Section, Setting};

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

    /// The actions saved under `key`; unknown ones are left out.
    pub(crate) fn read(section: &Section, key: &str) -> Option<Self> {
        Some(Self::new(section.list(key)?.into_iter().filter_map(QuickAction::parse)))
    }

    pub(crate) fn write(&self, section: &mut Section, key: &str) {
        section.set(key, self.iter().map(QuickAction::as_str).collect::<Vec<_>>());
    }
}

/// The user's list choices.
#[derive(Debug, Clone, Default)]
pub struct ListSettings {
    pub density: Density,
    pub options: ListOptions,
    pub quick_actions: QuickActions,
}

impl Global for ListSettings {}

impl Setting for ListSettings {
    const SECTION: &'static str = "message_list";

    fn read(section: &Section) -> Self {
        let mut settings =
            Self { density: section.text("density").and_then(Density::parse).unwrap_or_default(), ..Self::default() };
        settings.options.filter = section.text("filter").and_then(QuickFilter::parse).unwrap_or_default();
        settings.options.grouped = section.flag("grouped").unwrap_or(true);
        // A quick action that is new since the choice was saved shows like
        // on a first start, if it is one shown from the start.
        if let Some(chosen) = QuickActions::read(section, "quick_actions") {
            settings.quick_actions = chosen;
            let offered = QuickActions::read(section, "quick_actions_offered")
                .unwrap_or_else(|| QuickActions::new(QuickAction::ALL.into_iter().filter(|a| *a != QuickAction::Pin)));
            for action in QuickActions::default().iter().filter(|a| !offered.contains(*a)) {
                if !settings.quick_actions.contains(action) {
                    settings.quick_actions.toggle(action);
                }
            }
        }
        settings
    }

    fn write(&self, section: &mut Section) {
        section.set("density", self.density.as_str());
        section.set("filter", self.options.filter.as_str());
        section.set("grouped", self.options.grouped);
        self.quick_actions.write(section, "quick_actions");
        QuickActions::new(QuickAction::ALL).write(section, "quick_actions_offered");
    }
}

/// The current list choices.
pub fn list_settings(cx: &App) -> ListSettings {
    settings_file::get(cx)
}

/// Changes the list choices and remembers them. Returns whether they are
/// saved.
pub fn update_list_settings(cx: &mut App, change: impl FnOnce(&mut ListSettings)) -> bool {
    settings_file::update(cx, change)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> ListSettings {
        ListSettings::read(&Section::from_lines(text))
    }

    fn saved(settings: &ListSettings) -> ListSettings {
        let mut section = Section::default();
        settings.write(&mut section);
        ListSettings::read(&section)
    }

    #[test]
    fn settings_survive_a_restart() {
        let settings = ListSettings {
            density: Density::Compact,
            options: ListOptions { filter: QuickFilter::Flagged, grouped: false },
            quick_actions: QuickActions::new([QuickAction::Delete, QuickAction::ReplyAll]),
        };
        let read = saved(&settings);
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
        assert!(saved(&settings).quick_actions.is_empty());
    }

    #[test]
    fn unknown_or_missing_values_keep_the_defaults() {
        let read = read("density=huge\nsomething=else\n");
        assert_eq!(read.density, Density::Medium);
        assert_eq!(read.options, ListOptions::default());
        assert_eq!(read.quick_actions, QuickActions::default());
    }

    #[test]
    fn a_new_default_quick_action_shows_once_for_saved_choices() {
        // Saved before pinning came: the pin is added to the choice.
        let old = read("quick_actions=flag,delete\n");
        assert_eq!(
            old.quick_actions.iter().collect::<Vec<_>>(),
            [QuickAction::Flag, QuickAction::Pin, QuickAction::Delete]
        );
        // Turned off later: it stays off.
        let mut settings = old;
        settings.quick_actions.toggle(QuickAction::Pin);
        let read = saved(&settings);
        assert_eq!(read.quick_actions.iter().collect::<Vec<_>>(), [QuickAction::Flag, QuickAction::Delete]);
    }
}
