//! Rich text: the document the WYSIWYG editor edits, and its HTML and plain
//! text forms.
//!
//! A [`Document`] is a list of lines ([`Block`]s), as mail editors keep it:
//! Enter starts a new line, an empty line is a line of its own. Each line is
//! a paragraph, a heading or a list item, may sit in a quote, and holds text
//! with inline [`Style`]s (bold, italic, underline, strikethrough, link).
//!
//! HTML comes in through [`Document::from_html`], which keeps what the editor
//! can show and drops the rest (tables become lines, images their alt text),
//! and goes out through [`Document::to_html`]. Images that belong to the
//! message stay with [`Document::from_html_with`]: each is one [`IMAGE`]
//! character whose [`Style`] says which. [`Document::to_text`] gives
//! the plain-text alternative that goes along with HTML mail. Web addresses
//! turn into links as they are typed; see [`Document::link_urls`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

mod import;
mod links;

pub use links::{TouchedLinks, find_urls};

/// The character that stands for an image in the text of a line.
pub const IMAGE: char = '\u{fffc}';

/// Images are not shown wider than this, also at the recipients', who could
/// not read the text beside a photo in its full size.
pub const MAX_IMAGE_WIDTH: u32 = 600;

/// An image in the text that is a part of the message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Image {
    /// The Content-ID of the part, as it is.
    pub cid: String,
    /// What is shown where the image cannot be.
    pub alt: String,
    /// How wide it is shown, in pixels.
    pub width: Option<u32>,
}

/// The inline formatting of a piece of text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// The target of a link.
    pub link: Option<String>,
    /// The image that an [`IMAGE`] character stands for.
    pub image: Option<Image>,
}

impl Style {
    pub fn is_plain(&self) -> bool {
        *self == Style::default()
    }
}

/// An inline formatting the toolbar switches on and off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
    Strike,
}

impl Mark {
    pub fn get(self, style: &Style) -> bool {
        match self {
            Mark::Bold => style.bold,
            Mark::Italic => style.italic,
            Mark::Underline => style.underline,
            Mark::Strike => style.strike,
        }
    }

    pub fn set(self, style: &mut Style, on: bool) {
        match self {
            Mark::Bold => style.bold = on,
            Mark::Italic => style.italic = on,
            Mark::Underline => style.underline = on,
            Mark::Strike => style.strike = on,
        }
    }
}

/// What kind of line a block is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BlockKind {
    #[default]
    Paragraph,
    /// A heading of level 1 to 3.
    Heading(u8),
    /// An item of a bulleted list.
    Bullet,
    /// An item of a numbered list.
    Numbered,
}

impl BlockKind {
    pub fn is_list(self) -> bool {
        matches!(self, BlockKind::Bullet | BlockKind::Numbered)
    }
}

/// A stretch of text with one style. The runs of a block cover its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Its length in bytes.
    pub len: usize,
    pub style: Style,
}

/// One line of the document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    /// How deep the line is quoted; 0 is not quoted.
    pub quote: u8,
    pub text: String,
    pub runs: Vec<Run>,
}

impl Block {
    pub fn new(kind: BlockKind, quote: u8) -> Self {
        Self { kind, quote, text: String::new(), runs: Vec::new() }
    }

    /// A paragraph of unformatted text.
    pub fn plain(text: &str) -> Self {
        let mut block = Self::default();
        block.insert(0, text, &Style::default());
        block
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The runs with their byte ranges.
    pub fn spans(&self) -> impl Iterator<Item = (Range<usize>, &Style)> {
        let mut start = 0;
        self.runs.iter().map(move |run| {
            let range = start..start + run.len;
            start = range.end;
            (range, &run.style)
        })
    }

    /// The style text typed at `offset` takes: that of the character before
    /// it, or of the first character at the start of the line. Text beside
    /// an image is not part of it.
    pub fn style_at(&self, offset: usize) -> Style {
        let mut spans = self.spans();
        let first = spans.next();
        let found = spans.take_while(|(range, _)| range.start < offset).last().or(first);
        found.map(|(_, style)| Style { image: None, ..style.clone() }).unwrap_or_default()
    }

    /// Inserts `text` (one line, no line breaks) at byte `offset`.
    pub fn insert(&mut self, offset: usize, text: &str, style: &Style) {
        if text.is_empty() {
            return;
        }
        let index = self.split_at(offset);
        self.runs.insert(index, Run { len: text.len(), style: style.clone() });
        self.text.insert_str(offset, text);
        self.normalize();
    }

    /// Removes the bytes in `range`.
    pub fn remove(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let first = self.split_at(range.start);
        let last = self.split_at(range.end);
        self.runs.drain(first..last);
        self.text.replace_range(range, "");
        self.normalize();
    }

    /// Cuts the line at `offset`; the rest becomes a line of the same kind.
    pub fn split_off(&mut self, offset: usize) -> Block {
        let index = self.split_at(offset);
        let runs = self.runs.split_off(index);
        let text = self.text.split_off(offset);
        let mut rest = Block { kind: self.kind, quote: self.quote, text, runs };
        rest.normalize();
        self.normalize();
        rest
    }

    /// Appends the text of `other`, keeping its styles.
    pub fn append(&mut self, other: Block) {
        self.text.push_str(&other.text);
        self.runs.extend(other.runs);
        self.normalize();
    }

    /// Changes the style of the text in `range`.
    pub fn restyle(&mut self, range: Range<usize>, change: &dyn Fn(&mut Style)) {
        if range.is_empty() {
            return;
        }
        let first = self.split_at(range.start);
        let last = self.split_at(range.end);
        for run in &mut self.runs[first..last] {
            change(&mut run.style);
        }
        self.normalize();
    }

    /// Whether every character in `range` has `test`; an empty range asks
    /// about the style there.
    pub fn all(&self, range: Range<usize>, test: &dyn Fn(&Style) -> bool) -> bool {
        if range.is_empty() {
            return test(&self.style_at(range.start));
        }
        self.spans().filter(|(r, _)| r.start < range.end && r.end > range.start).all(|(_, style)| test(style))
    }

    /// Makes sure a run starts at `offset` and returns its index.
    fn split_at(&mut self, offset: usize) -> usize {
        let mut start = 0;
        for index in 0..self.runs.len() {
            if start == offset {
                return index;
            }
            let end = start + self.runs[index].len;
            if offset < end {
                let rest = Run { len: end - offset, style: self.runs[index].style.clone() };
                self.runs[index].len = offset - start;
                self.runs.insert(index + 1, rest);
                return index + 1;
            }
            start = end;
        }
        self.runs.len()
    }

    /// Drops empty runs and joins neighbours with the same style.
    fn normalize(&mut self) {
        let mut runs: Vec<Run> = Vec::with_capacity(self.runs.len());
        for run in self.runs.drain(..) {
            if run.len == 0 {
                continue;
            }
            match runs.last_mut() {
                Some(last) if last.style == run.style => last.len += run.len,
                _ => runs.push(run),
            }
        }
        self.runs = runs;
        debug_assert_eq!(self.runs.iter().map(|r| r.len).sum::<usize>(), self.text.len());
    }
}

/// A place in the document: a line and a byte offset in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Pos {
    pub block: usize,
    pub offset: usize,
}

impl Pos {
    pub fn new(block: usize, offset: usize) -> Self {
        Self { block, offset }
    }
}

/// Rich text as lines. Never without a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    pub blocks: Vec<Block>,
}

impl Default for Document {
    fn default() -> Self {
        Self { blocks: vec![Block::default()] }
    }
}

impl Document {
    /// A document from HTML; see the module documentation for what is kept.
    pub fn from_html(html: &str) -> Self {
        import::from_html(html, &HashMap::new())
    }

    /// Like [`Self::from_html`], and keeps the images among the parts of the
    /// message: their Content-IDs by their [`content_id`](crate::html::content_id).
    pub fn from_html_with(html: &str, images: &HashMap<String, String>) -> Self {
        import::from_html(html, images)
    }

    /// A document from plain text. Lines starting with `>` are quoted.
    pub fn from_text(text: &str) -> Self {
        let blocks: Vec<Block> = text
            .replace("\r\n", "\n")
            .split('\n')
            .map(|line| {
                let mut quote = 0u8;
                let mut rest = line;
                while let Some(after) = rest.strip_prefix('>') {
                    quote = quote.saturating_add(1);
                    rest = after.strip_prefix(' ').unwrap_or(after);
                }
                let mut block = Block::plain(rest);
                block.quote = quote;
                block
            })
            .collect();
        Self::with_blocks(blocks)
    }

    /// Plain text as it is, one plain line per line: unlike
    /// [`Self::from_text`], `>` stays a character.
    pub fn from_lines(text: &str) -> Self {
        Self::with_blocks(text.replace("\r\n", "\n").split('\n').map(Block::plain).collect())
    }

    /// The document without formatting, as its plain text shows it.
    pub fn flattened(&self) -> Self {
        Self::from_lines(&self.to_text())
    }

    /// A document of these lines, or one empty line.
    pub fn with_blocks(blocks: Vec<Block>) -> Self {
        if blocks.is_empty() { Self::default() } else { Self { blocks } }
    }

    /// Whether there is no text at all.
    pub fn is_empty(&self) -> bool {
        self.blocks.iter().all(Block::is_empty)
    }

    /// The end of the document.
    pub fn end(&self) -> Pos {
        let last = self.blocks.len() - 1;
        Pos::new(last, self.blocks[last].len())
    }

    /// `pos` moved into the document.
    pub fn clamp(&self, pos: Pos) -> Pos {
        let block = pos.block.min(self.blocks.len() - 1);
        let text = &self.blocks[block].text;
        let mut offset = pos.offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        Pos::new(block, offset)
    }

    /// The text of the whole document, lines separated by `\n`. Offsets in
    /// it are what [`Self::flat_offset`] gives.
    pub fn flat_text(&self) -> String {
        self.blocks.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    /// The byte offset of `pos` in [`Self::flat_text`].
    pub fn flat_offset(&self, pos: Pos) -> usize {
        self.blocks[..pos.block.min(self.blocks.len())].iter().map(|b| b.len() + 1).sum::<usize>() + pos.offset
    }

    /// The place of a byte offset in [`Self::flat_text`].
    pub fn pos_at(&self, mut flat: usize) -> Pos {
        for (index, block) in self.blocks.iter().enumerate() {
            if flat <= block.len() {
                return self.clamp(Pos::new(index, flat));
            }
            flat -= block.len() + 1;
        }
        self.end()
    }

    /// The plain text between two places, lines separated by `\n`.
    pub fn text_in(&self, range: Range<Pos>) -> String {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        let flat = self.flat_text();
        flat[self.flat_offset(start)..self.flat_offset(end)].to_owned()
    }

    /// Inserts text, which may span lines, at `pos` and returns the place
    /// after it. New lines take the kind of the line they split.
    pub fn insert(&mut self, pos: Pos, text: &str, style: &Style) -> Pos {
        let pos = self.clamp(pos);
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = text.split('\n');
        let first = lines.next().unwrap_or_default();
        self.blocks[pos.block].insert(pos.offset, first, style);
        let mut at = Pos::new(pos.block, pos.offset + first.len());
        for line in lines {
            at = self.split(at);
            self.blocks[at.block].insert(0, line, style);
            at.offset = line.len();
        }
        at
    }

    /// Inserts images at `pos`, each on a line of its own if there are
    /// several, and returns the place after them.
    pub fn insert_images(&mut self, pos: Pos, images: Vec<Image>) -> Pos {
        let mut at = self.clamp(pos);
        for (index, image) in images.into_iter().enumerate() {
            if index > 0 {
                at = self.split(at);
            }
            at = self.insert(at, IMAGE.encode_utf8(&mut [0; 4]), &Style { image: Some(image), ..Style::default() });
        }
        at
    }

    /// The Content-IDs of the images in the text.
    pub fn image_cids(&self) -> HashSet<&str> {
        let styles = self.blocks.iter().flat_map(|block| &block.runs).map(|run| &run.style);
        styles.filter_map(|style| Some(style.image.as_ref()?.cid.as_str())).collect()
    }

    /// Splits the line at `pos` and returns the start of the new line.
    pub fn split(&mut self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        let rest = self.blocks[pos.block].split_off(pos.offset);
        self.blocks.insert(pos.block + 1, rest);
        Pos::new(pos.block + 1, 0)
    }

    /// What Enter does at `pos`: an empty list item or quoted line leaves
    /// the list or quote; a heading is followed by a paragraph. Returns
    /// where the caret goes.
    pub fn enter(&mut self, pos: Pos) -> Pos {
        let pos = self.clamp(pos);
        let block = &mut self.blocks[pos.block];
        if block.is_empty() && block.kind.is_list() {
            block.kind = BlockKind::Paragraph;
            return pos;
        }
        if block.is_empty() && block.quote > 0 && block.kind == BlockKind::Paragraph {
            block.quote -= 1;
            return pos;
        }
        let at_end = pos.offset == block.len();
        let kind = block.kind;
        let next = self.split(pos);
        if matches!(kind, BlockKind::Heading(_)) && at_end {
            self.blocks[next.block].kind = BlockKind::Paragraph;
        }
        next
    }

    /// Removes the text between two places, joining their lines.
    pub fn delete(&mut self, range: Range<Pos>) -> Pos {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        let (start, end) = if start <= end { (start, end) } else { (end, start) };
        if start.block == end.block {
            self.blocks[start.block].remove(start.offset..end.offset);
            return start;
        }
        let mut last = self.blocks[end.block].split_off(end.offset);
        // The first line keeps its kind; what follows the cut joins it.
        last.kind = self.blocks[start.block].kind;
        let len = self.blocks[start.block].len();
        self.blocks[start.block].remove(start.offset..len);
        self.blocks[start.block].append(last);
        self.blocks.drain(start.block + 1..=end.block);
        start
    }

    /// Joins line `block` onto the one above it (Backspace at the start of
    /// a line). A list item or quote is first turned into a plain line.
    pub fn join_backward(&mut self, block: usize) -> Pos {
        let line = &mut self.blocks[block];
        if line.kind != BlockKind::Paragraph {
            line.kind = BlockKind::Paragraph;
            return Pos::new(block, 0);
        }
        if line.quote > 0 {
            line.quote -= 1;
            return Pos::new(block, 0);
        }
        if block == 0 {
            return Pos::new(0, 0);
        }
        let end = Pos::new(block - 1, self.blocks[block - 1].len());
        self.delete(end..Pos::new(block, 0))
    }

    /// Changes the style of the text between two places.
    pub fn restyle(&mut self, range: Range<Pos>, change: &dyn Fn(&mut Style)) {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        for (index, block) in self.blocks.iter_mut().enumerate().take(end.block + 1).skip(start.block) {
            let from = if index == start.block { start.offset } else { 0 };
            let to = if index == end.block { end.offset } else { block.len() };
            block.restyle(from..to, change);
        }
    }

    /// Whether all text between two places passes `test`.
    pub fn all(&self, range: Range<Pos>, test: &dyn Fn(&Style) -> bool) -> bool {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        if start == end {
            return self.blocks[start.block].all(start.offset..start.offset, test);
        }
        (start.block..=end.block).all(|index| {
            let block = &self.blocks[index];
            let from = if index == start.block { start.offset } else { 0 };
            let to = if index == end.block { end.offset } else { block.len() };
            from == to || block.all(from..to, test)
        })
    }

    /// The lines a range touches.
    pub fn lines(&self, range: Range<Pos>) -> std::ops::RangeInclusive<usize> {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        start.block.min(end.block)..=start.block.max(end.block)
    }

    /// Makes the lines `kind`, or plain paragraphs if they all are already.
    pub fn toggle_kind(&mut self, lines: std::ops::RangeInclusive<usize>, kind: BlockKind) {
        let all = lines.clone().all(|i| self.blocks[i].kind == kind);
        for index in lines {
            self.blocks[index].kind = if all { BlockKind::Paragraph } else { kind };
        }
    }

    /// Quotes the lines, or unquotes them if they all are quoted.
    pub fn toggle_quote(&mut self, lines: std::ops::RangeInclusive<usize>) {
        let all = lines.clone().all(|i| self.blocks[i].quote > 0);
        for index in lines {
            let block = &mut self.blocks[index];
            block.quote = if all { block.quote - 1 } else { block.quote.saturating_add(1) };
        }
    }

    /// The HTML of the document, as a mail body fragment.
    pub fn to_html(&self) -> String {
        let mut out = String::new();
        let mut quote = 0u8;
        let mut list: Option<BlockKind> = None;
        for block in &self.blocks {
            let wanted_list = block.kind.is_list().then_some(block.kind);
            if list.is_some() && (list != wanted_list || block.quote != quote) {
                out.push_str(if list == Some(BlockKind::Numbered) { "</ol>" } else { "</ul>" });
                list = None;
            }
            while quote > block.quote {
                out.push_str("</blockquote>");
                quote -= 1;
            }
            while quote < block.quote {
                out.push_str(QUOTE_OPEN);
                quote += 1;
            }
            if list.is_none() && wanted_list.is_some() {
                out.push_str(if wanted_list == Some(BlockKind::Numbered) { LIST_OPEN[1] } else { LIST_OPEN[0] });
                list = wanted_list;
            }
            let (open, close) = match block.kind {
                BlockKind::Paragraph => ("<div>".to_owned(), "</div>".to_owned()),
                BlockKind::Heading(level) => {
                    let level = level.clamp(1, 3);
                    (format!("<h{level}>"), format!("</h{level}>"))
                }
                BlockKind::Bullet | BlockKind::Numbered => ("<li>".to_owned(), "</li>".to_owned()),
            };
            out.push_str(&open);
            if block.is_empty() {
                out.push_str("<br>");
            } else {
                for (range, style) in block.spans() {
                    let after_space = range.start == 0 || block.text[..range.start].ends_with(' ');
                    let ends = range.end == block.len();
                    write_run(&block.text[range], style, after_space, ends, &mut out);
                }
            }
            out.push_str(&close);
        }
        if let Some(kind) = list {
            out.push_str(if kind == BlockKind::Numbered { "</ol>" } else { "</ul>" });
        }
        for _ in 0..quote {
            out.push_str("</blockquote>");
        }
        out
    }

    /// The plain text of the document, for the text part of a mail: quotes
    /// with `>`, list items with `-` or their number, links with their
    /// address in angle brackets.
    pub fn to_text(&self) -> String {
        let mut lines = Vec::with_capacity(self.blocks.len());
        let mut number = 0;
        for (index, block) in self.blocks.iter().enumerate() {
            let continues = index > 0 && {
                let before = &self.blocks[index - 1];
                before.kind == block.kind && before.quote == block.quote
            };
            number = if block.kind == BlockKind::Numbered && continues { number + 1 } else { 1 };
            let mut line = String::new();
            let mut spans = block.spans().peekable();
            while let Some((range, style)) = spans.next() {
                let mut text = without_images(&block.text[range], style);
                // A link can span several formats and is still one.
                while let Some((next, s)) = spans.next_if(|(_, s)| style.link.is_some() && s.link == style.link) {
                    text.push_str(&without_images(&block.text[next], s));
                }
                line.push_str(&text);
                if let Some(url) = &style.link {
                    let target = url.strip_prefix("mailto:").unwrap_or(url);
                    let shown = text.trim();
                    if target != shown && find_urls(shown) != [(0..shown.len(), url.clone())] {
                        line.push_str(&format!(" <{url}>"));
                    }
                }
            }
            let marker = match block.kind {
                BlockKind::Bullet => "- ".to_owned(),
                BlockKind::Numbered => format!("{number}. "),
                _ => String::new(),
            };
            let prefix = ">".repeat(block.quote as usize);
            let body = format!("{marker}{line}");
            lines.push(match (prefix.is_empty(), body.is_empty()) {
                (true, _) => body,
                (false, true) => prefix,
                (false, false) => format!("{prefix} {body}"),
            });
        }
        lines.join("\n")
    }
}

/// A run as plain text, which has only the description of an image.
fn without_images(text: &str, style: &Style) -> String {
    match &style.image {
        Some(image) if image.alt.trim().is_empty() => text.replace(IMAGE, ""),
        Some(image) => text.replace(IMAGE, &format!("[{}]", image.alt.trim())),
        None => text.to_owned(),
    }
}

/// Plain text as HTML lines; see [`Document::from_text`].
pub fn text_to_html(text: &str) -> String {
    Document::from_text(text).to_html()
}

/// The text of the first link in `html` that leads to `url`: what it says,
/// or the description of its image. `None` if it has neither.
pub fn link_text(html: &str, url: &str) -> Option<String> {
    Document::from_html(html).blocks.iter().find_map(|block| {
        let text: String = block
            .spans()
            .skip_while(|(_, style)| style.link.as_deref() != Some(url))
            .take_while(|(_, style)| style.link.as_deref() == Some(url))
            .map(|(range, _)| &block.text[range])
            .collect();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    })
}

/// A link on its own as HTML, to paste into other programs.
pub fn link_html(url: &str, text: &str) -> String {
    let mut html = String::from("<a href=\"");
    escape(url, &mut html);
    html.push_str("\">");
    escape(text, &mut html);
    html.push_str("</a>");
    html
}

/// HTML as plain text, through the document: lists, quotes and links as
/// [`Document::to_text`] writes them.
pub fn html_to_text(html: &str) -> String {
    Document::from_html(html).to_text()
}

/// How lists start: without the margin above and below, as the editor
/// shows them.
const LIST_OPEN: [&str; 2] = ["<ul style=\"margin:0\">", "<ol style=\"margin:0\">"];

/// How quoted lines are marked up, as common mail programs do.
pub const QUOTE_OPEN: &str = "<blockquote style=\"margin:0 0 0 0.8ex;border-left:2px solid #ccc;padding-left:1ex\">";

/// Writes one run. Spaces that HTML would collapse (after a space, at the
/// start or end of the line) become non-breaking ones.
fn write_run(text: &str, style: &Style, after_space: bool, ends_line: bool, out: &mut String) {
    let mut close = Vec::new();
    if let Some(url) = &style.link {
        out.push_str("<a href=\"");
        escape(url, out);
        out.push_str("\">");
        close.push("</a>");
    }
    for (on, open, end) in [
        (style.bold, "<b>", "</b>"),
        (style.italic, "<i>", "</i>"),
        (style.underline, "<u>", "</u>"),
        (style.strike, "<s>", "</s>"),
    ] {
        if on {
            out.push_str(open);
            close.push(end);
        }
    }
    if let Some(image) = &style.image {
        for _ in text.chars() {
            write_image(image, out);
        }
    }
    let text = if style.image.is_some() { "" } else { text };
    let mut previous_space = after_space;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == ' ' {
            let last = ends_line && chars.peek().is_none();
            out.push_str(if previous_space || last { "&nbsp;" } else { " " });
            previous_space = true;
            continue;
        }
        previous_space = false;
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    for end in close.into_iter().rev() {
        out.push_str(end);
    }
}

fn write_image(image: &Image, out: &mut String) {
    out.push_str("<img src=\"");
    out.push_str(&crate::html::cid_url(&image.cid));
    out.push_str("\" alt=\"");
    escape(&image.alt, out);
    if let Some(width) = image.width {
        out.push_str(&format!("\" width=\"{width}"));
    }
    out.push_str("\" style=\"max-width:100%;height:auto\">");
}

fn escape(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold() -> Style {
        Style { bold: true, ..Style::default() }
    }

    #[test]
    fn inserting_and_removing_keeps_runs_in_step() {
        let mut block = Block::plain("Hallo Welt");
        block.restyle(6..10, &|s| s.bold = true);
        assert_eq!(block.runs.len(), 2);
        block.insert(8, "XX", &bold());
        assert_eq!(block.text, "Hallo WeXXlt");
        assert_eq!(block.runs, vec![Run { len: 6, style: Style::default() }, Run { len: 6, style: bold() }]);
        block.remove(4..8);
        assert_eq!(block.text, "HallXXlt");
        assert_eq!(block.runs[0].len, 4);
        assert_eq!(block.style_at(5), bold());
        assert_eq!(block.style_at(0), Style::default());
    }

    #[test]
    fn enter_splits_and_leaves_lists() {
        let mut doc = Document::with_blocks(vec![Block::plain("eins zwei")]);
        doc.blocks[0].kind = BlockKind::Bullet;
        let at = doc.enter(Pos::new(0, 4));
        assert_eq!(at, Pos::new(1, 0));
        assert_eq!(doc.blocks[1].text, " zwei");
        assert_eq!(doc.blocks[1].kind, BlockKind::Bullet);
        let at = doc.enter(doc.end());
        assert_eq!(doc.blocks.len(), 3);
        // Enter on the empty item ends the list.
        let at2 = doc.enter(at);
        assert_eq!(at2, at);
        assert_eq!(doc.blocks[2].kind, BlockKind::Paragraph);
    }

    #[test]
    fn deleting_across_lines_joins_them() {
        let mut doc = Document::from_text("eins\nzwei\ndrei");
        let at = doc.delete(Pos::new(0, 2)..Pos::new(2, 1));
        assert_eq!(at, Pos::new(0, 2));
        assert_eq!(doc.flat_text(), "eirei");
        let at = doc.insert(at, "a\nb", &Style::default());
        assert_eq!(doc.flat_text(), "eia\nbrei");
        assert_eq!(at, Pos::new(1, 1));
        assert_eq!(doc.pos_at(doc.flat_offset(at)), at);
        assert_eq!(doc.join_backward(1), Pos::new(0, 3));
        assert_eq!(doc.flat_text(), "eiabrei");
    }

    #[test]
    fn writes_html_with_lists_quotes_and_marks() {
        let mut doc = Document::from_text("Hallo  <Welt>\n\n> zitiert");
        doc.blocks.insert(1, Block::plain("Punkt"));
        doc.blocks[1].kind = BlockKind::Bullet;
        doc.restyle(Pos::new(0, 0)..Pos::new(0, 5), &|s| {
            s.bold = true;
            s.link = Some("https://example.org/?a=1&b=2".into());
        });
        let html = doc.to_html();
        assert_eq!(
            html,
            "<div><a href=\"https://example.org/?a=1&amp;b=2\"><b>Hallo</b></a> &nbsp;&lt;Welt&gt;</div>\
             <ul style=\"margin:0\"><li>Punkt</li></ul><div><br></div>\
             <blockquote style=\"margin:0 0 0 0.8ex;border-left:2px solid #ccc;padding-left:1ex\"><div>zitiert</div></blockquote>"
        );
        assert_eq!(Document::from_html(&html), doc);
        assert_eq!(doc.to_text(), "Hallo <https://example.org/?a=1&b=2>  <Welt>\n- Punkt\n\n> zitiert");
    }

    #[test]
    fn flattening_keeps_what_plain_text_shows() {
        let doc = Document::from_html(
            "<div><b>Hallo</b></div><ul><li>Punkt</li></ul><blockquote><div>zitiert</div></blockquote>",
        );
        let flat = doc.flattened();
        assert_eq!(flat.to_text(), doc.to_text());
        assert_eq!(flat.to_text(), "Hallo\n\n- Punkt\n\n> zitiert");
        assert!(
            flat.blocks
                .iter()
                .all(|b| b.kind == BlockKind::Paragraph && b.quote == 0 && b.runs.iter().all(|r| r.style.is_plain()))
        );
        assert_eq!(Document::from_lines("> bleibt").blocks[0].quote, 0);
    }

    #[test]
    fn numbers_list_items_in_text() {
        let mut doc = Document::from_text("a\nb\nc");
        doc.toggle_kind(0..=2, BlockKind::Numbered);
        assert_eq!(doc.to_text(), "1. a\n2. b\n3. c");
        doc.toggle_kind(0..=2, BlockKind::Numbered);
        assert_eq!(doc.to_text(), "a\nb\nc");
        doc.toggle_quote(1..=1);
        assert_eq!(doc.to_text(), "a\n> b\nc");
    }

    #[test]
    fn formatting_a_range_and_asking_about_it() {
        let mut doc = Document::from_text("eins\nzwei");
        let range = Pos::new(0, 2)..Pos::new(1, 2);
        assert!(!doc.all(range.clone(), &|s| s.italic));
        doc.restyle(range.clone(), &|s| s.italic = true);
        assert!(doc.all(range.clone(), &|s| s.italic));
        assert!(!doc.all(Pos::new(0, 0)..Pos::new(1, 2), &|s| s.italic));
        assert_eq!(doc.blocks[1].runs.len(), 2);
    }

    fn photo(cid: &str) -> Image {
        Image { cid: cid.into(), alt: "Ein \"Foto\"".into(), width: Some(320) }
    }

    #[test]
    fn images_stand_in_the_text_like_a_character() {
        let mut doc = Document::from_text("Hier da");
        let after = doc.insert_images(Pos::new(0, 5), vec![photo("a%b@kastell")]);
        assert_eq!(after, Pos::new(0, 5 + IMAGE.len_utf8()));
        let html = doc.to_html();
        assert!(html.contains("<img src=\"cid:a%25b@kastell\" alt=\"Ein &quot;Foto&quot;\" width=\"320\""), "{html}");
        assert_eq!(doc.to_text().trim(), "Hier [Ein \"Foto\"]da");
        assert_eq!(doc.image_cids(), HashSet::from(["a%b@kastell"]));
        let known = HashMap::from([(crate::html::content_id("a%25b@kastell"), "a%b@kastell".to_owned())]);
        assert_eq!(Document::from_html_with(&html, &known), doc, "comes back as it was");

        // Text beside it is text, on both sides.
        doc.insert(after, "x", &doc.blocks[0].style_at(after.offset));
        assert_eq!(doc.to_text().trim(), "Hier [Ein \"Foto\"]xda");
        let start = Document::from_html_with("<img src=\"cid:a%25b@kastell\">", &known);
        assert_eq!(start.blocks[0].style_at(0), Style::default());

        // Deleting the character deletes the image.
        doc.delete(Pos::new(0, 5)..after);
        assert!(doc.image_cids().is_empty());
        assert!(!doc.to_html().contains("<img"));
    }

    #[test]
    fn several_images_get_a_line_each() {
        let mut doc = Document::from_text("ab");
        doc.insert_images(Pos::new(0, 1), vec![photo("1"), photo("2")]);
        let lines: Vec<_> = doc.blocks.iter().map(|b| b.text.replace(IMAGE, "*")).collect();
        assert_eq!(lines, ["a*", "*b"]);
        assert_eq!(doc.image_cids(), HashSet::from(["1", "2"]));
    }

    /// Only parts of the message can be shown: everything else is its
    /// description, and no link leads into the message.
    #[test]
    fn unknown_images_are_their_description() {
        let known = HashMap::from([("a@x".to_owned(), "A@x".to_owned())]);
        let html = "<p><img src=\"cid:a@X\" alt=\"eins\"> <img src=\"cid:b@x\" alt=\"zwei\"> \
                    <img src=\"https://x.example/a@x\" alt=\"drei\"> <a href=\"cid:a@x\">vier</a></p>";
        let doc = Document::from_html_with(html, &known);
        assert_eq!(doc.image_cids(), HashSet::from(["A@x"]));
        assert_eq!(doc.to_text().trim(), "[eins] zwei drei vier");
        assert!(!doc.to_html().contains("href"));
        assert!(Document::from_html(html).image_cids().is_empty());
    }

    #[test]
    fn finds_what_a_link_says() {
        let html = "<p>Hi <a href=\"https://a.example/?x=1&amp;y=2\">read <b>all</b>\n of it</a>, \
                    <a href=\"https://b.example/\"><img src=\"cid:x\" alt=\"Shop &amp; more\"></a> \
                    <a href=\"https://c.example/\"><img src=\"cid:y\"></a></p>\
                    <p><a href=\"https://c.example/\">Third</a></p>";
        assert_eq!(link_text(html, "https://a.example/?x=1&y=2").as_deref(), Some("read all of it"));
        assert_eq!(link_text(html, "https://b.example/").as_deref(), Some("Shop & more"));
        assert_eq!(link_text(html, "https://c.example/").as_deref(), Some("Third"), "the image says nothing");
        assert_eq!(link_text(html, "https://d.example/"), None);
    }

    #[test]
    fn a_copied_link_can_not_add_markup() {
        assert_eq!(
            link_html("https://a.example/?x=1&y=\"2", "<b>1 & 2</b>"),
            "<a href=\"https://a.example/?x=1&amp;y=&quot;2\">&lt;b&gt;1 &amp; 2&lt;/b&gt;</a>"
        );
    }
}
