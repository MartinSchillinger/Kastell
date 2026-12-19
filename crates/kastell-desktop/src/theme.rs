//! Light and dark appearance, and the design tokens of the Kastell look.
//!
//! The colors, font size and corner radii live in `assets/kastell-theme.json`:
//! dark blue from the logo as the accent, gold for highlights such as flags.
//! Views take every color from `cx.theme()`, never from literals; the few
//! sizes that are not part of the theme file are the constants below.
//!
//! Kastell follows the operating system by default. The user can pin light
//! or dark instead; that choice is kept in a small file next to the database.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use gpui_kit::{App, Global, Hsla, Image, ImageFormat, Pixels, Subscription, Window, WindowAppearance, px};

/// Width of the navigation bar on the far left.
pub const RAIL_WIDTH: Pixels = px(56.);
/// Diameter of the sender avatars in the message list and reader.
pub const AVATAR_SIZE: Pixels = px(36.);
/// Width of the accent stripe that marks the selected conversation.
pub const SELECTED_STRIPE: Pixels = px(3.);

static THEMES: &str = include_str!("../assets/kastell-theme.json");

static LOGO_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/logo-light.png").to_vec()))
});
static LOGO_DARK: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/logo-dark.png").to_vec())));
static MARK_LIGHT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/mark-light.png").to_vec()))
});
static MARK_DARK: LazyLock<Arc<Image>> =
    LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/mark-dark.png").to_vec())));

/// The Kastell logo with its wordmark, in the variant that reads well on the
/// given theme: dark lettering in light mode, light lettering in dark mode.
pub fn logo(mode: ThemeMode) -> Arc<Image> {
    if mode.is_dark() { LOGO_DARK.clone() } else { LOGO_LIGHT.clone() }
}

/// The castle mark alone, for the sidebar header.
pub fn logo_mark(mode: ThemeMode) -> Arc<Image> {
    if mode.is_dark() { MARK_DARK.clone() } else { MARK_LIGHT.clone() }
}

/// The light and dark Kastell themes.
pub fn themes() -> (ThemeConfig, ThemeConfig) {
    let set: ThemeSet = serde_json::from_str(THEMES).expect("assets/kastell-theme.json is valid");
    let mut light = None;
    let mut dark = None;
    for theme in set.themes {
        if theme.mode.is_dark() {
            dark = Some(theme);
        } else {
            light = Some(theme);
        }
    }
    (light.expect("a light theme"), dark.expect("a dark theme"))
}

/// Light, dark, or whatever the operating system uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn as_str(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == value.trim())
    }

    /// The theme mode for this choice, given the system appearance.
    pub fn mode(self, system: WindowAppearance) -> ThemeMode {
        match self {
            Appearance::System => mode_for(system),
            Appearance::Light => ThemeMode::Light,
            Appearance::Dark => ThemeMode::Dark,
        }
    }
}

/// The user's appearance choice, and where it is saved. Tests run without a
/// file, so their choice lasts only as long as the app.
#[derive(Debug, Clone, Default)]
pub struct AppearanceSetting {
    pub appearance: Appearance,
    pub path: Option<PathBuf>,
}

impl Global for AppearanceSetting {}

impl AppearanceSetting {
    /// Reads the saved choice; a missing or unreadable file means "system".
    pub fn load(path: PathBuf) -> Self {
        let appearance =
            std::fs::read_to_string(&path).ok().and_then(|value| Appearance::parse(&value)).unwrap_or_default();
        Self { appearance, path: Some(path) }
    }

    /// The file next to the database that keeps the choice.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("appearance")
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.appearance.as_str()) {
            tracing::warn!(%error, "could not save the appearance");
        }
    }
}

/// The current appearance choice.
pub fn appearance(cx: &App) -> Appearance {
    cx.try_global::<AppearanceSetting>().map(|s| s.appearance).unwrap_or_default()
}

/// Maps the system appearance to the theme mode.
pub fn mode_for(appearance: WindowAppearance) -> ThemeMode {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => ThemeMode::Light,
    }
}

/// Registers the themes picked for light and dark mode; the next
/// [`Theme::change`] loads them.
fn install(cx: &mut App) {
    crate::themes::ensure_library(cx);
    let library = crate::themes::library(cx);
    let light = library.active(ThemeMode::Light).config.clone();
    let dark = library.active(ThemeMode::Dark).config.clone();
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
}

fn apply(window: &mut Window, cx: &mut App) {
    let mode = appearance(cx).mode(window.appearance());
    Theme::change(mode, Some(window), cx);
}

/// Applies the Kastell theme in the chosen appearance and keeps following
/// the system while the choice is "system".
pub fn follow_system(window: &mut Window, cx: &mut App) -> Subscription {
    install(cx);
    apply(window, cx);
    window.observe_window_appearance(|window, cx| {
        if appearance(cx) == Appearance::System {
            apply(window, cx);
        }
    })
}

/// Switches to another appearance and remembers it.
pub fn set_appearance(appearance: Appearance, window: &mut Window, cx: &mut App) {
    let mut setting = cx.try_global::<AppearanceSetting>().cloned().unwrap_or_default();
    setting.appearance = appearance;
    setting.save();
    cx.set_global(setting);
    apply(window, cx);
}

/// Shows the picked themes again, after a theme was picked or edited.
pub fn refresh(window: &mut Window, cx: &mut App) {
    install(cx);
    apply(window, cx);
}

/// The mode Kastell shows right now.
pub fn current_mode(window: &Window, cx: &App) -> ThemeMode {
    appearance(cx).mode(window.appearance())
}

/// Picks a theme for its mode and shows it. If the user pinned the other
/// mode, the pin moves along, since picking a theme means wanting to see it;
/// while Kastell follows the system, it keeps doing so. Returns whether the
/// theme shows now.
pub fn pick_theme(id: &str, window: &mut Window, cx: &mut App) -> Result<bool, crate::themes::ThemeError> {
    crate::themes::ensure_library(cx);
    let mode = crate::themes::library(cx).get(id).ok_or(crate::themes::ThemeError::Unknown)?.mode();
    cx.global_mut::<crate::themes::ThemeLibrary>().select(id)?;
    let pinned = appearance(cx);
    if pinned != Appearance::System && pinned.mode(window.appearance()).is_dark() != mode.is_dark() {
        set_appearance(if mode.is_dark() { Appearance::Dark } else { Appearance::Light }, window, cx);
    }
    refresh(window, cx);
    Ok(current_mode(window, cx).is_dark() == mode.is_dark())
}

/// A background color for a sender's avatar. The same sender always gets
/// the same one of the theme's five avatar colors.
pub fn avatar_color(theme: &Theme, key: &str) -> Hsla {
    let palette = [theme.chart_1, theme.chart_2, theme.chart_3, theme.chart_4, theme.chart_5];
    // FNV-1a: stable across runs and platforms, unlike the std hasher.
    let hash = key.to_lowercase().bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    palette[hash as usize % palette.len()]
}

/// Up to two initials for an avatar: "Ada Lovelace" → "AL", "news@shop" → "N".
pub fn initials(name: &str) -> String {
    let name = name.split('@').next().unwrap_or_default();
    let mut words =
        name.split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-').filter(|w| !w.is_empty());
    let first = words.next().and_then(|w| w.chars().find(|c| c.is_alphanumeric()));
    let last = words.next_back().and_then(|w| w.chars().find(|c| c.is_alphanumeric()));
    first.into_iter().chain(last).flat_map(char::to_uppercase).collect()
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
    fn a_pinned_appearance_ignores_the_system() {
        assert!(Appearance::System.mode(WindowAppearance::Dark).is_dark());
        assert!(!Appearance::Light.mode(WindowAppearance::Dark).is_dark());
        assert!(Appearance::Dark.mode(WindowAppearance::Light).is_dark());
        for appearance in Appearance::ALL {
            assert_eq!(Appearance::parse(appearance.as_str()), Some(appearance));
        }
        assert_eq!(Appearance::parse("dark\n"), Some(Appearance::Dark));
        assert_eq!(Appearance::parse("lila"), None);
    }

    #[test]
    fn the_appearance_choice_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("appearance");
        assert_eq!(AppearanceSetting::load(path.clone()).appearance, Appearance::System);
        let setting = AppearanceSetting { appearance: Appearance::Dark, path: Some(path.clone()) };
        setting.save();
        assert_eq!(AppearanceSetting::load(path).appearance, Appearance::Dark);
    }

    #[test]
    fn both_themes_parse_with_the_logo_colors() {
        let (light, dark) = themes();
        assert!(!light.mode.is_dark());
        assert!(dark.mode.is_dark());
        assert_eq!(light.colors.primary.as_deref(), Some("#1d3461"));
        assert_eq!(light.colors.warning.as_deref(), Some("#e09c27"));
        assert_eq!(light.radius, Some(8));
        assert_eq!(dark.font_size, Some(14.));
    }

    #[test]
    fn avatars_get_stable_initials_and_colors() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("Hannah Maria Becker"), "HB");
        assert_eq!(initials("news@shop.example"), "N");
        assert_eq!(initials("t3n Newsletter"), "TN");
        assert_eq!(initials("ärger.mit-dir@x"), "ÄD");
        assert_eq!(initials(""), "");
        let theme = Theme::default();
        assert_eq!(avatar_color(&theme, "ada@example.org"), avatar_color(&theme, "ADA@example.org"));
    }

    #[test]
    fn logo_follows_the_theme() {
        let light = logo(ThemeMode::Light);
        let dark = logo(ThemeMode::Dark);
        assert_eq!(light.format(), ImageFormat::Png);
        assert_ne!(light.bytes(), dark.bytes());
        assert_eq!(logo(ThemeMode::Dark).bytes(), dark.bytes());
        assert_ne!(logo_mark(ThemeMode::Light).bytes(), logo_mark(ThemeMode::Dark).bytes());
    }
}
