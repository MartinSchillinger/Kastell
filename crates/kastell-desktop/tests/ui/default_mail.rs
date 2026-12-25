//! The settings page that makes Kastell the program for mail links. A
//! stand-in plays the system, so nothing on this computer changes.

use std::sync::{Arc, Mutex};

use gpui_kit::component::WindowExt;
use kastell_desktop::default_mail::{self, DefaultMail, MailPrograms, Problem, Request, Status};

use super::*;

struct FakeSystem {
    status: Mutex<Status>,
    answer: Result<Request, Problem>,
    /// The default once it was asked for.
    after: Status,
}

impl MailPrograms for FakeSystem {
    fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    fn request(&self) -> Result<Request, Problem> {
        *self.status.lock().unwrap() = self.after;
        self.answer.clone()
    }
}

/// Opens the page from the settings menu, on a system where another program
/// is the default.
fn open_page(
    cx: &mut TestAppContext,
    answer: Result<Request, Problem>,
    after: Status,
) -> (WindowHandle<Root>, Arc<FakeSystem>) {
    let system = Arc::new(FakeSystem { status: Mutex::new(Status::Other), answer, after });
    without_motion(cx);
    let (window, main) = open_main_window(cx);
    // The answers come from the core's threads.
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(DefaultMail::new(system.clone())));
    cx.update_window(window.into(), |_, window, cx| {
        main.update(cx, |main, cx| main.open_settings(window, cx));
        window.render_frame(cx);
        window.click("settings-nav-default-mail", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update(|cx| default_mail::status(cx)) == Status::Other);
    (window, system)
}

fn press_button(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("default-mail-set", cx);
    })
    .unwrap();
    wait_until(cx, |cx| cx.update_window(window.into(), |_, window, cx| !window.notifications(cx).is_empty()).unwrap());
}

/// The page says what is the default, and after the button that it is Kastell.
/// `AskSystem` is the way of macOS.
#[gpui_kit::test]
fn kastell_becomes_the_default(cx: &mut TestAppContext) {
    for answer in [Request::Done, Request::AskSystem] {
        let (window, _) = open_page(cx, Ok(answer), Status::Kastell);
        let de = I18n::new("de");
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("default-mail-status").label(), Some(&*de.t("default-mail-is-other")));
            // Only the page: on Windows there is also the drawn title bar.
            let mut problems = accessibility_problems(window, "default program");
            problems.retain(|problem| problem.contains("default-mail"));
            assert_eq!(problems, Vec::<String>::new());
        })
        .unwrap();
        press_button(cx, window);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("default-mail-status").label(), Some(&*de.t("default-mail-is-kastell")));
            assert!(window.try_find("default-mail-set").is_none(), "nothing left to do");
        })
        .unwrap();
    }
}

/// On Windows the user chooses in the system's settings. Kastell notices
/// when they return to it.
#[gpui_kit::test]
fn notices_a_choice_made_in_the_system_settings(cx: &mut TestAppContext) {
    let (window, system) = open_page(cx, Ok(Request::InSettings), Status::Other);
    press_button(cx, window);
    assert_eq!(cx.update(|cx| default_mail::status(cx)), Status::Other);
    let mut visual = gpui_kit::VisualTestContext::from_window(window.into(), cx);
    visual.deactivate_window();
    *system.status.lock().unwrap() = Status::Kastell;
    visual.update(|window, _| window.activate_window());
    wait_until(cx, |cx| cx.update(|cx| default_mail::status(cx)) == Status::Kastell);
}

/// Whatever goes wrong, the user hears of it and can try again.
#[gpui_kit::test]
fn says_when_it_did_not_work(cx: &mut TestAppContext) {
    for answer in [Ok(Request::Done), Err(Problem::NotInstalled), Err(Problem::Failed("xdg-mime: not found".into()))] {
        let (window, _) = open_page(cx, answer, Status::Other);
        press_button(cx, window);
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_ne!(window.find("default-mail-set").disabled(), Some(true));
        })
        .unwrap();
        assert_eq!(cx.update(|cx| default_mail::status(cx)), Status::Other);
    }
}
