//! Placeholders shown while the mail list or a conversation is loading:
//! grey shapes where the rows and the message will appear (skeletons).

use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{ActiveTheme, StyledExt};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, IntoElement, ParentElement, Role, SharedString, Styled, TestSupportExt,
    div, ease_in_out, prelude::*, relative,
};
use std::time::Duration;

use crate::list_settings::Density;
use crate::text_size::sized;
use crate::theme;

/// How many rows the list placeholder shows; more than fit on most screens.
const LIST_ROWS: usize = 12;

/// How long a placeholder takes to fade in, so that a load from the local
/// cache, which ends at once, does not flash grey shapes.
const FADE_IN: Duration = Duration::from_millis(250);

/// Varies the widths of the placeholder lines a little, like real text.
fn width(row: usize, widths: &[f32]) -> f32 {
    widths[row % widths.len()]
}

fn line(width: f32, height: gpui_kit::Rems, rounded: gpui_kit::Pixels) -> Skeleton {
    Skeleton::new().w(relative(width)).h(height).rounded(rounded)
}

fn fade_in(id: &'static str, element: impl IntoElement + 'static) -> AnyElement {
    div()
        .size_full()
        .child(element)
        .with_animation(id, Animation::new(FADE_IN).with_easing(ease_in_out), |el, delta| el.opacity(delta))
        .into_any_element()
}

/// Placeholder rows for the mail list in the chosen density. `label` tells
/// screen readers what is happening.
pub fn list(density: Density, label: SharedString, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let compact = density == Density::Compact;
    let rows = (0..LIST_ROWS).map(|row| {
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(line(width(row, &[0.45, 0.6, 0.35, 0.5]), sized(12.), theme.radius))
                    .child(line(1., sized(10.), theme.radius).w(sized(36.)).flex_none()),
            )
            .child(line(width(row, &[0.85, 0.7, 0.9, 0.75]), sized(12.), theme.radius))
            .when(!compact, |el| el.child(line(width(row, &[0.95, 0.8, 0.65]), sized(10.), theme.radius).secondary()))
            .when(density == Density::Informative, |el| {
                el.child(line(width(row, &[0.55, 0.7, 0.4]), sized(10.), theme.radius).secondary())
            });
        div()
            .flex()
            .gap_3()
            .px_4()
            .when(compact, |el| el.py_2())
            .when(!compact, |el| el.py_3())
            .border_b_1()
            .border_color(theme.border)
            .when(!compact, |el| el.child(Skeleton::new().size(theme::AVATAR_SIZE).flex_none().rounded_full()))
            .child(text)
    });
    fade_in(
        "list-skeleton-fade",
        div().id("list-loading").role(Role::Status).test_support().aria_label(label).flex().flex_col().children(rows),
    )
}

/// A placeholder for a conversation that is being loaded from the server:
/// toolbar, subject, sender and the lines of the message.
pub fn reader(label: SharedString, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let radius = theme.radius;
    let toolbar = div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .children((0..5).map(|_| Skeleton::new().size(sized(24.)).rounded(radius)));
    let header = div()
        .flex()
        .items_center()
        .gap_3()
        .child(Skeleton::new().size(theme::AVATAR_SIZE).flex_none().rounded_full())
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_2()
                .child(line(0.3, sized(12.), radius))
                .child(line(0.45, sized(10.), radius).secondary()),
        );
    let body = div()
        .flex()
        .flex_col()
        .gap_3()
        .children([0.95, 0.9, 0.97, 0.6].map(|w| line(w, sized(12.), radius)))
        .child(div().h_2())
        .children([0.92, 0.85, 0.4].map(|w| line(w, sized(12.), radius)));
    fade_in(
        "reader-skeleton-fade",
        div()
            .id("reader-loading")
            .role(Role::Status)
            .test_support()
            .aria_label(label)
            .size_full()
            .v_flex()
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_6()
                    .px_8()
                    .py_6()
                    .child(line(0.55, sized(24.), radius))
                    .child(header)
                    .child(body),
            ),
    )
}
