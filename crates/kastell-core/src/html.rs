//! Makes HTML emails safe to display.
//!
//! Kastell renders HTML natively with GPUI, so no script can ever run. On top
//! of that, every message goes through an allow-list sanitiser (ammonia):
//! scripts, styles, forms, frames and event handlers are removed, and
//! remote images are blocked by default so senders cannot track when a
//! message is opened.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use url::Url;

use crate::model::{BodyPart, Email};

pub mod boxes;
pub mod codes;
pub mod colors;
mod css;
pub(crate) mod depth;
pub mod images;
mod layout;
pub(crate) mod page;

/// Whether images from the internet may load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteImages {
    Block,
    Allow,
}

/// Sanitised HTML and what happened to its remote images.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SafeHtml {
    pub html: String,
    /// How many remote images were removed.
    pub blocked_images: usize,
    /// The remote images that may load, as they stand in `html`.
    pub remote_images: Vec<Url>,
}

/// Where an image of a message comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ImageSource {
    /// Another part of the message, by its [`content_id`].
    Inline(String),
    /// Written out in the URL itself (`data:image/`).
    Data,
    /// On the internet.
    Remote(Url),
    /// Anything else, such as a path on this computer. Never shown.
    Other,
}

/// Sorts an image URL by what it is, not by how it is spelled: whatever is
/// not known to be embedded in the message counts as remote or is dropped.
fn image_source(source: &str) -> ImageSource {
    let source = source.trim();
    let lower = source.to_ascii_lowercase();
    if lower.starts_with("cid:") {
        return ImageSource::Inline(content_id(source));
    }
    if lower.starts_with("data:image/") {
        return ImageSource::Data;
    }
    // `//host/path` and its variants with backslashes, as browsers read them.
    let starts_with_host = source.chars().take(2).filter(|c| matches!(c, '/' | '\\')).count() == 2;
    let parsed = if starts_with_host { Url::parse(&format!("https:{source}")) } else { Url::parse(source) };
    match parsed {
        Ok(url) if matches!(url.scheme(), "http" | "https") => ImageSource::Remote(url),
        _ => ImageSource::Other,
    }
}

/// The address behind a link in a message, if it is one Kastell opens: web
/// pages, email addresses and phone numbers. Anything else, above all paths
/// to files on this computer or in the network, could start a program.
pub fn safe_link(link: &str) -> Option<Url> {
    let url = Url::parse(link.trim()).ok()?;
    matches!(url.scheme(), "http" | "https" | "mailto" | "tel").then_some(url)
}

/// The number a `tel:` link calls, as people write it.
pub fn phone_number(link: &str) -> Option<String> {
    let url = safe_link(link).filter(|url| url.scheme() == "tel")?;
    // Parameters such as an extension follow a semicolon (RFC 3966).
    let number = url.path().split(';').next().unwrap_or_default();
    Some(percent_encoding::percent_decode_str(number).decode_utf8_lossy().trim().to_owned())
}

/// The embedded images of a message as `data:` URLs, by [`content_id`].
pub type InlineImages = Arc<HashMap<String, String>>;

/// Embedded images larger than this are not loaded.
pub const MAX_INLINE_IMAGE: u64 = 10 * 1024 * 1024;

/// A Content-ID as `cid:` URLs and `Content-ID` headers both name it:
/// without `cid:` and angle brackets, percent-decoded, in lower case
/// (RFC 2392).
pub fn content_id(value: &str) -> String {
    let value = value.trim();
    let value = match value.get(..4) {
        Some(scheme) if scheme.eq_ignore_ascii_case("cid:") => &value[4..],
        _ => value,
    };
    let decoded = percent_encoding::percent_decode_str(value).decode_utf8_lossy();
    decoded.trim().trim_start_matches('<').trim_end_matches('>').to_lowercase()
}

/// The URL of the part with this Content-ID.
pub(crate) fn cid_url(cid: &str) -> String {
    const ESCAPED: &percent_encoding::AsciiSet =
        &percent_encoding::CONTROLS.add(b' ').add(b'"').add(b'\'').add(b'<').add(b'>').add(b'&').add(b'%').add(b')');
    format!("cid:{}", percent_encoding::utf8_percent_encode(cid, ESCAPED))
}

/// The parts of the message its HTML points at, by their [`content_id`].
pub fn embedded_ids(html: &str) -> HashSet<String> {
    cid_urls(html).map(|range| content_id(&html[range])).collect()
}

/// Whether HTML can show a part of the message as an image. SVG can point at
/// other files; it is an attachment only.
pub fn can_embed(media_type: &str, size: u64) -> bool {
    let media_type = media_type.to_ascii_lowercase();
    media_type.starts_with("image/") && !media_type.starts_with("image/svg") && size <= MAX_INLINE_IMAGE
}

/// The parts of an email that HTML can show as embedded images.
pub fn inline_image_parts(email: &Email) -> Vec<&BodyPart> {
    let mut parts: Vec<&BodyPart> = email
        .attachments
        .iter()
        .chain(&email.html_body)
        .filter(|part| part.cid.as_deref().is_some_and(|cid| !content_id(cid).is_empty()))
        .filter(|part| part.blob_id.is_some() && can_embed(&part.media_type, part.size))
        .collect();
    parts.dedup_by(|a, b| a.blob_id == b.blob_id);
    parts
}

/// The bytes of an image as a `data:` URL.
pub fn data_url(media_type: &str, bytes: &[u8]) -> String {
    format!(
        "data:{};base64,{}",
        media_type.to_ascii_lowercase(),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// The media type and the bytes in a `data:` URL.
pub fn read_data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let (head, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mut parameters = head.split(';').map(str::trim);
    let media_type = parameters.next()?.to_ascii_lowercase();
    let data: Vec<u8> = percent_encoding::percent_decode_str(data).collect();
    if parameters.any(|parameter| parameter.eq_ignore_ascii_case("base64")) {
        let data: Vec<u8> = data.into_iter().filter(|byte| !byte.is_ascii_whitespace()).collect();
        return Some((media_type, base64::engine::general_purpose::STANDARD.decode(data).ok()?));
    }
    Some((media_type, data))
}

pub fn sanitize(html: &str, remote_images: RemoteImages) -> SafeHtml {
    sanitize_with(html, remote_images, &InlineImages::default())
}

/// Like [`sanitize`], and shows the embedded images it knows.
pub fn sanitize_with(html: &str, remote_images: RemoteImages, inline: &InlineImages) -> SafeHtml {
    let mut safe = clean(html, remote_images, inline, false);
    safe.html = layout::flatten(&safe.html);
    safe
}

/// Like [`sanitize_with`], and keeps the tables, sizes and colors of the
/// sender for [`boxes::arrange`]. Its style sheets are gone: what they say
/// stands in the `style` of each element, as far as Kastell understands it.
pub fn sanitize_styled(html: &str, remote_images: RemoteImages, inline: &InlineImages) -> SafeHtml {
    // The body as an element of its own, for its colors.
    let html = page::fragment(html, Box::new(|source| Some(source.to_owned())));
    let mut safe = clean(&html, remote_images, inline, true);
    let mut nodes = layout::parse(&safe.html);
    css::inline(&mut nodes, &css::Sheet::parse(&style_sheets(&html)));
    safe.html.clear();
    layout::write_nodes(&nodes, &mut safe.html);
    safe
}

/// The style sheets in HTML that [`page::fragment`] wrote.
fn style_sheets(html: &str) -> String {
    let mut css = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<style") {
        rest = &rest[start..];
        let Some(content) = rest.find('>') else { break };
        let end = rest.find("</style>").unwrap_or(rest.len());
        css.push_str(rest.get(content + 1..end).unwrap_or_default());
        css.push('\n');
        rest = &rest[end..];
        rest = rest.strip_prefix("</style>").unwrap_or(rest);
    }
    css
}

fn clean(html: &str, remote_images: RemoteImages, inline: &InlineImages, styled: bool) -> SafeHtml {
    let inline = inline.clone();
    let blocked = Arc::new(AtomicUsize::new(0));
    let counter = blocked.clone();
    let allowed = Arc::new(Mutex::new(Vec::new()));
    let loads = allowed.clone();
    let mut builder = ammonia::Builder::default();
    builder
        .add_url_schemes(["cid", "data"])
        .link_rel(Some("noopener noreferrer"))
        .add_tag_attributes("img", ["src", "alt", "width", "height", "title"])
        .attribute_filter(move |element, attribute, value| match (element, attribute) {
            ("img", "src") => match image_source(value) {
                ImageSource::Remote(_) if remote_images == RemoteImages::Block => {
                    counter.fetch_add(1, Ordering::Relaxed);
                    None
                }
                ImageSource::Remote(url) => {
                    let source = url.to_string();
                    loads.lock().unwrap_or_else(PoisonError::into_inner).push(url);
                    Some(source.into())
                }
                ImageSource::Inline(id) => match inline.get(&id) {
                    Some(url) => Some(url.clone().into()),
                    None => Some(value.into()),
                },
                ImageSource::Data => Some(value.into()),
                ImageSource::Other => None,
            },
            (_, "href") if safe_link(value).is_none() => None,
            _ => Some(value.into()),
        });
    if styled {
        // `boxes` reads the few values it knows out of these and draws them
        // itself, so nothing in them can load or run.
        builder.add_generic_attributes(["style", "class", "id", "align", "valign", "bgcolor", "width", "height"]);
        builder.add_tags(["font", "big"]);
        builder.add_tag_attributes("font", ["color", "size"]);
        builder.add_tag_attributes("table", ["border", "cellpadding", "cellspacing", "role"]);
        builder.add_tag_attributes("td", ["colspan", "rowspan"]);
        builder.add_tag_attributes("th", ["colspan", "rowspan"]);
    }
    let html = builder.clean(&depth::limit(html)).to_string();
    let remote_images = std::mem::take(&mut *allowed.lock().unwrap_or_else(PoisonError::into_inner));
    SafeHtml { html, blocked_images: blocked.load(Ordering::Relaxed), remote_images }
}

/// Readable plain text of an HTML message, for assistants and quoting.
/// Scripts and styles are dropped; block elements start a new line.
pub fn to_text(html: &str) -> String {
    let mut marked = String::with_capacity(html.len());
    let lower = html.to_ascii_lowercase();
    let mut rest = 0;
    for (start, _) in lower.match_indices('<') {
        let tag = &lower[start + 1..];
        if tag.starts_with('/') {
            continue;
        }
        let name: String = tag.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        if matches!(
            name.as_str(),
            "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote"
        ) {
            marked.push_str(&html[rest..start]);
            marked.push('\n');
            rest = start;
        }
    }
    marked.push_str(&html[rest..]);
    let stripped = ammonia::Builder::empty().clean(&depth::limit(&marked)).to_string();
    let decoded = stripped
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let mut text = String::new();
    let mut blank = 0;
    for line in decoded.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")) {
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !text.is_empty() {
            text.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        text.push_str(&line);
        blank = 0;
    }
    text
}

/// Turns plain text into HTML paragraphs, escaping everything.
pub fn text_to_html(text: &str) -> String {
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace("\r\n", "\n");
    escaped
        .split("\n\n")
        .map(|paragraph| format!("<p>{}</p>", paragraph.replace('\n', "<br>")))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A message's HTML as a page of its own for a web browser: the sender's
/// layout and styles kept, unlike [`sanitize`], but nothing that leads the
/// browser elsewhere by itself (see [`page`]). Embedded (`cid:`) images
/// become `data:` URLs. A Content-Security-Policy at the top keeps scripts,
/// frames and forms from running and, unless `remote_images` allows them,
/// anything from loading off the internet.
pub fn browser_page(html: &str, title: &str, remote_images: RemoteImages, inline: &InlineImages) -> String {
    let remote = match remote_images {
        RemoteImages::Allow => " http: https:",
        RemoteImages::Block => "",
    };
    let policy = format!(
        "default-src 'none'; script-src 'none'; object-src 'none'; frame-src 'none'; form-action 'none'; \
         base-uri 'none'; img-src data:{remote}; media-src data:{remote}; font-src data:{remote}; \
         style-src 'unsafe-inline'{remote}"
    );
    let title = text_to_html(title).trim_start_matches("<p>").trim_end_matches("</p>").to_owned();
    format!(
        "<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{policy}\">\n\
         <meta name=\"referrer\" content=\"no-referrer\">\n<title>{title}</title>\n{}",
        replace_cids(&page::passive(html), inline)
    )
}

/// The remote images of a message as `data:` URLs, by the address they were
/// loaded from.
pub type RemoteCopies = HashMap<Url, String>;

/// A message's HTML as part of a page Kastell makes, with the sender's
/// layout and styles as in [`browser_page`]. It loads nothing: only the
/// images given here are left, embedded.
pub(crate) fn page_fragment(html: &str, inline: &InlineImages, remote: &Arc<RemoteCopies>) -> String {
    let (known, copies) = (inline.clone(), remote.clone());
    let image = move |source: &str| match image_source(source) {
        ImageSource::Inline(id) => known.get(&id).cloned(),
        ImageSource::Data => Some(source.trim().to_owned()),
        ImageSource::Remote(url) => copies.get(&url).cloned(),
        ImageSource::Other => None,
    };
    // Styles and backgrounds name embedded images too.
    replace_cids(&page::fragment(html, Box::new(image)), inline)
}

/// Swaps the `cid:` URLs whose image is known for its `data:` URL.
fn replace_cids(html: &str, inline: &InlineImages) -> String {
    if inline.is_empty() {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = 0;
    for range in cid_urls(html) {
        if let Some(url) = inline.get(&content_id(&html[range.clone()])) {
            out.push_str(&html[rest..range.start]);
            out.push_str(url);
            rest = range.end;
        }
    }
    out.push_str(&html[rest..]);
    out
}

/// Where `cid:` URLs stand in HTML, in attributes and styles.
fn cid_urls(html: &str) -> impl Iterator<Item = Range<usize>> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    std::iter::from_fn(move || {
        let start = from + lower.get(from..)?.find("cid:")?;
        let end = lower[start..]
            .find(|c: char| c == '"' || c == '\'' || c == ')' || c == '>' || c.is_whitespace())
            .map_or(lower.len(), |e| start + e);
        from = end;
        Some(start..end)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_data_urls() {
        let read =
            |url: &str| read_data_url(url).map(|(media_type, bytes)| (media_type, String::from_utf8(bytes).unwrap()));
        assert_eq!(read(&data_url("image/PNG", b"abc")), Some(("image/png".into(), "abc".into())));
        assert_eq!(read("data:image/svg+xml;utf8,%3Csvg/%3E"), Some(("image/svg+xml".into(), "<svg/>".into())));
        assert_eq!(read("data:image/png;base64,not*base64"), None);
        assert_eq!(read("https://a.example/a.png"), None);
    }

    #[test]
    fn removes_active_content() {
        let dirty = r#"<p onclick="evil()">Hi</p><script>alert(1)</script><style>p{}</style>
            <iframe src="https://x"></iframe><form action="https://x"><input></form>
            <a href="javascript:alert(1)">x</a><a href="https://ok.example">ok</a>"#;
        let clean = sanitize(dirty, RemoteImages::Allow).html;
        for forbidden in ["onclick", "<script", "alert(1)", "<style", "<iframe", "<form", "<input", "javascript:"] {
            assert!(!clean.contains(forbidden), "{forbidden} survived: {clean}");
        }
        assert!(clean.contains(r#"href="https://ok.example""#));
        assert!(clean.contains("noopener noreferrer"));
    }

    #[test]
    fn blocks_remote_images_and_counts_them() {
        let html = r#"<img src="https://tracker.example/p.gif" width="1" height="1">
            <img src="HTTP://x.example/a.png"><img src="//cdn.example/b.png">
            <img src="cid:logo@example" alt="Logo"><img src="data:image/png;base64,AAAA">"#;
        let safe = sanitize(html, RemoteImages::Block);
        assert_eq!(safe.blocked_images, 3);
        assert!(!safe.html.contains("tracker.example"));
        assert!(!safe.html.contains("cdn.example"));
        assert!(safe.html.contains("cid:logo@example"), "inline attachments stay");
        assert!(safe.html.contains("data:image/png"), "embedded images stay");

        let allowed = sanitize(html, RemoteImages::Allow);
        assert_eq!(allowed.blocked_images, 0);
        assert!(allowed.html.contains("tracker.example"));
    }

    #[test]
    fn drops_non_image_data_urls() {
        let safe = sanitize(r#"<img src="data:text/html;base64,PHNjcmlwdD4=">"#, RemoteImages::Allow);
        assert!(!safe.html.contains("data:text"));
    }

    #[test]
    fn converts_plain_text_safely() {
        let html = text_to_html("Hallo <Ada>,\nwie geht's?\n\nGruß");
        assert!(html.starts_with("<p>Hallo &lt;Ada&gt;,<br>wie geht&#39;s?</p>"), "{html}");
        assert!(html.ends_with("<p>Gruß</p>"));
    }

    #[test]
    fn sorts_images_by_where_they_come_from() {
        let host = |source: &str| match image_source(source) {
            ImageSource::Remote(url) => url.host_str().map(str::to_owned),
            _ => None,
        };
        for remote in [
            " https://a.example",
            "//a.example/x.png",
            "http:a.example",
            "HTTPS:a.example/x.png",
            "http:/a.example",
            "http:\\\\a.example\\x.png",
            "\\\\a.example\\x.png",
            "/\\a.example/x.png",
            "ht\ntp://a.example",
        ] {
            assert_eq!(host(remote).as_deref(), Some("a.example"), "{remote:?}");
        }
        assert_eq!(image_source(" CID:X"), ImageSource::Inline("x".into()));
        assert_eq!(image_source("data:image/png;base64,"), ImageSource::Data);
        for other in ["", "x.png", "/etc/passwd", "C:\\x.png", "file:///x.png", "ftp://a/x.png", "data:text/html,x"] {
            assert_eq!(image_source(other), ImageSource::Other, "{other:?}");
        }
    }

    #[test]
    fn blocks_remote_images_however_they_are_spelled() {
        let html = r#"<img src="http:t1.example"><img src="https:t2.example/p.gif"><img src="\\t3.example\p.gif">
            <img src="ht&#10;tp://t4.example/p.gif"><img src="p.gif"><img src="/t5.example/p.gif">"#;
        let safe = sanitize(html, RemoteImages::Block);
        assert_eq!(safe.blocked_images, 4, "{}", safe.html);
        assert!(!safe.html.contains("src="), "{}", safe.html);
        assert!(safe.remote_images.is_empty());

        let allowed = sanitize(html, RemoteImages::Allow);
        assert!(allowed.html.contains(r#"src="http://t1.example/""#), "{}", allowed.html);
        let hosts: Vec<_> = allowed.remote_images.iter().filter_map(Url::host_str).collect();
        assert_eq!(hosts, ["t1.example", "t2.example", "t3.example", "t4.example"]);
    }

    #[test]
    fn links_only_lead_to_pages_addresses_and_numbers() {
        for good in ["https://a.example/x?y#z", "HTTP://a.example", "mailto:a@b.example", "tel:+49123"] {
            assert!(safe_link(good).is_some(), "{good}");
            assert!(sanitize(&format!("<a href=\"{good}\">x</a>"), RemoteImages::Block).html.contains("href="));
        }
        for bad in [
            "\\\\evil.example\\share\\invoice.exe",
            "//evil.example/share/invoice.exe",
            "/usr/bin/xcalc",
            "invoice.exe",
            "C:\\Windows\\system32\\calc.exe",
            "file://evil.example/share/invoice.exe",
            "data:text/html,x",
            "cid:x",
            "ssh://-x",
            "search-ms:query=x",
            "ms-word:ofe|u|https://evil.example/x.docm",
            "javascript:alert(1)",
        ] {
            assert!(safe_link(bad).is_none(), "{bad}");
            let safe = sanitize(&format!("<a href=\"{bad}\">x</a>"), RemoteImages::Block);
            assert!(!safe.html.contains("href="), "{bad}: {}", safe.html);
        }
    }

    #[test]
    fn shows_embedded_images_it_knows() {
        let inline: InlineImages =
            Arc::new(HashMap::from([("logo@example".to_owned(), data_url("image/png", b"PNG"))]));
        let html = r#"<img src="cid:Logo%40Example" alt="Logo"><img src="cid:other@example">"#;
        let safe = sanitize_with(html, RemoteImages::Block, &inline);
        assert!(safe.html.contains(r#"src="data:image/png;base64,UE5H""#), "{}", safe.html);
        assert!(safe.html.contains("cid:other@example"), "unknown ones stay");
        assert_eq!(safe.blocked_images, 0);
    }

    #[test]
    fn content_ids_match_however_they_are_written() {
        assert_eq!(content_id("<Logo@Example.com>"), "logo@example.com");
        assert_eq!(content_id("cid:logo%40example.com"), "logo@example.com");
        assert_eq!(content_id(" CID:<a b> "), "a b");
    }

    #[test]
    fn finds_embedded_image_parts() {
        let part = |cid: Option<&str>, media_type: &str, blob: &str, size: u64| BodyPart {
            part_id: None,
            blob_id: Some(blob.into()),
            size,
            name: None,
            media_type: media_type.into(),
            charset: None,
            disposition: Some("inline".into()),
            cid: cid.map(Into::into),
        };
        let email: Email = serde_json::from_value(serde_json::json!({"id": "e"})).unwrap();
        let email = Email {
            attachments: vec![
                part(Some("<logo@x>"), "image/png", "a", 10),
                part(None, "image/png", "b", 10),
                part(Some("<doc@x>"), "application/pdf", "c", 10),
                part(Some("<huge@x>"), "image/jpeg", "d", MAX_INLINE_IMAGE + 1),
                part(Some("<vector@x>"), "image/svg+xml", "f", 10),
            ],
            html_body: vec![part(Some("<sig@x>"), "IMAGE/GIF", "e", 10)],
            ..email
        };
        let blobs: Vec<_> = inline_image_parts(&email).iter().map(|p| p.blob_id.clone().unwrap()).collect();
        assert_eq!(blobs, ["a", "e"]);
    }

    #[test]
    fn newsletter_layout_reads_as_blocks() {
        let html = include_str!("../tests/fixtures/parcel-notice.html");
        let safe = sanitize(html, RemoteImages::Block);
        assert_eq!(safe.blocked_images, 3);
        assert_eq!(safe.html.matches("<table").count(), 1, "only the data table stays: {}", safe.html);
        assert!(safe.html.contains("<p>Wir haben sie am vereinbarten Ablageort hinterlegt.</p>"));
        assert!(safe.html.contains("<th>Datum</th>"));
        assert!(!safe.html.contains("<td><p>"));
    }

    #[test]
    fn html_becomes_readable_text() {
        let html = "<html><head><style>p{color:red}</style><script>alert(1)</script></head>\
            <body><h1>Hello</h1><p>One &amp; <b>two</b></p><div>3&nbsp;&lt;4</div><ul><li>a</li><li>b</li></ul></body></html>";
        assert_eq!(to_text(html), "Hello\nOne & two\n3 <4\na\nb");
    }

    /// Runs with the memory the main thread has on Windows for its calls.
    fn on_a_small_stack(test: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new().stack_size(1024 * 1024).spawn(test).unwrap().join().unwrap();
    }

    #[test]
    fn deeply_nested_messages_stay_readable() {
        on_a_small_stack(|| {
            for tag in ["div", "b", "span", "blockquote", "table><tr><td"] {
                let end = tag.rsplit('<').next().unwrap();
                let html = format!("<{}>Your code: 482913</{end}><p>after</p>", vec![tag; 20_000].join("><"));
                let safe = sanitize(&html, RemoteImages::Block).html;
                assert!(safe.contains("482913") && safe.contains("after"), "{tag}");
                let code = codes::mark(&safe, "", "").map(|marked| marked.code);
                assert_eq!(code.as_deref(), Some("482913"), "{tag}");
                assert!(to_text(&html).contains("482913"), "{tag}");
                assert!(crate::richtext::html_to_text(&html).contains("482913"), "{tag}");
            }
        });
    }

    #[test]
    fn browser_pages_keep_styles_and_forbid_scripts() {
        let html = r#"<html><head><style>p{color:red}</style></head><body><p style="margin:0">Hi</p>
            <img src="cid:Logo@Example"><img src="https://tracker.example/x.gif"></body></html>"#;
        let inline: InlineImages =
            Arc::new(HashMap::from([("logo@example".to_owned(), data_url("image/png", b"PNG"))]));
        let page = browser_page(html, "Grüße & <Hallo>", RemoteImages::Block, &inline);
        assert!(page.starts_with("<meta charset=\"utf-8\">"));
        assert!(page.contains("<title>Grüße &amp; &lt;Hallo&gt;</title>"));
        assert!(page.contains("script-src 'none'"));
        assert!(page.contains("img-src data:;"), "remote images stay blocked: {page}");
        assert!(page.contains("<style>p{color:red}</style>"));
        assert!(page.contains(r#"style="margin:0""#));
        assert!(page.contains(r#"src="data:image/png;base64,UE5H""#));
        assert!(page.contains("https://tracker.example/x.gif"), "the policy blocks it, the markup stays");

        let allowed = browser_page(html, "x", RemoteImages::Allow, &InlineImages::default());
        assert!(allowed.contains("img-src data: http: https:;"));
        assert!(allowed.contains("cid:Logo@Example"), "unknown cids stay");
    }

    #[test]
    fn reads_phone_numbers() {
        assert_eq!(phone_number("tel:+49%2030%20123;ext=4").as_deref(), Some("+49 30 123"));
        assert_eq!(phone_number("TEL:030-123").as_deref(), Some("030-123"));
        assert_eq!(phone_number("https://a.example/tel:1"), None);
    }
}
