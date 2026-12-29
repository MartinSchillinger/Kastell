//! Turns Graph's messages and folders into Kastell's mail types.
//!
//! Pure functions, so they can be tested without a server.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::backend::imap::convert::{FetchMeta, MessageRef, email_from_raw, part_blob_id};
use crate::model::{Address, Email, Mailbox, MailboxRole, keyword};

/// The message properties Kastell lists, as `$select`.
pub const SUMMARY: &str = "id,conversationId,parentFolderId,receivedDateTime,sentDateTime,subject,bodyPreview,\
from,toRecipients,ccRecipients,bccRecipients,replyTo,isRead,isDraft,flag,hasAttachments,internetMessageId,categories,\
isReadReceiptRequested";

/// The folder properties Kastell keeps, as `$select`.
pub const FOLDER: &str = "id,displayName,parentFolderId,childFolderCount,unreadItemCount,totalItemCount,isHidden";

/// Graph's well-known folder names and the roles they stand for.
pub const WELL_KNOWN: [(&str, MailboxRole); 6] = [
    ("inbox", MailboxRole::Inbox),
    ("sentitems", MailboxRole::Sent),
    ("drafts", MailboxRole::Drafts),
    ("deleteditems", MailboxRole::Trash),
    ("junkemail", MailboxRole::Junk),
    ("archive", MailboxRole::Archive),
];

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EmailAddressValue {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub address: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipient {
    #[serde(default)]
    pub email_address: EmailAddressValue,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Flag {
    #[serde(default)]
    pub flag_status: Option<String>,
}

/// A message as Graph lists it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphMessage {
    pub id: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub received_date_time: Option<String>,
    #[serde(default)]
    pub sent_date_time: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub body_preview: Option<String>,
    #[serde(default)]
    pub from: Option<Recipient>,
    #[serde(default)]
    pub to_recipients: Vec<Recipient>,
    #[serde(default)]
    pub cc_recipients: Vec<Recipient>,
    #[serde(default)]
    pub bcc_recipients: Vec<Recipient>,
    #[serde(default)]
    pub reply_to: Vec<Recipient>,
    #[serde(default)]
    pub is_read: Option<bool>,
    #[serde(default)]
    pub is_draft: Option<bool>,
    #[serde(default)]
    pub flag: Option<Flag>,
    #[serde(default)]
    pub has_attachments: Option<bool>,
    #[serde(default)]
    pub internet_message_id: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub is_read_receipt_requested: Option<bool>,
    /// Set on entries of a delta answer for messages that left the folder.
    #[serde(rename = "@removed", default)]
    pub removed: Option<Value>,
}

fn address(recipient: &Recipient) -> Option<Address> {
    let email = recipient.email_address.address.clone().filter(|a| !a.is_empty())?;
    let name = recipient.email_address.name.clone().filter(|n| !n.is_empty() && *n != email);
    Some(Address { name, email })
}

fn addresses(recipients: &[Recipient]) -> Option<Vec<Address>> {
    let list: Vec<Address> = recipients.iter().filter_map(address).collect();
    (!list.is_empty()).then_some(list)
}

/// A message id without its angle brackets, as JMAP keeps them.
fn bare_id(id: &str) -> String {
    id.trim().trim_start_matches('<').trim_end_matches('>').to_owned()
}

impl GraphMessage {
    /// The keywords Kastell shows: read, flagged, draft, and categories.
    pub fn keywords(&self) -> BTreeMap<String, bool> {
        let mut keywords = BTreeMap::new();
        if self.is_read == Some(true) {
            keywords.insert(keyword::SEEN.to_owned(), true);
        }
        if self.flag.as_ref().and_then(|f| f.flag_status.as_deref()) == Some("flagged") {
            keywords.insert(keyword::FLAGGED.to_owned(), true);
        }
        if self.is_draft == Some(true) {
            keywords.insert(keyword::DRAFT.to_owned(), true);
        }
        for category in &self.categories {
            keywords.insert(keyword_for_category(category), true);
        }
        keywords
    }

    /// The conversation: Graph's own grouping, else the message alone.
    pub fn thread_id(&self) -> String {
        self.conversation_id.clone().filter(|c| !c.is_empty()).unwrap_or_else(|| format!("<{}", self.id))
    }

    /// Who still wants a read receipt for the message. Once it is read,
    /// Exchange has sent the receipt, or Kastell has told it not to.
    fn receipt_to(&self, email: &Email) -> Option<Vec<Address>> {
        let is_draft = self.is_draft == Some(true);
        let wanted = self.is_read_receipt_requested == Some(true) && (is_draft || self.is_read != Some(true));
        wanted.then(|| email.receipt_to.clone().or_else(|| email.from.clone())).flatten()
    }

    /// A summary for the list.
    pub fn to_email(&self) -> Email {
        let received = self.received_date_time.clone().unwrap_or_default();
        Email {
            id: self.id.clone(),
            blob_id: self.id.clone(),
            thread_id: self.thread_id(),
            mailbox_ids: self.parent_folder_id.iter().map(|f| (f.clone(), true)).collect(),
            keywords: self.keywords(),
            size: 0,
            received_at: received.clone(),
            sent_at: self.sent_date_time.clone(),
            message_id: self.internet_message_id.as_deref().map(|id| vec![bare_id(id)]),
            in_reply_to: None,
            references: None,
            from: self.from.as_ref().and_then(address).map(|a| vec![a]),
            to: addresses(&self.to_recipients),
            cc: addresses(&self.cc_recipients),
            bcc: addresses(&self.bcc_recipients),
            reply_to: addresses(&self.reply_to),
            subject: self.subject.clone(),
            preview: self.body_preview.clone().unwrap_or_default().trim().to_owned(),
            has_attachment: self.has_attachments.unwrap_or(false),
            text_body: Vec::new(),
            html_body: Vec::new(),
            attachments: Vec::new(),
            body_values: BTreeMap::new(),
            autocrypt: None,
            receipt_to: None,
            return_path: None,
        }
    }

    /// The whole message from its MIME source, with Graph's id, folder,
    /// conversation and keywords. Attachments get blob ids of the form
    /// `part:messageid`, which [`crate::backend::imap::convert::parse_blob_id`]
    /// takes apart again.
    pub fn to_email_with_body(&self, raw: &[u8]) -> Email {
        // The IMAP parser does the work; its own id scheme is replaced below.
        let placeholder = MessageRef { mailbox: String::new(), uid_validity: 0, uid: 0 };
        let meta = FetchMeta {
            flags: Vec::new(),
            size: raw.len() as u64,
            internal_date: self.received_date_time.clone(),
            has_attachment: self.has_attachments,
        };
        let mut email = email_from_raw(&placeholder, raw, &meta, true);
        let summary = self.to_email();
        for part in email.text_body.iter_mut().chain(&mut email.html_body).chain(&mut email.attachments) {
            if let (Some(index), Some(_)) = (part.part_id.as_deref(), part.blob_id.as_ref()) {
                let index = index.parse().unwrap_or_default();
                part.blob_id = Some(part_blob_id(&self.id, index));
            }
        }
        email.id = summary.id;
        email.blob_id = summary.blob_id;
        email.thread_id = summary.thread_id;
        email.mailbox_ids = summary.mailbox_ids;
        email.keywords = summary.keywords;
        if email.preview.is_empty() {
            email.preview = summary.preview;
        }
        email.received_at = summary.received_at;
        email.receipt_to = self.receipt_to(&email);
        email
    }
}

/// A folder as Graph lists it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphFolder {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub parent_folder_id: Option<String>,
    #[serde(default)]
    pub child_folder_count: u32,
    #[serde(default)]
    pub unread_item_count: u64,
    #[serde(default)]
    pub total_item_count: u64,
    #[serde(default)]
    pub is_hidden: bool,
}

/// Kastell's folders from Graph's, in the order given. A folder whose
/// parent is not among them (the invisible root) is a top-level folder.
pub fn mailboxes(folders: &[GraphFolder], roles: &BTreeMap<String, MailboxRole>) -> Vec<Mailbox> {
    folders
        .iter()
        .filter(|f| !f.is_hidden)
        .enumerate()
        .map(|(position, folder)| Mailbox {
            id: folder.id.clone(),
            name: folder.display_name.clone(),
            parent_id: folder
                .parent_folder_id
                .clone()
                .filter(|parent| folders.iter().any(|f| &f.id == parent && !f.is_hidden)),
            role: roles.get(&folder.id).copied(),
            sort_order: position as u32,
            placed: None,
            total_emails: folder.total_item_count,
            unread_emails: folder.unread_item_count,
            total_threads: folder.total_item_count,
            unread_threads: folder.unread_item_count,
            is_subscribed: true,
            share_with: None,
            my_rights: None,
        })
        .collect()
}

/// The PATCH that sets or clears a keyword, `None` for keywords Graph
/// keeps elsewhere (categories) or not at all (answered, forwarded, junk).
pub fn keyword_patch(keyword: &str, value: bool) -> Option<Value> {
    match keyword {
        keyword::SEEN => Some(json!({"isRead": value})),
        keyword::FLAGGED => Some(json!({"flag": {"flagStatus": if value { "flagged" } else { "notFlagged" }}})),
        _ => None,
    }
}

/// The category that keeps pinned messages: Graph has no place of its own
/// for Kastell's pin, and a category also follows the message to Outlook.
pub const PINNED_CATEGORY: &str = "Pinned";

/// Whether a keyword is one of the user's own (a category in Outlook),
/// not one with a meaning of its own (`$seen`, `$junk`, …).
pub fn is_category(keyword: &str) -> bool {
    !keyword.starts_with('$')
}

/// The category a keyword is kept in: the user's own keywords, and the
/// pin. Other keywords with a meaning of their own have none.
pub fn category_for_keyword(keyword: &str) -> Option<String> {
    if keyword == keyword::PINNED {
        Some(PINNED_CATEGORY.to_owned())
    } else {
        is_category(keyword).then(|| keyword.to_owned())
    }
}

/// The keyword a category stands for.
pub fn keyword_for_category(category: &str) -> String {
    if category.eq_ignore_ascii_case(PINNED_CATEGORY) { keyword::PINNED.to_owned() } else { category.to_lowercase() }
}

/// A recipient as Graph writes it.
pub fn recipient(address: &Address) -> Value {
    match &address.name {
        Some(name) => json!({"emailAddress": {"name": name, "address": address.email}}),
        None => json!({"emailAddress": {"address": address.email}}),
    }
}

/// An OData string literal: single quotes doubled.
pub fn odata_string(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Path-safe form of an id: Graph ids may hold `/`, `+` and `=`.
pub fn id_path(id: &str) -> String {
    const SET: &percent_encoding::AsciiSet =
        &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
    percent_encoding::utf8_percent_encode(id, SET).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> GraphMessage {
        serde_json::from_value(json!({
            "id": "AAMk=1",
            "conversationId": "conv-1",
            "parentFolderId": "inbox-id",
            "receivedDateTime": "2026-12-20T10:00:00Z",
            "sentDateTime": "2026-12-20T09:59:00Z",
            "subject": "Hallo",
            "bodyPreview": "  Wie geht's?  ",
            "from": {"emailAddress": {"name": "Bea", "address": "bea@example.org"}},
            "toRecipients": [{"emailAddress": {"name": "ada@outlook.com", "address": "ada@outlook.com"}}],
            "isRead": true,
            "isDraft": false,
            "flag": {"flagStatus": "flagged"},
            "hasAttachments": true,
            "internetMessageId": "<abc@example.org>",
            "categories": ["Rot"]
        }))
        .unwrap()
    }

    #[test]
    fn summaries_carry_folder_conversation_and_keywords() {
        let email = message().to_email();
        assert_eq!(email.thread_id, "conv-1");
        assert!(email.is_in("inbox-id"));
        assert!(email.has_keyword(keyword::SEEN) && email.has_keyword(keyword::FLAGGED));
        assert!(email.has_keyword("rot"), "categories become keywords");
        assert_eq!(email.preview, "Wie geht's?");
        assert_eq!(email.message_id, Some(vec!["abc@example.org".to_owned()]));
        assert_eq!(email.from.unwrap()[0].name.as_deref(), Some("Bea"));
        assert_eq!(email.to.unwrap()[0].name, None, "a name that is the address is no name");
        assert!(email.has_attachment);
    }

    #[test]
    fn bodies_come_from_mime_with_graph_ids() {
        let raw = b"From: Bea <bea@example.org>\r\nTo: ada@outlook.com\r\nSubject: Hallo\r\n\
Message-ID: <abc@example.org>\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
Content-Type: text/plain\r\n\r\nWie geht's?\r\n--b\r\nContent-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=plan.pdf\r\n\r\n%PDF\r\n--b--\r\n";
        let email = message().to_email_with_body(raw);
        assert_eq!(email.id, "AAMk=1");
        assert_eq!(email.thread_id, "conv-1");
        assert!(email.is_in("inbox-id"));
        assert_eq!(email.attachments.len(), 1);
        let blob = email.attachments[0].blob_id.clone().unwrap();
        assert!(blob.ends_with(":AAMk=1"), "{blob}");
        let (id, part) = crate::backend::imap::convert::parse_blob_id(&blob);
        assert_eq!((id, part.is_some()), ("AAMk=1", true));
        assert!(email.body_values.values().any(|v| v.value.contains("Wie geht's?")));
    }

    #[test]
    fn hidden_folders_and_the_root_stay_out() {
        let folders: Vec<GraphFolder> = serde_json::from_value(json!([
            {"id": "i", "displayName": "Posteingang", "parentFolderId": "root", "unreadItemCount": 2, "totalItemCount": 5},
            {"id": "c", "displayName": "Kunden", "parentFolderId": "i"},
            {"id": "h", "displayName": "Versteckt", "parentFolderId": "root", "isHidden": true}
        ]))
        .unwrap();
        let roles = BTreeMap::from([("i".to_owned(), MailboxRole::Inbox)]);
        let boxes = mailboxes(&folders, &roles);
        assert_eq!(boxes.len(), 2);
        assert_eq!((boxes[0].parent_id.clone(), boxes[0].role), (None, Some(MailboxRole::Inbox)));
        assert_eq!(boxes[0].unread_emails, 2);
        assert_eq!(boxes[1].parent_id.as_deref(), Some("i"));
    }

    #[test]
    fn keywords_map_to_patches() {
        assert_eq!(keyword_patch(keyword::SEEN, false), Some(json!({"isRead": false})));
        assert_eq!(keyword_patch(keyword::FLAGGED, true), Some(json!({"flag": {"flagStatus": "flagged"}})));
        assert_eq!(keyword_patch(keyword::ANSWERED, true), None);
        assert!(is_category("rot") && !is_category(keyword::JUNK));
        assert_eq!(category_for_keyword(keyword::PINNED).as_deref(), Some("Pinned"));
        assert_eq!(category_for_keyword("rot").as_deref(), Some("rot"));
        assert_eq!(category_for_keyword(keyword::JUNK), None);
        assert_eq!(keyword_for_category("pinned"), keyword::PINNED, "the pin comes back as the keyword");
        assert_eq!(keyword_for_category("Rot"), "rot");
        assert_eq!(odata_string("O'Brien"), "'O''Brien'");
        assert_eq!(id_path("AA/b+c="), "AA%2Fb%2Bc%3D");
        assert_eq!(id_path("inbox-id_1"), "inbox-id_1");
    }
}
