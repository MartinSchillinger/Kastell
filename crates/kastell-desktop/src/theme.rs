//! Light and dark appearance, and the design tokens of the Kastell look.
//!
//! The colors, font size and corner radii live in `assets/kastell-theme.json`:
//! dark blue from the logo as the accent, gold for highlights such as flags.
//! Views take every color from `cx.theme()`, never from literals; the few
//! sizes that are not part of the theme file are the constants below.
//!
//! Kastell follows the operating system by default. The user can pin light
//! or dark instead.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::theme::{Theme, ThemeConfig, ThemeMode, ThemeSet};
use gpui_kit::{App, Global, Hsla, Image, ImageFormat, Pixels, Rems, Subscription, Window, WindowAppearance, px};

use crate::settings_file::{self, Section, Setting};
use crate::text_size::{self, sized};

/// Width of the navigation bar on the far left.
pub const RAIL_WIDTH: Rems = sized(56.);
/// Its width while it also shows the names of its entries.
pub const RAIL_WIDTH_OPEN: Rems = sized(160.);
/// Diameter of the sender avatars in the message list and reader.
pub const AVATAR_SIZE: Rems = sized(36.);
/// Width of the accent stripe in front of the open row of a list.
pub const OPEN_STRIPE: Pixels = px(3.);
/// Diameter of the dot in front of an unread conversation.
pub const UNREAD_DOT: Rems = sized(8.);
/// Opacity of the sender avatar of a conversation that was read.
pub const READ_AVATAR_OPACITY: f32 = 0.6;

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

/// The user's appearance choice.
#[derive(Debug, Clone, Default)]
pub struct AppearanceSetting {
    pub appearance: Appearance,
}

impl Global for AppearanceSetting {}

impl Setting for AppearanceSetting {
    const SECTION: &'static str = "appearance";

    fn read(section: &Section) -> Self {
        Self { appearance: section.text("mode").and_then(Appearance::parse).unwrap_or_default() }
    }

    fn write(&self, section: &mut Section) {
        section.set("mode", self.appearance.as_str());
    }
}

/// The current appearance choice.
pub fn appearance(cx: &App) -> Appearance {
    settings_file::get::<AppearanceSetting>(cx).appearance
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
    let theme = Theme::global(cx);
    let config = if mode.is_dark() { theme.dark_theme.clone() } else { theme.light_theme.clone() };
    text_size::scale_theme(&config, cx);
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

/// Switches to another appearance and remembers it. Returns whether it is
/// saved.
pub fn set_appearance(appearance: Appearance, window: &mut Window, cx: &mut App) -> bool {
    let saved = settings_file::update::<AppearanceSetting>(cx, |setting| setting.appearance = appearance);
    apply(window, cx);
    saved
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

/// What picking a theme led to.
#[derive(Debug, Clone, Copy)]
pub struct Picked {
    /// Whether the theme shows now.
    pub shown: bool,
    /// Whether all of it is saved. If not, the user has been told.
    pub saved: bool,
}

/// Picks a theme for its mode and shows it. If the user pinned the other
/// mode, the pin moves along, since picking a theme means wanting to see it;
/// while Kastell follows the system, it keeps doing so.
pub fn pick_theme(id: &str, window: &mut Window, cx: &mut App) -> Result<Picked, crate::themes::ThemeError> {
    crate::themes::ensure_library(cx);
    let mode = crate::themes::library(cx).get(id).ok_or(crate::themes::ThemeError::Unknown)?.mode();
    cx.global_mut::<crate::themes::ThemeLibrary>().select(id)?;
    let pinned = appearance(cx);
    let mut saved = true;
    if pinned != Appearance::System && pinned.mode(window.appearance()).is_dark() != mode.is_dark() {
        saved = set_appearance(if mode.is_dark() { Appearance::Dark } else { Appearance::Light }, window, cx);
    }
    refresh(window, cx);
    Ok(Picked { shown: current_mode(window, cx).is_dark() == mode.is_dark(), saved })
}

/// A background color for a sender's avatar. The same sender always gets
/// the same one of the theme's five avatar colors.
pub fn avatar_color(theme: &Theme, key: &str) -> Hsla {
    let palette = [theme.chart_1, theme.chart_2, theme.chart_3, theme.chart_4, theme.chart_5];
    // FNV-1a: stable across runs and platforms, unlike the std hasher.
    let hash = key.to_lowercase().bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    palette[hash as usize % palette.len()]
}

/// The color of the sender and subject of a conversation that was read:
/// between the text color and the muted color, so that it steps back behind
/// unread ones and still reads better than the preview below it.
pub fn read_text(theme: &Theme) -> Hsla {
    theme.foreground.blend(theme.muted_foreground.opacity(0.6))
}

/// The background of an unread conversation, a hint of the accent color. It
/// stays weaker than the tint of pinned rows, because often most of the list
/// is unread.
pub fn unread_tint(theme: &Theme) -> Hsla {
    theme.primary.opacity(0.04)
}

/// The least contrast of the row whose content is shown with the list behind
/// it. A row under the mouse stays below 1.15 in every built-in theme.
const OPEN_ROW_CONTRAST: f32 = 1.35;

/// The background of the row whose content is shown next to the list. Themes
/// choose their color for it, but many choose one that hardly differs from
/// the list. It then moves toward the color of the stripe in front of the
/// row until it stands out.
pub fn open_row(theme: &Theme) -> Hsla {
    // An imported theme may leave the stripe invisible.
    let stripe = theme.background.blend(theme.list_active_border);
    let accent = if contrast(stripe, theme.background) >= OPEN_ROW_CONTRAST { stripe } else { theme.foreground };
    stand_out(theme.list_active, theme.background, accent, OPEN_ROW_CONTRAST)
}

/// The sender and subject on [`open_row`].
pub fn open_row_text(theme: &Theme) -> Hsla {
    readable(theme.foreground, open_row(theme), theme)
}

/// The preview and date on [`open_row`]: they step back behind the sender,
/// but [`Theme::muted_foreground`] would be hard to read there.
pub fn open_row_muted(theme: &Theme) -> Hsla {
    let text = open_row_text(theme);
    stand_out(text.blend(theme.muted_foreground.opacity(0.4)), open_row(theme), text, 4.)
}

/// The least contrast of the open folder with the sidebar: more than that of
/// the open row, because folders under the mouse stand out more, too.
const CURRENT_PLACE_CONTRAST: f32 = 1.5;

/// The background of the one entry of the sidebar that says which folder is
/// open. Like [`open_row`], it stands out in every theme.
pub fn current_place(theme: &Theme) -> Hsla {
    let accent = if contrast(theme.primary, theme.sidebar) >= CURRENT_PLACE_CONTRAST {
        theme.primary
    } else {
        theme.sidebar_foreground
    };
    stand_out(theme.sidebar_accent, theme.sidebar, accent, CURRENT_PLACE_CONTRAST)
}

/// The text on [`current_place`].
pub fn current_place_text(theme: &Theme) -> Hsla {
    readable(theme.sidebar_accent_foreground, current_place(theme), theme)
}

/// `text`, darker in a light theme and lighter in a dark one if it takes
/// that to read it on `behind`.
fn readable(text: Hsla, behind: Hsla, theme: &Theme) -> Hsla {
    let extreme = if theme.mode.is_dark() { gpui_kit::white() } else { gpui_kit::black() };
    stand_out(text, behind, extreme, 4.5)
}

/// `color`, with as much of `accent` as it takes to reach the contrast
/// `least` with `behind`.
fn stand_out(color: Hsla, behind: Hsla, accent: Hsla, least: f32) -> Hsla {
    let color = behind.blend(color);
    let mixed = |step: u8| color.blend(accent.opacity(f32::from(step) / 100.));
    (0..=100).map(mixed).find(|color| contrast(*color, behind) >= least).unwrap_or_else(|| mixed(100))
}

/// The contrast between two opaque colors, as WCAG 2 defines it.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let luminance = |color: Hsla| {
        let color = gpui_kit::Rgba::from(color);
        let linear = |c: f32| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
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
    fn read_and_unread_conversations_differ_and_stay_readable_in_every_theme() {
        for entry in crate::themes::ThemeLibrary::built_in().themes() {
            let (theme, name) = (crate::themes::resolve(&entry.config), entry.name());
            let read = contrast(read_text(&theme), theme.background);
            let unread_background = theme.background.blend(unread_tint(&theme));
            let unread = contrast(theme.foreground, unread_background);
            assert!(read > contrast(theme.muted_foreground, theme.background), "{name}: fainter than the preview");
            assert!(read >= 3.5, "{name}: a read row has a contrast of {read}");
            assert!(unread >= read * 1.2, "{name}: {unread} for unread rows, {read} for read ones");
            assert!(contrast(theme.primary, unread_background) >= 3., "{name}: the dot is hard to see");
        }
    }

    #[test]
    fn the_open_row_stands_out_and_stays_readable_in_every_theme() {
        for entry in crate::themes::ThemeLibrary::built_in().themes() {
            let (theme, name) = (crate::themes::resolve(&entry.config), entry.name());
            let open = open_row(&theme);
            let others = [
                ("a plain", theme.background),
                ("a hovered", theme.background.blend(theme.list_hover)),
                ("an unread", theme.background.blend(unread_tint(&theme))),
                ("a suggested", theme.background.blend(theme.popover)),
            ];
            for (what, other) in others {
                let contrast = contrast(open, other);
                assert!(contrast >= 1.15, "{name}: a contrast of {contrast} with {what} row");
            }
            let (text, muted) = (contrast(open_row_text(&theme), open), contrast(open_row_muted(&theme), open));
            assert!(muted >= 3.9, "{name}: the preview has a contrast of {muted}");
            assert!(text >= muted * 1.1, "{name}: {text} for the text, {muted} for the preview");
            assert!(contrast(theme.list_active_border, open) >= 2., "{name}: the stripe is hard to see");
            assert!(contrast(theme.primary, open) >= 2., "{name}: the unread dot is hard to see");
        }
    }

    /// Imported themes may leave out the colors of the open row, or use
    /// the background itself.
    #[test]
    fn the_open_row_stands_out_whatever_a_theme_says() {
        for entry in crate::themes::ThemeLibrary::built_in().themes() {
            let mut theme = crate::themes::resolve(&entry.config);
            theme.list_active = theme.background;
            assert!(contrast(open_row(&theme), theme.background) >= OPEN_ROW_CONTRAST, "{}", entry.name());
            theme.list_active = theme.foreground.opacity(0.02);
            theme.list_active_border = theme.background;
            assert!(contrast(open_row(&theme), theme.background) >= OPEN_ROW_CONTRAST, "{}", entry.name());
        }
    }

    #[test]
    fn one_entry_of_the_sidebar_stands_out_in_every_theme() {
        for entry in crate::themes::ThemeLibrary::built_in().themes() {
            let name = entry.name();
            let mut theme = crate::themes::resolve(&entry.config);
            let (place, text) = (current_place(&theme), current_place_text(&theme));
            let hover = contrast(theme.sidebar.blend(theme.secondary), theme.sidebar);
            let strong = contrast(place, theme.sidebar);
            assert!(strong >= hover * 1.1, "{name}: {strong} for the open folder, {hover} for a hovered one");
            assert!(contrast(text, place) >= 4.5, "{name}: the open folder is hard to read");
            assert!(contrast(theme.primary, theme.sidebar) >= 2., "{name}: the hint is hard to see");
            // Imported themes may choose no color of their own.
            theme.sidebar_accent = theme.sidebar;
            assert!(contrast(current_place(&theme), theme.sidebar) >= CURRENT_PLACE_CONTRAST, "{name}");
        }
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
