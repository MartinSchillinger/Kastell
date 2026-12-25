//! How large Kastell shows its text, and with it everything around the text.
//!
//! gpui-component makes the theme's font size the window's rem. Text sizes,
//! paddings, buttons and icons are given in rems, so [`scale_theme`] is all
//! they need. Sizes that Kastell gives as a number go through
//! [`sized`]; plain `px` is for what must not grow, such as hairlines.

use std::rc::Rc;

use gpui_kit::component::theme::{Theme, ThemeConfig};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::{App, Global, Pixels, Rems, Styled, Window, rems};

use crate::settings_file::{self, Section, Setting};
use crate::theme;

/// The font size of the built-in themes. [`sized`] counts in its pixels.
const USUAL_FONT_SIZE: f32 = 14.;

/// `text_xs` in rems.
const SMALLEST: f32 = 0.75;

/// The steps the settings offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextSize {
    Small,
    /// The size the theme sets.
    #[default]
    Medium,
    Large,
}

impl TextSize {
    pub const ALL: [TextSize; 3] = [TextSize::Small, TextSize::Medium, TextSize::Large];

    pub fn as_str(self) -> &'static str {
        match self {
            TextSize::Small => "small",
            TextSize::Medium => "medium",
            TextSize::Large => "large",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|size| size.as_str() == value.trim())
    }

    /// What the theme's font size is multiplied by.
    pub const fn scale(self) -> f32 {
        match self {
            TextSize::Small => 0.9,
            TextSize::Medium => 1.,
            TextSize::Large => 1.25,
        }
    }
}

/// The choice as it is saved. It has a section of its own, so that a step
/// only a newer Kastell knows stays in the file until the user picks another.
#[derive(Debug, Clone, Default)]
pub struct TextSizeSetting {
    pub size: TextSize,
}

impl Global for TextSizeSetting {}

impl Setting for TextSizeSetting {
    const SECTION: &'static str = "text";

    fn read(section: &Section) -> Self {
        Self { size: section.text("size").and_then(TextSize::parse).unwrap_or_default() }
    }

    fn write(&self, section: &mut Section) {
        section.set("size", self.size.as_str());
    }
}

/// The current choice.
pub fn text_size(cx: &App) -> TextSize {
    settings_file::get::<TextSizeSetting>(cx).size
}

/// Switches all of Kastell to another text size at once, and remembers it.
/// Returns whether it is saved.
pub fn set_text_size(size: TextSize, window: &mut Window, cx: &mut App) -> bool {
    let saved = settings_file::update::<TextSizeSetting>(cx, |setting| setting.size = size);
    theme::refresh(window, cx);
    saved
}

/// Scales the font sizes of `config`, the theme just loaded. They are always
/// taken from the theme file: one that names none would otherwise keep the
/// scaled size of the theme before it, and scale it once more.
pub(crate) fn scale_theme(config: &Rc<ThemeConfig>, cx: &mut App) {
    let scale = text_size(cx).scale();
    let own = crate::themes::resolve(config);
    Theme::update(cx, |theme| {
        theme.font_size = own.font_size * scale;
        theme.mono_font_size = own.mono_font_size * scale;
    });
}

/// A length of so many pixels at the usual text size, which grows and shrinks
/// with the text. For everything that holds text or icons.
pub const fn sized(pixels: f32) -> Rems {
    rems(pixels / USUAL_FONT_SIZE)
}

/// Like [`sized`], where only pixels will do.
pub fn sized_px(pixels: f32, cx: &App) -> Pixels {
    sized(pixels).to_pixels(cx.theme().font_size)
}

pub trait SmallestText: Styled {
    /// The smallest text, `text_xs`, for dates and labels. It is as small as
    /// it can be read at the medium size already, so "small" leaves it alone.
    fn text_smallest(self, cx: &App) -> Self {
        self.text_size(rems(SMALLEST / text_size(cx).scale().min(1.)))
    }
}

impl<T: Styled> SmallestText for T {}

pub trait SmallestButton: Sizable {
    /// The smallest button with a label, `xsmall`. Its text is as small as
    /// [`SmallestText`], so at "small" the next larger button takes its place.
    fn smallest_button(self, cx: &App) -> Self {
        if text_size(cx).scale() < 1. { self.small() } else { self.xsmall() }
    }
}

impl<T: Sizable> SmallestButton for T {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_round_trip_and_unknown_ones_mean_medium() {
        for size in TextSize::ALL {
            let mut section = Section::default();
            TextSizeSetting { size }.write(&mut section);
            assert_eq!(TextSizeSetting::read(&section).size, size);
        }
        for unknown in ["size=huge", "size=", "size=1.5", "other=large", ""] {
            assert_eq!(TextSizeSetting::read(&Section::from_lines(unknown)).size, TextSize::Medium, "{unknown:?}");
        }
    }

    #[test]
    fn steps_grow() {
        let scales = TextSize::ALL.map(TextSize::scale);
        assert!(scales.is_sorted());
        assert_eq!(TextSize::default().scale().to_bits(), 1_f32.to_bits(), "the default changes nothing");
    }
}
