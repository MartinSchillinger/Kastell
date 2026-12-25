//! How wide the window's columns are: the sidebar and the message list can
//! be dragged wider or narrower at their right edge, a double click puts
//! them back, and the widths are remembered. The navigation bar on the far
//! left has two widths: icons alone, or icons with their names. The window
//! itself has a minimum size, so everything still fits when it is small.

use std::time::Duration;

use gpui_kit::component::resizable::{HandleEdge, resize_handle};
use gpui_kit::component::{ActiveTheme, InteractiveElementExt as _};
use gpui_kit::{
    App, AppContext, Axis, Bounds, Context, DragMoveEvent, Global, IntoElement, ParentElement, Pixels, Rems, Render,
    Role, Size, Stateful, Styled, Task, Window, div, prelude::*, px, size,
};

use crate::i18n::t;
use crate::settings_file::{self, Section, Setting};
use crate::text_size::text_size;
use crate::theme::{RAIL_WIDTH, RAIL_WIDTH_OPEN};

/// The smallest the window can be made.
pub const MIN_WINDOW: Size<Pixels> = Size { width: px(1430.), height: px(820.) };

/// Width of the sidebar with folders and accounts, until the user drags it.
pub const SIDEBAR_DEFAULT: Pixels = px(248.);
const SIDEBAR_MIN: Pixels = px(200.);
const SIDEBAR_MAX: Pixels = px(420.);

/// Width of the message list (and the contact list), until the user drags it.
pub const LIST_DEFAULT: Pixels = px(372.);
const LIST_MIN: Pixels = px(300.);
const LIST_MAX: Pixels = px(640.);

/// The reader keeps at least this much room; the columns give way first.
const READER_MIN: Pixels = px(480.);

/// The column widths the user chose, as they are at the medium text size. All
/// widths in this file are; only what is drawn is scaled.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneWidths {
    pub sidebar: Pixels,
    pub list: Pixels,
}

impl Default for PaneWidths {
    fn default() -> Self {
        Self { sidebar: SIDEBAR_DEFAULT, list: LIST_DEFAULT }
    }
}

impl Global for PaneWidths {}

impl Setting for PaneWidths {
    const SECTION: &'static str = "columns";

    fn read(section: &Section) -> Self {
        let width = |key: &str, default, min, max| {
            section.number(key).map_or(default, |value| clamp(px(value as f32), min, max))
        };
        Self {
            sidebar: width("sidebar", SIDEBAR_DEFAULT, SIDEBAR_MIN, SIDEBAR_MAX),
            list: width("list", LIST_DEFAULT, LIST_MIN, LIST_MAX),
        }
    }

    fn write(&self, section: &mut Section) {
        section.set("sidebar", f32::from(self.sidebar).round());
        section.set("list", f32::from(self.list).round());
    }
}

impl PaneWidths {
    /// The widths to draw in a window `available` wide (next to the
    /// navigation bar): the list gives way first, then the sidebar, so the
    /// reader keeps its room. The saved widths stay as they are, and come
    /// back when the window grows again.
    pub fn fitted(&self, available: Pixels) -> (Pixels, Pixels) {
        let sidebar = self.sidebar;
        let list = clamp(available - sidebar - READER_MIN, LIST_MIN, self.list);
        let sidebar = clamp(available - list - READER_MIN, SIDEBAR_MIN, sidebar);
        (sidebar, list)
    }
}

/// Whether the navigation bar is open: it then shows the names of its
/// entries next to the icons.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavigationBar {
    pub open: bool,
}

impl Global for NavigationBar {}

impl Setting for NavigationBar {
    const SECTION: &'static str = "navigation";

    fn read(section: &Section) -> Self {
        Self { open: section.flag("open").unwrap_or_default() }
    }

    fn write(&self, section: &mut Section) {
        section.set("open", self.open);
    }
}

impl NavigationBar {
    pub fn width(&self) -> Rems {
        if self.open { RAIL_WIDTH_OPEN } else { RAIL_WIDTH }
    }
}

/// How the navigation bar is shown.
pub fn navigation_bar(cx: &App) -> NavigationBar {
    settings_file::get(cx)
}

/// Opens the navigation bar or closes it again, and remembers it.
pub fn toggle_navigation_bar(cx: &mut App) {
    settings_file::update::<NavigationBar>(cx, |bar| bar.open = !bar.open);
}

fn clamp(value: Pixels, min: Pixels, max: Pixels) -> Pixels {
    value.max(min).min(max.max(min))
}

fn widths(cx: &App) -> PaneWidths {
    settings_file::get(cx)
}

fn drawn(window: &Window, cx: &App) -> (Pixels, Pixels) {
    let scale = text_size(cx).scale();
    let available = window.viewport_size().width - navigation_bar(cx).width().to_pixels(cx.theme().font_size);
    let (sidebar, list) = widths(cx).fitted(available / scale);
    (sidebar * scale, list * scale)
}

/// How wide the sidebar is drawn in this window.
pub fn sidebar_width(window: &Window, cx: &App) -> Pixels {
    drawn(window, cx).0
}

/// How wide the message list (or the contact list) is drawn in this window.
pub fn list_width(window: &Window, cx: &App) -> Pixels {
    drawn(window, cx).1
}

/// The width to remember for a column whose edge was dragged to `right`.
fn dragged(bounds: Bounds<Pixels>, right: Pixels, (min, max): (Pixels, Pixels), cx: &App) -> Pixels {
    clamp((right - bounds.left()) / text_size(cx).scale(), min, max).round()
}

fn change(cx: &mut App, f: impl FnOnce(&mut PaneWidths)) {
    let mut widths = widths(cx);
    let before = widths.clone();
    f(&mut widths);
    if widths != before {
        cx.set_global(widths);
        save_later(cx);
    }
}

/// Saves the widths once they stay the same for a moment: a drag changes
/// them with every movement of the mouse. A new wait ends the one before.
struct SaveLater(#[expect(dead_code, reason = "dropping it ends the wait")] Task<()>);

impl Global for SaveLater {}

const SAVE_AFTER: Duration = Duration::from_millis(500);

fn save_later(cx: &mut App) {
    let timer = cx.background_executor().timer(SAVE_AFTER);
    let task = cx.spawn(async move |cx| {
        timer.await;
        cx.update(settings_file::save::<PaneWidths>);
    });
    cx.set_global(SaveLater(task));
}

/// Saves widths that still wait for it, before Kastell quits.
pub fn save_now(cx: &mut App) {
    if cx.has_global::<SaveLater>() {
        settings_file::save::<PaneWidths>(cx);
    }
}

/// Which column a drag resizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Sidebar,
    List,
}

/// The payload of a drag on a column's edge. It renders as nothing.
#[derive(Clone, Copy)]
struct DragSidebar;
#[derive(Clone, Copy)]
struct DragList;

impl Render for DragSidebar {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Render for DragList {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Makes `column` resizable at its right edge. The column must be the
/// element whose width is `pane`'s: the drag measures from its left edge.
pub fn resizable(column: Stateful<gpui_kit::Div>, pane: Pane, cx: &App) -> Stateful<gpui_kit::Div> {
    let label = t(
        cx,
        match pane {
            Pane::Sidebar => "resize-sidebar",
            Pane::List => "resize-list",
        },
    );
    let column = column.relative();
    let reset = move |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut App| {
        change(cx, |w| match pane {
            Pane::Sidebar => w.sidebar = SIDEBAR_DEFAULT,
            Pane::List => w.list = LIST_DEFAULT,
        });
        window.refresh();
    };
    match pane {
        Pane::Sidebar => column
            .on_drag_move(move |event: &DragMoveEvent<DragSidebar>, window, cx| {
                let width = dragged(event.bounds, event.event.position.x, (SIDEBAR_MIN, SIDEBAR_MAX), cx);
                change(cx, |w| w.sidebar = width);
                window.refresh();
            })
            .child(
                resize_handle::<DragSidebar, DragSidebar>("sidebar-resize", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .role(Role::Splitter)
                    .aria_label(label)
                    .on_drag(DragSidebar, |drag, _, _, cx| cx.new(|_| *drag))
                    .on_double_click(reset),
            ),
        Pane::List => column
            .on_drag_move(move |event: &DragMoveEvent<DragList>, window, cx| {
                let width = dragged(event.bounds, event.event.position.x, (LIST_MIN, LIST_MAX), cx);
                change(cx, |w| w.list = width);
                window.refresh();
            })
            .child(
                resize_handle::<DragList, DragList>("list-resize", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .role(Role::Splitter)
                    .aria_label(label)
                    .on_drag(DragList, |drag, _, _, cx| cx.new(|_| *drag))
                    .on_double_click(reset),
            ),
    }
}

/// The window's minimum size, as `WindowOptions` wants it.
pub fn min_window_size() -> Option<Size<Pixels>> {
    Some(size(MIN_WINDOW.width, MIN_WINDOW.height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text_size::TextSize;

    #[test]
    fn widths_round_trip_and_stay_in_range() {
        let widths = PaneWidths { sidebar: px(300.), list: px(420.) };
        let mut section = Section::default();
        widths.write(&mut section);
        assert_eq!(PaneWidths::read(&section), widths);
        let wild = PaneWidths::read(&Section::from_lines("sidebar=5\nlist=99999\nother=1\nbroken"));
        assert_eq!((wild.sidebar, wild.list), (SIDEBAR_MIN, LIST_MAX));
        assert_eq!(PaneWidths::read(&Section::from_lines("sidebar=wide")), PaneWidths::default());
    }

    #[test]
    fn columns_give_way_to_the_reader() {
        let widths = PaneWidths { sidebar: px(400.), list: px(600.) };
        // Plenty of room: the chosen widths.
        assert_eq!(widths.fitted(px(2000.)), (px(400.), px(600.)));
        // Less room: the list shrinks first, then the sidebar, never below their minimum.
        assert_eq!(widths.fitted(px(1200.)), (px(400.), px(320.)));
        assert_eq!(widths.fitted(px(1000.)), (px(220.), px(300.)));
        assert_eq!(widths.fitted(px(500.)), (SIDEBAR_MIN, LIST_MIN));
    }

    #[test]
    fn navigation_bar_round_trips_and_starts_closed() {
        for open in [true, false] {
            let mut section = Section::default();
            NavigationBar { open }.write(&mut section);
            assert_eq!(NavigationBar::read(&section), NavigationBar { open });
        }
        for unknown in ["open=wide", "other=true", ""] {
            assert!(!NavigationBar::read(&Section::from_lines(unknown)).open, "{unknown:?}");
        }
    }

    /// `available` as it is at `size`, in the widths of the medium size.
    fn smallest_window(size: TextSize, open: bool) -> Pixels {
        let font_size = px(14.) * size.scale();
        (MIN_WINDOW.width - NavigationBar { open }.width().to_pixels(font_size)) / size.scale()
    }

    #[test]
    fn the_smallest_window_still_fits_default_columns_and_reader() {
        for (size, open) in
            [(TextSize::Small, false), (TextSize::Medium, false), (TextSize::Small, true), (TextSize::Medium, true)]
        {
            assert_eq!(PaneWidths::default().fitted(smallest_window(size, open)), (SIDEBAR_DEFAULT, LIST_DEFAULT));
        }
        // Large text takes a little from the list, which stays well above its minimum.
        let available = smallest_window(TextSize::Large, false);
        let (sidebar, list) = PaneWidths::default().fitted(available);
        assert_eq!(sidebar, SIDEBAR_DEFAULT);
        assert!(list > px(350.) && list <= LIST_DEFAULT, "{list:?}");
        assert!(available - sidebar - list >= READER_MIN);
        // With the names in the navigation bar the columns get narrow, but the reader keeps its room.
        let available = smallest_window(TextSize::Large, true);
        let (sidebar, list) = PaneWidths::default().fitted(available);
        assert!(sidebar >= SIDEBAR_MIN && list >= LIST_MIN);
        assert!(available - sidebar - list >= READER_MIN);
    }
}
