//! Keyboard shortcuts and the command palette.
//!
//! Every command is a GPUI action that the main window handles. The same
//! actions fill the palette, which shows each one's shortcut. Shortcuts
//! always use a modifier, so they never get in the way of typing.

use gpui_kit::assets::IconName;
use gpui_kit::component::command::{CommandGroup, CommandItem};
use gpui_kit::{Action, App, KeyBinding, actions};

use crate::i18n::t;

actions!(
    kastell,
    [
        /// Opens the command palette.
        CommandPalette,
        NewMessage,
        Reply,
        ReplyAll,
        Forward,
        Archive,
        Delete,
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

/// Registers the shortcuts. Call once at start.
pub fn bind_keys(cx: &mut App) {
    crate::rich_text::bind_keys(cx);
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(primary("cmd-shift-p", "ctrl-shift-p"), CommandPalette, context),
        KeyBinding::new(primary("cmd-k", "ctrl-k"), CommandPalette, context),
        KeyBinding::new(primary("cmd-n", "ctrl-n"), NewMessage, context),
        KeyBinding::new(primary("cmd-r", "ctrl-r"), Reply, context),
        KeyBinding::new(primary("cmd-shift-r", "ctrl-shift-r"), ReplyAll, context),
        KeyBinding::new(primary("cmd-l", "ctrl-l"), Forward, context),
        KeyBinding::new(primary("cmd-e", "ctrl-e"), Archive, context),
        KeyBinding::new(primary("cmd-backspace", "ctrl-delete"), Delete, context),
        KeyBinding::new(primary("cmd-shift-u", "ctrl-shift-u"), MarkUnread, context),
        KeyBinding::new(primary("cmd-shift-l", "ctrl-shift-l"), ToggleFlag, context),
        KeyBinding::new(primary("cmd-shift-c", "ctrl-shift-c"), CopyCode, context),
        KeyBinding::new(primary("cmd-a", "ctrl-a"), SelectAll, context),
        // Escape types nothing; text fields and dialogs handle it first.
        KeyBinding::new("escape", ClearSelection, context),
        KeyBinding::new("alt-down", NextConversation, context),
        KeyBinding::new("alt-up", PreviousConversation, context),
        KeyBinding::new(primary("cmd-f", "ctrl-f"), Search, context),
        KeyBinding::new(primary("cmd-shift-f", "ctrl-shift-f"), SearchEverywhere, context),
        KeyBinding::new("f5", Refresh, context),
        KeyBinding::new(primary("cmd-1", "ctrl-1"), ShowMail, context),
        KeyBinding::new(primary("cmd-2", "ctrl-2"), ShowContacts, context),
        KeyBinding::new(primary("cmd-3", "ctrl-3"), ShowCalendar, context),
        KeyBinding::new(primary("cmd-4", "ctrl-4"), ShowFiles, context),
        KeyBinding::new(primary("cmd-,", "ctrl-,"), OpenSettings, context),
        // Paging keys type nothing, so the calendar can use them bare.
        KeyBinding::new("pageup", CalendarPrevious, context),
        KeyBinding::new("pagedown", CalendarNext, context),
        KeyBinding::new(primary("cmd-t", "ctrl-t"), CalendarToday, context),
        KeyBinding::new(primary("cmd-alt-1", "alt-1"), CalendarDayView, context),
        KeyBinding::new(primary("cmd-alt-2", "alt-2"), CalendarWeekView, context),
        KeyBinding::new(primary("cmd-alt-3", "alt-3"), CalendarMonthView, context),
        KeyBinding::new(primary("cmd-alt-4", "alt-4"), CalendarYearView, context),
    ]);
}

fn item(label_key: &str, icon: IconName, action: impl Action, keywords: &[&'static str], cx: &App) -> CommandItem {
    CommandItem::new().label(t(cx, label_key)).icon(icon).action(Box::new(action)).keywords(keywords.iter().copied())
}

/// The palette's entries, grouped as the app is.
pub fn palette_groups(cx: &App) -> Vec<CommandGroup> {
    vec![
        CommandGroup::new().label(t(cx, "nav-mail")).items([
            item("cmd-new-message", IconName::SquarePen, NewMessage, &["compose", "write", "schreiben"], cx),
            item("reader-reply", IconName::Reply, Reply, &["answer", "antworten"], cx),
            item("reader-reply-all", IconName::ReplyAll, ReplyAll, &["answer", "antworten"], cx),
            item("reader-forward", IconName::Forward, Forward, &["weiterleiten"], cx),
            item("action-archive", IconName::Archive, Archive, &["archivieren"], cx),
            item("action-delete", IconName::Trash, Delete, &["löschen", "papierkorb", "trash"], cx),
            item("action-unread", IconName::MailOpen, MarkUnread, &["ungelesen", "unread"], cx),
            item("cmd-toggle-flag", IconName::Star, ToggleFlag, &["stern", "star", "flag"], cx),
            item("code-copy", IconName::Copy, CopyCode, &["otp", "tan", "2fa", "code", "clipboard"], cx),
            item("selection-all", IconName::Check, SelectAll, &["alle", "all", "auswählen", "select"], cx),
            item("cmd-next", IconName::ArrowDown, NextConversation, &["weiter", "next"], cx),
            item("cmd-previous", IconName::ArrowUp, PreviousConversation, &["zurück", "previous"], cx),
            item("cmd-search", IconName::Search, Search, &["suchen", "find"], cx),
            item("cmd-refresh", IconName::Mail, Refresh, &["abrufen", "sync", "aktualisieren"], cx),
        ]),
        CommandGroup::new().label(t(cx, "cmd-go")).items([
            item("everywhere-title", IconName::Search, SearchEverywhere, &["suchen", "global", "find"], cx),
            item("nav-mail", IconName::Mail, ShowMail, &["posteingang", "inbox"], cx),
            item("nav-contacts", IconName::Users, ShowContacts, &["adressbuch", "address"], cx),
            item("nav-calendar", IconName::Calendar, ShowCalendar, &["termine", "events"], cx),
            item("nav-files", IconName::FolderOpen, ShowFiles, &["dokumente", "documents", "ablage"], cx),
            item("cmd-settings", IconName::Settings, OpenSettings, &["einstellungen", "preferences"], cx),
            item(
                "cmd-toggle-navigation",
                IconName::PanelLeftOpen,
                ToggleNavigation,
                &["menü", "leiste", "menu", "sidebar"],
                cx,
            ),
            item("about-check", IconName::Info, CheckForUpdates, &["update", "version", "aktualisieren"], cx),
        ]),
        CommandGroup::new().label(t(cx, "cmd-create")).items([
            item("contacts-new-title", IconName::UserPlus, NewContact, &["kontakt", "contact"], cx),
            item("calendar-new-title", IconName::Plus, NewEvent, &["termin", "event"], cx),
        ]),
        CommandGroup::new().label(t(cx, "nav-calendar")).items([
            item("cmd-calendar-day", IconName::Calendar, CalendarDayView, &["tag", "day"], cx),
            item("cmd-calendar-week", IconName::Calendar, CalendarWeekView, &["woche", "week"], cx),
            item("cmd-calendar-month", IconName::Calendar, CalendarMonthView, &["monat", "month"], cx),
            item("cmd-calendar-year", IconName::Calendar, CalendarYearView, &["jahr", "year"], cx),
            item("cmd-calendar-today", IconName::Calendar, CalendarToday, &["heute", "today"], cx),
            item("cmd-calendar-prev", IconName::ChevronLeft, CalendarPrevious, &["zurück", "back"], cx),
            item("cmd-calendar-next", IconName::ChevronRight, CalendarNext, &["vor", "forward"], cx),
        ]),
    ]
}
