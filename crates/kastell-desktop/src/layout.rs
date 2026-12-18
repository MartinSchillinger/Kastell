//! How wide the window's columns are: the sidebar and the message list can
//! be dragged wider or narrower at their right edge, a double click puts
//! them back, and the widths are kept next to the database. The window
//! itself has a minimum size, so everything still fits when it is small.

use std::path::PathBuf;

use gpui_kit::component::InteractiveElementExt as _;
use gpui_kit::component::resizable::{HandleEdge, resize_handle};
use gpui_kit::{
    App, AppContext, Axis, Context, DragMoveEvent, Global, IntoElement, ParentElement, Pixels, Render, Role, Size,
    Stateful, Styled, Window, div, prelude::*, px, size,
};

use crate::i18n::t;
use crate::theme::RAIL_WIDTH;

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

/// The column widths the user chose, and where they are saved. Tests run
/// without a file.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneWidths {
    pub sidebar: Pixels,
    pub list: Pixels,
    pub path: Option<PathBuf>,
}

impl Default for PaneWidths {
    fn default() -> Self {
        Self { sidebar: SIDEBAR_DEFAULT, list: LIST_DEFAULT, path: None }
    }
}

impl Global for PaneWidths {}

impl PaneWidths {
    /// Reads the saved widths; missing or broken lines keep the defaults.
    pub fn load(path: PathBuf) -> Self {
        let mut widths = std::fs::read_to_string(&path).map(|text| Self::parse(&text)).unwrap_or_default();
        widths.path = Some(path);
        widths
    }

    /// The file next to the database that keeps the widths.
    pub fn default_path() -> PathBuf {
        kastell_core::store::default_path().with_file_name("pane-widths")
    }

    pub fn parse(text: &str) -> Self {
        let mut widths = Self::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            let Ok(value) = value.trim().parse::<f32>() else { continue };
            match key.trim() {
                "sidebar" => widths.sidebar = clamp(px(value), SIDEBAR_MIN, SIDEBAR_MAX),
                "list" => widths.list = clamp(px(value), LIST_MIN, LIST_MAX),
                _ => {}
            }
        }
        widths
    }

    pub fn to_text(&self) -> String {
        format!("sidebar={}\nlist={}\n", f32::from(self.sidebar).round(), f32::from(self.list).round())
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Err(error) = std::fs::write(path, self.to_text()) {
            tracing::warn!(%error, "could not save the column widths");
        }
    }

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

fn clamp(value: Pixels, min: Pixels, max: Pixels) -> Pixels {
    value.max(min).min(max.max(min))
}

fn widths(cx: &App) -> PaneWidths {
    cx.try_global::<PaneWidths>().cloned().unwrap_or_default()
}

fn available(window: &Window) -> Pixels {
    window.viewport_size().width - RAIL_WIDTH
}

/// How wide the sidebar is drawn in this window.
pub fn sidebar_width(window: &Window, cx: &App) -> Pixels {
    widths(cx).fitted(available(window)).0
}

/// How wide the message list (or the contact list) is drawn in this window.
pub fn list_width(window: &Window, cx: &App) -> Pixels {
    widths(cx).fitted(available(window)).1
}

fn change(cx: &mut App, f: impl FnOnce(&mut PaneWidths)) {
    let mut widths = widths(cx);
    let before = widths.clone();
    f(&mut widths);
    if widths != before {
        widths.save();
        cx.set_global(widths);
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
                let width = clamp(event.event.position.x - event.bounds.left(), SIDEBAR_MIN, SIDEBAR_MAX).round();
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
                let width = clamp(event.event.position.x - event.bounds.left(), LIST_MIN, LIST_MAX).round();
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

    #[test]
    fn widths_round_trip_and_stay_in_range() {
        let widths = PaneWidths { sidebar: px(300.), list: px(420.), path: None };
        assert_eq!(PaneWidths::parse(&widths.to_text()), widths);
        let wild = PaneWidths::parse("sidebar=5\nlist=99999\nother=1\nbroken");
        assert_eq!((wild.sidebar, wild.list), (SIDEBAR_MIN, LIST_MAX));
        assert_eq!(PaneWidths::parse(""), PaneWidths::default());
    }

    #[test]
    fn columns_give_way_to_the_reader() {
        let widths = PaneWidths { sidebar: px(400.), list: px(600.), path: None };
        // Plenty of room: the chosen widths.
        assert_eq!(widths.fitted(px(2000.)), (px(400.), px(600.)));
        // Less room: the list shrinks first, then the sidebar, never below their minimum.
        assert_eq!(widths.fitted(px(1200.)), (px(400.), px(320.)));
        assert_eq!(widths.fitted(px(1000.)), (px(220.), px(300.)));
        assert_eq!(widths.fitted(px(500.)), (SIDEBAR_MIN, LIST_MIN));
    }

    #[test]
    fn the_smallest_window_still_fits_default_columns_and_reader() {
        let available = MIN_WINDOW.width - RAIL_WIDTH;
        assert_eq!(PaneWidths::default().fitted(available), (SIDEBAR_DEFAULT, LIST_DEFAULT));
    }
}
