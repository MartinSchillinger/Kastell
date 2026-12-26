//! A WYSIWYG editor for the HTML fields: mail bodies, signatures and event
//! descriptions.
//!
//! It edits a [`Document`] from the core, which also turns it into HTML and
//! plain text. The lines are drawn with gpui-kit's rich-text blocks (the
//! same that show HTML mail), each as a keyed leaf of its editor host: the
//! geometry the leaves report after layout places the caret, paints the
//! selection and maps clicks and arrow keys to places in the text. Typing
//! and input methods come through GPUI's input handler.

mod element;
mod input;

use crate::access_keys::AccessKeys;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::base::text::editor_host::{
    BlockNode, CaretAffinity, FlowPosition, ImageNode, InlineNode, LeafGeometry, LinkMark, Paragraph, RenderContext,
    TextMark,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, Sizable};
use gpui_kit::{
    AnyElement, App, AppContext, Bounds, ClipboardItem, Context, CursorStyle, ElementId, Entity, EventEmitter,
    FocusHandle, Focusable, Image, ImageSource, InteractiveElement, IntoElement, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Pixels, Point, Render, Resource, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window, actions, div, point,
    prelude::FluentBuilder, px, rems,
};
use kastell_core::richtext::{self, BlockKind, Document, IMAGE, Mark, Pos, Style, TouchedLinks};

use crate::i18n::t;
use crate::text_size::{SmallestText as _, sized};

actions!(
    rich_text,
    [
        MoveLeft,
        MoveRight,
        MoveUp,
        MoveDown,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        LineStart,
        LineEnd,
        SelectLineStart,
        SelectLineEnd,
        DocumentStart,
        DocumentEnd,
        SelectDocumentStart,
        SelectDocumentEnd,
        SelectAll,
        Backspace,
        Delete,
        DeleteWordLeft,
        DeleteWordRight,
        Newline,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
    ]
);

/// The key context of the editor.
const CONTEXT: &str = "RichText";

/// Registers the editor's keys. Call once at start.
pub fn bind_keys(cx: &mut App) {
    let c = Some(CONTEXT);
    let mac = cfg!(target_os = "macos");
    let p = |mac_key: &'static str, other: &'static str| if mac { mac_key } else { other };
    cx.bind_keys([
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("up", MoveUp, c),
        KeyBinding::new("down", MoveDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new(p("alt-left", "ctrl-left"), WordLeft, c),
        KeyBinding::new(p("alt-right", "ctrl-right"), WordRight, c),
        KeyBinding::new(p("alt-shift-left", "ctrl-shift-left"), SelectWordLeft, c),
        KeyBinding::new(p("alt-shift-right", "ctrl-shift-right"), SelectWordRight, c),
        KeyBinding::new("home", LineStart, c),
        KeyBinding::new("end", LineEnd, c),
        KeyBinding::new("shift-home", SelectLineStart, c),
        KeyBinding::new("shift-end", SelectLineEnd, c),
        KeyBinding::new(p("cmd-left", "home"), LineStart, c),
        KeyBinding::new(p("cmd-right", "end"), LineEnd, c),
        KeyBinding::new(p("cmd-shift-left", "shift-home"), SelectLineStart, c),
        KeyBinding::new(p("cmd-shift-right", "shift-end"), SelectLineEnd, c),
        KeyBinding::new(p("cmd-up", "ctrl-home"), DocumentStart, c),
        KeyBinding::new(p("cmd-down", "ctrl-end"), DocumentEnd, c),
        KeyBinding::new(p("cmd-shift-up", "ctrl-shift-home"), SelectDocumentStart, c),
        KeyBinding::new(p("cmd-shift-down", "ctrl-shift-end"), SelectDocumentEnd, c),
        KeyBinding::new(p("cmd-a", "ctrl-a"), SelectAll, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new(p("alt-backspace", "ctrl-backspace"), DeleteWordLeft, c),
        KeyBinding::new(p("alt-delete", "ctrl-delete"), DeleteWordRight, c),
        KeyBinding::new("enter", Newline, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new(p("cmd-c", "ctrl-c"), Copy, c),
        KeyBinding::new(p("cmd-x", "ctrl-x"), Cut, c),
        KeyBinding::new(p("cmd-v", "ctrl-v"), Paste, c),
        KeyBinding::new(p("cmd-z", "ctrl-z"), Undo, c),
        KeyBinding::new(p("cmd-shift-z", "ctrl-shift-z"), Redo, c),
        KeyBinding::new(p("cmd-y", "ctrl-y"), Redo, c),
        KeyBinding::new(p("cmd-b", "ctrl-b"), ToggleBold, c),
        KeyBinding::new(p("cmd-i", "ctrl-i"), ToggleItalic, c),
        KeyBinding::new(p("cmd-u", "ctrl-u"), ToggleUnderline, c),
    ]);
}

/// The editor reports every change of its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RichTextEvent {
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    None,
    Typing,
    Other,
}

#[derive(Clone)]
struct Snapshot {
    doc: Document,
    anchor: Pos,
    head: Pos,
}

/// Undo steps kept.
const HISTORY: usize = 200;

pub struct RichTextEditor {
    id: SharedString,
    /// The translation key of what the field is called.
    label: &'static str,
    focus_handle: FocusHandle,
    doc: Document,
    /// Where the selection started; the caret is at `head`.
    anchor: Pos,
    head: Pos,
    affinity: CaretAffinity,
    /// The x position up and down keep to.
    goal_x: Option<Pixels>,
    /// The formatting the next typed text gets, set by the toolbar with
    /// nothing selected.
    pending: Option<Style>,
    /// The text an input method is composing.
    marked: Option<Range<Pos>>,
    selecting: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    last_edit: Edit,
    dirty: bool,
    /// Where each line was laid out in the last frame, by line index.
    geometry: HashMap<u64, LeafGeometry>,
    /// What the images in the text show, by their Content-IDs.
    images: Arc<HashMap<String, Arc<Image>>>,
    scroll: ScrollHandle,
    /// Scroll the caret into view after the next layout.
    reveal: bool,
    link: Option<LinkBar>,
    /// It is part of a page that scrolls (see [`RichTextEditor::on_page`]).
    on_page: bool,
    /// Only plain text is kept, and the translation key of why (see [`RichTextEditor::set_plain_only`]).
    plain_only: Option<&'static str>,
    /// The translation key of what the toolbar says at its end (see [`RichTextEditor::set_status`]).
    status: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

/// The address field for a link, shown in the toolbar.
struct LinkBar {
    input: Entity<InputState>,
    range: Range<Pos>,
}

impl EventEmitter<RichTextEvent> for RichTextEditor {}

impl Focusable for RichTextEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RichTextEditor {
    /// An empty editor. `id` names its text area for tests and assistive
    /// technology, `label` is the translation key of what it is called.
    pub fn new(id: impl Into<SharedString>, label: &'static str, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            id: id.into(),
            label,
            focus_handle: cx.focus_handle().tab_stop(true).tab_index(0),
            doc: Document::default(),
            anchor: Pos::default(),
            head: Pos::default(),
            affinity: CaretAffinity::Downstream,
            goal_x: None,
            pending: None,
            marked: None,
            selecting: false,
            undo: Vec::new(),
            redo: Vec::new(),
            last_edit: Edit::None,
            dirty: false,
            geometry: HashMap::new(),
            images: Arc::default(),
            scroll: ScrollHandle::new(),
            reveal: false,
            link: None,
            on_page: false,
            plain_only: None,
            status: None,
            _subscriptions: Vec::new(),
        }
    }

    /// For an editor in the middle of a page that scrolls: the wheel turns
    /// the page, and the text only once the user is writing in it.
    pub fn on_page(mut self) -> Self {
        self.on_page = true;
        self
    }

    /// Whether the user writes in it, or in the field for a link's address.
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        let in_link = |bar: &LinkBar| bar.input.focus_handle(cx).contains_focused(window, cx);
        self.focus_handle.contains_focused(window, cx) || self.link.as_ref().is_some_and(in_link)
    }

    /// Shows HTML; the editor counts as unchanged afterwards.
    pub fn set_html(&mut self, html: &str, cx: &mut Context<Self>) {
        let doc = Document::from_html(html);
        let doc = if self.plain_only.is_some() { doc.flattened() } else { doc };
        self.set_document(doc, cx);
    }

    /// Like [`Self::set_html`], and keeps the images of the message in the
    /// text; see [`Document::from_html_with`].
    pub fn set_html_with(&mut self, html: &str, images: &HashMap<String, String>, cx: &mut Context<Self>) {
        self.set_document(Document::from_html_with(html, images), cx);
    }

    /// What an image in the text shows, by its Content-ID.
    pub fn set_image(&mut self, cid: String, image: Arc<Image>, cx: &mut Context<Self>) {
        Arc::make_mut(&mut self.images).insert(cid, image);
        cx.notify();
    }

    /// How many images it can show.
    pub fn images_loaded(&self) -> usize {
        self.images.len()
    }

    /// Puts images into the text at `at`, or at the caret, with what they
    /// show.
    pub fn insert_images(
        &mut self,
        at: Option<Pos>,
        images: Vec<(richtext::Image, Option<Arc<Image>>)>,
        cx: &mut Context<Self>,
    ) {
        if self.formatting_off() {
            return;
        }
        self.checkpoint(Edit::Other);
        let shown = Arc::make_mut(&mut self.images);
        shown.extend(images.iter().filter_map(|(image, content)| Some((image.cid.clone(), content.clone()?))));
        let at = self.doc.clamp(at.unwrap_or(self.head));
        let touched = self.release_links(at..at);
        let end = self.doc.insert_images(at, images.into_iter().map(|(image, _)| image).collect());
        self.link_urls(at..end, touched);
        self.select(end, false);
        self.changed(cx);
    }

    /// The place in the text under a point of the window, if the text is
    /// there.
    pub fn place_at(&self, at: Point<Pixels>) -> Option<Pos> {
        self.scroll.bounds().contains(&at).then(|| self.hit(at)).flatten().map(|(pos, _)| pos)
    }

    /// Shows plain text; the editor counts as unchanged afterwards.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let doc = if self.plain_only.is_some() { Document::from_lines(text) } else { Document::from_text(text) };
        self.set_document(doc, cx);
    }

    /// Shows a document; the editor counts as unchanged afterwards.
    pub fn set_document(&mut self, doc: Document, cx: &mut Context<Self>) {
        self.doc = doc;
        self.anchor = Pos::default();
        self.head = Pos::default();
        self.pending = None;
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.last_edit = Edit::None;
        self.dirty = false;
        self.link = None;
        cx.notify();
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The text as HTML.
    pub fn html(&self) -> String {
        self.doc.to_html()
    }

    /// The text as plain text.
    pub fn text(&self) -> String {
        self.doc.to_text()
    }

    /// Whether the text has no formatting at all, so plain text says it all.
    pub fn is_plain(&self) -> bool {
        self.doc
            .blocks
            .iter()
            .all(|b| b.kind == BlockKind::Paragraph && b.quote == 0 && b.runs.iter().all(|r| r.style.is_plain()))
    }

    /// Whether the text was changed since it was set.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Allows plain text only, where the field's account cannot keep
    /// formatting: the toolbar is greyed out and shows the translation of
    /// `hint`, formatting already in the text is dropped. `None` allows formatting again.
    pub fn set_plain_only(&mut self, hint: Option<&'static str>, cx: &mut Context<Self>) {
        if hint.is_some() && !self.is_plain() {
            // Undo would bring the formatting back.
            self.undo.clear();
            self.redo.clear();
            self.doc = self.doc.flattened();
            self.head = self.doc.clamp(self.head);
            self.anchor = self.doc.clamp(self.anchor);
            self.changed(cx);
        }
        self.pending = None;
        self.link = None;
        self.plain_only = hint;
        cx.notify();
    }

    /// Shows how the text stands at the end of the toolbar, for example
    /// whether it is saved. `status` is a translation key.
    pub fn set_status(&mut self, status: Option<&'static str>, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            cx.notify();
        }
    }

    /// Whether only plain text is allowed (see [`Self::set_plain_only`]).
    pub fn is_plain_only(&self) -> bool {
        self.plain_only.is_some()
    }

    /// Whether the formatting tools are off.
    fn formatting_off(&self) -> bool {
        self.plain_only.is_some()
    }

    // Selection ------------------------------------------------------------

    fn ordered(&self) -> (Pos, Pos) {
        if self.anchor <= self.head { (self.anchor, self.head) } else { (self.head, self.anchor) }
    }

    fn has_selection(&self) -> bool {
        self.anchor != self.head
    }

    /// Moves the caret, extending the selection when `extend` is set.
    fn select(&mut self, pos: Pos, extend: bool) {
        self.head = pos;
        if !extend {
            self.anchor = pos;
        }
        self.affinity = CaretAffinity::Downstream;
        self.pending = None;
        self.last_edit = Edit::None;
        self.reveal = true;
    }

    fn previous(&self, pos: Pos) -> Pos {
        if pos.offset == 0 {
            return if pos.block == 0 { pos } else { Pos::new(pos.block - 1, self.doc.blocks[pos.block - 1].len()) };
        }
        let text = &self.doc.blocks[pos.block].text;
        let offset = text[..pos.offset].char_indices().next_back().map_or(0, |(i, _)| i);
        Pos::new(pos.block, offset)
    }

    fn next(&self, pos: Pos) -> Pos {
        let text = &self.doc.blocks[pos.block].text;
        if pos.offset >= text.len() {
            return if pos.block + 1 < self.doc.blocks.len() { Pos::new(pos.block + 1, 0) } else { pos };
        }
        let len = text[pos.offset..].chars().next().map_or(0, char::len_utf8);
        Pos::new(pos.block, pos.offset + len)
    }

    fn word_left(&self, pos: Pos) -> Pos {
        if pos.offset == 0 {
            return self.previous(pos);
        }
        let text = &self.doc.blocks[pos.block].text[..pos.offset];
        let mut chars: Vec<(usize, char)> = text.char_indices().collect();
        while chars.last().is_some_and(|(_, c)| c.is_whitespace()) {
            chars.pop();
        }
        let word = chars.last().is_some_and(|(_, c)| c.is_alphanumeric());
        while chars.last().is_some_and(|(_, c)| !c.is_whitespace() && c.is_alphanumeric() == word) {
            chars.pop();
            if !word {
                break;
            }
        }
        Pos::new(pos.block, chars.last().map_or(0, |(i, c)| i + c.len_utf8()))
    }

    /// The word (or other character) at `pos`, for a double click.
    fn word_at(&self, pos: Pos) -> (Pos, Pos) {
        let text = &self.doc.blocks[pos.block].text;
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let Some(index) = chars.iter().position(|(i, _)| *i >= pos.offset).or(chars.len().checked_sub(1)) else {
            return (pos, pos);
        };
        let index = if chars[index].1.is_alphanumeric() || index == 0 || !chars[index - 1].1.is_alphanumeric() {
            index
        } else {
            index - 1
        };
        let end_of = |i: usize| chars.get(i).map_or(text.len(), |(o, _)| *o);
        if !chars[index].1.is_alphanumeric() {
            return (Pos::new(pos.block, chars[index].0), Pos::new(pos.block, end_of(index + 1)));
        }
        let mut first = index;
        while first > 0 && chars[first - 1].1.is_alphanumeric() {
            first -= 1;
        }
        let mut last = index;
        while last + 1 < chars.len() && chars[last + 1].1.is_alphanumeric() {
            last += 1;
        }
        (Pos::new(pos.block, chars[first].0), Pos::new(pos.block, end_of(last + 1)))
    }

    fn word_right(&self, pos: Pos) -> Pos {
        let text = &self.doc.blocks[pos.block].text;
        if pos.offset >= text.len() {
            return self.next(pos);
        }
        let mut chars = text[pos.offset..].char_indices().peekable();
        let mut end = text.len() - pos.offset;
        while chars.peek().is_some_and(|(_, c)| c.is_whitespace()) {
            chars.next();
        }
        let word = chars.peek().is_some_and(|(_, c)| c.is_alphanumeric());
        while let Some(&(i, c)) = chars.peek() {
            if c.is_whitespace() || c.is_alphanumeric() != word {
                end = i;
                break;
            }
            chars.next();
            if !word {
                end = chars.peek().map_or(text.len() - pos.offset, |(i, _)| *i);
                break;
            }
        }
        Pos::new(pos.block, pos.offset + end)
    }

    /// The place on the line above or below the caret, through the last
    /// layout.
    fn vertical(&mut self, down: bool) -> Pos {
        let pos = self.head;
        let Some(geometry) = self.geometry.get(&(pos.block as u64)) else {
            let block = if down { (pos.block + 1).min(self.doc.blocks.len() - 1) } else { pos.block.saturating_sub(1) };
            return self.doc.clamp(Pos::new(block, pos.offset));
        };
        let at = geometry.position_for_caret(gpui_kit::base::text::editor_host::Caret {
            index: pos.offset,
            affinity: self.affinity,
        });
        // Not that of a line with nothing but an image, which is as high.
        let line = self.geometry.values().map(LeafGeometry::line_height).fold(geometry.line_height(), Pixels::min);
        let x = *self.goal_x.get_or_insert(at.x);
        let mut y = if down { at.y + line * 1.5 } else { at.y - line * 0.5 };
        let top = self.geometry.values().map(|g| g.bounds().top()).fold(Pixels::MAX, Pixels::min);
        let bottom = self.geometry.values().map(|g| g.bounds().bottom()).fold(Pixels::MIN, Pixels::max);
        loop {
            if !down && y < top {
                return Pos::new(0, 0);
            }
            if down && y > bottom {
                return self.doc.end();
            }
            let Some((found, affinity)) = self.hit(point(x, y)) else { return pos };
            // Beside an image the same line goes on above the text.
            let moved = self.caret_top(found, affinity).is_none_or(|y| if down { y > at.y } else { y < at.y });
            if moved && found != pos {
                self.affinity = affinity;
                return found;
            }
            y += if down { line * 0.5 } else { line * -0.5 };
        }
    }

    /// The start or end of the visual line the caret is on.
    fn line_edge(&mut self, end: bool) -> Pos {
        let pos = self.head;
        let Some(geometry) = self.geometry.get(&(pos.block as u64)) else {
            return Pos::new(pos.block, if end { self.doc.blocks[pos.block].len() } else { 0 });
        };
        let at = geometry.position_for_caret(gpui_kit::base::text::editor_host::Caret {
            index: pos.offset,
            affinity: self.affinity,
        });
        let bounds = geometry.bounds();
        let y = at.y + geometry.caret_height() / 2.;
        let x = if end { bounds.right() + px(1000.) } else { bounds.left() - px(1000.) };
        let caret = geometry.caret_for_position(point(x, y));
        self.doc.clamp(Pos::new(pos.block, caret.index))
    }

    /// The place under a window point, from the last layout.
    fn hit(&self, at: Point<Pixels>) -> Option<(Pos, CaretAffinity)> {
        let distance = |bounds: Bounds<Pixels>| {
            let dy = if at.y < bounds.top() {
                bounds.top() - at.y
            } else if at.y > bounds.bottom() {
                at.y - bounds.bottom()
            } else {
                px(0.)
            };
            let dx = if at.x < bounds.left() {
                bounds.left() - at.x
            } else if at.x > bounds.right() {
                at.x - bounds.right()
            } else {
                px(0.)
            };
            (dy, dx)
        };
        let (key, geometry) = self.geometry.iter().min_by(|a, b| {
            distance(a.1.bounds()).partial_cmp(&distance(b.1.bounds())).unwrap_or(std::cmp::Ordering::Equal)
        })?;
        let caret = geometry.caret_for_position(at);
        let block = *key as usize;
        (block < self.doc.blocks.len()).then(|| (self.doc.clamp(Pos::new(block, caret.index)), caret.affinity))
    }

    // Editing ----------------------------------------------------------------

    fn checkpoint(&mut self, kind: Edit) {
        if !(kind == Edit::Typing && self.last_edit == Edit::Typing) {
            self.undo.push(Snapshot { doc: self.doc.clone(), anchor: self.anchor, head: self.head });
            if self.undo.len() > HISTORY {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.last_edit = kind;
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.reveal = true;
        cx.emit(RichTextEvent::Changed);
        cx.notify();
    }

    /// The formatting text typed at `pos` gets: the toolbar's choice, else
    /// that of the text before it, but a link only inside a link.
    fn typing_style(&self, pos: Pos) -> Style {
        if let Some(style) = &self.pending {
            return style.clone();
        }
        let block = &self.doc.blocks[pos.block];
        let mut style = block.style_at(pos.offset);
        if style.link.is_some() {
            let after = (pos.offset < block.len()).then(|| block.style_at(self.next(pos).offset));
            if after.and_then(|s| s.link) != style.link {
                style.link = None;
            }
        }
        style
    }

    /// Replaces the selection (or `range`) with text and puts the caret
    /// after it.
    fn replace(&mut self, range: Option<Range<Pos>>, text: &str, kind: Edit, cx: &mut Context<Self>) -> Range<Pos> {
        let range = range.unwrap_or_else(|| {
            let (start, end) = self.ordered();
            start..end
        });
        self.checkpoint(kind);
        let range = range.start.min(range.end)..range.start.max(range.end);
        let touched = self.release_links(range.clone());
        let mut style = self.typing_style(range.start);
        if touched.is_some_and(|t| t.released) {
            style.link = None;
        }
        let start = self.doc.delete(range);
        let end = self.doc.insert(start, text, &style);
        self.link_urls(start..end, touched);
        self.anchor = end;
        self.head = end;
        self.affinity = CaretAffinity::Downstream;
        self.goal_x = None;
        if kind != Edit::Typing || text.contains(' ') {
            self.pending = None;
        } else if self.pending.is_some() {
            // Keep typing in the chosen formatting.
            self.pending = Some(style);
        }
        self.changed(cx);
        start..end
    }

    /// Takes the links off web addresses that an edit of `range` touches,
    /// for [`Self::link_urls`] to link what is there after it. `None` where
    /// the text takes no links.
    fn release_links(&mut self, range: Range<Pos>) -> Option<TouchedLinks> {
        self.plain_only.is_none().then(|| self.doc.release_links(range))
    }

    fn link_urls(&mut self, range: Range<Pos>, touched: Option<TouchedLinks>) {
        if let Some(touched) = touched {
            self.doc.link_urls(range, touched);
        }
    }

    /// Deletes the text between two places, in either order.
    fn delete_range(&mut self, range: Range<Pos>, cx: &mut Context<Self>) {
        self.checkpoint(Edit::Other);
        let range = range.start.min(range.end)..range.start.max(range.end);
        let touched = self.release_links(range.clone());
        let at = self.doc.delete(range);
        self.link_urls(at..at, touched);
        self.select(at, false);
        self.changed(cx);
    }

    fn delete_to(&mut self, target: Pos, cx: &mut Context<Self>) {
        if self.has_selection() {
            self.replace(None, "", Edit::Other, cx);
            return;
        }
        if target == self.head {
            return;
        }
        self.delete_range(target..self.head, cx);
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        if !self.has_selection() && self.head.offset == 0 {
            let block = &self.doc.blocks[self.head.block];
            if self.head.block > 0 || block.kind != BlockKind::Paragraph || block.quote > 0 {
                self.checkpoint(Edit::Other);
                let before = self.previous(self.head);
                let touched = self.release_links(before..self.head);
                let at = self.doc.join_backward(self.head.block);
                self.link_urls(before..at, touched);
                self.select(at, false);
                self.changed(cx);
            }
            return;
        }
        let target = self.previous(self.head);
        self.delete_to(target, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_selection() {
            self.delete_to(self.head, cx);
            return;
        }
        let target = self.next(self.head);
        if target != self.head {
            self.delete_range(self.head..target, cx);
        }
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.word_left(self.head);
        self.delete_to(target, cx);
    }

    fn delete_word_right(&mut self, _: &DeleteWordRight, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_selection() {
            self.delete_to(self.head, cx);
            return;
        }
        let target = self.word_right(self.head);
        if target != self.head {
            self.delete_range(self.head..target, cx);
        }
    }

    fn newline(&mut self, _: &Newline, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_selection() {
            self.replace(None, "", Edit::Other, cx);
        }
        self.checkpoint(Edit::Other);
        let pending = self.pending.take();
        let touched = self.release_links(self.head..self.head);
        let at = self.doc.enter(self.head);
        self.link_urls(self.head..at, touched);
        self.select(at, false);
        self.pending = pending;
        self.changed(cx);
    }

    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.undo.pop() {
            self.redo.push(Snapshot { doc: self.doc.clone(), anchor: self.anchor, head: self.head });
            self.restore(snapshot, cx);
        }
    }

    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.redo.pop() {
            self.undo.push(Snapshot { doc: self.doc.clone(), anchor: self.anchor, head: self.head });
            self.restore(snapshot, cx);
        }
    }

    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.doc = snapshot.doc;
        self.anchor = self.doc.clamp(snapshot.anchor);
        self.head = self.doc.clamp(snapshot.head);
        self.last_edit = Edit::None;
        self.pending = None;
        self.marked = None;
        self.changed(cx);
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.has_selection() {
            let (start, end) = self.ordered();
            let text = self.doc.text_in(start..end).replace(IMAGE, "");
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn cut(&mut self, action: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        self.copy(&Copy, window, cx);
        let _ = action;
        if self.has_selection() {
            self.replace(None, "", Edit::Other, cx);
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace(None, &text, Edit::Other, cx);
        }
    }

    // Formatting ---------------------------------------------------------

    /// Whether the selection (or the caret's typing style) has `mark`.
    fn has_mark(&self, mark: Mark) -> bool {
        let (start, end) = self.ordered();
        if start == end {
            return mark.get(&self.typing_style(start));
        }
        self.doc.all(start..end, &|s| mark.get(s))
    }

    fn toggle_mark(&mut self, mark: Mark, cx: &mut Context<Self>) {
        if self.formatting_off() {
            return;
        }
        let (start, end) = self.ordered();
        if start == end {
            let mut style = self.typing_style(start);
            let on = !mark.get(&style);
            mark.set(&mut style, on);
            self.pending = Some(style);
            cx.notify();
            return;
        }
        let on = !self.doc.all(start..end, &|s| mark.get(s));
        self.checkpoint(Edit::Other);
        self.doc.restyle(start..end, &|s| mark.set(s, on));
        self.changed(cx);
    }

    fn set_kind(&mut self, kind: BlockKind, cx: &mut Context<Self>) {
        if self.formatting_off() {
            return;
        }
        let lines = self.doc.lines(self.anchor..self.head);
        self.checkpoint(Edit::Other);
        if kind == BlockKind::Paragraph {
            for index in lines {
                if !self.doc.blocks[index].kind.is_list() {
                    self.doc.blocks[index].kind = BlockKind::Paragraph;
                }
            }
        } else {
            self.doc.toggle_kind(lines, kind);
        }
        self.changed(cx);
    }

    fn toggle_quote(&mut self, cx: &mut Context<Self>) {
        if self.formatting_off() {
            return;
        }
        self.checkpoint(Edit::Other);
        self.doc.toggle_quote(self.doc.lines(self.anchor..self.head));
        self.changed(cx);
    }

    fn clear_formatting(&mut self, cx: &mut Context<Self>) {
        if self.formatting_off() {
            return;
        }
        let (start, end) = self.ordered();
        self.checkpoint(Edit::Other);
        self.pending = None;
        if start != end {
            self.doc.restyle(start..end, &|s| {
                *s = Style { link: s.link.take(), image: s.image.take(), ..Style::default() }
            });
        }
        for index in self.doc.lines(start..end) {
            if matches!(self.doc.blocks[index].kind, BlockKind::Heading(_)) {
                self.doc.blocks[index].kind = BlockKind::Paragraph;
            }
        }
        self.changed(cx);
    }

    /// The kind of the line the caret is on.
    fn current_kind(&self) -> BlockKind {
        self.doc.blocks[self.head.block.min(self.doc.blocks.len() - 1)].kind
    }

    /// The link under the caret or selection, with the text it covers.
    fn link_at(&self) -> Option<(Range<Pos>, String)> {
        let (start, end) = self.ordered();
        let block = &self.doc.blocks[start.block];
        for (range, style) in block.spans() {
            let touches = range.start <= start.offset && start.offset <= range.end;
            if let Some(url) = &style.link
                && touches
                && (start.block == end.block && end.offset <= range.end || start == end)
            {
                return Some((Pos::new(start.block, range.start)..Pos::new(start.block, range.end), url.clone()));
            }
        }
        None
    }

    fn open_link_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.formatting_off() {
            return;
        }
        let (start, end) = self.ordered();
        let (range, url) = match self.link_at() {
            Some((range, url)) if start == end || range.start <= start && end <= range.end => (range, url),
            _ => (start..end, String::new()),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("https://").default_value(url));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.apply_link(window, cx);
            }
        });
        self._subscriptions.push(subscription);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.link = Some(LinkBar { input, range });
        cx.notify();
    }

    fn apply_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.link.take() else { return };
        let url = bar.input.read(cx).value().trim().to_owned();
        self._subscriptions.clear();
        window.focus(&self.focus_handle, cx);
        if url.is_empty() {
            cx.notify();
            return;
        }
        let url = if url.contains("://") || url.starts_with("mailto:") {
            url
        } else if url.contains('@') && !url.contains('/') {
            format!("mailto:{url}")
        } else {
            format!("https://{url}")
        };
        self.checkpoint(Edit::Other);
        let range = bar.range;
        if range.start == range.end {
            let style = Style { link: Some(url.clone()), ..self.typing_style(range.start) };
            let shown = url.strip_prefix("mailto:").unwrap_or(&url).to_owned();
            let end = self.doc.insert(range.start, &shown, &style);
            self.anchor = end;
            self.head = end;
        } else {
            self.doc.restyle(range.clone(), &|s| s.link = Some(url.clone()));
            self.anchor = range.end;
            self.head = range.end;
        }
        self.changed(cx);
    }

    fn remove_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bar) = self.link.take() else { return };
        self._subscriptions.clear();
        window.focus(&self.focus_handle, cx);
        let range = if bar.range.start == bar.range.end {
            self.link_at().map(|(range, _)| range).unwrap_or(bar.range)
        } else {
            bar.range
        };
        self.checkpoint(Edit::Other);
        self.doc.restyle(range, &|s| s.link = None);
        self.changed(cx);
    }

    fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.link = None;
        self._subscriptions.clear();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    // Mouse --------------------------------------------------------------

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let Some((pos, affinity)) = self.hit(event.position) else { return };
        self.goal_x = None;
        match event.click_count {
            2 => {
                let (start, end) = self.word_at(pos);
                self.select(start, false);
                self.select(end, true);
            }
            3.. => {
                self.select(Pos::new(pos.block, 0), false);
                self.select(Pos::new(pos.block, self.doc.blocks[pos.block].len()), true);
            }
            _ => {
                self.select(pos, event.modifiers.shift);
                self.affinity = affinity;
                self.selecting = true;
            }
        }
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            self.selecting = false;
            return;
        }
        if let Some((pos, affinity)) = self.hit(event.position)
            && pos != self.head
        {
            self.select(pos, true);
            self.affinity = affinity;
            cx.notify();
        }
    }

    // Drawing --------------------------------------------------------------

    /// The selection backgrounds per line, for the editor host.
    fn decorations(&self, cx: &App) -> HashMap<u64, Vec<(Range<usize>, gpui_kit::Hsla)>> {
        let mut decorations = HashMap::new();
        if !self.has_selection() {
            return decorations;
        }
        let color = cx.theme().selection;
        let (start, end) = self.ordered();
        for (index, block) in self.doc.blocks.iter().enumerate().take(end.block + 1).skip(start.block) {
            let len = block.len();
            let from = if index == start.block { start.offset } else { 0 };
            let to = if index == end.block { end.offset } else { len };
            if from < to {
                decorations.insert(index as u64, vec![(from..to, color)]);
            }
        }
        decorations
    }

    /// Where the text line of a place begins, from the last layout.
    fn caret_top(&self, pos: Pos, affinity: CaretAffinity) -> Option<Pixels> {
        let caret = gpui_kit::base::text::editor_host::Caret { index: pos.offset, affinity };
        Some(self.geometry.get(&(pos.block as u64))?.position_for_caret(caret).y)
    }

    /// The caret, from the last layout: its top-left corner and height.
    fn caret(&self) -> Option<(Point<Pixels>, Pixels)> {
        let geometry = self.geometry.get(&(self.head.block as u64))?;
        let caret = gpui_kit::base::text::editor_host::Caret { index: self.head.offset, affinity: self.affinity };
        let at = geometry.position_for_caret(caret);
        let height = geometry.caret_height();
        let top = at.y + (geometry.line_height() - height) / 2.;
        Some((point(at.x, top.max(at.y)), height))
    }

    fn paragraph(&self, index: usize) -> Paragraph {
        let block = &self.doc.blocks[index];
        let marked = self.marked.as_ref().filter(|m| m.start.block == index && m.end.block == index);
        let mut marks: Vec<(Range<usize>, TextMark)> = block
            .spans()
            .filter(|(_, style)| !style.is_plain() && style.image.is_none())
            .map(|(range, style)| {
                let mark = TextMark {
                    bold: style.bold,
                    italic: style.italic,
                    underline: style.underline,
                    strikethrough: style.strike,
                    link: style.link.as_ref().map(|url| LinkMark { url: url.clone().into(), ..LinkMark::default() }),
                    ..TextMark::default()
                };
                (range, mark)
            })
            .collect();
        if let Some(marked) = marked {
            marks.push((marked.start.offset..marked.end.offset, TextMark::default().underline()));
        }
        let mut paragraph = Paragraph::default();
        let push_text = |paragraph: &mut Paragraph, range: Range<usize>| {
            let inside = |(marked, mark): &(Range<usize>, TextMark)| {
                let (start, end) = (marked.start.max(range.start), marked.end.min(range.end));
                (start < end).then(|| (start - range.start..end - range.start, mark.clone()))
            };
            let marks: Vec<_> = marks.iter().filter_map(inside).collect();
            paragraph.push(InlineNode::new(block.text[range].to_owned()).marks(marks));
        };
        let mut text_from = 0;
        for (range, style) in block.spans() {
            let Some(image) = &style.image else { continue };
            if text_from < range.start {
                push_text(&mut paragraph, text_from..range.start);
            }
            for _ in block.text[range.clone()].chars() {
                let mut node = ImageNode::default();
                node.url = image.cid.clone().into();
                node.alt = Some(image.alt.clone().into());
                node.width = image.width.map(|width| px(width as f32).into());
                paragraph.push(InlineNode::image(node));
            }
            text_from = range.end;
        }
        if text_from < block.len() || block.is_empty() {
            push_text(&mut paragraph, text_from..block.len());
        }
        paragraph.with_leaf_key(index as u64)
    }

    fn render_lines(&self, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let base = RenderContext::from_app(cx);
        let style = base.style().clone().with_paragraph_gap(rems(0.));
        let images = self.images.clone();
        let render_cx = base
            .with_style(style)
            .on_link_click(|_, _, _, _| {})
            .with_image_source(move |cid| image_source(&images, cid.as_ref()));
        let mut number = 0;
        let mut lines = Vec::with_capacity(self.doc.blocks.len());
        for (index, block) in self.doc.blocks.iter().enumerate() {
            let continues = index > 0 && {
                let before = &self.doc.blocks[index - 1];
                before.kind == block.kind && before.quote == block.quote
            };
            number = if continues { number + 1 } else { 1 };
            let node = match block.kind {
                BlockKind::Heading(level) => {
                    BlockNode::Heading { level: level.clamp(1, 3), children: self.paragraph(index), span: None }
                }
                _ => BlockNode::Paragraph(self.paragraph(index)),
            };
            let flow = FlowPosition::at(&[&node], 0, true);
            let mut line =
                div().w_full().min_w_0().child(node.render(index, flow, &render_cx, window, cx)).into_any_element();
            if block.kind.is_list() {
                let marker = if block.kind == BlockKind::Numbered { format!("{number}.") } else { "•".to_owned() };
                line = div()
                    .flex()
                    .items_start()
                    .child(div().flex_none().w(sized(24.)).pr_1p5().text_right().text_color(muted).child(marker))
                    .child(div().flex_1().min_w_0().child(line))
                    .into_any_element();
            }
            if matches!(block.kind, BlockKind::Heading(_)) && index > 0 {
                line = div().pt_1().child(line).into_any_element();
            }
            for _ in 0..block.quote {
                line = div().border_l_2().border_color(border).pl_3().child(line).into_any_element();
            }
            lines.push(line);
        }
        lines
    }

    fn toolbar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = |name: &str| SharedString::from(format!("{}-{name}", self.id));
        let off = self.formatting_off();
        let entity = cx.entity();
        let mark_button = |name: &str, icon: IconName, mark: Mark, label: &str, cx: &mut Context<Self>| {
            Button::new(id(name))
                .ghost()
                .small()
                .icon(icon)
                .tooltip(t(cx, label))
                .accessibility_label(t(cx, label))
                .selected(self.has_mark(mark))
                .disabled(off)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_mark(mark, cx);
                    window.focus(&this.focus_handle, cx);
                }))
                .access_key(t(cx, label))
                .minor()
                .available(!off)
        };
        let kind = self.current_kind();
        let kind_button = |name: &str, icon: IconName, target: BlockKind, label: &str, cx: &mut Context<Self>| {
            Button::new(id(name))
                .ghost()
                .small()
                .icon(icon)
                .tooltip(t(cx, label))
                .accessibility_label(t(cx, label))
                .selected(kind == target)
                .disabled(off)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_kind(target, cx);
                    window.focus(&this.focus_handle, cx);
                }))
                .access_key(t(cx, label))
                .minor()
                .available(!off)
        };
        let rule = cx.theme().border;
        let separator = move || div().flex_none().w(px(1.)).h(sized(18.)).mx_1().bg(rule);
        let heading_entity = entity.clone();
        let heading = Button::new(id("heading"))
            .ghost()
            .small()
            .icon(IconName::Heading)
            .tooltip(t(cx, "rich-heading"))
            .accessibility_label(t(cx, "rich-heading"))
            .selected(matches!(kind, BlockKind::Heading(_)))
            .disabled(off)
            .dropdown_menu(move |menu, _, cx| {
                let mut menu = menu;
                for (key, target) in [
                    ("rich-normal", BlockKind::Paragraph),
                    ("rich-heading-1", BlockKind::Heading(1)),
                    ("rich-heading-2", BlockKind::Heading(2)),
                    ("rich-heading-3", BlockKind::Heading(3)),
                ] {
                    let editor = heading_entity.clone();
                    menu = menu.item(PopupMenuItem::new(t(cx, key)).checked(kind == target).on_click(
                        move |_, window, cx| {
                            editor.update(cx, |this, cx| {
                                this.set_kind(target, cx);
                                window.focus(&this.focus_handle, cx);
                            });
                        },
                    ));
                }
                menu
            })
            .access_key(t(cx, "rich-heading"))
            .minor()
            .available(!off);
        let link_active = self.link_at().is_some();
        let mut bar = div()
            .id(id("toolbar"))
            .role(Role::Toolbar)
            .aria_label(t(cx, "rich-toolbar"))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .child(mark_button("bold", IconName::Bold, Mark::Bold, "rich-bold", cx))
            .child(mark_button("italic", IconName::Italic, Mark::Italic, "rich-italic", cx))
            .child(mark_button("underline", IconName::Underline, Mark::Underline, "rich-underline", cx))
            .child(mark_button("strike", IconName::Strikethrough, Mark::Strike, "rich-strike", cx))
            .child(separator())
            .child(heading)
            .child(kind_button("bullets", IconName::List, BlockKind::Bullet, "rich-bullets", cx))
            .child(kind_button("numbers", IconName::ListOrdered, BlockKind::Numbered, "rich-numbers", cx))
            .child(
                Button::new(id("quote"))
                    .ghost()
                    .small()
                    .icon(IconName::TextQuote)
                    .tooltip(t(cx, "rich-quote"))
                    .accessibility_label(t(cx, "rich-quote"))
                    .selected(self.doc.blocks[self.head.block.min(self.doc.blocks.len() - 1)].quote > 0)
                    .disabled(off)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_quote(cx);
                        window.focus(&this.focus_handle, cx);
                    }))
                    .access_key(t(cx, "rich-quote"))
                    .minor()
                    .available(!off),
            )
            .child(separator())
            .child(
                Button::new(id("link"))
                    .ghost()
                    .small()
                    .icon(IconName::Link)
                    .tooltip(t(cx, "rich-link"))
                    .accessibility_label(t(cx, "rich-link"))
                    .selected(link_active || self.link.is_some())
                    .disabled(off)
                    .on_click(cx.listener(|this, _, window, cx| this.open_link_bar(window, cx)))
                    .access_key(t(cx, "rich-link"))
                    .minor()
                    .available(!off),
            )
            .child(
                Button::new(id("clear"))
                    .ghost()
                    .small()
                    .icon(IconName::RemoveFormatting)
                    .tooltip(t(cx, "rich-clear"))
                    .accessibility_label(t(cx, "rich-clear"))
                    .disabled(off)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.clear_formatting(cx);
                        window.focus(&this.focus_handle, cx);
                    }))
                    .access_key(t(cx, "rich-clear"))
                    .minor()
                    .available(!off),
            );
        if let Some(hint) = self.plain_only.map(|key| t(cx, key)) {
            bar = bar.child(
                div()
                    .id(id("plain-hint"))
                    .role(Role::Status)
                    .test_support()
                    .aria_label(hint.clone())
                    .ml_2()
                    .text_smallest(cx)
                    .text_color(cx.theme().muted_foreground)
                    .child(hint.clone()),
            );
        }
        if let Some(status) = self.status.map(|key| t(cx, key)) {
            bar = bar.child(
                div()
                    .id(id("status"))
                    .role(Role::Status)
                    .test_support()
                    .aria_label(status.clone())
                    .ml_auto()
                    .pl_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(status.clone()),
            );
        }
        if let Some(link) = &self.link {
            let _ = window;
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .w_full()
                    .pt_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&link.input)
                                .small()
                                .id(id("link-url"))
                                .aria_label(t(cx, "rich-link-url"))
                                .access_field(t(cx, "rich-link-url"))
                                .minor(),
                        ),
                    )
                    .child(
                        Button::new(id("link-apply"))
                            .small()
                            .primary()
                            .label(t(cx, "rich-link-apply"))
                            .on_click(cx.listener(|this, _, window, cx| this.apply_link(window, cx)))
                            .access_key(t(cx, "rich-link-apply"))
                            .minor(),
                    )
                    .when(link_active, |el| {
                        el.child(
                            Button::new(id("link-remove"))
                                .small()
                                .ghost()
                                .label(t(cx, "rich-link-remove"))
                                .on_click(cx.listener(|this, _, window, cx| this.remove_link(window, cx)))
                                .access_key(t(cx, "rich-link-remove"))
                                .minor(),
                        )
                    })
                    .child(
                        Button::new(id("link-cancel"))
                            .small()
                            .ghost()
                            .label(t(cx, "rich-link-cancel"))
                            .on_click(cx.listener(|this, _, window, cx| this.cancel_link(window, cx)))
                            .access_key(t(cx, "rich-link-cancel"))
                            .minor(),
                    ),
            );
        }
        bar.into_any_element()
    }
}

/// What an image in the text shows. One that is not loaded shows its name:
/// its Content-ID, which the sender chose, must never be taken for the
/// address of an image to load.
fn image_source(images: &HashMap<String, Arc<Image>>, cid: &str) -> ImageSource {
    match images.get(cid) {
        Some(image) => image.clone().into(),
        None => ImageSource::Resource(Resource::Embedded(cid.to_owned().into())),
    }
}

impl Render for RichTextEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.head = self.doc.clamp(self.head);
        self.anchor = self.doc.clamp(self.anchor);
        let toolbar = self.toolbar(window, cx);
        let lines = self.render_lines(window, cx);
        let content =
            element::Content::new(cx.entity(), div().w_full().flex().flex_col().children(lines).into_any_element());
        let theme = cx.theme();
        let takes_wheel = !self.on_page || self.focus_handle.is_focused(window);
        div().size_full().flex().flex_col().gap_1().child(div().flex_none().child(toolbar)).child(
            div()
                .id(ElementId::Name(self.id.clone()))
                .test_support()
                .role(Role::MultilineTextInput)
                .aria_label(t(cx, self.label))
                .track_focus(&self.focus_handle)
                .key_context(CONTEXT)
                .flex_1()
                .min_h_0()
                .map(|el| if takes_wheel { el.overflow_y_scroll() } else { el.overflow_hidden() })
                .track_scroll(&self.scroll)
                // Otherwise the page around it would turn as well.
                .when(self.on_page && takes_wheel && self.scroll.max_offset().y > px(0.), |el| {
                    el.on_scroll(|_, _, cx| cx.stop_propagation())
                })
                .cursor(CursorStyle::IBeam)
                .text_color(theme.foreground)
                .on_action(cx.listener(|this, _: &MoveLeft, _, cx| {
                    let target = if this.has_selection() { this.ordered().0 } else { this.previous(this.head) };
                    this.goal_x = None;
                    this.select(target, false);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &MoveRight, _, cx| {
                    let target = if this.has_selection() { this.ordered().1 } else { this.next(this.head) };
                    this.goal_x = None;
                    this.select(target, false);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SelectLeft, _, cx| {
                    this.goal_x = None;
                    this.select(this.previous(this.head), true);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &SelectRight, _, cx| {
                    this.goal_x = None;
                    this.select(this.next(this.head), true);
                    cx.notify();
                }))
                .on_action(cx.listener(|this, _: &MoveUp, _, cx| this.vertical_move(false, false, cx)))
                .on_action(cx.listener(|this, _: &MoveDown, _, cx| this.vertical_move(true, false, cx)))
                .on_action(cx.listener(|this, _: &SelectUp, _, cx| this.vertical_move(false, true, cx)))
                .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.vertical_move(true, true, cx)))
                .on_action(cx.listener(|this, _: &WordLeft, _, cx| this.jump(this.word_left(this.head), false, cx)))
                .on_action(cx.listener(|this, _: &WordRight, _, cx| this.jump(this.word_right(this.head), false, cx)))
                .on_action(
                    cx.listener(|this, _: &SelectWordLeft, _, cx| this.jump(this.word_left(this.head), true, cx)),
                )
                .on_action(
                    cx.listener(|this, _: &SelectWordRight, _, cx| this.jump(this.word_right(this.head), true, cx)),
                )
                .on_action(cx.listener(|this, _: &LineStart, _, cx| {
                    let target = this.line_edge(false);
                    this.jump(target, false, cx)
                }))
                .on_action(cx.listener(|this, _: &LineEnd, _, cx| {
                    let target = this.line_edge(true);
                    this.jump(target, false, cx);
                    this.affinity = CaretAffinity::Upstream;
                }))
                .on_action(cx.listener(|this, _: &SelectLineStart, _, cx| {
                    let target = this.line_edge(false);
                    this.jump(target, true, cx)
                }))
                .on_action(cx.listener(|this, _: &SelectLineEnd, _, cx| {
                    let target = this.line_edge(true);
                    this.jump(target, true, cx);
                    this.affinity = CaretAffinity::Upstream;
                }))
                .on_action(cx.listener(|this, _: &DocumentStart, _, cx| this.jump(Pos::default(), false, cx)))
                .on_action(cx.listener(|this, _: &DocumentEnd, _, cx| this.jump(this.doc.end(), false, cx)))
                .on_action(cx.listener(|this, _: &SelectDocumentStart, _, cx| this.jump(Pos::default(), true, cx)))
                .on_action(cx.listener(|this, _: &SelectDocumentEnd, _, cx| this.jump(this.doc.end(), true, cx)))
                .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                    this.select(Pos::default(), false);
                    this.select(this.doc.end(), true);
                    cx.notify();
                }))
                .on_action(cx.listener(Self::backspace))
                .on_action(cx.listener(Self::delete))
                .on_action(cx.listener(Self::delete_word_left))
                .on_action(cx.listener(Self::delete_word_right))
                .on_action(cx.listener(Self::newline))
                .on_action(cx.listener(Self::copy))
                .on_action(cx.listener(Self::cut))
                .on_action(cx.listener(Self::paste))
                .on_action(cx.listener(Self::undo))
                .on_action(cx.listener(Self::redo))
                .on_action(cx.listener(|this, _: &ToggleBold, _, cx| this.toggle_mark(Mark::Bold, cx)))
                .on_action(cx.listener(|this, _: &ToggleItalic, _, cx| this.toggle_mark(Mark::Italic, cx)))
                .on_action(cx.listener(|this, _: &ToggleUnderline, _, cx| this.toggle_mark(Mark::Underline, cx)))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.selecting = false))
                .on_mouse_move(cx.listener(Self::on_mouse_move))
                .child(div().w_full().min_h_full().pb_2().child(content))
                .access_text(t(cx, self.label)),
        )
    }
}

impl RichTextEditor {
    fn jump(&mut self, target: Pos, extend: bool, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.select(target, extend);
        cx.notify();
    }

    fn vertical_move(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        if !extend && self.has_selection() {
            let (start, end) = self.ordered();
            self.select(if down { end } else { start }, false);
        }
        let goal = self.goal_x;
        let target = self.vertical(down);
        let affinity = self.affinity;
        self.select(target, extend);
        self.affinity = affinity;
        self.goal_x = self.goal_x.or(goal);
        cx.notify();
    }

    /// After a layout: scrolls the caret into view if it moved.
    fn reveal_caret(&mut self) -> bool {
        if !std::mem::take(&mut self.reveal) {
            return false;
        }
        let Some((top, height)) = self.caret() else { return false };
        let view = self.scroll.bounds();
        let offset = self.scroll.offset();
        let margin = px(8.);
        let delta = if top.y < view.top() {
            top.y - view.top() - margin
        } else if top.y + height > view.bottom() {
            top.y + height - view.bottom() + margin
        } else {
            return false;
        };
        self.scroll.set_offset(point(offset.x, offset.y - delta));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sender of a forwarded message chose its Content-IDs.
    #[test]
    fn a_missing_image_is_not_loaded_from_the_internet() {
        let known = Arc::new(Image::from_bytes(gpui_kit::ImageFormat::Png, vec![1]));
        let images = HashMap::from([("a@x".to_owned(), known)]);
        assert!(matches!(image_source(&images, "a@x"), ImageSource::Image(_)));
        for cid in ["https://x.example/a.png", "b@x"] {
            assert!(matches!(image_source(&images, cid), ImageSource::Resource(Resource::Embedded(_))), "{cid}");
        }
    }

    #[test]
    fn words_are_found_left_and_right() {
        let mut app = gpui_kit::TestAppContext::single();
        let window = app.add_empty_window();
        window.update(|window, cx| {
            let editor = cx.new(|cx| RichTextEditor::new("t", "t", window, cx));
            editor.update(cx, |editor, cx| {
                editor.set_text("Hallo  schöne, Welt", cx);
                assert_eq!(editor.word_right(Pos::new(0, 0)), Pos::new(0, 5));
                assert_eq!(editor.word_right(Pos::new(0, 5)), Pos::new(0, 14));
                assert_eq!(editor.word_right(Pos::new(0, 14)), Pos::new(0, 15));
                assert_eq!(editor.word_left(Pos::new(0, 20)), Pos::new(0, 16));
                assert_eq!(editor.word_left(Pos::new(0, 16)), Pos::new(0, 14));
                assert_eq!(editor.word_at(Pos::new(0, 9)), (Pos::new(0, 7), Pos::new(0, 14)));
                assert_eq!(editor.word_at(Pos::new(0, 20)), (Pos::new(0, 16), Pos::new(0, 20)));
                assert_eq!(editor.word_left(Pos::new(0, 7)), Pos::new(0, 0));
            });
        });
    }
}
