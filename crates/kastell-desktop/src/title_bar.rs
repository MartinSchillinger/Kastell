//! Kastell's own title bar, in the colors of the theme instead of the
//! system's.
//!
//! On Windows the bar draws minimize, maximize and close itself; the system
//! still handles them, so snapping and the close request work as usual. On
//! macOS the traffic lights stay and sit on the themed bar. On Linux the
//! window asks for client-side decorations; where the desktop insists on its
//! own frame, Kastell shows no second bar.

use gpui_kit::component::{ActiveTheme, TitleBar};
use gpui_kit::{
    AnyElement, Context, Decorations, IntoElement, ParentElement, Role, Styled, TestSupportExt, TitlebarOptions,
    Window, WindowDecorations, WindowOptions, div, prelude::*,
};

use crate::i18n::t;
use crate::main_window::MainWindow;

/// The window options for a window with Kastell's title bar.
pub fn window_options(title: gpui_kit::SharedString) -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions { title: Some(title), ..TitleBar::title_bar_options() }),
        window_decorations: cfg!(target_os = "linux").then_some(WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// Whether Kastell draws the title bar itself in this window.
pub fn is_drawn(window: &Window) -> bool {
    !cfg!(target_os = "linux") || matches!(window.window_decorations(), Decorations::Client { .. })
}

/// The bar across the top of the main window, or nothing where the desktop
/// draws its own.
pub fn render(window: &mut Window, cx: &mut Context<MainWindow>) -> Option<AnyElement> {
    if !is_drawn(window) {
        return None;
    }
    let theme = cx.theme();
    let (background, border, muted) = (theme.title_bar, theme.title_bar_border, theme.muted_foreground);
    let title = t(cx, "app-title");
    let view = cx.entity().downgrade();
    Some(
        TitleBar::new()
            .bg(background)
            .border_color(border)
            // Linux: the close button asks first, like closing from the
            // system, instead of removing the window right away.
            .on_close_window(move |_, window, cx| {
                let close = view.update(cx, |main, cx| crate::closing::should_close(main, window, cx)).unwrap_or(true);
                if close {
                    window.remove_window();
                }
            })
            .child(
                div()
                    .id("window-title")
                    .role(Role::Heading)
                    .test_support()
                    .aria_label(title.clone())
                    .text_sm()
                    .text_color(muted)
                    .child(title),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_asks_for_a_themed_title_bar() {
        let options = window_options("Kastell".into());
        let titlebar = options.titlebar.unwrap();
        assert_eq!(titlebar.title.as_deref(), Some("Kastell"), "the taskbar still shows the name");
        assert!(titlebar.appears_transparent);
        assert!(options.app_owns_titlebar_drag);
        assert_eq!(options.window_decorations.is_some(), cfg!(target_os = "linux"));
    }
}
