//! A long page of sections below each other, with a menu that leads to them.
//!
//! [`PageScroll`] knows which section the user is reading, and brings one
//! into view. It decides in the middle of a frame, once the sections have
//! their sizes: what is read stays in place when something above it grows, or
//! when the window or the text gets another size.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    AnyElement, App, Bounds, Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId, KeyDownEvent,
    LayoutId, Pixels, Role, ScrollHandle, SharedString, Style, TestSupportExt, Window, div, point, prelude::*, px,
    relative,
};

use crate::text_size::sized;

/// How long the way to a section takes.
const GLIDE: Duration = Duration::from_millis(220);
/// A section counts as read once its heading is this far below the top, or
/// this part of a small window.
const READING: Pixels = px(160.);
const READING_PART: f32 = 0.3;
/// The room left around a control the keyboard moved to.
const ROOM: Pixels = px(16.);
/// What rounding may make of a position.
const SAME: Pixels = px(0.75);

/// Where the sections were in the last frame, from the top of the page.
struct Drawn<K> {
    sections: Vec<(K, Range<Pixels>)>,
    width: Pixels,
    rem: Pixels,
    /// The height of what the page shows at once.
    height: Pixels,
}

impl<K> Drawn<K> {
    fn max(&self) -> Pixels {
        let end = self.sections.last().map_or(px(0.), |(_, place)| place.end);
        (end - self.height).max(px(0.))
    }
}

/// The section at the top edge, and how much of it is above.
struct Anchor<K> {
    key: K,
    above: Pixels,
    height: Pixels,
}

struct Glide {
    from: Pixels,
    start: Instant,
}

struct State<K> {
    handle: ScrollHandle,
    focus: Vec<(K, FocusHandle)>,
    drawn: Option<Drawn<K>>,
    /// Where the page was put in the last frame.
    placed: Pixels,
    anchor: Option<Anchor<K>>,
    /// The section being read.
    current: Option<K>,
    /// It was chosen in the menu, and the user has not scrolled since.
    chosen: bool,
    /// It stays where it is, too, until the user does something on the page.
    pinned: bool,
    glide: Option<Glide>,
    focused: Option<FocusHandle>,
}

/// Where a page of sections is scrolled to. `K` names a section.
pub struct PageScroll<K>(Rc<RefCell<State<K>>>);

impl<K> Clone for PageScroll<K> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K: Copy + PartialEq + 'static> Default for PageScroll<K> {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(State {
            handle: ScrollHandle::new(),
            focus: Vec::new(),
            drawn: None,
            placed: px(0.),
            anchor: None,
            current: None,
            chosen: false,
            pinned: false,
            glide: None,
            focused: None,
        })))
    }
}

impl<K: Copy + PartialEq + 'static> PageScroll<K> {
    /// Brings a section to the top, at once or on a short way there.
    pub fn go_to(&self, section: K, glide: bool, cx: &App) {
        let mut state = self.0.borrow_mut();
        state.current = Some(section);
        state.chosen = true;
        state.pinned = true;
        let start = cx.background_executor().now();
        state.glide = (glide && !cx.reduce_motion()).then(|| Glide { from: state.placed, start });
    }

    /// Where the keyboard goes when the user chooses the section.
    pub fn focus_handle(&self, section: K, cx: &mut App) -> FocusHandle {
        let mut state = self.0.borrow_mut();
        if let Some((_, handle)) = state.focus.iter().find(|(key, _)| *key == section) {
            return handle.clone();
        }
        let handle = cx.focus_handle();
        state.focus.push((section, handle.clone()));
        handle
    }

    /// The page: its sections below each other in a scroll area. `on_read`
    /// hears of it when the user scrolls to another section.
    pub fn render(
        &self,
        id: &'static str,
        label: SharedString,
        sections: Vec<(K, AnyElement)>,
        on_read: impl Fn(K, &mut App) + 'static,
        cx: &mut App,
    ) -> AnyElement {
        self.0.borrow_mut().notice_scrolling();
        let sections = sections
            .into_iter()
            .map(|(key, section)| {
                let focus = self.focus_handle(key, cx);
                (key, div().w_full().track_focus(&focus).child(section).into_any_element())
            })
            .collect();
        let handle = self.0.borrow().handle.clone();
        let (touched, pressed) = (self.clone(), self.clone());
        div()
            .id(id)
            .role(Role::Group)
            .test_support()
            .aria_label(label)
            .size_full()
            .relative()
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .id("page-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    // From now on the page stays under the user's hands.
                    .capture_any_mouse_down(move |_, _, _| touched.0.borrow_mut().pinned = false)
                    .on_key_down(move |event, window, cx| {
                        if pressed.press(event, window) {
                            cx.stop_propagation();
                            window.refresh();
                        }
                    })
                    .child(Sections { scroll: self.clone(), sections, on_read: Rc::new(on_read) }),
            )
            .child(div().absolute().inset_0().child(Scrollbar::vertical(&handle).viewport_from_layout()))
            .into_any_element()
    }

    /// Scrolls with the keys that do so everywhere. Those that a control may
    /// need itself only count while none has the keyboard.
    fn press(&self, event: &KeyDownEvent, window: &Window) -> bool {
        let mut state = self.0.borrow_mut();
        state.pinned = false;
        let Some((height, rem)) = state.drawn.as_ref().map(|drawn| (drawn.height, drawn.rem)) else { return false };
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let on_section = state.focus.iter().any(|(_, handle)| handle.is_focused(window));
        let line = rem * 3.;
        let by = match event.keystroke.key.as_str() {
            "pagedown" => height * 0.9,
            "pageup" => height * -0.9,
            "down" if on_section => line,
            "up" if on_section => -line,
            "end" if on_section => Pixels::MAX,
            "home" if on_section => -Pixels::MAX,
            _ => return false,
        };
        let mut offset = state.handle.offset();
        offset.y -= by;
        state.handle.set_offset(offset);
        true
    }
}

impl<K: Copy + PartialEq + 'static> State<K> {
    /// The wheel, the scrollbar or a key moved the page since the last frame.
    fn notice_scrolling(&mut self) {
        let Some(drawn) = &self.drawn else { return };
        let now = (-self.handle.offset().y).clamp(px(0.), drawn.max());
        if (now - self.placed).abs() < SAME {
            return;
        }
        self.anchor = anchor_at(&drawn.sections, now);
        self.chosen = false;
        self.pinned = false;
        self.glide = None;
    }

    /// Where the page belongs, now that the sections have these places.
    fn place(&mut self, drawn: &Drawn<K>, now: Instant) -> Pixels {
        let find = |key: K| drawn.sections.iter().find(|(own, _)| *own == key).map(|(_, place)| place.clone());
        let max = drawn.max();
        if let Some(goal) = self.current.filter(|_| self.pinned || self.glide.is_some()).and_then(find) {
            let goal = goal.start.min(max);
            let Some(Glide { from, start }) = &self.glide else { return goal };
            let part = now.saturating_duration_since(*start).as_secs_f32() / GLIDE.as_secs_f32();
            if part < 1. {
                return *from + (goal - *from) * gpui_kit::ease_in_out(part);
            }
            self.glide = None;
            return goal;
        }
        let Some((anchor, place)) = self.anchor.as_ref().and_then(|anchor| Some((anchor, find(anchor.key)?))) else {
            return self.placed.min(max);
        };
        let mut above = anchor.above;
        let resized = self.drawn.as_ref().is_some_and(|old| old.width != drawn.width || old.rem != drawn.rem);
        if resized && above > px(0.) && anchor.height > px(0.) {
            // Its lines broke anew: the same part of it is above.
            above *= (place.end - place.start) / anchor.height;
        }
        (place.start + above).clamp(px(0.), max)
    }

    /// Takes note of a frame, and tells the section that is read from now on.
    fn placed(&mut self, at: Pixels, drawn: Drawn<K>) -> Option<K> {
        let sections = &drawn.sections;
        self.anchor = anchor_at(sections, at);
        self.placed = at;
        let reading = at + READING.min(drawn.height * READING_PART);
        let max = drawn.max();
        let read = if max > px(0.) && at > max - px(1.) {
            sections.last()
        } else {
            sections.iter().rev().find(|(_, place)| place.start <= reading).or(sections.first())
        };
        let read = read.map(|(key, _)| *key);
        let known = self.current.is_some_and(|current| sections.iter().any(|(key, _)| *key == current));
        self.drawn = Some(drawn);
        if (self.chosen && known) || read == self.current {
            return None;
        }
        self.current = read;
        read
    }

    /// The keyboard moved to a control at `area`: shows it.
    fn reveal(&mut self, area: Range<Pixels>) -> bool {
        let Some(drawn) = &self.drawn else { return false };
        let shown = self.placed..self.placed + drawn.height;
        let to = if area.start < shown.start || area.end - area.start > drawn.height - ROOM * 2. {
            area.start - ROOM
        } else if area.end > shown.end {
            area.end + ROOM - drawn.height
        } else {
            return false;
        };
        let to = to.clamp(px(0.), drawn.max());
        if (to - self.placed).abs() < SAME {
            return false;
        }
        self.handle.set_offset(point(px(0.), -to));
        true
    }
}

fn anchor_at<K: Copy>(sections: &[(K, Range<Pixels>)], top: Pixels) -> Option<Anchor<K>> {
    let (key, place) = sections.iter().rev().find(|(_, place)| place.start <= top + SAME).or(sections.first())?;
    Some(Anchor { key: *key, above: top - place.start, height: place.end - place.start })
}

type OnRead<K> = Rc<dyn Fn(K, &mut App)>;

/// The sections, laid out below each other and put in place.
struct Sections<K> {
    scroll: PageScroll<K>,
    sections: Vec<(K, AnyElement)>,
    on_read: OnRead<K>,
}

impl<K: Copy + PartialEq + 'static> Element for Sections<K> {
    type RequestLayoutState = Vec<LayoutId>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Vec<LayoutId>) {
        let ids: Vec<LayoutId> =
            self.sections.iter_mut().map(|(_, section)| section.request_layout(window, cx)).collect();
        let mut style = Style { display: gpui_kit::Display::Flex, ..Style::default() };
        style.flex_direction = gpui_kit::FlexDirection::Column;
        style.size.width = relative(1.).into();
        (window.request_layout(style, ids.iter().copied(), cx), ids)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        ids: &mut Vec<LayoutId>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let places = ids.iter().map(|id| {
            let place = window.layout_bounds(*id);
            place.top() - bounds.top()..place.bottom() - bounds.top()
        });
        let sections: Vec<_> = self.sections.iter().map(|(key, _)| *key).zip(places).collect();
        let view = window.current_view();
        let (at, before, read, viewport) = {
            let mut state = self.scroll.0.borrow_mut();
            let viewport = state.handle.bounds();
            let rem = window.rem_size();
            let drawn = Drawn { sections, width: bounds.size.width, rem, height: viewport.size.height };
            let before = -state.handle.offset().y;
            let at = state.place(&drawn, cx.background_executor().now());
            state.handle.set_offset(point(px(0.), -at));
            if state.glide.is_some() {
                window.request_animation_frame();
            }
            (at, before, state.placed(at, drawn), viewport)
        };
        FOCUSED_AREA.set(None);
        window.with_element_offset(point(px(0.), before - at), |window| {
            for (_, section) in &mut self.sections {
                section.prepaint(window, cx);
            }
        });
        let area = FOCUSED_AREA.take();
        let mut state = self.scroll.0.borrow_mut();
        let focused = window.focused(cx);
        if focused != state.focused {
            state.focused = focused;
            let area = area.filter(|_| window.last_input_was_keyboard());
            let area = area.map(|area| area.top() - viewport.top() + at..area.bottom() - viewport.top() + at);
            if area.is_some_and(|area| state.reveal(area)) {
                cx.defer(move |cx| cx.notify(view));
            }
        }
        if let Some(read) = read {
            let on_read = self.on_read.clone();
            cx.defer(move |cx| on_read(read, cx));
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Vec<LayoutId>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        for (_, section) in &mut self.sections {
            section.paint(window, cx);
        }
    }
}

thread_local! {
    /// The innermost [`FocusArea`] with the keyboard, while sections are put
    /// in place.
    static FOCUSED_AREA: Cell<Option<Bounds<Pixels>>> = const { Cell::new(None) };
}

/// A part of a page that scrolls into view when the keyboard reaches a
/// control in it. The innermost one counts.
#[derive(IntoElement)]
pub struct FocusArea {
    id: ElementId,
    child: AnyElement,
}

impl FocusArea {
    pub fn new(id: impl Into<ElementId>, child: impl IntoElement) -> Self {
        Self { id: id.into(), child: child.into_any_element() }
    }
}

impl RenderOnce for FocusArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let handle = window.use_keyed_state(self.id, cx, |_, cx| cx.focus_handle()).read(cx).clone();
        let focus = handle.clone();
        let mark = gpui_kit::canvas(
            move |bounds, window, cx| {
                if FOCUSED_AREA.get().is_none() && focus.contains_focused(window, cx) {
                    FOCUSED_AREA.set(Some(bounds));
                }
            },
            |_, _, _, _| {},
        );
        div().relative().track_focus(&handle).child(self.child).child(mark.absolute().inset_0())
    }
}

/// The room between two sections, and the line that parts them.
pub fn part_sections(first: bool, section: AnyElement, cx: &App) -> AnyElement {
    div()
        .w_full()
        .max_w(sized(760.))
        .px_10()
        .pb_8()
        .when(first, |el| el.pt_8())
        .when(!first, |el| el.child(div().h(px(1.)).w_full().bg(cx.theme().border)).child(div().h(sized(32.))))
        .child(section)
        .into_any_element()
}
