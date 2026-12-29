//! Draws the body of a message: the boxes that `kastell_core::html::boxes`
//! arranges, and in them the text, each piece in a text view of its own.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::TextView;
use gpui_kit::base::text::TextViewStyle;
use gpui_kit::base::{TextSelection, TextViewState};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AbsoluteLength, AnyElement, App, AppContext, Bounds, ClickEvent, CornersRefinement, DefiniteLength, Div, Entity,
    HighlightStyle, Hsla, Image, ImageFormat, ImageSource, InteractiveElement, IntoElement, MouseButton, ObjectFit,
    ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, StyledImage as _,
    Window, div, img, px, relative, rgb,
};
use kastell_core::html::boxes::{
    self, Align, Block, Border, Cell, Column, Columns, Document, Frame, Length, Line, LinkTo, Placed, Slot, Table,
    Text, TextStyle,
};
use kastell_core::html::colors::{Color, Palette};
use kastell_core::html::read_data_url;

use crate::a11y::Pressable as _;
use crate::incoming;
use crate::text_size::sized;

/// The body of a message as it is shown. It keeps its text views, so that
/// their text can be selected from a menu.
#[derive(Default)]
pub struct MessageBody {
    html: String,
    palette: Option<Palette>,
    document: Document,
    /// The text of the document in its order.
    texts: Vec<Entity<TextViewState>>,
    /// Images that come with the message, by their address.
    images: HashMap<String, Option<Arc<Image>>>,
    bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
}

type OnRightClick = Arc<dyn Fn(&SharedString, &mut App) + Send + Sync>;
type OnHover = Arc<dyn Fn(Option<&SharedString>, &mut App) + Send + Sync>;

/// What happens to the links of a message, next to opening them.
#[derive(Clone)]
pub struct LinkEvents {
    pub on_right_click: OnRightClick,
    pub on_hover: OnHover,
}

fn color(color: Color) -> Hsla {
    rgb(u32::from(color.red) << 16 | u32::from(color.green) << 8 | u32::from(color.blue)).into()
}

/// The colors of the theme that a message is drawn in.
pub fn palette(cx: &App) -> Palette {
    let theme = cx.theme();
    let color = |color: Hsla| {
        let [red, green, blue, _] = u32::from(theme.background.blend(color).to_rgb()).to_be_bytes();
        Color::new(red, green, blue)
    };
    Palette { background: color(theme.background), text: color(theme.foreground), link: color(theme.link) }
}

impl MessageBody {
    pub fn new(html: &str, cx: &mut App) -> Self {
        let mut body = Self::default();
        body.update(html, cx);
        body
    }

    /// Follows the message and the theme. Without a change, this does nothing.
    pub fn update(&mut self, html: &str, cx: &mut App) {
        let palette = palette(cx);
        if self.palette == Some(palette) && self.html == html {
            return;
        }
        self.document = boxes::arrange(html, &palette);
        self.palette = Some(palette);
        html.clone_into(&mut self.html);
        let texts = self.document.texts();
        self.texts.truncate(texts.len());
        for (i, text) in texts.into_iter().enumerate() {
            match self.texts.get(i) {
                Some(state) => state.update(cx, |state, cx| state.set_text(&text.html, cx)),
                None => self.texts.push(cx.new(|cx| TextViewState::html(&text.html, cx))),
            }
        }
        self.images.clear();
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    /// The pieces of its text, from the top to the bottom.
    pub fn texts(&self) -> &[Entity<TextViewState>] {
        &self.texts
    }

    /// Where it was drawn last.
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.bounds.get()
    }

    /// Selects all of its text, so that it can be copied.
    pub fn select_all(&self, window: &mut Window, cx: &mut App) {
        TextSelection::clear(window, cx);
        for text in &self.texts {
            text.update(cx, |text, cx| text.select_all(cx));
        }
        if let Some(first) = self.texts.first() {
            window.focus(&first.read(cx).focus_handle().clone(), cx);
        }
    }

    pub fn render(&mut self, links: &LinkEvents, cx: &App) -> AnyElement {
        let mut painter = Painter { texts: &self.texts, images: &mut self.images, next: 0, boxes: 0, links, cx };
        let blocks = painter.stack(&self.document.blocks);
        let bounds = Rc::clone(&self.bounds);
        // What is too wide does not reach out of the message.
        div()
            .w_full()
            .min_w_0()
            .overflow_x_hidden()
            .on_children_prepainted(move |children, _, _| {
                bounds.set(children.into_iter().reduce(|sum, child| sum.union(&child)).unwrap_or_default());
            })
            .flex()
            .flex_col()
            .children(blocks)
            .into_any_element()
    }
}

/// What a box stands in.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    /// Boxes below each other.
    Stack,
    /// Boxes next to each other, which give way where room is short.
    Line,
}

struct Painter<'a> {
    texts: &'a [Entity<TextViewState>],
    images: &'a mut HashMap<String, Option<Arc<Image>>>,
    /// The next text of the document.
    next: usize,
    /// How many boxes have a name so far.
    boxes: usize,
    links: &'a LinkEvents,
    cx: &'a App,
}

impl Painter<'_> {
    fn stack(&mut self, blocks: &[Placed]) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(blocks.len());
        for Placed { before, block } in blocks {
            if *before > 0. {
                out.push(div().flex_none().h(sized(*before)).into_any_element());
            }
            out.push(self.block(block, Around::Stack));
        }
        out
    }

    fn block(&mut self, block: &Block, around: Around) -> AnyElement {
        match block {
            Block::Text(text) => self.text(text, around),
            Block::Image(image) => self.image(image, around),
            Block::Frame(frame) => {
                let blocks = self.stack(&frame.blocks);
                let el = self.frame(frame, around).children(blocks);
                self.linked(el, frame.link.as_ref())
            }
            Block::Table(table) => self.table(table, around),
            Block::Line(line) => self.line(line),
            Block::Space(height) => div().flex_none().h(sized(*height)).into_any_element(),
            Block::Rule => div().flex_none().h(px(1.)).w_full().bg(self.cx.theme().border).into_any_element(),
        }
    }

    fn text(&mut self, text: &Text, around: Around) -> AnyElement {
        let Some(state) = self.texts.get(self.next) else { return div().into_any_element() };
        self.next += 1;
        let hover = Arc::clone(&self.links.on_hover);
        let right_click = Arc::clone(&self.links.on_right_click);
        let view = incoming::with_safe_links(TextView::new(state).selectable(true), move |link, cx| {
            right_click(link, cx);
        })
        .on_link_hover(move |link, _, cx| hover(link, cx))
        .when_some(self.text_style(&text.style), |view, style| view.style(style));
        let style = &text.style;
        let el = div()
            .min_w_0()
            .map(|el| if around == Around::Stack { el.w_full().flex_none() } else { el.max_w_full() })
            .when_some(style.size, |el, size| el.text_size(sized(size)))
            .when_some(style.line_height, |el, height| el.line_height(sized(height)))
            .map(|el| match style.align {
                Align::Start => el,
                Align::Center => el.text_center(),
                Align::End => el.text_right(),
            })
            .child(view);
        self.linked(el, text.link.as_ref())
    }

    /// The style of a text that does not look like others in Kastell.
    fn text_style(&self, style: &TextStyle) -> Option<TextViewStyle> {
        let usual = palette(self.cx);
        let gap = style.gap != 0. && style.gap != boxes::PARAGRAPH_GAP;
        let slot = matches!(style.slot, Slot::Color(_));
        if style.color == usual.text && style.link == usual.link && !gap && !slot {
            return None;
        }
        let theme = self.cx.theme();
        let text = color(style.color);
        let head = StyleRefinement::default().bg(text.opacity(0.08)).text_color(text);
        let mut view = TextViewStyle::default()
            .with_foreground(text)
            .with_muted_foreground(text)
            .with_link(color(style.link))
            .with_selection(theme.selection)
            .with_code_background(text.opacity(0.1))
            .with_border(text.opacity(0.25))
            .with_table_head(head)
            .with_dark(theme.is_dark())
            .with_paragraph_gap(sized(if style.gap == 0. { boxes::PARAGRAPH_GAP } else { style.gap }));
        let code = HighlightStyle { background_color: Some(text.opacity(0.1)), ..Default::default() };
        view = view.with_inline_code(code);
        if let Slot::Color(second) = style.slot {
            // This text is no code, it only has another color.
            let mut plain =
                StyleRefinement::default().p(px(0.)).bg(gpui_kit::transparent_black()).text_color(color(second));
            plain.text.font_family = Some(theme.font_family.clone());
            plain.text.font_size = Some(sized(style.size.unwrap_or(boxes::TEXT_SIZE)).into());
            view = view.with_inline_code(HighlightStyle::default()).with_inline_code_style(plain);
        }
        Some(view)
    }

    fn image(&mut self, image: &boxes::Image, around: Around) -> AnyElement {
        let source = self.source(&image.source);
        let label = SharedString::from(image.label.clone());
        let text = color(image.color);
        let picture = |el: gpui_kit::Img| {
            let mut el = el.with_fallback(move || div().text_color(text).child(label.clone()).into_any_element());
            el.style().corner_radii = corners(image.radius);
            el
        };
        let el = match (image.width, image.height) {
            (Some(Length::Pixels(width)), Some(height)) => div().w(sized(width)).max_w_full().child(
                // In a box of its own, so that the height follows where the
                // width gives way.
                div().w_full().aspect_ratio(width / height).child(picture(
                    // Without a shape of its own, it would take that of the file.
                    img(source).size_full().aspect_ratio(width / height).object_fit(ObjectFit::Fill),
                )),
            ),
            (width, height) => div().max_w_full().child(picture(
                img(source)
                    .max_w_full()
                    .when_some(width, |el, width| el.w(length(width)))
                    .when_some(height, |el, height| el.h(sized(height))),
            )),
        };
        let el = place(el.flex_none(), image.place, around);
        self.linked(el, image.link.as_ref())
    }

    /// Images in the message are not to be asked for from the network.
    fn source(&mut self, address: &str) -> ImageSource {
        if !address.starts_with("data:") {
            return SharedString::from(address.to_owned()).into();
        }
        let image = self.images.entry(address.to_owned()).or_insert_with(|| {
            let (media_type, bytes) = read_data_url(address)?;
            Some(Arc::new(Image::from_bytes(ImageFormat::from_mime_type(&media_type)?, bytes)))
        });
        // Nothing has the name of an image that nobody can read.
        image.clone().map_or_else(|| "unreadable".into(), ImageSource::Image)
    }

    fn frame(&self, frame: &Frame, around: Around) -> Div {
        let mut el = div().flex().flex_col().min_w_0().max_w_full();
        if around == Around::Stack {
            el = el.flex_none();
        }
        el = match frame.width {
            Some(width) => el.w(length(width)),
            None if !frame.fits && around == Around::Stack => el.w_full(),
            None => el,
        };
        if let Some(width) = frame.max_width {
            // Where the parent is narrower, that is what counts.
            el = match width {
                Length::Pixels(_) if frame.width.is_none() => el.max_w(length(width)),
                Length::Pixels(widest) => match frame.width {
                    Some(Length::Pixels(width)) => el.w(sized(width.min(widest))),
                    _ => el.max_w(sized(widest)),
                },
                Length::Share(_) => el.max_w(length(width)),
            };
        }
        if frame.width.is_some() || frame.max_width.is_some() || frame.fits {
            el = place(el, frame.place, around);
        }
        dress(el, frame)
    }

    /// Makes a box that is a link as a whole do what links do.
    fn linked(&mut self, el: Div, link: Option<&LinkTo>) -> AnyElement {
        let Some(link) = link else { return el.into_any_element() };
        self.boxes += 1;
        let url = SharedString::from(link.url.clone());
        let label = if link.label.is_empty() { url.clone() } else { SharedString::from(link.label.clone()) };
        let (hover, right_click) = (Arc::clone(&self.links.on_hover), Arc::clone(&self.links.on_right_click));
        let (tooltip, hovered, pressed) = (url.clone(), url.clone(), url.clone());
        el.id(("message-link", self.boxes))
            .role(Role::Link)
            .aria_label(label)
            .pressable(self.cx)
            .cursor_pointer()
            .tooltip(move |window, cx| incoming::link_tooltip(&tooltip, window, cx))
            .on_hover(move |over, _, cx| hover(over.then_some(&hovered), cx))
            .on_mouse_up(MouseButton::Right, move |_, _, cx| right_click(&pressed, cx))
            .on_click(move |event, _, cx| {
                if !is_drag(event) {
                    incoming::follow_link(&url, cx);
                }
            })
            .into_any_element()
    }

    fn table(&mut self, table: &Table, around: Around) -> AnyElement {
        let gap = sized(table.gap);
        let el = self.frame(&table.frame, around);
        let el = match &table.columns {
            Columns::Natural(count) => {
                let columns = u16::try_from(*count).unwrap_or(1);
                let mut grid = div().grid().grid_cols_max_content(columns).gap(gap).max_w_full();
                for row in &table.rows {
                    let mut left = *count;
                    for (i, cell) in row.cells.iter().enumerate() {
                        let last = i + 1 == row.cells.len();
                        let span = if last { left } else { cell.span.min(left) };
                        left -= span;
                        if span == 0 {
                            break;
                        }
                        let mut el = self.cell(cell).col_span(u16::try_from(span).unwrap_or(1));
                        if let (None, Some(background)) = (cell.frame.background, row.background) {
                            el = el.bg(color(background));
                        }
                        grid = grid.child(el);
                    }
                }
                el.child(grid)
            }
            Columns::Given(columns) => {
                let mut rows = Vec::with_capacity(table.rows.len());
                for row in &table.rows {
                    let mut from = 0;
                    let mut el = div().flex().w_full().min_w_0().gap(gap);
                    if let Some(background) = row.background {
                        el = el.bg(color(background));
                    }
                    for cell in &row.cells {
                        let to = (from + cell.span).min(columns.len());
                        let share = share(&columns[from.min(to)..to], columns, cell.rigid, table.frame.fits);
                        el = el.child(share.apply(self.cell(cell)));
                        from = to;
                    }
                    rows.push(el);
                }
                el.gap(gap).children(rows)
            }
        };
        self.linked(el, table.frame.link.as_ref())
    }

    fn cell(&mut self, cell: &Cell) -> Div {
        let blocks = self.stack(&cell.frame.blocks);
        let mut el = div().flex().flex_col().min_w_0();
        el = match cell.frame.vertical {
            Align::Start => el,
            Align::Center => el.justify_center(),
            Align::End => el.justify_end(),
        };
        dress(el, &cell.frame).children(blocks)
    }

    fn line(&mut self, line: &Line) -> AnyElement {
        let sized_columns = line.blocks.iter().any(|block| match block {
            Block::Frame(frame) => frame.width.is_some(),
            Block::Table(table) => table.frame.width.is_some(),
            _ => false,
        });
        let blocks: Vec<AnyElement> = line.blocks.iter().map(|block| self.block(block, Around::Line)).collect();
        div()
            .flex()
            .flex_none()
            .flex_wrap()
            .w_full()
            .min_w_0()
            .gap(sized(line.gap))
            .map(|el| if sized_columns { el.items_start() } else { el.items_center() })
            .map(|el| match line.align {
                _ if line.apart => el.justify_between(),
                Align::Start => el,
                Align::Center => el.justify_center(),
                Align::End => el.justify_end(),
            })
            .children(blocks)
            .into_any_element()
    }
}

/// How a cell takes its part of a row.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Share {
    basis: Option<Length>,
    grow: f32,
    shrink: f32,
}

impl Share {
    fn apply(self, mut el: Div) -> Div {
        if let Some(basis) = self.basis {
            el = el.flex_basis(length(basis));
        }
        el.flex_grow(self.grow).flex_shrink(self.shrink)
    }
}

/// The part of a row that a cell over `columns` takes, out of `all`.
fn share(columns: &[Column], all: &[Column], rigid: bool, fits: bool) -> Share {
    let shrink = if rigid { 0. } else { 1. };
    let (mut pixels, mut part, mut rest, mut content) = (0f32, 0f32, 0f32, false);
    for column in columns {
        match column {
            Column::Wide(Length::Pixels(width)) => pixels += width,
            Column::Wide(Length::Share(share)) => part += share,
            Column::Rest(weight) => rest += weight,
            Column::Content => content = true,
        }
    }
    let others_rest = all.iter().any(|column| matches!(column, Column::Rest(_)));
    if rest > 0. {
        // Their parts decide alone, not what is in them.
        return Share { basis: Some(Length::Pixels(pixels)), grow: rest, shrink };
    }
    if content {
        let grow = if fits || others_rest { 0. } else { 1. };
        return Share { basis: None, grow, shrink };
    }
    if part > 0. {
        return Share { basis: Some(Length::Share(part)), grow: part, shrink };
    }
    Share { basis: Some(Length::Pixels(pixels)), grow: 0., shrink }
}

fn length(length: Length) -> DefiniteLength {
    match length {
        Length::Pixels(pixels) => sized(pixels).into(),
        Length::Share(share) => relative(share),
    }
}

fn corners(radius: [f32; 4]) -> CornersRefinement<AbsoluteLength> {
    let [top_left, top_right, bottom_right, bottom_left] =
        radius.map(|radius| (radius > 0.).then(|| AbsoluteLength::from(sized(radius))));
    CornersRefinement { top_left, top_right, bottom_right, bottom_left }
}

fn place(el: Div, place: Align, around: Around) -> Div {
    match place {
        _ if around == Around::Line => el,
        Align::Start => el.self_start(),
        Align::Center => el.self_center(),
        Align::End => el.self_end(),
    }
}

/// Gives an element the colors, lines and spaces of a frame.
fn dress(mut el: Div, frame: &Frame) -> Div {
    let [top, right, bottom, left] = frame.padding.map(sized);
    el = el.pt(top).pr(right).pb(bottom).pl(left);
    if frame.min_height > 0. {
        el = el.min_h(sized(frame.min_height));
    }
    if let Some(background) = frame.background {
        el = el.bg(color(background));
    }
    // One color has to do for all sides.
    if let Some(Border { color: line, .. }) = frame.borders.iter().flatten().next() {
        let [top, right, bottom, left] = frame.borders.map(|side| px(side.map_or(0., |side| side.width)));
        el = el.border_color(color(*line)).border_t(top).border_r(right).border_b(bottom).border_l(left);
    }
    el.style().corner_radii = corners(frame.radius);
    el
}

/// Whether the mouse went on while it was down, to select text.
fn is_drag(event: &ClickEvent) -> bool {
    let ClickEvent::Mouse(click) = event else { return false };
    let way = click.up.position - click.down.position;
    way.x.abs() > px(4.) || way.y.abs() > px(4.)
}
