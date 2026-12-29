//! Building new messages, replies and forwards. Pure functions, no network.

mod files;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::html::content_id;
use crate::model::{Address, Email, Identity, keyword};

pub use files::AttachmentFile;
pub(crate) use files::{OpenFiles, is_only_here};

/// An attachment: a file on the server, or one that only this device has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub blob_id: String,
    pub name: String,
    pub media_type: String,
    pub size: u64,
    /// The Content-ID by which the HTML of the message can show the file as
    /// an image in the text. If it does not, the file goes along like any
    /// other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    /// The content, if it is in memory. It stays there as long as a copy of
    /// the attachment does.
    #[serde(skip)]
    pub file: AttachmentFile,
}

impl Attachment {
    /// A file the server has as `blob_id`.
    pub fn new(blob_id: impl Into<String>, name: impl Into<String>, media_type: impl Into<String>, size: u64) -> Self {
        Self {
            blob_id: blob_id.into(),
            name: name.into(),
            media_type: media_type.into(),
            size,
            cid: None,
            file: AttachmentFile::default(),
        }
    }
}

/// A message being written.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub identity_id: String,
    pub from: Option<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    /// Where answers should go, from the identity (`Reply-To`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reply_to: Vec<Address>,
    pub subject: String,
    /// The text of the message; with [`Self::html`] its plain-text version.
    pub body: String,
    /// The HTML of the message, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html: Option<String>,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    pub attachments: Vec<Attachment>,
    /// The server id of the saved draft, once it has been saved.
    pub saved_as: Option<String>,
    /// Sign the message with the account's OpenPGP key (or S/MIME certificate).
    #[serde(default)]
    pub sign: bool,
    /// Encrypt the message to every recipient (and the sender).
    #[serde(default)]
    pub encrypt: bool,
    /// Sign and encrypt with S/MIME instead of OpenPGP.
    #[serde(default)]
    pub smime: bool,
    /// The raw Autocrypt header value to send along, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autocrypt: Option<String>,
    /// Ask the recipients for a read receipt.
    #[serde(default)]
    pub request_receipt: bool,
}

/// Texts that depend on the user's language.
#[derive(Debug, Clone)]
pub struct QuoteTexts {
    /// For example "Am {date} schrieb {name}:". `{date}` and `{name}` are replaced.
    pub reply_header: String,
    /// For example "---------- Weitergeleitete Nachricht ----------".
    pub forward_header: String,
}

impl Draft {
    /// A new, empty message from an identity, with its signature.
    pub fn new(identity: &Identity) -> Self {
        Self {
            identity_id: identity.id.clone(),
            from: Some(identity.address()),
            bcc: identity.bcc.clone().unwrap_or_default(),
            reply_to: identity.reply_to.clone().unwrap_or_default(),
            body: signature_block(identity),
            html: html_signature(identity)
                .map(|signature| format!("<div><br></div><div><br></div><div>--&nbsp;</div>{signature}")),
            ..Self::default()
        }
    }

    /// The HTML of the message, made from the text if it has none.
    pub fn html_or_text(&self) -> String {
        self.html.clone().unwrap_or_else(|| crate::richtext::text_to_html(&self.body))
    }

    /// What the recipients will read, as text. Links show where they lead.
    pub fn readable_text(&self) -> String {
        let text = self.html.as_deref().map(crate::richtext::html_to_text);
        text.unwrap_or_else(|| self.body.clone()).trim().to_owned()
    }

    /// Puts `text` at the top of the message, above the signature.
    pub fn prepend_text(&mut self, text: &str) {
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        if let Some(html) = &self.html {
            self.html = Some(format!("{}{html}", crate::richtext::text_to_html(text)));
        }
        self.body = format!("{text}{}", self.body);
    }

    /// A reply. With `all`, everyone else on the original is copied, except
    /// the user's own address.
    pub fn reply(original: &Email, identity: &Identity, all: bool, texts: &QuoteTexts, date: &str) -> Self {
        let mut draft = Self::new(identity);
        let own = identity.email.to_ascii_lowercase();
        let not_own = |a: &&Address| a.email.to_ascii_lowercase() != own;

        let reply_to = original.reply_to.as_ref().filter(|r| !r.is_empty()).or(original.from.as_ref());
        draft.to = reply_to.into_iter().flatten().filter(not_own).cloned().collect();
        if draft.to.is_empty() {
            // Replying to one's own message goes to its recipients.
            draft.to = original.to.iter().flatten().cloned().collect();
        }
        if all {
            let already: Vec<String> = draft.to.iter().map(|a| a.email.to_ascii_lowercase()).collect();
            draft.cc = original
                .to
                .iter()
                .flatten()
                .chain(original.cc.iter().flatten())
                .filter(not_own)
                .filter(|a| !already.contains(&a.email.to_ascii_lowercase()))
                .cloned()
                .collect();
            dedup(&mut draft.cc);
        }
        draft.subject = prefixed("Re:", original.subject.as_deref().unwrap_or_default(), &["re:", "aw:"]);
        draft.in_reply_to = original.message_id.clone().unwrap_or_default();
        draft.references = original.references.clone().unwrap_or_default();
        draft.references.extend(draft.in_reply_to.iter().cloned());

        let name = original.sender().map(|a| a.display().to_owned()).unwrap_or_default();
        let header = texts.reply_header.replace("{date}", date).replace("{name}", &name);
        let text = original.text().unwrap_or_else(|| {
            original.html().map(|h| crate::html::to_text(&h)).unwrap_or_else(|| original.preview.clone())
        });
        if original.html().is_some() || draft.html.is_some() {
            let quoted = original_html(original, &text);
            draft.html = Some(format!(
                "<div><br></div><div><br></div><div>{}</div>{}{quoted}</blockquote>{}",
                escape_html(&header),
                crate::richtext::QUOTE_OPEN,
                draft.html_or_text()
            ));
        }
        draft.body = format!("\n\n{header}\n{}{}", quote(&text), draft.body);
        draft
    }

    /// A forward with the original attachments.
    pub fn forward(original: &Email, identity: &Identity, texts: &QuoteTexts) -> Self {
        let mut draft = Self::new(identity);
        draft.subject = prefixed("Fwd:", original.subject.as_deref().unwrap_or_default(), &["fwd:", "wg:", "fw:"]);
        draft.attachments = attachments_of(original);
        let from = crate::model::format_addresses(original.from.as_deref().unwrap_or_default());
        let to = crate::model::format_addresses(original.to.as_deref().unwrap_or_default());
        let text = original.text().unwrap_or_else(|| {
            original.html().map(|h| crate::html::to_text(&h)).unwrap_or_else(|| original.preview.clone())
        });
        let subject = original.subject.as_deref().unwrap_or_default();
        let header = format!("{}\nFrom: {from}\nTo: {to}\nSubject: {subject}", texts.forward_header);
        if original.html().is_some() || draft.html.is_some() {
            draft.html = Some(format!(
                "<div><br></div><div><br></div>{}<div><br></div>{}{}",
                crate::richtext::text_to_html(&header),
                original_html(original, &text),
                draft.html_or_text()
            ));
        }
        draft.body = format!("\n\n{header}\n\n{text}{}", draft.body);
        draft
    }

    /// Continues editing a saved draft. The identity is the one whose address
    /// matches the draft's sender, else the first.
    pub fn from_saved(email: &Email, identities: &[Identity]) -> Option<Self> {
        let sender = email.sender().map(|a| a.email.to_ascii_lowercase());
        let identity =
            identities.iter().find(|i| Some(i.email.to_ascii_lowercase()) == sender).or_else(|| identities.first())?;
        // A draft that was saved encrypted goes out encrypted.
        let encrypt = email.has_keyword(keyword::DECRYPTED);
        Some(Self {
            identity_id: identity.id.clone(),
            from: email.sender().cloned().or_else(|| Some(identity.address())),
            to: email.to.clone().unwrap_or_default(),
            cc: email.cc.clone().unwrap_or_default(),
            bcc: email.bcc.clone().unwrap_or_default(),
            reply_to: email.reply_to.clone().unwrap_or_default(),
            subject: email.subject.clone().unwrap_or_default(),
            body: email.text().or_else(|| email.html().map(|h| crate::html::to_text(&h))).unwrap_or_default(),
            html: email.html(),
            in_reply_to: email.in_reply_to.clone().unwrap_or_default(),
            references: email.references.clone().unwrap_or_default(),
            attachments: attachments_of(email),
            saved_as: Some(email.id.clone()),
            request_receipt: email.receipt_to.as_ref().is_some_and(|to| !to.is_empty()),
            encrypt,
            sign: encrypt,
            smime: encrypt && email.has_keyword(keyword::SMIME),
            ..Self::default()
        })
    }

    /// Everyone who receives the message.
    pub fn recipients(&self) -> impl Iterator<Item = &Address> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }

    pub fn has_recipients(&self) -> bool {
        self.recipients().next().is_some()
    }

    /// Where read receipts go: to the sender, if the message asks for them.
    fn receipt_to(&self) -> Option<&Address> {
        self.from.as_ref().filter(|_| self.request_receipt)
    }

    /// The headers for building this draft as a whole message, with a new
    /// message id in the sender's domain. Bcc is left out (see
    /// [`crate::crypto::pgp_mime::build_plain`]).
    pub fn mime_envelope(&self) -> crate::crypto::pgp_mime::Envelope {
        use crate::crypto::pgp_mime::{Envelope, Mailbox};
        let mailbox = |address: &Address| Mailbox::new(address.name.as_deref(), &address.email);
        let domain = self
            .from
            .as_ref()
            .and_then(|from| from.email.rsplit_once('@'))
            .map_or("kastell.invalid", |(_, domain)| domain);
        Envelope {
            from: self.from.as_ref().map(mailbox),
            to: self.to.iter().map(mailbox).collect(),
            cc: self.cc.iter().map(mailbox).collect(),
            reply_to: self.reply_to.iter().map(mailbox).collect(),
            subject: self.subject.clone(),
            message_id: format!("{}@{domain}", uuid::Uuid::new_v4()),
            in_reply_to: self.in_reply_to.clone(),
            references: self.references.clone(),
            autocrypt: self.autocrypt.clone(),
            receipt_to: self.receipt_to().map(mailbox),
        }
    }

    /// The `Email/set` create object for this draft.
    pub fn to_email_object(&self, mailbox_id: &str, is_draft: bool) -> Value {
        let mut keywords = json!({ keyword::SEEN: true });
        if is_draft {
            keywords[keyword::DRAFT] = json!(true);
        }
        let mut email = json!({
            "mailboxIds": { mailbox_id: true },
            "keywords": keywords,
            "from": self.from.iter().collect::<Vec<_>>(),
            "to": self.to,
            "cc": self.cc,
            "bcc": self.bcc,
            "subject": self.subject,
            "bodyValues": {"body": {"value": self.body}},
        });
        let text_part = json!({"partId": "body", "type": "text/plain"});
        let body = match &self.html {
            Some(html) => {
                email["bodyValues"]["html"] = json!({"value": html});
                let html_part = json!({"partId": "html", "type": "text/html"});
                json!({"type": "multipart/alternative", "subParts": [text_part, html_part]})
            }
            None => text_part,
        };
        let shown = self.html.as_deref().map(crate::html::embedded_ids).unwrap_or_default();
        let mut embedded = Vec::new();
        let mut attached = Vec::new();
        for a in &self.attachments {
            let mut part =
                json!({"blobId": a.blob_id, "type": a.media_type, "name": a.name, "disposition": "attachment"});
            match a.cid.as_deref().filter(|cid| shown.contains(&content_id(cid))) {
                Some(cid) => {
                    part["disposition"] = json!("inline");
                    part["cid"] = json!(cid);
                    embedded.push(part);
                }
                None => attached.push(part),
            }
        }
        let with_parts = |body: Value, subtype: &str, parts: Vec<Value>| match parts.is_empty() {
            true => body,
            false => {
                let parts: Vec<Value> = std::iter::once(body).chain(parts).collect();
                json!({"type": format!("multipart/{subtype}"), "subParts": parts})
            }
        };
        if self.attachments.is_empty() && self.html.is_none() {
            email["textBody"] = json!([body]);
        } else {
            email["bodyStructure"] = with_parts(with_parts(body, "related", embedded), "mixed", attached);
        }
        if !self.reply_to.is_empty() {
            email["replyTo"] = json!(self.reply_to);
        }
        if !self.in_reply_to.is_empty() {
            email["inReplyTo"] = json!(self.in_reply_to);
        }
        if !self.references.is_empty() {
            email["references"] = json!(self.references);
        }
        if let Some(autocrypt) = &self.autocrypt {
            email["header:Autocrypt:asRaw"] = json!(format!(" {autocrypt}"));
        }
        if let Some(address) = self.receipt_to() {
            email["header:Disposition-Notification-To:asAddresses"] = json!([address]);
        }
        email
    }
}

fn attachments_of(email: &Email) -> Vec<Attachment> {
    email
        .attachments
        .iter()
        .filter_map(|part| {
            let name = part.name.as_deref().unwrap_or("attachment");
            let cid = part.cid.as_deref().map(|cid| cid.trim().trim_start_matches('<').trim_end_matches('>'));
            // It is written into the header of the part and into HTML again.
            let harmless =
                |cid: &&str| !cid.is_empty() && !cid.contains(|c: char| c.is_control() || " <>\"".contains(c));
            let cid = cid.filter(harmless).filter(|_| crate::html::can_embed(&part.media_type, part.size));
            Some(Attachment {
                cid: cid.map(str::to_owned),
                ..Attachment::new(part.blob_id.clone()?, name, &part.media_type, part.size)
            })
        })
        .collect()
}

/// The signature with the conventional "-- " separator, or nothing.
fn signature_block(identity: &Identity) -> String {
    let text = identity.text_signature.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    match text.or_else(|| html_signature(identity).map(|html| crate::html::to_text(&html))) {
        Some(signature) if !signature.is_empty() => format!("\n\n-- \n{signature}"),
        _ => String::new(),
    }
}

/// The signature as HTML: the HTML signature, or the text one marked up.
fn html_signature(identity: &Identity) -> Option<String> {
    identity.html_signature.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// The original's HTML, safe to send on (no scripts or styles), or its text
/// marked up.
fn original_html(original: &Email, text: &str) -> String {
    // The images of a decrypted message must not load anywhere: see
    // `reader::remote_images_of` in the desktop app.
    let images = match original.has_keyword(keyword::DECRYPTED) {
        true => crate::html::RemoteImages::Block,
        false => crate::html::RemoteImages::Allow,
    };
    match original.html() {
        Some(html) => crate::html::sanitize(&html, images).html,
        None => crate::richtext::text_to_html(text),
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Adds a prefix like "Re:" unless the subject already has one of `known`.
fn prefixed(prefix: &str, subject: &str, known: &[&str]) -> String {
    let lower = subject.trim_start().to_lowercase();
    if known.iter().any(|k| lower.starts_with(k)) { subject.to_owned() } else { format!("{prefix} {subject}") }
}

fn quote(text: &str) -> String {
    text.lines().map(|line| if line.is_empty() { ">\n".to_owned() } else { format!("> {line}\n") }).collect()
}

fn dedup(addresses: &mut Vec<Address>) {
    let mut seen = Vec::new();
    addresses.retain(|a| {
        let key = a.email.to_ascii_lowercase();
        if seen.contains(&key) {
            false
        } else {
            seen.push(key);
            true
        }
    });
}

/// Byte ranges of the entries of a comma or semicolon separated address
/// list. Separators inside quotes (`"Tews, Elena" <e@x.de>`) or angle
/// brackets don't count.
fn address_list_ranges(input: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let (mut start, mut quoted, mut angle, mut escaped) = (0, false, false, false);
    for (i, c) in input.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if quoted => escaped = true,
            '"' if !angle => quoted = !quoted,
            '<' if !quoted => angle = true,
            '>' if !quoted => angle = false,
            ',' | ';' if !quoted && !angle => {
                ranges.push(start..i);
                start = i + 1;
            }
            _ => {}
        }
    }
    ranges.push(start..input.len());
    ranges
}

/// Where the entry being typed at the end of an address field starts.
pub fn last_address_start(input: &str) -> usize {
    address_list_ranges(input).last().map_or(0, |range| range.start)
}

/// Splits an address list into its trimmed, non-empty entries. Besides
/// quotes, it keeps unquoted names like `Tews, Elena <e@x.de>` together, the
/// way Outlook and Microsoft 365 write "Last, First": a part without `@`
/// followed by a part with a name before `<…>` is one entry.
pub fn split_address_list(input: &str) -> Vec<&str> {
    let ranges = address_list_ranges(input);
    let mut parts: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < ranges.len() {
        let mut range = ranges[i].clone();
        let lone_name = |text: &str| !text.trim().is_empty() && !text.contains(['@', '<', '>', '"']);
        let named_address = |text: &str| text.find('<').is_some_and(|open| !text[..open].trim().is_empty());
        while i + 1 < ranges.len() && lone_name(&input[range.clone()]) && named_address(&input[ranges[i + 1].clone()]) {
            i += 1;
            range.end = ranges[i].end;
        }
        let part = input[range].trim();
        if !part.is_empty() {
            parts.push(part);
        }
        i += 1;
    }
    parts
}

/// Parses one entry such as `"Tews, Elena" <e@x.de>` or `bob@example.org`.
fn parse_address(part: &str) -> Option<Address> {
    let (name, email) = match (part.rfind('<'), part.rfind('>')) {
        (Some(open), Some(close)) if open < close => {
            let name = part[..open].trim();
            let name = match name.strip_prefix('"').and_then(|n| n.strip_suffix('"')) {
                Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\"),
                None => name.to_owned(),
            };
            let name = name.trim();
            (Some(name).filter(|n| !n.is_empty()).map(str::to_owned), part[open + 1..close].trim())
        }
        _ => (None, part),
    };
    let email = crate::account::EmailAddress::parse(email).ok()?;
    Some(Address { name, email: email.to_string() })
}

/// Parses a comma or semicolon separated list such as
/// `Ada <ada@example.org>, "Tews, Elena" <e@x.de>, bob@example.org`.
/// Returns the invalid parts as error.
pub fn parse_addresses(input: &str) -> Result<Vec<Address>, Vec<String>> {
    let mut addresses = Vec::new();
    let mut invalid = Vec::new();
    for part in split_address_list(input) {
        match parse_address(part) {
            Some(address) => addresses.push(address),
            None => invalid.push(part.to_owned()),
        }
    }
    if invalid.is_empty() { Ok(addresses) } else { Err(invalid) }
}

/// Parses what it can of an address list and leaves out invalid entries.
pub fn parse_valid_addresses(input: &str) -> Vec<Address> {
    split_address_list(input).into_iter().filter_map(parse_address).collect()
}

/// Takes the finished addresses out of an address field: those followed by a
/// separator, or with `all` also the last one. Returns them and the text that
/// stays in the field, which is what is still being typed and whatever is no
/// address. Without a finished address the text stays exactly as it is.
pub fn take_addresses(input: &str, all: bool) -> (Vec<Address>, String) {
    let (done, typing) = input.split_at(if all { input.len() } else { last_address_start(input) });
    let mut taken = Vec::new();
    let mut rest = Vec::new();
    for part in split_address_list(done) {
        match parse_address(part) {
            Some(address) => taken.push(address),
            None => rest.push(part),
        }
    }
    if taken.is_empty() {
        return (taken, input.to_owned());
    }
    if !all {
        // Keeps the separator after what is no address.
        rest.push(typing.trim_start());
    }
    (taken, rest.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_finished_addresses_out_of_a_field() {
        let take = |input: &str, all: bool| {
            let (taken, rest) = take_addresses(input, all);
            (taken.iter().map(|a| crate::model::format_addresses(std::slice::from_ref(a))).collect::<Vec<_>>(), rest)
        };
        let is =
            |taken: &[&str], rest: &str| (taken.iter().map(|t| t.to_string()).collect::<Vec<_>>(), rest.to_owned());
        assert_eq!(take("bob@x.de", false), is(&[], "bob@x.de"), "still being typed");
        assert_eq!(take("bob@x.de", true), is(&["bob@x.de"], ""));
        assert_eq!(take("bob@x.de,", false), is(&["bob@x.de"], ""));
        assert_eq!(take("bob@x.de; Ada <ada@x.de>, Eri", false), is(&["bob@x.de", "Ada <ada@x.de>"], "Eri"));
        // What is no address is never dropped.
        assert_eq!(take("kaputt, ", false), is(&[], "kaputt, "));
        assert_eq!(take("kaputt, bob@x.de, Eri", false), is(&["bob@x.de"], "kaputt, Eri"));
        assert_eq!(take("kaputt, bob@x.de,", false), is(&["bob@x.de"], "kaputt, "));
        assert_eq!(take("kaputt, bob@x.de", true), is(&["bob@x.de"], "kaputt"));
        // A comma inside a name does not end an address.
        assert_eq!(take("Tews,", false), is(&[], "Tews,"));
        assert_eq!(take("Tews, Elena <e@x.de>", false), is(&[], "Tews, Elena <e@x.de>"));
        assert_eq!(take("Tews, Elena <e@x.de>,", false), is(&["\"Tews, Elena\" <e@x.de>"], ""));
        assert_eq!(take("\"Tews, Elena\" <e@x.de>", true), is(&["\"Tews, Elena\" <e@x.de>"], ""));
        assert_eq!(take("bob@x.de, Tews, Elena <e@x.de>", false), is(&["bob@x.de"], "Tews, Elena <e@x.de>"));
    }

    #[test]
    fn answers_carry_no_remote_images_of_decrypted_mail() {
        let email = |keywords: Value| -> Email {
            serde_json::from_value(json!({
                "id": "1", "keywords": keywords, "htmlBody": [{"partId": "h", "type": "text/html"}],
                "bodyValues": {"h": {"value": "<p>Hi <img src=\"https://evil.example/?Hi\"></p>"}}
            }))
            .unwrap()
        };
        let identity: Identity =
            serde_json::from_value(json!({"id": "i", "name": "Ada", "email": "ada@example.org"})).unwrap();
        let texts = QuoteTexts { reply_header: "{name}".into(), forward_header: "Fwd".into() };
        let html = |email: &Email| {
            let reply = Draft::reply(email, &identity, false, &texts, "today").html.unwrap();
            reply + &Draft::forward(email, &identity, &texts).html.unwrap()
        };
        assert_eq!(html(&email(json!({}))).matches("evil.example").count(), 2);
        let decrypted = html(&email(json!({keyword::DECRYPTED: true})));
        assert!(!decrypted.contains("evil.example") && decrypted.contains("Hi"), "{decrypted}");
    }

    #[test]
    fn encrypted_drafts_go_on_encrypted() {
        let identity: Identity =
            serde_json::from_value(json!({"id": "i", "name": "Ada", "email": "ada@example.org"})).unwrap();
        let draft = |keywords: Value| {
            let email: Email = serde_json::from_value(json!({"id": "1", "keywords": keywords})).unwrap();
            let draft = Draft::from_saved(&email, std::slice::from_ref(&identity)).unwrap();
            (draft.encrypt, draft.sign, draft.smime)
        };
        assert_eq!(draft(json!({})), (false, false, false));
        assert_eq!(draft(json!({keyword::DECRYPTED: true})), (true, true, false));
        assert_eq!(draft(json!({keyword::DECRYPTED: true, keyword::SMIME: true})), (true, true, true));
    }

    #[test]
    fn the_readable_text_shows_where_links_lead() {
        let draft = Draft {
            body: "harmless".into(),
            html: Some("<p>Hello <a href=\"https://evil.example/\">bank</a></p>".into()),
            ..Draft::default()
        };
        assert!(draft.readable_text().contains("https://evil.example/"), "{}", draft.readable_text());
        assert_eq!(Draft { body: " Text\n".into(), ..Draft::default() }.readable_text(), "Text");
    }

    fn identity() -> Identity {
        serde_json::from_value(json!({
            "id": "i1", "name": "Martin", "email": "martin@example.org",
            "textSignature": "Martin Schillinger\nKastell"
        }))
        .unwrap()
    }

    #[test]
    fn answers_go_to_the_reply_to_of_the_identity() {
        let mut identity = identity();
        identity.reply_to = Some(vec![Address { name: Some("Team".into()), email: "team@example.org".into() }]);
        let mut draft = Draft::new(&identity);
        draft.to = vec![Address { name: None, email: "bea@example.org".into() }];
        draft.subject = "Hallo".into();
        assert_eq!(draft.reply_to, identity.reply_to.clone().unwrap());
        let object = draft.to_email_object("drafts", true);
        assert_eq!(object["replyTo"], json!([{"name": "Team", "email": "team@example.org"}]));
        let envelope = draft.mime_envelope();
        let content = crate::crypto::pgp_mime::Content { text: "Hi".into(), ..Default::default() };
        let raw = crate::crypto::pgp_mime::build_plain(&envelope, &content, &[]).unwrap();
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.contains("Reply-To: \"Team\" <team@example.org>"), "{raw}");
        assert!(Draft::new(&self::identity()).to_email_object("d", true).get("replyTo").is_none());
    }

    fn texts() -> QuoteTexts {
        QuoteTexts {
            reply_header: "Am {date} schrieb {name}:".into(),
            forward_header: "---------- Weitergeleitete Nachricht ----------".into(),
        }
    }

    fn original() -> Email {
        serde_json::from_value(json!({
            "id": "e1",
            "messageId": ["m1@example.org"],
            "references": ["m0@example.org"],
            "from": [{"name": "Ada", "email": "ada@example.org"}],
            "to": [{"email": "martin@example.org"}, {"name": "Bob", "email": "bob@example.org"}],
            "cc": [{"email": "carol@example.org"}, {"email": "BOB@example.org"}],
            "subject": "Plan",
            "textBody": [{"partId": "1", "type": "text/plain"}],
            "bodyValues": {"1": {"value": "Zeile 1\n\nZeile 2"}},
            "attachments": [{"blobId": "b1", "name": "plan.pdf", "type": "application/pdf", "size": 10}]
        }))
        .unwrap()
    }

    #[test]
    fn new_draft_has_sender_and_signature() {
        let draft = Draft::new(&identity());
        assert_eq!(draft.from.as_ref().unwrap().email, "martin@example.org");
        assert_eq!(draft.body, "\n\n-- \nMartin Schillinger\nKastell");
    }

    #[test]
    fn reply_goes_to_sender_and_quotes() {
        let draft = Draft::reply(&original(), &identity(), false, &texts(), "16.12.2026");
        assert_eq!(draft.to.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(), ["ada@example.org"]);
        assert!(draft.cc.is_empty());
        assert_eq!(draft.subject, "Re: Plan");
        assert_eq!(draft.in_reply_to, ["m1@example.org"]);
        assert_eq!(draft.references, ["m0@example.org", "m1@example.org"]);
        assert!(draft.body.contains("Am 16.12.2026 schrieb Ada:\n> Zeile 1\n>\n> Zeile 2\n"));
        assert!(draft.body.ends_with("-- \nMartin Schillinger\nKastell"), "signature below the quote");
    }

    #[test]
    fn reply_all_copies_others_once_without_self() {
        let draft = Draft::reply(&original(), &identity(), true, &texts(), "x");
        let cc: Vec<_> = draft.cc.iter().map(|a| a.email.to_lowercase()).collect();
        assert_eq!(cc, ["bob@example.org", "carol@example.org"]);
    }

    #[test]
    fn reply_keeps_existing_prefix_and_uses_reply_to() {
        let mut mail = original();
        mail.subject = Some("AW: Plan".into());
        mail.reply_to = Some(vec![Address { name: None, email: "list@example.org".into() }]);
        let draft = Draft::reply(&mail, &identity(), false, &texts(), "x");
        assert_eq!(draft.subject, "AW: Plan");
        assert_eq!(draft.to[0].email, "list@example.org");
    }

    #[test]
    fn forward_keeps_attachments() {
        let draft = Draft::forward(&original(), &identity(), &texts());
        assert_eq!(draft.subject, "Fwd: Plan");
        assert!(draft.to.is_empty());
        assert_eq!(draft.attachments[0].blob_id, "b1");
        assert!(draft.body.contains("Weitergeleitete Nachricht"));
        assert!(draft.body.contains("From: Ada <ada@example.org>"));
    }

    #[test]
    fn email_object_has_parts_and_threading_headers() {
        let mut draft = Draft::reply(&original(), &identity(), false, &texts(), "x");
        let simple = draft.to_email_object("drafts", true);
        assert_eq!(simple["keywords"]["$draft"], true);
        assert_eq!(simple["textBody"][0]["partId"], "body");
        assert_eq!(simple["inReplyTo"][0], "m1@example.org");

        draft.attachments.push(Attachment::new("b9", "x.txt", "text/plain", 1));
        let multi = draft.to_email_object("sent", false);
        assert!(multi["keywords"].get("$draft").is_none());
        assert_eq!(multi["bodyStructure"]["type"], "multipart/mixed");
        assert_eq!(multi["bodyStructure"]["subParts"][1]["blobId"], "b9");
    }

    /// Only an image that the text shows stands inline: anything else would
    /// be hidden from the recipients.
    #[test]
    fn images_in_the_text_go_along_with_the_html() {
        let image = |blob: &str, cid: &str| Attachment {
            cid: Some(cid.into()),
            ..Attachment::new(blob, "foto.png", "image/png", 10)
        };
        let mut draft = Draft::new(&identity());
        draft.html = Some("<div><img src=\"cid:Foto%401\"></div>".into());
        draft.attachments = vec![image("b1", "foto@1")];
        let object = draft.to_email_object("drafts", true);
        let related = &object["bodyStructure"];
        assert_eq!(related["type"], "multipart/related");
        assert_eq!(related["subParts"][0]["type"], "multipart/alternative");
        assert_eq!(
            related["subParts"][1],
            json!({"blobId": "b1", "type": "image/png", "name": "foto.png", "disposition": "inline", "cid": "foto@1"})
        );

        draft.attachments.push(image("b2", "geloescht@1"));
        draft.attachments.push(Attachment::new("b3", "plan.pdf", "application/pdf", 10));
        let object = draft.to_email_object("drafts", true);
        let mixed = &object["bodyStructure"];
        assert_eq!(mixed["type"], "multipart/mixed");
        assert_eq!(mixed["subParts"][0], *related);
        for (index, blob) in [(1, "b2"), (2, "b3")] {
            assert_eq!(mixed["subParts"][index]["blobId"], blob);
            assert_eq!(mixed["subParts"][index]["disposition"], "attachment");
            assert!(mixed["subParts"][index].get("cid").is_none());
        }

        // Without HTML nothing can show them.
        draft.html = None;
        let object = draft.to_email_object("drafts", true);
        assert!(!object.to_string().contains("inline"), "{object}");
    }

    #[test]
    fn saved_drafts_and_forwards_keep_images_in_the_text() {
        let mut mail = original();
        mail.html_body = vec![serde_json::from_value(json!({"partId": "2", "type": "text/html"})).unwrap()];
        let html = "<p>Schau: <img src=\"cid:foto@1\"></p>";
        mail.body_values.insert("2".into(), serde_json::from_value(json!({"value": html})).unwrap());
        mail.attachments = serde_json::from_value(json!([
            {"blobId": "b1", "name": "foto.png", "type": "image/png", "size": 10, "cid": "<foto@1>"},
            {"blobId": "b2", "name": "x.svg", "type": "image/svg+xml", "size": 10, "cid": "svg@1"},
            {"blobId": "b3", "name": "y.png", "type": "image/png", "size": 10, "cid": "a\"><b>\r\nX: y"},
            {"blobId": "b4", "name": "z.pdf", "type": "application/pdf", "size": 10, "cid": "pdf@1"},
        ]))
        .unwrap();
        let saved = Draft::from_saved(&mail, &[identity()]).unwrap();
        let forward = Draft::forward(&mail, &identity(), &texts());
        for draft in [&saved, &forward] {
            let cids: Vec<_> = draft.attachments.iter().map(|a| a.cid.as_deref()).collect();
            assert_eq!(cids, [Some("foto@1"), None, None, None]);
            let object = draft.to_email_object("drafts", true);
            assert_eq!(object["bodyStructure"]["subParts"][0]["subParts"][1]["cid"], "foto@1", "{object}");
        }
        // A draft kept on this device, also by an older version of Kastell.
        let mut kept = serde_json::to_value(&saved.attachments).unwrap();
        assert_eq!(serde_json::from_value::<Vec<Attachment>>(kept.clone()).unwrap()[0].cid.as_deref(), Some("foto@1"));
        kept[0].as_object_mut().unwrap().remove("cid");
        assert_eq!(serde_json::from_value::<Vec<Attachment>>(kept).unwrap()[0].cid, None);
    }

    #[test]
    fn continues_a_saved_draft() {
        let mut saved = original();
        saved.from = Some(vec![Address { name: None, email: "MARTIN@example.org".into() }]);
        saved.bcc = Some(vec![Address { name: None, email: "archiv@example.org".into() }]);
        let other: Identity = serde_json::from_value(json!({"id": "i0", "email": "other@example.org"})).unwrap();
        let draft = Draft::from_saved(&saved, &[other, identity()]).unwrap();
        assert_eq!(draft.identity_id, "i1");
        assert_eq!(draft.saved_as.as_deref(), Some("e1"));
        assert_eq!(draft.body, "Zeile 1\n\nZeile 2");
        assert_eq!(draft.bcc[0].email, "archiv@example.org");
        assert_eq!(draft.attachments.len(), 1);
        assert!(Draft::from_saved(&saved, &[]).is_none());
    }

    #[test]
    fn html_signature_and_html_original_make_an_html_reply() {
        let mut identity = identity();
        identity.text_signature = None;
        identity.html_signature = Some("<div><b>Martin</b></div>".into());
        let draft = Draft::new(&identity);
        assert_eq!(draft.body, "\n\n-- \nMartin");
        assert_eq!(
            draft.html.as_deref(),
            Some("<div><br></div><div><br></div><div>--&nbsp;</div><div><b>Martin</b></div>")
        );

        let mut mail = original();
        mail.html_body = vec![serde_json::from_value(json!({"partId": "2", "type": "text/html"})).unwrap()];
        mail.body_values.insert(
            "2".into(),
            serde_json::from_value(json!({"value": "<p>Zeile <i>1</i></p><script>x()</script>"})).unwrap(),
        );
        let reply = Draft::reply(&mail, &self::identity(), false, &texts(), "16.12.2026");
        let html = reply.html.as_deref().unwrap();
        assert!(html.contains("<div>Am 16.12.2026 schrieb Ada:</div><blockquote"), "{html}");
        assert!(html.contains("<i>1</i>") && !html.contains("script"), "{html}");
        assert!(html.ends_with("<div>--&nbsp;</div><div>Martin Schillinger</div><div>Kastell</div>"), "{html}");
        let doc = crate::richtext::Document::from_html(html);
        assert!(doc.blocks.iter().any(|b| b.quote == 1 && b.text == "Zeile 1"));

        // A plain reply to a plain message stays plain.
        assert!(Draft::reply(&original(), &self::identity(), false, &texts(), "x").html.is_none());
    }

    #[test]
    fn html_goes_along_as_alternative_and_text_is_prepended_to_both() {
        let mut draft = Draft::new(&identity());
        draft.html = Some("<div>Hallo</div>".into());
        draft.prepend_text("Oben\n");
        assert_eq!(draft.html.as_deref(), Some("<div>Oben</div><div>Hallo</div>"));
        assert!(draft.body.starts_with("Oben\n\n-- "));
        let email = draft.to_email_object("drafts", true);
        assert_eq!(email["bodyStructure"]["type"], "multipart/alternative");
        assert_eq!(email["bodyStructure"]["subParts"][1]["type"], "text/html");
        assert_eq!(email["bodyValues"]["html"]["value"], "<div>Oben</div><div>Hallo</div>");
        draft.attachments.push(Attachment::new("b", "a", "text/plain", 1));
        let email = draft.to_email_object("drafts", true);
        assert_eq!(email["bodyStructure"]["subParts"][0]["type"], "multipart/alternative");
    }

    #[test]
    fn parses_address_lists() {
        let parsed =
            parse_addresses("Ada Lovelace <ada@example.org>; bob@example.org, \"Carol\" <c@example.org>").unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].name.as_deref(), Some("Ada Lovelace"));
        assert_eq!(parsed[2].name.as_deref(), Some("Carol"));
        assert_eq!(parse_addresses("  ").unwrap(), vec![]);
        assert_eq!(parse_addresses("ok@example.org, kaputt").unwrap_err(), ["kaputt"]);
    }

    #[test]
    fn names_with_commas_stay_together() {
        let tews = Address { name: Some("Tews, Elena".into()), email: "E.Tews@example.org".into() };
        // As Microsoft 365 writes it, unquoted, and as Kastell formats it.
        for input in ["Tews, Elena <E.Tews@example.org>", "\"Tews, Elena\" <E.Tews@example.org>"] {
            assert_eq!(parse_addresses(input).unwrap(), std::slice::from_ref(&tews), "{input}");
        }
        let list = parse_addresses("Tews, Elena <E.Tews@example.org>; bob@example.org, Muster, Erika <e@example.org>")
            .unwrap();
        let names: Vec<_> = list.iter().map(|a| a.name.as_deref()).collect();
        assert_eq!(names, [Some("Tews, Elena"), None, Some("Muster, Erika")]);
        let quoted = Address { name: Some("Ada \"Countess\", Lovelace".into()), email: "ada@example.org".into() };
        let round_trip = crate::model::format_addresses(&[tews.clone(), quoted.clone()]);
        assert_eq!(parse_addresses(&round_trip).unwrap(), [tews, quoted]);
        assert_eq!(parse_addresses("a@example.org, <b@example.org>").unwrap().len(), 2);
        assert_eq!(parse_addresses("kaputt, a@example.org").unwrap_err(), ["kaputt"]);
        assert_eq!(parse_valid_addresses("kaputt, Tews, Elena <e@example.org>").len(), 1);
        assert_eq!(last_address_start("\"Tews, El"), 0);
        assert_eq!(last_address_start("\"Tews, Elena\" <e@example.org>, b"), 30);
    }
}
