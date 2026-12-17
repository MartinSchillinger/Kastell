//! Keyboard access for Kastell's own controls.
//!
//! gpui-component's buttons, inputs and checkboxes are reachable with Tab
//! already. Rows, rail icons and menu entries that Kastell draws itself as
//! plain elements use [`Pressable::pressable`] to behave the same way.

use gpui_kit::component::ActiveTheme;
use gpui_kit::{App, InteractiveElement, Styled};

pub trait Pressable: InteractiveElement + Styled {
    /// Makes a clickable element a Tab stop. GPUI then presses it with Enter
    /// or Space, as it does a button, and a ring shows while the keyboard
    /// has it focused.
    fn pressable(self, cx: &App) -> Self {
        let ring = cx.theme().ring;
        self.tab_index(0).focus_visible(move |style| style.border_2().border_color(ring))
    }
}

impl<T: InteractiveElement + Styled> Pressable for T {}
