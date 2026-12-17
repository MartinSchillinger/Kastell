//! The Kastell desktop app, built with GPUI.
//!
//! Views only render state and forward user actions. Network and storage
//! work happens in `kastell-core`, on a Tokio runtime next to the GPUI
//! event loop (see [`state`]).

pub mod a11y;
pub mod account_settings;
pub mod add_account;
pub mod assets;
pub mod calendar_view;
pub mod commands;
pub mod compose_view;
pub mod contacts_view;
pub mod flow;
pub mod format;
pub mod i18n;
pub mod instance;
pub mod list_settings;
pub mod mail_rules;
pub mod mail_view;
pub mod main_window;
pub mod notifications;
pub mod reader;
pub mod state;
pub mod theme;
pub mod update;

use gpui_kit::{App, AppContext, Bounds, TaskExt, WindowBounds, WindowOptions, px, size};

/// Window class on Linux, the name of the desktop file the packages install.
pub const APP_ID: &str = "kastell";

/// Registers globals and opens the main window. Shared by `main` and tests.
pub fn init(cx: &mut App, state: state::AppState) {
    gpui_kit::init(cx);
    cx.set_global(theme::AppearanceSetting::load(theme::AppearanceSetting::default_path()));
    cx.set_global(list_settings::ListSettings::load(list_settings::ListSettings::default_path()));
    cx.set_global(i18n::I18n::from_system());
    cx.set_global(state);
    cx.set_app_identity(IDENTIFIER, "Kastell");
    commands::bind_keys(cx);
}

/// The app's identity towards the system, as in the installers.
pub const IDENTIFIER: &str = "io.github.martinschillinger.kastell";

pub fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui_kit::TitlebarOptions { title: Some(i18n::t(cx, "app-title")), ..Default::default() }),
        // Matches the installed `kastell.desktop`, so Linux desktops show the
        // Kastell icon for the window.
        app_id: Some(APP_ID.into()),
        ..Default::default()
    };
    gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| main_window::MainWindow::new(window, cx)))
        .detach_and_log_err(cx);
}
