//! Messages and conversations (RFC 8621, section 4).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A name and address as used in `From`, `To` and friends (RFC 8621, 4.1.2.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: String,
}

impl Address {
    /// The name if there is one, otherwise the address.
    pub fn display(&self) -> &str {
        match self.name.as_deref() {
            Some(name) if !name.trim().is_empty() => name,
            _ => &self.email,
        }
    }
}

/// Formats addresses as `Name <address>` separated by commas, the way they
/// are typed into an address field. A name with a comma or another special
/// character is quoted (`"Tews, Elena" <e@x.de>`) so the list reads back the
/// same.
pub fn format_addresses(addresses: &[Address]) -> String {
    addresses
        .iter()
        .map(|a| match a.name.as_deref().map(str::trim) {
            Some(name) if !name.is_empty() => format!("{} <{}>", quote_name(name), a.email),
            _ => a.email.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The name as is, or in quotes when it holds an RFC 5322 special.
fn quote_name(name: &str) -> String {
    if name.contains([',', ';', '<', '>', '"', '@', ':', '(', ')', '[', ']', '\\']) {
        format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        name.to_owned()
    }
}

/// A part of the MIME structure (RFC 8621, 4.1.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyPart {
    #[serde(default)]
    pub part_id: Option<String>,
    #[serde(default)]
    pub blob_id: Option<String>,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "type")]
    pub media_type: String,
    #[serde(default)]
    pub charset: Option<String>,
    #[serde(default)]
    pub disposition: Option<String>,
    #[serde(default)]
    pub cid: Option<String>,
}

/// The decoded text of a body part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BodyValue {
    pub value: String,
    #[serde(default)]
    pub is_truncated: bool,
    #[serde(default)]
    pub is_encoding_problem: bool,
}

/// Standard keywords (RFC 8621, 4.1.1).
pub mod keyword {
    pub const SEEN: &str = "$seen";
    pub const FLAGGED: &str = "$flagged";
    pub const ANSWERED: &str = "$answered";
    pub const DRAFT: &str = "$draft";
    pub const FORWARDED: &str = "$forwarded";
    /// The request for a read receipt was answered (RFC 3503), whether one
    /// was sent or the user did not want to.
    pub const RECEIPT_ANSWERED: &str = "$mdnsent";
    /// Spam, as the user judged it (RFC 9051 / IANA keyword registry).
    pub const JUNK: &str = "$junk";
    /// Not spam, as the user judged it.
    pub const NOT_JUNK: &str = "$notjunk";
    /// Pinned to the top of the message list (Kastell's own keyword).
    pub const PINNED: &str = "$pinned";
    /// Marks an email Kastell has decrypted. Only on this device; it never
    /// goes to the server.
    pub const DECRYPTED: &str = "$kastell-decrypted";
    /// Marks an email protected with S/MIME, so that answers use S/MIME too.
    /// Only on this device.
    pub const SMIME: &str = "$kastell-smime";
}

/// An email. Which fields are filled depends on the requested properties:
/// list entries carry only the summary, opened messages also the bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Email {
    pub id: String,
    #[serde(default)]
    pub blob_id: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub mailbox_ids: BTreeMap<String, bool>,
    #[serde(default)]
    pub keywords: BTreeMap<String, bool>,
    #[serde(default)]
    pub size: u64,
    /// RFC 3339 date-time, as sent by the server.
    #[serde(default)]
    pub received_at: String,
    #[serde(default)]
    pub sent_at: Option<String>,
    #[serde(default)]
    pub message_id: Option<Vec<String>>,
    #[serde(default)]
    pub in_reply_to: Option<Vec<String>>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
    #[serde(default)]
    pub from: Option<Vec<Address>>,
    #[serde(default)]
    pub to: Option<Vec<Address>>,
    #[serde(default)]
    pub cc: Option<Vec<Address>>,
    #[serde(default)]
    pub bcc: Option<Vec<Address>>,
    #[serde(default)]
    pub reply_to: Option<Vec<Address>>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub has_attachment: bool,
    #[serde(default)]
    pub text_body: Vec<BodyPart>,
    #[serde(default)]
    pub html_body: Vec<BodyPart>,
    #[serde(default)]
    pub attachments: Vec<BodyPart>,
    #[serde(default)]
    pub body_values: BTreeMap<String, BodyValue>,
    /// The Autocrypt header, fetched with the bodies.
    #[serde(default, rename = "header:Autocrypt:asText", skip_serializing_if = "Option::is_none")]
    pub autocrypt: Option<String>,
    /// Who wants a read receipt, fetched with the bodies.
    #[serde(
        default,
        rename = "header:Disposition-Notification-To:asAddresses",
        skip_serializing_if = "Option::is_none"
    )]
    pub receipt_to: Option<Vec<Address>>,
    /// The Return-Path header, fetched with the bodies: the address the
    /// message was sent from, as the receiving server noted it.
    #[serde(default, rename = "header:Return-Path:asRaw", skip_serializing_if = "Option::is_none")]
    pub return_path: Option<String>,
}

impl Email {
    pub fn has_keyword(&self, keyword: &str) -> bool {
        self.keywords.get(keyword).copied().unwrap_or(false)
    }

    pub fn is_unread(&self) -> bool {
        !self.has_keyword(keyword::SEEN)
    }

    pub fn is_flagged(&self) -> bool {
        self.has_keyword(keyword::FLAGGED)
    }

    pub fn is_pinned(&self) -> bool {
        self.has_keyword(keyword::PINNED)
    }

    pub fn is_in(&self, mailbox_id: &str) -> bool {
        self.mailbox_ids.get(mailbox_id).copied().unwrap_or(false)
    }

    /// The first sender, for list display.
    pub fn sender(&self) -> Option<&Address> {
        self.from.as_ref()?.first()
    }

    /// Plain text of the message: text parts if present, else nothing.
    pub fn text(&self) -> Option<String> {
        Self::join_parts(&self.text_body, &self.body_values, "text/plain")
    }

    /// HTML of the message, if it has an HTML version.
    pub fn html(&self) -> Option<String> {
        Self::join_parts(&self.html_body, &self.body_values, "text/html")
    }

    /// Replaces the body by its plain text, which is what the search index
    /// has of it. Leaves a message without any text as it is.
    pub(crate) fn keep_only_text(&mut self) {
        let Some(text) = self.text().or_else(|| self.html().map(|html| crate::html::to_text(&html))) else { return };
        self.text_body = vec![BodyPart {
            part_id: Some("text".into()),
            blob_id: None,
            size: text.len() as u64,
            name: None,
            media_type: "text/plain".into(),
            charset: None,
            disposition: None,
            cid: None,
        }];
        self.html_body.clear();
        let value = BodyValue { value: text, is_truncated: false, is_encoding_problem: false };
        self.body_values = BTreeMap::from([("text".to_owned(), value)]);
    }

    fn join_parts(parts: &[BodyPart], values: &BTreeMap<String, BodyValue>, media_type: &str) -> Option<String> {
        let texts: Vec<&str> = parts
            .iter()
            .filter(|p| p.media_type.eq_ignore_ascii_case(media_type))
            .filter_map(|p| values.get(p.part_id.as_deref()?))
            .map(|v| v.value.as_str())
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    }
}

/// A conversation (RFC 8621, section 3): email ids, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    pub email_ids: Vec<String>,
}

/// One page of a mailbox listing, one entry per conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailPage {
    /// Latest email of each conversation, newest first.
    pub emails: Vec<Email>,
    /// Number of emails in each listed conversation, by thread id.
    pub thread_sizes: BTreeMap<String, usize>,
    pub position: u64,
    pub total: Option<u64>,
    pub query_state: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn sample_email() -> Email {
        serde_json::from_value(serde_json::json!({
            "id": "e1", "blobId": "b1", "threadId": "t1",
            "mailboxIds": {"inbox": true},
            "keywords": {"$seen": true},
            "receivedAt": "2026-12-16T20:00:00Z",
            "from": [{"name": "Ada", "email": "ada@example.org"}],
            "to": [{"name": null, "email": "martin@example.org"}],
            "subject": "Hallo",
            "preview": "Wie geht's?",
            "textBody": [{"partId": "1", "type": "text/plain"}],
            "htmlBody": [{"partId": "2", "type": "text/html"}],
            "bodyValues": {"1": {"value": "Wie geht's?"}, "2": {"value": "<p>Wie geht's?</p>"}}
        }))
        .unwrap()
    }

    #[test]
    fn reads_keywords_and_mailboxes() {
        let mut email = sample_email();
        assert!(!email.is_unread());
        assert!(!email.is_flagged());
        assert!(email.is_in("inbox"));
        assert!(!email.is_in("trash"));
        email.keywords.remove(keyword::SEEN);
        assert!(email.is_unread());
    }

    #[test]
    fn extracts_text_and_html() {
        let email = sample_email();
        assert_eq!(email.text().as_deref(), Some("Wie geht's?"));
        assert_eq!(email.html().as_deref(), Some("<p>Wie geht's?</p>"));
        let mut plain = email.clone();
        plain.html_body = plain.text_body.clone();
        assert_eq!(plain.html(), None, "a text part listed as HTML body is not HTML");
    }

    #[test]
    fn formats_address_lists() {
        let list = [
            Address { name: Some("Ada".into()), email: "ada@example.org".into() },
            Address { name: None, email: "bob@example.org".into() },
        ];
        assert_eq!(format_addresses(&list), "Ada <ada@example.org>, bob@example.org");
        assert_eq!(format_addresses(&[]), "");
        let tews = Address { name: Some("Tews, Elena".into()), email: "e.tews@example.org".into() };
        assert_eq!(format_addresses(&[tews]), "\"Tews, Elena\" <e.tews@example.org>");
        let quoted = Address { name: Some("Ada \"Countess\"".into()), email: "ada@example.org".into() };
        assert_eq!(format_addresses(&[quoted]), "\"Ada \\\"Countess\\\"\" <ada@example.org>");
    }

    #[test]
    fn address_display_prefers_name() {
        let email = sample_email();
        assert_eq!(email.sender().unwrap().display(), "Ada");
        assert_eq!(email.to.as_ref().unwrap()[0].display(), "martin@example.org");
        let blank = Address { name: Some("  ".into()), email: "x@y.z".into() };
        assert_eq!(blank.display(), "x@y.z");
    }
}
