//! Read receipts (message disposition notifications, RFC 8098): what a
//! message asks for, and the answer to it. Pure functions, no network.

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as BuilderAddress;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::raw::Raw;
use mail_builder::mime::MimePart;
use serde::{Deserialize, Serialize};

use crate::account::EmailAddress;
use crate::model::{Address, Email};
use crate::{Error, Result};

/// A request for a receipt to more addresses than this is ignored: it would
/// only make Kastell send mail to people the user does not know.
const MAX_ADDRESSES: usize = 5;

/// What Kastell does when a message asks for a read receipt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptPolicy {
    /// Sends it, but still asks where the sender may not be who gets it.
    Send,
    #[default]
    Ask,
    Never,
}

impl ReceiptPolicy {
    pub const ALL: [Self; 3] = [Self::Send, Self::Ask, Self::Never];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Ask => "ask",
            Self::Never => "never",
        }
    }
}

/// The receipt a message asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptRequest {
    /// Who gets it.
    pub to: Vec<Address>,
    /// Whether to send it without asking the user.
    pub automatic: bool,
}

/// The texts of a receipt, in the user's language.
#[derive(Debug, Clone)]
pub struct ReceiptTexts {
    pub subject: String,
    pub body: String,
}

/// How the user answers a request.
#[derive(Debug, Clone)]
pub enum ReceiptAnswer {
    Send(ReceiptTexts),
    Decline,
}

/// Who gets the receipt that `email` asks for; empty if it asks for none
/// that Kastell would send.
pub fn requested_by(email: &Email) -> Vec<Address> {
    // Reports are never answered with reports, or two programs could go on
    // for ever.
    let is_report = email.attachments.iter().any(|part| {
        let media_type = part.media_type.to_ascii_lowercase();
        matches!(media_type.as_str(), "message/disposition-notification" | "message/delivery-status")
    });
    if is_report {
        return Vec::new();
    }
    let mut to: Vec<Address> = Vec::new();
    for address in email.receipt_to.iter().flatten() {
        let Ok(parsed) = EmailAddress::parse(&address.email) else { continue };
        if !to.iter().any(|known| known.email.eq_ignore_ascii_case(&address.email)) {
            to.push(Address { name: address.name.clone(), email: parsed.to_string() });
        }
    }
    if to.len() > MAX_ADDRESSES { Vec::new() } else { to }
}

/// Whether a receipt to `to` may go out without asking (RFC 8098, 2.1): only
/// to one address, and only if that is where the message came from.
/// Otherwise anyone could have receipts sent to someone else.
pub fn may_be_automatic(email: &Email, to: &[Address]) -> bool {
    let came_from = email.return_path.as_deref().map(|path| path.trim().trim_start_matches('<').trim_end_matches('>'));
    matches!((to, came_from), ([only], Some(path)) if only.email.eq_ignore_ascii_case(path.trim()))
}

/// Ids as they may stand in a header. They come from the sender.
fn harmless_ids(ids: Option<&Vec<String>>) -> Vec<&str> {
    let harmless = |id: &&str| !id.is_empty() && !id.contains(|c: char| c.is_control() || " <>".contains(c));
    ids.into_iter()
        .flatten()
        .map(|id| id.trim().trim_start_matches('<').trim_end_matches('>'))
        .filter(harmless)
        .collect()
}

/// The receipt for `email` as a whole message. `from` is the address the
/// message reached the user at.
pub fn build(email: &Email, request: &ReceiptRequest, from: &Address, texts: &ReceiptTexts) -> Result<Vec<u8>> {
    let mailbox = |a: &Address| BuilderAddress::new_address(a.name.clone(), a.email.clone());
    let domain = from.email.rsplit_once('@').map_or("kastell.invalid", |(_, domain)| domain);
    let original = harmless_ids(email.message_id.as_ref());
    let mut references = harmless_ids(email.references.as_ref());
    references.extend(&original);

    let mode = if request.automatic { "MDN-sent-automatically" } else { "MDN-sent-manually" };
    // Written by hand: this part has a header syntax of its own.
    let mut report = String::from("Content-Type: message/disposition-notification\r\n\r\nReporting-UA: Kastell\r\n");
    report.push_str(&format!("Final-Recipient: rfc822;{}\r\n", EmailAddress::parse(&from.email)?));
    if let Some(id) = original.first() {
        report.push_str(&format!("Original-Message-ID: <{id}>\r\n"));
    }
    report.push_str(&format!("Disposition: manual-action/{mode}; displayed\r\n"));

    let mut message = MessageBuilder::new()
        .from(mailbox(from))
        .to(BuilderAddress::new_list(request.to.iter().map(mailbox).collect()))
        // It quotes the sender's subject.
        .subject(texts.subject.replace(char::is_control, " "))
        .message_id(format!("{}@{domain}", uuid::Uuid::new_v4()))
        // Keeps vacation replies and the like from answering.
        .header("Auto-Submitted", Raw::new("auto-replied"))
        .body(MimePart::new(
            ContentType::new("multipart/report").attribute("report-type", "disposition-notification"),
            vec![MimePart::new("text/plain", texts.body.as_str()), MimePart::raw(report.into_bytes())],
        ));
    if !original.is_empty() {
        message = message.in_reply_to(original);
    }
    if !references.is_empty() {
        message = message.references(references);
    }
    message.write_to_vec().map_err(Error::from)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn email(value: serde_json::Value) -> Email {
        let mut email = json!({
            "id": "1", "messageId": ["frage@example.org"], "references": ["anfang@example.org"],
            "header:Disposition-Notification-To:asAddresses": [{"name": "Bea", "email": "bea@example.org"}],
            "header:Return-Path:asRaw": " <Bea@example.org>"
        });
        email.as_object_mut().unwrap().extend(value.as_object().unwrap().clone());
        serde_json::from_value(email).unwrap()
    }

    fn automatic(email: &Email) -> bool {
        may_be_automatic(email, &requested_by(email))
    }

    #[test]
    fn only_a_receipt_to_the_sender_may_be_automatic() {
        assert!(automatic(&email(json!({}))));
        let to = |list: serde_json::Value| email(json!({"header:Disposition-Notification-To:asAddresses": list}));
        let other = to(json!([{"email": "opfer@example.net"}]));
        assert_eq!(requested_by(&other).len(), 1, "the user may still agree");
        assert!(!automatic(&other));
        assert!(!automatic(&to(json!([{"email": "bea@example.org"}, {"email": "opfer@example.net"}]))));
        assert!(automatic(&to(json!([{"email": "bea@example.org"}, {"email": "BEA@example.org"}]))), "the same twice");
        assert!(!automatic(&email(json!({"header:Return-Path:asRaw": null}))), "nobody knows where it came from");
        assert!(!automatic(&email(json!({"header:Return-Path:asRaw": "<>"}))));
    }

    #[test]
    fn some_requests_are_ignored() {
        let many: Vec<_> = (0..6).map(|i| json!({"email": format!("p{i}@example.org")})).collect();
        assert!(requested_by(&email(json!({"header:Disposition-Notification-To:asAddresses": many}))).is_empty());
        let broken = json!([{"email": "nobody"}, {"email": "a@b.c\r\nBcc: x@example.org"}]);
        assert!(requested_by(&email(json!({"header:Disposition-Notification-To:asAddresses": broken}))).is_empty());
        assert!(requested_by(&email(json!({"header:Disposition-Notification-To:asAddresses": null}))).is_empty());
        let report = json!({"attachments": [{"type": "message/disposition-notification"}]});
        assert!(requested_by(&email(report)).is_empty(), "a receipt is not answered with a receipt");
    }

    #[test]
    fn a_receipt_names_the_message_and_how_it_was_sent() {
        let from = Address { name: Some("Ada".into()), email: "ada@example.org".into() };
        let texts =
            ReceiptTexts { subject: "Gelesen: Grüße".into(), body: "Deine Nachricht wurde angezeigt.".into() };
        let build = |email: &Email, automatic: bool| {
            let request = ReceiptRequest { to: requested_by(email), automatic };
            String::from_utf8(super::build(email, &request, &from, &texts).unwrap()).unwrap()
        };
        let raw = build(&email(json!({})), false);
        assert!(raw.contains("multipart/report") && raw.contains("report-type=\"disposition-notification\""), "{raw}");
        assert!(raw.contains("Final-Recipient: rfc822;ada@example.org\r\n"), "{raw}");
        assert!(raw.contains("Original-Message-ID: <frage@example.org>\r\n"), "{raw}");
        assert!(raw.contains("Disposition: manual-action/MDN-sent-manually; displayed\r\n"), "{raw}");
        assert!(raw.contains("Auto-Submitted: auto-replied\r\n"), "{raw}");
        assert!(!raw.contains("Disposition-Notification-To"), "a receipt asks for none");
        let parsed = mail_parser::MessageParser::default().parse(raw.as_bytes()).unwrap();
        assert_eq!(parsed.subject(), Some("Gelesen: Grüße"));
        let references: Vec<&str> = parsed.references().unwrap().iter().collect();
        assert_eq!(references, ["anfang@example.org", "frage@example.org"]);

        assert!(build(&email(json!({})), true).contains("manual-action/MDN-sent-automatically; displayed"));
        // An id or a subject made to add headers of its own cannot.
        let texts = ReceiptTexts { subject: "Gelesen: a\r\nBcc: x@example.org".into(), body: String::new() };
        let request = ReceiptRequest { to: requested_by(&email(json!({}))), automatic: false };
        let raw = super::build(&email(json!({})), &request, &from, &texts).unwrap();
        let parsed = mail_parser::MessageParser::default().parse(&raw).unwrap();
        assert!(parsed.bcc().is_none() && parsed.subject().unwrap().ends_with("x@example.org"));
        let raw = build(&email(json!({"messageId": ["a@b>\r\nBcc: x@example.org"]})), false);
        assert!(!raw.contains("x@example.org") && !raw.contains("Original-Message-ID"), "{raw}");
    }
}
