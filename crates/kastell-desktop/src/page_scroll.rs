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
    LayoutId, Pixels, Role, ScrollHandle, SharedString, Style, Task, TestSupportExt, Window, div, point, prelude::*,
    px, relative,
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
/// How long the page has to stand still after scrolling until the sections in
/// view count as looked at.
const REST: Duration = Duration::from_millis(150);
/// What is this far from the screen is made in any case, see [`NearView`].
const CLOSE: Pixels = px(600.);
/// What rounding may make of a position.
const SAME: Pixels = px(0.75);

/// What the user does on a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageEvent<K> {
    /// The user scrolled to another section, which they read now.
    Read(K),
    /// The page stands still with these sections in view. This is the time
    /// to load what they show.
    InView(Vec<K>),
}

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

impl<K: Copy> Drawn<K> {
    /// The section the user reads while the page is scrolled to `at`.
    fn read(&self, at: Pixels) -> Option<K> {
        let reading = at + READING.min(self.height * READING_PART);
        let max = self.max();
        let read = if max > px(0.) && at > max - px(1.) {
            self.sections.last()
        } else {
            self.sections.iter().rev().find(|(_, place)| place.start <= reading).or(self.sections.first())
        };
        read.map(|(key, _)| *key)
    }

    fn in_view(&self, at: Pixels) -> Vec<K> {
        let seen = |place: &Range<Pixels>| place.end - SAME > at && place.start + SAME < at + self.height;
        self.sections.iter().filter(|(_, place)| seen(place)).map(|(key, _)| *key).collect()
    }
}

/// The section that stays where it is when others grow.
struct Anchor<K> {
    key: K,
    /// How much of it is above the top edge, below zero if it starts lower.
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
    /// The section the user pressed something in since scrolling. It must not
    /// move under their hands.
    touched: Option<K>,
    glide: Option<Glide>,
    focused: Option<FocusHandle>,
    /// The sections in view when that was last told.
    looked_at: Option<Vec<K>>,
    resting: Option<Task<()>>,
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
            touched: None,
            glide: None,
            focused: None,
            looked_at: None,
            resting: None,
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
        state.touched = None;
        let start = cx.background_executor().now();
        state.glide = (glide && !cx.reduce_motion()).then(|| Glide { from: state.placed, start });
    }

    /// Whether some of the section is on screen.
    pub fn is_in_view(&self, section: K) -> bool {
        let state = self.0.borrow();
        state.drawn.as_ref().is_some_and(|drawn| drawn.in_view(state.placed).contains(&section))
    }

    /// Tells again what is in view: what it shows has to load once more.
    pub fn look_again(&self) {
        self.0.borrow_mut().looked_at = None;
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

    /// The page: its sections below each other in a scroll area, under a
    /// `header` that stays.
    pub fn render(
        &self,
        id: &'static str,
        label: SharedString,
        header: Option<AnyElement>,
        sections: Vec<(K, AnyElement)>,
        on_event: impl Fn(PageEvent<K>, &mut Window, &mut App) + 'static,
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
        let (touched, typed, pressed) = (self.clone(), self.clone(), self.clone());
        div()
            .id(id)
            .role(Role::Group)
            .test_support()
            .aria_label(label)
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().sidebar)
            .children(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .relative()
                    .child(
                        div()
                            .id("page-scroll")
                            .role(Role::ScrollView)
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&handle)
                            .capture_any_mouse_down(move |event, _, _| {
                                touched.0.borrow_mut().touch_at(event.position.y)
                            })
                            .capture_key_down(move |_, window, cx| typed.0.borrow_mut().touch_focused(window, cx))
                            .on_key_down(move |event, window, cx| {
                                if pressed.press(event, window) {
                                    cx.stop_propagation();
                                    window.refresh();
                                }
                            })
                            .child(Sections { scroll: self.clone(), sections, on_event: Rc::new(on_event) }),
                    )
                    .child(div().absolute().inset_0().child(Scrollbar::vertical(&handle).viewport_from_layout())),
            )
            .into_any_element()
    }

    /// Scrolls with the keys that do so everywhere. Those that a control may
    /// need itself only count while none has the keyboard.
    fn press(&self, event: &KeyDownEvent, window: &Window) -> bool {
        let state = self.0.borrow();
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
        self.anchor = drawn.read(now).and_then(|read| anchor(&drawn.sections, read, now));
        self.chosen = false;
        self.pinned = false;
        self.touched = None;
        self.glide = None;
    }

    /// From now on the page stays under the user's hands.
    fn touch(&mut self, section: Option<K>) {
        self.pinned = false;
        self.touched = section.or(self.touched);
        if let Some((touched, drawn)) = self.touched.zip(self.drawn.as_ref()) {
            self.anchor = anchor(&drawn.sections, touched, self.placed).or(self.anchor.take());
        }
    }

    fn touch_at(&mut self, y: Pixels) {
        let y = y - self.handle.bounds().top() + self.placed;
        let sections = self.drawn.iter().flat_map(|drawn| &drawn.sections);
        let section = sections.into_iter().find(|(_, place)| place.contains(&y)).map(|(key, _)| *key);
        self.touch(section);
    }

    fn touch_focused(&mut self, window: &Window, cx: &App) {
        let section = self.focus.iter().find(|(_, handle)| handle.contains_focused(window, cx)).map(|(key, _)| *key);
        self.touch(section);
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
        self.placed = at;
        let read = drawn.read(at);
        let known = |key: K| drawn.sections.iter().any(|(own, _)| *own == key);
        let keeps = self.chosen && self.current.is_some_and(known);
        let news = if keeps || read == self.current { None } else { read };
        if news.is_some() {
            self.current = news;
        }
        let stays = self.touched.filter(|touched| known(*touched)).or(self.current);
        self.anchor = stays.and_then(|key| anchor(&drawn.sections, key, at));
        self.drawn = Some(drawn);
        news
    }

    /// What is in view, if that was not told yet.
    fn unseen(&self) -> Option<Vec<K>> {
        let in_view = self.drawn.as_ref()?.in_view(self.placed);
        (self.looked_at.as_ref() != Some(&in_view)).then_some(in_view)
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

fn anchor<K: Copy + PartialEq>(sections: &[(K, Range<Pixels>)], key: K, at: Pixels) -> Option<Anchor<K>> {
    let (_, place) = sections.iter().find(|(own, _)| *own == key)?;
    Some(Anchor { key, above: at - place.start, height: place.end - place.start })
}

type OnEvent<K> = Rc<dyn Fn(PageEvent<K>, &mut Window, &mut App)>;

/// The sections, laid out below each other and put in place.
struct Sections<K> {
    scroll: PageScroll<K>,
    sections: Vec<(K, AnyElement)>,
    on_event: OnEvent<K>,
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
        let (at, before, moved, read, viewport) = {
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
            let moved = (at - state.placed).abs() >= SAME;
            (at, before, moved, state.placed(at, drawn), viewport)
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
            let on_event = self.on_event.clone();
            window.defer(cx, move |window, cx| on_event(PageEvent::Read(read), window, cx));
        }
        match state.unseen() {
            None => state.resting = None,
            // Sections on the way to the chosen one are not looked at.
            Some(_) if state.glide.is_some() => state.resting = None,
            Some(in_view) if state.pinned => {
                state.looked_at = Some(in_view.clone());
                state.resting = None;
                let on_event = self.on_event.clone();
                window.defer(cx, move |window, cx| on_event(PageEvent::InView(in_view), window, cx));
            }
            Some(_) if state.resting.is_none() || moved => {
                let (scroll, on_event) = (self.scroll.clone(), self.on_event.clone());
                let rest = cx.background_executor().timer(REST);
                state.resting = Some(window.spawn(cx, async move |cx| {
                    rest.await;
                    let in_view = scroll.0.borrow().unseen();
                    let Some(in_view) = in_view else { return };
                    scroll.0.borrow_mut().looked_at = Some(in_view.clone());
                    // Without the window nobody looks at it.
                    cx.update(|window, cx| on_event(PageEvent::InView(in_view), window, cx)).ok();
                }));
            }
            Some(_) => {}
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

type Needed = Box<dyn Fn(&Window, &App) -> bool>;

/// Something costly in a box of a fixed size, such as an editor. It is made
/// only while the box is on screen or close enough that Tab may reach it, or
/// while it is `needed`, such as for the keyboard.
pub struct NearView {
    needed: Needed,
    child: AnyElement,
}

impl NearView {
    pub fn new(needed: impl Fn(&Window, &App) -> bool + 'static, child: impl IntoElement) -> Self {
        Self { needed: Box::new(needed), child: child.into_any_element() }
    }
}

impl Element for NearView {
    type RequestLayoutState = ();
    type PrepaintState = bool;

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
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let seen = window.content_mask().bounds;
        let near = seen.size.height.max(CLOSE);
        let is_near = bounds.bottom() > seen.top() - near && bounds.top() < seen.bottom() + near;
        let made = is_near || (self.needed)(window, cx);
        if made {
            self.child.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        }
        made
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        made: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *made {
            self.child.paint(window, cx);
        }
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
