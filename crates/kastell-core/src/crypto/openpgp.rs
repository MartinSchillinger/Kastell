//! OpenPGP keys and messages (RFC 9580), built on rPGP.
//!
//! Kastell creates v4 keys (Ed25519 for signatures, X25519 for encryption)
//! and SEIPDv1 messages, because that is what GnuPG, Thunderbird and most
//! other mail clients read today.

use std::io::Cursor;

use pgp::composed::{
    ArmorOptions, Deserializable, DetachedSignature, EncryptionCaps, KeyType, Message, MessageBuilder,
    SecretKeyParamsBuilder, SignedPublicKey, SignedSecretKey, SubkeyParamsBuilder, VerificationResult,
};
use pgp::crypto::ecc_curve::ECCCurve;
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::Signature;
use pgp::types::CompressionAlgorithm;
use pgp::types::{KeyDetails, Password};
use rand08::thread_rng;

use super::SignatureStatus;
use crate::{Error, Result};

fn crypto_error(error: impl std::fmt::Display) -> Error {
    Error::Crypto(error.to_string())
}

fn hex(fingerprint: &pgp::types::Fingerprint) -> String {
    format!("{fingerprint:X}")
}

/// Pulls the address out of a user id such as `Jane Doe <jane@example.org>`.
fn email_of(user_id: &str) -> Option<String> {
    let address = match (user_id.rfind('<'), user_id.rfind('>')) {
        (Some(start), Some(end)) if start < end => &user_id[start + 1..end],
        _ => user_id.trim(),
    };
    (address.contains('@') && !address.contains(char::is_whitespace)).then(|| address.to_lowercase())
}

/// A public key (certificate) of a correspondent or of the user.
#[derive(Debug, Clone)]
pub struct Certificate(SignedPublicKey);

impl Certificate {
    /// Reads every certificate from armored or binary OpenPGP data.
    pub fn parse_all(data: &[u8]) -> Result<Vec<Self>> {
        let keys: Vec<SignedPublicKey> = if is_armored(data) {
            // rPGP reads one armor block at a time; key files often hold several.
            let text = String::from_utf8_lossy(data);
            let mut keys = Vec::new();
            for block in text.split(ARMOR_START).skip(1) {
                let block = format!("{ARMOR_START}{block}");
                let (parsed, _) = SignedPublicKey::from_armor_many(Cursor::new(block)).map_err(crypto_error)?;
                for key in parsed {
                    keys.push(key.map_err(crypto_error)?);
                }
            }
            keys
        } else {
            SignedPublicKey::from_bytes_many(Cursor::new(data))
                .map_err(crypto_error)?
                .collect::<std::result::Result<_, _>>()
                .map_err(crypto_error)?
        };
        let mut certificates = Vec::new();
        for key in keys {
            key.verify_bindings().map_err(crypto_error)?;
            certificates.push(Self(key));
        }
        Ok(certificates)
    }

    /// Reads exactly one certificate.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut all = Self::parse_all(data)?;
        match all.len() {
            1 => Ok(all.remove(0)),
            0 => Err(Error::Crypto("no OpenPGP key found".into())),
            _ => Err(Error::Crypto("more than one OpenPGP key found".into())),
        }
    }

    /// The fingerprint as upper-case hex without spaces.
    pub fn fingerprint(&self) -> String {
        hex(&self.0.fingerprint())
    }

    pub fn user_ids(&self) -> Vec<String> {
        self.0.details.users.iter().filter_map(|user| user.id.as_str().map(str::to_owned)).collect()
    }

    /// The lower-cased email addresses named in the user ids.
    pub fn emails(&self) -> Vec<String> {
        let mut emails: Vec<String> = self.user_ids().iter().filter_map(|id| email_of(id)).collect();
        emails.dedup();
        emails
    }

    pub fn has_email(&self, email: &str) -> bool {
        let email = email.to_lowercase();
        self.emails().contains(&email)
    }

    /// Whether mail can be encrypted to this key.
    pub fn can_encrypt(&self) -> bool {
        !self.encryption_keys().is_empty()
    }

    fn encryption_keys(&self) -> Vec<&pgp::composed::SignedPublicSubKey> {
        let now = pgp::types::Timestamp::now();
        self.0
            .public_subkeys
            .iter()
            .filter(|sub| sub.key.algorithm().can_encrypt())
            .filter(|sub| {
                sub.signatures.iter().any(|sig| {
                    let flags = sig.key_flags();
                    (flags.encrypt_comms() || flags.encrypt_storage()) && !expired(sub.key.created_at(), sig, now)
                })
            })
            .collect()
    }

    pub fn armored(&self) -> Result<String> {
        self.0.to_armored_string(ArmorOptions::default()).map_err(crypto_error)
    }

    /// The certificate in binary form, as Autocrypt and WKD carry it.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        pgp::ser::Serialize::to_bytes(&self.0).map_err(crypto_error)
    }

    fn verifying_keys(&self) -> Vec<&dyn pgp::types::VerifyingKey> {
        let mut keys: Vec<&dyn pgp::types::VerifyingKey> = vec![&self.0.primary_key];
        keys.extend(self.0.public_subkeys.iter().map(|sub| &sub.key as &dyn pgp::types::VerifyingKey));
        keys
    }

    /// Whether a signature claims to come from this key or one of its subkeys.
    fn issued(&self, signature: &Signature) -> bool {
        let mut fingerprints = vec![self.0.fingerprint()];
        fingerprints.extend(self.0.public_subkeys.iter().map(|sub| sub.key.fingerprint()));
        let mut ids = vec![self.0.legacy_key_id()];
        ids.extend(self.0.public_subkeys.iter().map(|sub| sub.key.legacy_key_id()));
        signature.issuer_fingerprint().iter().any(|fp| fingerprints.contains(fp))
            || signature.issuer_key_id().iter().any(|id| ids.contains(id))
    }
}

fn expired(created: pgp::types::Timestamp, signature: &Signature, now: pgp::types::Timestamp) -> bool {
    match signature.key_expiration_time() {
        Some(pgp::types::ExpirationDuration::Expiring { duration }) => {
            u64::from(created.as_secs()) + u64::from(duration.get()) <= u64::from(now.as_secs())
        }
        _ => false,
    }
}

const ARMOR_START: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";

fn is_armored(data: &[u8]) -> bool {
    let start = data.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(0);
    data[start..].starts_with(b"-----BEGIN PGP")
}

/// A secret key of the user. It stays locked with its passphrase; Kastell
/// keeps that passphrase in the operating system keychain.
#[derive(Debug, Clone)]
pub struct SecretKey(SignedSecretKey);

impl SecretKey {
    /// Creates a new key for `name <email>`, locked with `passphrase`.
    pub fn generate(name: &str, email: &str, passphrase: &str) -> Result<Self> {
        let user_id = if name.trim().is_empty() { format!("<{email}>") } else { format!("{name} <{email}>") };
        Self::generate_with(user_id, Vec::new(), passphrase)
    }

    fn generate_with(user_id: String, more_user_ids: Vec<String>, passphrase: &str) -> Result<Self> {
        let encryption = SubkeyParamsBuilder::default()
            .key_type(KeyType::ECDH(ECCCurve::Curve25519Legacy))
            .can_sign(false)
            .can_encrypt(EncryptionCaps::All)
            .can_authenticate(false)
            .passphrase(Some(passphrase.into()))
            .build()
            .map_err(crypto_error)?;
        let params = SecretKeyParamsBuilder::default()
            .key_type(KeyType::Ed25519Legacy)
            .can_certify(true)
            .can_sign(true)
            .can_encrypt(EncryptionCaps::None)
            .primary_user_id(user_id)
            .user_ids(more_user_ids)
            // Without preferences, GnuPG falls back to SHA-1 for signatures.
            .preferred_symmetric_algorithms(
                [SymmetricKeyAlgorithm::AES256, SymmetricKeyAlgorithm::AES192, SymmetricKeyAlgorithm::AES128]
                    .into_iter()
                    .collect(),
            )
            .preferred_hash_algorithms(
                [HashAlgorithm::Sha512, HashAlgorithm::Sha384, HashAlgorithm::Sha256].into_iter().collect(),
            )
            .preferred_compression_algorithms(
                [CompressionAlgorithm::ZLIB, CompressionAlgorithm::ZIP, CompressionAlgorithm::Uncompressed]
                    .into_iter()
                    .collect(),
            )
            .passphrase(Some(passphrase.into()))
            .subkeys(vec![encryption])
            .build()
            .map_err(crypto_error)?;
        let key = params.generate(thread_rng()).map_err(crypto_error)?;
        Ok(Self(key))
    }

    /// A key that names two addresses.
    #[cfg(test)]
    pub(crate) fn generate_for_two(first: &str, second: &str, passphrase: &str) -> Result<Self> {
        Self::generate_with(format!("<{first}>"), vec![format!("<{second}>")], passphrase)
    }

    /// Reads an armored or binary secret key, for example one exported
    /// from GnuPG or Thunderbird.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let key = if is_armored(data) {
            SignedSecretKey::from_armor_single(Cursor::new(data)).map_err(crypto_error)?.0
        } else {
            SignedSecretKey::from_bytes(Cursor::new(data)).map_err(crypto_error)?
        };
        key.verify_bindings().map_err(crypto_error)?;
        Ok(Self(key))
    }

    pub fn fingerprint(&self) -> String {
        hex(&self.0.fingerprint())
    }

    pub fn certificate(&self) -> Certificate {
        Certificate(self.0.to_public_key())
    }

    /// The armored secret key, still locked with its passphrase.
    pub fn armored(&self) -> Result<String> {
        self.0.to_armored_string(ArmorOptions::default()).map_err(crypto_error)
    }

    /// Checks that `passphrase` unlocks the key.
    pub fn unlocks_with(&self, passphrase: &str) -> bool {
        self.sign_detached(b"", passphrase).is_ok()
    }

    /// Locks the key with a new passphrase.
    pub fn change_passphrase(&mut self, old: &str, new: &str) -> Result<()> {
        let (old, new) = (Password::from(old), Password::from(new));
        let mut rng = thread_rng();
        self.0.primary_key.remove_password(&old).map_err(crypto_error)?;
        self.0.primary_key.set_password(&mut rng, &new).map_err(crypto_error)?;
        for sub in &mut self.0.secret_subkeys {
            sub.key.remove_password(&old).map_err(crypto_error)?;
            sub.key.set_password(&mut rng, &new).map_err(crypto_error)?;
        }
        Ok(())
    }

    /// The key used for signatures: a signing subkey, or else the primary key.
    fn signing_key(&self) -> &dyn pgp::types::SigningKey {
        self.signing_subkey().map_or(&self.0.primary_key as &dyn pgp::types::SigningKey, |sub| sub)
    }

    fn signing_subkey(&self) -> Option<&pgp::packet::SecretSubkey> {
        let now = pgp::types::Timestamp::now();
        self.0
            .secret_subkeys
            .iter()
            .find(|sub| {
                sub.signatures.iter().any(|sig| sig.key_flags().sign() && !expired(sub.key.created_at(), sig, now))
            })
            .map(|sub| &sub.key)
    }

    /// An armored detached signature over `data` (for multipart/signed).
    pub fn sign_detached(&self, data: &[u8], passphrase: &str) -> Result<String> {
        let password = Password::from(passphrase);
        let signature = match self.signing_subkey() {
            Some(sub) => DetachedSignature::sign_binary_data(thread_rng(), sub, &password, HashAlgorithm::Sha256, data),
            None => DetachedSignature::sign_binary_data(
                thread_rng(),
                &self.0.primary_key,
                &password,
                HashAlgorithm::Sha256,
                data,
            ),
        }
        .map_err(crypto_error)?;
        signature.to_armored_string(ArmorOptions::default()).map_err(crypto_error)
    }
}

/// Encrypts `data` to every recipient, and signs it first when a signer is
/// given. Returns an armored OpenPGP message.
pub fn encrypt(data: &[u8], recipients: &[&Certificate], signer: Option<(&SecretKey, &str)>) -> Result<String> {
    if recipients.is_empty() {
        return Err(Error::Crypto("no recipients".into()));
    }
    let mut builder =
        MessageBuilder::from_bytes("", data.to_vec()).seipd_v1(thread_rng(), SymmetricKeyAlgorithm::AES256);
    for recipient in recipients {
        let keys = recipient.encryption_keys();
        if keys.is_empty() {
            return Err(Error::Crypto(format!("the key {} cannot encrypt", recipient.fingerprint())));
        }
        for key in keys {
            builder.encrypt_to_key(thread_rng(), &key.key).map_err(crypto_error)?;
        }
    }
    if let Some((key, passphrase)) = signer {
        builder.sign(key.signing_key(), Password::from(passphrase), HashAlgorithm::Sha256);
    }
    builder.to_armored_string(thread_rng(), ArmorOptions::default()).map_err(crypto_error)
}

/// The result of decrypting a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decrypted {
    pub data: Vec<u8>,
    pub signature: SignatureStatus,
}

/// Decrypts an armored or binary message with the first key that fits, and
/// checks an inner signature against the known certificates.
pub fn decrypt(message: &[u8], keys: &[(&SecretKey, &str)], known: &[&Certificate]) -> Result<Decrypted> {
    let parsed = if is_armored(message) {
        Message::from_armor(Cursor::new(message.to_vec())).map_err(crypto_error)?.0
    } else {
        Message::from_bytes(Cursor::new(message.to_vec())).map_err(crypto_error)?
    };
    if !parsed.is_encrypted() {
        return Err(Error::Crypto("the message is not encrypted".into()));
    }
    let passwords: Vec<Password> = keys.iter().map(|(_, passphrase)| Password::from(*passphrase)).collect();
    let mut decrypted = parsed
        .decrypt_with_keys(passwords.iter().collect(), keys.iter().map(|(key, _)| &key.0).collect())
        .map_err(|_| Error::Crypto("no key of yours can decrypt this message".into()))?;
    if decrypted.is_compressed() {
        decrypted = decrypted.decompress().map_err(crypto_error)?;
    }
    let data = decrypted.as_data_vec().map_err(crypto_error)?;
    let signature = if decrypted.is_signed() { check_signed(&decrypted, known) } else { SignatureStatus::Unsigned };
    Ok(Decrypted { data, signature })
}

fn check_signed(message: &Message<'_>, known: &[&Certificate]) -> SignatureStatus {
    for certificate in known {
        let keys = certificate.verifying_keys();
        if let Ok(results) = message.verify_nested(&keys)
            && results.iter().any(|result| matches!(result, VerificationResult::Valid(_)))
        {
            return SignatureStatus::valid(certificate);
        }
    }
    let issuer = match message {
        Message::Signed { reader, .. } => reader.signature(0).ok().flatten().and_then(issuer_of),
        _ => None,
    };
    match issuer {
        Some(issuer) if known.iter().any(|cert| cert.fingerprint() == issuer) => SignatureStatus::Bad,
        issuer => SignatureStatus::UnknownKey { issuer },
    }
}

fn issuer_of(signature: &Signature) -> Option<String> {
    signature.issuer_fingerprint().first().map(|fp| hex(fp)).or_else(|| {
        signature.issuer_key_id().first().map(|id| id.as_ref().iter().map(|b| format!("{b:02X}")).collect())
    })
}

/// Checks a detached signature (from multipart/signed) over `data`.
pub fn verify_detached(data: &[u8], signature: &[u8], known: &[&Certificate]) -> SignatureStatus {
    let parsed = if is_armored(signature) {
        DetachedSignature::from_armor_single(Cursor::new(signature)).map(|(sig, _)| sig)
    } else {
        DetachedSignature::from_bytes(Cursor::new(signature))
    };
    let Ok(parsed) = parsed else { return SignatureStatus::Bad };
    let Some(certificate) = known.iter().find(|cert| cert.issued(&parsed.signature)) else {
        return SignatureStatus::UnknownKey { issuer: issuer_of(&parsed.signature) };
    };
    let key = &certificate.0;
    let valid = parsed.verify(&key.primary_key, data).is_ok()
        || key.public_subkeys.iter().any(|sub| parsed.verify(&sub.key, data).is_ok());
    if valid { SignatureStatus::valid(certificate) } else { SignatureStatus::Bad }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alice() -> SecretKey {
        SecretKey::generate("Alice", "alice@example.org", "pw-a").unwrap()
    }

    fn bob() -> SecretKey {
        SecretKey::generate("Bob", "Bob@Example.org", "pw-b").unwrap()
    }

    #[test]
    fn generates_keys_that_can_sign_and_encrypt() {
        let key = alice();
        let cert = key.certificate();
        assert_eq!(cert.fingerprint(), key.fingerprint());
        assert_eq!(cert.fingerprint().len(), 40);
        assert_eq!(cert.user_ids(), ["Alice <alice@example.org>"]);
        assert!(cert.can_encrypt());
        assert!(cert.has_email("ALICE@example.org"));
        assert!(key.unlocks_with("pw-a"));
        assert!(!key.unlocks_with("wrong"));
    }

    #[test]
    fn round_trips_armored_keys() {
        let key = alice();
        let armored = key.armored().unwrap();
        assert!(armored.starts_with("-----BEGIN PGP PRIVATE KEY BLOCK-----"));
        let again = SecretKey::parse(armored.as_bytes()).unwrap();
        assert_eq!(again.fingerprint(), key.fingerprint());
        assert!(again.unlocks_with("pw-a"));

        let public = key.certificate().armored().unwrap();
        assert!(public.starts_with("-----BEGIN PGP PUBLIC KEY BLOCK-----"));
        assert!(!public.contains("PRIVATE"));
        let cert = Certificate::parse(public.as_bytes()).unwrap();
        assert_eq!(cert.emails(), ["alice@example.org"]);

        let both = format!("{public}\n{}", bob().certificate().armored().unwrap());
        assert_eq!(Certificate::parse_all(both.as_bytes()).unwrap().len(), 2);
        assert!(Certificate::parse(both.as_bytes()).is_err());
        assert!(Certificate::parse(b"not a key").is_err());
    }

    #[test]
    fn encrypts_signs_decrypts_and_verifies() {
        let (alice, bob) = (alice(), bob());
        let (alice_cert, bob_cert) = (alice.certificate(), bob.certificate());
        let message = encrypt(b"Hallo Bob", &[&bob_cert, &alice_cert], Some((&alice, "pw-a"))).unwrap();
        assert!(message.starts_with("-----BEGIN PGP MESSAGE-----"));
        assert!(!message.contains("Hallo"));

        // Bob reads it and knows Alice.
        let read = decrypt(message.as_bytes(), &[(&bob, "pw-b")], &[&alice_cert]).unwrap();
        assert_eq!(read.data, b"Hallo Bob");
        assert_eq!(read.signature, SignatureStatus::valid(&alice_cert));

        // Alice can read her own sent copy.
        assert!(decrypt(message.as_bytes(), &[(&alice, "pw-a")], &[]).is_ok());

        // Without Alice's certificate the signer is unknown.
        let read = decrypt(message.as_bytes(), &[(&bob, "pw-b")], &[]).unwrap();
        assert_eq!(read.signature, SignatureStatus::UnknownKey { issuer: Some(alice.fingerprint()) });

        // A stranger cannot read it, and neither can Bob with a wrong passphrase.
        let eve = SecretKey::generate("Eve", "eve@example.org", "pw-e").unwrap();
        assert!(decrypt(message.as_bytes(), &[(&eve, "pw-e")], &[]).is_err());
        assert!(decrypt(message.as_bytes(), &[(&bob, "nope")], &[]).is_err());
    }

    #[test]
    fn encrypts_without_signature() {
        let bob = bob();
        let message = encrypt(b"anonymous", &[&bob.certificate()], None).unwrap();
        let read = decrypt(message.as_bytes(), &[(&bob, "pw-b")], &[]).unwrap();
        assert_eq!(read.signature, SignatureStatus::Unsigned);
        assert!(encrypt(b"x", &[], None).is_err());
    }

    #[test]
    fn checks_detached_signatures() {
        let alice = alice();
        let cert = alice.certificate();
        let signature = alice.sign_detached(b"Content-Type: text/plain\r\n\r\nHi\r\n", "pw-a").unwrap();
        assert!(signature.starts_with("-----BEGIN PGP SIGNATURE-----"));
        let ok = verify_detached(b"Content-Type: text/plain\r\n\r\nHi\r\n", signature.as_bytes(), &[&cert]);
        assert_eq!(ok, SignatureStatus::valid(&cert));
        let tampered = verify_detached(b"Content-Type: text/plain\r\n\r\nHo\r\n", signature.as_bytes(), &[&cert]);
        assert_eq!(tampered, SignatureStatus::Bad);
        let unknown = verify_detached(b"x", signature.as_bytes(), &[]);
        assert_eq!(unknown, SignatureStatus::UnknownKey { issuer: Some(alice.fingerprint()) });
        assert_eq!(verify_detached(b"x", b"garbage", &[&cert]), SignatureStatus::Bad);
        assert!(alice.sign_detached(b"x", "wrong").is_err());
    }

    #[test]
    fn changes_the_passphrase() {
        let mut key = alice();
        key.change_passphrase("pw-a", "new").unwrap();
        assert!(key.unlocks_with("new"));
        assert!(!key.unlocks_with("pw-a"));
        let message = encrypt(b"x", &[&key.certificate()], None).unwrap();
        assert!(decrypt(message.as_bytes(), &[(&key, "new")], &[]).is_ok());
        assert!(key.change_passphrase("wrong", "other").is_err());
    }

    #[test]
    fn extracts_emails_from_user_ids() {
        assert_eq!(email_of("Jane Doe <Jane@Example.org>").as_deref(), Some("jane@example.org"));
        assert_eq!(email_of("jane@example.org").as_deref(), Some("jane@example.org"));
        assert_eq!(email_of("Jane Doe"), None);
    }
}
