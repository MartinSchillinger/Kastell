//! Light and dark appearance.
//!
//! Kastell follows the operating system: the theme is set from the window's
//! appearance at start and updated whenever the system setting changes.
//! Views take every color from `cx.theme()`, never from literals.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Image, ImageFormat, Subscription, Window, WindowAppearance};

static LOGO_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/logo-light.png").to_vec()))
});
static LOGO_DARK: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/logo-dark.png").to_vec())));

/// The Kastell logo with its wordmark, in the variant that reads well on the
/// given theme: dark lettering in light mode, light lettering in dark mode.
pub fn logo(mode: ThemeMode) -> Arc<Image> {
    if mode.is_dark() { LOGO_DARK.clone() } else { LOGO_LIGHT.clone() }
}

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

    #[test]
    fn logo_follows_the_theme() {
        let light = logo(ThemeMode::Light);
        let dark = logo(ThemeMode::Dark);
        assert_eq!(light.format(), ImageFormat::Png);
        assert_ne!(light.bytes(), dark.bytes());
        assert_eq!(logo(ThemeMode::Dark).bytes(), dark.bytes());
    }
}
