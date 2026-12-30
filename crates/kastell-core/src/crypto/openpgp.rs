//! OpenPGP keys and messages (RFC 9580), built on rPGP.
//!
//! Kastell creates v4 keys (Ed25519 for signatures, X25519 for encryption)
//! and SEIPDv1 messages, because that is what GnuPG, Thunderbird and most
//! other mail clients read today.

use std::io::Cursor;

use pgp::composed::{
    ArmorOptions, Deserializable, DetachedSignature, EncryptionCaps, KeyType, Message, MessageBuilder,
    SecretKeyParamsBuilder, SignedPublicKey, SignedPublicSubKey, SignedSecretKey, SubkeyParamsBuilder,
    VerificationResult,
};
use pgp::crypto::ecc_curve::ECCCurve;
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{RevocationCode, Signature, SignatureType};
use pgp::types::CompressionAlgorithm;
use pgp::types::{KeyDetails, Password, Tag};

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

    /// The names and addresses the key stands for. Those its owner has
    /// withdrawn are not among them.
    pub fn user_ids(&self) -> Vec<String> {
        let own = |user: &pgp::types::SignedUser, signature: &Signature| {
            signature.verify_certification(&self.0.primary_key, Tag::UserId, &user.id).is_ok()
        };
        let withdrawn = |user: &pgp::types::SignedUser| {
            // The owner's last word counts.
            let last = user.signatures.iter().filter(|signature| own(user, signature)).max_by_key(|s| s.created());
            last.is_some_and(|signature| signature.typ() == Some(SignatureType::CertRevocation))
        };
        let users = self.0.details.users.iter().filter(|user| !withdrawn(user));
        users.filter_map(|user| user.id.as_str().map(str::to_owned)).collect()
    }

    /// Whether the owner has revoked the whole key.
    pub fn is_revoked(&self) -> bool {
        !self.0.details.revocation_signatures.is_empty()
    }

    /// Whether the signature by the key itself or its subkey `by` no longer
    /// counts. If the owner only stopped using the key, what they signed
    /// before that stays valid. Otherwise someone else may have the key, who
    /// can put any date on a signature.
    fn revokes(&self, signature: &Signature, by: Option<&SignedPublicSubKey>) -> bool {
        let of_subkey = by.into_iter().flat_map(|sub| revocations(&sub.signatures));
        self.0.details.revocation_signatures.iter().chain(of_subkey).any(|revocation| {
            let retired = matches!(
                revocation.revocation_reason_code(),
                Some(RevocationCode::KeySuperseded | RevocationCode::KeyRetired)
            );
            !retired || signature.created().is_none_or(|created| Some(created) >= revocation.created())
        })
    }

    /// Takes over what was revoked in `known`, an earlier copy of the same
    /// key: a copy from before that must not bring the key back.
    pub fn keep_revocations(&mut self, known: &Certificate) {
        let (new, known) = (&mut self.0, &known.0);
        if new.fingerprint() != known.fingerprint() {
            return;
        }
        let add = |to: &mut Vec<Signature>, from: &mut dyn Iterator<Item = &Signature>| {
            for signature in from {
                if !to.contains(signature) {
                    to.push(signature.clone());
                }
            }
        };
        add(&mut new.details.revocation_signatures, &mut known.details.revocation_signatures.iter());
        for user in &mut new.details.users {
            if let Some(known) = known.details.users.iter().find(|known| known.id == user.id) {
                let withdrawn = |s: &&Signature| s.typ() == Some(SignatureType::CertRevocation);
                add(&mut user.signatures, &mut known.signatures.iter().filter(withdrawn));
            }
        }
        for sub in &mut new.public_subkeys {
            if let Some(known) =
                known.public_subkeys.iter().find(|known| known.key.fingerprint() == sub.key.fingerprint())
            {
                add(&mut sub.signatures, &mut revocations(&known.signatures));
            }
        }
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

    fn encryption_keys(&self) -> Vec<&SignedPublicSubKey> {
        if self.is_revoked() {
            return Vec::new();
        }
        let now = pgp::types::Timestamp::now();
        self.0
            .public_subkeys
            .iter()
            .filter(|sub| sub.key.algorithm().can_encrypt() && revocations(&sub.signatures).next().is_none())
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

    /// What the first valid signature is worth. `made_by` gets each subkey,
    /// or `None` for the key itself, and returns the signature that key made.
    fn judge(&self, made_by: impl Fn(Option<&SignedPublicSubKey>) -> Option<Signature>) -> Option<SignatureStatus> {
        let mut keys = std::iter::once(None).chain(self.0.public_subkeys.iter().map(Some));
        keys.find_map(|key| {
            let signature = made_by(key)?;
            Some(match self.revokes(&signature, key) {
                true => SignatureStatus::RevokedKey { fingerprint: self.fingerprint(), emails: self.emails() },
                false => SignatureStatus::valid(self),
            })
        })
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

/// The signatures with which a subkey was revoked.
fn revocations(signatures: &[Signature]) -> impl Iterator<Item = &Signature> {
    signatures.iter().filter(|signature| signature.typ() == Some(SignatureType::SubkeyRevocation))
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
        let key = params.generate(&mut rand::rng()).map_err(crypto_error)?;
        Ok(Self(key))
    }

    /// A key that names two addresses.
    #[cfg(test)]
    pub(crate) fn generate_for_two(first: &str, second: &str, passphrase: &str) -> Result<Self> {
        Self::generate_with(format!("<{first}>"), vec![format!("<{second}>")], passphrase)
    }

    /// The certificate with the whole key, its subkey or its first address
    /// revoked, as `kind` says.
    #[cfg(test)]
    pub(crate) fn revoked(&self, kind: SignatureType, reason: RevocationCode, passphrase: &str) -> Certificate {
        use pgp::packet::{SignatureConfig, Subpacket, SubpacketData};
        let (key, password) = (&self.0.primary_key, Password::from(passphrase));
        let mut config = SignatureConfig::from_key(&mut rand::rng(), key, kind).unwrap();
        let data = [
            SubpacketData::SignatureCreationTime(pgp::types::Timestamp::now()),
            SubpacketData::IssuerFingerprint(key.fingerprint()),
            SubpacketData::RevocationReason(reason, Default::default()),
        ];
        config.hashed_subpackets = data.into_iter().map(|data| Subpacket::regular(data).unwrap()).collect();
        let mut public = self.0.to_public_key();
        let primary = public.primary_key.clone();
        match kind {
            SignatureType::KeyRevocation => {
                let signature = config.sign_key(key, &password, &primary).unwrap();
                public.details.revocation_signatures.push(signature);
            }
            SignatureType::SubkeyRevocation => {
                let sub = &mut public.public_subkeys[0];
                sub.signatures.push(config.sign_subkey_binding(key, &primary, &password, &sub.key).unwrap());
            }
            _ => {
                let user = &mut public.details.users[0];
                let signature = config.sign_certification(key, &primary, &password, Tag::UserId, &user.id).unwrap();
                user.signatures.push(signature);
            }
        }
        // As it would arrive.
        Certificate::parse(Certificate(public).armored().unwrap().as_bytes()).unwrap()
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
        let mut rng = rand::rng();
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
            .filter(|sub| revocations(&sub.signatures).next().is_none())
            .find(|sub| {
                sub.signatures.iter().any(|sig| sig.key_flags().sign() && !expired(sub.key.created_at(), sig, now))
            })
            .map(|sub| &sub.key)
    }

    /// An armored detached signature over `data` (for multipart/signed).
    pub fn sign_detached(&self, data: &[u8], passphrase: &str) -> Result<String> {
        let password = Password::from(passphrase);
        let signature = match self.signing_subkey() {
            Some(sub) => {
                DetachedSignature::sign_binary_data(&mut rand::rng(), sub, &password, HashAlgorithm::Sha256, data)
            }
            None => DetachedSignature::sign_binary_data(
                &mut rand::rng(),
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
        MessageBuilder::from_bytes("", data.to_vec()).seipd_v1(&mut rand::rng(), SymmetricKeyAlgorithm::AES256);
    for recipient in recipients {
        let keys = recipient.encryption_keys();
        if keys.is_empty() {
            return Err(Error::Crypto(format!("the key {} cannot encrypt", recipient.fingerprint())));
        }
        for key in keys {
            builder.encrypt_to_key(&mut rand::rng(), &key.key).map_err(crypto_error)?;
        }
    }
    if let Some((key, passphrase)) = signer {
        builder.sign(key.signing_key(), Password::from(passphrase), HashAlgorithm::Sha256);
    }
    builder.to_armored_string(&mut rand::rng(), ArmorOptions::default()).map_err(crypto_error)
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
        let made_by = |sub: Option<&SignedPublicSubKey>| {
            let key: &dyn pgp::types::VerifyingKey = sub.map_or(&certificate.0.primary_key, |sub| &sub.key);
            message.verify_nested(&[key]).ok()?.into_iter().find_map(|result| match result {
                VerificationResult::Valid(signature) => Some(signature),
                VerificationResult::Invalid => None,
            })
        };
        if let Some(status) = certificate.judge(made_by) {
            return status;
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
    let made_by = |sub: Option<&SignedPublicSubKey>| {
        let result = match sub {
            Some(sub) => parsed.verify(&sub.key, data),
            None => parsed.verify(&certificate.0.primary_key, data),
        };
        result.is_ok().then(|| parsed.signature.clone())
    };
    certificate.judge(made_by).unwrap_or(SignatureStatus::Bad)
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

    /// Keys on people's computers and the mail they encrypted come from
    /// earlier versions, here one with rPGP 0.22.
    #[test]
    fn keys_and_mail_from_earlier_versions_stay_readable() {
        let mut key = SecretKey::parse(include_bytes!("testdata/openpgp-rpgp-0.22.asc")).unwrap();
        let message = include_bytes!("testdata/openpgp-rpgp-0.22-message.asc");
        let valid = SignatureStatus::valid(&key.certificate());
        let read = |key: &SecretKey, passphrase| decrypt(message, &[(key, passphrase)], &[&key.certificate()]);

        assert!(!key.unlocks_with("wrong"));
        assert_eq!(
            read(&key, "pw-a").unwrap(),
            Decrypted { data: b"old secret mail".into(), signature: valid.clone() }
        );

        key.change_passphrase("pw-a", "new").unwrap();
        let key = SecretKey::parse(key.armored().unwrap().as_bytes()).unwrap();
        assert_eq!(read(&key, "new").unwrap().signature, valid);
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
    fn respects_revoked_keys() {
        let alice = alice();
        let detached = alice.sign_detached(b"Hallo", "pw-a").unwrap();
        let bob = bob();
        let message = encrypt(b"Hallo", &[&bob.certificate()], Some((&alice, "pw-a"))).unwrap();
        let opened = |certificate: &Certificate| {
            decrypt(message.as_bytes(), &[(&bob, "pw-b")], &[certificate]).unwrap().signature
        };
        let judged = |certificate: &Certificate| verify_detached(b"Hallo", detached.as_bytes(), &[certificate]);
        let revoked = |kind, reason| alice.revoked(kind, reason, "pw-a");

        // Someone else may have the key: nothing it signed counts any more.
        for reason in [RevocationCode::KeyCompromised, RevocationCode::NoReason] {
            let certificate = revoked(SignatureType::KeyRevocation, reason);
            assert!(certificate.is_revoked() && !certificate.can_encrypt());
            assert!(encrypt(b"x", &[&certificate], None).is_err());
            assert!(matches!(judged(&certificate), SignatureStatus::RevokedKey { .. }));
            assert!(matches!(opened(&certificate), SignatureStatus::RevokedKey { .. }));
        }
        // Only the key for encryption is gone.
        let certificate = revoked(SignatureType::SubkeyRevocation, RevocationCode::KeyCompromised);
        assert!(!certificate.is_revoked() && !certificate.can_encrypt());
        assert!(matches!(judged(&certificate), SignatureStatus::Valid { .. }));
        // The key no longer stands for this address.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let certificate = revoked(SignatureType::CertRevocation, RevocationCode::CertUserIdInvalid);
        assert!(certificate.can_encrypt() && certificate.emails().is_empty());
        // Out of use since after the signature, and since before a later one.
        let retired = revoked(SignatureType::KeyRevocation, RevocationCode::KeyRetired);
        assert!(!retired.can_encrypt());
        assert!(matches!(judged(&retired), SignatureStatus::Valid { .. }));
        let later = alice.sign_detached(b"Hallo", "pw-a").unwrap();
        let status = verify_detached(b"Hallo", later.as_bytes(), &[&retired]);
        assert!(matches!(status, SignatureStatus::RevokedKey { .. }), "{status:?}");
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
