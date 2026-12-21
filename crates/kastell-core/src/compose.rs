//! Building new messages, replies and forwards. Pure functions, no network.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{Address, Email, Identity, keyword};

/// An attachment that has been uploaded (or already exists on the server).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    pub blob_id: String,
    pub name: String,
    pub media_type: String,
    pub size: u64,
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
        if self.attachments.is_empty() && self.html.is_none() {
            email["textBody"] = json!([body]);
        } else if self.attachments.is_empty() {
            email["bodyStructure"] = body;
        } else {
            let mut parts = vec![body];
            parts.extend(self.attachments.iter().map(
                |a| json!({"blobId": a.blob_id, "type": a.media_type, "name": a.name, "disposition": "attachment"}),
            ));
            email["bodyStructure"] = json!({"type": "multipart/mixed", "subParts": parts});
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
        email
    }
}

fn attachments_of(email: &Email) -> Vec<Attachment> {
    email
        .attachments
        .iter()
        .filter_map(|part| {
            Some(Attachment {
                blob_id: part.blob_id.clone()?,
                name: part.name.clone().unwrap_or_else(|| "attachment".into()),
                media_type: part.media_type.clone(),
                size: part.size,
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
    match original.html() {
        Some(html) => crate::html::sanitize(&html, crate::html::RemoteImages::Allow).html,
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

/// Parses a comma or semicolon separated list such as
/// `Ada <ada@example.org>, bob@example.org`. Returns the invalid parts as error.
pub fn parse_addresses(input: &str) -> Result<Vec<Address>, Vec<String>> {
    let mut addresses = Vec::new();
    let mut invalid = Vec::new();
    for part in input.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let (name, email) = match (part.rfind('<'), part.rfind('>')) {
            (Some(open), Some(close)) if open < close => {
                let name = part[..open].trim().trim_matches('"').trim();
                (Some(name).filter(|n| !n.is_empty()).map(str::to_owned), part[open + 1..close].trim())
            }
            _ => (None, part),
        };
        match crate::account::EmailAddress::parse(email) {
            Ok(valid) => addresses.push(Address { name, email: valid.to_string() }),
            Err(_) => invalid.push(part.to_owned()),
        }
    }
    if invalid.is_empty() { Ok(addresses) } else { Err(invalid) }
}

#[cfg(test)]
mod tests {
    use super::*;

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

        draft.attachments.push(Attachment {
            blob_id: "b9".into(),
            name: "x.txt".into(),
            media_type: "text/plain".into(),
            size: 1,
        });
        let multi = draft.to_email_object("sent", false);
        assert!(multi["keywords"].get("$draft").is_none());
        assert_eq!(multi["bodyStructure"]["type"], "multipart/mixed");
        assert_eq!(multi["bodyStructure"]["subParts"][1]["blobId"], "b9");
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
        draft.attachments.push(Attachment {
            blob_id: "b".into(),
            name: "a".into(),
            media_type: "text/plain".into(),
            size: 1,
        });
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
}
