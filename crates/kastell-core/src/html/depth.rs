//! Keeps the HTML of a message from nesting without end.
//!
//! Mail programs nest a few dozen levels. A message with tens of thousands
//! is broken or was made to do harm: the sanitiser takes many seconds for
//! it, because it looks through all open elements for each new one.
//!
//! This runs before the sanitiser, so what it writes needs no trust. The
//! far lower limit for what is shown is in [`super::layout::parse`].

use std::borrow::Cow;
use std::cell::RefCell;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};

use super::layout::{BLOCK, VOID, escape};

/// How many elements may be open at a time.
const MAX_OPEN: usize = 3000;

/// Elements that people close in any order.
const FORMATTING: &[&str] =
    &["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];

/// The HTML with the elements left out that are nested too deeply. Their
/// text stays. Almost every message comes back as it is.
pub(crate) fn limit(html: &str) -> Cow<'_, str> {
    // Without that many tags there is nothing to look for.
    if html.bytes().filter(|byte| *byte == b'<').nth(MAX_OPEN).is_none() {
        return Cow::Borrowed(html);
    }
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    let tokenizer = Tokenizer::new(Sink(RefCell::default()), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let limiter = tokenizer.sink.0.into_inner();
    if limiter.left_out { Cow::Owned(limiter.out) } else { Cow::Borrowed(html) }
}

#[derive(Default)]
struct Sink(RefCell<Limiter>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut limiter = self.0.borrow_mut();
        match token {
            Token::CharacterTokens(text) => escape(&text, false, &mut limiter.out),
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => limiter.open(&tag),
            Token::TagToken(tag) => limiter.close(&tag.name),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

struct Open {
    name: String,
    left_out: bool,
}

/// Follows the open elements. It may count some that HTML has closed long
/// ago, but never misses one that is open: an end tag only counts where no
/// reader of HTML can ignore it.
#[derive(Default)]
struct Limiter {
    open: Vec<Open>,
    left_out: bool,
    out: String,
}

impl Limiter {
    fn open(&mut self, tag: &Tag) {
        let name = &*tag.name;
        self.close_implied(name);
        if VOID.contains(&name) {
            write_tag(tag, &mut self.out);
            return;
        }
        let left_out = self.open.len() >= MAX_OPEN;
        if left_out {
            self.left_out = true;
            self.end_line(name);
        } else {
            write_tag(tag, &mut self.out);
        }
        self.open.push(Open { name: name.to_owned(), left_out });
    }

    /// Elements that end where the next one starts, without an end tag.
    fn close_implied(&mut self, next: &str) {
        let ends: &[&str] = match next {
            "p" => &["p"],
            "li" => &["p", "li"],
            "dt" | "dd" => &["p", "dt", "dd"],
            "td" | "th" => &["p", "td", "th"],
            "tr" => &["p", "td", "th", "tr"],
            "option" => &["option"],
            _ => return,
        };
        // Each kind once: a list in a list is not the end of the outer one.
        for end in ends {
            if self.open.last().is_some_and(|open| open.name == *end) {
                self.open.pop();
            }
        }
    }

    fn close(&mut self, name: &str) {
        // In a drawing, what looks like an end tag may be text.
        let drawing = matches!(name, "svg" | "math");
        let above = self.open.iter().rev().take_while(|open| FORMATTING.contains(&&*open.name));
        let depth = match self.open.last() {
            Some(top) if top.name == name && !drawing => Some(0),
            // Crossed formatting, such as `<b><i></b></i>`.
            _ if FORMATTING.contains(&name) => above.map(|open| &open.name).position(|open| open == name),
            _ => None,
        };
        let left_out = match depth {
            Some(depth) => self.open.remove(self.open.len() - 1 - depth).left_out,
            None => false,
        };
        if left_out {
            self.end_line(name);
        } else {
            self.out.push_str("</");
            self.out.push_str(name);
            self.out.push('>');
        }
    }

    /// The text of a block that is left out stays on lines of its own.
    fn end_line(&mut self, name: &str) {
        if BLOCK.contains(&name) && !self.out.ends_with('>') {
            self.out.push_str("<br>");
        }
    }
}

fn write_tag(tag: &Tag, out: &mut String) {
    out.push('<');
    out.push_str(&tag.name);
    for attribute in &tag.attrs {
        out.push(' ');
        out.push_str(&attribute.name.local);
        out.push_str("=\"");
        escape(&attribute.value, true, out);
        out.push('"');
    }
    out.push('>');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_messages_stay_as_they_are() {
        let cell = "<tr><td><p>One<p>Two<br><img src=x><b><i>x</b></i></td><td>3</tr>";
        let html = format!("<table>{}</table><ul>{}</ul>", cell.repeat(5000), "<li><p>a".repeat(5000));
        assert!(matches!(limit(&html), Cow::Borrowed(same) if same == html));
    }

    #[test]
    fn leaves_out_what_is_nested_too_deeply_but_not_its_text() {
        let html = format!("{}<a title='\"&'>deep &lt;</a>{}<p>after</p>", "<div>".repeat(6000), "</div>".repeat(6000));
        let limited = limit(&html);
        assert_eq!(limited.matches("<div>").count(), MAX_OPEN);
        assert_eq!(limited.matches("</div>").count(), MAX_OPEN);
        assert!(limited.contains(">deep &lt;<"), "text goes on as text");
        assert!(limited.ends_with("<p>after</p>"));
    }

    /// Text that only looks like an end tag must not make room for more.
    #[test]
    fn counts_elements_that_only_seem_closed() {
        for part in ["<div><!-- </div> -->", "<div><svg><![CDATA[x></svg></div>]]></svg>", "<div><table><td></div>"] {
            let html = part.repeat(6000);
            assert!(limit(&html).matches("<div>").count() <= MAX_OPEN, "{part}");
        }
    }
}
