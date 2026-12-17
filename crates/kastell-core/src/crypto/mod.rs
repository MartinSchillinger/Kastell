//! End-to-end encryption of mail.
//!
//! * [`openpgp`] holds OpenPGP keys and messages.
//! * [`pgp_mime`] wraps and unwraps PGP/MIME messages (RFC 3156).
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
pub mod wkd;

/// What a signature says about a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// The message carries no signature.
    Unsigned,
    /// The signature is valid and was made by this key.
    Valid { fingerprint: String, emails: Vec<String> },
    /// The signature was made by a key Kastell does not know (yet).
    UnknownKey { issuer: Option<String> },
    /// The signature does not match the content or the key.
    Bad,
}

impl SignatureStatus {
    pub(crate) fn valid(certificate: &openpgp::Certificate) -> Self {
        Self::Valid { fingerprint: certificate.fingerprint(), emails: certificate.emails() }
    }

    /// Whether the message is signed by one of these addresses.
    pub fn signed_by(&self, email: &str) -> bool {
        let email = email.to_lowercase();
        matches!(self, Self::Valid { emails, .. } if emails.contains(&email))
    }
}

/// Whether an email (as JMAP describes it) is signed or encrypted with
/// OpenPGP, so that it is worth downloading and opening.
pub fn looks_protected(email: &crate::jmap::Email) -> bool {
    let pgp_part = email.attachments.iter().any(|part| {
        let media_type = part.media_type.to_ascii_lowercase();
        media_type == "application/pgp-encrypted" || media_type == "application/pgp-signature"
    });
    pgp_part || email.text().is_some_and(|text| text.contains("-----BEGIN PGP MESSAGE-----"))
}
