//! The language Kastell speaks: that of the system, or one the user picked
//! in the settings.

use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Global, IntoElement, ParentElement, Role, SharedString, Styled,
    TestSupportExt, Window, div, prelude::*,
};

use crate::a11y::Pressable;
use crate::access_keys::AccessKeys as _;
use crate::account_settings::{settings_card, settings_section};
use crate::i18n::{self, I18n, LANGUAGES, Language, t, t_args};
use crate::main_window::MainWindow;
use crate::page_scroll::FocusArea;
use crate::settings_change::track;
use crate::settings_file::{self, Section, Setting, SettingsFile};
use crate::text_size::sized;
use crate::tray;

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

/// The choice as it is saved.
#[derive(Debug, Clone, Default)]
pub struct LanguageSettings {
    pub choice: LanguageChoice,
}

impl Global for LanguageSettings {}

impl Setting for LanguageSettings {
    const SECTION: &'static str = "language";

    fn read(section: &Section) -> Self {
        Self { choice: section.text("language").map(LanguageChoice::parse).unwrap_or_default() }
    }

    fn write(&self, section: &mut Section) {
        section.set("language", self.choice.as_str());
    }
}

/// Speaks the language of a choice from now on. The parts Kastell does not
/// draw itself, such as the context menu of text fields, follow as far as
/// their library is translated, and are English otherwise.
fn speak(choice: LanguageChoice, cx: &mut App) {
    let translations = choice.translations();
    gpui_kit::component::set_locale(translations.language());
    cx.set_global(translations);
}

/// Reads the saved choice and speaks that language from now on.
pub fn init(file: &SettingsFile, cx: &mut App) {
    let settings = file.load::<LanguageSettings>();
    speak(settings.choice, cx);
    cx.set_global(settings);
}

/// The current choice.
pub fn language_choice(cx: &App) -> LanguageChoice {
    settings_file::get::<LanguageSettings>(cx).choice
}

/// Switches all of Kastell to another language at once, and remembers it.
/// Returns whether it is saved.
pub fn set_language(choice: LanguageChoice, cx: &mut App) -> bool {
    speak(choice, cx);
    let saved = settings_file::update::<LanguageSettings>(cx, |settings| settings.choice = choice);
    refresh(cx);
    saved
}

/// Everything that is on the screen follows the language.
fn refresh(cx: &mut App) {
    tray::language_changed(cx);
    cx.refresh_windows();
}

/// Speaks the chosen language again.
fn speak_chosen(_: &mut Window, cx: &mut App) {
    speak(language_choice(cx), cx);
    refresh(cx);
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
            let id = SharedString::from(format!("language-option-{}", choice.as_str()));
            let name = label.clone();
            let area = SharedString::from(format!("{id}-area"));
            let option = div()
                .id(id)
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
                        .size(sized(16.))
                        .rounded_full()
                        .border_1()
                        .border_color(if active { theme.primary } else { theme.muted_foreground })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(active, |el| el.child(div().size(sized(8.)).rounded_full().bg(theme.primary))),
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
                .on_click(move |_, _, cx| {
                    track::<LanguageSettings>(SharedString::from("language"), speak_chosen, cx, |cx| {
                        set_language(choice, cx)
                    });
                });
            FocusArea::new(area, option.access_key(name).minor())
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
    settings_section("language-page", title, None, vec![card.into_any_element()], cx)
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
}
