//! Makes HTML emails safe to display.
//!
//! Kastell renders HTML natively with GPUI, so no script can ever run. On top
//! of that, every message goes through an allow-list sanitiser (ammonia):
//! scripts, styles, forms, frames and event handlers are removed, and
//! remote images are blocked by default so senders cannot track when a
//! message is opened.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use base64::Engine as _;

use crate::model::{BodyPart, Email};

pub mod images;
mod layout;

/// Whether images from the internet may load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteImages {
    Block,
    Allow,
}

/// Sanitised HTML and how many remote images were removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafeHtml {
    pub html: String,
    pub blocked_images: usize,
}

/// True for URLs that load something from the network.
pub fn is_remote(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("//")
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

/// The parts of an email that HTML can show as embedded images.
pub fn inline_image_parts(email: &Email) -> Vec<&BodyPart> {
    let mut parts: Vec<&BodyPart> = email
        .attachments
        .iter()
        .chain(&email.html_body)
        .filter(|part| part.cid.as_deref().is_some_and(|cid| !content_id(cid).is_empty()))
        .filter(|part| part.blob_id.is_some() && part.size <= MAX_INLINE_IMAGE)
        // SVG can point at other files; it is shown as an attachment only.
        .filter(|part| {
            let media_type = part.media_type.to_ascii_lowercase();
            media_type.starts_with("image/") && !media_type.starts_with("image/svg")
        })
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

pub fn sanitize(html: &str, remote_images: RemoteImages) -> SafeHtml {
    sanitize_with(html, remote_images, &InlineImages::default())
}

/// Like [`sanitize`], and shows the embedded images it knows.
pub fn sanitize_with(html: &str, remote_images: RemoteImages, inline: &InlineImages) -> SafeHtml {
    let inline = inline.clone();
    let blocked = Arc::new(AtomicUsize::new(0));
    let counter = blocked.clone();
    let mut builder = ammonia::Builder::default();
    builder
        .add_url_schemes(["cid", "data"])
        .link_rel(Some("noopener noreferrer"))
        .add_tag_attributes("img", ["src", "alt", "width", "height", "title"])
        .attribute_filter(move |element, attribute, value| {
            if element == "img" && attribute == "src" {
                if remote_images == RemoteImages::Block && is_remote(value) {
                    counter.fetch_add(1, Ordering::Relaxed);
                    return None;
                }
                let lower = value.trim().to_ascii_lowercase();
                if lower.starts_with("cid:")
                    && let Some(url) = inline.get(&content_id(value))
                {
                    return Some(url.clone().into());
                }
                if lower.starts_with("data:") && !lower.starts_with("data:image/") {
                    return None;
                }
            }
            Some(value.into())
        });
    let html = layout::flatten(&builder.clean(html).to_string());
    SafeHtml { html, blocked_images: blocked.load(Ordering::Relaxed) }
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
    let stripped = ammonia::Builder::empty().clean(&marked).to_string();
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
/// layout and styles kept, unlike [`sanitize`]. Embedded (`cid:`) images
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
        replace_cids(html, inline)
    )
}

/// Swaps the `cid:` URLs whose image is known for its `data:` URL.
fn replace_cids(html: &str, inline: &InlineImages) -> String {
    if inline.is_empty() {
        return html.to_owned();
    }
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut rest = 0;
    let mut from = 0;
    while let Some(found) = lower[from..].find("cid:") {
        let start = from + found;
        let end = html[start..]
            .find(|c: char| c == '"' || c == '\'' || c == ')' || c == '>' || c.is_whitespace())
            .map_or(html.len(), |e| start + e);
        if let Some(url) = inline.get(&content_id(&html[start..end])) {
            out.push_str(&html[rest..start]);
            out.push_str(url);
            rest = end;
        }
        from = end.max(start + 4);
    }
    out.push_str(&html[rest..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn recognises_remote_urls() {
        assert!(is_remote(" https://a"));
        assert!(is_remote("//a"));
        assert!(!is_remote("cid:x"));
        assert!(!is_remote("data:image/png;base64,"));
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
}
