//! The layer behind Kastell's dialogs.

use gpui_kit::component::ActiveTheme;
use gpui_kit::{App, Div, InteractiveElement, ParentElement, Styled, div};

/// Covers the view a dialog belongs to and centres the dialog in it.
///
/// GPUI hands a click to every element under the mouse, so the layer has to
/// block the mouse itself. Otherwise a click in the dialog also presses
/// whatever lies below, and the wheel scrolls it. Nor do access keys.
pub fn backdrop(cx: &App) -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(cx.theme().overlay)
        .occlude()
        .child(crate::access_keys::cover())
}
