//! Keyboard shortcuts and the command palette.
//!
//! Every command is a GPUI action that the main window handles, and has an
//! entry in [`COMMANDS`]. The same entries fill the palette, the overview of
//! all shortcuts and the settings, where the user can change the shortcuts
//! (see [`crate::shortcut_settings`]).
//!
//! Shortcuts use a modifier or a key that types nothing, so they never get in
//! the way of typing. A text field that has a meaning of its own for a key,
//! such as Delete, comes first.

use gpui_kit::assets::IconName;
use gpui_kit::component::command::{CommandGroup, CommandItem};
use gpui_kit::{Action, App, KeyBinding, KeyBindingContextPredicate, SharedString, actions};

use crate::i18n::t;
use crate::shortcut_settings::ShortcutSettings;

actions!(
    kastell,
    [
        /// Opens the command palette.
        CommandPalette,
        /// Shows all shortcuts.
        ShowShortcuts,
        /// Closes what is on top: a dialog, the message being written, the
        /// open conversation, or the window.
        Close,
        Quit,
        NewMessage,
        /// Sends the message being written, or saves the open form.
        Submit,
        SaveDraft,
        Reply,
        ReplyAll,
        Forward,
        Archive,
        Delete,
        /// Brings back what was just deleted or snoozed.
        UndoDelete,
        /// Moves conversations to a folder chosen in a dialog.
        Move,
        /// Asks until when to snooze conversations.
        Snooze,
        /// Reports conversations as spam, or in the junk folder as no spam.
        Junk,
        MarkUnread,
        ToggleFlag,
        /// Copies the one-time code of the open conversation.
        CopyCode,
        /// Chooses every conversation of the list.
        SelectAll,
        /// Clears the choice of conversations.
        ClearSelection,
        NextConversation,
        PreviousConversation,
        Search,
        /// Searches mail, contacts, events and files.
        SearchEverywhere,
        Refresh,
        /// Prints what the window shows.
        Print,
        ShowMail,
        CheckForUpdates,
        ShowContacts,
        ShowCalendar,
        ShowFiles,
        OpenSettings,
        /// Shows or hides the names in the navigation bar.
        ToggleNavigation,
        NewContact,
        NewEvent,
        CalendarPrevious,
        CalendarNext,
        CalendarToday,
        CalendarDayView,
        CalendarWeekView,
        CalendarMonthView,
        CalendarYearView,
    ]
);

/// The key context of the main window, where the shortcuts apply.
pub const CONTEXT: &str = "MainWindow";

/// "cmd" on macOS, "ctrl" elsewhere.
const fn primary(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") { mac } else { other }
}

/// Where a command is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Mail,
    Write,
    Go,
    Create,
    Calendar,
    Window,
}

impl Group {
    pub const ALL: [Group; 6] = [Group::Mail, Group::Write, Group::Go, Group::Create, Group::Calendar, Group::Window];

    pub fn label(self, cx: &App) -> SharedString {
        t(
            cx,
            match self {
                Group::Mail => "nav-mail",
                Group::Write => "cmd-write",
                Group::Go => "cmd-go",
                Group::Create => "cmd-create",
                Group::Calendar => "nav-calendar",
                Group::Window => "cmd-window",
            },
        )
    }

    pub fn commands(self) -> impl Iterator<Item = &'static CommandInfo> {
        COMMANDS.iter().filter(move |command| command.group == self)
    }
}

/// A command the user can run, and give shortcuts to.
pub struct CommandInfo {
    /// What the settings file calls it. Never change one.
    pub id: &'static str,
    /// The translation key of its name.
    pub label: &'static str,
    pub group: Group,
    pub icon: IconName,
    /// More words the palette finds it by.
    keywords: &'static [&'static str],
    /// The shortcuts it has unless the user changes them. The first one is
    /// shown where there is room for one only.
    pub keys: &'static [&'static str],
    action: fn() -> Box<dyn Action>,
    /// Whether the palette offers it.
    in_palette: bool,
}

impl CommandInfo {
    pub fn name(&self, cx: &App) -> SharedString {
        t(cx, self.label)
    }

    pub fn action(&self) -> Box<dyn Action> {
        (self.action)()
    }

    /// Not something to look for in the palette.
    const fn only_by_key(mut self) -> Self {
        self.in_palette = false;
        self
    }
}

macro_rules! command {
    ($group:ident, $id:literal, $label:literal, $icon:ident, $action:ident, $keys:expr, $keywords:expr) => {
        CommandInfo {
            id: $id,
            label: $label,
            group: Group::$group,
            icon: IconName::$icon,
            keywords: &$keywords,
            keys: &$keys,
            action: || Box::new($action),
            in_palette: true,
        }
    };
}

/// Every command, in the order it is listed in.
pub static COMMANDS: &[CommandInfo] = &[
    command!(
        Mail,
        "new-message",
        "cmd-new-message",
        SquarePen,
        NewMessage,
        [primary("cmd-n", "ctrl-n")],
        ["compose", "write", "schreiben"]
    ),
    command!(Mail, "reply", "reader-reply", Reply, Reply, [primary("cmd-r", "ctrl-r")], ["answer", "antworten"]),
    command!(
        Mail,
        "reply-all",
        "reader-reply-all",
        ReplyAll,
        ReplyAll,
        [primary("cmd-shift-r", "ctrl-shift-r")],
        ["answer", "antworten"]
    ),
    command!(Mail, "forward", "reader-forward", Forward, Forward, [primary("cmd-l", "ctrl-l")], ["weiterleiten"]),
    command!(Mail, "archive", "action-archive", Archive, Archive, [primary("cmd-e", "ctrl-e")], ["archivieren"]),
    command!(
        Mail,
        "delete",
        "action-delete",
        Trash,
        Delete,
        ["delete", primary("cmd-backspace", "ctrl-delete")],
        ["löschen", "papierkorb", "trash"]
    ),
    command!(
        Mail,
        "undo-delete",
        "cmd-undo-delete",
        Undo2,
        UndoDelete,
        [primary("cmd-z", "ctrl-z")],
        ["rückgängig", "wiederherstellen", "undo", "restore"]
    ),
    command!(
        Mail,
        "move",
        "action-move",
        FolderInput,
        Move,
        [primary("cmd-shift-v", "ctrl-shift-v")],
        ["verschieben", "ordner", "folder"]
    ),
    command!(
        Mail,
        "snooze",
        "action-snooze",
        Clock,
        Snooze,
        [primary("cmd-shift-h", "ctrl-shift-h")],
        ["wiedervorlage", "erinnern", "später", "snooze", "remind", "later"]
    ),
    command!(
        Mail,
        "junk",
        "cmd-junk",
        ShieldAlert,
        Junk,
        [primary("cmd-shift-j", "ctrl-shift-j")],
        ["spam", "junk", "werbung"]
    ),
    command!(
        Mail,
        "mark-unread",
        "action-unread",
        MailOpen,
        MarkUnread,
        [primary("cmd-shift-u", "ctrl-shift-u")],
        ["ungelesen", "unread"]
    ),
    command!(
        Mail,
        "toggle-flag",
        "cmd-toggle-flag",
        Star,
        ToggleFlag,
        [primary("cmd-shift-l", "ctrl-shift-l")],
        ["stern", "star", "flag"]
    ),
    command!(
        Mail,
        "copy-code",
        "code-copy",
        Copy,
        CopyCode,
        [primary("cmd-shift-c", "ctrl-shift-c")],
        ["otp", "tan", "2fa", "code", "clipboard"]
    ),
    command!(
        Mail,
        "select-all",
        "selection-all",
        Check,
        SelectAll,
        [primary("cmd-a", "ctrl-a")],
        ["alle", "all", "auswählen", "select"]
    ),
    command!(Mail, "next", "cmd-next", ArrowDown, NextConversation, ["alt-down"], ["weiter", "next"]),
    command!(Mail, "previous", "cmd-previous", ArrowUp, PreviousConversation, ["alt-up"], ["zurück", "previous"]),
    command!(Mail, "search", "cmd-search", Search, Search, [primary("cmd-f", "ctrl-f")], ["suchen", "find"]),
    command!(Mail, "refresh", "cmd-refresh", Mail, Refresh, ["f5"], ["abrufen", "sync", "aktualisieren"]),
    command!(
        Write,
        "submit",
        "cmd-submit",
        Send,
        Submit,
        [primary("cmd-enter", "ctrl-enter")],
        ["senden", "speichern", "send", "save"]
    ),
    command!(
        Write,
        "save-draft",
        "cmd-save-draft",
        Save,
        SaveDraft,
        [primary("cmd-s", "ctrl-s")],
        ["entwurf", "speichern", "draft", "save"]
    ),
    command!(
        Go,
        "search-everywhere",
        "everywhere-title",
        Search,
        SearchEverywhere,
        [primary("cmd-shift-f", "ctrl-shift-f")],
        ["suchen", "global", "find"]
    ),
    command!(Go, "show-mail", "nav-mail", Mail, ShowMail, [primary("cmd-1", "ctrl-1")], ["posteingang", "inbox"]),
    command!(
        Go,
        "show-contacts",
        "nav-contacts",
        Users,
        ShowContacts,
        [primary("cmd-2", "ctrl-2")],
        ["adressbuch", "address"]
    ),
    command!(
        Go,
        "show-calendar",
        "nav-calendar",
        Calendar,
        ShowCalendar,
        [primary("cmd-3", "ctrl-3")],
        ["termine", "events"]
    ),
    command!(
        Go,
        "show-files",
        "nav-files",
        FolderOpen,
        ShowFiles,
        [primary("cmd-4", "ctrl-4")],
        ["dokumente", "documents", "ablage"]
    ),
    command!(
        Go,
        "print",
        "print",
        Printer,
        Print,
        [primary("cmd-p", "ctrl-p")],
        ["drucken", "print", "pdf", "papier", "paper"]
    ),
    command!(
        Go,
        "settings",
        "cmd-settings",
        Settings,
        OpenSettings,
        [primary("cmd-,", "ctrl-,")],
        ["einstellungen", "preferences"]
    ),
    command!(
        Go,
        "toggle-navigation",
        "cmd-toggle-navigation",
        PanelLeftOpen,
        ToggleNavigation,
        [],
        ["menü", "leiste", "menu", "sidebar"]
    ),
    command!(Go, "check-updates", "about-check", Info, CheckForUpdates, [], ["update", "version", "aktualisieren"]),
    command!(Create, "new-contact", "contacts-new-title", UserPlus, NewContact, [], ["kontakt", "contact"]),
    command!(Create, "new-event", "calendar-new-title", Plus, NewEvent, [], ["termin", "event"]),
    command!(
        Calendar,
        "calendar-day",
        "cmd-calendar-day",
        Calendar,
        CalendarDayView,
        [primary("cmd-alt-1", "alt-1")],
        ["tag", "day"]
    ),
    command!(
        Calendar,
        "calendar-week",
        "cmd-calendar-week",
        Calendar,
        CalendarWeekView,
        [primary("cmd-alt-2", "alt-2")],
        ["woche", "week"]
    ),
    command!(
        Calendar,
        "calendar-month",
        "cmd-calendar-month",
        Calendar,
        CalendarMonthView,
        [primary("cmd-alt-3", "alt-3")],
        ["monat", "month"]
    ),
    command!(
        Calendar,
        "calendar-year",
        "cmd-calendar-year",
        Calendar,
        CalendarYearView,
        [primary("cmd-alt-4", "alt-4")],
        ["jahr", "year"]
    ),
    command!(
        Calendar,
        "calendar-today",
        "cmd-calendar-today",
        Calendar,
        CalendarToday,
        [primary("cmd-t", "ctrl-t")],
        ["heute", "today"]
    ),
    // Paging keys type nothing, so the calendar can use them bare.
    command!(
        Calendar,
        "calendar-previous",
        "cmd-calendar-prev",
        ChevronLeft,
        CalendarPrevious,
        ["pageup"],
        ["zurück", "back"]
    ),
    command!(
        Calendar,
        "calendar-next",
        "cmd-calendar-next",
        ChevronRight,
        CalendarNext,
        ["pagedown"],
        ["vor", "forward"]
    ),
    command!(
        Window,
        "palette",
        "cmd-palette",
        Command,
        CommandPalette,
        [primary("cmd-k", "ctrl-k"), primary("cmd-shift-p", "ctrl-shift-p")],
        []
    )
    .only_by_key(),
    command!(
        Window,
        "shortcuts",
        "shortcuts-title",
        Keyboard,
        ShowShortcuts,
        ["f1"],
        ["hotkeys", "tasten", "keyboard", "hilfe", "help"]
    ),
    // From the palette it would have nothing to close but the palette.
    command!(Window, "close", "cmd-close", Close, Close, [primary("cmd-w", "ctrl-w")], []).only_by_key(),
    command!(Window, "quit", "cmd-quit", LogOut, Quit, [primary("cmd-q", "ctrl-q")], ["beenden", "exit", "schließen"]),
];

/// The command with this id.
pub fn find(id: &str) -> Option<&'static CommandInfo> {
    COMMANDS.iter().find(|command| command.id == id)
}

/// Registers the shortcuts. Call once at start.
pub fn bind_keys(cx: &mut App) {
    crate::rich_text::bind_keys(cx);
    // Escape types nothing; text fields and dialogs handle it first.
    cx.bind_keys([KeyBinding::new("escape", ClearSelection, Some(CONTEXT))]);
    cx.bind_keys(bindings(cx));
}

/// Registers the shortcuts again after the user changed them. Those of text
/// fields, menus and dialogs stay.
pub fn rebind_keys(cx: &mut App) {
    let others: Vec<KeyBinding> = {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let is_command =
            |binding: &KeyBinding| COMMANDS.iter().any(|command| command.action().partial_eq(binding.action()));
        keymap.bindings().filter(|binding| !is_command(binding)).cloned().collect()
    };
    cx.clear_key_bindings();
    cx.bind_keys(others);
    cx.bind_keys(bindings(cx));
}

/// The shortcuts of all commands.
fn bindings(cx: &App) -> Vec<KeyBinding> {
    let settings = crate::settings_file::get::<ShortcutSettings>(cx);
    COMMANDS
        .iter()
        .flat_map(|command| {
            // Where one is shown, it is the one bound last.
            settings.keys(command).into_iter().rev().filter_map(|keys| binding(&keys, command.action(), cx))
        })
        .collect()
}

/// The binding of `keys` in the main window; `None` if they make no sense,
/// which only a settings file changed by hand can bring about.
pub fn binding(keys: &str, action: Box<dyn Action>, cx: &App) -> Option<KeyBinding> {
    let context = KeyBindingContextPredicate::parse(CONTEXT).ok()?;
    match KeyBinding::load(keys, action, Some(context.into()), false, None, cx) {
        Ok(binding) => Some(binding),
        Err(error) => {
            tracing::warn!(%error, keys, "not a shortcut");
            None
        }
    }
}

/// The palette's entries, grouped as the app is.
pub fn palette_groups(cx: &App) -> Vec<CommandGroup> {
    Group::ALL
        .into_iter()
        .map(|group| {
            let items = group.commands().filter(|command| command.in_palette).map(|command| {
                CommandItem::new()
                    .label(command.name(cx))
                    .icon(command.icon)
                    .action(command.action())
                    .keywords(command.keywords.iter().copied())
            });
            CommandGroup::new().label(group.label(cx)).items(items)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn commands_have_ids_and_shortcuts_of_their_own() {
        let ids: BTreeSet<&str> = COMMANDS.iter().map(|command| command.id).collect();
        assert_eq!(ids.len(), COMMANDS.len());
        let all: Vec<&str> = COMMANDS.iter().flat_map(|command| command.keys).copied().collect();
        let keys: BTreeSet<&str> = all.iter().copied().collect();
        assert_eq!(keys.len(), all.len(), "a default shortcut is taken twice: {all:?}");
        assert!(!keys.contains("escape"), "closes dialogs");
    }
}
