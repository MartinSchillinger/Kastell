//! Arranges a message as boxes: columns, cards, buttons, and text in the
//! sender's colors and sizes.
//!
//! The interface can draw boxes and run text through a view for simple HTML,
//! but knows neither tables that arrange a page nor CSS. So this works out
//! what a browser would, as far as emails make use of it: the boxes with
//! their sizes and colors, and in them pieces of simple HTML. A message
//! without any layout becomes a single such piece.
//!
//! All sizes are in pixels at the usual text size.

use std::rc::Rc;

use super::colors::{self, Color, Palette, Surface};
use super::css;
pub use super::css::Length;
use super::layout::{self, Element, Node, cells, escape, is_blank, is_layout, rows};

/// The space around paragraphs, headings and lists without one of their own.
pub const PARAGRAPH_GAP: f32 = 10.5;
/// The size of text of which the sender does not say.
pub const TEXT_SIZE: f32 = 14.;
/// The size CSS starts from, for `em` and the like.
const CSS_TEXT_SIZE: f32 = 16.;
/// How deep boxes stand in each other at most. What is deeper joins the box
/// around it. Drawing goes some steps deeper for each.
const MAX_DEPTH: usize = 24;
/// More columns than any table for people has.
const MAX_COLUMNS: usize = 40;

/// A message ready to be drawn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Document {
    pub blocks: Vec<Placed>,
}

/// A block and the space above it.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub before: f32,
    pub block: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Text(Text),
    Image(Image),
    Frame(Frame),
    Table(Table),
    /// Blocks next to each other, which go on in a new line at the end.
    Line(Line),
    /// Nothing, of this height.
    Space(f32),
    Rule,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// Paragraphs that look alike.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    /// Simple HTML: paragraphs, headings, lists and plain tables. What is in
    /// `code` has the color of the [`Slot`].
    pub html: String,
    pub style: TextStyle,
    /// Leads to this address as a whole, for links that do not want to look
    /// like one.
    pub link: Option<LinkTo>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    /// `None` is the usual size.
    pub size: Option<f32>,
    pub line_height: Option<f32>,
    pub color: Color,
    pub link: Color,
    pub slot: Slot,
    pub align: Align,
    /// The space between the paragraphs.
    pub gap: f32,
}

/// What `code` stands for in a [`Text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Slot {
    #[default]
    Unused,
    Code,
    /// A second color in the text.
    Color(Color),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTo {
    pub url: String,
    /// What it is called for people who do not see it.
    pub label: String,
}

/// An image with round corners or of a known size. All others are [`Text`].
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub source: String,
    /// Stands in its place if it does not load.
    pub label: String,
    pub color: Color,
    pub width: Option<Length>,
    pub height: Option<f32>,
    pub radius: [f32; 4],
    pub place: Align,
    pub link: Option<LinkTo>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

/// A box around blocks. Sides go clockwise from the top, corners from the
/// top left.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    pub width: Option<Length>,
    pub max_width: Option<Length>,
    pub min_height: f32,
    /// Only as wide as what is in it.
    pub fits: bool,
    pub place: Align,
    /// Where its blocks stand if it is higher than they are.
    pub vertical: Align,
    pub padding: [f32; 4],
    pub borders: [Option<Border>; 4],
    pub radius: [f32; 4],
    pub background: Option<Color>,
    pub link: Option<LinkTo>,
    pub blocks: Vec<Placed>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Table {
    /// The box around the rows; its `blocks` are empty.
    pub frame: Frame,
    pub columns: Columns,
    /// The space between cells.
    pub gap: f32,
    pub rows: Vec<Row>,
}

/// How the columns of a table share its width.
#[derive(Debug, Clone, PartialEq)]
pub enum Columns {
    /// Each is as wide as what is in it.
    Natural(usize),
    Given(Vec<Column>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Column {
    Wide(Length),
    /// A part of what the others leave, next to other parts.
    Rest(f32),
    /// As wide as what is in it, and a part of what no [`Rest`](Self::Rest)
    /// takes.
    Content,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub background: Option<Color>,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    /// How many columns it takes.
    pub span: usize,
    /// Small images only, which must not be squeezed.
    pub rigid: bool,
    pub frame: Frame,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub align: Align,
    /// Its blocks go to both ends.
    pub apart: bool,
    pub gap: f32,
    pub blocks: Vec<Block>,
}

impl Document {
    /// All text, from the top to the bottom and from the left to the right.
    pub fn texts(&self) -> Vec<&Text> {
        let mut texts = Vec::new();
        find_text(&self.blocks, &mut |text| texts.push(text));
        texts
    }
}

/// Arranges sanitised HTML with its styles in place (see
/// [`sanitize_styled`](super::sanitize_styled)).
pub fn arrange(html: &str, palette: &Palette) -> Document {
    let builder = Builder { palette };
    let mut out = Blocks::default();
    builder.flow(&layout::parse(html), &Context::new(palette), &mut out);
    let mut blocks = out.placed;
    if let Some(first) = blocks.first_mut() {
        first.before = 0.;
    }
    for placed in &mut blocks {
        text::finish(&mut placed.block);
    }
    while matches!(blocks.last(), Some(Placed { block: Block::Space(_), .. })) {
        blocks.pop();
    }
    Document { blocks }
}

/// What elements hand down to those in them.
#[derive(Clone)]
struct Context {
    size: Option<f32>,
    line_height: Option<LineHeight>,
    color: Option<Color>,
    align: Align,
    /// Where blocks that are not as wide as the page stand.
    place: Align,
    /// `align` comes from an attribute. That does not reach into tables.
    old_align: bool,
    look: Look,
    upper: Case,
    preformatted: bool,
    surface: Surface,
    depth: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum LineHeight {
    Pixels(f32),
    Times(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Case {
    AsWritten,
    Upper,
    Lower,
}

/// How a run of text looks, next to its size and color.
#[derive(Debug, Clone, Default, PartialEq)]
struct Look {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    code: bool,
    raised: Option<bool>,
    marked: Option<Color>,
    link: Option<Rc<Link>>,
}

#[derive(Debug, PartialEq)]
struct Link {
    url: String,
    /// The sender does not want it to be underlined.
    plain: bool,
    /// The color of the sender.
    color: Option<Color>,
}

impl Context {
    fn new(palette: &Palette) -> Self {
        Self {
            size: None,
            line_height: None,
            color: None,
            align: Align::Start,
            place: Align::Start,
            old_align: false,
            look: Look::default(),
            upper: Case::AsWritten,
            preformatted: false,
            surface: palette.page(),
            depth: 0,
        }
    }

    fn css_size(&self) -> f32 {
        self.size.unwrap_or(CSS_TEXT_SIZE)
    }

    fn line_pixels(&self) -> Option<f32> {
        let size = self.size.unwrap_or(TEXT_SIZE);
        // Lines never run into each other.
        let least = size * 1.1;
        Some(match self.line_height? {
            LineHeight::Pixels(height) => height.max(least),
            LineHeight::Times(times) => (size * times).max(least),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Display {
    Block,
    Inline,
    InlineBlock,
    Flex,
}

/// The style of one element.
#[derive(Default)]
struct Style {
    hidden: bool,
    display: Option<Display>,
    /// Text and other boxes go beside it; `true` for the right side.
    float: Option<bool>,
    background: Option<(Color, f32)>,
    margin: [Option<f32>; 4],
    /// Left and right margins that take what is left.
    auto: [bool; 2],
    padding: [Option<f32>; 4],
    borders: [Side; 4],
    radius: [f32; 4],
    width: Option<Length>,
    max_width: Option<Length>,
    height: Option<Length>,
    vertical: Option<Align>,
    spacing: Option<f32>,
    /// Width and height count from border to border, not only the content.
    whole: [bool; 2],
}

#[derive(Default, Clone, Copy)]
struct Side {
    width: Option<f32>,
    visible: bool,
    color: Option<Color>,
}

fn align(value: &str) -> Option<Align> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" | "start" | "justify" => Some(Align::Start),
        "center" | "middle" | "-webkit-center" => Some(Align::Center),
        "right" | "end" => Some(Align::End),
        _ => None,
    }
}

fn vertical(value: &str) -> Option<Align> {
    match value.trim().to_ascii_lowercase().as_str() {
        "top" | "baseline" | "text-top" => Some(Align::Start),
        "middle" => Some(Align::Center),
        "bottom" | "text-bottom" => Some(Align::End),
        _ => None,
    }
}

/// One value for all four sides, or up to four as CSS counts them.
fn four<T: Copy>(values: &[T]) -> Option<[T; 4]> {
    Some(match values {
        [all] => [*all; 4],
        [y, x] => [*y, *x, *y, *x],
        [top, x, bottom] => [*top, *x, *bottom, *x],
        [top, right, bottom, left, ..] => [*top, *right, *bottom, *left],
        [] => return None,
    })
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

impl Style {
    /// Reads the attributes and the style of an element. What it hands down
    /// goes to `context`, which is that of the element around it.
    fn read(element: &Element, context: &mut Context, palette: &Palette) -> Self {
        let mut style = Self {
            whole: [element.is(&["table", "img"]), element.is(&["table", "tr", "td", "th", "img"])],
            ..Self::default()
        };
        let around = context.surface;
        let around_size = context.css_size();
        style.by_name(element, context);
        style.by_attributes(element, context);
        let mut link_color = None;
        let mut plain = false;
        let (mut opacity, mut max_height, mut line) = (1f32, None, None);
        let declarations = element.attr("style").map(css::declarations).unwrap_or_default();
        // Other lengths may count in it, wherever it stands.
        for declaration in &declarations {
            let size = match declaration.property.as_str() {
                "font-size" => font_size(&declaration.value, around_size),
                "font" => declaration
                    .value
                    .split_whitespace()
                    .find_map(|part| font_size(part.split('/').next().unwrap_or(part), around_size)),
                _ => None,
            };
            if size.is_some() {
                context.size = size;
            }
        }
        let em = context.css_size();
        let pixels = |value: &str| match css::length(value, em) {
            Some(Length::Pixels(pixels)) => Some(pixels.clamp(0., 300.)),
            _ => None,
        };
        for declaration in &declarations {
            let value = declaration.value.as_str();
            match declaration.property.as_str() {
                "display" => {
                    style.display = match value {
                        "none" => {
                            style.hidden = true;
                            continue;
                        }
                        "inline" => Some(Display::Inline),
                        "inline-block" | "inline-table" | "inline-flex" => Some(Display::InlineBlock),
                        "flex" => Some(Display::Flex),
                        // `table`, `table-cell` and the like say what the
                        // element is anyway.
                        "block" => Some(Display::Block),
                        _ => None,
                    };
                    style.hidden = false;
                }
                "visibility" => style.hidden |= matches!(value, "hidden" | "collapse"),
                "opacity" => opacity = value.parse().unwrap_or(1.),
                "box-sizing" if value == "border-box" => style.whole = [true; 2],
                "max-height" => max_height = css::length(value, em),
                "float" => {
                    style.float = match value {
                        "left" => Some(false),
                        "right" => Some(true),
                        _ => None,
                    }
                }
                "background" | "background-color" => {
                    // A picture behind text is not shown, but the color is.
                    let color = colors::parse(value).or_else(|| parts(value).find_map(|part| colors::parse(&part)));
                    if color.is_some() || declaration.property == "background-color" || value == "none" {
                        style.background = color;
                    }
                }
                "color" => {
                    if let Some((color, alpha)) = colors::parse(value) {
                        if alpha < 0.05 {
                            style.hidden |= element.name != "a";
                        }
                        context.color = Some(color);
                        link_color = Some(color);
                    }
                }
                "font-weight" => {
                    context.look.bold = match value {
                        "bold" | "bolder" => true,
                        "normal" | "lighter" => false,
                        number => number.parse::<f32>().map_or(context.look.bold, |weight| weight >= 600.),
                    }
                }
                "font-style" => context.look.italic = matches!(value, "italic" | "oblique"),
                "font" => {
                    let words: Vec<&str> = value.split_whitespace().collect();
                    context.look.bold = words.iter().any(|w| matches!(*w, "bold" | "600" | "700" | "800" | "900"));
                    context.look.italic = words.contains(&"italic");
                    line =
                        value.split_whitespace().find_map(|w| w.split_once('/')).and_then(|(_, l)| line_height(l, em));
                }
                "line-height" => line = line_height(value, em).or(line),
                "text-align" => {
                    if let Some(value) = align(value) {
                        context.align = value;
                        context.old_align = false;
                    }
                }
                "text-decoration" | "text-decoration-line" => {
                    let has = |line: &str| value.split_whitespace().any(|part| part == line);
                    plain = has("none");
                    if element.name != "a" {
                        context.look.underline |= has("underline");
                    }
                    context.look.strike |= has("line-through");
                }
                "text-transform" => {
                    context.upper = match value {
                        "uppercase" => Case::Upper,
                        "lowercase" => Case::Lower,
                        _ => Case::AsWritten,
                    }
                }
                "white-space" => context.preformatted = value.starts_with("pre") && value != "pre-line",
                "vertical-align" => style.vertical = vertical(value),
                "width" => style.width = css::length(value, em),
                "max-width" => style.max_width = css::length(value, em),
                "height" if value == "auto" => style.height = None,
                "height" | "min-height" => style.height = css::length(value, em).or(style.height),
                "border-spacing" => style.spacing = value.split_whitespace().find_map(pixels),
                "margin" => {
                    let values: Vec<&str> = value.split_whitespace().collect();
                    if let Some(sides) = four(&values) {
                        style.margin = sides.map(|side| pixels(side).or(Some(0.)));
                        style.auto = [sides[3] == "auto", sides[1] == "auto"];
                    }
                }
                "padding" => {
                    let values: Vec<f32> = value.split_whitespace().map(|v| pixels(v).unwrap_or(0.)).collect();
                    if let Some(sides) = four(&values) {
                        style.padding = sides.map(Some);
                    }
                }
                "border-radius" => {
                    let values: Vec<f32> =
                        value.split('/').next().unwrap_or(value).split_whitespace().map(|v| radius(v, em)).collect();
                    style.radius = four(&values).unwrap_or_default();
                }
                "border-top-left-radius" => style.radius[0] = radius(value, em),
                "border-top-right-radius" => style.radius[1] = radius(value, em),
                "border-bottom-right-radius" => style.radius[2] = radius(value, em),
                "border-bottom-left-radius" => style.radius[3] = radius(value, em),
                "border" => style.borders = [border(value, em); 4],
                "border-width" => {
                    let values: Vec<Option<f32>> = value.split_whitespace().map(|v| border_width(v, em)).collect();
                    for (side, width) in style.borders.iter_mut().zip(four(&values).unwrap_or_default()) {
                        side.width = width;
                    }
                }
                "border-style" => {
                    let values: Vec<bool> = value.split_whitespace().map(|v| !matches!(v, "none" | "hidden")).collect();
                    for (side, visible) in style.borders.iter_mut().zip(four(&values).unwrap_or_default()) {
                        side.visible = visible;
                    }
                }
                "border-color" => {
                    let values: Vec<Option<Color>> = parts(value).map(|v| colors::parse(&v).map(|c| c.0)).collect();
                    for (side, color) in style.borders.iter_mut().zip(four(&values).unwrap_or_default()) {
                        side.color = color;
                    }
                }
                property => {
                    for (i, name) in SIDES.iter().enumerate() {
                        if property.strip_prefix("margin-") == Some(name) {
                            style.margin[i] = pixels(value).or(Some(0.));
                            if i % 2 == 1 {
                                style.auto[usize::from(i == 1)] = value == "auto";
                            }
                        } else if property.strip_prefix("padding-") == Some(name) {
                            style.padding[i] = pixels(value);
                        } else if property.strip_prefix("border-") == Some(name) {
                            style.borders[i] = border(value, em);
                        }
                    }
                }
            }
        }
        if line.is_some() {
            context.line_height = line;
        }
        let nothing = |length: Option<Length>| matches!(length, Some(Length::Pixels(height)) if height <= 0.);
        // How senders hide the preview text and what is only for phones.
        style.hidden |= opacity <= 0.01 || nothing(max_height);
        if let Some((color, alpha)) = style.background {
            context.surface = palette.surface(color, alpha, around);
            // The color of the page around is no area of its own.
            if alpha < 0.02 || context.surface == around {
                style.background = None;
                context.surface = around;
            }
        }
        if element.name == "a"
            && let Some(url) = element.attr("href")
        {
            context.look.link = Some(Rc::new(Link { url: url.to_owned(), plain, color: link_color }));
        }
        style
    }

    /// What browsers do for an element without being told.
    fn by_name(&mut self, element: &Element, context: &mut Context) {
        let look = &mut context.look;
        match element.name.as_str() {
            "b" | "strong" => look.bold = true,
            "th" => {
                look.bold = true;
                context.align = Align::Center;
            }
            "i" | "em" | "cite" | "dfn" | "var" => look.italic = true,
            "u" | "ins" => look.underline = true,
            "s" | "strike" | "del" => look.strike = true,
            "code" | "tt" | "kbd" | "samp" => look.code = true,
            "sup" => look.raised = Some(true),
            "sub" => look.raised = Some(false),
            "mark" => self.background = Some((Color::new(254, 240, 138), 1.)),
            "small" => context.size = Some(context.css_size() / 1.2),
            "big" => context.size = Some(context.css_size() * 1.2),
            "center" => {
                context.align = Align::Center;
                context.old_align = true;
                context.place = Align::Center;
            }
            "p" | "ul" | "ol" | "dl" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre" => {
                self.margin[0] = Some(PARAGRAPH_GAP);
                self.margin[2] = Some(PARAGRAPH_GAP);
            }
            "dd" => self.margin[3] = Some(24.),
            _ => {}
        }
        // A table inside is its own box: the cell's own place counts.
        if element.is(&["td", "th"]) {
            self.vertical = Some(Align::Center);
        }
    }

    fn by_attributes(&mut self, element: &Element, context: &mut Context) {
        if element.is(&["td", "th", "tr", "table", "div", "p", "tbody", "thead", "tfoot"]) {
            self.background = element.attr("bgcolor").and_then(colors::parse);
        }
        if element.is(&["td", "th", "tr", "table", "img"]) {
            self.width = element.attr("width").and_then(|value| css::length(value, CSS_TEXT_SIZE));
            self.height = element.attr("height").and_then(|value| css::length(value, CSS_TEXT_SIZE));
        }
        if let Some(value) = element.attr("valign").and_then(vertical) {
            self.vertical = Some(value);
        }
        if let Some(value) = element.attr("align") {
            match element.name.as_str() {
                "table" => match align(value) {
                    Some(Align::Center) => self.auto = [true, true],
                    Some(Align::End) => self.float = Some(true),
                    // Only beside another table does it matter.
                    Some(Align::Start) => self.float = Some(false),
                    None => {}
                },
                "img" => {}
                _ => {
                    if let Some(value) = align(value) {
                        context.align = value;
                        context.place = value;
                        context.old_align = true;
                    }
                }
            }
        }
        if element.name == "font" {
            context.color = element.attr("color").and_then(colors::parse).map(|c| c.0).or(context.color);
            const SIZES: [f32; 7] = [10., 13., 16., 18., 24., 32., 48.];
            if let Some(size) = element.attr("size").and_then(|size| size.trim().parse::<usize>().ok()) {
                context.size = Some(SIZES[size.clamp(1, 7) - 1]);
            }
        }
    }

    fn padding(&self) -> [f32; 4] {
        self.padding.map(Option::unwrap_or_default)
    }

    fn drawn_borders(&self, palette: &Palette, on: Surface) -> [Option<Border>; 4] {
        self.borders.map(|side| {
            let width = side.width.unwrap_or(3.);
            // Lines are areas: what is light on a white page is dark on a
            // dark one.
            let color = side.color.map_or(palette.text(None, on), |color| palette.surface(color, 1., on).shown);
            (side.visible && width > 0.).then_some(Border { width, color })
        })
    }

    /// Whether the element is a box one can see.
    fn is_visible(&self) -> bool {
        self.background.is_some() || self.borders.iter().any(|side| side.visible && side.width != Some(0.))
    }
}

/// The parts of a value between spaces that are not in parentheses.
fn parts(value: &str) -> impl Iterator<Item = String> {
    let mut depth = 0usize;
    let mut parts = vec![String::new()];
    for c in value.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            c if c.is_whitespace() && depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(part) = parts.last_mut() {
            part.push(c);
        }
    }
    parts.into_iter().filter(|part| !part.is_empty())
}

fn font_size(value: &str, around: f32) -> Option<f32> {
    let size = match value {
        "xx-small" => 9.,
        "x-small" => 10.,
        "small" => 13.,
        "medium" => 16.,
        "large" => 18.,
        "x-large" => 24.,
        "xx-large" => 32.,
        "smaller" => around / 1.2,
        "larger" => around * 1.2,
        value => match css::length(value, around)? {
            Length::Pixels(pixels) if value.ends_with(|c: char| c.is_ascii_alphabetic()) || pixels == 0. => pixels,
            Length::Share(share) => around * share,
            Length::Pixels(_) => return None,
        },
    };
    // Below 2 it is meant to be hidden; else nobody has to strain their eyes.
    Some(if size < 2. { size.max(0.) } else { size.clamp(9., 80.) })
}

fn line_height(value: &str, em: f32) -> Option<LineHeight> {
    let height = match css::length(value, em)? {
        Length::Share(share) => LineHeight::Times(share),
        Length::Pixels(times) if value.ends_with(|c: char| c.is_ascii_digit() || c == '.') => LineHeight::Times(times),
        Length::Pixels(pixels) => LineHeight::Pixels(pixels),
    };
    Some(match height {
        LineHeight::Pixels(pixels) => LineHeight::Pixels(pixels.clamp(0., 200.)),
        LineHeight::Times(times) => LineHeight::Times(times.clamp(0., 4.)),
    })
}

/// A share is that of the size of the box, which is not known here. Senders
/// use it for circles.
fn radius(value: &str, em: f32) -> f32 {
    match css::length(value, em) {
        Some(Length::Pixels(pixels)) => pixels.clamp(0., 1000.),
        Some(Length::Share(share)) if share > 0.2 => 1000.,
        _ => 0.,
    }
}

fn border_width(value: &str, em: f32) -> Option<f32> {
    match value {
        "thin" => Some(1.),
        "medium" => Some(3.),
        "thick" => Some(5.),
        value => match css::length(value, em)? {
            Length::Pixels(pixels) => Some(pixels.clamp(0., 40.)),
            Length::Share(_) => None,
        },
    }
}

fn border(value: &str, em: f32) -> Side {
    let mut side = Side::default();
    for part in parts(value) {
        match part.as_str() {
            "none" | "hidden" => return Side::default(),
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => side.visible = true,
            part => {
                if let Some(width) = border_width(part, em) {
                    side.width = Some(width);
                } else if let Some((color, alpha)) = colors::parse(part) {
                    if alpha < 0.05 {
                        return Side::default();
                    }
                    side.color = Some(color);
                } else if part == "transparent" {
                    return Side::default();
                }
            }
        }
    }
    side
}

/// Something in a line of text.
enum Item {
    Text(Run),
    Break,
    /// With the space above and below, and the link it is in.
    Image(Image, [f32; 2], Option<Rc<Link>>),
    Boxed(Block, Option<bool>),
}

struct Run {
    text: String,
    look: Look,
    color: Color,
    link_color: Color,
    size: Option<f32>,
    line_height: Option<f32>,
    preformatted: bool,
}

/// Blocks below each other.
#[derive(Default)]
struct Blocks {
    placed: Vec<Placed>,
    /// The space the last one wants below itself.
    after: f32,
}

impl Blocks {
    fn push(&mut self, before: f32, block: Block, after: f32) {
        // Spaces do not add up: the larger one counts.
        let before = before.max(self.after);
        self.after = after;
        if let Block::Text(text) = block {
            self.push_text(before, text);
        } else {
            self.placed.push(Placed { before, block });
        }
    }

    /// Joins text that looks like that before it, so that a message without
    /// a layout stays in one piece.
    fn push_text(&mut self, before: f32, text: Text) {
        if let Some(Placed { block: Block::Text(last), .. }) = self.placed.last_mut()
            && last.link.is_none()
            && text.link.is_none()
            && let Some(style) = last.style.with(&text.style)
        {
            let single = |html: &str| html.starts_with("<p>") && html.matches("<p>").count() == 1;
            if before == 0. && last.html.ends_with("</p>") && single(&text.html) {
                last.html.truncate(last.html.len() - "</p>".len());
                last.html.push_str("<br>");
                last.html.push_str(&text.html["<p>".len()..]);
                last.style = style;
                return;
            }
            // Within one piece, all paragraphs stand equally far apart.
            if before > 0. && (single(&last.html) || before == last.style.gap) {
                last.html.push_str(&text.html);
                last.style = TextStyle { gap: before, ..style };
                return;
            }
        }
        self.placed.push(Placed { before, block: Block::Text(text) });
    }

    fn append(&mut self, before: f32, blocks: Blocks, after: f32) {
        let mut above = before;
        for placed in blocks.placed {
            self.push(placed.before.max(above), placed.block, 0.);
            above = 0.;
        }
        self.after = self.after.max(blocks.after).max(after).max(above);
    }
}

impl TextStyle {
    /// The style that fits both, if there is one.
    fn with(&self, other: &Self) -> Option<Self> {
        let slot = match (self.slot, other.slot) {
            (Slot::Unused, slot) | (slot, Slot::Unused) => slot,
            (one, two) if one == two => one,
            _ => return None,
        };
        (self.size == other.size
            && self.line_height == other.line_height
            && self.color == other.color
            && self.link == other.link
            && self.align == other.align)
            .then_some(Self { slot, ..self.clone() })
    }
}

struct Builder<'a> {
    palette: &'a Palette,
}

impl Builder<'_> {
    fn flow(&self, nodes: &[Node], context: &Context, out: &mut Blocks) {
        let mut items = Vec::new();
        self.collect(nodes, context, context, &mut items, out);
        self.end_text(&mut items, context, out);
    }

    /// Goes through the content of a block. Text and what flows with it
    /// gathers in `items` until a block ends it. `context` is that of the
    /// element, `block` that of the block it is in.
    fn collect(&self, nodes: &[Node], context: &Context, block: &Context, items: &mut Vec<Item>, out: &mut Blocks) {
        for node in nodes {
            let element = match node {
                Node::Text(text) => {
                    // Text without a size is not to be seen, but what stands
                    // in the same element may have one.
                    if context.size.is_none_or(|size| size >= 2.) {
                        items.push(Item::Text(self.run(text, context)));
                    }
                    continue;
                }
                Node::Element(element) => element,
            };
            let mut inner = context.clone();
            let style = Style::read(element, &mut inner, self.palette);
            if style.hidden {
                continue;
            }
            match element.name.as_str() {
                "br" => {
                    items.push(Item::Break);
                    continue;
                }
                "wbr" | "col" | "colgroup" | "area" | "map" => continue,
                "hr" => {
                    self.end_text(items, block, out);
                    out.push(PARAGRAPH_GAP, Block::Rule, PARAGRAPH_GAP);
                    continue;
                }
                "img" => {
                    self.image(element, &style, &inner, block, items, out);
                    continue;
                }
                _ => {}
            }
            let is_block = element.is(layout::BLOCK) || element.is(&["td", "th", "tr", "dt", "dd", "caption"]);
            let boxed = style.float.is_some() || style.display == Some(Display::InlineBlock);
            let looks_like_box = style.is_visible() && style.padding().iter().any(|side| *side > 0.);
            if boxed || !is_block && style.display != Some(Display::Block) && looks_like_box {
                items.extend(self.boxed(element, &style, inner).map(|block| Item::Boxed(block, style.float)));
            } else if is_block && style.display != Some(Display::Inline)
                || matches!(style.display, Some(Display::Block | Display::Flex))
            {
                self.end_text(items, block, out);
                self.block(element, &style, inner, out);
            } else {
                if style.background.is_some() {
                    inner.look.marked = Some(inner.surface.shown);
                }
                self.collect(&element.children, &inner, block, items, out);
            }
        }
    }

    fn run(&self, text: &str, context: &Context) -> Run {
        let link_color = context.look.link.as_ref().and_then(|link| link.color);
        Run {
            text: match context.upper {
                Case::AsWritten => text.to_owned(),
                Case::Upper => text.to_uppercase(),
                Case::Lower => text.to_lowercase(),
            },
            look: context.look.clone(),
            color: self.palette.text(context.color, context.surface),
            // Text in a link may have a color of its own.
            link_color: self.palette.link(link_color.and(context.color), context.surface),
            size: context.size,
            line_height: context.line_pixels(),
            preformatted: context.preformatted,
        }
    }

    fn image(
        &self,
        element: &Element,
        style: &Style,
        context: &Context,
        block: &Context,
        items: &mut Vec<Item>,
        out: &mut Blocks,
    ) {
        let pixels = |length: Option<Length>| match length {
            Some(Length::Pixels(pixels)) if pixels > 0. => Some(pixels.min(2000.)),
            _ => None,
        };
        let height = pixels(style.height);
        let source = element
            .attr("src")
            .filter(|source| ["http://", "https://", "data:image/"].iter().any(|scheme| source.starts_with(scheme)));
        let on_its_own = style.display == Some(Display::Block);
        if on_its_own {
            self.end_text(items, block, out);
        }
        let label = element.attr("alt").unwrap_or_default().trim().to_owned();
        // Pictures of one pixel count readers or keep a distance.
        let tiny = |length: Option<Length>| matches!(length, Some(Length::Pixels(pixels)) if pixels <= 2.);
        if tiny(style.width) || tiny(style.height) {
            if let Some(height) = height.filter(|height| *height > 2.) {
                items.push(Item::Boxed(Block::Space(height), None));
            }
        } else if let Some(source) = source {
            let widest = pixels(style.max_width).map(Length::Pixels);
            let width = match style.width {
                // "All there is, but no more than this": what is too wide
                // shrinks anyway.
                Some(Length::Share(1.0..)) if widest.is_some() => widest,
                Some(Length::Share(share)) if share > 0. => Some(Length::Share(share.min(1.))),
                width => pixels(width).map(Length::Pixels),
            };
            let link = context.look.link.as_ref().map(|link| LinkTo {
                url: link.url.clone(),
                label: if label.is_empty() { link.url.clone() } else { label.clone() },
            });
            let auto = style.auto == [true, true];
            let place = if on_its_own && !auto {
                block.place
            } else if auto {
                Align::Center
            } else {
                block.align
            };
            let around = [style.margin[0].unwrap_or(0.), style.margin[2].unwrap_or(0.)];
            let image = Image {
                source: source.to_owned(),
                label,
                color: self.palette.text(context.color, context.surface),
                width,
                height,
                radius: style.radius,
                place,
                link,
            };
            items.push(Item::Image(image, around, context.look.link.clone()));
        } else if !label.is_empty() {
            items.push(Item::Text(self.run(&label, context)));
        }
        if on_its_own {
            self.end_text(items, block, out);
        }
    }

    /// The box of an element.
    fn frame(&self, style: &Style, context: &Context, blocks: Vec<Placed>) -> Frame {
        let padding = style.padding();
        let borders = style.drawn_borders(self.palette, context.surface);
        let around = |whole: bool, one: usize, other: usize| {
            let border = |side: usize| borders[side].map_or(0., |border| border.width);
            if whole { 0. } else { padding[one] + padding[other] + border(one) + border(other) }
        };
        let width = |width: Option<Length>| match width? {
            Length::Pixels(pixels) if pixels > 0. => Some(Length::Pixels(pixels + around(style.whole[0], 1, 3))),
            Length::Share(share) if share > 0. => Some(Length::Share(share)),
            _ => None,
        };
        Frame {
            width: width(style.width),
            max_width: width(style.max_width),
            min_height: match style.height {
                Some(Length::Pixels(height)) if height > 0. => height.min(2000.) + around(style.whole[1], 0, 2),
                _ => 0.,
            },
            fits: false,
            place: match style.auto {
                [true, true] => Align::Center,
                [true, false] => Align::End,
                _ => Align::Start,
            },
            vertical: Align::Start,
            padding,
            borders,
            radius: if style.is_visible() { style.radius } else { [0.; 4] },
            background: style.background.map(|_| context.surface.shown),
            link: None,
            blocks,
        }
    }

    /// A box that stands in a line with others.
    fn boxed(&self, element: &Element, style: &Style, mut context: Context) -> Option<Block> {
        let link = context.look.link.clone().filter(|_| element.name == "a");
        if let Some(link) = &link {
            // The whole box is the link.
            context.color = context.color.filter(|_| link.color.is_some());
            context.look.link = None;
        }
        context.depth += 1;
        context.place = Align::Start;
        if element.name == "table" {
            let mut out = Blocks::default();
            self.table(element, style, context, &mut out);
            let mut placed = out.placed;
            return match placed.len() {
                0 => None,
                1 => placed.pop().map(|placed| placed.block),
                _ => Some(Block::Frame(Frame { fits: true, blocks: placed, ..Frame::default() })),
            };
        }
        let mut out = Blocks::default();
        self.flow(&element.children, &context, &mut out);
        let mut frame = self.frame(style, &context, without_edges(out.placed));
        frame.fits = true;
        frame.padding = with_margin(&frame, style);
        frame.link = link.map(|link| LinkTo { url: link.url.clone(), label: text_of(&element.children) });
        if frame.blocks.is_empty() && frame.background.is_none() && frame.min_height == 0. {
            return None;
        }
        if does_nothing(&frame) && frame.blocks.len() == 1 {
            return frame.blocks.pop().map(|placed| placed.block);
        }
        Some(Block::Frame(frame))
    }

    fn block(&self, element: &Element, style: &Style, mut context: Context, out: &mut Blocks) {
        let above = style.margin[0].unwrap_or(0.);
        let below = style.margin[2].unwrap_or(0.);
        if context.depth >= MAX_DEPTH {
            let nodes = layout::transform(vec![Node::Element(element.clone())]);
            let nodes = match nodes.as_slice() {
                [Node::Element(same)] if same.name == element.name => same.children.clone(),
                _ => nodes,
            };
            let mut inner = Blocks::default();
            self.flow(&nodes, &context, &mut inner);
            out.append(above, inner, below);
            return;
        }
        context.depth += 1;
        match element.name.as_str() {
            "table" => return self.table(element, style, context, out),
            "ul" | "ol" | "pre" => {
                if let Some(text) = self.simple(element, &context) {
                    out.push(above, Block::Text(text), below);
                }
                return;
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => return self.heading(element, style, context, out),
            _ => {}
        }
        let mut inner = Blocks::default();
        if style.display == Some(Display::Flex) {
            self.flex(element, &context, &mut inner);
        } else {
            self.flow(&element.children, &context, &mut inner);
        }
        let mut frame = self.frame(style, &context, Vec::new());
        if element.name == "blockquote" && frame.borders == [None; 4] && !style.is_visible() {
            let color = self.palette.surface(Color::new(210, 210, 215), 1., context.surface).shown;
            frame.borders[3] = Some(Border { width: 2., color });
            frame.padding[3] = frame.padding[3].max(12.);
        } else {
            frame.padding[3] += style.margin[3].filter(|_| !style.is_visible()).unwrap_or(0.);
            frame.padding[1] += style.margin[1].filter(|_| !style.is_visible()).unwrap_or(0.);
        }
        if element.name == "a"
            && style.is_visible()
            && let Some(link) = &context.look.link
        {
            frame.link = Some(LinkTo { url: link.url.clone(), label: text_of(&element.children) });
        }
        push_frame(frame, above, inner, below, out);
    }

    /// The children of a flex box, next to each other.
    fn flex(&self, element: &Element, context: &Context, out: &mut Blocks) {
        let mut blocks = Vec::new();
        for node in &element.children {
            match node {
                Node::Element(child) => {
                    let mut inner = context.clone();
                    let style = Style::read(child, &mut inner, self.palette);
                    if child.name == "img" {
                        let mut items = Vec::new();
                        self.image(child, &style, &inner, context, &mut items, out);
                        blocks.extend(items.into_iter().filter_map(|item| match item {
                            Item::Image(image, ..) => Some(Block::Image(image)),
                            _ => None,
                        }));
                    } else if !style.hidden {
                        blocks.extend(self.boxed(child, &style, inner));
                    }
                }
                Node::Text(text) if text.trim().is_empty() => {}
                text => {
                    let mut inner = Blocks::default();
                    self.flow(std::slice::from_ref(text), context, &mut inner);
                    blocks.extend(inner.placed.into_iter().map(|placed| placed.block));
                }
            }
        }
        if !blocks.is_empty() {
            out.push(0., Block::Line(Line { align: Align::Start, apart: false, gap: 0., blocks }), 0.);
        }
    }

    /// A heading keeps its place in the text and the size Kastell gives it,
    /// unless the sender chose one.
    fn heading(&self, element: &Element, style: &Style, mut context: Context, out: &mut Blocks) {
        let (above, below) = (style.margin[0].unwrap_or(0.), style.margin[2].unwrap_or(0.));
        if context.size.is_none() && !style.is_visible() {
            let mut inner = Blocks::default();
            self.flow(&element.children, &context, &mut inner);
            if let [Placed { block: Block::Text(text), .. }] = inner.placed.as_mut_slice()
                && text.style.size.is_none()
                && text.link.is_none()
                && let Some(html) = text.html.strip_prefix("<p>").and_then(|html| html.strip_suffix("</p>"))
                && !html.contains("<p>")
            {
                text.html = format!("<{0}>{html}</{0}>", element.name);
                out.append(above, inner, below);
                return;
            }
        }
        // Weight and size as in a browser.
        let given = element.attr("style").is_some_and(|style| style.contains("font-size") || style.contains("font:"));
        if !given {
            let times = match element.name.as_str() {
                "h1" => 2.,
                "h2" => 1.5,
                "h3" => 1.17,
                "h4" => 1.,
                "h5" => 0.83,
                _ => 0.67,
            };
            context.size = Some((context.css_size() * times).max(9.));
        }
        if !element.attr("style").is_some_and(|style| style.contains("font-weight")) {
            context.look.bold = true;
        }
        let mut inner = Blocks::default();
        self.flow(&element.children, &context, &mut inner);
        let frame = self.frame(style, &context, Vec::new());
        push_frame(frame, above, inner, below, out);
    }

    /// Lists, tables of data and the like, which the text view knows. They
    /// have one size and color.
    fn simple(&self, element: &Element, context: &Context) -> Option<Text> {
        let mut nodes = vec![Node::Element(element.clone())];
        self.simplify(&mut nodes, context);
        let nodes = layout::transform(nodes);
        // The look most of the text has.
        let mut looks = Blocks::default();
        self.flow(&element.children, context, &mut looks);
        let mut longest: Option<&Text> = None;
        find_text(&looks.placed, &mut |text| {
            if longest.is_none_or(|known| known.html.len() < text.html.len()) {
                longest = Some(text);
            }
        });
        let style = TextStyle { slot: Slot::Code, gap: PARAGRAPH_GAP, ..longest?.style.clone() };
        let mut html = String::new();
        layout::write_nodes(&nodes, &mut html);
        Some(Text { html, style, link: None })
    }

    /// Leaves only what the text view reads, and drops what is hidden.
    fn simplify(&self, nodes: &mut Vec<Node>, context: &Context) {
        nodes.retain_mut(|node| {
            let Node::Element(element) = node else { return true };
            let mut inner = context.clone();
            if Style::read(element, &mut inner, self.palette).hidden {
                return false;
            }
            element.attrs.retain(|(name, _)| {
                matches!(name.as_str(), "href" | "src" | "alt" | "width" | "height" | "title" | "start")
            });
            self.simplify(&mut element.children, &inner);
            true
        });
    }

    fn table(&self, element: &Element, style: &Style, context: Context, out: &mut Blocks) {
        let above = style.margin[0].unwrap_or(0.);
        let below = style.margin[2].unwrap_or(0.);
        if is_data(element) {
            if let Some(text) = self.simple(element, &context) {
                out.push(above.max(PARAGRAPH_GAP), Block::Text(text), below.max(PARAGRAPH_GAP));
            }
            return;
        }
        // Text around a table does not tell where text in it goes.
        let number = |name: &str| match element.attr(name).and_then(|value| css::length(value, CSS_TEXT_SIZE)) {
            Some(Length::Pixels(pixels)) => Some(pixels.clamp(0., 100.)),
            _ => None,
        };
        let cell_padding = number("cellpadding").unwrap_or(0.);
        let gap = style.spacing.or(number("cellspacing")).unwrap_or(0.);
        let mut place = context.clone();
        place.place = Align::Start;
        if place.old_align {
            place.align = Align::Start;
        }
        let read: Vec<ReadRow> = self.rows(element, &place, cell_padding);
        for child in &element.children {
            if let Node::Element(caption) = child
                && caption.name == "caption"
            {
                self.flow(&caption.children, &context, out);
            }
        }
        let mut frame = self.frame(style, &context, Vec::new());
        if style.auto == [false, false] {
            frame.place = context.place;
        }
        frame.fits = frame.width.is_none();
        let columns = read.iter().map(|row| row.cells.iter().map(|cell| cell.span).sum()).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let single = columns == 1 || read.iter().all(|row| row.cells.len() == 1);
        if single && gap == 0. {
            let mut inner = Blocks::default();
            let mut widest: Option<f32> = None;
            for row in read {
                for cell in row.cells {
                    let mut cell = cell;
                    if let Some(Length::Pixels(width)) = cell.frame.width.take() {
                        widest = Some(widest.map_or(width, |known| known.max(width)));
                    }
                    cell.frame.background = cell.frame.background.or(row.background);
                    let blocks = std::mem::take(&mut cell.frame.blocks);
                    push_frame(cell.frame, 0., Blocks { placed: blocks, after: 0. }, 0., &mut inner);
                }
            }
            if frame.width.is_none()
                && let Some(width) = widest
            {
                frame.width = Some(Length::Pixels(width));
                frame.fits = false;
            }
            // A table that only holds things together is as wide as they are.
            if frame.fits && frame.place == Align::Start && !is_boxed(&frame, &inner) {
                frame.fits = false;
            }
            push_frame(frame, above, inner, below, out);
            return;
        }
        let columns = columns.min(MAX_COLUMNS);
        let columns = self.columns(&read, columns, &mut frame);
        let rows = read
            .into_iter()
            .map(|row| Row {
                background: row.background,
                cells: row
                    .cells
                    .into_iter()
                    .map(|mut cell| {
                        if !matches!(columns, Columns::Natural(_)) {
                            cell.frame.width = None;
                        }
                        cell
                    })
                    .collect(),
            })
            .collect();
        out.push(above, Block::Table(Table { frame, columns, gap, rows }), below);
    }

    fn rows(&self, table: &Element, context: &Context, cell_padding: f32) -> Vec<ReadRow> {
        let mut read: Vec<ReadRow> = Vec::new();
        // Columns that a cell above reaches into: how many rows more.
        let mut taken: Vec<usize> = Vec::new();
        for row in rows(table) {
            let mut row_context = context.clone();
            let row_style = Style::read(row, &mut row_context, self.palette);
            if row_style.hidden {
                continue;
            }
            let mut out = Vec::new();
            let mut column = 0;
            let skip = |column: &mut usize, taken: &mut Vec<usize>, out: &mut Vec<Cell>| {
                while taken.get(*column).is_some_and(|rows| *rows > 0) {
                    taken[*column] -= 1;
                    *column += 1;
                    out.push(Cell { span: 1, rigid: false, frame: Frame::default() });
                }
            };
            for cell in cells(row) {
                skip(&mut column, &mut taken, &mut out);
                let mut inner = row_context.clone();
                let mut style = Style::read(cell, &mut inner, self.palette);
                if style.hidden {
                    continue;
                }
                if cell.attr("valign").is_none()
                    && !cell.attr("style").is_some_and(|style| style.contains("vertical-align"))
                    && row_style.vertical.is_some()
                {
                    style.vertical = row_style.vertical;
                }
                for side in &mut style.padding {
                    side.get_or_insert(cell_padding);
                }
                style.height = style.height.or(row_style.height);
                let count = |name: &str| {
                    cell.attr(name).and_then(|n| n.trim().parse::<usize>().ok()).unwrap_or(1).clamp(1, MAX_COLUMNS)
                };
                let (span, down) = (count("colspan"), count("rowspan"));
                if column + span > MAX_COLUMNS {
                    break;
                }
                if down > 1 {
                    taken.resize(taken.len().max(column + span), 0);
                    taken[column..column + span].fill(down - 1);
                }
                column += span;
                inner.depth += 1;
                let mut blocks = Blocks::default();
                // A space that only keeps the cell from being empty.
                if !is_blank(cell) {
                    self.flow(&cell.children, &inner, &mut blocks);
                }
                let mut frame = self.frame(&style, &inner, without_edges(blocks.placed));
                frame.vertical = style.vertical.unwrap_or(Align::Center);
                let rigid = is_small_images(&frame.blocks);
                out.push(Cell { span, rigid, frame });
            }
            skip(&mut column, &mut taken, &mut out);
            let nothing = out
                .iter()
                .all(|cell| cell.frame.blocks.is_empty() && cell.frame.min_height == 0. && cell.frame.padding[0] == 0.);
            if !nothing {
                read.push(ReadRow { background: row_style.background.map(|_| row_context.surface.shown), cells: out });
            }
        }
        read
    }

    /// Shares the width of a table among its columns.
    fn columns(&self, rows: &[ReadRow], count: usize, frame: &mut Frame) -> Columns {
        let mut given: Vec<Option<Length>> = vec![None; count];
        let mut wide = vec![0f32; count];
        for row in rows {
            let mut column = 0;
            for cell in &row.cells {
                if cell.span == 1 && column < count {
                    if let Some(width) = cell.frame.width {
                        given[column] = Some(match (given[column], width) {
                            (Some(Length::Pixels(a)), Length::Pixels(b)) => Length::Pixels(a.max(b)),
                            (_, width) => width,
                        });
                    }
                    let around = cell.frame.padding[1] + cell.frame.padding[3];
                    wide[column] = wide[column].max(content_width(&cell.frame.blocks) + around);
                }
                column += cell.span;
            }
        }
        let known = given.iter().flatten().count();
        let shares = given.iter().any(|width| matches!(width, Some(Length::Share(_))));
        if frame.width.is_none() && !shares && known < count && rows.len() > 1 {
            return Columns::Natural(count);
        }
        if frame.width.is_none() && shares {
            // Shares are of the whole width there is.
            frame.fits = false;
        }
        // "All of it" next to others means what they leave.
        let share: f32 = given.iter().map(|width| if let Some(Length::Share(s)) = width { *s } else { 0. }).sum();
        let greedy = share > 0.95 && given.iter().any(|width| !matches!(width, Some(Length::Share(_))));
        let pixels: f32 = given.iter().map(|width| if let Some(Length::Pixels(p)) = width { *p } else { 0. }).sum();
        if known == count && !shares {
            match frame.width {
                None => {
                    frame.width = Some(Length::Pixels(pixels + frame.padding[1] + frame.padding[3]));
                    frame.fits = false;
                }
                Some(_) => {
                    // They have to fill the table.
                    let weight = |width: &Option<Length>| match width {
                        Some(Length::Pixels(pixels)) => Column::Rest(pixels.max(1.)),
                        _ => Column::Rest(1.),
                    };
                    return Columns::Given(given.iter().map(weight).collect());
                }
            }
        }
        Columns::Given(
            given
                .iter()
                .zip(&wide)
                .map(|(width, content)| match width {
                    Some(Length::Share(share)) if greedy => Column::Rest(share.max(0.01)),
                    None if greedy => Column::Content,
                    Some(width) => Column::Wide(*width),
                    None if rows.len() == 1 => Column::Content,
                    None => Column::Rest(content.max(1.)),
                })
                .collect(),
        )
    }
}

struct ReadRow {
    background: Option<Color>,
    cells: Vec<Cell>,
}

/// A table of data that the sender leaves to the reader to draw.
fn is_data(table: &Element) -> bool {
    let styled = |element: &Element| {
        element.attr("bgcolor").is_some()
            || element.attr("style").is_some_and(|style| style.contains("background") || style.contains("radius"))
    };
    let lines = table.attr("border").is_some_and(|border| !matches!(border.trim(), "" | "0"))
        || table.any_descendant(&|e| e.name == "th" || e.attr("style").is_some_and(|style| style.contains("border")));
    let plain = table.attr("width").is_none() && table.attr("style").is_none() && table.attr("role").is_none();
    !is_layout(table) && !styled(table) && !table.any_descendant(&styled) && (lines || plain)
}

fn is_bare(frame: &Frame) -> bool {
    frame.padding == [0.; 4]
        && frame.borders == [None; 4]
        && frame.background.is_none()
        && frame.link.is_none()
        && frame.max_width.is_none()
}

/// Whether what is in a frame looks the same without it.
fn does_nothing(frame: &Frame) -> bool {
    is_bare(frame) && frame.width.is_none() && frame.min_height == 0.
}

/// Puts blocks into a frame, or right into `out` if the frame does nothing.
fn push_frame(mut frame: Frame, above: f32, inner: Blocks, below: f32, out: &mut Blocks) {
    let full = matches!(frame.width, None | Some(Length::Share(1.0..)));
    let bare = is_bare(&frame);
    if inner.placed.is_empty() {
        if !bare || frame.min_height > 0. {
            let height = frame.min_height.max(frame.padding[0] + frame.padding[2]);
            if frame.background.is_none() && frame.borders == [None; 4] {
                if height > 0. {
                    out.push(above, Block::Space(height), below);
                }
            } else {
                out.push(above, Block::Frame(frame), below);
            }
        } else {
            out.after = out.after.max(above).max(below);
        }
        return;
    }
    if bare && full && !frame.fits && frame.min_height == 0. {
        out.append(above, inner, below);
        return;
    }
    frame.blocks = inner.placed;
    if frame.padding != [0.; 4] && inner.after > 0. {
        frame.padding[2] += inner.after;
    }
    out.push(above, Block::Frame(frame), below);
}

/// Whether a table around `inner` has to be as narrow as what is in it.
fn is_boxed(frame: &Frame, inner: &Blocks) -> bool {
    let visible = |frame: &Frame| frame.background.is_some() || frame.borders != [None; 4];
    visible(frame) || inner.placed.iter().any(|placed| matches!(&placed.block, Block::Frame(frame) if visible(frame)))
}

/// Cells and boxes in a line start with their text, not with the space above
/// a paragraph.
fn without_edges(mut blocks: Vec<Placed>) -> Vec<Placed> {
    if let Some(first) = blocks.first_mut()
        && first.before == PARAGRAPH_GAP
    {
        first.before = 0.;
    }
    blocks
}

/// The padding with the margins of a box in a line, if nobody sees where
/// one ends and the other starts.
fn with_margin(frame: &Frame, style: &Style) -> [f32; 4] {
    if style.is_visible() {
        return frame.padding;
    }
    std::array::from_fn(|side| frame.padding[side] + style.margin[side].unwrap_or(0.))
}

fn is_small_images(blocks: &[Placed]) -> bool {
    !blocks.is_empty()
        && blocks.iter().all(|placed| match &placed.block {
            Block::Image(Image { width: Some(Length::Pixels(width)), .. }) => *width <= 40.,
            _ => false,
        })
}

/// About how wide blocks are without a line break.
fn content_width(blocks: &[Placed]) -> f32 {
    blocks.iter().map(|placed| block_width(&placed.block)).fold(0., f32::max)
}

fn block_width(block: &Block) -> f32 {
    const WIDEST: f32 = 600.;
    let width = match block {
        Block::Text(text) => {
            let (mut longest, mut line, mut tag) = (0usize, 0usize, String::new());
            let mut in_tag = false;
            for c in text.html.chars() {
                match c {
                    '<' => {
                        in_tag = true;
                        tag.clear();
                    }
                    '>' if in_tag => {
                        in_tag = false;
                        if matches!(tag.as_str(), "br" | "p" | "/p" | "li" | "tr") {
                            line = 0;
                        }
                    }
                    c if in_tag => {
                        if tag.len() < 8 {
                            tag.push(c);
                        }
                    }
                    _ => {
                        line += 1;
                        longest = longest.max(line);
                    }
                }
            }
            longest as f32 * text.style.size.unwrap_or(TEXT_SIZE) * 0.52
        }
        Block::Image(image) => match image.width {
            Some(Length::Pixels(width)) => width,
            _ => 100.,
        },
        Block::Frame(frame) => match frame.width {
            Some(Length::Pixels(width)) => width,
            _ => content_width(&frame.blocks) + frame.padding[1] + frame.padding[3],
        },
        Block::Table(table) => match table.frame.width {
            Some(Length::Pixels(width)) => width,
            _ => table
                .rows
                .iter()
                .map(|row| row.cells.iter().map(|cell| content_width(&cell.frame.blocks)).sum())
                .fold(0., f32::max),
        },
        Block::Line(line) => line.blocks.iter().map(block_width).sum(),
        Block::Space(_) | Block::Rule => 0.,
    };
    width.min(WIDEST)
}

fn find_text<'a>(blocks: &'a [Placed], found: &mut dyn FnMut(&'a Text)) {
    for placed in blocks {
        find_in_block(&placed.block, found);
    }
}

fn find_in_block<'a>(block: &'a Block, found: &mut dyn FnMut(&'a Text)) {
    match block {
        Block::Text(text) => found(text),
        Block::Frame(frame) => find_text(&frame.blocks, found),
        Block::Table(table) => {
            table.rows.iter().flat_map(|row| &row.cells).for_each(|cell| find_text(&cell.frame.blocks, found));
        }
        Block::Line(line) => line.blocks.iter().for_each(|block| find_in_block(block, found)),
        Block::Image(_) | Block::Space(_) | Block::Rule => {}
    }
}

/// The words in some nodes, or the names of their images if there are none.
fn text_of(nodes: &[Node]) -> String {
    fn add(nodes: &[Node], text: &mut String, names: &mut String) {
        for node in nodes {
            match node {
                Node::Text(part) => text.push_str(part),
                Node::Element(element) => {
                    text.push(' ');
                    names.push(' ');
                    names.push_str(element.attr("alt").unwrap_or_default());
                    add(&element.children, text, names);
                }
            }
        }
    }
    let (mut text, mut names) = (String::new(), String::new());
    add(nodes, &mut text, &mut names);
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = words(&text);
    if text.is_empty() { words(&names) } else { text }
}

mod text;

#[cfg(test)]
mod tests;
