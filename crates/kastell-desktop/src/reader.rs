//! Prepares a conversation for display. Pure functions, no UI.

use kastell_core::html::{RemoteImages, SafeHtml, sanitize, text_to_html};
use kastell_core::jmap::Email;

/// The body of one message, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Sanitised HTML.
    Html(SafeHtml),
    /// Neither HTML nor text: show the preview.
    Preview(String),
}

/// An attachment as the reader lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentView {
    pub name: String,
    pub media_type: String,
    /// In bytes; 0 if the server did not say.
    pub size: u64,
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageView {
    pub id: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub received_at: String,
    pub body: Body,
    pub attachments: Vec<AttachmentView>,
}

impl MessageView {
    pub fn blocked_images(&self) -> usize {
        match &self.body {
            Body::Html(html) => html.blocked_images,
            Body::Preview(_) => 0,
        }
    }
}

pub fn message_view(email: &Email, remote_images: RemoteImages) -> MessageView {
    let body = match (email.html(), email.text()) {
        (Some(html), _) => Body::Html(sanitize(&html, remote_images)),
        (None, Some(text)) => Body::Html(SafeHtml { html: text_to_html(&text), blocked_images: 0 }),
        (None, None) => Body::Preview(email.preview.clone()),
    };
    MessageView {
        id: email.id.clone(),
        from: crate::format::address_list(email.from.as_ref()),
        to: crate::format::address_list(email.to.as_ref()),
        cc: crate::format::address_list(email.cc.as_ref()),
        received_at: email.received_at.clone(),
        body,
        attachments: email
            .attachments
            .iter()
            .map(|a| AttachmentView {
                name: a.name.clone().unwrap_or_else(|| a.media_type.clone()),
                media_type: a.media_type.clone(),
                size: a.size,
            })
            .collect(),
    }
}

/// The subject of a conversation: that of its first message.
pub fn thread_subject(emails: &[Email]) -> String {
    emails.first().and_then(|e| e.subject.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(value: serde_json::Value) -> Email {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn html_messages_are_sanitised_and_images_blocked() {
        let e = email(serde_json::json!({
            "id": "1", "subject": "Newsletter",
            "from": [{"name": "Shop", "email": "news@shop.example"}],
            "htmlBody": [{"partId": "h", "type": "text/html"}],
            "bodyValues": {"h": {"value": "<p>Angebot</p><img src='https://t.example/p.gif'><script>x()</script>"}},
            "attachments": [{"name": "rechnung.pdf", "type": "application/pdf", "size": 4404019}]
        }));
        let view = message_view(&e, RemoteImages::Block);
        assert_eq!(view.blocked_images(), 1);
        let Body::Html(html) = &view.body else { panic!() };
        assert!(html.html.contains("Angebot"));
        assert!(!html.html.contains("script"));
        assert_eq!(view.from, "Shop <news@shop.example>");
        assert_eq!(
            view.attachments,
            [AttachmentView { name: "rechnung.pdf".into(), media_type: "application/pdf".into(), size: 4_404_019 }]
        );
        assert_eq!(message_view(&e, RemoteImages::Allow).blocked_images(), 0);
        assert_eq!(thread_subject(&[e]), "Newsletter");
    }

    #[test]
    fn text_messages_are_escaped() {
        let e = email(serde_json::json!({
            "id": "1",
            "textBody": [{"partId": "t", "type": "text/plain"}],
            "bodyValues": {"t": {"value": "<b>kein HTML</b>"}}
        }));
        let Body::Html(html) = message_view(&e, RemoteImages::Block).body else { panic!() };
        assert!(html.html.contains("&lt;b&gt;"));
    }

    #[test]
    fn falls_back_to_preview() {
        let e = email(serde_json::json!({"id": "1", "preview": "Vorschau"}));
        assert_eq!(message_view(&e, RemoteImages::Block).body, Body::Preview("Vorschau".into()));
    }
}
