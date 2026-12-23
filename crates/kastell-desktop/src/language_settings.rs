//! The language Kastell speaks: that of the system, or one the user picked
//! in the settings. Kept next to the database, like the other settings of
//! the app.

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Global, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, div, prelude::*, px,
};

use crate::a11y::Pressable;
use crate::account_settings::{settings_card, settings_page};
use crate::i18n::{self, I18n, LANGUAGES, Language, t, t_args};
use crate::main_window::MainWindow;
use crate::{toast, tray};

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LanguageChoice {
    /// The language of the system, or English if Kastell does not have it.
    #[default]
    System,
    Fixed(&'static Language),
}

impl LanguageChoice {
    /// Every choice, in the order the settings show them.
    pub fn all() -> impl Iterator<Item = Self> {
        std::iter::once(Self::System).chain(LANGUAGES.iter().map(Self::Fixed))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Fixed(language) => language.id,
        }
    }

    /// Anything unknown means the system's language, for example a language
    /// that only a newer Kastell has.
    pub fn parse(text: &str) -> Self {
        i18n::find_language(text.trim()).map_or(Self::System, Self::Fixed)
    }

    fn translations(self) -> I18n {
        match self {
            Self::System => I18n::from_system(),
            Self::Fixed(language) => I18n::new(language.id),
        }
    }
}

/// The choice, and where it is saved. Tests run without a file.
#[derive(Debug, Clone, Default)]
pub struct LanguageSettings {
    pub choice: LanguageChoice,
    pub path: Option<PathBuf>,
}

impl Global for LanguageSettings {}

impl LanguageSettings {
    /// Reads the saved choice; without one it is the system's language.
    pub fn load(path: PathBuf) -> Self {
        let choice = match std::fs::read_to_string(&path) {
            Ok(text) => LanguageChoice::parse(&text),
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(%error, "could not read the language setting");
                }
                LanguageChoice::System
            }
        };
        Self { choice, path: Some(path) }
    }

    /// The file next to the database that keeps the choice.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("language")
    }
}

/// Reads the saved choice and speaks that language from now on.
pub fn init(path: PathBuf, cx: &mut App) {
    let settings = LanguageSettings::load(path);
    cx.set_global(settings.choice.translations());
    cx.set_global(settings);
}

/// The current choice.
pub fn language_choice(cx: &App) -> LanguageChoice {
    cx.try_global::<LanguageSettings>().map(|s| s.choice).unwrap_or_default()
}

/// Switches all of Kastell to another language at once, and remembers it.
pub fn set_language(choice: LanguageChoice, cx: &mut App) {
    let mut settings = cx.try_global::<LanguageSettings>().cloned().unwrap_or_default();
    settings.choice = choice;
    cx.set_global(choice.translations());
    if let Some(path) = &settings.path
        && let Err(error) = std::fs::write(path, choice.as_str())
    {
        toast::error(t_args(cx, "settings-not-saved", &[("details", &error.to_string())]), cx);
    }
    cx.set_global(settings);
    tray::language_changed(cx);
    cx.refresh_windows();
}

/// The settings page: the system's language, then all of Kastell's.
pub fn render_page(cx: &mut Context<MainWindow>) -> AnyElement {
    let current = language_choice(cx);
    let theme = cx.theme().clone();
    let options: Vec<_> = LanguageChoice::all()
        .map(|choice| {
            let active = current == choice;
            let (label, hint): (SharedString, _) = match choice {
                LanguageChoice::System => {
                    let name = I18n::from_system().language_name();
                    (t_args(cx, "language-system", &[("name", name)]), Some(t(cx, "language-system-hint")))
                }
                LanguageChoice::Fixed(language) => (language.name.into(), None),
            };
            div()
                .id(SharedString::from(format!("language-option-{}", choice.as_str())))
                .pressable(cx)
                .role(Role::RadioButton)
                .test_support()
                .aria_label(label.clone())
                .aria_selected(active)
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .rounded(theme.radius_lg)
                .border_1()
                .cursor_pointer()
                .when(active, |el| el.border_color(theme.primary).bg(theme.accent))
                .when(!active, |el| el.border_color(theme.border).hover(|el| el.bg(theme.secondary)))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded_full()
                        .border_1()
                        .border_color(if active { theme.primary } else { theme.muted_foreground })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(active, |el| el.child(div().size(px(8.)).rounded_full().bg(theme.primary))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                        .children(hint.map(|hint| div().text_sm().text_color(theme.muted_foreground).child(hint))),
                )
                .on_click(move |_, _, cx| set_language(choice, cx))
        })
        .collect();
    let title = t(cx, "language-title");
    let card = settings_card(
        "language-settings",
        t(cx, "language-card"),
        Some(t(cx, "language-hint")),
        div()
            .id("language-options")
            .role(Role::RadioGroup)
            .test_support()
            .aria_label(title.clone())
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .children(options),
        cx,
    );
    settings_page("language-page", title.clone(), title, None, vec![card.into_any_element()], cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_round_trip_and_unknown_ones_follow_the_system() {
        for choice in LanguageChoice::all() {
            assert_eq!(LanguageChoice::parse(choice.as_str()), choice);
        }
        assert_eq!(LanguageChoice::parse("en\n").as_str(), "en");
        assert_eq!(LanguageChoice::parse(""), LanguageChoice::System);
        assert_eq!(LanguageChoice::parse("tlh"), LanguageChoice::System, "a language only a newer Kastell has");
        assert_eq!(LanguageChoice::default(), LanguageChoice::System);
    }

    #[test]
    fn a_missing_or_unreadable_file_means_the_system() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(LanguageSettings::load(dir.path().join("language")).choice, LanguageChoice::System);
        assert_eq!(LanguageSettings::load(dir.path().to_path_buf()).choice, LanguageChoice::System);
    }
}
