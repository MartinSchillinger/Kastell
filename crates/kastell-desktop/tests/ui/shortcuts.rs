//! The keyboard shortcuts: closing, sending, saving, deleting and undoing by
//! key, and the page that changes them.

use kastell_desktop::commands::{self, CommandInfo};
use kastell_desktop::main_window::{Section, SettingsPage, Unsaved};
use kastell_desktop::settings_file::SettingsFile;
use kastell_desktop::shortcut_settings::{ShortcutSettings, ShortcutsView};

use super::compose::{hold_core, is_editing, write_offline};
use super::contacts::offline_contacts;
use super::deleting::{notice, open_folder, open_inbox, shown as shown_mail, toasts, wait_for_notice};
use super::microsoft::{INBOX, TRASH, microsoft};
use super::*;

/// "cmd" on macOS, "ctrl" elsewhere.
pub fn primary(key: &str) -> String {
    format!("{}-{key}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" })
}

/// Presses a key, with everything it brings about done.
pub fn press(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(keys, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

pub fn click(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(gpui_kit::SharedString::from(id.to_owned()), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

pub fn type_text(cx: &mut TestAppContext, window: WindowHandle<Root>, text: &str) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input(text, cx);
    })
    .unwrap();
}

/// The label of an element, if it is there.
pub fn label(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) -> Option<String> {
    let id = gpui_kit::SharedString::from(id.to_owned());
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|element| element.label().unwrap_or_default().to_owned())
    })
    .unwrap()
}

pub fn is_shown(cx: &mut TestAppContext, window: WindowHandle<Root>, id: &str) -> bool {
    label(cx, window, id).is_some()
}

pub fn section(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Section {
    cx.update(|cx| main.read(cx).section())
}

fn question(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Option<Unsaved> {
    cx.update(|cx| main.read(cx).leave_question())
}

/// Whether Kastell is about to quit. The tests see it only while there is
/// work to wait for.
fn is_quitting(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| kastell_desktop::closing::is_finishing(cx))
}

fn command(id: &str) -> &'static CommandInfo {
    commands::find(id).unwrap()
}

/// Ctrl+W closes one thing after the other, the topmost first, and in the
/// end the window.
#[gpui_kit::test]
fn closes_the_topmost_thing(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) = microsoft(&["first", "second"]);
    let (window, main) = open_inbox(cx, &state, &account, 2);
    press(cx, window, "alt-down");
    let is_open = |cx: &mut TestAppContext| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some());
    wait_until(cx, is_open);
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_settings(SettingsPage::Appearance, window, cx));
    })
    .unwrap();
    press(cx, window, "f1");
    assert!(is_shown(cx, window, "shortcuts-dialog"));
    press(cx, window, &primary("k"));
    assert!(is_shown(cx, window, "command-palette"));

    press(cx, window, &primary("w"));
    assert!(!is_shown(cx, window, "command-palette"));
    assert!(is_shown(cx, window, "shortcuts-dialog"), "one thing at a time");
    press(cx, window, &primary("w"));
    assert!(!is_shown(cx, window, "shortcuts-dialog"));
    press(cx, window, &primary("w"));
    assert_eq!(cx.update(|cx| main.read(cx).settings_page()), None);
    assert!(is_open(cx));
    press(cx, window, &primary("w"));
    assert!(!is_open(cx), "the conversation closes");
    press(cx, window, &primary("w"));
    assert!(cx.update(|cx| cx.windows().is_empty()), "nothing is left but the window");
}

/// With a tray icon the window asks as its close button does.
#[gpui_kit::test]
fn closing_the_window_by_key_asks_about_the_tray(cx: &mut TestAppContext) {
    let (window, _main) = open_main_window(cx);
    cx.update(|cx| cx.set_global(kastell_desktop::closing::RunsInTray));
    press(cx, window, &primary("w"));
    assert!(is_shown(cx, window, "close-dialog"));
    press(cx, window, &primary("w"));
    assert!(!is_shown(cx, window, "close-dialog"), "the key closes the question, not the window");
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
}

/// What was written stays until the user says what to do with it.
#[gpui_kit::test]
fn closing_a_message_asks_first(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    press(cx, window, &primary("w"));
    assert_eq!(question(&main, cx), Some(Unsaved::Draft));
    assert_eq!(label(cx, window, "leave-dialog").as_deref(), Some("Entwurf behalten?"));

    // Escape and the key itself go back to writing.
    press(cx, window, "escape");
    assert_eq!(question(&main, cx), None);
    press(cx, window, &primary("w"));
    press(cx, window, &primary("w"));
    assert_eq!(question(&main, cx), None);
    type_text(cx, window, " neu");
    let subject = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).subject);
    assert_eq!(subject, "Angebot neu", "the field has the focus again");

    // Enter takes what loses nothing.
    press(cx, window, &primary("w"));
    press(cx, window, "enter");
    assert!(cx.update(|cx| main.read(cx).compose_view().is_none()));
    wait_until(cx, |_| state.core.kept_drafts().unwrap().iter().any(|kept| kept.draft.subject == "Angebot neu"));
}

#[gpui_kit::test]
fn a_message_can_be_discarded_when_closing(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    press(cx, window, &primary("w"));
    click(cx, window, "leave-discard");
    assert!(cx.update(|cx| main.read(cx).compose_view().is_none()));
    wait_until(cx, |_| !state.core.drafts_busy());
    assert!(state.core.kept_drafts().unwrap().is_empty());
}

#[gpui_kit::test]
fn an_empty_message_closes_without_a_question(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "");
    press(cx, window, &primary("w"));
    assert!(cx.update(|cx| main.read(cx).compose_view().is_none()));
    assert_eq!(question(&main, cx), None);
    assert!(state.core.kept_drafts().unwrap().is_empty());
}

/// Writes a message over a database that keeps no drafts.
fn write_without_a_place(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, rusqlite::Connection, WindowHandle<Root>, Entity<MainWindow>) {
    let (dir, state, database) = super::window::breakable_state(&[offline_gmail_account()]);
    let (window, main) = open_main_window_with(cx, state);
    click(cx, window, "compose-button");
    wait_until(cx, |cx| is_editing(&main, cx));
    database.execute_batch("ALTER TABLE local_drafts RENAME TO elsewhere").unwrap();
    click(cx, window, "compose-subject");
    type_text(cx, window, "Angebot");
    (dir, database, window, main)
}

/// Ctrl+S says when a draft could not be saved, instead of "only on this
/// device", and that it was once it is.
#[gpui_kit::test]
fn a_draft_that_is_not_saved_is_reported(cx: &mut TestAppContext) {
    let (_dir, database, window, main) = write_without_a_place(cx);
    press(cx, window, &primary("s"));
    wait_until(cx, |cx| is_shown(cx, window, "compose-save-error"));
    assert!(label(cx, window, "compose-save-error").unwrap().starts_with("Der Entwurf konnte nicht gespeichert"));
    assert_eq!(label(cx, window, "compose-body-text-status"), None);

    database.execute_batch("ALTER TABLE elsewhere RENAME TO local_drafts").unwrap();
    press(cx, window, &primary("s"));
    let status = |cx: &mut TestAppContext| label(cx, window, "compose-body-text-status");
    wait_until(cx, |cx| status(cx).as_deref() == Some("Entwurf nur auf diesem Gerät gespeichert"));
    assert!(!is_shown(cx, window, "compose-save-error"));
    assert!(is_editing(&main, cx), "the message stays open");
}

/// "Keep draft" does not close a message it cannot keep.
#[gpui_kit::test]
fn a_message_that_cannot_be_kept_stays_open(cx: &mut TestAppContext) {
    let (_dir, _database, window, main) = write_without_a_place(cx);
    let before = toasts(cx, window);
    press(cx, window, &primary("w"));
    click(cx, window, "leave-keep");
    assert!(toasts(cx, window) > before);
    assert!(is_editing(&main, cx));
    let subject = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).subject);
    assert_eq!(subject, "Angebot");
}

/// Ctrl+Enter sends, from the message text as well, where Enter alone
/// begins a new line.
#[gpui_kit::test]
fn sends_by_key(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    click(cx, window, "compose-body");
    type_text(cx, window, "Hallo");
    press(cx, window, &primary("enter"));
    assert_eq!(label(cx, window, "compose-error").as_deref(), Some("Bitte gib mindestens einen Empfänger an."));
    let body = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).body);
    assert_eq!(body.trim_end(), "Hallo", "the key adds no line");
    assert!(!body.contains("Hallo\n\n"), "{body:?}");

    click(cx, window, "compose-to");
    type_text(cx, window, "ada@example.org");
    let _held = hold_core(&state);
    press(cx, window, &primary("enter"));
    let status = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).status().clone());
    assert_eq!(status, compose_view::Status::Sending);
}

/// Forms ask before they lose anything, wherever the user is by then.
#[gpui_kit::test]
fn forms_ask_before_losing_changes(cx: &mut TestAppContext) {
    let (state, _account) = offline_contacts();
    let (window, main) = open_main_window_with(cx, state.clone());
    press(cx, window, &primary("2"));
    cx.run_until_parked();
    let new_contact = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            let contacts = main.read(cx).contacts_view().unwrap().clone();
            contacts.update(cx, |view, cx| view.new_contact(window, cx));
        })
        .unwrap();
    };
    let is_open =
        |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).contacts_view().unwrap().read(cx).editor().is_some());

    new_contact(cx);
    press(cx, window, &primary("w"));
    assert!(!is_open(cx), "an empty form closes at once");

    new_contact(cx);
    click(cx, window, "contact-email-0");
    type_text(cx, window, "eve@example.org");
    press(cx, window, &primary("w"));
    assert_eq!(question(&main, cx), Some(Unsaved::Contact));
    press(cx, window, "enter");
    assert_eq!(question(&main, cx), None);
    assert!(is_open(cx), "Enter goes back to the form");

    // The form stays open while the user is somewhere else.
    press(cx, window, &primary("1"));
    press(cx, window, &primary("w"));
    assert_eq!(section(&main, cx), Section::Contacts, "the window shows what it asks about");
    assert_eq!(question(&main, cx), Some(Unsaved::Contact));
    press(cx, window, "escape");
    assert!(!gpui_kit::VisualTestContext::from_window(window.into(), cx).simulate_close(), "nor by its close button");
    press(cx, window, "escape");

    // A message is written as well: that one is kept without asking.
    press(cx, window, &primary("n"));
    wait_until(cx, |cx| is_editing(&main, cx));
    click(cx, window, "compose-subject");
    type_text(cx, window, "Angebot");
    let held = hold_core(&state);
    press(cx, window, &primary("q"));
    assert_eq!(question(&main, cx), Some(Unsaved::Contact));
    press(cx, window, &primary("q"));
    assert!(!is_quitting(cx), "holding the keys down answers nothing");
    click(cx, window, "leave-discard");
    assert!(!is_open(cx));
    assert!(is_quitting(cx));
    drop(held);
    wait_until(cx, |_| state.core.kept_drafts().unwrap().iter().any(|kept| kept.draft.subject == "Angebot"));
}

/// The same for an event, which Ctrl+Enter saves.
#[gpui_kit::test]
fn an_event_is_saved_and_closed_by_key(cx: &mut TestAppContext) {
    let (state, _account) = offline_contacts();
    let (window, main) = open_main_window_with(cx, state);
    press(cx, window, &primary("3"));
    let calendar = cx.update(|cx| main.read(cx).calendar_view().unwrap().clone());
    cx.update_window(window.into(), |_, window, cx| calendar.update(cx, |view, cx| view.new_event(window, cx)))
        .unwrap();
    // Without a title it cannot be saved, and says so.
    press(cx, window, &primary("enter"));
    wait_until(cx, |cx| cx.update(|cx| calendar.read(cx).error().is_some()));
    assert!(cx.update(|cx| calendar.read(cx).editor().is_some()));

    click(cx, window, "calendar-title");
    type_text(cx, window, "Zahnarzt");
    press(cx, window, &primary("w"));
    assert_eq!(question(&main, cx), Some(Unsaved::Event));
    click(cx, window, "leave-discard");
    assert!(cx.update(|cx| calendar.read(cx).editor().is_none()));
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
}

/// Ctrl+Q quits completely, also with a tray icon, and keeps the draft.
#[gpui_kit::test]
fn quits_by_key(cx: &mut TestAppContext) {
    let (state, window, main) = write_offline(cx, "Angebot");
    cx.update(|cx| {
        cx.set_global(kastell_desktop::closing::RunsInTray);
        cx.set_global(kastell_desktop::MainWindowHandle(Some((window.into(), main.downgrade()))));
    });
    let held = hold_core(&state);
    press(cx, window, &primary("q"));
    assert!(is_quitting(cx));
    assert!(!is_shown(cx, window, "close-dialog"), "that is about the window only");
    drop(held);
    wait_until(cx, |_| state.core.kept_drafts().unwrap().iter().any(|kept| kept.draft.subject == "Angebot"));
}

/// Delete and Ctrl+Z act on the list, but not while the user is typing or
/// cannot see the list.
#[gpui_kit::test]
fn deletes_and_undoes_by_key(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second", "third"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    press(cx, window, "alt-down");
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));

    // In the search field.
    press(cx, window, &primary("f"));
    type_text(cx, window, "x");
    press(cx, window, "delete");
    assert_eq!(shown_mail(&main, cx).len(), 3);
    press(cx, window, "escape");
    press(cx, window, "escape");
    wait_until(cx, |cx| shown_mail(&main, cx).len() == 3);

    // Behind a message, a dialog or another part of the app.
    let root = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            let root = gpui_kit::Focusable::focus_handle(main.read(cx), cx);
            window.focus(&root, cx);
        })
        .unwrap();
    };
    let hidden = ["delete".to_owned(), primary("delete"), primary("e"), primary("shift-j"), primary("shift-v")];
    for cover in [primary("n"), primary("3"), "f1".to_owned()] {
        press(cx, window, &cover);
        wait_until(cx, |cx| cover != primary("n") || is_editing(&main, cx));
        for keys in &hidden {
            root(cx);
            press(cx, window, keys);
        }
        assert_eq!(shown_mail(&main, cx).len(), 3, "behind {cover}");
        assert!(!is_shown(cx, window, "move-dialog"), "behind {cover}");
        if cover == "f1" {
            press(cx, window, "f1");
        } else {
            press(cx, window, &primary("1"));
        }
    }

    root(cx);
    let open = cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().map(|t| t.thread_id.clone())).unwrap();
    press(cx, window, "delete");
    wait_for_notice(cx, window, "E-Mail gelöscht.", true);
    assert!(!shown_mail(&main, cx).contains(&open));

    // In a text field Ctrl+Z belongs to the text.
    press(cx, window, &primary("f"));
    press(cx, window, &primary("z"));
    assert_eq!(notice(cx, window), Some(("E-Mail gelöscht.".into(), true)));
    root(cx);
    press(cx, window, &primary("z"));
    wait_for_notice(cx, window, "E-Mail wiederhergestellt.", false);
    wait_until(cx, |cx| shown_mail(&main, cx) == ["first", "second", "third"]);
    assert!(mailbox.lock().unwrap().messages.iter().all(|m| m.folder == INBOX));
}

/// Ctrl+Shift+V asks for a folder and moves the chosen conversations there.
#[gpui_kit::test]
fn moves_by_key(cx: &mut TestAppContext) {
    let (state, account, mailbox, _server) = microsoft(&["first", "second", "third"]);
    let (window, main) = open_inbox(cx, &state, &account, 3);
    press(cx, window, &primary("shift-v"));
    assert!(!is_shown(cx, window, "move-dialog"), "nothing is chosen");

    press(cx, window, &primary("a"));
    press(cx, window, &primary("shift-v"));
    assert_eq!(label(cx, window, "move-dialog").as_deref(), Some("Verschieben nach …"));
    press(cx, window, "escape");
    assert!(!is_shown(cx, window, "move-dialog"));
    assert_eq!(shown_mail(&main, cx).len(), 3);

    press(cx, window, &primary("shift-v"));
    type_text(cx, window, "Papier");
    press(cx, window, "enter");
    assert!(!is_shown(cx, window, "move-dialog"));
    assert!(shown_mail(&main, cx).is_empty());
    wait_until(cx, |_| {
        let mut mailbox = mailbox.lock().unwrap();
        mailbox.arrive();
        mailbox.messages.iter().all(|m| m.folder == TRASH)
    });

    // A server that refuses: they are back, and the user is told.
    wait_until(cx, |_| !state.core.mail_changes_busy());
    open_folder(cx, window, &account, TRASH);
    wait_until(cx, |cx| shown_mail(&main, cx).len() == 3);
    mailbox.lock().unwrap().refused = true;
    let before = toasts(cx, window);
    press(cx, window, &primary("a"));
    press(cx, window, &primary("shift-v"));
    press(cx, window, "enter");
    wait_until(cx, |cx| toasts(cx, window) > before);
    wait_until(cx, |cx| shown_mail(&main, cx).len() == 3);
}

/// After a visit to an account's settings the list still has its shortcuts.
#[gpui_kit::test]
fn list_shortcuts_work_after_the_settings(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) = microsoft(&["first", "second"]);
    let (window, main) = open_inbox(cx, &state, &account, 2);
    open_account_page(window, &account, cx);
    press(cx, window, &primary("1"));
    let chosen = |cx: &mut TestAppContext| cx.update(|cx| mail_view(&main, cx).read(cx).command_targets().len());
    wait_until(cx, |cx| shown_mail(&main, cx).len() == 2);
    press(cx, window, &primary("a"));
    assert_eq!(chosen(cx), 2);
    press(cx, window, "escape");
    assert_eq!(chosen(cx), 0);
}

/// F1 lists every shortcut, as it is now, and closes again.
#[gpui_kit::test]
fn shows_all_shortcuts(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    press(cx, window, "f1");
    assert_eq!(label(cx, window, "shortcuts-dialog").as_deref(), Some("Tastenkürzel"));
    for command in commands::COMMANDS {
        let shown = is_shown(cx, window, &format!("overview-{}", command.id));
        assert_eq!(shown, !command.keys.is_empty(), "{}", command.id);
    }
    assert!(is_shown(cx, window, "overview-Mail"));
    assert!(!is_shown(cx, window, "overview-Create"), "nothing in it has a shortcut");
    press(cx, window, "escape");
    assert!(!is_shown(cx, window, "shortcuts-dialog"));
    press(cx, window, "f1");
    press(cx, window, "f1");
    assert!(!is_shown(cx, window, "shortcuts-dialog"));
    press(cx, window, "f1");
    click(cx, window, "shortcuts-change");
    assert!(!is_shown(cx, window, "shortcuts-dialog"));
    assert_eq!(cx.update(|cx| main.read(cx).settings_page()), Some(SettingsPage::Shortcuts));
    assert!(is_shown(cx, window, "shortcut-list-page"), "the list itself, not only its section");
}

/// Opens the page with a settings file in a folder of its own.
fn open_page(
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Root>, Entity<MainWindow>, Entity<ShortcutsView>) {
    without_motion(cx);
    let dir = tempfile::tempdir().unwrap();
    // Tall enough for the whole list.
    let (window, main) = open_main_window_sized(cx, offline_contacts().0, size(px(1100.), px(3000.)));
    cx.update(|cx| cx.set_global(SettingsFile::open(dir.path().join("settings.json"))));
    click(cx, window, "nav-settings");
    click(cx, window, "settings-nav-shortcuts");
    click(cx, window, "shortcuts-open-list");
    assert_eq!(label(cx, window, "shortcut-list-page").as_deref(), Some("Tastenkürzel"));
    let view = cx.update(|cx| main.read(cx).shortcuts_view().unwrap().clone());
    (dir, window, main, view)
}

fn saved(dir: &tempfile::TempDir, id: &str) -> Vec<String> {
    SettingsFile::open(dir.path().join("settings.json")).load::<ShortcutSettings>().keys(command(id))
}

/// A new combination works at once, everywhere it is shown, and after the
/// next start; the old one goes when it is removed.
#[gpui_kit::test]
fn a_shortcut_can_be_changed(cx: &mut TestAppContext) {
    let (dir, window, main, view) = open_page(cx);
    click(cx, window, "shortcut-add-show-calendar");
    assert_eq!(cx.update(|cx| view.read(cx).recording()), Some("show-calendar"));
    press(cx, window, &primary("j"));
    assert_eq!(cx.update(|cx| view.read(cx).recording()), None);
    assert_eq!(saved(&dir, "show-calendar").len(), 2);
    let old = saved(&dir, "show-calendar")[0].clone();
    click(cx, window, &format!("shortcut-remove-{old}-show-calendar"));
    assert_eq!(saved(&dir, "show-calendar").len(), 1);

    press(cx, window, &primary("3"));
    assert_eq!(cx.update(|cx| main.read(cx).settings_page()), Some(SettingsPage::Shortcuts), "the old one is gone");
    press(cx, window, &primary("j"));
    assert_eq!(section(&main, cx), Section::Calendar);
    assert_eq!(cx.update(|cx| main.read(cx).settings_page()), None);
    press(cx, window, "f1");
    let expected = if cfg!(target_os = "macos") { "Kalender: ⌘J" } else { "Kalender: Ctrl+J" };
    assert_eq!(label(cx, window, "overview-show-calendar").as_deref(), Some(expected));
    press(cx, window, "f1");
    // What is not a command keeps its keys.
    press(cx, window, &primary("k"));
    press(cx, window, "escape");
    assert!(!is_shown(cx, window, "command-palette"));

    // The palette shows what the keymap has for the command.
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let bound: Vec<_> = keymap.bindings_for_action(&commands::ShowCalendar).collect();
        assert_eq!(bound.len(), 1);
    });
}

/// A combination of another command is only taken from it when the user
/// agrees, and can be given back.
#[gpui_kit::test]
fn a_taken_shortcut_is_a_question(cx: &mut TestAppContext) {
    let (dir, window, main, _view) = open_page(cx);
    click(cx, window, "shortcut-add-show-calendar");
    press(cx, window, &primary("2"));
    let text = label(cx, window, "shortcut-question").unwrap();
    assert!(text.contains("„Kontakte“"), "{text}");
    assert_eq!(cx.update(|cx| main.read(cx).settings_page()), Some(SettingsPage::Shortcuts), "it was not carried out");
    click(cx, window, "shortcut-question-no");
    assert_eq!(saved(&dir, "show-calendar").len(), 1);

    click(cx, window, "shortcut-add-show-calendar");
    press(cx, window, &primary("2"));
    click(cx, window, "shortcut-question-yes");
    assert_eq!(saved(&dir, "show-calendar").len(), 2);
    assert!(saved(&dir, "show-contacts").is_empty());
    press(cx, window, &primary("2"));
    assert_eq!(section(&main, cx), Section::Calendar);

    click(cx, window, "nav-settings");
    click(cx, window, "settings-nav-shortcuts");
    click(cx, window, "shortcuts-open-list");
    click(cx, window, "shortcut-reset-show-contacts");
    assert!(is_shown(cx, window, "shortcut-question"), "the calendar would lose it");
    click(cx, window, "shortcut-question-yes");
    assert_eq!(saved(&dir, "show-contacts").len(), 1);

    click(cx, window, "shortcut-add-show-calendar");
    press(cx, window, "f7");
    click(cx, window, "shortcuts-reset-all");
    click(cx, window, "shortcut-question-yes");
    assert_eq!(saved(&dir, "show-calendar").len(), 1);
    press(cx, window, &primary("2"));
    assert_eq!(section(&main, cx), Section::Contacts);
}

/// Keys that type or move cannot be shortcuts, and Escape gives up.
#[gpui_kit::test]
fn keys_for_typing_are_refused(cx: &mut TestAppContext) {
    let (dir, window, _main, view) = open_page(cx);
    click(cx, window, "shortcut-add-reply");
    for keys in ["j", "shift-j", "space", "enter", "tab"] {
        press(cx, window, keys);
        assert!(is_shown(cx, window, "shortcut-refused"), "{keys}");
        assert_eq!(cx.update(|cx| view.read(cx).recording()), Some("reply"), "{keys}");
    }
    press(cx, window, "escape");
    assert_eq!(cx.update(|cx| view.read(cx).recording()), None);
    assert!(!is_shown(cx, window, "shortcut-refused"));
    assert_eq!(saved(&dir, "reply").len(), 1);

    // Whoever clicks elsewhere is not recording any more.
    click(cx, window, "shortcut-add-reply");
    click(cx, window, "nav-mail");
    press(cx, window, &primary("j"));
    assert_eq!(saved(&dir, "reply").len(), 1);
}

/// A choice that cannot be saved still applies, and the user hears that it
/// will not last.
#[gpui_kit::test]
fn says_when_a_shortcut_is_not_saved(cx: &mut TestAppContext) {
    let (dir, window, main, _view) = open_page(cx);
    // A folder is in the way of the file.
    cx.update(|cx| cx.set_global(SettingsFile::open(dir.path().to_path_buf())));
    let before = toasts(cx, window);
    click(cx, window, "shortcut-add-show-calendar");
    press(cx, window, &primary("j"));
    assert!(toasts(cx, window) > before);
    press(cx, window, &primary("j"));
    assert_eq!(section(&main, cx), Section::Calendar);
}
