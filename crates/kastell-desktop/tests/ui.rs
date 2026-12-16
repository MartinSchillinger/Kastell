//! UI integration tests: real views in a headless window, driven by
//! simulated clicks and typing.

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Context, Entity, Role, TestAppContext, Window, WindowHandle, px, size};
use kastell_desktop::i18n::I18n;
use kastell_desktop::main_window::MainWindow;
use kastell_desktop::state::AppState;

fn open_main_window(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_with(cx, AppState::in_memory())
}

fn open_main_window_with(cx: &mut TestAppContext, state: AppState) -> (WindowHandle<Root>, Entity<MainWindow>) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
        cx.set_global(state);
    });
    let mut content = None;
    let window = cx.open_window(size(px(1100.), px(720.)), |window: &mut Window, cx: &mut Context<Root>| {
        let view = cx.new(|cx| MainWindow::new(window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.expect("window built"))
}

#[gpui_kit::test]
fn first_start_shows_welcome_and_add_account(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("empty-state").visible());
        window.click("add-first-account", cx);
        let dialog = window.find("add-account");
        assert_eq!(dialog.role(), Some(Role::Dialog));
        assert_eq!(dialog.label(), Some("Konto hinzufügen"));
    })
    .unwrap();
    cx.update(|cx| assert!(main.read(cx).is_adding_account()));
}

#[gpui_kit::test]
fn invalid_email_shows_translated_error(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-account-button", cx);
        window.click("email", cx);
        window.input("kein-at-zeichen", cx);
        window.click("continue", cx);
        let error = window.find("error");
        assert_eq!(error.role(), Some(Role::Alert));
        assert_eq!(error.label(), Some("Das ist keine gültige E-Mail-Adresse."));
    })
    .unwrap();
}

#[gpui_kit::test]
fn cancel_closes_the_dialog(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx);
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-account-button", cx);
        window.click("cancel", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("add-account").is_none());
        assert!(window.find("empty-state").visible());
    })
    .unwrap();
    cx.update(|cx| assert!(!main.read(cx).is_adding_account()));
}

/// Waits for core work running on Tokio, outside GPUI's test scheduler.
fn wait_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    cx.executor().allow_parking();
    for _ in 0..200 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for the core");
}

/// Adds an account through the dialog against a real Stalwart server.
/// Runs only when `KASTELL_TEST_JMAP_URL` is set (see scripts/stalwart-test-server.sh).
#[gpui_kit::test]
fn adds_a_stalwart_account_through_the_dialog(cx: &mut TestAppContext) {
    let (Ok(url), Ok(email), Ok(password)) = (
        std::env::var("KASTELL_TEST_JMAP_URL"),
        std::env::var("KASTELL_TEST_EMAIL"),
        std::env::var("KASTELL_TEST_PASSWORD"),
    ) else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return;
    };
    let host = url::Url::parse(&url).unwrap().host_str().unwrap().to_owned();
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let (window, main) = open_main_window_with(cx, state);

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("add-first-account", cx);
        window.click("email", cx);
        window.input(&email, cx);
        window.click("continue", cx);
    })
    .unwrap();

    // The test domain has no DNS records, so Kastell asks for the server.
    let server_field_shown = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("server").is_some()
        })
        .unwrap()
    };
    wait_until(cx, server_field_shown);
    cx.update_window(window.into(), |_, window, cx| {
        window.click("server", cx);
        window.input(&host, cx);
        window.click("check-server", cx);
    })
    .unwrap();

    // Stalwart offers OAuth, which comes first. Choose the password instead.
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("oauth").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        window.click("use-password", cx);
        window.render_frame(cx);
        assert_eq!(window.find("username").value(), Some(email.as_str()), "username is pre-filled");
        window.click("password", cx);
        window.input(&password, cx);
        window.click("sign-in", cx);
    })
    .unwrap();

    wait_until(cx, |cx| cx.update(|cx| !main.read(cx).accounts().is_empty()));
    cx.update(|cx| {
        let main = main.read(cx);
        assert!(!main.is_adding_account());
        let entry = &main.accounts()[0];
        assert_eq!(entry.account.email.to_string(), email);
        assert!(entry.mailboxes.iter().any(|m| m.role == Some(kastell_core::jmap::MailboxRole::Inbox)));
    });
}
