//! The recipient fields of the compose pane: typing, pills and their colors.

use gpui_kit::{Bounds, ClipboardItem, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, point};
use kastell_core::model::Contact;
use kastell_desktop::recipient_field::LEAVE_DELAY;

use super::*;

/// The compose pane of an account that cannot reach its server, with Ada
/// Lovelace and Annabob Muster in the contacts.
fn compose(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
    let account = offline_imap_account();
    let contact = |id: &str, name: &str, email: &str| -> Contact {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": {"full": name}, "emails": {"1": {"address": email}},
        }))
        .unwrap()
    };
    let contacts =
        [contact("1", "Ada Lovelace", "Ada@kastell.test"), contact("2", "Annabob Muster", "annabob@kastell.test")];
    let state = AppState::in_memory_with_store(|store| {
        store.save_account(&account).unwrap();
        store.save_contacts(account.id, &contacts).unwrap();
    });
    let (window, main) = open_main_window_with(cx, state);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-button", cx);
    })
    .unwrap();
    wait_until(cx, |cx| {
        cx.update(|cx| {
            main.read(cx).compose_view().is_some_and(|v| *v.read(cx).status() == compose_view::Status::Editing)
        })
    });
    (window, main)
}

fn type_in(id: &'static str, text: &str, window: WindowHandle<Root>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.input(text, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

fn press(key: &str, window: WindowHandle<Root>, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press(key, cx);
        window.render_frame(cx);
    })
    .unwrap();
}

/// What the pills of a field are called, in order.
fn pills(field: &str, window: WindowHandle<Root>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        (0..)
            .map_while(|index| {
                let pill = window.try_find(gpui_kit::SharedString::from(format!("{field}-pill-{index}")))?;
                Some(pill.label().unwrap_or_default().to_owned())
            })
            .collect()
    })
    .unwrap()
}

fn text(field: &'static str, window: WindowHandle<Root>, cx: &mut TestAppContext) -> String {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find(field).value().unwrap_or_default().to_owned()
    })
    .unwrap()
}

fn to(main: &Entity<MainWindow>, cx: &mut TestAppContext) -> Vec<String> {
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        draft.to.iter().map(|a| a.email.clone()).collect()
    })
}

const ADA: &str = "Ada <ada@kastell.test>, in deinen Kontakten";
const EVE: &str = "eve@example.org, nicht in deinen Kontakten";

/// A separator ends an address, and the pill tells people from the contacts
/// and others apart.
#[gpui_kit::test]
fn finished_addresses_become_pills(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    type_in("compose-to", "Ada <ada@kastell.test>", window, cx);
    assert!(pills("compose-to", window, cx).is_empty(), "still being typed");
    assert_eq!(to(&main, cx), ["ada@kastell.test"], "but it counts already");
    type_in("compose-to", ",", window, cx);
    type_in("compose-to", " eve@example.org;", window, cx);
    assert_eq!(pills("compose-to", window, cx), [ADA, EVE]);
    assert_eq!(text("compose-to", window, cx).trim(), "");

    // The same address again adds nothing.
    type_in("compose-to", "EVE@example.org,", window, cx);
    assert_eq!(pills("compose-to", window, cx).len(), 2);

    // Names with a comma stay together.
    type_in("compose-to", "Tews, Elena <e@example.org>,", window, cx);
    assert_eq!(pills("compose-to", window, cx)[2], "\"Tews, Elena\" <e@example.org>, nicht in deinen Kontakten");
    assert_eq!(to(&main, cx), ["ada@kastell.test", "eve@example.org", "e@example.org"]);
}

/// Leaving the field finishes the address, too. What is no address stays as
/// it was typed.
#[gpui_kit::test]
fn leaving_the_field_keeps_what_is_no_address(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    // Only an active window reports that a field lost the focus.
    cx.update_window(window.into(), |_, window, _| window.activate_window()).unwrap();
    cx.run_until_parked();
    type_in("compose-to", "kaputt, eve@example.org", window, cx);
    type_in("compose-subject", "Angebot", window, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(LEAVE_DELAY);
    cx.run_until_parked();
    assert_eq!(pills("compose-to", window, cx), [EVE]);
    assert_eq!(text("compose-to", window, cx), "kaputt");

    cx.update_window(window.into(), |_, window, cx| {
        window.click("compose-send", cx);
        window.render_frame(cx);
        assert_eq!(window.find("compose-error").label(), Some("Diese Adressen sind ungültig: kaputt"));
    })
    .unwrap();
    assert_eq!(to(&main, cx), ["eve@example.org"]);
}

/// Enter takes a suggestion, but never swaps an address typed in full for
/// somebody else's that merely contains it.
#[gpui_kit::test]
fn enter_finishes_an_address(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    type_in("compose-to", "love", window, cx);
    press("enter", window, cx);
    assert_eq!(pills("compose-to", window, cx), ["Ada Lovelace <Ada@kastell.test>, in deinen Kontakten"]);
    type_in("compose-to", "bob@kastell.test", window, cx);
    cx.update_window(window.into(), |_, window, _| assert!(window.try_find("suggestions").is_some())).unwrap();
    press("enter", window, cx);
    assert_eq!(to(&main, cx), ["Ada@kastell.test", "bob@kastell.test"]);
    cx.update_window(window.into(), |_, window, _| assert!(window.try_find("suggestions").is_none())).unwrap();
}

/// A pill goes with its × or from the keyboard.
#[gpui_kit::test]
fn pills_can_be_removed(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    type_in("compose-to", "a@example.org, b@example.org, c@example.org, d@example.org,", window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("compose-to-remove-1").label(), Some("b@example.org entfernen"));
        window.click("compose-to-remove-1", cx);
    })
    .unwrap();
    assert_eq!(to(&main, cx), ["a@example.org", "c@example.org", "d@example.org"]);

    // The first Backspace only goes to the last pill, so that one too many
    // while correcting the text removes nobody.
    type_in("compose-to", "x", window, cx);
    press("backspace", window, cx);
    press("backspace", window, cx);
    assert_eq!(to(&main, cx).len(), 3);
    press("left", window, cx);
    press("delete", window, cx);
    assert_eq!(to(&main, cx), ["a@example.org", "d@example.org"]);
    press("backspace", window, cx);
    assert_eq!(to(&main, cx), ["a@example.org"]);
    // Back in the input after the last pill.
    cx.update_window(window.into(), |_, window, cx| window.input("e@example.org", cx)).unwrap();
    assert_eq!(to(&main, cx), ["a@example.org", "e@example.org"]);
}

/// A double click or Enter turns a pill back into text.
#[gpui_kit::test]
fn pills_can_be_corrected(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    type_in("compose-to", "eve@example.org, bob@example.or,", window, cx);
    press("backspace", window, cx);
    press("enter", window, cx);
    assert_eq!(text("compose-to", window, cx), "bob@example.or");
    cx.update_window(window.into(), |_, window, cx| window.input("g,", cx)).unwrap();
    assert_eq!(to(&main, cx), ["eve@example.org", "bob@example.org"]);

    // What is being typed meanwhile is kept.
    type_in("compose-to", "kaputt", window, cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        let bounds: Bounds<Pixels> = window.find("compose-to-pill-0").bounds();
        let position = bounds.origin + point(px(12.), px(12.));
        for click_count in 1..=2 {
            let (button, modifiers) = (MouseButton::Left, Default::default());
            let down = MouseDownEvent { button, position, modifiers, click_count, first_mouse: false };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            let up = MouseUpEvent { button, position, modifiers, click_count };
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
        }
    })
    .unwrap();
    assert_eq!(text("compose-to", window, cx), "kaputt, eve@example.org");
    assert_eq!(pills("compose-to", window, cx), ["bob@example.org, nicht in deinen Kontakten"]);
}

/// A pasted list becomes pills at once, one address per line as well.
#[gpui_kit::test]
fn pasting_a_list_makes_pills(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    let list = "Ada <ada@kastell.test>\neve@example.org\nkaputt";
    cx.write_to_clipboard(ClipboardItem::new_string(list.into()));
    type_in("compose-to", "", window, cx);
    press(if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" }, window, cx);
    assert_eq!(pills("compose-to", window, cx), [ADA, EVE]);
    assert_eq!(text("compose-to", window, cx), "kaputt");
    assert_eq!(to(&main, cx), ["ada@kastell.test", "eve@example.org"]);
}

/// Cc and Bcc work the same, and every control has a name and a way for the
/// keyboard to get there.
#[gpui_kit::test]
fn copies_have_pills_too(cx: &mut TestAppContext) {
    let (window, main) = compose(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("compose-show-cc", cx);
    })
    .unwrap();
    type_in("compose-cc", "Ada <ada@kastell.test>,", window, cx);
    type_in("compose-bcc", "eve@example.org,", window, cx);
    assert_eq!(pills("compose-cc", window, cx), [ADA]);
    assert_eq!(pills("compose-bcc", window, cx), [EVE]);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        // On Windows the window's own buttons, which are gpui-component's,
        // are elements as well.
        let pane = "Name(\"compose\")";
        let pill = window.find("compose-cc-pill-0");
        assert!(format!("{:?}", pill.path()).contains(pane));
        let mut problems = accessibility_problems(window, "recipients");
        problems.retain(|problem| problem.contains(pane));
        assert_eq!(problems, Vec::<String>::new());
    })
    .unwrap();
    cx.update(|cx| {
        let draft = main.read(cx).compose_view().unwrap().read(cx).current_draft(cx);
        assert_eq!((draft.to.len(), draft.cc.len(), draft.bcc.len()), (0, 1, 1));
    });
}
