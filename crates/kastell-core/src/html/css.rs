//! Reads as much CSS as the emails people get are made with.
//!
//! [`inline`] applies the style sheets of a message to its elements and
//! leaves the result in their `style` attributes, so that everything after
//! it only has to look there. Selectors and conditions that Kastell does not
//! know match nothing.

use std::collections::HashMap;

use super::layout::{Element, Node};

/// Rules beyond this are left out; newsletters have a few hundred.
const MAX_RULES: usize = 4000;
/// How often a selector is compared with an element at most, over the whole
/// message. Only one made to keep Kastell busy needs more.
const MAX_COMPARISONS: usize = 2_000_000;
/// The width of the page that `@media` conditions are asked for: a window
/// on a computer, not a phone.
const PAGE_WIDTH: f32 = 800.;

/// What [`super::boxes`] understands. All else is dropped early.
const PROPERTIES: &[&str] = &[
    "background",
    "background-color",
    "border",
    "border-bottom",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-color",
    "border-left",
    "border-radius",
    "border-right",
    "border-spacing",
    "border-style",
    "border-top",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-width",
    "box-sizing",
    "color",
    "display",
    "float",
    "font",
    "font-size",
    "font-style",
    "font-weight",
    "height",
    "line-height",
    "margin",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "opacity",
    "padding",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "text-align",
    "text-decoration",
    "text-decoration-line",
    "text-transform",
    "vertical-align",
    "visibility",
    "white-space",
    "width",
];

/// One `property: value`, in lower case but for what is in quotes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Declaration {
    pub(super) property: String,
    pub(super) value: String,
    important: bool,
}

/// The known declarations of a `style` attribute or a rule, in their order.
pub(super) fn declarations(text: &str) -> Vec<Declaration> {
    split(text, ';')
        .filter_map(|declaration| {
            let (property, value) = declaration.split_once(':')?;
            let property = property.trim().to_ascii_lowercase();
            if !PROPERTIES.contains(&property.as_str()) {
                return None;
            }
            let value = value.trim().to_ascii_lowercase();
            let (value, important) = match value.rsplit_once('!') {
                Some((before, "important")) => (before.trim().to_owned(), true),
                _ => (value, false),
            };
            (!value.is_empty()).then_some(Declaration { property, value, important })
        })
        .collect()
}

/// The parts of `text` between the `separator`s that stand outside of
/// quotes and parentheses.
fn split(text: &str, separator: char) -> impl Iterator<Item = &str> {
    let (mut quote, mut depth) = (None, 0usize);
    text.split(move |c: char| {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            (None, c) => return c == separator && depth == 0,
        }
        false
    })
}

/// The style sheets of a message.
#[derive(Debug, Default)]
pub(super) struct Sheet {
    rules: Vec<Rule>,
    declarations: Vec<Vec<Declaration>>,
}

#[derive(Debug)]
struct Rule {
    selector: Selector,
    /// Which of the sheet's `declarations` it sets. Several selectors share
    /// them.
    sets: usize,
}

/// A selector such as `.card > td.title`, the last part first.
#[derive(Debug, Default, PartialEq, Eq)]
struct Selector {
    parts: Vec<Compound>,
    /// How many ids, classes and names it has, which decides who wins.
    weight: (usize, usize, usize),
}

/// One element of a selector.
#[derive(Debug, Default, PartialEq, Eq)]
struct Compound {
    name: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    /// The part before it has to be the parent (`>`), not just any element
    /// around it.
    child: bool,
}

impl Sheet {
    pub(super) fn parse(css: &str) -> Self {
        let mut sheet = Self::default();
        sheet.read(&without_comments(css), 0);
        sheet
    }

    fn read(&mut self, css: &str, depth: usize) {
        let mut rest = css;
        while let Some(open) = rest.find(['{', ';', '}']) {
            if !rest[open..].starts_with('{') {
                // `@import …;`, or a brace too many.
                rest = &rest[open + 1..];
                continue;
            }
            let prelude = rest[..open].trim();
            let (block, after) = block(&rest[open + 1..]);
            rest = after;
            if let Some(at) = prelude.strip_prefix('@') {
                let at = at.to_ascii_lowercase();
                if depth < 4 && at.strip_prefix("media").is_some_and(applies) {
                    self.read(block, depth + 1);
                }
                continue;
            }
            let declarations = declarations(block);
            if declarations.is_empty() {
                continue;
            }
            for selector in split(prelude, ',').filter_map(Selector::parse) {
                if self.rules.len() == MAX_RULES {
                    return;
                }
                self.rules.push(Rule { selector, sets: self.declarations.len() });
            }
            self.declarations.push(declarations);
        }
    }
}

fn without_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..].find("*/").map_or("", |end| &rest[start + 2 + end + 2..]);
    }
    out.push_str(rest);
    out.replace("<!--", "").replace("-->", "")
}

/// Splits after the `}` that closes a block.
fn block(css: &str) -> (&str, &str) {
    let mut depth = 0usize;
    for (at, c) in css.char_indices() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => return (&css[..at], &css[at + 1..]),
            '}' => depth -= 1,
            _ => {}
        }
    }
    (css, "")
}

/// Whether one of the conditions of an `@media` rule is met.
fn applies(conditions: &str) -> bool {
    split(conditions, ',').any(|condition| {
        condition.split(" and ").all(|part| {
            let part = part.trim().trim_start_matches("only ").trim();
            if let Some(feature) = part.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
                let Some((name, value)) = feature.split_once(':') else { return false };
                let Some(Length::Pixels(limit)) = length(value.trim(), 16.) else { return false };
                return match name.trim() {
                    "min-width" => PAGE_WIDTH >= limit,
                    "max-width" => PAGE_WIDTH <= limit,
                    _ => false,
                };
            }
            matches!(part, "" | "screen" | "all")
        })
    })
}

impl Selector {
    fn parse(text: &str) -> Option<Self> {
        // `>` on its own, however it is written.
        let spaced = text.replace('>', " > ");
        let mut selector = Self::default();
        let mut child = false;
        for word in spaced.split_whitespace() {
            match word {
                ">" => {
                    child = true;
                    continue;
                }
                // They stand around everything there is.
                "html" | ":host" => continue,
                _ => {}
            }
            let mut compound = Compound { child: std::mem::take(&mut child), ..Compound::default() };
            let mut rest = word;
            while !rest.is_empty() {
                let kind = rest.chars().next()?;
                let body = if matches!(kind, '.' | '#') { &rest[1..] } else { rest };
                let end = body.find(['.', '#', ':', '[', '+', '~', '*']).unwrap_or(body.len());
                let (name, after) = body.split_at(end);
                match kind {
                    '*' => {
                        rest = &rest[1..];
                        continue;
                    }
                    _ if name.is_empty() => return None,
                    '.' => {
                        compound.classes.push(name.to_ascii_lowercase());
                        selector.weight.1 += 1;
                    }
                    '#' => {
                        compound.id = Some(name.to_ascii_lowercase());
                        selector.weight.0 += 1;
                    }
                    _ => {
                        compound.name = Some(name.to_ascii_lowercase());
                        selector.weight.2 += 1;
                    }
                }
                rest = after;
            }
            selector.parts.push(compound);
        }
        selector.parts.reverse();
        (!selector.parts.is_empty() && !child).then_some(selector)
    }

    fn matches(&self, element: &Subject, around: &[Subject]) -> bool {
        let Some((last, parts)) = self.parts.split_first() else { return false };
        if !last.matches(element) {
            return false;
        }
        let mut around = around;
        let mut child = last.child;
        for part in parts {
            loop {
                let Some((parent, further)) = around.split_last() else { return false };
                around = further;
                if part.matches(parent) {
                    break;
                }
                if child {
                    return false;
                }
            }
            child = part.child;
        }
        true
    }
}

impl Compound {
    fn matches(&self, element: &Subject) -> bool {
        self.name.as_ref().is_none_or(|name| *name == element.name)
            && self.id.as_ref().is_none_or(|id| Some(id) == element.id.as_ref())
            && self.classes.iter().all(|class| element.classes.contains(class))
    }
}

/// What selectors ask about an element.
#[derive(Debug)]
struct Subject {
    name: String,
    id: Option<String>,
    classes: Vec<String>,
}

/// Applies style sheets to all elements, and takes their `class` and `id`
/// away, which nobody needs afterwards.
pub(super) fn inline(nodes: &mut [Node], sheet: &Sheet) {
    // By what the element itself has to be, so that most rules need no look.
    let mut index: HashMap<&str, Vec<usize>> = HashMap::new();
    for (at, rule) in sheet.rules.iter().enumerate() {
        let last = &rule.selector.parts[0];
        let key = last.classes.first().or(last.id.as_ref()).or(last.name.as_ref()).map_or("*", String::as_str);
        index.entry(key).or_default().push(at);
    }
    Inliner { sheet, index, around: Vec::new(), comparisons: 0 }.inline(nodes);
}

struct Inliner<'a> {
    sheet: &'a Sheet,
    index: HashMap<&'a str, Vec<usize>>,
    around: Vec<Subject>,
    comparisons: usize,
}

impl Inliner<'_> {
    fn inline(&mut self, nodes: &mut [Node]) {
        for node in nodes {
            let Node::Element(element) = node else { continue };
            let subject = Subject {
                name: element.name.clone(),
                id: element.attr("id").map(|id| id.trim().to_ascii_lowercase()),
                classes: element
                    .attr("class")
                    .map(|classes| classes.split_whitespace().map(str::to_ascii_lowercase).collect())
                    .unwrap_or_default(),
            };
            let style = self.style_of(element, &subject);
            element.attrs.retain(|(name, _)| !matches!(name.as_str(), "class" | "id" | "style"));
            if !style.is_empty() {
                element.attrs.push(("style".into(), style));
            }
            if !element.children.is_empty() {
                self.around.push(subject);
                self.inline(&mut element.children);
                self.around.pop();
            }
        }
    }

    /// The declarations for an element, the strongest last.
    fn style_of(&mut self, element: &Element, subject: &Subject) -> String {
        let keys = subject.classes.iter().chain(&subject.id).chain([&subject.name]).map(String::as_str).chain(["*"]);
        let mut rules: Vec<usize> = keys.filter_map(|key| self.index.get(key)).flatten().copied().collect();
        rules.sort_unstable();
        rules.dedup();
        self.comparisons += rules.len() * (1 + self.around.len());
        if self.comparisons > MAX_COMPARISONS {
            rules.clear();
        }
        rules.retain(|at| self.sheet.rules[*at].selector.matches(subject, &self.around));
        rules.sort_by_key(|at| self.sheet.rules[*at].selector.weight);
        let own = element.attr("style").map(declarations).unwrap_or_default();
        let sheets = || rules.iter().flat_map(|at| &self.sheet.declarations[self.sheet.rules[*at].sets]);
        let normal = sheets().filter(|d| !d.important).chain(own.iter().filter(|d| !d.important));
        let important = sheets().filter(|d| d.important).chain(own.iter().filter(|d| d.important));
        let mut style = String::new();
        for declaration in normal.chain(important) {
            style.push_str(&declaration.property);
            style.push(':');
            style.push_str(&declaration.value);
            style.push(';');
        }
        style
    }
}

/// A length or a share of what is there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Pixels(f32),
    /// 1 is all of it.
    Share(f32),
}

/// Reads a length; `em` is the font size around it, in pixels.
pub(super) fn length(value: &str, em: f32) -> Option<Length> {
    let value = value.trim();
    let end = value.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+'))).unwrap_or(value.len());
    let number: f32 = value[..end].parse().ok().filter(|number: &f32| number.is_finite())?;
    let number = number.clamp(-10_000., 10_000.);
    Some(match value[end..].trim() {
        "" | "px" => Length::Pixels(number),
        "pt" => Length::Pixels(number * 4. / 3.),
        "pc" => Length::Pixels(number * 16.),
        "in" => Length::Pixels(number * 96.),
        "cm" => Length::Pixels(number * 96. / 2.54),
        "mm" => Length::Pixels(number * 9.6 / 2.54),
        "em" => Length::Pixels(number * em),
        "ex" | "ch" => Length::Pixels(number * em / 2.),
        "rem" => Length::Pixels(number * 16.),
        "%" => Length::Share(number / 100.),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::layout::{parse, write_nodes};
    use super::*;

    fn inlined(css: &str, html: &str) -> String {
        let mut nodes = parse(html);
        inline(&mut nodes, &Sheet::parse(css));
        let mut out = String::new();
        write_nodes(&nodes, &mut out);
        out
    }

    #[test]
    fn stronger_rules_win() {
        let css = "p.a{color:red} .a{color:blue} p{color:green;width:1px!important} #x{color:gray}";
        assert_eq!(
            inlined(css, "<p class=\"a\" style=\"width:2px\">x</p>"),
            "<p style=\"color:green;color:blue;color:red;width:2px;width:1px;\">x</p>"
        );
        assert!(inlined(css, "<p class=\"a\" id=\"x\">x</p>").contains("color:red;color:gray;"));
    }

    #[test]
    fn selectors_look_at_the_elements_around() {
        let html = "<div class=\"card\"><div><p>x</p></div></div>";
        for (selector, hit) in [
            (".card p", true),
            (".card > p", false),
            (".card>div>p", true),
            ("body .card p", false),
            ("html p", true),
            ("* p", true),
            ("p:hover", false),
            ("p[title]", false),
            ("div + p", false),
            (".other p, .CARD P", true),
        ] {
            let out = inlined(&format!("{selector} {{color:red}}"), html);
            assert_eq!(out.contains("<p style="), hit, "{selector}: {out}");
        }
    }

    #[test]
    fn conditions_are_those_of_a_computer() {
        let html = "<p>x</p>";
        for (condition, hit) in [
            ("screen and (min-width: 480px)", true),
            ("only screen and (max-width:600px)", false),
            ("print", false),
            ("print, screen", true),
            ("(prefers-color-scheme: dark)", false),
            ("not all", false),
        ] {
            let css = format!("@media {condition} {{ p {{color:red}} }} @font-face{{color:x}} b{{color:red}}");
            assert_eq!(inlined(&css, html).contains("style"), hit, "{condition}");
        }
    }

    #[test]
    fn broken_style_sheets_do_no_harm() {
        for css in [
            "",
            "{",
            "}",
            "p{",
            "p{color",
            "@media{",
            "/*",
            "p{color:red}}}{{",
            "@import url(x);p{color:red}",
            ">{}",
            ".{}",
        ] {
            inlined(css, "<p class=\"\">x</p>");
        }
        assert!(inlined("@import url(x);}p{color:red", "<p>x</p>").contains("color:red"));
        assert!(inlined("<!-- /* } */ p{color:red} -->", "<p>x</p>").contains("color:red"));
    }

    #[test]
    fn style_attributes_keep_only_what_is_understood() {
        assert_eq!(
            inlined("", "<p style=\"position:fixed; COLOR: Red ;background:url('a;b') #fff;color\">x</p>"),
            "<p style=\"color:red;background:url('a;b') #fff;\">x</p>"
        );
    }

    #[test]
    fn a_huge_style_sheet_does_not_stop_kastell() {
        let css = "div div div div p{color:red}".repeat(20_000);
        let html = format!("<div>{}</div>", "<p>x</p>".repeat(20_000));
        let start = std::time::Instant::now();
        inlined(&css, &html);
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "{:?}", start.elapsed());
    }

    #[test]
    fn reads_lengths() {
        assert_eq!(length("12px", 16.), Some(Length::Pixels(12.)));
        assert_eq!(length("12", 16.), Some(Length::Pixels(12.)));
        assert_eq!(length("9pt", 16.), Some(Length::Pixels(12.)));
        assert_eq!(length("1.5em", 10.), Some(Length::Pixels(15.)));
        assert_eq!(length("33.5%", 10.), Some(Length::Share(0.335)));
        for bad in ["auto", "", "px", "calc(1px)", "--", "1vw"] {
            assert_eq!(length(bad, 16.), None, "{bad}");
        }
    }
}
