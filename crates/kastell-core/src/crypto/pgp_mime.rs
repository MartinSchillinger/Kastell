//! PGP/MIME (RFC 3156): building signed or encrypted messages and opening
//! them again.
//!
//! Encrypted messages carry their real subject and recipients inside the
//! encrypted part ("protected headers", as Thunderbird writes them); the
//! outer subject only says `...`.

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address as BuilderAddress;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::message_id::MessageId;
use mail_builder::headers::raw::Raw;
use mail_builder::headers::text::Text;
use mail_builder::mime::MimePart;
use mail_parser::{MessageParser, MessagePart};

use super::SignatureStatus;
use super::openpgp::{self, Certificate, SecretKey};
use super::smime::{self, SmimeCertificate, SmimeIdentity};
use crate::html::content_id;
use crate::{Error, Result};

/// The subject that replaces the real one outside the encryption.
pub const HIDDEN_SUBJECT: &str = "...";

/// A mailbox in a header, such as `Jane Doe <jane@example.org>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub name: Option<String>,
    pub email: String,
}

impl Mailbox {
    pub fn new(name: Option<&str>, email: &str) -> Self {
        Self { name: name.filter(|name| !name.trim().is_empty()).map(str::to_owned), email: email.to_owned() }
    }

    fn builder(&self) -> BuilderAddress<'_> {
        BuilderAddress::new_address(self.name.as_deref(), self.email.as_str())
    }
}

fn address_list(mailboxes: &[Mailbox]) -> BuilderAddress<'_> {
    BuilderAddress::new_list(mailboxes.iter().map(Mailbox::builder).collect())
}

/// The headers of an outgoing message. Bcc recipients are not written into
/// the message; the submission envelope carries them.
#[derive(Debug, Clone, Default)]
pub struct Envelope {
    pub from: Option<Mailbox>,
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
    pub reply_to: Vec<Mailbox>,
    pub subject: String,
    /// Without angle brackets, such as `uuid@example.org`.
    pub message_id: String,
    pub in_reply_to: Vec<String>,
    pub references: Vec<String>,
    /// The raw value of an Autocrypt header to add, already folded.
    pub autocrypt: Option<String>,
    /// Who wants a read receipt.
    pub receipt_to: Option<Mailbox>,
}

/// A file attached to an outgoing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub media_type: String,
    /// The Content-ID by which the HTML can show it as an image in the text.
    pub cid: Option<String>,
    pub data: Vec<u8>,
}

/// The content of an outgoing message.
#[derive(Debug, Clone, Default)]
pub struct Content {
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
}

/// How a message is protected.
pub enum Protection<'a> {
    /// Signed in clear text (multipart/signed).
    Sign { key: &'a SecretKey, passphrase: &'a str },
    /// Encrypted to the recipients (and the sender), and signed when a
    /// signer is given (multipart/encrypted).
    Encrypt { recipients: &'a [&'a Certificate], signer: Option<(&'a SecretKey, &'a str)> },
    /// Signed with S/MIME in clear text (multipart/signed).
    SmimeSign { identity: &'a SmimeIdentity },
    /// Encrypted with S/MIME (application/pkcs7-mime), signed inside when a
    /// signer is given. The subject stays visible, as most S/MIME clients
    /// do not read protected headers.
    SmimeEncrypt { recipients: &'a [&'a SmimeCertificate], signer: Option<&'a SmimeIdentity> },
}

/// The keys to open messages with.
#[derive(Default, Clone, Copy)]
pub struct Keys<'a> {
    /// OpenPGP secret keys with their passphrases.
    pub pgp: &'a [(&'a SecretKey, &'a str)],
    /// Known OpenPGP certificates, for checking signatures.
    pub known: &'a [&'a Certificate],
    /// The user's S/MIME identities.
    pub smime: &'a [&'a SmimeIdentity],
    /// CAs the user trusts on top of the Mozilla roots.
    pub trusted: &'a [&'a SmimeCertificate],
}

/// A multipart/signed entity with an S/MIME signature.
fn smime_signed(entity: Vec<u8>, identity: &SmimeIdentity) -> Result<MimePart<'static>> {
    let signature = identity.sign_detached(&entity)?;
    Ok(MimePart::new(
        ContentType::new("multipart/signed")
            .attribute("protocol", "application/pkcs7-signature")
            .attribute("micalg", "sha-256"),
        vec![
            MimePart::raw(entity),
            MimePart::new(ContentType::new("application/pkcs7-signature").attribute("name", "smime.p7s"), signature)
                .header("Content-Description", Text::new("S/MIME Cryptographic Signature"))
                .attachment("smime.p7s"),
        ],
    ))
}

/// The MIME entity with the content, before signing or encryption.
fn content_entity(envelope: &Envelope, content: &Content, protected_headers: bool) -> Vec<u8> {
    // Only the outermost part carries the protected-headers marker.
    let top = |media_type: &'static str, text: bool| {
        let mut ct = ContentType::new(media_type);
        if text {
            ct = ct.attribute("charset", "utf-8");
        }
        if protected_headers { ct.attribute("protected-headers", "v1") } else { ct }
    };
    let shown = content.html.as_deref().map(crate::html::embedded_ids).unwrap_or_default();
    let is_embedded = |a: &&Attachment| a.cid.as_deref().is_some_and(|cid| shown.contains(&content_id(cid)));
    let (embedded, attached): (Vec<_>, Vec<_>) = content.attachments.iter().partition(is_embedded);
    let has_attachments = !attached.is_empty();
    let body = match &content.html {
        Some(html) => MimePart::new(
            if has_attachments || !embedded.is_empty() {
                ContentType::new("multipart/alternative")
            } else {
                top("multipart/alternative", false)
            },
            vec![MimePart::new("text/plain", content.text.as_str()), MimePart::new("text/html", html.as_str())],
        ),
        None if has_attachments => MimePart::new("text/plain", content.text.as_str()),
        None => MimePart::new(top("text/plain", true), content.text.as_str()),
    };
    let body = if embedded.is_empty() {
        body
    } else {
        let mut parts = vec![body];
        parts.extend(embedded.into_iter().map(|image| {
            let disposition = ContentType::new("inline").attribute("filename", image.name.as_str());
            MimePart::new(image.media_type.as_str(), image.data.as_slice())
                .header("Content-Disposition", disposition)
                .cid(image.cid.as_deref().unwrap_or_default())
        }));
        let related =
            if has_attachments { ContentType::new("multipart/related") } else { top("multipart/related", false) };
        MimePart::new(related.attribute("type", "multipart/alternative"), parts)
    };
    let mut entity = if has_attachments {
        let mut parts = vec![body];
        parts.extend(attached.into_iter().map(|attachment| {
            MimePart::new(attachment.media_type.as_str(), attachment.data.as_slice())
                .attachment(attachment.name.as_str())
        }));
        MimePart::new(top("multipart/mixed", false), parts)
    } else {
        body
    };
    if protected_headers {
        entity = protect(entity, envelope);
    }
    let mut out = Vec::new();
    entity.write_part(&mut out);
    out
}

/// Copies the real headers into the entity (draft-autocrypt-lamps-protected-headers).
fn protect<'a>(entity: MimePart<'a>, envelope: &'a Envelope) -> MimePart<'a> {
    let mut entity = entity.header("Subject", Text::new(envelope.subject.as_str()));
    if let Some(from) = &envelope.from {
        entity = entity.header("From", from.builder());
    }
    if !envelope.to.is_empty() {
        entity = entity.header("To", address_list(&envelope.to));
    }
    if !envelope.cc.is_empty() {
        entity = entity.header("Cc", address_list(&envelope.cc));
    }
    entity.header("Message-ID", MessageId::new(envelope.message_id.as_str()))
}

/// Builds a complete RFC 5322 message, signed or encrypted with PGP/MIME.
pub fn build(envelope: &Envelope, content: &Content, protection: Protection<'_>) -> Result<Vec<u8>> {
    build_with_bcc(envelope, content, protection, &[])
}

/// Like [`build`], for a draft: `bcc` is written into the message.
pub fn build_with_bcc(
    envelope: &Envelope,
    content: &Content,
    protection: Protection<'_>,
    bcc: &[Mailbox],
) -> Result<Vec<u8>> {
    // Only OpenPGP messages hide the subject (see Protection::SmimeEncrypt).
    let encrypt = matches!(protection, Protection::Encrypt { .. });
    let entity = content_entity(envelope, content, encrypt);
    let body = match protection {
        Protection::Sign { key, passphrase } => {
            let signature = key.sign_detached(&entity, passphrase)?;
            MimePart::new(
                ContentType::new("multipart/signed")
                    .attribute("micalg", "pgp-sha256")
                    .attribute("protocol", "application/pgp-signature"),
                vec![
                    MimePart::raw(entity),
                    MimePart::new(
                        ContentType::new("application/pgp-signature").attribute("name", "signature.asc"),
                        signature,
                    )
                    .header("Content-Description", Text::new("OpenPGP digital signature"))
                    .attachment("signature.asc"),
                ],
            )
        }
        Protection::Encrypt { recipients, signer } => {
            let encrypted = openpgp::encrypt(&entity, recipients, signer)?;
            MimePart::new(
                ContentType::new("multipart/encrypted").attribute("protocol", "application/pgp-encrypted"),
                vec![
                    MimePart::new("application/pgp-encrypted", "Version: 1\r\n")
                        .header("Content-Description", Text::new("PGP/MIME version identification")),
                    MimePart::new(
                        ContentType::new("application/octet-stream").attribute("name", "encrypted.asc"),
                        encrypted,
                    )
                    .header("Content-Description", Text::new("OpenPGP encrypted message"))
                    .inline()
                    .header("Content-Disposition", ContentType::new("inline").attribute("filename", "encrypted.asc")),
                ],
            )
        }
        Protection::SmimeSign { identity } => smime_signed(entity, identity)?,
        Protection::SmimeEncrypt { recipients, signer } => {
            let inner = match signer {
                Some(identity) => {
                    let mut out = Vec::new();
                    smime_signed(entity, identity)?.write_part(&mut out);
                    out
                }
                None => entity,
            };
            let encrypted = smime::encrypt(&inner, recipients)?;
            MimePart::new(
                ContentType::new("application/pkcs7-mime")
                    .attribute("smime-type", "enveloped-data")
                    .attribute("name", "smime.p7m"),
                encrypted,
            )
            .header("Content-Description", Text::new("S/MIME Encrypted Message"))
            .attachment("smime.p7m")
        }
    };
    finish(envelope, body, encrypt, bcc)
}

/// Builds a complete RFC 5322 message without protection, for servers that
/// take whole messages (SMTP, IMAP APPEND). `bcc` is written into the
/// message only for saved drafts; the SMTP envelope carries it otherwise.
pub fn build_plain(envelope: &Envelope, content: &Content, bcc: &[Mailbox]) -> Result<Vec<u8>> {
    finish(envelope, MimePart::raw(content_entity(envelope, content, false)), false, bcc)
}

/// The message around `body`, with the envelope's headers.
fn finish(envelope: &Envelope, body: MimePart<'_>, hide_subject: bool, bcc: &[Mailbox]) -> Result<Vec<u8>> {
    let mut message = MessageBuilder::new()
        .subject(if hide_subject { HIDDEN_SUBJECT } else { envelope.subject.as_str() })
        .message_id(envelope.message_id.as_str())
        .body(body);
    if !bcc.is_empty() {
        message = message.bcc(address_list(bcc));
    }
    if let Some(from) = &envelope.from {
        message = message.from(from.builder());
    }
    if !envelope.to.is_empty() {
        message = message.to(address_list(&envelope.to));
    }
    if !envelope.cc.is_empty() {
        message = message.cc(address_list(&envelope.cc));
    }
    if !envelope.reply_to.is_empty() {
        message = message.reply_to(address_list(&envelope.reply_to));
    }
    if !envelope.in_reply_to.is_empty() {
        message = message.in_reply_to(envelope.in_reply_to.iter().map(String::as_str).collect::<Vec<_>>());
    }
    if !envelope.references.is_empty() {
        message = message.references(envelope.references.iter().map(String::as_str).collect::<Vec<_>>());
    }
    if let Some(autocrypt) = &envelope.autocrypt {
        message = message.header("Autocrypt", Raw::new(autocrypt.as_str()));
    }
    if let Some(address) = &envelope.receipt_to {
        message = message.header("Disposition-Notification-To", address.builder());
    }
    message.write_to_vec().map_err(Error::from)
}

/// A file found in an opened message.
pub type OpenedAttachment = Attachment;

/// The readable content of a signed or encrypted message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub encrypted: bool,
    pub signature: SignatureStatus,
    /// The protected subject, when the sender hid the real one.
    pub subject: Option<String>,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<OpenedAttachment>,
    /// Certificates that came with an S/MIME signature, signer first.
    pub certificates: Vec<SmimeCertificate>,
    /// Whether S/MIME (rather than OpenPGP) protects the message.
    pub smime: bool,
}

/// Whether a raw message uses PGP/MIME or carries an inline PGP message.
#[cfg(test)]
fn is_protected(raw: &[u8]) -> bool {
    let Some(message) = MessageParser::default().parse(raw) else { return false };
    let root = message.root_part();
    signed_parts(&root).is_some()
        || encrypted_part(&root).is_some()
        || smime_part(&root).is_some()
        || message.body_text(0).is_some_and(|text| text.contains(INLINE_START))
}

const INLINE_START: &str = "-----BEGIN PGP MESSAGE-----";

fn is_type(part: &MessagePart<'_>, ctype: &str, subtype: &str) -> bool {
    part.content_type().is_some_and(|ct| {
        ct.ctype().eq_ignore_ascii_case(ctype) && ct.subtype().is_some_and(|sub| sub.eq_ignore_ascii_case(subtype))
    })
}

fn protocol(part: &MessagePart<'_>) -> Option<String> {
    part.content_type().and_then(|ct| ct.attribute("protocol")).map(str::to_ascii_lowercase)
}

/// How a multipart/signed part is signed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    OpenPgp,
    Smime,
}

/// The signed entity and the signature of a multipart/signed part.
fn signed_parts<'m>(part: &MessagePart<'m>) -> Option<(MessagePart<'m>, MessagePart<'m>, Scheme)> {
    if !is_type(part, "multipart", "signed") {
        return None;
    }
    let scheme = match protocol(part).as_deref() {
        Some("application/pgp-signature") => Scheme::OpenPgp,
        Some("application/pkcs7-signature" | "application/x-pkcs7-signature") => Scheme::Smime,
        _ => return None,
    };
    let mut children = part.children();
    Some((children.next()?, children.next()?, scheme))
}

/// An S/MIME body: encrypted (enveloped-data) or signed with the content
/// inside (signed-data).
fn smime_part<'m>(part: &MessagePart<'m>) -> Option<Vec<u8>> {
    let pkcs7 = is_type(part, "application", "pkcs7-mime") || is_type(part, "application", "x-pkcs7-mime");
    let p7m_file = is_type(part, "application", "octet-stream")
        && part.attachment_name().is_some_and(|name| name.to_ascii_lowercase().ends_with(".p7m"));
    (pkcs7 || p7m_file).then(|| part.decoded().into_owned())
}

/// The encrypted payload of a multipart/encrypted part.
fn encrypted_part<'m>(part: &MessagePart<'m>) -> Option<MessagePart<'m>> {
    if !is_type(part, "multipart", "encrypted") || protocol(part).as_deref() != Some("application/pgp-encrypted") {
        return None;
    }
    part.children().nth(1)
}

/// Opens a signed or encrypted message: decrypts it with the user's keys
/// and checks the signature against the known certificates. Returns
/// `None` for a message without PGP protection.
pub fn open(raw: &[u8], keys: &[(&SecretKey, &str)], known: &[&Certificate]) -> Result<Option<Opened>> {
    open_with(raw, &Keys { pgp: keys, known, ..Keys::default() })
}

/// Opens an OpenPGP or S/MIME message (see [`open`]).
pub fn open_with(raw: &[u8], keys: &Keys<'_>) -> Result<Option<Opened>> {
    let Some(message) = MessageParser::default().parse(raw) else { return Ok(None) };
    let root = message.root_part();
    let known = keys.known;
    if let Some(payload) = encrypted_part(&root) {
        let decrypted = openpgp::decrypt(&payload.decoded(), keys.pgp, known)?;
        let mut opened = open_entity(&decrypted.data, keys, 0)?;
        opened.encrypted = true;
        // Sign-and-encrypt in one OpenPGP message, or a signed entity inside.
        if decrypted.signature != SignatureStatus::Unsigned {
            opened.signature = decrypted.signature;
        }
        return Ok(Some(opened));
    }
    if signed_parts(&root).is_some() || smime_part(&root).is_some() {
        return open_entity(raw, keys, 0).map(Some);
    }
    // Inline PGP, as older clients send it.
    if let Some(text) = message.body_text(0)
        && let Some(start) = text.find(INLINE_START)
    {
        let decrypted = openpgp::decrypt(text[start..].as_bytes(), keys.pgp, known)?;
        return Ok(Some(Opened {
            encrypted: true,
            signature: decrypted.signature,
            subject: None,
            text: Some(String::from_utf8_lossy(&decrypted.data).into_owned()),
            html: None,
            attachments: Vec::new(),
            certificates: Vec::new(),
            smime: false,
        }));
    }
    Ok(None)
}

/// Reads a (decrypted) entity, verifying it first if it is signed, and
/// unwrapping S/MIME layers (signed inside encrypted, or the other way).
fn open_entity(entity: &[u8], keys: &Keys<'_>, depth: usize) -> Result<Opened> {
    let message =
        MessageParser::default().parse(entity).ok_or_else(|| Error::Crypto("the content cannot be read".into()))?;
    let root = message.root_part();
    if let Some(data) = smime_part(&root)
        && depth < 4
    {
        return match smime::kind(&data) {
            smime::Kind::Enveloped => {
                let mut opened = open_entity(&smime::decrypt(&data, keys.smime)?, keys, depth + 1)?;
                opened.encrypted = true;
                opened.smime = true;
                Ok(opened)
            }
            smime::Kind::Signed => {
                let verified = smime::verify(&data, None, keys.trusted)?;
                let mut opened = open_entity(&verified.content.unwrap_or_default(), keys, depth + 1)?;
                if opened.signature == SignatureStatus::Unsigned {
                    opened.signature = verified.status;
                    opened.certificates = verified.certificates;
                }
                opened.smime = true;
                Ok(opened)
            }
            smime::Kind::Other => Err(Error::Crypto("unknown S/MIME content".into())),
        };
    }
    let mut certificates = Vec::new();
    let smime = matches!(signed_parts(&root), Some((_, _, Scheme::Smime)));
    let (content, signature) = match signed_parts(&root) {
        Some((signed, signature, Scheme::OpenPgp)) => {
            let status = openpgp::verify_detached(&canonical(signed.raw()), &signature.decoded(), keys.known);
            (signed, status)
        }
        Some((signed, signature, Scheme::Smime)) => {
            let status = match smime::verify(&signature.decoded(), Some(&canonical(signed.raw())), keys.trusted) {
                Ok(verified) => {
                    certificates = verified.certificates;
                    verified.status
                }
                Err(_) => SignatureStatus::Bad,
            };
            (signed, status)
        }
        None => (root, SignatureStatus::Unsigned),
    };
    let protected = content.content_type().and_then(|ct| ct.attribute("protected-headers")).is_some();
    let content_bytes = content.raw().to_vec();
    let inner = MessageParser::default()
        .parse(&content_bytes)
        .ok_or_else(|| Error::Crypto("the content cannot be read".into()))?;
    let subject = if protected { inner.subject().map(str::to_owned) } else { None };
    let attachments = inner
        .attachments()
        .map(|part| Attachment {
            name: part.attachment_name().unwrap_or("attachment").to_owned(),
            media_type: part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{sub}", ct.ctype()),
                    None => ct.ctype().to_owned(),
                })
                .unwrap_or_else(|| "application/octet-stream".into())
                .to_ascii_lowercase(),
            cid: part.content_id().map(str::to_owned),
            data: part.decoded().into_owned(),
        })
        .collect();
    Ok(Opened {
        encrypted: false,
        signature,
        subject,
        text: inner.body_text(0).map(|text| text.replace("\r\n", "\n")),
        // Only what the sender wrote as HTML: the parser would also make
        // HTML from plain text, and a draft would come back as HTML mail.
        html: inner
            .html_body()
            .next()
            .filter(|part| is_type(part, "text", "html"))
            .and_then(|_| inner.body_html(0))
            .map(|html| html.into_owned()),
        attachments,
        certificates,
        smime,
    })
}

/// Line endings as RFC 3156 signs them: CRLF everywhere.
fn canonical(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    let mut previous = 0u8;
    for &byte in data {
        if byte == b'\n' && previous != b'\r' {
            out.push(b'\r');
        }
        out.push(byte);
        previous = byte;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> Envelope {
        Envelope {
            from: Some(Mailbox::new(Some("Alice"), "alice@example.org")),
            to: vec![Mailbox::new(Some("Bob"), "bob@example.org")],
            cc: vec![Mailbox::new(None, "carol@example.org")],
            reply_to: Vec::new(),
            subject: "Geheimes Treffen über Ostern".into(),
            message_id: "1234@example.org".into(),
            in_reply_to: vec!["earlier@example.org".into()],
            references: vec!["first@example.org".into(), "earlier@example.org".into()],
            autocrypt: None,
            receipt_to: None,
        }
    }

    fn content() -> Content {
        Content {
            text: "Hallo Bob,\nwir treffen uns um 10 Uhr. Grüße\n".into(),
            html: Some("<p>Hallo Bob,</p><p>wir treffen uns um <b>10 Uhr</b>.</p>".into()),
            attachments: vec![Attachment {
                name: "plan.pdf".into(),
                media_type: "application/pdf".into(),
                cid: None,
                data: vec![0, 1, 2, 3, 255],
            }],
        }
    }

    fn keys() -> (SecretKey, SecretKey) {
        (
            SecretKey::generate("Alice", "alice@example.org", "pw-a").unwrap(),
            SecretKey::generate("Bob", "bob@example.org", "pw-b").unwrap(),
        )
    }

    #[test]
    fn builds_plain_messages_with_bcc_only_when_asked() {
        let raw = build_plain(&envelope(), &content(), &[Mailbox::new(None, "dave@example.org")]).unwrap();
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.subject(), Some("Geheimes Treffen über Ostern"));
        assert_eq!(parsed.message_id(), Some("1234@example.org"));
        let references: Vec<_> = parsed.references().unwrap().iter().collect();
        assert_eq!(references, ["first@example.org", "earlier@example.org"]);
        assert_eq!(parsed.bcc().unwrap().first().unwrap().address(), Some("dave@example.org"));
        assert!(parsed.body_text(0).unwrap().contains("10 Uhr"));
        assert_eq!(&*parsed.attachments().next().unwrap().decoded(), [0, 1, 2, 3, 255]);
        let without = build_plain(&envelope(), &content(), &[]).unwrap();
        assert!(MessageParser::default().parse(&without).unwrap().bcc().is_none());
    }

    /// An image in the text and the HTML stand together, apart from the
    /// files, and nothing of it is readable from outside.
    #[test]
    fn embedded_images_stand_beside_the_html() {
        let image = Attachment {
            name: "Grüße.png".into(),
            media_type: "image/png".into(),
            cid: Some("a%b@kastell".into()),
            data: vec![9, 8, 7],
        };
        let shown = Some("<p>Hier: <img src=\"cid:a%25b@kastell\"></p>".to_owned());
        let parts = |content: &Content| {
            let raw = build_plain(&envelope(), content, &[]).unwrap();
            let parsed = MessageParser::default().parse(&raw).unwrap();
            let subtype = |p: MessagePart| p.content_type().and_then(|ct| ct.subtype()).unwrap_or("").to_owned();
            parsed.parts().map(subtype).collect::<Vec<_>>()
        };
        let mut both = content();
        both.html = shown.clone();
        both.attachments.push(image.clone());
        assert_eq!(parts(&both), ["mixed", "related", "alternative", "plain", "html", "png", "pdf"]);
        let alone = Content { attachments: vec![image.clone()], ..both.clone() };
        assert_eq!(parts(&alone), ["related", "alternative", "plain", "html", "png"]);
        // Nothing shows it: then it has to be found among the files.
        let unused = Content { html: content().html, ..alone.clone() };
        assert_eq!(parts(&unused), ["mixed", "alternative", "plain", "html", "png"]);

        let (alice, _) = keys();
        let own = alice.certificate();
        for content in [&both, &alone] {
            let protection = Protection::Encrypt { recipients: &[&own], signer: Some((&alice, "pw-a")) };
            let raw = build(&envelope(), content, protection).unwrap();
            assert!(!String::from_utf8_lossy(&raw).contains("kastell\""));
            let opened = open(&raw, &[(&alice, "pw-a")], &[&own]).unwrap().unwrap();
            assert_eq!(opened.html, shown);
            assert_eq!(opened.subject.as_deref(), Some("Geheimes Treffen über Ostern"));
            let sorted = |mut files: Vec<Attachment>| {
                files.sort_by(|a, b| a.name.cmp(&b.name));
                files
            };
            assert_eq!(sorted(opened.attachments), sorted(content.attachments.clone()));
        }
    }

    /// A draft is saved and opened again and again: nothing may be added.
    #[test]
    fn encrypted_drafts_come_back_as_they_were() {
        let (alice, _) = keys();
        let own = alice.certificate();
        for (subject, text, html) in [
            ("", "Hallo", None),
            ("Betreff", "", None),
            ("Grüße", "Eins\n\n-- \nAda", None),
            ("x", "Eins\n", Some("<p>Eins</p>")),
        ] {
            let envelope = Envelope { subject: subject.into(), ..envelope() };
            let content = Content { text: text.into(), html: html.map(Into::into), attachments: Vec::new() };
            let bcc = [Mailbox::new(None, "dave@example.org")];
            let protection = Protection::Encrypt { recipients: &[&own], signer: None };
            let raw = build_with_bcc(&envelope, &content, protection, &bcc).unwrap();
            assert!(String::from_utf8_lossy(&raw).contains("dave@example.org"));
            let opened = open(&raw, &[(&alice, "pw-a")], &[]).unwrap().unwrap();
            assert_eq!(opened.subject.as_deref(), Some(subject));
            assert_eq!(opened.text.as_deref(), Some(text));
            assert_eq!(opened.html.as_deref(), html);
        }
    }

    #[test]
    fn builds_and_opens_encrypted_messages() {
        let (alice, bob) = keys();
        let (alice_cert, bob_cert) = (alice.certificate(), bob.certificate());
        let raw = build(
            &envelope(),
            &content(),
            Protection::Encrypt { recipients: &[&bob_cert, &alice_cert], signer: Some((&alice, "pw-a")) },
        )
        .unwrap();
        let text = String::from_utf8(raw.clone()).unwrap();
        assert!(text.contains("multipart/encrypted"));
        assert!(text.contains("application/pgp-encrypted"));
        assert!(text.contains("Version: 1"));
        assert!(text.contains("Subject: ..."));
        assert!(text.contains("Message-ID: <1234@example.org>"));
        assert!(text.contains("In-Reply-To: <earlier@example.org>"));
        assert!(!text.contains("Ostern") && !text.contains("Treffen"));
        assert!(!text.contains("plan.pdf"));
        assert!(is_protected(&raw));

        let opened = open(&raw, &[(&bob, "pw-b")], &[&alice_cert]).unwrap().unwrap();
        assert!(opened.encrypted);
        assert!(opened.signature.signed_by("alice@example.org"));
        assert_eq!(opened.subject.as_deref(), Some("Geheimes Treffen über Ostern"));
        assert_eq!(opened.text.as_deref().map(str::trim_end), Some("Hallo Bob,\nwir treffen uns um 10 Uhr. Grüße"));
        assert!(opened.html.unwrap().contains("<b>10 Uhr</b>"));
        assert_eq!(opened.attachments, content().attachments);

        // The sender can read the copy in the sent folder.
        assert!(open(&raw, &[(&alice, "pw-a")], &[]).unwrap().is_some());
        // Someone else cannot.
        let eve = SecretKey::generate("Eve", "eve@example.org", "pw-e").unwrap();
        assert!(open(&raw, &[(&eve, "pw-e")], &[]).is_err());
    }

    #[test]
    fn builds_and_verifies_signed_messages() {
        let (alice, _) = keys();
        let cert = alice.certificate();
        let raw = build(&envelope(), &content(), Protection::Sign { key: &alice, passphrase: "pw-a" }).unwrap();
        let text = String::from_utf8(raw.clone()).unwrap();
        assert!(text.contains("multipart/signed"));
        assert!(text.contains("micalg=\"pgp-sha256\"") || text.contains("micalg=pgp-sha256"));
        assert!(text.contains("-----BEGIN PGP SIGNATURE-----"));
        assert!(text.contains("Subject: =?utf-8?") || text.contains("Ostern"));
        assert!(is_protected(&raw));

        let opened = open(&raw, &[], &[&cert]).unwrap().unwrap();
        assert!(!opened.encrypted);
        assert_eq!(opened.signature, SignatureStatus::valid(&cert));
        assert_eq!(opened.subject, None);
        assert_eq!(opened.attachments.len(), 1);

        // Unknown signer, then a tampered message.
        let unknown = open(&raw, &[], &[]).unwrap().unwrap();
        assert!(matches!(unknown.signature, SignatureStatus::UnknownKey { .. }));
        let tampered = text.replacen("10 Uhr", "11 Uhr", 1);
        assert_ne!(tampered, text);
        let opened = open(tampered.as_bytes(), &[], &[&cert]).unwrap().unwrap();
        assert_eq!(opened.signature, SignatureStatus::Bad);
    }

    #[test]
    fn verifies_signatures_after_line_ending_changes() {
        let (alice, _) = keys();
        let cert = alice.certificate();
        let raw = build(&envelope(), &content(), Protection::Sign { key: &alice, passphrase: "pw-a" }).unwrap();
        let unix = String::from_utf8(raw).unwrap().replace("\r\n", "\n");
        let opened = open(unix.as_bytes(), &[], &[&cert]).unwrap().unwrap();
        assert_eq!(opened.signature, SignatureStatus::valid(&cert));
    }

    #[test]
    fn opens_inline_pgp() {
        let (alice, bob) = keys();
        let armored = openpgp::encrypt(b"Inline hallo", &[&bob.certificate()], Some((&alice, "pw-a"))).unwrap();
        let raw = format!("From: alice@example.org\r\nSubject: Alt\r\nContent-Type: text/plain\r\n\r\n{armored}");
        let opened = open(raw.as_bytes(), &[(&bob, "pw-b")], &[&alice.certificate()]).unwrap().unwrap();
        assert!(opened.encrypted);
        assert_eq!(opened.text.as_deref(), Some("Inline hallo"));
        assert!(opened.signature.signed_by("alice@example.org"));
    }

    #[test]
    fn adds_the_autocrypt_header() {
        let (alice, _) = keys();
        let cert = alice.certificate();
        let mut envelope = envelope();
        envelope.autocrypt = Some(crate::crypto::autocrypt::header("alice@example.org", &cert).unwrap());
        let raw = build(&envelope, &content(), Protection::Sign { key: &alice, passphrase: "pw-a" }).unwrap();
        let message = MessageParser::default().parse(&raw).unwrap();
        let value = message.headers().get("Autocrypt").unwrap().raw_value().to_vec();
        let unfolded = String::from_utf8(value).unwrap().replace("\r\n", "");
        let (addr, keydata) = crate::crypto::autocrypt::parse(&unfolded).unwrap();
        assert_eq!(addr, "alice@example.org");
        assert_eq!(Certificate::parse(&keydata).unwrap().fingerprint(), cert.fingerprint());
    }

    #[test]
    fn leaves_plain_messages_alone() {
        let raw = b"From: a@example.org\r\nSubject: Hi\r\nContent-Type: text/plain\r\n\r\nHallo\r\n";
        assert!(!is_protected(raw));
        assert_eq!(open(raw, &[], &[]).unwrap(), None);
    }

    fn smime_identity(name: &str) -> SmimeIdentity {
        let data: &[u8] = match name {
            "alice" => include_bytes!("testdata/alice.p12"),
            _ => include_bytes!("testdata/bob.p12"),
        };
        SmimeIdentity::from_pkcs12(data, &crate::crypto::test_password(name)).unwrap()
    }

    fn test_ca() -> SmimeCertificate {
        SmimeCertificate::parse_all(include_bytes!("testdata/ca.pem")).unwrap().remove(0)
    }

    #[test]
    fn builds_and_opens_smime_signed_messages() {
        let alice = smime_identity("alice");
        let raw = build(&envelope(), &content(), Protection::SmimeSign { identity: &alice }).unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("application/pkcs7-signature"), "{text}");
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.subject(), Some("Geheimes Treffen über Ostern"), "a signed message keeps its subject");
        assert!(is_protected(&raw));

        let ca = test_ca();
        let opened = open_with(&raw, &Keys { trusted: &[&ca], ..Keys::default() }).unwrap().unwrap();
        assert!(!opened.encrypted);
        assert!(opened.signature.signed_by("alice@example.org"), "{:?}", opened.signature);
        assert_eq!(opened.certificates[0], alice.certificate);
        assert_eq!(opened.text.as_deref(), Some(content().text.as_str()));
        assert_eq!(opened.attachments[0].data, [0, 1, 2, 3, 255]);

        // Changed on the way: the signature no longer matches.
        let tampered = String::from_utf8_lossy(&raw).replace("10 Uhr", "11 Uhr");
        let opened = open_with(tampered.as_bytes(), &Keys { trusted: &[&ca], ..Keys::default() }).unwrap().unwrap();
        assert_eq!(opened.signature, SignatureStatus::Bad);
    }

    #[test]
    fn builds_and_opens_smime_encrypted_messages() {
        let (alice, bob) = (smime_identity("alice"), smime_identity("bob"));
        let recipients = [&bob.certificate, &alice.certificate];
        let raw =
            build(&envelope(), &content(), Protection::SmimeEncrypt { recipients: &recipients, signer: Some(&alice) })
                .unwrap();
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("smime-type=enveloped-data") || text.contains("smime-type=\"enveloped-data\""), "{text}");
        assert!(!text.contains("10 Uhr"), "the content is encrypted");
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.subject(), Some("Geheimes Treffen über Ostern"), "S/MIME keeps the subject visible");

        let ca = test_ca();
        let opened = open_with(&raw, &Keys { smime: &[&bob], trusted: &[&ca], ..Keys::default() }).unwrap().unwrap();
        assert!(opened.encrypted && opened.smime);
        assert!(opened.signature.signed_by("alice@example.org"), "{:?}", opened.signature);
        assert_eq!(opened.text.as_deref(), Some(content().text.as_str()));
        assert_eq!(opened.attachments[0].name, "plan.pdf");
        assert!(open_with(&raw, &Keys::default()).is_err(), "no key, no content");
    }
}
