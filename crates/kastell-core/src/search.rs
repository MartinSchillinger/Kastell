//! Local full-text search over the cached mail of all accounts.
//!
//! The index is an SQLite FTS5 table with the trigram tokenizer next to the
//! email cache (see [`crate::store`]). Trigrams find any part of a word, so
//! "adresse" finds "Rechnungsadresse", which matters for German compound
//! words. Accents are ignored ("Muller" finds "Müller") and "ß" is written
//! as "ss" on both sides. Words shorter than three letters cannot use
//! trigrams; they are matched with `LIKE` instead.
//!
//! The search syntax is small: words must all appear, `"…"` keeps a phrase
//! together, and `from:`, `to:`, `subject:` and `attachment:` (also German
//! `von:`, `an:`, `betreff:`, `anhang:`) look in one field only.

use std::ops::Range;

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

use crate::model::{Address, Email};

/// The fields of the index, in the order of its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Subject,
    Sender,
    Recipients,
    Body,
    Attachments,
}

impl Field {
    pub const ALL: [Field; 5] = [Field::Subject, Field::Sender, Field::Recipients, Field::Body, Field::Attachments];

    /// The column name in the index table.
    pub fn column(self) -> &'static str {
        match self {
            Field::Subject => "subject",
            Field::Sender => "sender",
            Field::Recipients => "recipients",
            Field::Body => "body",
            Field::Attachments => "attachments",
        }
    }

    fn from_prefix(prefix: &str) -> Option<Self> {
        match prefix.to_lowercase().as_str() {
            "from" | "von" => Some(Field::Sender),
            "to" | "an" | "cc" => Some(Field::Recipients),
            "subject" | "betreff" => Some(Field::Subject),
            "attachment" | "anhang" => Some(Field::Attachments),
            "body" | "text" => Some(Field::Body),
            _ => None,
        }
    }
}

/// The text of one email as the index stores it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    pub subject: String,
    pub sender: String,
    pub recipients: String,
    pub body: String,
    pub attachments: String,
}

impl Document {
    /// What the index keeps of an email: the text of the body if it is
    /// cached (HTML as plain text), else the preview.
    pub fn of(email: &Email) -> Self {
        let addresses = |lists: &[Option<&Vec<Address>>]| {
            let mut out = Vec::new();
            for list in lists.iter().flatten() {
                for a in list.iter() {
                    if let Some(name) = a.name.as_deref().filter(|n| !n.trim().is_empty()) {
                        out.push(name.to_owned());
                    }
                    out.push(a.email.clone());
                }
            }
            normalize(&out.join(" "))
        };
        let body = email
            .text()
            .or_else(|| email.html().map(|html| crate::html::to_text(&html)))
            .unwrap_or_else(|| email.preview.clone());
        let attachments: Vec<&str> = email.attachments.iter().filter_map(|a| a.name.as_deref()).collect();
        Self {
            subject: normalize(email.subject.as_deref().unwrap_or_default()),
            sender: addresses(&[email.from.as_ref(), email.reply_to.as_ref()]),
            recipients: addresses(&[email.to.as_ref(), email.cc.as_ref(), email.bcc.as_ref()]),
            body: normalize(&body),
            attachments: normalize(&attachments.join(" ")),
        }
    }
}

/// Whether [`Document::of`] is the same for both, without building it.
pub(crate) fn is_same_text(a: &Email, b: &Email) -> bool {
    a.subject == b.subject
        && (&a.from, &a.reply_to) == (&b.from, &b.reply_to)
        && (&a.to, &a.cc, &a.bcc) == (&b.to, &b.cc, &b.bcc)
        && (&a.text_body, &a.html_body) == (&b.text_body, &b.html_body)
        && a.attachments == b.attachments
        && a.body_values == b.body_values
        // Only counts without a text.
        && (a.preview == b.preview || a.text().is_some() || a.html().is_some())
}

/// Spelling both the index and the query agree on: "ß" becomes "ss".
/// Case and accents are left to the tokenizer.
pub fn normalize(text: &str) -> String {
    text.replace('ß', "ss").replace('ẞ', "SS")
}

/// A letter as [`Query::matches`] compares it, like the tokenizer of the
/// index does: in lower case, without its accent, "ß" as "ss".
fn fold_char(c: char) -> impl Iterator<Item = char> {
    std::iter::once(c).nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).flat_map(|c| {
        let (first, second) = if c == 'ß' { ('s', Some('s')) } else { (c, None) };
        std::iter::once(first).chain(second)
    })
}

fn fold(text: &str) -> String {
    text.chars().flat_map(fold_char).collect()
}

/// One condition of a parsed query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    /// Only this field, or all of them.
    pub field: Option<Field>,
    /// The words, normalized; several if it was a quoted phrase.
    pub text: String,
}

impl Term {
    /// Whether the term is long enough for the trigram index.
    pub fn indexable(&self) -> bool {
        self.text.chars().count() >= 3
    }

    /// The spellings to look for: German umlauts written as "ae", "oe", "ue"
    /// also find "ä", "ö", "ü".
    fn variants(&self) -> Vec<String> {
        let mut variants = vec![self.text.clone()];
        let lower = self.text.to_lowercase();
        let folded = lower.replace("ae", "a").replace("oe", "o").replace("ue", "u");
        if folded != lower && folded.chars().count() >= 3 {
            variants.push(folded);
        }
        variants
    }

    /// The FTS5 expression for the term: a phrase, restricted to its field.
    pub fn fts(&self) -> String {
        let phrases: Vec<String> = self.variants().iter().map(|v| format!("\"{}\"", v.replace('"', "\"\""))).collect();
        let any = if phrases.len() == 1 { phrases[0].clone() } else { format!("({})", phrases.join(" OR ")) };
        match self.field {
            Some(field) => format!("{} : {any}", field.column()),
            None => any,
        }
    }

    /// The pattern for `LIKE … ESCAPE '\'`, for terms too short for trigrams.
    pub fn like_pattern(&self) -> String {
        let escaped = self.text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        format!("%{escaped}%")
    }
}

/// A search as typed into the search field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub terms: Vec<Term>,
}

impl Query {
    pub fn parse(input: &str) -> Self {
        let mut terms = Vec::new();
        let mut chars = input.chars().peekable();
        loop {
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
            if chars.peek().is_none() {
                break;
            }
            let mut word = String::new();
            let mut field = None;
            while let Some(&c) = chars.peek() {
                if c == '"' {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '"' {
                            break;
                        }
                        word.push(c);
                    }
                    break;
                }
                if c.is_whitespace() {
                    break;
                }
                chars.next();
                if c == ':'
                    && field.is_none()
                    && let Some(f) = Field::from_prefix(&word)
                {
                    field = Some(f);
                    word.clear();
                    continue;
                }
                word.push(c);
            }
            let text = normalize(word.split_whitespace().collect::<Vec<_>>().join(" ").as_str());
            if !text.is_empty() {
                terms.push(Term { field, text });
            }
        }
        Self { terms }
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// The `MATCH` expression of the terms the index can answer, if any.
    pub fn fts(&self) -> Option<String> {
        let parts: Vec<String> = self.terms.iter().filter(|t| t.indexable()).map(Term::fts).collect();
        (!parts.is_empty()).then(|| parts.join(" AND "))
    }

    /// The words without their field prefixes, for servers.
    pub fn words(&self) -> String {
        self.terms.iter().map(|t| t.text.as_str()).collect::<Vec<_>>().join(" ")
    }

    /// Whether every term is somewhere in `text`, compared as the index of
    /// the mail does. This is for contacts, events and files: a term for a
    /// field of messages, such as `from:`, matches nothing here.
    pub fn matches(&self, text: &str) -> bool {
        let text = fold(text);
        !self.is_empty()
            && self
                .terms
                .iter()
                .all(|term| term.field.is_none() && term.variants().iter().any(|v| text.contains(&fold(v))))
    }

    /// The parts of `text` that match a term, in order and apart from each
    /// other, for showing why something was found.
    pub fn highlights(&self, text: &str) -> Vec<Range<usize>> {
        // Each byte of the folded text, with the letter it comes from.
        let mut folded = String::new();
        let mut origins: Vec<Range<usize>> = Vec::new();
        for (start, c) in text.char_indices() {
            let end = start + c.len_utf8();
            let before = folded.len();
            folded.extend(fold_char(c));
            if folded.len() == before
                && let Some(letter) = origins.last().map(|origin| origin.start)
            {
                // An accent of its own belongs to the letter before it.
                origins.iter_mut().rev().take_while(|o| o.start == letter).for_each(|origin| origin.end = end);
            }
            origins.resize(folded.len(), start..end);
        }
        let mut found: Vec<Range<usize>> = Vec::new();
        for word in self.terms.iter().flat_map(Term::variants).map(|v| fold(&v)).filter(|v| !v.is_empty()) {
            for (at, _) in folded.match_indices(&word) {
                found.push(origins[at].start..origins[at + word.len() - 1].end);
            }
        }
        found.sort_by_key(|range| range.start);
        let mut apart: Vec<Range<usize>> = Vec::new();
        for range in found {
            match apart.last_mut() {
                Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
                _ => apart.push(range),
            }
        }
        apart
    }

    /// The terms that are matched with `LIKE`.
    pub fn short_terms(&self) -> impl Iterator<Item = &Term> {
        self.terms.iter().filter(|t| !t.indexable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(field: Option<Field>, text: &str) -> Term {
        Term { field, text: text.into() }
    }

    #[test]
    fn parses_words_phrases_and_fields() {
        let query = Query::parse(r#"  Rechnung von:anna "neue Adresse" betreff:Straße x:y "#);
        assert_eq!(
            query.terms,
            vec![
                term(None, "Rechnung"),
                term(Some(Field::Sender), "anna"),
                term(None, "neue Adresse"),
                term(Some(Field::Subject), "Strasse"),
                term(None, "x:y"),
            ]
        );
        assert!(Query::parse("   ").is_empty());
        assert!(Query::parse(r#""""#).is_empty());
    }

    #[test]
    fn builds_match_expressions() {
        let query = Query::parse("Müller from:Bea ab");
        assert_eq!(query.fts().unwrap(), r#""Müller" AND sender : "Bea""#);
        assert_eq!(query.short_terms().map(|t| t.text.as_str()).collect::<Vec<_>>(), vec!["ab"]);
        assert_eq!(Query::parse("ab").fts(), None);
        assert_eq!(term(None, r#"say "hi""#).fts(), r#""say ""hi""""#);
        assert_eq!(term(None, "Mueller").fts(), r#"("Mueller" OR "muller")"#);
        assert_eq!(term(None, "Blue").fts(), r#"("Blue" OR "blu")"#);
        assert_eq!(term(None, "50%_x").like_pattern(), r"%50\%\_x%");
    }

    #[test]
    fn matches_texts_like_the_index() {
        let matches = |query: &str, text: &str| Query::parse(query).matches(text);
        assert!(matches("müller straße", "Hauptstrasse 5\nJürgen MÜLLER"), "in any order, any part of a word");
        assert!(matches("muller", "Müller") && matches("Mueller", "Müller") && matches("strasse", "Straße"));
        assert!(matches("café", "Cafe\u{301} am Markt"), "an accent of its own");
        assert!(!matches("müller meier", "Jürgen Müller"), "every word has to be there");
        assert!(matches("\"am markt\"", "Café am Markt") && !matches("\"markt am\"", "Café am Markt"));
        assert!(!matches("von:müller", "Müller"), "only messages have a sender");
        assert!(!matches("  ", "Müller"));
    }

    #[test]
    fn highlights_what_matches() {
        let found = |query: &str, text: &str| -> Vec<String> {
            Query::parse(query).highlights(text).into_iter().map(|range| text[range].to_owned()).collect()
        };
        assert_eq!(found("hallo", "Hallo Halloween"), ["Hallo", "Hallo"]);
        assert_eq!(found("gross strasse", "Große Straße"), ["Groß", "Straße"]);
        assert_eq!(found("cafe", "Im Cafe\u{301} hier"), ["Cafe\u{301}"]);
        assert_eq!(found("rech chnung", "Rechnung"), ["Rechnung"], "overlapping parts are one");
        assert_eq!(found("s", "Fuß"), ["ß"]);
        assert!(found("x", "").is_empty() && found("", "x").is_empty());
    }

    #[test]
    fn documents_hold_the_searchable_text() {
        let email: Email = serde_json::from_value(serde_json::json!({
            "id": "e1",
            "subject": "Grüße aus der Straße",
            "from": [{"name": "Anna Groß", "email": "anna@example.org"}],
            "to": [{"email": "bea@example.org"}],
            "preview": "nur die Vorschau",
            "htmlBody": [{"partId": "1", "type": "text/html"}],
            "bodyValues": {"1": {"value": "<p>Hallo</p><p>Rechnungs<b>adresse</b></p>"}},
            "attachments": [{"partId": "2", "type": "application/pdf", "name": "Rechnung.pdf"}]
        }))
        .unwrap();
        let doc = Document::of(&email);
        assert_eq!(doc.subject, "Grüsse aus der Strasse");
        assert_eq!(doc.sender, "Anna Gross anna@example.org");
        assert_eq!(doc.recipients, "bea@example.org");
        assert_eq!(doc.body, "Hallo\nRechnungsadresse");
        assert_eq!(doc.attachments, "Rechnung.pdf");

        let summary: Email = serde_json::from_value(serde_json::json!({"id": "e2", "preview": "Vorschau"})).unwrap();
        assert_eq!(Document::of(&summary).body, "Vorschau");
    }
}
