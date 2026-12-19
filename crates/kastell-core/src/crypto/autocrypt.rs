//! Autocrypt (Level 1): every outgoing message carries the sender's public
//! key in a header, and keys found in incoming headers are remembered.
//! See <https://autocrypt.org/level1.html>.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::openpgp::Certificate;
use crate::Result;
use crate::model::Email;

/// The header value for `email`, folded so that no line is too long.
/// Lines are joined with CRLF and a space, as in a raw header.
pub fn header(email: &str, certificate: &Certificate) -> Result<String> {
    let keydata = STANDARD.encode(certificate.to_bytes()?);
    let mut value = format!("addr={}; keydata=", email.to_lowercase());
    for chunk in keydata.as_bytes().chunks(72) {
        value.push_str("\r\n ");
        value.push_str(&String::from_utf8_lossy(chunk));
    }
    Ok(value)
}

/// The address and key of an Autocrypt header, or `None` if it is not one
/// Kastell understands.
pub fn parse(value: &str) -> Option<(String, Vec<u8>)> {
    let (mut addr, mut keydata) = (None, None);
    for attribute in value.split(';') {
        let (name, content) = attribute.split_once('=')?;
        let (name, content) = (name.trim(), content.trim());
        match name {
            "addr" => addr = Some(content.to_lowercase()),
            "keydata" => {
                let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
                keydata = Some(STANDARD.decode(compact).ok()?);
            }
            "prefer-encrypt" => {}
            // Unknown attributes are fine only if they are optional.
            other if other.starts_with('_') => {}
            _ => return None,
        }
    }
    Some((addr?, keydata?))
}

/// The certificate an email announces in its Autocrypt header: only when
/// the header names the sender and the key belongs to that address.
pub fn announced(email: &Email) -> Option<Certificate> {
    let header = email.autocrypt.as_deref()?;
    let (addr, keydata) = parse(header)?;
    let sender = email.sender()?.email.to_lowercase();
    if addr != sender {
        return None;
    }
    let certificate = Certificate::parse(&keydata).ok()?;
    (certificate.has_email(&sender) && certificate.can_encrypt()).then_some(certificate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::openpgp::SecretKey;

    fn email_with(from: &str, autocrypt: Option<String>) -> Email {
        let mut email: Email =
            serde_json::from_value(serde_json::json!({"id": "e", "from": [{"email": from}]})).unwrap();
        email.autocrypt = autocrypt;
        email
    }

    #[test]
    fn writes_and_reads_headers() {
        let cert = SecretKey::generate("Alice", "alice@example.org", "pw").unwrap().certificate();
        let header = header("Alice@Example.org", &cert).unwrap();
        assert!(header.starts_with("addr=alice@example.org; keydata=\r\n "));
        assert!(header.lines().all(|line| line.len() <= 78));

        // asText unfolds: line breaks go, the spaces stay.
        let unfolded = header.replace("\r\n", "");
        let (addr, keydata) = parse(&unfolded).unwrap();
        assert_eq!(addr, "alice@example.org");
        assert_eq!(Certificate::parse(&keydata).unwrap().fingerprint(), cert.fingerprint());

        let announced = announced(&email_with("alice@example.org", Some(unfolded.clone()))).unwrap();
        assert_eq!(announced.fingerprint(), cert.fingerprint());
        // Someone else's key in the header is ignored.
        assert!(super::announced(&email_with("mallory@example.org", Some(unfolded))).is_none());
        assert!(super::announced(&email_with("alice@example.org", None)).is_none());
    }

    #[test]
    fn rejects_unknown_critical_attributes() {
        assert!(parse("addr=a@b.c; keydata=AAAA; prefer-encrypt=mutual").is_some());
        assert!(parse("addr=a@b.c; keydata=AAAA; _future=1").is_some());
        assert!(parse("addr=a@b.c; keydata=AAAA; type=2").is_none());
        assert!(parse("addr=a@b.c").is_none());
        assert!(parse("keydata=AAAA").is_none());
        assert!(parse("addr=a@b.c; keydata=!!").is_none());
    }
}
