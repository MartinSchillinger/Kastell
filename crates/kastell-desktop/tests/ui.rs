//! UI integration tests: real views in a headless window, driven by
//! simulated clicks and typing.
//!
//! One test binary: the tests live in modules by area, the helpers they
//! share stay here.

use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Context, Entity, Role, TestAppContext, Window, WindowHandle, px, size};
use kastell_desktop::compose_view;
use kastell_desktop::i18n::I18n;
use kastell_desktop::main_window::MainWindow;
use kastell_desktop::state::AppState;

#[path = "ui/access_keys.rs"]
mod access_keys;
#[path = "ui/account_order.rs"]
mod account_order;
#[path = "ui/account_page.rs"]
mod account_page;
#[path = "ui/account_saved.rs"]
mod account_saved;
#[path = "ui/accounts.rs"]
mod accounts;
#[path = "ui/all_inboxes.rs"]
mod all_inboxes;
#[path = "ui/assistants.rs"]
mod assistants;
#[path = "ui/autostart.rs"]
mod autostart;
#[path = "ui/calendar.rs"]
mod calendar;
#[path = "ui/compose.rs"]
mod compose;
#[path = "ui/contacts.rs"]
mod contacts;
#[path = "ui/default_mail.rs"]
mod default_mail;
#[path = "ui/deleting.rs"]
mod deleting;
#[path = "ui/dropping.rs"]
mod dropping;
#[path = "ui/folders.rs"]
mod folders;
#[path = "ui/global_search.rs"]
mod global_search;
#[path = "ui/mail.rs"]
mod mail;
#[path = "ui/mail_list.rs"]
mod mail_list;
#[path = "ui/microsoft.rs"]
mod microsoft;
#[path = "ui/notifications.rs"]
mod notifications;
#[path = "ui/printing.rs"]
mod printing;
#[path = "ui/reading.rs"]
mod reading;
#[path = "ui/receipts.rs"]
mod receipts;
#[path = "ui/recipients.rs"]
mod recipients;
#[path = "ui/rich_text.rs"]
mod rich_text;
#[path = "ui/security.rs"]
mod security;
#[path = "ui/server_settings.rs"]
mod server_settings;
#[path = "ui/setting_saved.rs"]
mod setting_saved;
#[path = "ui/settings_page.rs"]
mod settings_page;
#[path = "ui/shortcuts.rs"]
mod shortcuts;
#[path = "ui/snoozing.rs"]
mod snoozing;
#[path = "ui/window.rs"]
mod window;

fn open_main_window(cx: &mut TestAppContext) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_with(cx, AppState::in_memory())
}

fn open_main_window_with(cx: &mut TestAppContext, state: AppState) -> (WindowHandle<Root>, Entity<MainWindow>) {
    open_main_window_sized(cx, state, size(px(1100.), px(720.)))
}

fn open_main_window_sized(
    cx: &mut TestAppContext,
    state: AppState,
    window_size: gpui_kit::Size<gpui_kit::Pixels>,
) -> (WindowHandle<Root>, Entity<MainWindow>) {
    // With an account the window syncs from a real server at once; its
    // results arrive from the core's Tokio threads at any time.
    if !state.core.accounts().unwrap_or_default().is_empty() {
        cx.executor().allow_parking();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(I18n::new("de"));
        cx.set_global(state);
        kastell_desktop::commands::bind_keys(cx);
        kastell_desktop::access_keys::init(cx);
    });
    let mut content = None;
    let window = cx.open_window(window_size, |window: &mut Window, cx: &mut Context<Root>| {
        let view = cx.new(|cx| MainWindow::new(window, cx));
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.expect("window built"))
}

/// What moves is there at once, such as a section of the settings.
fn without_motion(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
}

/// Waits for core work running on Tokio, outside GPUI's test scheduler.
#[track_caller]
fn wait_until(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    cx.executor().allow_parking();
    // Generous: CI runs the UI tests in parallel against one shared server.
    for _ in 0..600 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("timed out waiting for the core (from {})", std::panic::Location::caller());
}

/// Like [`wait_until`], but gives up after `limit` and says whether `done`
/// came true.
fn wait_for(
    cx: &mut TestAppContext,
    limit: std::time::Duration,
    mut done: impl FnMut(&mut TestAppContext) -> bool,
) -> bool {
    cx.executor().allow_parking();
    let start = std::time::Instant::now();
    while start.elapsed() < limit {
        cx.run_until_parked();
        if done(cx) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// How many toasts show in the window.
fn toast_count(cx: &mut TestAppContext, window: WindowHandle<Root>) -> usize {
    use gpui_kit::component::WindowExt;
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| window.notifications(cx).len()).unwrap()
}

/// Waits for the summary after signing in and finishes the dialog there.
fn finish_summary(cx: &mut TestAppContext, window: WindowHandle<Root>) {
    wait_until(cx, |cx| {
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.try_find("finish").is_some()
        })
        .unwrap()
    });
    cx.update_window(window.into(), |_, window, cx| {
        assert!(window.find("poll-minutes").visible(), "the interval can be chosen");
        window.click("poll-5", cx);
        window.click("finish", cx);
    })
    .unwrap();
}

/// A Gmail account on port 9, where nothing listens: mail, calendar and
/// sign-out requests fail at once instead of reaching Google.
fn offline_gmail_account() -> kastell_core::account::Account {
    use kastell_core::account::{Account, AuthMethod, EmailAddress, Endpoint, ImapServers, Security, Server};
    let endpoint = |port| Endpoint { host: "127.0.0.1".into(), port, security: Security::Tls };
    Account::new(
        EmailAddress::parse("kastell.test@gmail.com").unwrap(),
        Server::Imap(ImapServers { imap: endpoint(9), smtp: endpoint(9) }),
        AuthMethod::Password { username: "kastell.test@gmail.com".into() },
    )
}

/// An account at an ordinary IMAP provider, offline like
/// [`offline_gmail_account`].
fn offline_imap_account() -> kastell_core::account::Account {
    use kastell_core::account::{Account, AuthMethod, EmailAddress};
    let gmail = offline_gmail_account();
    let auth = AuthMethod::Password { username: "ada@example.org".into() };
    Account::new(EmailAddress::parse("ada@example.org").unwrap(), gmail.server, auth)
}

/// Goes to a page of an account the way a user does: the gear, the account,
/// which is folded away at first, and the page.
fn show_account_page(
    window: &mut Window,
    account: &kastell_core::account::Account,
    page: &str,
    cx: &mut gpui_kit::App,
) {
    window.click("nav-settings", cx);
    window.render_frame(cx);
    let page = gpui_kit::SharedString::from(format!("settings-nav-{}-{page}", account.id));
    if window.try_find(page.clone()).is_none() {
        window.click(gpui_kit::SharedString::from(format!("settings-account-{}", account.id)), cx);
        window.render_frame(cx);
    }
    window.click(page, cx);
    window.render_frame(cx);
}

/// Turns the wheel until a control of the account's page is in view.
fn reveal(window: &mut Window, id: impl Into<gpui_kit::SharedString>, cx: &mut gpui_kit::App) {
    window.render_frame(cx);
    let page = window.find("page-scroll").bounds();
    let target = window.find(id.into()).bounds().center();
    if !page.contains(&target) {
        let way = gpui_kit::point(px(0.), page.center().y - target.y);
        window.scroll("page-scroll", gpui_kit::ScrollDelta::Pixels(way), cx);
        window.render_frame(cx);
    }
}

/// Clicks a control of the account's page, wherever on it that is.
fn click_on_page(window: &mut Window, id: impl Into<gpui_kit::SharedString>, cx: &mut gpui_kit::App) {
    let id = id.into();
    reveal(window, id.clone(), cx);
    window.click(id, cx);
}

fn open_account_page(window: WindowHandle<Root>, account: &kastell_core::account::Account, cx: &mut TestAppContext) {
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        show_account_page(window, account, "account", cx);
        window.render_frame(cx);
    })
    .unwrap();
}

fn mail_view(main: &Entity<MainWindow>, cx: &gpui_kit::App) -> Entity<kastell_desktop::mail_view::MailView> {
    main.read(cx).mail_view().cloned().expect("a mailbox is open")
}

/// An app state with the Stalwart test account, when the server is configured.
fn stalwart_account() -> Option<(AppState, kastell_core::account::Account)> {
    stalwart_account_of("KASTELL_TEST_EMAIL")
}

/// Signs in to the test server as the user the variable `email` names.
fn stalwart_account_of(email: &str) -> Option<(AppState, kastell_core::account::Account)> {
    let (Ok(url), Ok(email), Ok(password)) =
        (std::env::var("KASTELL_TEST_JMAP_URL"), std::env::var(email), std::env::var("KASTELL_TEST_PASSWORD"))
    else {
        eprintln!("KASTELL_TEST_JMAP_URL not set, skipping");
        return None;
    };
    let state = AppState::in_memory_with(kastell_core::http::HttpOptions { accept_invalid_certs: true });
    let core = state.core.clone();
    let session_url = url::Url::parse(&url).unwrap();
    // The result is unwrapped here, not inside the core task: a panic
    // there never reaches the test (see `futures_block_on`).
    let account = futures_block_on(state.run(async move {
        let address = kastell_core::account::EmailAddress::parse(&email).unwrap();
        core.add_password_account(address, session_url, email, password).await
    }))
    .expect("signing in to the Stalwart test server");
    Some((state, account))
}

/// Waits for a core task. A task that panics never reports back (the app
/// does not wake GPUI from a dying task), so give up after two minutes
/// instead of hanging the whole test run.
#[track_caller]
fn futures_block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    let caller = std::panic::Location::caller();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        assert!(std::time::Instant::now() < deadline, "a core task never finished (from {caller}); did it panic?");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Tests that change whom something is shared with run one at a time:
/// the server updates the other user's access for each change.
static SHARING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn sharing_lock() -> std::sync::MutexGuard<'static, ()> {
    SHARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// New mail is announced while Kastell is in the background, and the
/// notification opens the conversation.
/// Puts a message from Grace into the inbox, as if it had arrived.
fn deliver(state: &AppState, account: &kastell_core::account::Account, inbox: &str, subject: &str) {
    let core = state.core.clone();
    futures_block_on(state.run({
        let (account, inbox, subject) = (account.clone(), inbox.to_owned(), subject.to_owned());
        async move {
            let client = core.connect(&account).await.unwrap();
            let create = serde_json::json!({"accountId": client.mail_account_id().unwrap(), "create": {"e": {
                "mailboxIds": {inbox: true},
                "from": [{"name": "Grace", "email": "grace@kastell.test"}],
                "subject": subject,
                "receivedAt": jiff::Timestamp::now().to_string(),
                "bodyStructure": {"type": "text/plain", "partId": "1"},
                "bodyValues": {"1": {"value": "neu"}}
            }}});
            let call = kastell_core::jmap::MethodCall("Email/set".into(), create, "c".into());
            client.call(&["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"], &[call]).await.unwrap();
        }
    }));
}

/// A release channel that offers `offered`, for a copy of version `current`.
fn update_server(
    state: &AppState,
    offered: &str,
    current: &str,
) -> (wiremock::MockServer, kastell_desktop::update::UpdateSource) {
    let offered = offered.to_owned();
    let server = futures_block_on(state.run(async move {
        let server = wiremock::MockServer::start().await;
        let package = format!("{}/kastell-package", server.uri());
        let signature = include_str!("fixtures/update-package.bin.sig").trim();
        let platforms: serde_json::Map<String, serde_json::Value> =
            ["linux-x86_64", "linux-aarch64", "macos-x86_64", "macos-aarch64", "windows-x86_64", "windows-aarch64"]
                .into_iter()
                .map(|p| {
                    (p.to_owned(), serde_json::json!({ "url": package, "signature": signature, "format": "nsis" }))
                })
                .collect();
        wiremock::Mock::given(wiremock::matchers::path("/latest.json"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "version": offered, "platforms": platforms })),
            )
            .mount(&server)
            .await;
        server
    }));
    let source = kastell_desktop::update::UpdateSource {
        manifest: format!("{}/latest.json", server.uri()).parse().unwrap(),
        public_key: include_str!("fixtures/update-test-key.pub").trim().to_owned(),
        current_version: current.parse().unwrap(),
        check_limit: std::time::Duration::from_secs(30),
    };
    (server, source)
}

/// The [`accessibility_problems`] below the title bar. On Windows and macOS
/// Kastell draws a bar whose buttons belong to the system and are out of
/// Tab's reach.
fn content_accessibility_problems(window: &Window, view: &str) -> Vec<String> {
    let mut problems = accessibility_problems(window, view);
    problems.retain(|problem| !problem.contains("Name(\"title-bar\")"));
    problems
}

/// Problems a screen reader or keyboard user would meet in the current
/// frame: controls without an accessible name or out of the keyboard's
/// reach, and observed elements without a role.
fn accessibility_problems(window: &Window, view: &str) -> Vec<String> {
    use gpui_kit::test::TestQueryExt;
    const NAMED: &[Role] = &[
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::Switch,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::SearchInput,
        Role::ComboBox,
        Role::MenuItem,
        Role::MenuItemCheckBox,
        Role::MenuItemRadio,
        Role::Link,
        Role::Tab,
        Role::TreeItem,
        Role::ListItem,
        Role::ListBoxOption,
        Role::Dialog,
        Role::AlertDialog,
        Role::Menu,
        Role::Tree,
        Role::List,
        Role::RadioGroup,
        Role::Navigation,
        Role::Image,
    ];
    const OPERABLE: &[Role] = &[
        Role::Button,
        Role::CheckBox,
        Role::RadioButton,
        Role::Switch,
        Role::TextInput,
        Role::MultilineTextInput,
        Role::SearchInput,
        Role::ComboBox,
        Role::MenuItem,
        Role::MenuItemCheckBox,
        Role::MenuItemRadio,
        Role::Link,
        Role::Tab,
        Role::TreeItem,
        Role::ListBoxOption,
    ];
    window
        .elements()
        .into_iter()
        .filter(|element| element.visible())
        // The command palette's list is gpui-component's own; the dialog
        // around it is Kastell's and is checked.
        .filter(|element| !element.path().contains(&"gpui_component::command::command::Command".into()))
        // A text field's frame takes its semantics from the editor inside it;
        // looking it up by ID resolves them.
        .map(|element| match (element.role(), element.path().last()) {
            (None, Some(id)) => {
                window.find_all(id.clone()).into_iter().find(|found| found.path() == element.path()).unwrap_or(element)
            }
            _ => element,
        })
        .filter_map(|element| {
            let unnamed = element.label().is_none_or(|label| label.trim().is_empty());
            match element.role() {
                None => Some(format!("{view}: no role: {:?}", element.path())),
                Some(role) if NAMED.contains(&role) && unnamed => {
                    Some(format!("{view}: {role:?} without a name: {:?}", element.path()))
                }
                // A focus binding Kastell does not track itself shows as an
                // error here, which still means the keyboard reaches it.
                Some(role)
                    if OPERABLE.contains(&role)
                        && element.disabled() != Some(true)
                        && matches!(element.try_focused(), Ok(None)) =>
                {
                    Some(format!("{view}: {role:?} not reachable with the keyboard: {:?}", element.path()))
                }
                _ => None,
            }
        })
        .collect()
}
