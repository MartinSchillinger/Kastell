//! End-to-end encryption of mail.
//!
//! * [`openpgp`] holds OpenPGP keys and messages.
//! * [`pgp_mime`] wraps and unwraps PGP/MIME messages (RFC 3156) and
//!   S/MIME messages (RFC 8551).
//! * [`smime`] holds X.509 certificates and CMS messages.
//! * [`autocrypt`] and [`wkd`] find the keys of correspondents.
//! * [`keys`] keeps the user's secret keys and the certificates of
//!   correspondents in the local database.
//!
//! Secret keys never leave the device. They stay locked with a passphrase
//! that only lives in the operating system keychain.

pub mod autocrypt;
pub mod keys;
pub mod openpgp;
pub mod pgp_mime;
pub mod smime;
pub mod wkd;

/// The password of a test .p12 file in `testdata`. It lives in a file next
/// to it so that no password is written into the code.
#[cfg(test)]
pub(crate) fn test_password(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("src/crypto/testdata/{name}.pw"));
    std::fs::read_to_string(path).unwrap().trim().to_owned()
}

/// What a signature says about a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// The message carries no signature.
    Unsigned,
    /// The signature is valid and was made by this key.
    Valid { fingerprint: String, emails: Vec<String> },
    /// The signature is valid, but the key only came along with mail
    /// (Autocrypt): nobody checked that it belongs to the sender.
    Unverified { fingerprint: String, emails: Vec<String> },
    /// Like `Unverified`, and another key is already known for the sender.
    ChangedKey { fingerprint: String, emails: Vec<String> },
    /// The signature is valid, but it was made by someone other than the
    /// sender the message names.
    OtherSigner { fingerprint: String, emails: Vec<String> },
    /// The signature is valid, but the S/MIME certificate does not lead to
    /// a trusted authority (or has expired, or is not meant for email).
    Untrusted { fingerprint: String, emails: Vec<String> },
    /// The signature is valid, but the owner has revoked the key: someone
    /// else may have it.
    RevokedKey { fingerprint: String, emails: Vec<String> },
    /// The signature was made by a key Kastell does not know (yet).
    UnknownKey { issuer: Option<String> },
    /// The signature does not match the content or the key.
    Bad,
}

impl SignatureStatus {
    pub(crate) fn valid(certificate: &openpgp::Certificate) -> Self {
        Self::Valid { fingerprint: certificate.fingerprint(), emails: certificate.emails() }
    }

    /// Whether the signature is valid and the key belongs to this address.
    /// That alone does not say whether the key can be trusted.
    pub fn signed_by(&self, email: &str) -> bool {
        let email = email.to_lowercase();
        matches!(self, Self::Valid { emails, .. } if emails.contains(&email))
    }
}

/// Whether an email is nothing but an encrypted part: until it is opened,
/// there is no text to go on with.
pub fn hides_content(email: &crate::model::Email) -> bool {
    let encrypted = email.attachments.iter().any(|part| {
        let media_type = part.media_type.to_ascii_lowercase();
        matches!(
            media_type.as_str(),
            "application/pgp-encrypted" | "application/pkcs7-mime" | "application/x-pkcs7-mime"
        )
    });
    let blank = |body: Option<String>| body.is_none_or(|body| crate::html::to_text(&body).trim().is_empty());
    encrypted && blank(email.text()) && blank(email.html())
}

/// Whether an email (as JMAP describes it) is signed or encrypted with
/// OpenPGP or S/MIME, so that it is worth downloading and opening.
pub fn looks_protected(email: &crate::model::Email) -> bool {
    let pgp_part = email.attachments.iter().any(|part| {
        let media_type = part.media_type.to_ascii_lowercase();
        matches!(
            media_type.as_str(),
            "application/pgp-encrypted"
                | "application/pgp-signature"
                | "application/pkcs7-mime"
                | "application/x-pkcs7-mime"
                | "application/pkcs7-signature"
                | "application/x-pkcs7-signature"
        ) || part.name.as_deref().is_some_and(|name| name.to_ascii_lowercase().ends_with(".p7m"))
    });
    pgp_part || email.text().is_some_and(|text| text.contains("-----BEGIN PGP MESSAGE-----"))
}
