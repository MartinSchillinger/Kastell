//! HTML into a [`Document`].
//!
//! The HTML goes through ammonia first, which drops scripts, styles and
//! everything else that is not content and leaves well-formed markup. A
//! tokenizer then walks it: block elements start lines, `<br>` ends one,
//! inline elements (and `style` attributes) set the formatting. Paragraphs,
//! headings, lists and quotes get an empty line around them, as their
//! margins show in a mail program.

use std::cell::RefCell;
use std::collections::HashMap;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};

use super::{Block, BlockKind, Document, IMAGE, Image, Style};
use crate::html::content_id;

/// Elements that start and end a line.
const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "dd",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "footer",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hr",
    "li",
    "main",
    "nav",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "tr",
    "ul",
];

/// Block elements with a margin: an empty line goes before and after them.
const SPACED: &[&str] = &["blockquote", "dl", "h1", "h2", "h3", "h4", "h5", "h6", "ol", "p", "pre", "table", "ul"];

pub fn from_html(html: &str, images: &HashMap<String, String>) -> Document {
    let clean = ammonia::Builder::default()
        .add_generic_attributes(["style", "class"])
        .add_clean_content_tags(["head", "title"])
        .add_url_schemes(["cid"])
        .clean(&crate::html::depth::limit(html))
        .to_string();
    let mut builder = Builder { images: images.clone(), ..Builder::default() };
    for token in tokens(&clean) {
        match token {
            Token::CharacterTokens(text) => builder.text(&text),
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => builder.start(&tag),
            Token::TagToken(tag) => builder.end(&tag.name),
            _ => {}
        }
    }
    builder.finish();
    Document::with_blocks(builder.blocks)
}

fn tokens(html: &str) -> Vec<Token> {
    struct Sink(RefCell<Vec<Token>>);
    impl TokenSink for Sink {
        type Handle = ();
        fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
            self.0.borrow_mut().push(token);
            TokenSinkResult::Continue
        }
    }
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    let tokenizer = Tokenizer::new(Sink(RefCell::new(Vec::new())), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.take()
}

#[derive(Default)]
struct Builder {
    /// The images to keep; see [`Document::from_html_with`].
    images: HashMap<String, String>,
    blocks: Vec<Block>,
    current: Option<Block>,
    /// Open inline elements and the style inside each.
    styles: Vec<(String, Style)>,
    /// Open lists, innermost last.
    lists: Vec<BlockKind>,
    quote: u8,
    heading: Option<u8>,
    pre: usize,
    /// An empty line goes before the next line with text.
    gap: bool,
    /// For each open block element, whether it has a margin.
    spaced: Vec<bool>,
    /// The line ends in a space from collapsed white space, which goes if
    /// nothing follows it.
    space: bool,
}

impl Builder {
    fn style(&self) -> Style {
        self.styles.last().map(|(_, s)| s.clone()).unwrap_or_default()
    }

    fn kind(&self) -> BlockKind {
        match (self.heading, self.lists.last()) {
            (Some(level), _) => BlockKind::Heading(level.clamp(1, 3)),
            (None, Some(list)) => *list,
            (None, None) => BlockKind::Paragraph,
        }
    }

    /// The line text goes into, started if need be.
    fn line(&mut self) -> &mut Block {
        if self.current.is_none() {
            if self.gap
                && let Some(last) = self.blocks.last()
                && !(last.is_empty() && last.kind == BlockKind::Paragraph)
            {
                let quote = last.quote.min(self.quote);
                self.blocks.push(Block::new(BlockKind::Paragraph, quote));
            }
            self.gap = false;
            self.current = Some(Block::new(self.kind(), self.quote));
        }
        self.current.as_mut().expect("just set")
    }

    fn push(&mut self, text: &str) {
        let style = self.style();
        let line = self.line();
        let at = line.len();
        line.insert(at, text, &style);
    }

    fn text(&mut self, text: &str) {
        if self.pre > 0 {
            for (index, line) in text.split('\n').enumerate() {
                if index > 0 {
                    self.line();
                    self.finish();
                }
                self.push(&line.replace(['\u{a0}', '\t'], " "));
            }
            return;
        }
        let mut word = String::new();
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                let after_space = match word.chars().last() {
                    Some(last) => last == ' ',
                    None => self.current.as_ref().is_none_or(|line| line.is_empty() || line.text.ends_with(' ')),
                };
                if !after_space {
                    word.push(' ');
                    self.space = true;
                }
                continue;
            }
            word.push(if c == '\u{a0}' { ' ' } else { c });
            self.space = false;
        }
        if !word.is_empty() {
            self.push(&word);
        }
    }

    /// Ends the current line, if one is open.
    fn finish(&mut self) {
        if let Some(mut line) = self.current.take() {
            if self.space && line.text.ends_with(' ') {
                let len = line.len();
                line.remove(len - 1..len);
            }
            self.blocks.push(line);
        }
        self.space = false;
    }

    fn start(&mut self, tag: &Tag) {
        let name: &str = &tag.name;
        let attr = |key: &str| tag.attrs.iter().find(|a| &*a.name.local == key).map(|a| a.value.to_string());
        if name == "br" {
            self.line();
            self.finish();
            return;
        }
        if BLOCK.contains(&name) {
            self.finish();
            let spaced = SPACED.contains(&name) && has_margin(attr("style"), attr("class"));
            if name != "hr" && !tag.self_closing {
                self.spaced.push(spaced);
            }
            if spaced && self.lists.is_empty() {
                self.gap = true;
            }
            match name {
                "ul" => self.lists.push(BlockKind::Bullet),
                "ol" => self.lists.push(BlockKind::Numbered),
                "blockquote" => self.quote = self.quote.saturating_add(1),
                "pre" => self.pre += 1,
                h if h.len() == 2 && h.starts_with('h') => self.heading = h[1..].parse().ok(),
                _ => {}
            }
            return;
        }
        match name {
            "td" | "th" => {
                self.text(" ");
                return;
            }
            "img" => {
                let source = attr("src").filter(|src| is_cid(src));
                if let Some(cid) = source.and_then(|src| self.images.get(&content_id(&src)).cloned()) {
                    let width = attr("width").and_then(|w| w.trim().trim_end_matches("px").parse().ok());
                    let image = Image { cid, alt: attr("alt").unwrap_or_default(), width: width.filter(|w| *w > 0) };
                    let style = Style { image: Some(image), ..self.style() };
                    let line = self.line();
                    line.insert(line.len(), IMAGE.encode_utf8(&mut [0; 4]), &style);
                    self.space = false;
                } else if let Some(alt) = attr("alt").filter(|a| !a.trim().is_empty()) {
                    self.text(&alt);
                }
                return;
            }
            "hr" | "wbr" => return,
            _ => {}
        }
        let mut style = self.style();
        match name {
            "b" | "strong" => style.bold = true,
            "i" | "em" | "cite" | "var" => style.italic = true,
            "u" | "ins" => style.underline = true,
            "s" | "strike" | "del" => style.strike = true,
            "a" => style.link = attr("href").filter(|h| !h.trim().is_empty() && !is_cid(h)),
            _ => {}
        }
        if let Some(css) = attr("style") {
            apply_css(&css, &mut style);
        }
        if !tag.self_closing {
            self.styles.push((name.to_owned(), style));
        }
    }

    fn end(&mut self, name: &str) {
        if BLOCK.contains(&name) {
            self.finish();
            let spaced = if name == "hr" { false } else { self.spaced.pop().unwrap_or(false) };
            match name {
                "ul" | "ol" => {
                    self.lists.pop();
                }
                "blockquote" => self.quote = self.quote.saturating_sub(1),
                "pre" => self.pre = self.pre.saturating_sub(1),
                h if h.len() == 2 && h.starts_with('h') => self.heading = None,
                _ => {}
            }
            if spaced && self.lists.is_empty() {
                self.gap = true;
            }
            return;
        }
        if let Some(index) = self.styles.iter().rposition(|(open, _)| open == name) {
            self.styles.truncate(index);
        }
    }
}

/// Whether a URL names a part of the message.
fn is_cid(url: &str) -> bool {
    url.trim().get(..4).is_some_and(|scheme| scheme.eq_ignore_ascii_case("cid:"))
}

/// Whether a block element shows its margin: not when its style sets the
/// top and bottom margins to zero, as Kastell writes lists and quotes, nor
/// for Outlook's paragraphs.
fn has_margin(style: Option<String>, class: Option<String>) -> bool {
    if class.is_some_and(|c| c.split_whitespace().any(|c| c.eq_ignore_ascii_case("MsoNormal"))) {
        return false;
    }
    let Some(style) = style else { return true };
    let zero = |v: &str| v.trim_end_matches("px").trim_end_matches("em").trim_end_matches("pt") == "0";
    let mut top = None;
    let mut bottom = None;
    for declaration in style.split(';') {
        let Some((property, value)) = declaration.split_once(':') else { continue };
        let values: Vec<&str> = value.split_whitespace().collect();
        match property.trim().to_ascii_lowercase().as_str() {
            "margin" if !values.is_empty() => {
                top = Some(zero(values[0]));
                bottom = Some(zero(values.get(2).unwrap_or(&values[0])));
            }
            "margin-top" if !values.is_empty() => top = Some(zero(values[0])),
            "margin-bottom" if !values.is_empty() => bottom = Some(zero(values[0])),
            _ => {}
        }
    }
    !(top == Some(true) && bottom == Some(true))
}

/// The inline formatting a `style` attribute sets.
fn apply_css(css: &str, style: &mut Style) {
    for declaration in css.split(';') {
        let Some((property, value)) = declaration.split_once(':') else { continue };
        let property = property.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        match property.as_str() {
            "font-weight" => {
                style.bold = match value.as_str() {
                    "bold" | "bolder" => true,
                    "normal" | "lighter" => false,
                    number => number.parse::<u32>().map(|w| w >= 600).unwrap_or(style.bold),
                }
            }
            "font-style" => style.italic = value.starts_with("italic") || value.starts_with("oblique"),
            "text-decoration" | "text-decoration-line" => {
                if value.contains("underline") {
                    style.underline = true;
                }
                if value.contains("line-through") {
                    style.strike = true;
                }
                if value == "none" {
                    style.underline = false;
                    style.strike = false;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(doc: &Document) -> Vec<String> {
        doc.blocks
            .iter()
            .map(|b| {
                let kind = match b.kind {
                    BlockKind::Paragraph => String::new(),
                    BlockKind::Heading(l) => format!("h{l} "),
                    BlockKind::Bullet => "* ".into(),
                    BlockKind::Numbered => "1. ".into(),
                };
                format!("{}{kind}{}", ">".repeat(b.quote as usize), b.text)
            })
            .collect()
    }

    #[test]
    fn reads_outlook_event_bodies() {
        let html = "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">\
            <style>p {margin:0}</style><title>x</title></head><body>\
            <div class=\"cal\"><p>Hallo Team,</p><p>bitte <b>pünktlich</b>&nbsp;sein.</p>\
            <ul><li><p>Agenda</p></li><li>Fragen</li></ul>\
            <p><a href=\"https://teams.example/join\">Jetzt teilnehmen</a></p></div></body></html>";
        let doc = Document::from_html(html);
        assert_eq!(
            lines(&doc),
            ["Hallo Team,", "", "bitte pünktlich sein.", "", "* Agenda", "* Fragen", "", "Jetzt teilnehmen"]
        );
        let bold = &doc.blocks[2];
        assert_eq!(
            bold.spans().map(|(r, s)| (&bold.text[r], s.bold)).collect::<Vec<_>>(),
            [("bitte ", false), ("pünktlich", true), (" sein.", false)]
        );
        assert_eq!(doc.blocks[7].runs[0].style.link.as_deref(), Some("https://teams.example/join"));
    }

    #[test]
    fn line_breaks_and_divs_make_lines() {
        let doc = Document::from_html("<div>a<br>b</div><div><br></div><div>c<br></div>d");
        assert_eq!(lines(&doc), ["a", "b", "", "c", "d"]);
        let doc = Document::from_html("Zeile 1<br><br>Zeile 2");
        assert_eq!(lines(&doc), ["Zeile 1", "", "Zeile 2"]);
    }

    #[test]
    fn quotes_headings_and_css() {
        let html = "<div>Am Montag schrieb Ada:</div><blockquote><h2>Titel</h2><div>Text mit \
            <span style=\"font-weight: 700; text-decoration: underline\">Stil</span></div>\
            <blockquote>tiefer</blockquote></blockquote><div>Danach</div>";
        let doc = Document::from_html(html);
        assert_eq!(
            lines(&doc),
            ["Am Montag schrieb Ada:", "", ">h2 Titel", ">", ">Text mit Stil", ">", ">>tiefer", "", "Danach"]
        );
        let styled = doc.blocks[4].runs.last().unwrap();
        assert!(styled.style.bold && styled.style.underline);
    }

    #[test]
    fn drops_what_is_not_content() {
        let doc = Document::from_html("<script>alert(1)</script><p>Text</p><img src=\"x.png\" alt=\"Logo\">");
        assert_eq!(lines(&doc), ["Text", "", "Logo"]);
        assert_eq!(Document::from_html(""), Document::default());
        assert_eq!(lines(&Document::from_html("<pre>a  b\nc</pre>")), ["a  b", "c"]);
        assert_eq!(lines(&Document::from_html("<table><tr><td>A</td><td>B</td></tr></table>")), ["A B"]);
    }
}
