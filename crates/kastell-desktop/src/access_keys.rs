//! Access keys: while Alt is held, everything that can be clicked shows a
//! letter or number, and typing it does what the click does. They are gone
//! as soon as Alt is released.
//!
//! Shortcuts with Alt keep working. No letter is given out that one of them
//! uses, and a digit that begins a number as well means the shortcut if Alt
//! is released after it.
//!
//! Elements say with [`AccessKeys::access_key`] or
//! [`AccessKeys::access_number`] that they want one. They report where they
//! are only while Alt is held, so that it costs nothing otherwise.
//! Whatever covers others, such as a dialog, takes their keys away with
//! [`cover`].

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, FontWeight, Global, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, Keystroke, LayoutId, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, Role, SharedString, Style, TestSupportExt, Window, canvas, deferred,
    div, point, px,
};

use crate::text_size::{SmallestText as _, sized};

/// An Alt that is already down when the window comes to the front belongs to
/// the switch between windows. The system reports it right afterwards.
const SWITCHING: Duration = Duration::from_millis(100);

/// How long Alt is held before the keys are shown. A quick Alt+K works
/// without, and no shortcut and no Alt+Tab makes them flash. Neither does
/// the Alt that GPUI itself presses on Windows to bring a window to the
/// front.
pub const SHOWN_AFTER: Duration = Duration::from_millis(150);

/// What is printed on the key.
pub const KEY_NAME: &str = if cfg!(target_os = "macos") { "Option" } else { "Alt" };

/// The key context of what takes a bare Alt for itself.
pub const TAKES_KEYS: &str = "TakesKeys";

/// What an element wants for a key, and what it is recognized by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Wish {
    /// A letter of its name, if possible this one.
    Letter { name: SharedString, best: Option<char> },
    /// A number, for the entries of a list.
    Number(SharedString),
}

/// What an element is, for where its key is drawn and clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Button,
    Field,
    /// A text of many lines. The user goes on writing at its beginning.
    Text,
}

/// An element that can be reached by a key.
#[derive(Debug, Clone)]
struct Target {
    wish: Wish,
    /// Whether others get the single letters first.
    minor: bool,
    kind: Kind,
    /// The part of it that is not scrolled out of view.
    bounds: Bounds<Pixels>,
    hitbox: Hitbox,
}

impl Target {
    /// Where a key clicks.
    fn click_point(&self) -> Point<Pixels> {
        match self.kind {
            Kind::Text => self.bounds.origin + point(px(4.), px(8.)),
            Kind::Button | Kind::Field => self.bounds.center(),
        }
    }
}

#[derive(Default)]
struct State {
    /// Alt is held, and for nothing else: the keys work.
    held: bool,
    /// It has been held long enough for them to be shown.
    shown: bool,
    /// Counts how often Alt was pressed.
    press: usize,
    /// The modifier keys that were down last.
    modifiers: Modifiers,
    /// What was typed of a key with several characters.
    typed: String,
    /// The shortcut that is meant if nothing follows what was typed.
    shortcut: Option<Keystroke>,
    /// The last character of the key that was used. It repeats while it is
    /// held.
    done: Option<char>,
    /// What the frame that is being drawn has reported so far.
    found: Vec<Target>,
    /// What the last frame reported, with its keys.
    targets: Vec<(String, Target)>,
    /// The keys given out since Alt was pressed: they stay the same even if
    /// a new message moves the others.
    given: HashMap<(Wish, usize), String>,
    /// The window is not the active one.
    away: bool,
    back_since: Option<Instant>,
}

impl Global for State {}

/// Listens for what is typed while Alt is held. This comes before text
/// fields and shortcuts.
pub fn init(cx: &mut App) {
    cx.intercept_keystrokes(|event, window, cx| {
        if typed(&event.keystroke, window, cx) {
            cx.stop_propagation();
        }
    })
    .detach();
}

/// Whether the keys work, shown or not yet.
fn is_held(cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|state| state.held)
}

/// Whether the keys are shown.
pub fn is_shown(cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|state| state.held && state.shown)
}

/// Hides the keys until Alt is pressed again: it was released, or something
/// else happened, such as a click.
pub(crate) fn hide(window: &mut Window, cx: &mut App) {
    if is_held(cx) {
        let state = cx.default_global::<State>();
        state.held = false;
        state.shown = false;
        state.typed.clear();
        state.shortcut = None;
        state.found.clear();
        state.targets.clear();
        state.given.clear();
        window.refresh();
    }
}

/// The modifier keys changed.
pub(crate) fn modifiers_changed(modifiers: Modifiers, window: &mut Window, cx: &mut App) {
    let now = cx.background_executor().now();
    let state = cx.default_global::<State>();
    let before = std::mem::replace(&mut state.modifiers, modifiers);
    if modifiers == before {
        return;
    }
    let switching = state.back_since.is_some_and(|back| now.duration_since(back) < SWITCHING);
    let shortcut = state.shortcut.take();
    state.done = None;
    hide(window, cx);
    if modifiers == Modifiers::alt() && before == Modifiers::none() {
        if !switching && !is_taken(window) {
            alt_pressed(window, cx);
        }
    } else if modifiers == Modifiers::none()
        && let Some(shortcut) = shortcut
    {
        window.defer(cx, move |window, cx| {
            window.dispatch_keystroke(shortcut, cx);
        });
    }
}

/// Whether Alt means something else where the focus is.
fn is_taken(window: &Window) -> bool {
    // Option types characters on macOS, such as the @ of a German keyboard.
    is_focused(window, &[TAKES_KEYS, "PopupMenu"]) || (cfg!(target_os = "macos") && is_typing(window))
}

/// Whether the focus is in a text field.
fn is_typing(window: &Window) -> bool {
    is_focused(window, &["Input", "RichText"])
}

fn is_focused(window: &Window, contexts: &[&str]) -> bool {
    window.context_stack().iter().any(|focused| contexts.iter().any(|context| focused.contains(context)))
}

/// Alt went down on its own: the keys work from now on, and are shown soon.
fn alt_pressed(window: &mut Window, cx: &mut App) {
    let state = cx.default_global::<State>();
    state.held = true;
    state.press += 1;
    let press = state.press;
    window.refresh();
    let timer = cx.background_executor().timer(SHOWN_AFTER);
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        timer.await;
        handle
            .update(cx, |_, window, cx| {
                let state = cx.default_global::<State>();
                if state.held && state.press == press {
                    state.shown = true;
                    window.refresh();
                }
            })
            .ok(); // the window is gone, and the keys with it
    })
    .detach();
}

/// The window was moved or resized, perhaps by the mouse with Alt held,
/// which only the window manager sees.
pub(crate) fn window_moved(window: &mut Window, cx: &mut App) {
    hide(window, cx);
}

/// The window came to the front or went to the back, perhaps by Alt+Tab.
pub(crate) fn activation_changed(window: &mut Window, cx: &mut App) {
    hide(window, cx);
    let now = cx.background_executor().now();
    let state = cx.default_global::<State>();
    if !window.is_window_active() {
        // Another window hears when Alt is released.
        state.modifiers = Modifiers::none();
        state.away = true;
    } else if std::mem::take(&mut state.away) {
        state.back_since = Some(now);
    }
}

/// A key was pressed. Returns whether it was meant for the access keys.
fn typed(keystroke: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
    if keystroke.modifiers != Modifiers::alt() || keystroke.is_modifier_key() {
        return false;
    }
    let mut chars = keystroke.key.chars();
    let char = chars.next().filter(|_| chars.next().is_none()).and_then(typed_char);
    let state = cx.default_global::<State>();
    if !state.held {
        return char.is_some() && state.done == char;
    }
    // With nothing to choose, the key means what it always does.
    let char = char.filter(|_| !state.targets.is_empty());
    let Some(char) = char else {
        match keystroke.key.as_str() {
            "backspace" if !state.typed.is_empty() => {
                state.typed.pop();
                state.shortcut = None;
                window.refresh();
                return true;
            }
            "escape" => {
                hide(window, cx);
                return true;
            }
            // The arrows, Space and the like.
            _ => {
                hide(window, cx);
                return false;
            }
        }
    };
    let is_first = state.typed.is_empty();
    let so_far = format!("{}{char}", state.typed);
    state.shortcut = None;
    if let Some((_, target)) = state.targets.iter().find(|(key, _)| *key == so_far) {
        let target = target.clone();
        state.done = Some(char);
        // Something may have opened above it, such as a menu.
        let at = target.click_point();
        let reachable = target.hitbox.is_hovered_at(at, window);
        hide(window, cx);
        if reachable {
            window.defer(cx, move |window, cx| click(at, window, cx));
        }
        return true;
    }
    let is_shortcut = is_first && shortcuts(cx).contains(&char);
    let state = cx.default_global::<State>();
    if state.targets.iter().any(|(key, _)| key.starts_with(&so_far)) {
        state.typed = so_far;
        state.shortcut = is_shortcut.then(|| keystroke.clone());
        window.refresh();
        return true;
    }
    if is_shortcut || (char.is_ascii_digit() && digits_are_text(window)) {
        hide(window, cx);
        return false;
    }
    true
}

/// Whether digits typed with Alt make up a character: on Windows, Alt+0150
/// types a dash.
fn digits_are_text(window: &Window) -> bool {
    cfg!(target_os = "windows") && is_typing(window)
}

/// The letters and digits that are shortcuts together with Alt.
fn shortcuts(cx: &App) -> HashSet<char> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    keymap
        .bindings()
        .filter_map(|binding| {
            let first = binding.keystrokes().first()?;
            let mut chars = first.key().chars();
            let char = chars.next().filter(|char| char.is_ascii_alphanumeric() && chars.next().is_none())?;
            (*first.modifiers() == Modifiers::alt()).then_some(char)
        })
        .collect()
}

/// Clicks a point of the window, so that a key does exactly what the mouse
/// does, and puts the pointer back.
fn click(position: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let before = window.mouse_position();
    let modifiers = Modifiers::default();
    let button = MouseButton::Left;
    let moved = |position| PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button: None, modifiers });
    window.dispatch_event(moved(position), cx);
    let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
    window.dispatch_event(PlatformInput::MouseDown(down), cx);
    let up = MouseUpEvent { button, position, modifiers, click_count: 1 };
    window.dispatch_event(PlatformInput::MouseUp(up), cx);
    window.dispatch_event(moved(before), cx);
}

/// The letter or digit a typed character stands for.
fn typed_char(char: char) -> Option<char> {
    if char.is_ascii_alphanumeric() {
        return Some(char.to_ascii_lowercase());
    }
    // French keyboards have the digits only together with Shift.
    Some(match char {
        '&' => '1',
        'é' => '2',
        '"' => '3',
        '\'' => '4',
        '(' => '5',
        '-' | '§' => '6',
        'è' => '7',
        '_' | '!' => '8',
        'ç' => '9',
        'à' => '0',
        _ => return None,
    })
}

/// The letter to type for a letter of a name, which any keyboard has.
fn plain_letter(char: char) -> Option<char> {
    let char = char.to_lowercase().next()?;
    Some(match char {
        'a'..='z' => char,
        'ä' | 'à' | 'á' | 'â' | 'ã' | 'ą' => 'a',
        'ç' | 'ć' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ę' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' => 'n',
        'ö' | 'ò' | 'ó' | 'ô' | 'õ' => 'o',
        'ś' => 's',
        'ü' | 'ù' | 'ú' | 'û' => 'u',
        'ź' | 'ż' => 'z',
        _ => return None,
    })
}

/// The letters that fit a name, the best first: how its words begin, then
/// the others.
fn letters_of(name: &str) -> Vec<char> {
    let initials = name.split(|c: char| !c.is_alphabetic()).filter_map(|word| word.chars().next());
    let mut letters = Vec::new();
    for letter in initials.chain(name.chars()).filter_map(plain_letter) {
        if !letters.contains(&letter) {
            letters.push(letter);
        }
    }
    letters
}

/// The letters that names rarely begin with. If there are more elements than
/// letters, the keys with two letters begin with these.
const PREFIXES: &str = "qyxjzwuhvgkbtlfiopcrmdaens";

/// Gives every wish a key. No key is the beginning of another one, and those
/// `given` before stay. Returns `None` for what there is no key left for.
///
/// No key is one of the `shortcuts`: what one does must not depend on what
/// else is on screen. Numbers may begin with one, since the shortcut is what
/// is meant if nothing follows.
fn assign(
    wishes: &[(Wish, bool)],
    given: &HashMap<(Wish, usize), String>,
    shortcuts: &HashSet<char>,
) -> Vec<Option<String>> {
    let mut seen: HashMap<&Wish, usize> = HashMap::new();
    let mut keys: Vec<Option<String>> = wishes
        .iter()
        .map(|(wish, _)| {
            let nth = seen.entry(wish).or_default();
            *nth += 1;
            given.get(&(wish.clone(), *nth - 1)).cloned()
        })
        .collect();
    let mut taken: HashSet<String> = given.values().cloned().collect();

    // The numbers all have the same length, so they can be counted through.
    let numbers = wishes.iter().filter(|(wish, _)| matches!(wish, Wish::Number(_))).count();
    let before = given.iter().find(|((wish, _), _)| matches!(wish, Wish::Number(_)));
    let least = if shortcuts.iter().any(char::is_ascii_digit) { 2 } else { 1 };
    let width = before.map_or(numbers.to_string().len().max(least), |(_, key)| key.len());
    let mut free = (1..10_usize.pow(u32::try_from(width).unwrap_or(1)))
        .map(|number| format!("{number:0width$}"))
        .filter(|key| !taken.contains(key))
        .collect::<Vec<_>>()
        .into_iter();
    for ((wish, _), key) in wishes.iter().zip(&mut keys) {
        if key.is_none() && matches!(wish, Wish::Number(_)) {
            *key = free.next();
        }
    }

    let letters = wishes.iter().filter(|(wish, _)| matches!(wish, Wish::Letter { .. })).count();
    let fixed: Vec<char> =
        wishes.iter().filter_map(|(wish, _)| if let Wish::Letter { best, .. } = wish { *best } else { None }).collect();
    let prefixes: Vec<char> = if given.is_empty() {
        // Each prefix gives up one key for 26 new ones.
        let single = ('a'..='z').filter(|letter| !shortcuts.contains(letter)).count();
        let needed = letters.saturating_sub(single).div_ceil(25);
        PREFIXES.chars().filter(|prefix| !fixed.contains(prefix) && !shortcuts.contains(prefix)).take(needed).collect()
    } else {
        given
            .iter()
            .filter(|((wish, _), key)| matches!(wish, Wish::Letter { .. }) && key.len() > 1)
            .filter_map(|(_, key)| key.chars().next())
            .collect()
    };
    let mut take = |wish: usize, choices: &[String]| {
        if keys[wish].is_none()
            && let Some(key) = choices.iter().find(|key| !taken.contains(*key))
        {
            taken.insert(key.clone());
            keys[wish] = Some(key.clone());
        }
    };
    let single = |letters: &[char]| -> Vec<String> {
        let free = |letter: &&char| !prefixes.contains(letter) && !shortcuts.contains(letter);
        letters.iter().filter(free).map(char::to_string).collect()
    };
    let names: Vec<(usize, Option<char>, Vec<char>, bool)> = wishes
        .iter()
        .enumerate()
        .filter_map(|(index, (wish, minor))| match wish {
            Wish::Letter { name, best } => Some((index, *best, letters_of(name), *minor)),
            Wish::Number(_) => None,
        })
        .collect();
    for (index, best, ..) in &names {
        take(*index, &single(best.as_slice()));
    }
    let alphabet: Vec<char> = ('a'..='z').collect();
    for minor in [false, true] {
        let names = || names.iter().filter(move |(.., is_minor)| *is_minor == minor);
        for (index, _, letters, _) in names() {
            take(*index, &single(&letters[..letters.len().min(1)]));
        }
        for (index, _, letters, _) in names() {
            take(*index, &single(letters));
        }
        for (index, _, letters, _) in names() {
            take(*index, &single(&alphabet));
            let second = || letters.iter().chain(&alphabet);
            let pairs: Vec<String> =
                prefixes.iter().flat_map(|prefix| second().map(move |c| format!("{prefix}{c}"))).collect();
            take(*index, &pairs);
        }
    }
    keys
}

/// Elements that can get an access key.
pub trait AccessKeys: IntoElement + Sized {
    /// Shows a letter of this name on the element while Alt is held. Goes
    /// last, after everything that changes the element.
    fn access_key(self, name: impl Into<SharedString>) -> AccessTarget {
        AccessTarget::new(self, Wish::Letter { name: name.into(), best: None })
    }

    /// Like [`access_key`](Self::access_key), with a letter that stays the
    /// same whatever else is shown.
    fn access_letter(self, name: impl Into<SharedString>, letter: &str) -> AccessTarget {
        let best = letter.chars().next().and_then(plain_letter);
        AccessTarget::new(self, Wish::Letter { name: name.into(), best })
    }

    /// Like [`access_key`](Self::access_key), for a text field.
    fn access_field(self, name: impl Into<SharedString>) -> AccessTarget {
        AccessTarget { kind: Kind::Field, ..self.access_key(name) }
    }

    /// Like [`access_key`](Self::access_key), for a text of many lines.
    fn access_text(self, name: impl Into<SharedString>) -> AccessTarget {
        AccessTarget { kind: Kind::Text, ..self.access_key(name) }
    }

    /// Shows a number on the entry of a list. The id tells the entries of
    /// all lists apart.
    fn access_number(self, id: impl Into<SharedString>) -> AccessTarget {
        AccessTarget::new(self, Wish::Number(id.into()))
    }
}

impl<T: IntoElement> AccessKeys for T {}

/// An element with an access key. It takes its place in the layout and draws
/// as without one.
pub struct AccessTarget {
    child: AnyElement,
    wish: Wish,
    minor: bool,
    kind: Kind,
    available: bool,
}

impl AccessTarget {
    fn new(child: impl IntoElement, wish: Wish) -> Self {
        Self { child: child.into_any_element(), wish, minor: false, kind: Kind::Button, available: true }
    }

    /// Leaves the single letters to more important elements.
    pub fn minor(mut self) -> Self {
        self.minor = true;
        self
    }

    /// Shows the key only if a click does something.
    pub fn available(mut self, available: bool) -> Self {
        self.available = available;
        self
    }
}

impl Element for AccessTarget {
    type RequestLayoutState = ();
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
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.available && is_held(cx) {
            let visible = bounds.intersect(&window.content_mask().bounds);
            // A sliver of a row at the edge of a list does not count.
            let enough = bounds.size.height.min(px(14.));
            if visible.size.width > px(8.) && visible.size.height >= enough {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let (wish, minor, kind) = (self.wish.clone(), self.minor, self.kind);
                let target = Target { wish, minor, kind, bounds: visible, hitbox };
                cx.default_global::<State>().found.push(target);
            }
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// Takes the keys from everything below the element this is the first child
/// of: they are only for what the mouse reaches too.
pub fn cover() -> impl IntoElement {
    canvas(
        |bounds, _, cx| {
            if is_held(cx) {
                cx.default_global::<State>().found.retain(|target| !bounds.contains(&target.bounds.center()));
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
}

/// The keys on top of everything else, while Alt is held.
pub(crate) fn overlay(cx: &App) -> Option<impl IntoElement + use<>> {
    is_held(cx).then(|| deferred(Overlay).with_priority(usize::MAX))
}

/// Hands out the keys and draws them, once they are to be shown. It comes
/// last, when all elements have reported.
struct Overlay;

impl Element for Overlay {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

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
        let style = Style { position: gpui_kit::Position::Absolute, ..Style::default() };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let shortcuts = shortcuts(cx);
        let without_numbers = digits_are_text(window);
        let state = cx.default_global::<State>();
        let mut found = std::mem::take(&mut state.found);
        found.retain(|target| !without_numbers || !matches!(target.wish, Wish::Number(_)));
        let wishes: Vec<(Wish, bool)> = found.iter().map(|target| (target.wish.clone(), target.minor)).collect();
        let keys = assign(&wishes, &state.given, &shortcuts);
        let mut seen: HashMap<Wish, usize> = HashMap::new();
        state.targets.clear();
        for (key, target) in keys.into_iter().zip(found) {
            let nth = seen.entry(target.wish.clone()).or_default();
            *nth += 1;
            let Some(key) = key else { continue };
            state.given.insert((target.wish.clone(), *nth - 1), key.clone());
            state.targets.push((key, target));
        }
        if !state.shown {
            return Vec::new();
        }
        let (typed, targets) = (state.typed.clone(), state.targets.clone());
        targets
            .iter()
            .filter(|(key, _)| key.starts_with(&typed))
            .map(|(key, target)| {
                let mut label = render_key(key, typed.len(), &target.wish, cx);
                let size = label.layout_as_root(AvailableSpace::min_size(), window, cx);
                let bounds = target.bounds;
                // The key covers as little as possible of what it is for.
                let on_left_edge =
                    |share: f32| point(bounds.left() - size.width * share, bounds.center().y - size.height / 2.);
                let at = match (&target.wish, target.kind) {
                    (Wish::Number(_), _) => on_left_edge(0.4),
                    (_, Kind::Field) => on_left_edge(0.5),
                    (_, Kind::Text) => point(bounds.left(), bounds.top() + size.height * 0.6),
                    (_, Kind::Button) => {
                        point(bounds.center().x - size.width / 2., bounds.bottom() - size.height * 0.35)
                    }
                };
                let end = window.viewport_size();
                let at = point(
                    at.x.clamp(px(0.), (end.width - size.width).max(px(0.))),
                    at.y.clamp(px(0.), (end.height - size.height).max(px(0.))),
                );
                label.prepaint_at(at, window, cx);
                label
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        labels: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        for label in labels {
            label.paint(window, cx);
        }
    }
}

/// The small box with a key; what was typed of it is dimmed.
fn render_key(key: &str, typed: usize, wish: &Wish, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let key = key.to_uppercase();
    let name = match wish {
        Wish::Letter { name, .. } => format!("{key}: {name}"),
        Wish::Number(_) => key.clone(),
    };
    let (done, left) = key.split_at(typed);
    div()
        .id(SharedString::from(format!("access-key-{key}")))
        .role(Role::Label)
        .test_support()
        .aria_label(SharedString::from(name))
        .flex()
        .justify_center()
        .min_w(sized(17.))
        .px(sized(4.))
        .rounded(sized(4.))
        .border_1()
        .border_color(theme.background)
        .bg(theme.foreground)
        .text_color(theme.background)
        .text_smallest(cx)
        .font_weight(FontWeight::SEMIBOLD)
        .children((!done.is_empty()).then(|| div().opacity(0.5).child(done.to_owned())))
        .child(left.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn letter(name: &str) -> (Wish, bool) {
        (Wish::Letter { name: name.to_owned().into(), best: None }, false)
    }

    fn number(id: usize) -> (Wish, bool) {
        (Wish::Number(id.to_string().into()), false)
    }

    fn keys(wishes: &[(Wish, bool)]) -> Vec<String> {
        assign(wishes, &HashMap::new(), &HashSet::new()).into_iter().map(Option::unwrap).collect()
    }

    /// Typing one key must never be the beginning of another.
    fn assert_unambiguous(keys: &[String]) {
        for (index, key) in keys.iter().enumerate() {
            for (other, longer) in keys.iter().enumerate() {
                assert!(index == other || !longer.starts_with(key.as_str()), "{key} and {longer}");
            }
        }
    }

    #[test]
    fn letters_come_from_the_name() {
        assert_eq!(keys(&[letter("Antworten"), letter("Allen antworten"), letter("Weiterleiten")]), ["a", "l", "w"]);
        // The beginning of a word comes before other letters.
        assert_eq!(keys(&[letter("Reply"), letter("Reply all")]), ["r", "a"]);
        // Letters no other keyboard has are typed without their accent.
        assert_eq!(keys(&[letter("Évènement"), letter("Łącze"), letter("Öffnen")]), ["e", "l", "o"]);
        // A name without any still gets one.
        assert_eq!(keys(&[letter("…"), letter("Alle")]), ["b", "a"]);
    }

    #[test]
    fn a_first_letter_wins_over_a_later_one() {
        assert_eq!(keys(&[letter("Kontakte"), letter("Kalender"), letter("Antworten")]), ["k", "l", "a"]);
    }

    #[test]
    fn a_fixed_letter_comes_first() {
        let calendar = (Wish::Letter { name: "Kalender".into(), best: Some('k') }, false);
        assert_eq!(keys(&[letter("Kontakte"), calendar]), ["o", "k"]);
    }

    #[test]
    fn many_buttons_get_two_letters_the_minor_ones_first() {
        let mut wishes: Vec<_> = (0..25).map(|_| letter("Antworten")).collect();
        wishes.extend((0..60).map(|index| (letter(&format!("Speichern {index}")).0, true)));
        let keys = keys(&wishes);
        assert_unambiguous(&keys);
        assert_eq!(keys.iter().take(20).map(String::len).max(), Some(1));
        assert!(keys.iter().all(|key| key.len() <= 2));
    }

    #[test]
    fn even_hundreds_of_buttons_stay_unambiguous() {
        let wishes: Vec<_> = (0..500).map(|_| letter("Öffnen")).collect();
        assert_unambiguous(&keys(&wishes));
    }

    #[test]
    fn numbers_count_through_with_the_same_length() {
        let nine: Vec<_> = (0..9).map(number).collect();
        assert_eq!(keys(&nine), ["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        let ten: Vec<_> = (0..10).map(number).collect();
        assert_eq!(keys(&ten)[..2], ["01", "02"]);
        assert_eq!(keys(&ten)[9], "10");
        assert_unambiguous(&keys(&(0..120).map(number).collect::<Vec<_>>()));
    }

    /// Alt+1 stays the shortcut it is, also with a few entries on screen.
    #[test]
    fn no_key_is_a_shortcut() {
        let shortcuts: HashSet<char> = "123a".chars().collect();
        let keys = |wishes: &[(Wish, bool)]| -> Vec<String> {
            assign(wishes, &HashMap::new(), &shortcuts).into_iter().map(Option::unwrap).collect()
        };
        assert_eq!(keys(&[number(0), number(1), letter("Antworten")]), ["01", "02", "n"]);
        let fixed = (Wish::Letter { name: "Areas".into(), best: Some('a') }, false);
        assert_eq!(keys(&[fixed]), ["r"]);
        let many = keys(&(0..200).map(|_| letter("Antworten")).collect::<Vec<_>>());
        assert_unambiguous(&many);
        assert!(many.iter().all(|key| !key.starts_with('a')));
    }

    /// A message that arrives while the keys are shown moves the others
    /// down; their numbers go with them.
    #[test]
    fn keys_stay_with_their_elements() {
        let given: HashMap<_, _> =
            [((number(1).0, 0), "1".to_owned()), ((letter("Antworten").0, 0), "a".to_owned())].into();
        let wishes = [number(7), number(1), letter("Archivieren"), letter("Antworten"), letter("Antworten")];
        let keys: Vec<_> = assign(&wishes, &given, &HashSet::new()).into_iter().map(Option::unwrap).collect();
        assert_eq!(keys, ["2", "1", "r", "a", "n"]);
        // There is no tenth number with one digit.
        let given = (1..10).map(|id| ((number(id).0, 0), id.to_string())).collect();
        assert_eq!(assign(&[number(10)], &given, &HashSet::new()), [None]);
    }

    /// The areas have letters of their own, which their names contain.
    #[test]
    fn the_letters_of_the_areas_fit_every_language() {
        for language in crate::i18n::LANGUAGES.iter().map(|language| language.id) {
            let i18n = crate::i18n::I18n::new(language);
            let mut seen = Vec::new();
            for area in ["nav-search", "nav-mail", "nav-contacts", "nav-calendar", "nav-files", "nav-settings"] {
                let name = i18n.t(if area == "nav-settings" { "settings-heading" } else { area });
                let key = i18n.t(&format!("{area}-key")).to_lowercase();
                assert_eq!(key.len(), 1, "{language}: {area}");
                assert!(letters_of(&name).contains(&key.chars().next().unwrap()), "{language}: {key} is not in {name}");
                assert!(!seen.contains(&key), "{language}: {key} twice");
                seen.push(key);
            }
        }
    }

    #[test]
    fn digits_of_a_french_keyboard_need_no_shift() {
        assert_eq!("&é\"'(-è_çà".chars().map(|c| typed_char(c).unwrap()).collect::<String>(), "1234567890");
        assert_eq!(typed_char('K'), Some('k'));
        assert_eq!(typed_char('/'), None);
    }
}
