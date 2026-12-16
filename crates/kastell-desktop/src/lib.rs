//! The Kastell desktop app, built with GPUI.
//!
//! Views only render state and forward user actions. Network and storage
//! work happens in `kastell-core`, on a Tokio runtime next to the GPUI
//! event loop (see [`state`]).

pub mod account_settings;
pub mod add_account;
pub mod compose_view;
pub mod flow;
pub mod format;
pub mod i18n;
pub mod mail_view;
pub mod main_window;
pub mod reader;
pub mod state;
pub mod theme;

use gpui_kit::{App, AppContext, Bounds, WindowBounds, WindowOptions, px, size};

/// Registers globals and opens the main window. Shared by `main` and tests.
pub fn init(cx: &mut App, state: state::AppState) {
    gpui_kit::init(cx);
    cx.set_global(i18n::I18n::from_system());
    cx.set_global(state);
}

pub fn open_main_window(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui_kit::TitlebarOptions { title: Some(i18n::t(cx, "app-title")), ..Default::default() }),
        ..Default::default()
    };
    let opening =
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| main_window::MainWindow::new(window, cx)));
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            eprintln!("{}", window_error_hint(&format!("{error:#}")));
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

/// Explains a failure to open the window, which on Linux is almost always a
/// missing graphics driver.
pub fn window_error_hint(error: &str) -> String {
    let mut text = format!("Kastell could not open its window: {error}");
    if cfg!(target_os = "linux") {
        text.push_str(
            "\n\nKastell draws with Vulkan. Without a GPU driver (for example in WSL or a virtual machine), \
             install Mesa's Vulkan drivers, which include a software renderer:\n  \
             Debian/Ubuntu: sudo apt install mesa-vulkan-drivers\n  \
             Fedora: sudo dnf install mesa-vulkan-drivers\n  \
             Arch: sudo pacman -S vulkan-swrast\n\
             Check with: vulkaninfo --summary",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_error_names_the_cause() {
        let hint = super::window_error_hint("no suitable adapter");
        assert!(hint.contains("no suitable adapter"));
        if cfg!(target_os = "linux") {
            assert!(hint.contains("mesa-vulkan-drivers"));
        }
    }
}
