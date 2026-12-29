//! The Kastell desktop app, built with GPUI.
//!
//! Views only render state and forward user actions. Network and storage
//! work happens in `kastell-core`, on a Tokio runtime next to the GPUI
//! event loop (see [`state`]).

pub mod a11y;
pub mod access_keys;
pub mod account_settings;
pub mod add_account;
pub mod assets;
pub mod autostart;
pub mod background;
pub mod calendar_period;
pub mod calendar_settings;
pub mod calendar_view;
pub mod clipboard;
pub mod clock;
pub mod closing;
pub mod commands;
pub mod compose_view;
pub mod connection_settings;
pub mod contacts_view;
pub mod default_mail;
pub mod encryption_settings;
pub mod file_picker;
pub mod files_view;
pub mod flow;
pub mod folder_name;
pub mod format;
pub mod global_search;
pub mod i18n;
pub mod incoming;
pub mod instance;
pub mod language_settings;
pub mod layout;
pub mod list_selection;
pub mod list_settings;
pub mod loading;
pub mod logging;
pub mod mail_rules;
pub mod mail_view;
pub mod main_window;
pub mod message_body;
pub mod modal;
#[cfg(any(windows, test))]
pub mod notification_icon;
pub mod notifications;
pub mod open_files;
pub mod page_scroll;
pub mod printing;
pub mod reader;
pub mod recipient_field;
pub mod remote_images;
pub mod rich_text;
pub mod security_settings;
pub mod settings_change;
pub mod settings_file;
pub mod share_folder;
pub mod shortcut_settings;
pub mod sidebar_settings;
pub mod startup_error;
pub mod state;
pub mod text_size;
pub mod theme;
pub mod theme_settings;
pub mod themes;
pub mod title_bar;
pub mod toast;
pub mod tray;
pub mod undelivered;
pub mod unreadable;
pub mod update;

use std::time::Duration;

use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Global, QuitMode, TaskExt, WeakEntity, Window, WindowBounds,
    WindowOptions, px, size,
};

use compose_view::ComposeMode;
use main_window::MainWindow;
use settings_file::SettingsFile;
use tray::TrayEvent;

/// Window class on Linux, the name of the desktop file the packages install.
pub const APP_ID: &str = "kastell";

/// Registers globals, with what the user chose in `settings`.
pub fn init(cx: &mut App, state: state::AppState, settings: &SettingsFile) {
    gpui_kit::init(cx);
    if let Some(problem) = settings.settle() {
        with_window_soon(cx, move |cx| settings_file::report(&problem, cx));
    }
    cx.set_global(settings.clone());
    cx.set_global(settings.load::<theme::AppearanceSetting>());
    cx.set_global(settings.load::<text_size::TextSizeSetting>());
    cx.set_global(themes::ThemeLibrary::load(themes::ThemeLibrary::default_dir(), settings));
    cx.set_global(settings.load::<list_settings::ListSettings>());
    cx.set_global(settings.load::<layout::PaneWidths>());
    cx.set_global(settings.load::<layout::NavigationBar>());
    cx.set_global(settings.load::<sidebar_settings::SidebarSettings>());
    cx.set_global(settings.load::<calendar_settings::CalendarSettings>());
    cx.set_global(settings.load::<closing::WindowSettings>());
    cx.set_global(settings.load::<logging::LogSettings>());
    cx.set_global(settings.load::<shortcut_settings::ShortcutSettings>());
    language_settings::init(settings, cx);
    remote_images::install(&state, cx);
    clipboard::init(cx);
    state.report_crashes(cx);
    cx.set_global(state);
    cx.set_app_identity(IDENTIFIER, "Kastell");
    commands::bind_keys(cx);
    access_keys::init(cx);
    notifications::ask_service(cx);
    cx.on_app_quit(|cx| {
        layout::save_now(cx);
        open_files::remove_all(cx);
        async {}
    })
    .detach();
}

/// The app's identity towards the system, as in the installers.
pub const IDENTIFIER: &str = "io.github.martinschillinger.kastell";

/// The open main window, if there is one.
pub struct MainWindowHandle(pub Option<(AnyWindowHandle, WeakEntity<MainWindow>)>);

impl Global for MainWindowHandle {}

pub fn open_main_window(cx: &mut App) {
    open_main_window_then(cx, |_, _, _| {});
}

/// Does something in the main window if it is open, without bringing it to
/// the front.
pub fn update_main_window(cx: &mut App, work: impl FnOnce(&mut MainWindow, &mut Context<MainWindow>)) {
    let main = cx.try_global::<MainWindowHandle>().and_then(|h| h.0.as_ref()).and_then(|(_, view)| view.upgrade());
    if let Some(main) = main {
        main.update(cx, work);
    }
}

/// Brings the main window to the front, opening it if Kastell runs without
/// one, and then does `then` in it.
pub fn with_main_window(
    cx: &mut App,
    then: impl FnOnce(&mut MainWindow, &mut Window, &mut Context<MainWindow>) + 'static,
) {
    if let Some((handle, view)) = cx.try_global::<MainWindowHandle>().and_then(|h| h.0.clone())
        && let Some(view) = view.upgrade()
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        handle.update(cx, |_, window, cx| view.update(cx, |main, cx| then(main, window, cx))).ok();
        return;
    }
    open_main_window_then(cx, then);
}

fn open_main_window_then(
    cx: &mut App,
    then: impl FnOnce(&mut MainWindow, &mut Window, &mut Context<MainWindow>) + 'static,
) {
    let bounds = Bounds::centered(None, size(px(1440.), px(880.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: layout::min_window_size(),
        // Matches the installed `kastell.desktop`, so Linux desktops show the
        // Kastell icon for the window.
        app_id: Some(APP_ID.into()),
        // Kastell draws the title bar itself, in the colors of the theme.
        ..title_bar::window_options(i18n::t(cx, "app-title"))
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| MainWindow::new(window, cx)));
    cx.spawn(async move |cx| {
        let (handle, view) = opening.await?;
        cx.update(show_waiting);
        handle.update(cx, |_, window, cx| view.update(cx, |main, cx| then(main, window, cx)))
    })
    .detach_and_log_err(cx);
}

/// How often and how long Kastell looks for a tray after the system started
/// it: it may be up before the part of the desktop that shows the icons.
const TRAY_RETRY: Duration = Duration::from_secs(1);
const TRAY_RETRIES: usize = 20;

/// Begins what the user sees of Kastell: the window or, if the system
/// started it and the user wants that, only the icon in the tray.
pub fn launch(by_system: bool, cx: &mut App) {
    launch_with(by_system, start_tray, cx);
}

/// Like [`launch`], with a stand-in for [`start_tray`] in tests.
pub fn launch_with(by_system: bool, mut start_tray: impl FnMut(&mut App) -> bool + 'static, cx: &mut App) {
    let without_window = by_system && autostart::starts_in_tray(cx);
    let has_tray = start_tray(cx);
    if !without_window {
        open_main_window(cx);
    } else if has_tray {
        background::start(cx);
    }
    if has_tray || !by_system {
        return;
    }
    cx.spawn(async move |cx| {
        let mut has_tray = false;
        for _ in 0..TRAY_RETRIES {
            cx.background_executor().timer(TRAY_RETRY).await;
            has_tray = cx.update(&mut start_tray);
            if has_tray {
                break;
            }
        }
        cx.update(|cx| {
            // The user may have opened the window meanwhile.
            if !without_window || has_main_window(cx) {
                return;
            }
            if has_tray {
                background::start(cx);
            } else {
                // Nobody would know that Kastell runs, or could quit it.
                open_main_window(cx);
            }
        });
    })
    .detach();
}

fn has_main_window(cx: &App) -> bool {
    cx.try_global::<MainWindowHandle>().and_then(|h| h.0.as_ref()).is_some_and(|(_, view)| view.upgrade().is_some())
}

/// Takes the later starts of Kastell (for example a click on a `mailto:`
/// link) for as long as Kastell runs, with or without its window: each one
/// brings the window to the front, opening it again if it was closed.
pub fn serve_launches(mut requests: instance::Requests, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(args) = requests.recv().await {
            // The user was faster than the system: Kastell runs already.
            if autostart::is_by_system(&args) {
                continue;
            }
            cx.update(|cx| with_main_window(cx, move |main, window, cx| main.handle_launch(&args, window, cx)));
        }
    })
    .detach();
}

/// Says so once when Kastell crashed last time, after the window is open.
pub fn announce_crashes(cx: &mut App) {
    if logging::new_crashes(&logging::default_dir()).is_empty() {
        return;
    }
    with_window_soon(cx, |cx| toast::error(i18n::t(cx, "crash-last-time"), cx));
}

type Work = Box<dyn FnOnce(&mut App)>;

/// Messages that wait for the main window.
#[derive(Default)]
struct WaitingForWindow(Vec<Work>);

impl Global for WaitingForWindow {}

/// Does something a moment after the start, when there is a window for
/// messages. While Kastell runs only in the tray, that waits until the user
/// opens the window.
fn with_window_soon(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let timer = cx.background_executor().timer(Duration::from_secs(1));
    cx.spawn(async move |cx| {
        timer.await;
        cx.update(|cx| {
            if has_main_window(cx) {
                then(cx);
            } else {
                when_window_opens(cx, then);
            }
        });
    })
    .detach();
}

/// Does something once the user opens the next window.
fn when_window_opens(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    cx.default_global::<WaitingForWindow>().0.push(Box::new(then));
}

fn show_waiting(cx: &mut App) {
    if cx.has_global::<WaitingForWindow>() {
        for then in std::mem::take(&mut cx.global_mut::<WaitingForWindow>().0) {
            then(cx);
        }
    }
}

/// Puts Kastell into the tray, where the desktop has one. From then on,
/// closing the window keeps Kastell running in the background, and the
/// tray's menu quits it. Returns whether there is a tray.
pub fn start_tray(cx: &mut App) -> bool {
    let Some(mut events) = tray::start(cx) else { return false };
    cx.set_global(closing::RunsInTray);
    cx.set_quit_mode(QuitMode::Explicit);
    // The window may have been there first.
    update_main_window(cx, |main, cx| main.count_unread(cx));
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.set_global(MainWindowHandle(None));
            background::start(cx);
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Some(event) = events.recv().await {
            cx.update(|cx| match event {
                TrayEvent::Open => with_main_window(cx, |_, _, _| {}),
                TrayEvent::Compose => {
                    with_main_window(cx, |main, window, cx| main.compose(ComposeMode::New, window, cx));
                }
                TrayEvent::Quit => closing::quit(cx),
            });
        }
    })
    .detach();
    true
}
