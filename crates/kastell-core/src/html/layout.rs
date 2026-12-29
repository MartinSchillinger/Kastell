//! Turns the layout tables of HTML emails into plain blocks.
//!
//! Newsletters and shipping notices are built from nested tables: one cell
//! holds the whole message, with paragraphs, buttons and more tables in it.
//! Kastell's renderer draws a table cell as one line of inline text, so such
//! a message collapses into a single run of words. This pass keeps real data
//! tables (a few columns of plain text) and rewrites every other table into
//! divs: a row whose cells hold only inline content stays one line, with a
//! space between its cells, and other cells become blocks of their own.
//!
//! It runs on ammonia's output, which is well-formed and holds no scripts or
//! styles, so a tokenizer is enough to rebuild the tree.

use std::cell::RefCell;

use html5ever::buffer_queue::BufferQueue;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{TagKind, Token, TokenSink, TokenSinkResult, Tokenizer};

pub(super) const VOID: &[&str] =
    &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"];

/// How deep the elements of a message are nested at most. Mail programs stay
/// far below it. All that works on a message goes a step deeper for each
/// level, the interface with a lot of memory for each, so without a limit a
/// message could stop Kastell.
const MAX_DEPTH: usize = 64;

/// Elements that start a block of their own, inside a cell or anywhere.
pub(super) const BLOCK: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "div",
    "dl",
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
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

#[derive(Debug, Clone)]
pub(super) enum Node {
    Element(Element),
    Text(String),
}

#[derive(Debug, Clone)]
pub(super) struct Element {
    pub(super) name: String,
    pub(super) attrs: Vec<(String, String)>,
    pub(super) children: Vec<Node>,
}

impl Element {
    pub(super) fn new(name: &str, children: Vec<Node>) -> Self {
        Self { name: name.into(), attrs: Vec::new(), children }
    }

    pub(super) fn is(&self, names: &[&str]) -> bool {
        names.contains(&self.name.as_str())
    }

    pub(super) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(known, _)| known == name).map(|(_, value)| value.as_str())
    }

    pub(super) fn any_descendant(&self, test: &dyn Fn(&Element) -> bool) -> bool {
        self.children.iter().any(|child| match child {
            Node::Element(element) => test(element) || element.any_descendant(test),
            Node::Text(_) => false,
        })
    }
}

/// Rewrites the layout tables in sanitised HTML.
pub fn flatten(html: &str) -> String {
    let nodes = parse(html);
    let nodes = transform(nodes);
    let mut out = String::with_capacity(html.len());
    write_nodes(&nodes, &mut out);
    out
}

/// Elements nested deeper than [`MAX_DEPTH`] are left out, but not what they
/// hold: it goes to the element around them, with a new line for each block.
pub(super) fn parse(html: &str) -> Vec<Node> {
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
    let tokens = tokenizer.sink.0.take();

    // The open elements; index 0 is a root that collects the top level.
    let mut stack = vec![Element::new("", Vec::new())];
    // The names of the open elements that are left out.
    let mut left_out: Vec<String> = Vec::new();
    for token in tokens {
        match token {
            Token::CharacterTokens(text) => {
                let top = stack.last_mut().expect("root");
                if let Some(Node::Text(last)) = top.children.last_mut() {
                    last.push_str(&text);
                } else {
                    top.children.push(Node::Text(text.to_string()));
                }
            }
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => {
                let element = Element {
                    name: tag.name.to_string(),
                    attrs: tag.attrs.iter().map(|a| (a.name.local.to_string(), a.value.to_string())).collect(),
                    children: Vec::new(),
                };
                if tag.self_closing || VOID.contains(&element.name.as_str()) {
                    stack.last_mut().expect("root").children.push(Node::Element(element));
                } else if stack.len() > MAX_DEPTH {
                    if element.is(BLOCK) {
                        end_line(&mut stack.last_mut().expect("root").children);
                    }
                    left_out.push(element.name);
                } else {
                    stack.push(element);
                }
            }
            Token::TagToken(tag) => {
                let name = tag.name.to_string();
                if let Some(at) = left_out.iter().rposition(|open| *open == name) {
                    if left_out[at..].iter().any(|open| BLOCK.contains(&open.as_str())) {
                        end_line(&mut stack.last_mut().expect("root").children);
                    }
                    left_out.truncate(at);
                } else if stack.len() > 1 && stack.iter().skip(1).any(|e| e.name == name) {
                    while stack.len() > 1 {
                        let element = stack.pop().expect("open element");
                        let done = element.name == name;
                        stack.last_mut().expect("root").children.push(Node::Element(element));
                        if done {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    while stack.len() > 1 {
        let element = stack.pop().expect("open element");
        stack.last_mut().expect("root").children.push(Node::Element(element));
    }
    stack.pop().expect("root").children
}

/// What follows starts a new line.
fn end_line(nodes: &mut Vec<Node>) {
    if matches!(nodes.last(), Some(Node::Text(_))) {
        nodes.push(Node::Element(Element::new("br", Vec::new())));
    }
}

pub(super) fn transform(nodes: Vec<Node>) -> Vec<Node> {
    let mut out = Vec::with_capacity(nodes.len());
    for node in nodes {
        match node {
            Node::Element(element) if element.name == "table" => out.extend(table(element)),
            Node::Element(mut element) => {
                if element.name == "center" {
                    element.name = "div".into();
                }
                element.children = transform(element.children);
                out.push(Node::Element(element));
            }
            text => out.push(text),
        }
    }
    out
}

/// The rows of a table, looking through `thead`, `tbody` and `tfoot`.
pub(super) fn rows(table: &Element) -> Vec<&Element> {
    let mut rows = Vec::new();
    for child in &table.children {
        if let Node::Element(element) = child {
            if element.name == "tr" {
                rows.push(element);
            } else if element.is(&["thead", "tbody", "tfoot"]) {
                rows.extend(element.children.iter().filter_map(|n| match n {
                    Node::Element(e) if e.name == "tr" => Some(e),
                    _ => None,
                }));
            }
        }
    }
    rows
}

pub(super) fn cells(row: &Element) -> Vec<&Element> {
    row.children
        .iter()
        .filter_map(|n| match n {
            Node::Element(e) if e.is(&["td", "th"]) => Some(e),
            _ => None,
        })
        .collect()
}

fn has_block(element: &Element) -> bool {
    element.any_descendant(&|e| e.is(BLOCK))
}

fn has_image(element: &Element) -> bool {
    element.any_descendant(&|e| e.name == "img")
}

pub(super) fn is_blank(element: &Element) -> bool {
    !element.any_descendant(&|e| e.is(&["img", "br", "hr"]))
        && text_of(&element.children).chars().all(|c| c.is_whitespace() || c == '\u{a0}')
}

fn text_of(nodes: &[Node]) -> String {
    let mut text = String::new();
    for node in nodes {
        match node {
            Node::Text(t) => text.push_str(t),
            Node::Element(e) => text.push_str(&text_of(&e.children)),
        }
    }
    text
}

/// A table that only arranges the message: it nests tables or blocks,
/// holds images, or has a single column.
pub(super) fn is_layout(table: &Element) -> bool {
    let rows = rows(table);
    let columns = rows.iter().map(|row| cells(row).len()).max().unwrap_or(0);
    columns <= 1 || rows.iter().flat_map(|row| cells(row)).any(|cell| has_block(cell) || has_image(cell))
}

fn table(table: Element) -> Vec<Node> {
    if !is_layout(&table) {
        let mut table = table;
        table.children = transform(table.children);
        return vec![Node::Element(table)];
    }
    let mut blocks = Vec::new();
    for child in &table.children {
        if let Node::Element(caption) = child
            && caption.name == "caption"
        {
            blocks.push(Node::Element(Element::new("div", transform(caption.children.clone()))));
        }
    }
    for row in rows(&table) {
        let cells: Vec<&Element> = cells(row).into_iter().filter(|cell| !is_blank(cell)).collect();
        if cells.is_empty() {
            continue;
        }
        if cells.iter().any(|cell| has_block(cell)) {
            for cell in cells {
                blocks.push(Node::Element(Element::new("div", transform(cell.children.clone()))));
            }
        } else {
            let mut line = Vec::new();
            for (i, cell) in cells.into_iter().enumerate() {
                if i > 0 {
                    line.push(Node::Text(" ".into()));
                }
                line.extend(transform(cell.children.clone()));
            }
            blocks.push(Node::Element(Element::new("div", line)));
        }
    }
    blocks
}

pub(super) fn write_nodes(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Text(text) => escape(text, false, out),
            Node::Element(element) => {
                out.push('<');
                out.push_str(&element.name);
                for (name, value) in &element.attrs {
                    out.push(' ');
                    out.push_str(name);
                    out.push_str("=\"");
                    escape(value, true, out);
                    out.push('"');
                }
                out.push('>');
                if VOID.contains(&element.name.as_str()) {
                    continue;
                }
                write_nodes(&element.children, out);
                out.push_str("</");
                out.push_str(&element.name);
                out.push('>');
            }
        }
    }
}

pub(super) fn escape(text: &str, attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' if !attribute => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_tables_become_blocks() {
        let html = "<table><tbody><tr><td><p>One</p><p>Two</p>\
            <table><tr><td><a href=\"https://x.example\">Button</a></td></tr></table></td></tr></tbody></table>";
        assert_eq!(flatten(html), "<div><p>One</p><p>Two</p><div><a href=\"https://x.example\">Button</a></div></div>");
    }

    #[test]
    fn inline_cells_stay_on_one_line_with_a_space_between() {
        let html = "<table><tr><td><img src=\"cid:logo\"></td><td><a href=\"https://e.example\">English</a></td>\
            <td><a href=\"https://t.example\">Türkçe</a></td><td> </td></tr></table>";
        assert_eq!(
            flatten(html),
            "<div><img src=\"cid:logo\"> <a href=\"https://e.example\">English</a> \
             <a href=\"https://t.example\">Türkçe</a></div>"
        );
    }

    #[test]
    fn data_tables_are_kept() {
        let html = "<table><tbody><tr><th>Datum</th><th>Status</th></tr>\
            <tr><td>30.07.</td><td>Zugestellt</td></tr></tbody></table>";
        assert_eq!(flatten(html), html);
    }

    #[test]
    fn single_column_tables_are_layout() {
        assert_eq!(
            flatten("<table><tr><td>Hallo</td></tr><tr><td>Welt</td></tr></table>"),
            "<div>Hallo</div><div>Welt</div>"
        );
    }

    #[test]
    fn center_becomes_a_block() {
        assert_eq!(flatten("<center><b>Hi</b></center>"), "<div><b>Hi</b></div>");
    }

    #[test]
    fn text_and_attributes_stay_escaped() {
        let html = "<p title=\"a &quot;b&quot; &amp; <c>\">&lt;script&gt;alert(1)&lt;/script&gt; &amp;&nbsp;x</p><br><img alt=\"\">";
        assert_eq!(flatten(html), html);
    }
}
