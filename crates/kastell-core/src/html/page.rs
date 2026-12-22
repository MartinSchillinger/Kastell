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
    let tokenizer = Tokenizer::new(Page::default(), Default::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    // It only stops early for scripts, which this sink never announces.
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.state.take().out
}

#[derive(Default)]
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
            self.out.push_str(&style.replace("<!--", "").replace('<', ""));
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
            self.out.push(' ');
            self.out.push_str(name);
            self.out.push_str("=\"");
            escape(&attribute.value, &mut self.out);
            self.out.push('"');
        }
        self.out.push('>');
        if name == "style" {
            self.style = Some(String::new());
            return TokenSinkResult::RawData(Rawtext);
        }
        TokenSinkResult::Continue
    }
}

/// Names that mean the same to every parser.
fn is_plain_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':'))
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
    fn handlers_go_and_odd_names_do_not_become_markup() {
        assert_eq!(passive("<p onclick=x() a\"b=1 title=ok>x</p>"), "<p title=\"ok\">x</p>");
        assert_eq!(passive("<p\u{0}x>a</p\u{0}x>"), "a");
    }
}
