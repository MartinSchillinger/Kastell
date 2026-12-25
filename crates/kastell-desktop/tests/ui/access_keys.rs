//! Access keys: Alt on its own shows a key on everything that can be
//! clicked, and typing it clicks there.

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

/// Presses and releases Alt.
pub fn alt(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    hold(cx, window, Modifiers::alt());
    hold(cx, window, Modifiers::none());
}

fn are_shown(cx: &mut TestAppContext) -> bool {
    cx.update(|cx| access_keys::is_shown(cx))
}

/// Shows the keys and types one.
fn alt_and(cx: &mut TestAppContext, window: WindowHandle<Root>, keys: &str) {
    alt(cx, window);
    assert!(are_shown(cx));
    for key in keys.chars() {
        press(cx, window, &key.to_string());
    }
}

#[gpui_kit::test]
fn a_letter_opens_an_area(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
    alt(cx, window);
    assert!(are_shown(cx));
    assert_eq!(label(cx, window, "access-key-K").as_deref(), Some("K: Kalender"));
    assert_eq!(label(cx, window, "access-key-S").as_deref(), Some("S: Suche"));

    press(cx, window, "k");
    assert_eq!(section(&main, cx), Section::Calendar);
    assert!(!are_shown(cx));
    assert!(!is_shown(cx, window, "access-key-K"));

    // The areas keep their letters wherever the user is.
    alt_and(cx, window, "o");
    assert_eq!(section(&main, cx), Section::Contacts);
    // Capital letters mean the same.
    alt(cx, window);
    press(cx, window, "shift-m");
    assert_eq!(section(&main, cx), Section::Mail);
}

#[gpui_kit::test]
fn the_keys_go_away_again(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
    alt(cx, window);
    press(cx, window, "escape");
    assert!(!are_shown(cx));

    alt(cx, window);
    alt(cx, window);
    assert!(!are_shown(cx), "Alt hides them as well");

    alt(cx, window);
    click(cx, window, "nav-calendar");
    assert!(!are_shown(cx));
    assert_eq!(section(&main, cx), Section::Calendar, "the click does what it always does");

    // A shortcut works as without them.
    alt(cx, window);
    press(cx, window, &primary("1"));
    assert!(!are_shown(cx));
    assert_eq!(section(&main, cx), Section::Mail);

    // A letter nothing has changes nothing.
    alt(cx, window);
    press(cx, window, "q");
    assert!(are_shown(cx));
    assert_eq!(section(&main, cx), Section::Mail);
}

/// Numbers open messages; from the tenth entry on all have two digits.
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
    press(cx, window, first);
    let others = if first == "0" { "access-key-10" } else { "access-key-01" };
    assert!(is_shown(cx, window, &format!("access-key-{third}")));
    assert!(!is_shown(cx, window, others));
    press(cx, window, "backspace");
    assert!(is_shown(cx, window, others));
    press(cx, window, first);
    press(cx, window, last);
    wait_until(cx, |cx| cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().is_some()));
    let open = cx.update(|cx| mail_view(&main, cx).read(cx).open_thread().unwrap().emails[0].id.clone());
    assert_eq!(open, "third");

    // The open message can be answered.
    alt(cx, window);
    assert_eq!(label(cx, window, "access-key-A").as_deref(), Some("A: Antworten"));
    press(cx, window, "a");
    wait_until(cx, |cx| is_editing(&main, cx));
}

/// While the keys are shown, a text field gets nothing of what is typed.
#[gpui_kit::test]
fn typing_a_key_does_not_change_the_text(cx: &mut TestAppContext) {
    let (_state, window, main) = write_offline(cx, "Angebot");
    let subject = |cx: &mut TestAppContext| {
        cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).subject)
    };
    alt(cx, window);
    type_text(cx, window, "?");
    press(cx, window, "backspace");
    assert_eq!(subject(cx), "Angebot");
    press(cx, window, "escape");
    type_text(cx, window, "e");
    assert_eq!(subject(cx), "Angebote", "the field still has the focus");

    // A key puts the cursor into another field.
    alt(cx, window);
    let key = ('a'..='z')
        .map(|key| key.to_ascii_uppercase())
        .find(|key| label(cx, window, &format!("access-key-{key}")).is_some_and(|label| label.ends_with(": An")));
    press(cx, window, &key.expect("the recipients have a key").to_ascii_lowercase().to_string());
    type_text(cx, window, "ada@example.org");
    let to = cx.update(|cx| main.read(cx).compose_view().unwrap().read(cx).current_draft(cx).to);
    assert_eq!(to.first().map(|to| to.email.clone()).as_deref(), Some("ada@example.org"));
    assert_eq!(subject(cx), "Angebote");
}

/// Alt with another key, the mouse or a change of windows is not Alt alone.
#[gpui_kit::test]
fn alt_with_something_else_shows_nothing(cx: &mut TestAppContext) {
    let (window, main) = open_main_window_with(cx, offline_contacts().0);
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
    hold(cx, window, Modifiers::none());
    assert!(!are_shown(cx));
    let mode = cx.update(|cx| main.read(cx).calendar_view().unwrap().read(cx).mode());
    assert_eq!(mode, kastell_desktop::calendar_view::CalendarMode::Day);

    // Ctrl joins while Alt is held, as AltGr does on Windows.
    hold(cx, window, Modifiers::control());
    hold(cx, window, Modifiers { control: true, ..Modifiers::alt() });
    hold(cx, window, Modifiers::alt());
    hold(cx, window, Modifiers::none());
    assert!(!are_shown(cx));

    hold(cx, window, Modifiers::alt());
    let scroll = ScrollEvent {
        position: point(px(500.), px(400.)),
        delta: ScrollDelta::Lines(point(0., -1.)),
        modifiers: Modifiers::alt(),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    };
    send(cx, window, PlatformInput::Scroll(scroll));
    hold(cx, window, Modifiers::none());
    assert!(!are_shown(cx));

    // Alt+Tab: the system keeps Tab, and Alt goes up in another window.
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    hold(cx, window, Modifiers::alt());
    visual.deactivate_window();
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    hold(cx, window, Modifiers::none());
    assert!(!are_shown(cx));

    // Back again with Alt still down.
    visual.deactivate_window();
    visual.update(|window, _| window.activate_window());
    visual.run_until_parked();
    alt(cx, window);
    assert!(!are_shown(cx));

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
    press(cx, window, "s");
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
    press(cx, window, &compact.to_ascii_lowercase().to_string());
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
    alt_and(cx, window, "3");
    assert_eq!(page(cx), Some(SettingsPage::Language));
    alt_and(cx, window, "5");
    assert_eq!(page(cx), Some(SettingsPage::Shortcuts));
    let key = |cx: &mut TestAppContext, name: &str| {
        alt(cx, window);
        let key = ('A'..='Z').map(String::from).find(|key| {
            label(cx, window, &format!("access-key-{key}")).is_some_and(|label| label == format!("{key}: {name}"))
        });
        press(cx, window, &key.unwrap_or_else(|| panic!("no key for {name}")).to_lowercase());
    };
    key(cx, "Tastenkürzel anpassen");
    assert!(is_shown(cx, window, "shortcut-list-page"));
    key(cx, "Zurück");
    assert!(!is_shown(cx, window, "shortcut-list-page"));
    assert_eq!(page(cx), Some(SettingsPage::Shortcuts));
}
