//! Access keys: while Alt is held, everything that can be clicked shows a
//! key, and typing it clicks there.

use std::time::Duration;

use gpui_kit::{
    Capslock, Modifiers, ModifiersChangedEvent, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, VisualTestContext,
    point,
};
use kastell_desktop::access_keys;
use kastell_desktop::main_window::{Section, SettingsPage};

use super::compose::{is_editing, write_offline};
use super::contacts::offline_contacts;
use super::deleting::{open_folder, open_inbox, shown};
use super::microsoft::{INBOX, microsoft};
use super::shortcuts::{click, is_shown, label, press, primary, section, type_text};
use super::*;

fn send(cx: &mut TestAppContext, window: WindowHandle<Root>, event: PlatformInput) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_event(event, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn hold(cx: &mut TestAppContext, window: WindowHandle<Root>, modifiers: Modifiers) {
    let event = ModifiersChangedEvent { modifiers, capslock: Capslock { on: false } };
    send(cx, window, PlatformInput::ModifiersChanged(event));
}

/// Holds Alt until the keys are shown.
pub fn alt(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    hold(cx, window, Modifiers::alt());
    cx.executor().advance_clock(access_keys::SHOWN_AFTER);
    cx.run_until_parked();
}

pub fn release(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    hold(cx, window, Modifiers::none());
}

/// Types access keys with Alt held and releases it.
pub fn type_keys(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    for key in keys.to_lowercase().chars() {
        press(cx, window, &format!("alt-{key}"));
    }
    release(cx, window);
}

fn are_shown(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| access_keys::is_shown(cx))
}

/// Shows the keys and types one.
fn alt_and(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    alt(cx, window);
    assert!(are_shown(cx));
    type_keys(cx, window, keys);
}

#[gpui_kit::test]
fn a_letter_opens_an_area(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
    alt(cx, window);
    assert!(are_shown(cx));
    assert_eq!(label(cx, window, "access-key-K").as_deref(), Some("K: Kalender"));
    assert_eq!(label(cx, window, "access-key-S").as_deref(), Some("S: Suche"));

    press(cx, window, "alt-k");
    assert_eq!(section(&main, cx), Section::Calendar);
    assert!(!are_shown(cx));
    assert!(!is_shown(cx, window, "access-key-K"));
    release(cx, window);

    // The areas keep their letters wherever the user is.
    alt_and(cx, window, "o");
    assert_eq!(section(&main, cx), Section::Contacts);
    // Who knows the letter need not wait for it.
    hold(cx, window, Modifiers::alt());
    assert!(!are_shown(cx));
    type_keys(cx, window, "m");
    assert_eq!(section(&main, cx), Section::Mail);
}

/// The keys are there while Alt is held, and never otherwise.
#[gpui_kit::test]
fn the_keys_go_away_with_alt(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
    assert!(!are_shown(cx));
    alt(cx, window);
    assert!(is_shown(cx, window, "access-key-K"));
    release(cx, window);
    assert!(!are_shown(cx));
    assert!(!is_shown(cx, window, "access-key-K"));

    // GPUI presses Alt itself when it brings a window to the front on
    // Windows, also at the start.
    hold(cx, window, Modifiers::alt());
    release(cx, window);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(!are_shown(cx));
    // One press does not count for the next.
    hold(cx, window, Modifiers::alt());
    cx.executor().advance_clock(access_keys::SHOWN_AFTER / 2);
    release(cx, window);
    hold(cx, window, Modifiers::alt());
    cx.executor().advance_clock(access_keys::SHOWN_AFTER / 2);
    cx.run_until_parked();
    assert!(!are_shown(cx));
    release(cx, window);

    alt(cx, window);
    press(cx, window, "alt-escape");
    assert!(!are_shown(cx));
    release(cx, window);

    alt(cx, window);
    click(cx, window, "nav-calendar");
    assert!(!are_shown(cx));
    assert_eq!(section(&main, cx), Section::Calendar, "the click does what it always does");
    release(cx, window);

    // A letter that is held for long counts once.
    alt(cx, window);
    press(cx, window, "alt-m");
    press(cx, window, "alt-m");
    assert!(!are_shown(cx));
    assert_eq!(section(&main, cx), Section::Mail);
    release(cx, window);

    // One nothing has changes nothing.
    alt(cx, window);
    assert!(!is_shown(cx, window, "access-key-Q"));
    press(cx, window, "alt-q");
    assert!(are_shown(cx));
    assert_eq!(section(&main, cx), Section::Mail);
}

/// Numbers open messages; all have two digits, since Alt+1 is a shortcut.
#[gpui_kit::test]
fn a_number_opens_a_message(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) =
        microsoft(&["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth"]);
    // Tall enough for all messages, whatever the height of the system's font.
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    open_folder(cx, window, &account, INBOX);
    wait_until(cx, |cx| shown(&main, cx).len() == 8);
    alt(cx, window);
    // The account and its folders come first.
    let number_of = |cx: &mut TestAppContext, id: &str| {
        let row = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                window.find(gpui_kit::SharedString::from(id.to_owned())).bounds()
            })
            .unwrap();
        (1..100).map(|number| format!("{number:02}")).find(|number| {
            let id = gpui_kit::SharedString::from(format!("access-key-{number}"));
            let key =
                cx.update_window(window.into(), |_, window, _| window.try_find(id).map(|key| key.bounds())).unwrap();
            key.is_some_and(|key| row.contains(&key.center()))
        })
    };
    assert_eq!(number_of(cx, &format!("account-{}", account.id)).as_deref(), Some("01"));
    let third = number_of(cx, "thread-third").expect("the message has a number");

    // After the first digit only the numbers that begin with it are left.
    let (first, last) = third.split_at(1);
    press(cx, window, &format!("alt-{first}"));
    let others = if first == "0" { "access-key-10" } else { "access-key-01" };
    assert!(is_shown(cx, window, &format!("access-key-{third}")));
    assert!(!is_shown(cx, window, others));
    press(cx, window, "alt-backspace");
    assert!(is_shown(cx, window, others));
    type_keys(cx, window, &format!("{first}{last}"));
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    let open = cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().unwrap().emails[0].id.clone());
    assert_eq!(open, "third");

    // The open message can be answered.
    alt(cx, window);
    assert_eq!(label(cx, window, "access-key-A").as_deref(), Some("A: Antworten"));
    type_keys(cx, window, "a");
    wait_until(cx, |cx| is_editing(&main, cx));
}

/// Alt+1 shows the day, wherever the user is. If numbers begin with 1, it
/// is meant when Alt is released.
#[gpui_kit::test]
#[cfg(not(target_os = "macos"))]
fn a_shortcut_that_begins_a_number_still_works(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) =
        microsoft(&["first", "second", "third", "fourth", "fifth", "sixth", "seventh", "eighth"]);
    let (window, main) = open_main_window_sized(cx, state, size(px(1100.), px(1400.)));
    open_folder(cx, window, &account, INBOX);
    wait_until(cx, |cx| shown(&main, cx).len() == 8);
    alt(cx, window);
    assert!(is_shown(cx, window, "access-key-10"));
    press(cx, window, "alt-1");
    assert_eq!(section(&main, cx), Section::Mail, "10 or 11 may follow");
    press(cx, window, "alt-backspace");
    release(cx, window);
    assert_eq!(section(&main, cx), Section::Mail, "taken back");

    // Also if it is too quick for the keys to be shown.
    hold(cx, window, Modifiers::alt());
    press(cx, window, "alt-1");
    assert_eq!(section(&main, cx), Section::Mail);
    release(cx, window);
    assert_eq!(section(&main, cx), Section::Calendar);
}

/// Typing a key does not write it into the text field with the focus.
#[gpui_kit::test]
fn typing_a_key_does_not_change_the_text(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    let subject = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).subject)
    };
    alt(cx, window);
    if cfg!(target_os = "macos") {
        assert!(!are_shown(cx), "Option types characters here");
        return;
    }
    press(cx, window, "alt-escape");
    release(cx, window);
    type_text(cx, window, "e");
    assert_eq!(subject(cx), "Angebote", "the field still has the focus");

    // A key puts the cursor into another field.
    alt(cx, window);
    // Alt+0150 types a dash on Windows.
    let has_number = (1..100).any(|n| is_shown(cx, window, &format!("access-key-{n:02}")));
    assert_eq!(has_number, !cfg!(target_os = "windows"));
    let key = ('A'..='Z')
        .find(|key| label(cx, window, &format!("access-key-{key}")).is_some_and(|label| label.ends_with(": An")));
    type_keys(cx, window, &key.expect("the recipients have a key").to_string());
    type_text(cx, window, "ada@example.org");
    let to = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).to);
    assert_eq!(to.first().map(|to| to.email.clone()).as_deref(), Some("ada@example.org"));
    assert_eq!(subject(cx), "Angebote");
}

/// Alt with another key, the mouse or a change of windows is not for the
/// access keys.
#[gpui_kit::test]
fn alt_with_something_else_shows_nothing(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
    let shows_nothing = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(access_keys::SHOWN_AFTER);
        cx.run_until_parked();
        assert!(!are_shown(cx));
        release(cx, window);
    };
    press(cx, window, &primary("3"));
    assert_eq!(section(&main, cx), Section::Calendar);

    // Alt+1 shows the day, Cmd+Option+1 on macOS.
    hold(cx, window, Modifiers::alt());
    if cfg!(target_os = "macos") {
        hold(cx, window, Modifiers { platform: true, ..Modifiers::alt() });
        press(cx, window, "cmd-alt-1");
    } else {
        press(cx, window, "alt-1");
    }
    shows_nothing(cx);
    let mode = cx.update(|cx| main.read(cx).calendar_view().unwrap().read(cx).mode());
    assert_eq!(mode, kastell_desktop::calendar_view::CalendarMode::Day);

    // Ctrl joins while Alt is held, as AltGr does on Windows.
    hold(cx, window, Modifiers::control());
    hold(cx, window, Modifiers { control: true, ..Modifiers::alt() });
    hold(cx, window, Modifiers::alt());
    shows_nothing(cx);

    hold(cx, window, Modifiers::alt());
    let scroll = ScrollEvent {
        position: point(px(500.), px(400.)),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::alt(),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    };
    send(cx, window, PlatformInput::Scroll(scroll));
    shows_nothing(cx);

    // Alt+Tab: the system keeps Tab, and Alt goes up in another window.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    hold(cx, window, Modifiers::alt());
    visual.deactivate_window();
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    // Back again, the system reports Alt if it is still down.
    hold(cx, window, Modifiers::alt());
    shows_nothing(cx);

    // After all that, Alt works.
    cx.executor().advance_clock(Duration::from_secs(1));
    alt(cx, window);
    assert!(are_shown(cx));
    visual.deactivate_window();
    assert!(!are_shown(cx), "nobody types here any more");
}

/// Only what the mouse can reach has a key.
#[gpui_kit::test]
fn a_dialog_takes_the_keys_from_what_it_covers(cx: &mut TestAppContext) {
    let (window, _main) = open_main_window(cx);
    press(cx, window, "f1");
    let hint = label(cx, window, "shortcuts-access-keys").unwrap();
    assert!(hint.contains(access_keys::KEY_NAME), "{hint}");
    alt(cx, window);
    assert!(!is_shown(cx, window, "access-key-K"), "the calendar lies under the dialog");
    assert_eq!(label(cx, window, "access-key-S").as_deref(), Some("S: Schließen"));
    type_keys(cx, window, "s");
    assert!(!is_shown(cx, window, "shortcuts-dialog"));
}

/// The menu of the list hides the rows it covers, and its entries have keys.
#[gpui_kit::test]
fn an_open_menu_has_keys_of_its_own(cx: &mut TestAppContext) {
    let (state, account, _mailbox, _server) = microsoft(&["first"]);
    let (window, main) = open_inbox(cx, &state, &account, 1);
    click(cx, window, "list-view-options");
    alt(cx, window);
    let label_of = |name: &str, cx: &mut TestAppContext| {
        ('A'..='Z').find(|key| {
            label(cx, window, &format!("access-key-{key}")).is_some_and(|label| label == format!("{key}: {name}"))
        })
    };
    let compact = label_of("Kompakt", cx).expect("the density has a key");
    type_keys(cx, window, &compact.to_string());
    let density = cx.update(|cx| mail_view(&main, cx).read(cx).density());
    assert_eq!(density, kastell_desktop::list_settings::Density::Compact);
}

/// A shortcut that is being recorded gets the keys, not this.
#[gpui_kit::test]
fn recording_a_shortcut_shows_no_keys(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.show_shortcut_list(window, cx));
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, window, "shortcut-add-new-message");
    assert!(is_shown(cx, window, "shortcut-recording"));
    alt(cx, window);
    assert!(!are_shown(cx));
}

/// The settings: numbers lead to the sections, letters press the buttons on
/// screen.
#[gpui_kit::test]
fn the_settings_have_keys(cx: &mut TestAppContext) {
    without_motion(cx);
    let (window, main) = open_main_window(cx);
    let page = |cx: &mut TestAppContext| cx.update(|cx| main.read(cx).settings_page());
    click(cx, window, "nav-settings");
    // Alt+1 to Alt+4 are shortcuts, but not on macOS.
    let number = |number: &str| if cfg!(target_os = "macos") { number.to_owned() } else { format!("0{number}") };
    alt_and(cx, window, &number("3"));
    assert_eq!(page(cx), Some(SettingsPage::Language));
    alt_and(cx, window, &number("5"));
    assert_eq!(page(cx), Some(SettingsPage::Shortcuts));
    let key = |cx: &mut TestAppContext, name: &str| {
        alt(cx, window);
        let key = ('A'..='Z').map(String::from).find(|key| {
            label(cx, window, &format!("access-key-{key}")).is_some_and(|label| label == format!("{key}: {name}"))
        });
        type_keys(cx, window, &key.unwrap_or_else(|| panic!("no key for {name}")));
    };
    key(cx, "Tastenkürzel anpassen");
    assert!(is_shown(cx, window, "shortcut-list-page"));
    key(cx, "Zurück");
    assert!(!is_shown(cx, window, "shortcut-list-page"));
    assert_eq!(page(cx), Some(SettingsPage::Shortcuts));
}
