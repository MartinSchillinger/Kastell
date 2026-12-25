//! What Kastell prints: pages laid out for paper, and handing them to the
//! web browser.
//!
//! Neither GPUI nor Kastell can lay out the HTML of a message on pages, and
//! there is no print dialog all three systems share. A web browser has both,
//! so Kastell gives it a page that opens the print dialog by itself.
//!
//! * The page never becomes a file. It is handed over once from memory, over
//!   a connection that stays on this computer (see [`handover`]).
//! * The page loads nothing. Images are embedded, and its policy forbids
//!   everything else, above all scripts other than the one that prints.
//! * What someone else wrote stands in a shadow tree (see [`Body`]). Its
//!   style sheets end there, and it is painted below what Kastell prints
//!   around it, so no message can change its own header.

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

use crate::html::page::escape;
use crate::html::{InlineImages, RemoteCopies, page_fragment, text_to_html};

pub mod handover;

pub use handover::{Handover, Outcome};

/// Opens the print dialog once everything is there, and closes the page
/// afterwards where the browser lets it. The address goes out of the history
/// first: it is of no use a second time.
///
/// Browsers from before 2024 do not know shadow trees in HTML, so the first
/// line makes those that are missing.
const SCRIPT: &str = "for (const t of document.querySelectorAll('template[shadowrootmode]')) \
{ t.parentNode.attachShadow({ mode: 'open' }).append(t.content); t.remove(); }\
history.replaceState(null, '', '/');\
addEventListener('afterprint', () => close());\
addEventListener('load', () => setTimeout(() => print()));";

const STYLE: &str = include_str!("print/style.css");

/// The style in the shadow tree of a [`Body`], before that of the sender.
///
/// The text always takes the room it needs: whatever sticks out at the
/// bottom would be cut off, or stand in the next message.
const BODY_STYLE: &str = ":host{all:initial;font:11pt/1.4 system-ui,sans-serif;overflow-wrap:break-word}\
:host,.message-body{display:flow-root!important;position:static!important;float:none!important;\
height:auto!important;max-height:none!important}img{max-width:100%;object-fit:contain}pre{white-space:pre-wrap}";

/// A page ready to be handed to the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub html: String,
}

impl Page {
    /// What the browser may do with the page, as a Content-Security-Policy.
    pub fn policy() -> String {
        let script = base64::engine::general_purpose::STANDARD.encode(Sha256::digest(SCRIPT.as_bytes()));
        format!(
            "default-src 'none'; script-src 'sha256-{script}'; style-src 'unsafe-inline'; img-src data:; \
             font-src data:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"
        )
    }
}

/// What stands around everything a page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    /// The title of the browser page. Browsers keep it in their history and
    /// offer it as the name of a PDF file.
    pub title: String,
    /// The heading on paper; may be empty.
    pub heading: String,
    /// The language of the texts, such as `de`.
    pub language: String,
    /// Whether the paper lies on its side.
    pub landscape: bool,
}

/// Text someone else wrote, made safe to stand in a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body(String);

impl Body {
    /// The HTML of a message with the images that may be seen.
    pub fn html(html: &str, inline: &InlineImages, remote: RemoteCopies) -> Self {
        Self(page_fragment(html, inline, &remote.into()))
    }

    pub fn text(text: &str) -> Self {
        Self(text_to_html(text))
    }
}

/// A message, an event or a contact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub title: String,
    pub subtitle: String,
    /// Names and values, such as the sender and the date.
    pub rows: Vec<(String, String)>,
    /// Lines of their own, such as who signed a message.
    pub notes: Vec<String>,
    pub body: Option<Body>,
}

/// An event in a calendar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Appointment {
    pub time: String,
    pub title: String,
    pub location: String,
    /// The colour of its calendar as the server names it.
    pub color: String,
    /// More about it, where there is room: its calendar, its description.
    pub details: Vec<String>,
}

/// A day of a calendar.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Day {
    pub label: String,
    pub appointments: Vec<Appointment>,
    /// It belongs to the month before or after.
    pub outside: bool,
}

/// A small month in the calendar of a year.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Month {
    pub name: String,
    /// The days of each week and whether they have events; `None` for days
    /// of other months.
    pub weeks: Vec<Vec<Option<(i8, bool)>>>,
}

/// Messages, events or contacts one after the other.
pub fn entries(frame: &Frame, entries: &[Entry]) -> Page {
    let mut out = String::new();
    for entry in entries {
        out.push_str("<article>");
        out.push_str("<header>");
        element("h2", "", &entry.title, &mut out);
        element("p", "subtitle", &entry.subtitle, &mut out);
        if !entry.rows.is_empty() {
            out.push_str("<div class=\"rows\">");
            for (name, value) in &entry.rows {
                element("b", "", name, &mut out);
                element("span", "", value, &mut out);
            }
            out.push_str("</div>");
        }
        for note in &entry.notes {
            element("p", "note", note, &mut out);
        }
        out.push_str("</header>");
        if let Some(Body(body)) = &entry.body {
            out.push_str("<div class=\"body\"><div><template shadowrootmode=\"open\"><style>");
            out.push_str(BODY_STYLE);
            out.push_str("</style>");
            out.push_str(body);
            out.push_str("</template></div></div>");
        }
        out.push_str("</article>");
    }
    page(frame, &out)
}

/// The events of a day as a list, or `empty` if it has none.
pub fn agenda(frame: &Frame, appointments: &[Appointment], empty: &str) -> Page {
    let mut out = String::new();
    if appointments.is_empty() {
        element("p", "note", empty, &mut out);
    }
    out.push_str("<div class=\"agenda\">");
    for appointment in appointments {
        event(appointment, &mut out);
    }
    out.push_str("</div>");
    page(frame, &out)
}

/// Weeks below each other, one column per weekday.
pub fn weeks(frame: &Frame, weekdays: &[String], weeks: &[Vec<Day>]) -> Page {
    let mut out = String::from("<table class=\"weeks");
    // A single week has the paper to itself and may go on on the next one.
    out.push_str(if weeks.len() > 1 { " several\">" } else { "\">" });
    head(weekdays, &mut out);
    for week in weeks {
        out.push_str("<tr>");
        for day in week {
            out.push_str(if day.outside { "<td class=\"outside\">" } else { "<td>" });
            element("p", "day", &day.label, &mut out);
            for appointment in &day.appointments {
                event(appointment, &mut out);
            }
            out.push_str("</td>");
        }
        out.push_str("</tr>");
    }
    out.push_str("</table>");
    page(frame, &out)
}

/// The months of a year; days with events are marked.
pub fn year(frame: &Frame, weekdays: &[String], months: &[Month]) -> Page {
    let mut out = String::from("<div class=\"year\">");
    for month in months {
        out.push_str("<section>");
        element("h2", "", &month.name, &mut out);
        out.push_str("<table>");
        head(weekdays, &mut out);
        for week in &month.weeks {
            out.push_str("<tr>");
            for day in week {
                match day {
                    Some((day, true)) => element("td", "busy", &day.to_string(), &mut out),
                    Some((day, false)) => element("td", "", &day.to_string(), &mut out),
                    None => out.push_str("<td></td>"),
                }
            }
            out.push_str("</tr>");
        }
        out.push_str("</table></section>");
    }
    out.push_str("</div>");
    page(frame, &out)
}

fn page(frame: &Frame, content: &str) -> Page {
    // Without a doctype, as in the reader's own page for the browser: old
    // mail counts on how browsers read it then.
    let mut html = String::from("<html lang=\"");
    escape(&frame.language, &mut html);
    html.push_str("\"><head><meta charset=\"utf-8\"><title>");
    escape(&frame.title, &mut html);
    html.push_str("</title><style>");
    html.push_str(STYLE);
    if frame.landscape {
        html.push_str("@page{size:landscape}");
    }
    html.push_str("</style></head><body>");
    element("h1", "", &frame.heading, &mut html);
    html.push_str(content);
    html.push_str("<script>");
    html.push_str(SCRIPT);
    html.push_str("</script></body></html>");
    Page { html }
}

/// An element with a text, or nothing for an empty text.
fn element(name: &str, class: &str, text: &str, out: &mut String) {
    if text.is_empty() {
        return;
    }
    out.push('<');
    out.push_str(name);
    if !class.is_empty() {
        out.push_str(&format!(" class=\"{class}\""));
    }
    out.push('>');
    escape(text, out);
    out.push_str(&format!("</{name}>"));
}

fn head(weekdays: &[String], out: &mut String) {
    out.push_str("<thead><tr>");
    for weekday in weekdays {
        element("th", "", weekday, out);
    }
    out.push_str("</tr></thead>");
}

fn event(appointment: &Appointment, out: &mut String) {
    out.push_str("<div class=\"event\"");
    if let Some(color) = hex_color(&appointment.color) {
        out.push_str(&format!(" style=\"border-left-color:{color}\""));
    }
    out.push('>');
    element("b", "", &appointment.time, out);
    out.push_str("<div>");
    element("span", "title", &appointment.title, out);
    element("span", "", &appointment.location, out);
    for detail in &appointment.details {
        element("span", "detail", detail, out);
    }
    out.push_str("</div></div>");
}

/// A colour as `#rgb` or `#rrggbb`; servers may send anything.
fn hex_color(color: &str) -> Option<&str> {
    let color = color.trim();
    let digits = color.strip_prefix('#')?;
    (matches!(digits.len(), 3 | 6) && digits.chars().all(|c| c.is_ascii_hexdigit())).then_some(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame() -> Frame {
        Frame { title: "Titel".into(), heading: "A < B".into(), language: "de".into(), landscape: false }
    }

    #[test]
    fn prints_messages_below_their_header() {
        let entry = Entry {
            rows: vec![("Von".into(), "Ada <ada@example.org>".into()), ("Kopie".into(), String::new())],
            body: Some(Body::text("Hallo\n<b>Welt</b>")),
            ..Entry::default()
        };
        let html = entries(&frame(), &[entry]).html;
        assert!(html.contains("<h1>A &lt; B</h1>"), "{html}");
        assert!(html.contains("<b>Von</b><span>Ada &lt;ada@example.org&gt;</span>"), "{html}");
        assert!(html.contains("<p>Hallo<br>&lt;b&gt;Welt&lt;/b&gt;</p></template>"), "{html}");
    }

    #[test]
    fn a_message_stays_in_its_place_and_loads_nothing() {
        let remote = url::Url::parse("https://a.example/logo.png").unwrap();
        let html = r#"<script>evil()</script></template></div><style>header{display:none}</style>
            <p onclick="evil()">Hallo</p><template><img src=x></template>
            <img src="https://a.example/logo.png"><img src="https://t.example/p.gif"><img src="cid:a">"#;
        let copies = RemoteCopies::from([(remote, "data:image/png;base64,LOGO".into())]);
        let inline = InlineImages::new([("a".into(), "data:image/png;base64,INLINE".into())].into());
        let body = Some(Body::html(html, &inline, copies));
        let page = entries(&frame(), &[Entry { body, ..Entry::default() }]).html;
        // Everything of the sender is between our tags, the last thing
        // before the only script.
        assert_eq!(page.matches("<template").count(), 1, "{page}");
        assert_eq!(page.matches("</template>").count(), 1, "{page}");
        assert_eq!(page.matches("<script").count(), 1, "{page}");
        let (before, after) = page.split_once("</template>").unwrap();
        assert!(before.contains("header{display:none}"), "{page}");
        assert!(after.starts_with("</div></div></article><script>"), "{page}");
        assert!(!page.contains("evil") && !page.contains("http"), "{page}");
        assert!(page.contains("base64,LOGO") && page.contains("base64,INLINE"), "{page}");
    }

    #[test]
    fn the_policy_allows_only_the_script_that_prints() {
        let policy = Page::policy();
        assert!(policy.starts_with("default-src 'none'; script-src 'sha256-"), "{policy}");
        for open in ["http", "'self'", "nonce", "script-src 'unsafe-inline'", "*"] {
            assert!(!policy.contains(open), "{open}: {policy}");
        }
        // It would end the script early.
        assert!(!SCRIPT.contains("</"));
    }

    #[test]
    fn calendars_show_every_event_of_a_day() {
        let appointments: Vec<Appointment> = (0..9)
            .map(|i| Appointment {
                time: format!("1{i}:00"),
                title: format!("Termin {i}"),
                color: if i == 0 { "#2f6fde".into() } else { "red;background:url(https://x)".into() },
                ..Appointment::default()
            })
            .collect();
        let day = Day { label: "24".into(), appointments, outside: false };
        let html = weeks(&frame(), &["Do".into()], &[vec![day]]).html;
        assert_eq!(html.matches("class=\"event\"").count(), 9);
        assert_eq!(html.matches("border-left-color:#").count(), 1);
        assert!(!html.contains("url("), "{html}");
        let month = Month { name: "Mai".into(), weeks: vec![vec![None, Some((1, true)), Some((2, false))]] };
        let html = year(&frame(), &["Mo".into()], &[month]).html;
        assert!(html.contains("<td></td><td class=\"busy\">1</td><td>2</td>"), "{html}");
        assert!(agenda(&frame(), &[], "Nichts").html.contains("Nichts"));
    }
}
