//! Takes everything out of a message's HTML that acts on its own when a web
//! browser opens it: scripts, frames, plugins and the elements of the page
//! head that load another page or change where links lead (`meta`, `base`,
//! `link`).
//!
//! The browser reads the result again, and its parser can see tags where
//! ours saw text. So the markup is not cut but written anew from the tokens:
//! outside the kept tags, no `<` is left that could start another one.

use std::cell::RefCell;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::{Rawtext, ScriptData};
use html5ever::tokenizer::{Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};

/// Dropped together with everything inside.
const DROPPED: &[&str] = &["script", "title"];

/// Dropped as tags; what is inside becomes part of the page. Next to the
/// active elements these are the ones that make a browser read what follows
/// by other rules.
const UNWRAPPED: &[&str] = &[
    "applet",
    "base",
    "embed",
    "frame",
    "frameset",
    "iframe",
    "link",
    "meta",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "param",
    "plaintext",
    "portal",
    "template",
    "textarea",
    "xmp",
];

pub(super) fn passive(html: &str) -> String {
    rewrite(html, None)
}

/// Like [`passive`], for a place inside another page. A page has only one
/// `body`, so that of the message becomes a `div` of this class, and its
/// style sheets follow. `image` says what an image shows instead of its
/// address; without an answer only its description is left.
pub(super) fn fragment(html: &str, image: ImageFor) -> String {
    rewrite(html, Some(image))
}

pub(super) const BODY_CLASS: &str = "message-body";

/// What an image of a fragment shows, by the address the sender gave it.
pub(super) type ImageFor = Box<dyn Fn(&str) -> Option<String>>;

fn rewrite(html: &str, fragment: Option<ImageFor>) -> String {
    let state = State { fragment, ..State::default() };
    let tokenizer = Tokenizer::new(Page { state: RefCell::new(state) }, Default::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    // It only stops early for scripts, which this sink never announces.
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.state.take().out
}

struct Page {
    state: RefCell<State>,
}

#[derive(Default)]
struct State {
    out: String,
    /// The [`DROPPED`] element the tokenizer is in.
    dropping: Option<&'static str>,
    /// The style sheet the tokenizer is in, as read so far.
    style: Option<String>,
    /// Set for a [`fragment`].
    fragment: Option<ImageFor>,
    /// How many `body` elements of a fragment are open.
    bodies: usize,
}

impl TokenSink for Page {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        match token {
            Token::TagToken(tag) => return state.tag(&tag),
            Token::CharacterTokens(text) => state.text(&text),
            Token::EOFToken => state.end_style(),
            // Comments can hold markup for some browsers and are not shown.
            Token::DoctypeToken(_) | Token::CommentToken(_) | Token::NullCharacterToken | Token::ParseError(_) => {}
        }
        TokenSinkResult::Continue
    }
}

impl State {
    fn text(&mut self, text: &str) {
        if self.dropping.is_some() {
            return;
        }
        match &mut self.style {
            Some(style) => style.push_str(text),
            None => escape(text, &mut self.out),
        }
    }

    /// Writes the style sheet down. CSS needs no `<` beyond the old habit of
    /// wrapping it in a comment, which browsers skip.
    fn end_style(&mut self) {
        if let Some(style) = self.style.take() {
            let style = style.replace("<!--", "").replace('<', "");
            self.out.push_str(&if self.fragment.is_some() { body_as_class(&style) } else { style });
            self.out.push_str("</style>");
        }
    }

    fn tag(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = tag.name.as_ref();
        let start = tag.kind == TagKind::StartTag;
        if let Some(dropping) = self.dropping {
            if !start && name == dropping {
                self.dropping = None;
            }
            return TokenSinkResult::Continue;
        }
        if let Some(dropped) = DROPPED.iter().copied().find(|dropped| *dropped == name) {
            if start {
                self.dropping = Some(dropped);
                return TokenSinkResult::RawData(if dropped == "script" { ScriptData } else { Rawtext });
            }
            return TokenSinkResult::Continue;
        }
        if UNWRAPPED.contains(&name) || !is_plain_name(name) {
            return TokenSinkResult::Continue;
        }
        if !start && name == "style" {
            self.end_style();
            return TokenSinkResult::Continue;
        }
        if self.fragment.is_some() && matches!(name, "html" | "head" | "body") {
            if name == "body" {
                self.body(tag, start);
            }
            return TokenSinkResult::Continue;
        }
        if !start {
            self.out.push_str("</");
            self.out.push_str(name);
            self.out.push('>');
            return TokenSinkResult::Continue;
        }
        self.out.push('<');
        self.out.push_str(name);
        for attribute in &tag.attrs {
            let name = attribute.name.local.as_ref();
            // Handlers cannot run under the policy of the page; this is a
            // second lock.
            if !is_plain_name(name) || name.starts_with("on") {
                continue;
            }
            if let Some(image) = &self.fragment
                && &*tag.name == "img"
            {
                match name {
                    "src" => {
                        if let Some(source) = image(&attribute.value) {
                            self.attribute(name, &source);
                        }
                        continue;
                    }
                    // Other sizes of the image, and waiting until it is seen.
                    "srcset" | "sizes" | "loading" => continue,
                    _ => {}
                }
            }
            self.attribute(name, &attribute.value);
        }
        self.out.push('>');
        if name == "style" {
            self.style = Some(String::new());
            return TokenSinkResult::RawData(Rawtext);
        }
        TokenSinkResult::Continue
    }
}

impl State {
    fn attribute(&mut self, name: &str, value: &str) {
        self.out.push(' ');
        self.out.push_str(name);
        self.out.push_str("=\"");
        escape(value, &mut self.out);
        self.out.push('"');
    }

    /// Writes the `body` of a fragment as a `div`. Its background stays
    /// away: it is there for the screen.
    fn body(&mut self, tag: &Tag, start: bool) {
        if !start {
            if self.bodies > 0 {
                self.bodies -= 1;
                self.out.push_str("</div>");
            }
            return;
        }
        self.bodies += 1;
        self.out.push_str("<div");
        let value = |wanted: &str| tag.attrs.iter().find(|a| &*a.name.local == wanted).map(|a| &*a.value);
        let class = [BODY_CLASS, value("class").unwrap_or_default()].join(" ");
        self.attribute("class", class.trim_end());
        for name in ["id", "style", "dir", "lang"] {
            if let Some(value) = value(name) {
                self.attribute(name, value);
            }
        }
        self.out.push('>');
    }
}

/// Makes rules for `body` ones for the `div` that stands for it, and those
/// for `html` ones for the element that holds the fragment.
fn body_as_class(style: &str) -> String {
    let mut out = String::with_capacity(style.len());
    let part_of_name = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '#' | '\\' | '@' | ':');
    let mut rest = style;
    while let Some(start) = rest.find(|c: char| c.is_ascii_alphabetic()) {
        let end = rest[start..].find(|c: char| !c.is_alphanumeric() && c != '-' && c != '_');
        let end = end.map_or(rest.len(), |end| start + end);
        let before = rest[..start].chars().next_back().or_else(|| out.chars().next_back());
        let on_its_own = !before.is_some_and(part_of_name);
        out.push_str(&rest[..start]);
        match rest[start..end].to_ascii_lowercase().as_str() {
            "body" if on_its_own => {
                out.push('.');
                out.push_str(BODY_CLASS);
            }
            "html" if on_its_own => out.push_str(":host"),
            _ => out.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Names that mean the same to every parser.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
}

pub(crate) fn escape(text: &str, out: &mut String) {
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

    #[test]
    fn keeps_what_a_message_looks_like() {
        let html = r##"<body bgcolor="#fff"><table width=600><tr><td style='margin:0'>a &amp; b &lt;c&gt; ü</td></tr></table><br/>"##;
        assert_eq!(
            passive(html),
            r##"<body bgcolor="#fff"><table width="600"><tr><td style="margin:0">a &amp; b &lt;c&gt; ü</td></tr></table><br>"##
        );
        assert_eq!(
            passive("<style type='text/css'><!-- td > p { color: red } --></style><p>x"),
            "<style type=\"text/css\"> td > p { color: red } --></style><p>x"
        );
        assert_eq!(
            passive(r#"<a href="https://a.example/?x=1&y=2">x</a>"#),
            r#"<a href="https://a.example/?x=1&amp;y=2">x</a>"#
        );
        assert_eq!(passive("<style>p{color:red}"), "<style>p{color:red}</style>");
    }

    #[test]
    fn nothing_leads_the_browser_elsewhere() {
        let refresh = r#"<meta http-equiv="refresh" content="0;url=https://evil.example">"#;
        for html in [
            refresh.to_owned(),
            r#"<META/HTTP-EQUIV=refresh content="0;url=https://evil.example">"#.to_owned(),
            "<base href=https://evil.example><link rel=stylesheet href=https://evil.example>".to_owned(),
            r#"<svg><meta http-equiv="refresh" content="0;url=https://evil.example"></svg>"#.to_owned(),
            // Text to one parser, a tag to the next.
            format!("<title>{refresh}</title><script>{refresh}</script>"),
            format!("<noscript>{refresh}</noscript><noscript><p title=\"</noscript>{}\">", refresh.replace('"', "'")),
            format!("<svg><style>{refresh}</style></svg>"),
            format!("<style><!-- <</style{refresh}"),
            format!("<!-- > {refresh} --><!--> {refresh} -->"),
            format!("<xmp>{refresh}</xmp><textarea>{refresh}</textarea><plaintext>{refresh}"),
            format!("<iframe srcdoc=\"x\">{refresh}</iframe><object data=x>{refresh}</object>"),
            format!("<p title='{refresh}'>"),
            format!("<scr<script></script>ipt>{refresh}"),
            format!("<title>never closed {refresh}"),
        ] {
            let page = passive(&html).to_ascii_lowercase();
            for tag in ["<meta", "<base", "<link", "<script", "<iframe", "<object"] {
                assert!(!page.contains(tag), "{tag} survived in {html}: {page}");
            }
        }
    }

    #[test]
    fn a_fragment_keeps_the_style_of_the_body() {
        let html = r#"<html><head><title>x</title><style>
            html, body { margin: 0 } BODY.dark td{color:red} .body p, #html a, body-x { font-family: x }
            </style></head><body bgcolor="black" class="dark" style="font-family: Arial"><p>Hallo</p></body></html>"#;
        let page = fragment(html, Box::new(|_| None));
        assert!(page.contains(":host, .message-body { margin: 0 } .message-body.dark td{color:red}"), "{page}");
        assert!(page.contains(".body p, #html a, body-x { font-family: x }"), "{page}");
        assert!(
            page.contains(r#"<div class="message-body dark" style="font-family: Arial"><p>Hallo</p></div>"#),
            "{page}"
        );
        for gone in ["<html", "<head", "<body", "</body", "bgcolor", "<title"] {
            assert!(!page.contains(gone), "{gone}: {page}");
        }
        // An end without a start must not close anything of ours.
        assert_eq!(fragment("a</body></html>b", Box::new(|_| None)), "ab");
    }

    #[test]
    fn a_fragment_shows_only_the_images_it_is_given() {
        let image: ImageFor = Box::new(|source| (source == "cid:a").then(|| "data:image/png;base64,AA".to_owned()));
        let html = r#"<img src="cid:a" loading="lazy" width="9"><img src="https://t.example/p.gif" srcset="https://t.example/q.gif 2x" alt="Logo">"#;
        assert_eq!(fragment(html, image), r#"<img src="data:image/png;base64,AA" width="9"><img alt="Logo">"#);
    }

    #[test]
    fn handlers_go_and_odd_names_do_not_become_markup() {
        assert_eq!(passive("<p onclick=x() a\"b=1 title=ok>x</p>"), "<p title=\"ok\">x</p>");
        assert_eq!(passive("<p\u{0}x>a</p\u{0}x>"), "a");
    }
}
