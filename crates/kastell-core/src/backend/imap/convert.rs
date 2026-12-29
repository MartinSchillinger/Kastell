//! Turns what IMAP servers send into Kastell's mail types, and back.
//!
//! Pure functions, so they can be tested without a server.

use std::collections::BTreeMap;

use mail_parser::{HeaderForm, MessageParser};

use crate::model::{Address, BodyPart, BodyValue, Email, keyword};

/// Where a message lives: IMAP knows messages only by folder, UIDVALIDITY
/// and UID. Kastell's id for it is `uid.uidvalidity.folder`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MessageRef {
    pub mailbox: String,
    pub uid_validity: u32,
    pub uid: u32,
}

impl MessageRef {
    pub fn id(&self) -> String {
        format!("{}.{}.{}", self.uid, self.uid_validity, self.mailbox)
    }

    pub fn parse(id: &str) -> Option<Self> {
        let mut parts = id.splitn(3, '.');
        let uid = parts.next()?.parse().ok()?;
        let uid_validity = parts.next()?.parse().ok()?;
        let mailbox = parts.next()?.to_owned();
        Some(Self { mailbox, uid_validity, uid })
    }
}

/// The blob id of a body part: `part:emailid`. The whole message's blob
/// id is the email id itself.
pub fn part_blob_id(email_id: &str, part: usize) -> String {
    format!("{part}:{email_id}")
}

/// The email id and part index of a blob id; no part for a whole message.
pub fn parse_blob_id(blob_id: &str) -> (&str, Option<usize>) {
    match blob_id.split_once(':') {
        Some((part, email)) if part.bytes().all(|b| b.is_ascii_digit()) => (email, part.parse().ok()),
        _ => (blob_id, None),
    }
}

/// The JMAP keyword for an IMAP flag (RFC 8621, 4.1.1), or `None` for
/// flags Kastell does not keep.
pub fn keyword_for_flag(flag: &str) -> Option<String> {
    match flag {
        "\\Seen" => Some(keyword::SEEN.into()),
        "\\Flagged" => Some(keyword::FLAGGED.into()),
        "\\Answered" => Some(keyword::ANSWERED.into()),
        "\\Draft" => Some(keyword::DRAFT.into()),
        "\\Deleted" | "\\Recent" | "\\*" => None,
        other if other.starts_with('\\') => None,
        other => Some(other.to_ascii_lowercase()),
    }
}

/// The IMAP flag for a JMAP keyword. Well-known keywords get the spelling
/// most servers use.
pub fn flag_for_keyword(keyword: &str) -> String {
    match keyword {
        keyword::SEEN => "\\Seen".into(),
        keyword::FLAGGED => "\\Flagged".into(),
        keyword::ANSWERED => "\\Answered".into(),
        keyword::DRAFT => "\\Draft".into(),
        keyword::FORWARDED => "$Forwarded".into(),
        keyword::JUNK => "$Junk".into(),
        keyword::NOT_JUNK => "$NotJunk".into(),
        keyword::PINNED => "$Pinned".into(),
        keyword::RECEIPT_ANSWERED => "$MDNSent".into(),
        other => other.to_owned(),
    }
}

/// The id Kastell groups a conversation by: the first message id of the
/// `References` header, which is the conversation's first message, or else
/// `In-Reply-To`, or else the message's own id.
pub fn thread_root(message_id: Option<&str>, in_reply_to: &[String], references: &[String]) -> Option<String> {
    references.first().or(in_reply_to.first()).map(String::as_str).or(message_id).map(str::to_owned)
}

/// The thread root of a message from its headers alone (as fetched with
/// `HEADER.FIELDS (MESSAGE-ID IN-REPLY-TO REFERENCES)`), the same as
/// [`email_from_raw`] gives it.
pub fn thread_root_of_headers(raw: &[u8]) -> Option<String> {
    let parsed = MessageParser::default().parse_headers(raw)?;
    let ids = |list: Option<mail_parser::TextList<'_>>| -> Vec<String> {
        list.map(|l| l.iter().map(str::to_owned).collect()).unwrap_or_default()
    };
    thread_root(parsed.message_id(), &ids(parsed.in_reply_to()), &ids(parsed.references()))
}

/// The `Message-ID` of a message or its headers, without angle brackets.
pub fn message_id_of(raw: &[u8]) -> Option<String> {
    MessageParser::default().parse_headers(raw)?.message_id().map(str::to_owned)
}

/// What one FETCH reported about a message besides its content.
#[derive(Debug, Clone, Default)]
pub struct FetchMeta {
    pub flags: Vec<String>,
    /// RFC 3339.
    pub internal_date: Option<String>,
    pub size: u64,
    /// Whether the message has attachments, from BODYSTRUCTURE, when only
    /// its beginning was fetched.
    pub has_attachment: Option<bool>,
}

/// Whether a message has attachments, by its BODYSTRUCTURE: a part marked
/// as attachment, or a part with a file name that isn't shown inline.
pub fn has_attachment(structure: &async_imap::imap_proto::BodyStructure<'_>) -> bool {
    use async_imap::imap_proto::BodyStructure;
    let (common, named) = match structure {
        BodyStructure::Multipart { bodies, .. } => return bodies.iter().any(has_attachment),
        BodyStructure::Basic { common, .. } => (common, true),
        BodyStructure::Text { common, .. } | BodyStructure::Message { common, .. } => (common, false),
    };
    let has_param = |params: &async_imap::imap_proto::BodyParams<'_>, key: &str| {
        params.iter().flatten().any(|(k, _)| k.eq_ignore_ascii_case(key))
    };
    match &common.disposition {
        Some(d) if d.ty.eq_ignore_ascii_case("attachment") => true,
        Some(d) if d.ty.eq_ignore_ascii_case("inline") => false,
        // Without a disposition, a file name (or any non-text part)
        // makes it an attachment, as mail-parser counts them.
        _ => named || has_param(&common.ty.params, "name"),
    }
}

/// An [`Email`] from a message as fetched. `raw` may be the whole message
/// or only its beginning: with `bodies` the text and attachments are
/// filled in, otherwise only the summary (headers, preview).
pub fn email_from_raw(message: &MessageRef, raw: &[u8], meta: &FetchMeta, bodies: bool) -> Email {
    let id = message.id();
    let mut email = Email {
        id: id.clone(),
        blob_id: id.clone(),
        // A message outside any conversation is its own; `<` cannot occur
        // in a message id, so such thread ids never clash with one.
        thread_id: format!("<{id}"),
        mailbox_ids: BTreeMap::from([(message.mailbox.clone(), true)]),
        keywords: meta.flags.iter().filter_map(|f| keyword_for_flag(f)).map(|k| (k, true)).collect(),
        size: meta.size,
        received_at: meta.internal_date.clone().unwrap_or_default(),
        sent_at: None,
        message_id: None,
        in_reply_to: None,
        references: None,
        from: None,
        to: None,
        cc: None,
        bcc: None,
        reply_to: None,
        subject: None,
        preview: String::new(),
        has_attachment: false,
        text_body: Vec::new(),
        html_body: Vec::new(),
        attachments: Vec::new(),
        body_values: BTreeMap::new(),
        autocrypt: None,
        receipt_to: None,
        return_path: None,
    };
    let Some(parsed) = MessageParser::default().parse(raw) else { return email };
    let addresses = |list: Option<mail_parser::AddressList<'_>>| {
        list.map(|list| {
            list.mailboxes()
                .filter_map(|m| Some(Address { name: m.name().map(str::to_owned), email: m.address()?.to_owned() }))
                .collect::<Vec<_>>()
        })
    };
    let ids = |list: Option<mail_parser::TextList<'_>>| -> Vec<String> {
        list.map(|l| l.iter().map(str::to_owned).collect()).unwrap_or_default()
    };
    email.subject = parsed.subject().map(str::to_owned);
    email.from = addresses(parsed.from());
    email.to = addresses(parsed.to());
    email.cc = addresses(parsed.cc());
    email.bcc = addresses(parsed.bcc());
    email.reply_to = addresses(parsed.reply_to());
    email.sent_at = parsed.date().map(|d| d.to_rfc3339());
    let message_id = parsed.message_id().map(str::to_owned);
    let in_reply_to = ids(parsed.in_reply_to());
    let references = ids(parsed.references());
    if let Some(root) = thread_root(message_id.as_deref(), &in_reply_to, &references) {
        email.thread_id = root;
    }
    email.message_id = message_id.map(|id| vec![id]);
    email.in_reply_to = (!in_reply_to.is_empty()).then_some(in_reply_to);
    email.references = (!references.is_empty()).then_some(references);
    email.preview = parsed.body_preview(256).map(|p| p.trim().to_owned()).unwrap_or_default();
    email.has_attachment = match (bodies, meta.has_attachment) {
        (false, Some(known)) => known,
        _ => parsed.attachments().len() > 0,
    };
    if email.received_at.is_empty() {
        email.received_at = email.sent_at.clone().unwrap_or_default();
    }
    if !bodies {
        return email;
    }
    email.autocrypt = parsed.headers().value("Autocrypt").and_then(|v| v.as_text().map(str::to_owned));
    let receipt_to = parsed.headers().get("Disposition-Notification-To").map(|h| h.parse_as(HeaderForm::Addresses));
    email.receipt_to = receipt_to.and_then(|parsed| addresses(parsed.value().as_address()));
    let return_path = parsed.headers().get("Return-Path");
    email.return_path = return_path.map(|h| String::from_utf8_lossy(h.raw_value()).trim().to_owned());
    let index: BTreeMap<_, usize> = parsed.parts().enumerate().map(|(i, p)| (p.id(), i)).collect();
    let body_part = |part: &mail_parser::MessagePart<'_>| -> BodyPart {
        let i = index.get(&part.id()).copied().unwrap_or_default();
        BodyPart {
            part_id: Some(i.to_string()),
            blob_id: Some(part_blob_id(&id, i)),
            size: part.decoded_len() as u64,
            name: part.attachment_name().map(str::to_owned),
            media_type: part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{sub}", ct.ctype()).to_ascii_lowercase(),
                    None => ct.ctype().to_ascii_lowercase(),
                })
                .unwrap_or_else(|| "text/plain".into()),
            charset: part.content_type().and_then(|ct| ct.attribute("charset")).map(str::to_owned),
            disposition: part.content_disposition().map(|cd| cd.ctype().to_ascii_lowercase()),
            cid: part.content_id().map(str::to_owned),
        }
    };
    for part in parsed.text_body() {
        let body = body_part(&part);
        if let (Some(part_id), Some(text)) = (&body.part_id, part.text()) {
            let value =
                BodyValue { value: text.replace("\r\n", "\n"), is_truncated: false, is_encoding_problem: false };
            email.body_values.insert(part_id.clone(), value);
        }
        email.text_body.push(body);
    }
    for part in parsed.html_body() {
        let body = body_part(&part);
        if let (Some(part_id), Some(html)) = (&body.part_id, part.html_utf8().or_else(|| part.text())) {
            let value = BodyValue { value: html.into_owned(), is_truncated: false, is_encoding_problem: false };
            email.body_values.insert(part_id.clone(), value);
        }
        email.html_body.push(body);
    }
    email.attachments = parsed.attachments().map(|part| body_part(&part)).collect();
    email
}

/// The decoded content of the part with an index, as numbered in
/// [`email_from_raw`].
pub fn part_content(raw: &[u8], part: usize) -> Option<Vec<u8>> {
    let parsed = MessageParser::default().parse(raw)?;
    parsed.parts().nth(part).map(|p| p.decoded().into_owned())
}

/// Folder names in IMAP's modified UTF-7 (RFC 3501, 5.1.3), decoded.
pub fn decode_mailbox_name(name: &str) -> String {
    let mut out = String::new();
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('-') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let encoded = &after[..end];
        if encoded.is_empty() {
            out.push('&');
        } else {
            let b64 = encoded.replace(',', "/");
            match base64::Engine::decode(&base64::engine::general_purpose::STANDARD_NO_PAD, b64) {
                Ok(bytes) if bytes.len() % 2 == 0 => {
                    let units: Vec<u16> = bytes.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    out.push_str(&String::from_utf16_lossy(&units));
                }
                _ => out.push_str(&rest[start..start + end + 2]),
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A folder name in IMAP's modified UTF-7.
pub fn encode_mailbox_name(name: &str) -> String {
    let mut out = String::new();
    let mut pending: Vec<u16> = Vec::new();
    let flush = |pending: &mut Vec<u16>, out: &mut String| {
        if pending.is_empty() {
            return;
        }
        let bytes: Vec<u8> = pending.iter().flat_map(|u| u.to_be_bytes()).collect();
        let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD_NO_PAD, bytes);
        out.push('&');
        out.push_str(&b64.replace('/', ","));
        out.push('-');
        pending.clear();
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut pending, &mut out);
            if c == '&' {
                out.push_str("&-");
            } else {
                out.push(c);
            }
        } else {
            let mut buf = [0u16; 2];
            pending.extend_from_slice(c.encode_utf16(&mut buf));
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// UIDs as an IMAP sequence set, such as `1:3,7`.
pub fn uid_set(uids: impl IntoIterator<Item = u32>) -> String {
    let mut uids: Vec<u32> = uids.into_iter().collect();
    uids.sort_unstable();
    uids.dedup();
    let mut out = Vec::new();
    let mut i = 0;
    while i < uids.len() {
        let start = uids[i];
        let mut end = start;
        while i + 1 < uids.len() && uids[i + 1] == end + 1 {
            i += 1;
            end = uids[i];
        }
        out.push(if start == end { start.to_string() } else { format!("{start}:{end}") });
        i += 1;
    }
    out.join(",")
}

/// The UIDs of a sequence set made by [`uid_set`].
pub fn parse_uid_set(set: &str) -> Vec<u32> {
    set.split(',')
        .filter(|s| !s.is_empty())
        .flat_map(|range| match range.split_once(':') {
            Some((a, b)) => match (a.parse::<u32>(), b.parse::<u32>()) {
                (Ok(a), Ok(b)) if a <= b => (a..=b).collect(),
                _ => Vec::new(),
            },
            None => range.parse().ok().into_iter().collect(),
        })
        .collect()
}

/// A string as an IMAP quoted string.
pub fn quote(text: &str) -> String {
    let escaped: String = text.chars().filter(|c| *c != '\r' && *c != '\n').collect::<String>();
    format!("\"{}\"", escaped.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_ids_survive_folders_with_dots() {
        let message = MessageRef { mailbox: "Archiv.2026/Rechnungen".into(), uid_validity: 7, uid: 42 };
        assert_eq!(message.id(), "42.7.Archiv.2026/Rechnungen");
        assert_eq!(MessageRef::parse(&message.id()), Some(message));
        assert_eq!(MessageRef::parse("not an id"), None);
    }

    #[test]
    fn blob_ids_name_the_part() {
        let blob = part_blob_id("42.7.INBOX", 3);
        assert_eq!(parse_blob_id(&blob), ("42.7.INBOX", Some(3)));
        assert_eq!(parse_blob_id("42.7.INBOX"), ("42.7.INBOX", None));
    }

    #[test]
    fn flags_and_keywords_map_both_ways() {
        assert_eq!(keyword_for_flag("\\Seen").as_deref(), Some(keyword::SEEN));
        assert_eq!(keyword_for_flag("$Junk").as_deref(), Some(keyword::JUNK));
        assert_eq!(keyword_for_flag("\\Recent"), None);
        assert_eq!(flag_for_keyword(keyword::FLAGGED), "\\Flagged");
        assert_eq!(flag_for_keyword(keyword::NOT_JUNK), "$NotJunk");
        assert_eq!(flag_for_keyword(keyword::PINNED), "$Pinned");
        assert_eq!(keyword_for_flag("$Pinned").as_deref(), Some(keyword::PINNED));
    }

    #[test]
    fn mailbox_names_round_trip_through_modified_utf7() {
        assert_eq!(decode_mailbox_name("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decode_mailbox_name("Tom &- Jerry"), "Tom & Jerry");
        assert_eq!(decode_mailbox_name("&ZeVnLIqe-"), "日本語");
        for name in ["Entwürfe", "Tom & Jerry", "日本語", "Gesendete Objekte", "Ärger/Ölpreis"] {
            assert_eq!(decode_mailbox_name(&encode_mailbox_name(name)), name);
        }
        assert_eq!(encode_mailbox_name("Entwürfe"), "Entw&APw-rfe");
    }

    #[test]
    fn uid_sets_are_compact() {
        assert_eq!(uid_set([7, 1, 2, 3, 9, 10]), "1:3,7,9:10");
        assert_eq!(parse_uid_set("1:3,7,9:10"), vec![1, 2, 3, 7, 9, 10]);
        assert_eq!(uid_set([]), "");
        assert!(parse_uid_set("").is_empty());
    }

    #[test]
    fn thread_roots_come_from_headers_alone() {
        let headers = b"Message-ID: <c@x>\r\nIn-Reply-To: <b@x>\r\nReferences: <a@x> <b@x>\r\n\r\n";
        assert_eq!(thread_root_of_headers(headers).as_deref(), Some("a@x"));
        assert_eq!(thread_root_of_headers(b"Message-ID: <a@x>\r\n\r\n").as_deref(), Some("a@x"));
    }

    fn structure_has_attachment(response: &[u8]) -> bool {
        let (_, parsed) = async_imap::imap_proto::Response::parse(response).unwrap();
        let async_imap::imap_proto::Response::Fetch(_, attributes) = parsed else { panic!("not a FETCH") };
        attributes
            .iter()
            .find_map(|a| match a {
                async_imap::imap_proto::AttributeValue::BodyStructure(s) => Some(has_attachment(s)),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn body_structures_tell_attachments() {
        let plain = b"* 1 FETCH (BODYSTRUCTURE (\"text\" \"plain\" (\"charset\" \"utf-8\") NIL NIL \"7bit\" 5 1 NIL NIL NIL NIL))\r\n";
        assert!(!structure_has_attachment(plain));
        let alternative = b"* 1 FETCH (BODYSTRUCTURE ((\"text\" \"plain\" NIL NIL NIL \"7bit\" 5 1 NIL NIL NIL NIL)\
(\"text\" \"html\" NIL NIL NIL \"7bit\" 9 1 NIL NIL NIL NIL) \"alternative\" (\"boundary\" \"a\") NIL NIL NIL))\r\n";
        assert!(!structure_has_attachment(alternative));
        let mixed = b"* 1 FETCH (BODYSTRUCTURE ((\"text\" \"plain\" NIL NIL NIL \"7bit\" 5 1 NIL NIL NIL NIL)\
(\"application\" \"pdf\" (\"name\" \"a.pdf\") NIL NIL \"base64\" 8 NIL (\"attachment\" (\"filename\" \"a.pdf\")) NIL NIL) \
\"mixed\" (\"boundary\" \"b\") NIL NIL NIL))\r\n";
        assert!(structure_has_attachment(mixed));
    }

    #[test]
    fn quoted_strings_escape_quotes() {
        assert_eq!(quote(r#"say "hi" \ bye"#), r#""say \"hi\" \\ bye""#);
    }

    #[test]
    fn emails_get_headers_thread_and_bodies() {
        let raw = b"From: Bea <bea@example.org>\r\nTo: martin@example.org\r\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?=\r\n\
Message-ID: <reply@example.org>\r\nIn-Reply-To: <first@example.org>\r\nReferences: <first@example.org>\r\n\
Date: Thu, 17 Dec 2026 20:00:00 +0100\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHallo Martin\r\n--b\r\n\
Content-Type: application/pdf; name=a.pdf\r\nContent-Disposition: attachment; filename=a.pdf\r\n\
Content-Transfer-Encoding: base64\r\n\r\nJVBERg==\r\n--b--\r\n";
        let message = MessageRef { mailbox: "INBOX".into(), uid_validity: 1, uid: 5 };
        let meta = FetchMeta {
            flags: vec!["\\Seen".into(), "\\Recent".into()],
            internal_date: Some("2026-12-17T19:00:01+00:00".into()),
            size: raw.len() as u64,
            has_attachment: None,
        };
        let summary = email_from_raw(&message, raw, &meta, false);
        assert_eq!(summary.id, "5.1.INBOX");
        assert_eq!(summary.subject.as_deref(), Some("Grüße"));
        assert_eq!(summary.thread_id, "first@example.org");
        assert_eq!(summary.from.as_ref().unwrap()[0].email, "bea@example.org");
        assert_eq!(summary.from.as_ref().unwrap()[0].name.as_deref(), Some("Bea"));
        assert!(summary.is_in("INBOX"));
        assert!(!summary.is_unread());
        assert!(summary.has_attachment);
        assert_eq!(summary.preview, "Hallo Martin");
        assert!(summary.text_body.is_empty());

        let full = email_from_raw(&message, raw, &meta, true);
        assert_eq!(full.text().as_deref().map(str::trim), Some("Hallo Martin"));
        assert_eq!(full.attachments.len(), 1);
        let attachment = &full.attachments[0];
        assert_eq!(attachment.name.as_deref(), Some("a.pdf"));
        assert_eq!(attachment.media_type, "application/pdf");
        let (email, part) = parse_blob_id(attachment.blob_id.as_deref().unwrap());
        assert_eq!(email, "5.1.INBOX");
        assert_eq!(part_content(raw, part.unwrap()).unwrap(), b"%PDF");
    }
}
