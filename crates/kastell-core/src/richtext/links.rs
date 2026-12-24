//! Web addresses in the text become links while it is edited.
//!
//! An edit is framed by two calls: [`Document::release_links`] before it
//! takes the links off the addresses it touches, and [`Document::link_urls`]
//! after it links the addresses that are there now. So a link always leads
//! where its text says. An address the user left without a link, or gave
//! another target, stays as it is.

use std::ops::Range;

use url::Url;

use super::{Block, Document, Pos};

/// What [`Document::release_links`] found around an edit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TouchedLinks {
    /// The word before the edit has an address that must stay as it is.
    keep_before: bool,
    /// The same for the word after it.
    keep_after: bool,
    /// The edit starts in or next to an address whose link was taken off.
    pub released: bool,
}

/// The web addresses in a line of text, with where each leads: what starts
/// with `http://`, `https://` or `www.`, without the punctuation after it.
pub fn find_urls(text: &str) -> Vec<(Range<usize>, String)> {
    let mut found: Vec<(Range<usize>, String)> = Vec::new();
    let mut before = None;
    for (start, c) in text.char_indices() {
        let previous = before.replace(c);
        if found.last().is_some_and(|(range, _)| start < range.end) || previous.is_some_and(char::is_alphanumeric) {
            continue;
        }
        let rest = &text[start..];
        let starts = |prefix: &str| rest.get(..prefix.len()).is_some_and(|s| s.eq_ignore_ascii_case(prefix));
        let www = starts("www.");
        if !(www || starts("http://") || starts("https://")) || www && previous.is_some_and(|c| "@/.-_".contains(c)) {
            continue;
        }
        let shown = without_punctuation(&rest[..rest.find(ends_url).unwrap_or(rest.len())]);
        let target = if www { format!("https://{shown}") } else { shown.to_owned() };
        let valid = Url::parse(&target).is_ok_and(|url| {
            url.host_str().is_some_and(|host| {
                // "www.example" is still being typed.
                !www || host.split('.').count() > 2 && host.split('.').all(|label| !label.is_empty())
            })
        });
        if valid {
            found.push((start..start + shown.len(), target));
        }
    }
    found
}

fn ends_url(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "<>\"„“”«»‹›".contains(c)
}

/// `url` without what belongs to the sentence around it: punctuation at the
/// end, and closing brackets that were not opened in it.
fn without_punctuation(mut url: &str) -> &str {
    while let Some(last) = url.chars().next_back() {
        let unopened = |open: char| url.matches(last).count() > url.matches(open).count();
        let drop = match last {
            ')' => unopened('('),
            ']' => unopened('['),
            '}' => unopened('{'),
            c => ".,;:!?'’…".contains(c),
        };
        if !drop {
            break;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
    url
}

impl Block {
    /// The word (all up to white space) around `offset`.
    fn word(&self, offset: usize) -> Range<usize> {
        let (before, after) = self.text.split_at(offset);
        let start = before.char_indices().rfind(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8());
        start..offset + after.find(char::is_whitespace).unwrap_or(after.len())
    }

    /// The addresses in the words `range` touches.
    fn urls_near(&self, range: Range<usize>) -> Vec<(Range<usize>, String)> {
        let near = self.word(range.start).start..self.word(range.end).end;
        find_urls(&self.text).into_iter().filter(|(url, _)| near.start <= url.start && url.end <= near.end).collect()
    }

    /// Takes the links off the addresses in the word at `offset`. If one of
    /// them is not linked to itself, all stay and this returns `None`.
    fn release_word(&mut self, offset: usize) -> Option<bool> {
        let urls = self.urls_near(offset..offset);
        if !urls.iter().all(|(range, target)| self.all(range.clone(), &|s| s.link.as_ref() == Some(target))) {
            return None;
        }
        let mut released = false;
        for (range, _) in urls {
            released |= range.start <= offset && offset <= range.end;
            self.restyle(range, &|s| s.link = None);
        }
        Some(released)
    }
}

impl Document {
    /// Call before changing the text in `range`; see the module's notes.
    pub fn release_links(&mut self, range: Range<Pos>) -> TouchedLinks {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        // Both ends are looked at before either is changed: they can be in
        // the same word.
        let mut last = self.blocks[end.block].clone();
        let after = last.release_word(end.offset);
        let before = self.blocks[start.block].release_word(start.offset);
        if start != end && after.is_some() {
            self.blocks[end.block].release_word(end.offset);
        }
        TouchedLinks { keep_before: before.is_none(), keep_after: after.is_none(), released: before.unwrap_or(false) }
    }

    /// Call after a change with the range the new text has now, and what
    /// [`Self::release_links`] returned.
    pub fn link_urls(&mut self, range: Range<Pos>, touched: TouchedLinks) {
        let (start, end) = (self.clamp(range.start), self.clamp(range.end));
        for (index, block) in self.blocks.iter_mut().enumerate().take(end.block + 1).skip(start.block) {
            let from = if index == start.block { start.offset } else { 0 };
            let to = if index == end.block { end.offset } else { block.len() };
            for (url, target) in block.urls_near(from..to) {
                let kept = touched.keep_before && index == start.block && url.start < from
                    || touched.keep_after && index == end.block && url.end > to;
                if !kept && block.spans().all(|(r, s)| r.start >= url.end || r.end <= url.start || s.link.is_none()) {
                    block.restyle(url, &|s| s.link = Some(target.clone()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::Style;
    use super::*;

    fn urls(text: &str) -> Vec<(&str, String)> {
        find_urls(text).into_iter().map(|(range, target)| (&text[range], target)).collect()
    }

    /// Edits as the editor does.
    fn replace(doc: &mut Document, range: Range<Pos>, text: &str) {
        let touched = doc.release_links(range.clone());
        let start = doc.delete(range);
        let end = doc.insert(start, text, &Style::default());
        doc.link_urls(start..end, touched);
    }

    fn typed(doc: &mut Document, text: &str) {
        for c in text.chars() {
            let end = doc.end();
            replace(doc, end..end, &c.to_string());
        }
    }

    fn links(doc: &Document) -> Vec<(String, String)> {
        let of = |b: &Block| {
            b.spans().filter_map(|(r, s)| Some((b.text[r].to_owned(), s.link.clone()?))).collect::<Vec<_>>()
        };
        doc.blocks.iter().flat_map(of).collect()
    }

    fn same(url: &str) -> (String, String) {
        (url.to_owned(), url.to_owned())
    }

    #[test]
    fn finds_addresses_without_the_sentence_around_them() {
        for (text, url) in [
            ("https://kastell.io", "https://kastell.io"),
            ("Siehe https://kastell.io.", "https://kastell.io"),
            ("(http://example.org/a?b=1&c=2#d)", "http://example.org/a?b=1&c=2#d"),
            ("„https://example.org/straße“, oder", "https://example.org/straße"),
            ("<https://example.org/>", "https://example.org/"),
            ("https://de.wikipedia.org/wiki/Rust_(Sprache)!", "https://de.wikipedia.org/wiki/Rust_(Sprache)"),
            ("HTTPS://Example.org/A", "HTTPS://Example.org/A"),
            ("Link:http://localhost:8080/x", "http://localhost:8080/x"),
        ] {
            assert_eq!(urls(text), [(url, url.to_owned())], "{text}");
        }
        assert_eq!(urls("www.example.org, ja"), [("www.example.org", "https://www.example.org".to_owned())]);
        assert_eq!(urls("https://a.org https://b.org").len(), 2);
    }

    #[test]
    fn leaves_other_text_alone() {
        for text in [
            "",
            "https://",
            "https://.",
            "http",
            "www.",
            "www.example",
            "www..org",
            "z.B. README.md",
            "ada@www.example.org",
            "xhttps://example.org",
            "javascript:alert(1)",
            "ftp://example.org",
        ] {
            assert_eq!(urls(text), [], "{text}");
        }
    }

    #[test]
    fn typing_links_and_the_link_follows_its_text() {
        let mut doc = Document::default();
        typed(&mut doc, "Siehe https://example.org/a. Gut");
        assert_eq!(links(&doc), [same("https://example.org/a")]);
        // More of the address, also after what looked like punctuation.
        let at = Pos::new(0, "Siehe https://example.org/a.".len());
        replace(&mut doc, at..at, "html");
        assert_eq!(links(&doc), [same("https://example.org/a.html")]);
        // A space ends it early, and taking it out joins it again.
        let at = Pos::new(0, "Siehe https://example.org".len());
        replace(&mut doc, at..at, " ");
        assert_eq!(links(&doc), [same("https://example.org")]);
        replace(&mut doc, at..Pos::new(0, at.offset + 1), "");
        assert_eq!(links(&doc), [same("https://example.org/a.html")]);
        // Without its start it is no address any more.
        replace(&mut doc, Pos::new(0, 6)..Pos::new(0, 14), "");
        assert_eq!(links(&doc), []);
        assert_eq!(doc.flat_text(), "Siehe example.org/a.html Gut");
    }

    #[test]
    fn pasting_links_every_address() {
        let mut doc = Document::from_text("vorher nachher");
        let at = Pos::new(0, 7);
        replace(&mut doc, at..at, "https://a.org und\nwww.b.org\n(https://c.org) ");
        assert_eq!(
            links(&doc),
            [same("https://a.org"), ("www.b.org".into(), "https://www.b.org".into()), same("https://c.org")]
        );
        // Over a selection across lines.
        replace(&mut doc, Pos::new(0, 7 + 10)..Pos::new(1, 4), "x.");
        assert_eq!(doc.blocks[0].text, "vorher https://a.x.b.org");
        assert_eq!(links(&doc), [same("https://a.x.b.org"), same("https://c.org")]);
    }

    #[test]
    fn a_removed_link_stays_removed() {
        let mut doc = Document::default();
        typed(&mut doc, "https://example.org");
        let end = doc.end();
        doc.restyle(Pos::default()..end, &|s| s.link = None);
        typed(&mut doc, "/a, und https://b.org");
        assert_eq!(links(&doc), [same("https://b.org")]);
        // Pasted right in front of it.
        replace(&mut doc, Pos::default()..Pos::default(), "www.a.org ");
        assert_eq!(links(&doc).len(), 2);
        // A new address in its place is a new one.
        let end = Pos::new(0, "www.a.org https://example.org/a,".len());
        replace(&mut doc, Pos::new(0, 10)..end, "https://neu.org");
        assert_eq!(links(&doc)[1], same("https://neu.org"));
    }

    #[test]
    fn links_with_their_own_target_are_not_touched() {
        let html = "<div><a href=\"https://a.org\">hier</a> <a href=\"https://a.org\">https://b.org</a></div>";
        let mut doc = Document::from_html(html);
        typed(&mut doc, ", ja");
        replace(&mut doc, Pos::new(0, 4)..Pos::new(0, 4), ":");
        assert_eq!(
            links(&doc),
            [("hier".into(), "https://a.org".into()), ("https://b.org".into(), "https://a.org".into())]
        );
    }

    #[test]
    fn a_line_break_ends_the_address() {
        let mut doc = Document::default();
        typed(&mut doc, "https://example.org/ab");
        let at = Pos::new(0, "https://example.org/a".len());
        let touched = doc.release_links(at..at);
        let next = doc.enter(at);
        doc.link_urls(at..next, touched);
        assert_eq!(links(&doc), [same("https://example.org/a")]);
        assert_eq!(doc.blocks[1].text, "b");
    }

    #[test]
    fn formatting_inside_an_address_keeps_one_link() {
        let mut doc = Document::default();
        typed(&mut doc, "https://example.org");
        doc.restyle(Pos::new(0, 8)..Pos::new(0, 15), &|s| s.bold = true);
        typed(&mut doc, "/a");
        assert!(doc.blocks[0].all(0..21, &|s| s.link.as_deref() == Some("https://example.org/a")));
        assert_eq!(doc.to_text(), "https://example.org/a");
        let mut doc = Document::default();
        typed(&mut doc, "www.example.org");
        assert_eq!(doc.to_html(), "<div><a href=\"https://www.example.org\">www.example.org</a></div>");
        assert_eq!(doc.to_text(), "www.example.org");
    }
}
