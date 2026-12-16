//! Light and dark appearance.
//!
//! Kastell follows the operating system: the theme is set from the window's
//! appearance at start and updated whenever the system setting changes.
//! Views take every color from `cx.theme()`, never from literals.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Subscription, Window, WindowAppearance};

/// Maps the system appearance to the theme mode.
pub fn mode_for(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
    }
}

/// Applies the current system appearance and keeps following it.
pub fn follow_system(window: &mut Window, cx: &mut App) -> Subscription {
    Theme::change(mode_for(window.appearance()), Some(window), cx);
    window.observe_window_appearance(|window, cx| {
        Theme::change(mode_for(window.appearance()), Some(window), cx);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_appearances() {
        assert!(mode_for(WindowAppearance::Dark).is_dark());
        assert!(mode_for(WindowAppearance::VibrantDark).is_dark());
        assert!(!mode_for(WindowAppearance::Light).is_dark());
        assert!(!mode_for(WindowAppearance::VibrantLight).is_dark());
    }
}
