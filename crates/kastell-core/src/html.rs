//! Makes HTML emails safe to display.
//!
//! Kastell renders HTML natively with GPUI, so no script can ever run. On top
//! of that, every message goes through an allow-list sanitiser (ammonia):
//! scripts, styles, forms, frames and event handlers are removed, and
//! remote images are blocked by default so senders cannot track when a
//! message is opened.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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

pub fn sanitize(html: &str, remote_images: RemoteImages) -> SafeHtml {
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
                if lower.starts_with("data:") && !lower.starts_with("data:image/") {
                    return None;
                }
            }
            Some(value.into())
        });
    let html = builder.clean(html).to_string();
    SafeHtml { html, blocked_images: blocked.load(Ordering::Relaxed) }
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
}
