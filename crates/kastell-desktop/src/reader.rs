//! Prepares a conversation for display, without any UI.

use std::collections::HashMap;
use std::sync::Arc;

use kastell_core::crypto::SignatureStatus;
use kastell_core::crypto::pgp_mime::Opened;
use kastell_core::html::codes;
use kastell_core::html::{InlineImages, RemoteImages, SafeHtml, sanitize_styled, text_to_html};
use kastell_core::model::{BodyPart, BodyValue, Email, Event, Invitation, Method, Reply};

/// The body of one message, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Sanitised HTML.
    Html(Arc<SafeHtml>),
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
    /// Makes the one-time code of the message, if it has one, a link that
    /// copies it. `color` (such as `#2563eb`) is that of the icon beside it.
    pub fn mark_code(&mut self, subject: &str, color: &str) {
        let Body::Html(html) = &mut self.body else { return };
        if let Some(marked) = codes::mark(&html.html, subject, &copy_icon(color)) {
            Arc::make_mut(html).html = marked.html;
        }
    }

    pub fn blocked_images(&self) -> usize {
        match &self.body {
            Body::Html(html) => html.blocked_images,
            Body::Preview(_) => 0,
        }
    }

    /// The remote images that may load.
    pub fn remote_images(&self) -> &[url::Url] {
        match &self.body {
            Body::Html(html) => &html.remote_images,
            Body::Preview(_) => &[],
        }
    }
}

/// The copy icon as an image that flows with the text. The room on its left
/// is part of the picture, so that no space ends up in copied text.
fn copy_icon(color: &str) -> String {
    let svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"20\" height=\"16\" viewBox=\"-6 0 30 24\" fill=\"none\" \
         stroke=\"{color}\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">\
         <rect width=\"14\" height=\"14\" x=\"8\" y=\"8\" rx=\"2\" ry=\"2\"/>\
         <path d=\"M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2\"/></svg>"
    );
    let source = kastell_core::html::data_url("image/svg+xml", svg.as_bytes());
    format!("<img src=\"{source}\" width=\"20\" height=\"16\" align=\"middle\">")
}

/// The one-time code a message was sent for.
pub fn security_code(email: &Email) -> Option<String> {
    let Body::Html(html) = message_view(email, RemoteImages::Block).body else { return None };
    let subject = email.subject.as_deref().unwrap_or_default();
    codes::mark(&html.html, subject, "").map(|marked| marked.code)
}

/// Whether the images of a message may load when the user wants to see
/// images. Those of a decrypted message never do: someone who changed the
/// message on its way could make their addresses carry off its text.
pub fn remote_images_of(email: &Email, wanted: RemoteImages) -> RemoteImages {
    if email.has_keyword(DECRYPTED) { RemoteImages::Block } else { wanted }
}

pub fn message_view(email: &Email, remote_images: RemoteImages) -> MessageView {
    message_view_with(email, remote_images, &InlineImages::default())
}

/// Like [`message_view`], with the embedded images loaded so far.
pub fn message_view_with(email: &Email, remote_images: RemoteImages, inline: &InlineImages) -> MessageView {
    let remote_images = remote_images_of(email, remote_images);
    let body = match Content::of(email) {
        Content::Html(html) => Body::Html(Arc::new(sanitize_styled(&html, remote_images, inline))),
        Content::Text(text) => Body::Html(Arc::new(SafeHtml { html: text_to_html(&text), ..SafeHtml::default() })),
        Content::Preview(preview) => Body::Preview(preview),
    };
    with_body(email, body)
}

/// What a message has to show.
#[derive(Debug, PartialEq, Eq)]
enum Content {
    Html(String),
    Text(String),
    Preview(String),
}

impl Content {
    fn of(email: &Email) -> Self {
        match (email.html(), email.text()) {
            (Some(html), _) => Self::Html(html),
            (None, Some(text)) => Self::Text(text),
            (None, None) => Self::Preview(email.preview.clone()),
        }
    }
}

/// The messages of the open conversation as they were drawn last. Preparing
/// a long newsletter takes longer than there is for a frame, so that happens
/// only again when something about it is different.
#[derive(Debug, Default)]
pub struct Prepared(HashMap<String, (Source, Body)>);

/// All that the body of a message is made from.
#[derive(Debug)]
struct Source {
    content: Content,
    subject: Option<String>,
    remote_images: RemoteImages,
    inline: InlineImages,
    icon_color: String,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
            && self.subject == other.subject
            && self.remote_images == other.remote_images
            && Arc::ptr_eq(&self.inline, &other.inline)
            && self.icon_color == other.icon_color
    }
}

impl Prepared {
    /// Like [`message_view_with`], with the one-time code marked (see
    /// [`MessageView::mark_code`]).
    pub fn view(
        &mut self,
        email: &Email,
        remote_images: RemoteImages,
        inline: &InlineImages,
        icon_color: &str,
    ) -> MessageView {
        let source = Source {
            content: Content::of(email),
            subject: email.subject.clone(),
            remote_images: remote_images_of(email, remote_images),
            inline: inline.clone(),
            icon_color: icon_color.to_owned(),
        };
        if let Some((known, body)) = self.0.get(&email.id)
            && *known == source
        {
            return with_body(email, body.clone());
        }
        let mut view = message_view_with(email, remote_images, inline);
        view.mark_code(email.subject.as_deref().unwrap_or_default(), icon_color);
        self.0.insert(email.id.clone(), (source, view.body.clone()));
        view
    }

    /// Forgets the messages that are no longer shown.
    pub fn keep_only(&mut self, shown: &[MessageView]) {
        self.0.retain(|id, _| shown.iter().any(|view| view.id == *id));
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

fn with_body(email: &Email, body: Body) -> MessageView {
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
                name: crate::incoming::without_hidden(a.name.as_deref().unwrap_or(&a.media_type)),
                media_type: a.media_type.clone(),
                size: a.size,
            })
            .collect(),
    }
}

pub use kastell_core::model::keyword::{DECRYPTED, SMIME};

/// The email as the reader shows it once a signed or encrypted message has
/// been opened: the protected subject, the decrypted bodies and the real
/// attachments (which carry no blob id; their bytes stay in memory).
pub fn with_opened(email: &Email, opened: &Opened) -> Email {
    let mut shown = email.clone();
    if let Some(subject) = &opened.subject {
        shown.subject = Some(subject.clone());
    }
    shown.body_values.clear();
    shown.text_body.clear();
    shown.html_body.clear();
    let part = |id: &str, media_type: &str| BodyPart {
        part_id: Some(id.into()),
        blob_id: None,
        size: 0,
        name: None,
        media_type: media_type.into(),
        charset: None,
        disposition: None,
        cid: None,
    };
    let value = |text: &str| BodyValue { value: text.to_owned(), is_truncated: false, is_encoding_problem: false };
    if let Some(text) = &opened.text {
        shown.body_values.insert("kastell-text".into(), value(text));
        shown.text_body.push(part("kastell-text", "text/plain"));
    }
    if let Some(html) = &opened.html {
        shown.body_values.insert("kastell-html".into(), value(html));
        shown.html_body.push(part("kastell-html", "text/html"));
    }
    shown.attachments = opened
        .attachments
        .iter()
        .map(|attachment| BodyPart {
            part_id: None,
            name: Some(attachment.name.clone()),
            size: attachment.data.len() as u64,
            disposition: Some("attachment".into()),
            cid: attachment.cid.clone(),
            ..part("", &attachment.media_type)
        })
        .collect();
    shown.has_attachment = !shown.attachments.is_empty();
    if let Some(text) = &opened.text {
        shown.preview = text.chars().take(256).collect();
    }
    if opened.encrypted {
        shown.keywords.insert(DECRYPTED.into(), true);
    }
    if opened.smime {
        shown.keywords.insert(SMIME.into(), true);
    }
    shown
}

/// The Fluent key and arguments that describe how a message is protected.
pub fn protection_text(opened: &Opened) -> (&'static str, String) {
    let detail = match &opened.signature {
        SignatureStatus::Valid { emails, fingerprint }
        | SignatureStatus::Unverified { emails, fingerprint }
        | SignatureStatus::ChangedKey { emails, fingerprint }
        | SignatureStatus::RevokedKey { emails, fingerprint }
        | SignatureStatus::Untrusted { emails, fingerprint } => {
            emails.first().cloned().unwrap_or_else(|| format_fingerprint(fingerprint))
        }
        SignatureStatus::OtherSigner { emails, fingerprint } if emails.is_empty() => format_fingerprint(fingerprint),
        SignatureStatus::OtherSigner { emails, .. } => emails.join(", "),
        SignatureStatus::UnknownKey { issuer } => issuer.as_deref().map(format_fingerprint).unwrap_or_default(),
        SignatureStatus::Unsigned | SignatureStatus::Bad => String::new(),
    };
    let key = match (&opened.signature, opened.encrypted) {
        (SignatureStatus::Valid { .. }, true) => "crypto-encrypted-signed",
        (SignatureStatus::Valid { .. }, false) => "crypto-signed",
        (SignatureStatus::Unverified { .. }, true) => "crypto-encrypted-unverified-signer",
        (SignatureStatus::Unverified { .. }, false) => "crypto-unverified-signer",
        (SignatureStatus::ChangedKey { .. }, true) => "crypto-encrypted-changed-key",
        (SignatureStatus::ChangedKey { .. }, false) => "crypto-changed-key",
        (SignatureStatus::RevokedKey { .. }, true) => "crypto-encrypted-revoked-key",
        (SignatureStatus::RevokedKey { .. }, false) => "crypto-revoked-key",
        (SignatureStatus::OtherSigner { .. }, true) => "crypto-encrypted-other-signer",
        (SignatureStatus::OtherSigner { .. }, false) => "crypto-other-signer",
        (SignatureStatus::Untrusted { .. }, true) => "crypto-encrypted-untrusted-signer",
        (SignatureStatus::Untrusted { .. }, false) => "crypto-untrusted-signer",
        (SignatureStatus::UnknownKey { .. }, true) => "crypto-encrypted-unknown-signer",
        (SignatureStatus::UnknownKey { .. }, false) => "crypto-unknown-signer",
        (SignatureStatus::Bad, _) => "crypto-bad-signature",
        (SignatureStatus::Unsigned, true) => "crypto-encrypted",
        (SignatureStatus::Unsigned, false) => "crypto-unsigned",
    };
    (key, detail)
}

/// A fingerprint in groups of four, as people compare them.
pub fn format_fingerprint(fingerprint: &str) -> String {
    fingerprint.as_bytes().chunks(4).map(|chunk| String::from_utf8_lossy(chunk)).collect::<Vec<_>>().join(" ")
}

/// The subject of a conversation: that of its first message.
pub fn thread_subject(emails: &[Email]) -> String {
    emails.first().and_then(|e| e.subject.clone()).unwrap_or_default()
}

/// When a meeting takes place, in the user's time zone: "21.12.2026,
/// 10:00–11:00", or only the day(s) for all-day events.
pub fn meeting_time(event: &Event, language: &str, local: &jiff::tz::TimeZone) -> String {
    let Some(start) = event.local_start() else { return String::new() };
    let date = |d: jiff::civil::Date| crate::format::format_date(d, language);
    if event.is_all_day() {
        let last =
            start.date().checked_add(event.duration()).ok().and_then(|d| d.yesterday().ok()).unwrap_or(start.date());
        return if last > start.date() {
            format!("{} – {}", date(start.date()), date(last))
        } else {
            date(start.date())
        };
    }
    let Ok(start) = start.to_zoned_datetime(event.time_zone(local)) else { return String::new() };
    let start = start.with_time_zone(local.clone());
    let end = start.checked_add(event.duration()).unwrap_or_else(|_| start.clone());
    let time = |z: &jiff::ZonedDateTime| z.strftime("%H:%M").to_string();
    if end.date() == start.date() {
        format!("{}, {}–{}", date(start.date()), time(&start), time(&end))
    } else {
        format!("{}, {} – {}, {}", date(start.date()), time(&start), date(end.date()), time(&end))
    }
}

/// The message key that says where an invitation stands.
pub fn invitation_status_key(invitation: &Invitation) -> &'static str {
    match (invitation.method, invitation.reply()) {
        (Method::Cancel, _) => "invitation-cancelled",
        (Method::Other, _) => "invitation-update",
        (Method::Request, _) if !invitation.invites_me() => "invitation-not-for-me",
        (Method::Request, Some(Reply::Accepted)) => "invitation-accepted",
        (Method::Request, Some(Reply::Tentative)) => "invitation-tentative",
        (Method::Request, Some(Reply::Declined)) => "invitation-declined",
        (Method::Request, None) => "invitation-open",
    }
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
    fn marks_the_code_of_a_message() {
        let e = email(serde_json::json!({
            "id": "1", "subject": "Anmeldung",
            "textBody": [{"partId": "t", "type": "text/plain"}],
            "bodyValues": {"t": {"value": "Dein Sicherheitscode: 482 913"}}
        }));
        assert_eq!(security_code(&e).as_deref(), Some("482913"));
        let mut view = message_view(&e, RemoteImages::Block);
        view.mark_code("Anmeldung", "#2563eb");
        let Body::Html(html) = view.body else { panic!() };
        assert!(
            html.html.contains("<a href=\"kastell-copy:482913\">482 913<img src=\"data:image/svg"),
            "{}",
            html.html
        );
        assert_eq!(security_code(&email(serde_json::json!({"id": "1", "preview": "Code: 482913"}))), None);
    }

    #[test]
    fn a_message_is_prepared_again_only_when_something_changed() {
        let html = |body: &str| {
            email(serde_json::json!({
                "id": "1", "subject": "Anmeldung", "htmlBody": [{"partId": "h", "type": "text/html"}],
                "bodyValues": {"h": {"value": body}}
            }))
        };
        let mut message = html("<p>Dein Sicherheitscode: 482 913</p><img src='https://t.example/p.gif'>");
        let (block, allow) = (RemoteImages::Block, RemoteImages::Allow);
        let mut inline = InlineImages::default();
        let mut prepared = Prepared::default();
        let mut body = |email: &Email, images, inline: &InlineImages, color: &str| {
            let view = prepared.view(email, images, inline, color);
            let mut fresh = message_view_with(email, images, inline);
            fresh.mark_code("Anmeldung", color);
            assert_eq!(view, fresh);
            let Body::Html(html) = view.body else { panic!() };
            html
        };
        let first = body(&message, block, &inline, "#2563eb");
        message.keywords.insert("$seen".into(), true);
        assert!(Arc::ptr_eq(&first, &body(&message, block, &inline, "#2563eb")), "nothing to do again");

        let mut last = first;
        let mut changed = |next: Arc<SafeHtml>, what: &str| {
            assert!(!Arc::ptr_eq(&last, &next), "{what}");
            last = next;
        };
        changed(body(&message, allow, &inline, "#2563eb"), "images are loaded");
        changed(body(&message, allow, &inline, "#ffffff"), "another theme");
        Arc::make_mut(&mut inline).insert("logo".into(), "data:image/png;base64,AA".into());
        changed(body(&message, allow, &inline, "#ffffff"), "an embedded image arrived");
        changed(body(&html("<p>Neu</p>"), allow, &inline, "#ffffff"), "another text");
        message.keywords.insert(DECRYPTED.into(), true);
        changed(body(&message, allow, &inline, "#ffffff"), "decrypted: images stay blocked");
    }

    fn opened(encrypted: bool, signature: SignatureStatus) -> Opened {
        Opened {
            encrypted,
            signature,
            subject: Some("Geheim".into()),
            text: Some("Klartext".into()),
            html: None,
            attachments: vec![kastell_core::crypto::pgp_mime::Attachment {
                name: "a.txt".into(),
                cid: None,
                media_type: "text/plain".into(),
                data: b"abc".to_vec(),
            }],
            certificates: Vec::new(),
            smime: false,
        }
    }

    #[test]
    fn shows_opened_messages() {
        let e = email(serde_json::json!({
            "id": "1", "subject": "...", "blobId": "b",
            "attachments": [{"blobId": "x", "type": "application/pgp-encrypted"},
                            {"blobId": "y", "type": "application/octet-stream", "name": "encrypted.asc"}]
        }));
        let shown = with_opened(&e, &opened(true, SignatureStatus::Unsigned));
        assert_eq!(shown.subject.as_deref(), Some("Geheim"));
        assert_eq!(shown.text().as_deref(), Some("Klartext"));
        assert!(shown.has_keyword(DECRYPTED));
        assert_eq!(shown.attachments.len(), 1);
        assert_eq!(shown.attachments[0].name.as_deref(), Some("a.txt"));
        assert_eq!(shown.attachments[0].size, 3);
        assert!(shown.attachments[0].blob_id.is_none());
        assert_eq!(message_view(&shown, RemoteImages::Allow).remote_images(), []);
        let view = message_view(&shown, RemoteImages::Block);
        let Body::Html(html) = view.body else { panic!() };
        assert!(html.html.contains("Klartext"));

        let signed_only = with_opened(&e, &opened(false, SignatureStatus::Unsigned));
        assert!(!signed_only.has_keyword(DECRYPTED));
    }

    #[test]
    fn describes_the_protection() {
        let valid = SignatureStatus::Valid { fingerprint: "ABCD1234".into(), emails: vec!["a@example.org".into()] };
        assert_eq!(protection_text(&opened(true, valid.clone())), ("crypto-encrypted-signed", "a@example.org".into()));
        assert_eq!(protection_text(&opened(false, valid)).0, "crypto-signed");
        let untrusted = SignatureStatus::Untrusted { fingerprint: "ABCD".into(), emails: vec!["b@example.org".into()] };
        assert_eq!(
            protection_text(&opened(false, untrusted.clone())),
            ("crypto-untrusted-signer", "b@example.org".into())
        );
        assert_eq!(protection_text(&opened(true, untrusted)).0, "crypto-encrypted-untrusted-signer");
        let (fingerprint, emails) = ("ABCD".to_owned(), vec!["b@example.org".to_owned(), "c@example.org".to_owned()]);
        let unverified = SignatureStatus::Unverified { fingerprint: fingerprint.clone(), emails: emails.clone() };
        assert_eq!(protection_text(&opened(false, unverified)), ("crypto-unverified-signer", "b@example.org".into()));
        let changed = SignatureStatus::ChangedKey { fingerprint: fingerprint.clone(), emails: emails.clone() };
        assert_eq!(protection_text(&opened(true, changed)).0, "crypto-encrypted-changed-key");
        let revoked = SignatureStatus::RevokedKey { fingerprint: fingerprint.clone(), emails: emails.clone() };
        assert_eq!(protection_text(&opened(false, revoked)), ("crypto-revoked-key", "b@example.org".into()));
        let other = SignatureStatus::OtherSigner { fingerprint, emails };
        assert_eq!(
            protection_text(&opened(false, other)),
            ("crypto-other-signer", "b@example.org, c@example.org".into())
        );
        let unknown = SignatureStatus::UnknownKey { issuer: Some("ABCD1234EF".into()) };
        assert_eq!(protection_text(&opened(false, unknown)), ("crypto-unknown-signer", "ABCD 1234 EF".into()));
        assert_eq!(protection_text(&opened(true, SignatureStatus::Bad)).0, "crypto-bad-signature");
        assert_eq!(protection_text(&opened(true, SignatureStatus::Unsigned)).0, "crypto-encrypted");
    }

    #[test]
    fn falls_back_to_preview() {
        let e = email(serde_json::json!({"id": "1", "preview": "Vorschau"}));
        assert_eq!(message_view(&e, RemoteImages::Block).body, Body::Preview("Vorschau".into()));
    }

    fn event(value: serde_json::Value) -> Event {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn meeting_times_are_shown_in_the_local_zone() {
        let berlin = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
        let meeting = event(serde_json::json!({
            "id": "", "start": "2026-12-21T10:00:00", "timeZone": "America/New_York", "duration": "PT1H30M"
        }));
        assert_eq!(meeting_time(&meeting, "de", &berlin), "21.12.2026, 16:00–17:30");
        let late = event(serde_json::json!({"id": "", "start": "2026-12-21T23:00:00", "duration": "PT2H"}));
        assert_eq!(meeting_time(&late, "en", &berlin), "2026-12-21, 23:00 – 2026-12-22, 01:00");
        let days = event(serde_json::json!({
            "id": "", "start": "2026-12-24T00:00:00", "showWithoutTime": true, "duration": "P3D"
        }));
        assert_eq!(meeting_time(&days, "de", &berlin), "24.12.2026 – 26.12.2026");
        let day = event(serde_json::json!({"id": "", "start": "2026-12-24T00:00:00", "showWithoutTime": true}));
        assert_eq!(meeting_time(&day, "de", &berlin), "24.12.2026");
    }

    #[test]
    fn invitation_status_follows_method_and_answer() {
        let request = |status: &str, method| Invitation {
            method,
            event: event(serde_json::json!({
                "id": "",
                "participants": {"m": {"calendarAddress": "mailto:me@example.org", "participationStatus": status}}
            })),
            existing: None,
            addresses: vec!["mailto:me@example.org".into()],
        };
        assert_eq!(invitation_status_key(&request("needs-action", Method::Request)), "invitation-open");
        assert_eq!(invitation_status_key(&request("accepted", Method::Request)), "invitation-accepted");
        assert_eq!(invitation_status_key(&request("tentative", Method::Request)), "invitation-tentative");
        assert_eq!(invitation_status_key(&request("declined", Method::Request)), "invitation-declined");
        assert_eq!(invitation_status_key(&request("accepted", Method::Cancel)), "invitation-cancelled");
        let mut other = request("accepted", Method::Request);
        other.addresses = vec!["mailto:someone@example.org".into()];
        assert_eq!(invitation_status_key(&other), "invitation-not-for-me");
    }
}
