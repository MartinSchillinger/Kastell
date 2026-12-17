//! S/MIME (RFC 8551): X.509 certificates and CMS messages (RFC 5652).
//!
//! Supports what mail certificates from public CAs use: RSA keys, SHA-2
//! signatures (SHA-1 is still read) and AES-CBC content encryption. The
//! user's certificate and key come from a PKCS #12 file, as CAs hand them
//! out. Signatures are trusted when the certificate chains up to the
//! Mozilla roots or to a CA the user imported, and is meant for email.

use cms::builder::{
    ContentEncryptionAlgorithm, EnvelopedDataBuilder, KeyEncryptionInfo, KeyTransRecipientInfoBuilder,
    SignedDataBuilder, SignerInfoBuilder, create_signing_time_attribute,
};
use cms::cert::{CertificateChoices, IssuerAndSerialNumber};
use cms::content_info::ContentInfo;
use cms::enveloped_data::{EnvelopedData, RecipientIdentifier, RecipientInfo};
use cms::signed_data::{EncapsulatedContentInfo, SignedData, SignerIdentifier};
use const_oid::ObjectIdentifier;
use const_oid::db::{rfc5911, rfc5912};
use der_07::asn1::{Ia5StringRef, OctetStringRef};
use der_07::{Any, Decode, Encode};
use rsa::pkcs1v15::{Pkcs1v15Encrypt, Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, LineEnding};
use rsa::signature::Verifier;
use rsa::{RsaPrivateKey, RsaPublicKey};
use rustls_pki_types::{CertificateDer, UnixTime};
use sha2_010::{Digest, Sha256};
use x509_cert::Certificate;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::ext::pkix::name::GeneralName;

use super::SignatureStatus;
use crate::{Error, Result};

/// `id-kp-emailProtection` (1.3.6.1.5.5.7.3.4), as webpki wants it.
const EMAIL_PROTECTION: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x04];
/// `emailAddress` in a subject name (PKCS #9).
const EMAIL_ADDRESS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.1");

fn crypto(context: &str, error: impl std::fmt::Display) -> Error {
    Error::Crypto(format!("{context}: {error}"))
}

/// An X.509 certificate of the user or of a correspondent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmimeCertificate {
    der: Vec<u8>,
    cert: Certificate,
}

impl SmimeCertificate {
    pub fn from_der(der: &[u8]) -> Result<Self> {
        let cert = Certificate::from_der(der).map_err(|e| crypto("not a certificate", e))?;
        Ok(Self { der: der.to_vec(), cert })
    }

    /// Reads every certificate in PEM text or one DER certificate.
    pub fn parse_all(data: &[u8]) -> Result<Vec<Self>> {
        let text = String::from_utf8_lossy(data);
        if !text.contains("-----BEGIN CERTIFICATE-----") {
            return Ok(vec![Self::from_der(data)?]);
        }
        let mut certificates = Vec::new();
        for block in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
            let body = block.split("-----END CERTIFICATE-----").next().unwrap_or_default();
            let body: String = body.chars().filter(|c| !c.is_whitespace()).collect();
            let der = base64_decode(&body)?;
            certificates.push(Self::from_der(&der)?);
        }
        Ok(certificates)
    }

    pub fn der(&self) -> &[u8] {
        &self.der
    }

    pub fn pem(&self) -> String {
        let encoded = base64_encode(&self.der);
        let lines: Vec<&str> =
            encoded.as_bytes().chunks(64).map(|chunk| std::str::from_utf8(chunk).unwrap_or_default()).collect();
        format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
    }

    /// SHA-256 of the certificate, upper-case hex.
    pub fn fingerprint(&self) -> String {
        Sha256::digest(&self.der).iter().map(|b| format!("{b:02X}")).collect()
    }

    /// The email addresses of the certificate, lower case: from the
    /// subject alternative names, else from the subject.
    pub fn emails(&self) -> Vec<String> {
        let mut emails = Vec::new();
        if let Ok(Some((_, names))) = self.cert.tbs_certificate.get::<SubjectAltName>() {
            for name in names.0 {
                if let GeneralName::Rfc822Name(email) = name {
                    emails.push(email.as_str().to_lowercase());
                }
            }
        }
        for rdn in self.cert.tbs_certificate.subject.0.iter() {
            for attribute in rdn.0.iter().filter(|a| a.oid == EMAIL_ADDRESS) {
                if let Ok(email) = Ia5StringRef::try_from(&attribute.value) {
                    let email = email.as_str().to_lowercase();
                    if !emails.contains(&email) {
                        emails.push(email);
                    }
                }
            }
        }
        emails
    }

    pub fn has_email(&self, email: &str) -> bool {
        self.emails().contains(&email.to_lowercase())
    }

    /// The subject as one line, such as `CN=Alice,E=alice@example.org`.
    pub fn subject(&self) -> String {
        self.cert.tbs_certificate.subject.to_string()
    }

    pub fn issuer(&self) -> String {
        self.cert.tbs_certificate.issuer.to_string()
    }

    /// The common name of the subject, else the whole subject.
    pub fn name(&self) -> String {
        common_name(&self.cert.tbs_certificate.subject).unwrap_or_else(|| self.subject())
    }

    /// The common name of the issuer, else the whole issuer.
    pub fn issuer_name(&self) -> String {
        common_name(&self.cert.tbs_certificate.issuer).unwrap_or_else(|| self.issuer())
    }

    /// When the certificate expires, as seconds since 1970.
    pub fn not_after(&self) -> i64 {
        self.cert.tbs_certificate.validity.not_after.to_unix_duration().as_secs() as i64
    }

    pub fn is_ca(&self) -> bool {
        matches!(
            self.cert.tbs_certificate.get::<x509_cert::ext::pkix::BasicConstraints>(),
            Ok(Some((_, constraints))) if constraints.ca
        )
    }

    /// Whether mail can be encrypted to it: an RSA key that has not expired.
    pub fn can_encrypt(&self) -> bool {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        self.public_key().is_ok() && self.not_after() > now
    }

    fn public_key(&self) -> Result<RsaPublicKey> {
        let spki = self.cert.tbs_certificate.subject_public_key_info.to_der().map_err(|e| crypto("bad key", e))?;
        RsaPublicKey::from_public_key_der(&spki)
            .map_err(|_| Error::Crypto("only RSA certificates are supported".into()))
    }

    fn issuer_and_serial(&self) -> IssuerAndSerialNumber {
        IssuerAndSerialNumber {
            issuer: self.cert.tbs_certificate.issuer.clone(),
            serial_number: self.cert.tbs_certificate.serial_number.clone(),
        }
    }

    fn subject_key_id(&self) -> Option<Vec<u8>> {
        match self.cert.tbs_certificate.get::<x509_cert::ext::pkix::SubjectKeyIdentifier>() {
            Ok(Some((_, id))) => Some(id.0.as_bytes().to_vec()),
            _ => None,
        }
    }

    /// Whether a CMS identifier names this certificate.
    fn is(&self, issuer_and_serial: Option<&IssuerAndSerialNumber>, key_id: Option<&[u8]>) -> bool {
        match (issuer_and_serial, key_id) {
            (Some(ias), _) => *ias == self.issuer_and_serial(),
            (None, Some(id)) => self.subject_key_id().as_deref() == Some(id),
            (None, None) => false,
        }
    }
}

fn common_name(name: &x509_cert::name::Name) -> Option<String> {
    name.0.iter().flat_map(|rdn| rdn.0.iter()).find(|a| a.oid == const_oid::db::rfc4519::COMMON_NAME).and_then(|a| {
        der_07::asn1::Utf8StringRef::try_from(&a.value)
            .map(|s| s.as_str().to_owned())
            .or_else(|_| der_07::asn1::PrintableStringRef::try_from(&a.value).map(|s| s.as_str().to_owned()))
            .ok()
    })
}

/// The user's certificate with its private key and the chain the CA sent.
#[derive(Clone)]
pub struct SmimeIdentity {
    pub certificate: SmimeCertificate,
    /// Intermediate certificates, sent along with signatures.
    pub chain: Vec<SmimeCertificate>,
    key: RsaPrivateKey,
}

impl std::fmt::Debug for SmimeIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmimeIdentity").field("certificate", &self.certificate.subject()).finish_non_exhaustive()
    }
}

impl SmimeIdentity {
    /// Reads a PKCS #12 file (`.p12`, `.pfx`) locked with `password`.
    pub fn from_pkcs12(data: &[u8], password: &str) -> Result<Self> {
        let store = p12_keystore::KeyStore::from_pkcs12(data, password, p12_keystore::Pkcs12ImportPolicy::Relaxed)
            .map_err(|_| Error::Crypto("the file cannot be opened with this password".into()))?;
        let (_, chain) =
            store.private_key_chain().ok_or_else(|| Error::Crypto("the file holds no private key".into()))?;
        let key = RsaPrivateKey::from_pkcs8_der(chain.key().as_der())
            .map_err(|_| Error::Crypto("only RSA keys are supported".into()))?;
        let mut certificates =
            chain.certs().iter().map(|c| SmimeCertificate::from_der(c.as_der())).collect::<Result<Vec<_>>>()?;
        // The certificate that belongs to the key comes first.
        let public = RsaPublicKey::from(&key);
        let own = certificates
            .iter()
            .position(|c| c.public_key().is_ok_and(|k| k == public))
            .ok_or_else(|| Error::Crypto("no certificate for the private key".into()))?;
        let certificate = certificates.remove(own);
        Ok(Self { certificate, chain: certificates, key })
    }

    /// The private key as PKCS #8, locked with `passphrase`, for storing.
    pub fn locked_key(&self, passphrase: &str) -> Result<String> {
        let mut rng = rand08::rngs::OsRng;
        self.key
            .to_pkcs8_encrypted_pem(&mut rng, passphrase, LineEnding::LF)
            .map(|pem| pem.to_string())
            .map_err(|e| crypto("cannot lock the key", e))
    }

    /// Puts an identity back together from what [`Self::locked_key`] stored.
    pub fn unlock(certificates: &[SmimeCertificate], locked_key: &str, passphrase: &str) -> Result<Self> {
        let key = RsaPrivateKey::from_pkcs8_encrypted_pem(locked_key, passphrase)
            .map_err(|_| Error::Crypto("the S/MIME key cannot be unlocked".into()))?;
        let (first, rest) = certificates.split_first().ok_or_else(|| Error::Crypto("no certificate".into()))?;
        Ok(Self { certificate: first.clone(), chain: rest.to_vec(), key })
    }

    /// Signs `data` and returns a detached CMS SignedData (DER) with the
    /// certificate chain.
    pub fn sign_detached(&self, data: &[u8]) -> Result<Vec<u8>> {
        let content = EncapsulatedContentInfo { econtent_type: rfc5911::ID_DATA, econtent: None };
        let digest = Sha256::digest(data);
        let signer = SigningKey::<Sha256>::new(self.key.clone());
        let digest_algorithm = spki_alg(rfc5912::ID_SHA_256);
        let mut signer_info = SignerInfoBuilder::new(
            &signer,
            SignerIdentifier::IssuerAndSerialNumber(self.certificate.issuer_and_serial()),
            digest_algorithm.clone(),
            &content,
            Some(&digest),
        )
        .map_err(|e| crypto("cannot sign", e))?;
        signer_info
            .add_signed_attribute(create_signing_time_attribute().map_err(|e| crypto("cannot sign", e))?)
            .map_err(|e| crypto("cannot sign", e))?;
        let mut builder = SignedDataBuilder::new(&content);
        builder.add_digest_algorithm(digest_algorithm).map_err(|e| crypto("cannot sign", e))?;
        for certificate in std::iter::once(&self.certificate).chain(&self.chain) {
            builder
                .add_certificate(CertificateChoices::Certificate(certificate.cert.clone()))
                .map_err(|e| crypto("cannot sign", e))?;
        }
        builder.add_signer_info::<_, Signature>(signer_info).map_err(|e| crypto("cannot sign", e))?;
        let signed = builder.build().map_err(|e| crypto("cannot sign", e))?;
        signed.to_der().map_err(|e| crypto("cannot sign", e))
    }
}

fn spki_alg(oid: ObjectIdentifier) -> x509_cert::spki::AlgorithmIdentifierOwned {
    x509_cert::spki::AlgorithmIdentifierOwned { oid, parameters: None }
}

/// Encrypts `data` to the recipients with AES-256; returns a CMS
/// ContentInfo with EnvelopedData (DER).
pub fn encrypt(data: &[u8], recipients: &[&SmimeCertificate]) -> Result<Vec<u8>> {
    if recipients.is_empty() {
        return Err(Error::Crypto("no recipients".into()));
    }
    let keys = recipients.iter().map(|c| c.public_key()).collect::<Result<Vec<_>>>()?;
    let mut rngs = vec![rand08::rngs::OsRng; recipients.len()];
    let mut builder = EnvelopedDataBuilder::new(None, data, ContentEncryptionAlgorithm::Aes256Cbc, None)
        .map_err(|e| crypto("cannot encrypt", e))?;
    for ((certificate, key), rng) in recipients.iter().zip(keys).zip(rngs.iter_mut()) {
        let recipient = KeyTransRecipientInfoBuilder::new(
            RecipientIdentifier::IssuerAndSerialNumber(certificate.issuer_and_serial()),
            KeyEncryptionInfo::Rsa(key),
            rng,
        )
        .map_err(|e| crypto("cannot encrypt", e))?;
        builder.add_recipient_info(recipient).map_err(|e| crypto("cannot encrypt", e))?;
    }
    let enveloped = builder.build_with_rng(&mut rand08::rngs::OsRng).map_err(|e| crypto("cannot encrypt", e))?;
    let content = Any::encode_from(&enveloped).map_err(|e| crypto("cannot encrypt", e))?;
    ContentInfo { content_type: rfc5911::ID_ENVELOPED_DATA, content }.to_der().map_err(|e| crypto("cannot encrypt", e))
}

/// What a CMS message is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Enveloped,
    Signed,
    Other,
}

pub fn kind(data: &[u8]) -> Kind {
    match ContentInfo::from_der(data) {
        Ok(info) if info.content_type == rfc5911::ID_ENVELOPED_DATA => Kind::Enveloped,
        Ok(info) if info.content_type == rfc5911::ID_SIGNED_DATA => Kind::Signed,
        _ => Kind::Other,
    }
}

/// Decrypts EnvelopedData with whichever identity it was encrypted to.
pub fn decrypt(data: &[u8], identities: &[&SmimeIdentity]) -> Result<Vec<u8>> {
    let info = ContentInfo::from_der(data).map_err(|e| crypto("not an S/MIME message", e))?;
    if info.content_type != rfc5911::ID_ENVELOPED_DATA {
        return Err(Error::Crypto("not an encrypted S/MIME message".into()));
    }
    let enveloped: EnvelopedData = info.content.decode_as().map_err(|e| crypto("not an S/MIME message", e))?;
    let content_key = enveloped
        .recip_infos
        .0
        .iter()
        .filter_map(|recipient| match recipient {
            RecipientInfo::Ktri(ktri) => Some(ktri),
            _ => None,
        })
        .find_map(|ktri| {
            let (ias, key_id) = match &ktri.rid {
                RecipientIdentifier::IssuerAndSerialNumber(ias) => (Some(ias), None),
                RecipientIdentifier::SubjectKeyIdentifier(id) => (None, Some(id.0.as_bytes())),
            };
            identities
                .iter()
                .filter(|identity| identity.certificate.is(ias, key_id))
                .find_map(|identity| identity.key.decrypt(Pkcs1v15Encrypt, ktri.enc_key.as_bytes()).ok())
        })
        .ok_or_else(|| Error::Crypto("the message is not encrypted to any of your certificates".into()))?;
    let encrypted = &enveloped.encrypted_content;
    let ciphertext = encrypted
        .encrypted_content
        .as_ref()
        .ok_or_else(|| Error::Crypto("the message has no content".into()))?
        .as_bytes();
    let iv = encrypted
        .content_enc_alg
        .parameters
        .as_ref()
        .and_then(|p| p.decode_as::<OctetStringRef<'_>>().ok())
        .map(|iv| iv.as_bytes().to_vec())
        .ok_or_else(|| Error::Crypto("the message has no IV".into()))?;
    decrypt_cbc(encrypted.content_enc_alg.oid, &content_key, &iv, ciphertext)
}

fn decrypt_cbc(algorithm: ObjectIdentifier, key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    use cbc_01::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
    fn run<C: BlockDecryptMut + KeyIvInit>(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
        C::new_from_slices(key, iv)
            .map_err(|_| Error::Crypto("bad key or IV".into()))?
            .decrypt_padded_vec_mut::<Pkcs7>(data)
            .map_err(|_| Error::Crypto("the message cannot be decrypted".into()))
    }
    match algorithm {
        rfc5911::ID_AES_128_CBC => run::<cbc_01::Decryptor<aes_08::Aes128>>(key, iv, data),
        rfc5911::ID_AES_192_CBC => run::<cbc_01::Decryptor<aes_08::Aes192>>(key, iv, data),
        rfc5911::ID_AES_256_CBC => run::<cbc_01::Decryptor<aes_08::Aes256>>(key, iv, data),
        other => Err(Error::Crypto(format!("unsupported content encryption {other}"))),
    }
}

/// The result of checking an S/MIME signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub status: SignatureStatus,
    /// The certificates in the signature, signer first: worth keeping for
    /// encrypting to the sender later.
    pub certificates: Vec<SmimeCertificate>,
    /// The signed content, for opaque signatures (`None` when detached).
    pub content: Option<Vec<u8>>,
}

/// Checks CMS SignedData. `content` is the signed data of a detached
/// signature; opaque signatures carry their own. `trusted` are CAs the user
/// trusts on top of the Mozilla roots.
pub fn verify(signature: &[u8], content: Option<&[u8]>, trusted: &[&SmimeCertificate]) -> Result<Verified> {
    let info = ContentInfo::from_der(signature).map_err(|e| crypto("not an S/MIME signature", e))?;
    if info.content_type != rfc5911::ID_SIGNED_DATA {
        return Err(Error::Crypto("not an S/MIME signature".into()));
    }
    let signed: SignedData = info.content.decode_as().map_err(|e| crypto("not an S/MIME signature", e))?;
    let attached = signed
        .encap_content_info
        .econtent
        .as_ref()
        .and_then(|any| any.decode_as::<OctetStringRef<'_>>().ok())
        .map(|octets| octets.as_bytes().to_vec());
    let data = match (&attached, content) {
        (Some(data), _) => data.clone(),
        (None, Some(data)) => data.to_vec(),
        (None, None) => return Err(Error::Crypto("the signed content is missing".into())),
    };
    let certificates: Vec<SmimeCertificate> = signed
        .certificates
        .iter()
        .flat_map(|set| set.0.iter())
        .filter_map(|choice| match choice {
            CertificateChoices::Certificate(cert) => cert.to_der().ok(),
            _ => None,
        })
        .filter_map(|der| SmimeCertificate::from_der(&der).ok())
        .collect();
    let Some(signer_info) = signed.signer_infos.0.iter().next() else {
        return Ok(Verified { status: SignatureStatus::Unsigned, certificates, content: attached });
    };
    let (ias, key_id) = match &signer_info.sid {
        SignerIdentifier::IssuerAndSerialNumber(ias) => (Some(ias), None),
        SignerIdentifier::SubjectKeyIdentifier(id) => (None, Some(id.0.as_bytes())),
    };
    let Some(signer) = certificates.iter().find(|c| c.is(ias, key_id)).cloned() else {
        return Ok(Verified { status: SignatureStatus::UnknownKey { issuer: None }, certificates, content: attached });
    };
    let mut ordered = vec![signer.clone()];
    ordered.extend(certificates.iter().filter(|c| **c != signer).cloned());
    let digest_oid = signer_info.digest_alg.oid;
    let Some(content_digest) = digest(digest_oid, &data) else {
        return Ok(Verified {
            status: SignatureStatus::UnknownKey { issuer: None },
            certificates: ordered,
            content: attached,
        });
    };
    // With signed attributes, the signature covers them, and they hold the digest.
    let signed_bytes = match &signer_info.signed_attrs {
        Some(attributes) => {
            let message_digest = attributes
                .iter()
                .find(|a| a.oid == rfc5911::ID_MESSAGE_DIGEST)
                .and_then(|a| a.values.iter().next())
                .and_then(|v| v.decode_as::<OctetStringRef<'_>>().ok())
                .map(|v| v.as_bytes().to_vec());
            if message_digest.as_deref() != Some(content_digest.as_slice()) {
                return Ok(Verified { status: SignatureStatus::Bad, certificates: ordered, content: attached });
            }
            attributes.to_der().map_err(|e| crypto("bad signed attributes", e))?
        }
        None => data.clone(),
    };
    let valid = match signer.public_key() {
        Ok(key) => verify_rsa(digest_oid, key, &signed_bytes, signer_info.signature.as_bytes()),
        Err(_) => {
            return Ok(Verified {
                status: SignatureStatus::UnknownKey { issuer: None },
                certificates: ordered,
                content: attached,
            });
        }
    };
    let status = if !valid {
        SignatureStatus::Bad
    } else if is_trusted(&signer, &certificates, trusted) {
        SignatureStatus::Valid { fingerprint: signer.fingerprint(), emails: signer.emails() }
    } else {
        SignatureStatus::Untrusted { fingerprint: signer.fingerprint(), emails: signer.emails() }
    };
    Ok(Verified { status, certificates: ordered, content: attached })
}

fn digest(algorithm: ObjectIdentifier, data: &[u8]) -> Option<Vec<u8>> {
    Some(match algorithm {
        rfc5912::ID_SHA_256 => Sha256::digest(data).to_vec(),
        rfc5912::ID_SHA_384 => sha2_010::Sha384::digest(data).to_vec(),
        rfc5912::ID_SHA_512 => sha2_010::Sha512::digest(data).to_vec(),
        rfc5912::ID_SHA_1 => sha1::Sha1::digest(data).to_vec(),
        _ => return None,
    })
}

fn verify_rsa(digest: ObjectIdentifier, key: RsaPublicKey, message: &[u8], signature: &[u8]) -> bool {
    let Ok(signature) = Signature::try_from(signature) else { return false };
    match digest {
        rfc5912::ID_SHA_256 => VerifyingKey::<Sha256>::new(key).verify(message, &signature).is_ok(),
        rfc5912::ID_SHA_384 => VerifyingKey::<sha2_010::Sha384>::new(key).verify(message, &signature).is_ok(),
        rfc5912::ID_SHA_512 => VerifyingKey::<sha2_010::Sha512>::new(key).verify(message, &signature).is_ok(),
        rfc5912::ID_SHA_1 => VerifyingKey::<sha1::Sha1>::new(key).verify(message, &signature).is_ok(),
        _ => false,
    }
}

/// Whether the certificate chains up to a trusted root, is valid now and
/// is meant for email.
fn is_trusted(signer: &SmimeCertificate, others: &[SmimeCertificate], trusted: &[&SmimeCertificate]) -> bool {
    let signer_der = CertificateDer::from(signer.der());
    let Ok(end_entity) = webpki::EndEntityCert::try_from(&signer_der) else { return false };
    let intermediates: Vec<CertificateDer<'_>> =
        others.iter().filter(|c| *c != signer).map(|c| CertificateDer::from(c.der())).collect();
    let own_roots: Vec<CertificateDer<'_>> = trusted.iter().map(|c| CertificateDer::from(c.der())).collect();
    let mut anchors: Vec<rustls_pki_types::TrustAnchor<'_>> = webpki_roots::TLS_SERVER_ROOTS.to_vec();
    anchors.extend(own_roots.iter().filter_map(|der| webpki::anchor_from_trusted_cert(der).ok()));
    end_entity
        .verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &anchors,
            &intermediates,
            UnixTime::now(),
            webpki::KeyUsage::required(EMAIL_PROTECTION),
            None,
            None,
        )
        .is_ok()
}

fn base64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn base64_decode(text: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text).map_err(|e| crypto("bad PEM", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CA: &[u8] = include_bytes!("testdata/ca.pem");
    const ALICE_P12: &[u8] = include_bytes!("testdata/alice.p12");
    const BOB_P12: &[u8] = include_bytes!("testdata/bob.p12");
    const BOB: &[u8] = include_bytes!("testdata/bob.pem");

    fn alice() -> SmimeIdentity {
        SmimeIdentity::from_pkcs12(ALICE_P12, &crate::crypto::test_password("alice")).unwrap()
    }

    fn ca() -> SmimeCertificate {
        SmimeCertificate::parse_all(CA).unwrap().remove(0)
    }

    #[test]
    fn reads_pkcs12_and_certificates() {
        let alice = alice();
        assert_eq!(alice.certificate.emails(), ["alice@example.org"]);
        assert_eq!(alice.certificate.name(), "Alice");
        assert_eq!(alice.certificate.issuer_name(), "Kastell Test CA");
        assert_eq!(alice.chain, [ca()]);
        assert!(alice.certificate.can_encrypt());
        assert!(!alice.certificate.is_ca());
        assert!(ca().is_ca());
        assert_eq!(alice.certificate.fingerprint().len(), 64);
        assert!(SmimeIdentity::from_pkcs12(ALICE_P12, &crate::crypto::test_password("bob")).is_err());
        let again = SmimeCertificate::parse_all(alice.certificate.pem().as_bytes()).unwrap();
        assert_eq!(again, std::slice::from_ref(&alice.certificate));
    }

    #[test]
    fn locks_and_unlocks_the_key() {
        let alice = alice();
        let locked = alice.locked_key("geheim").unwrap();
        assert!(locked.contains("ENCRYPTED PRIVATE KEY"));
        let certificates = [alice.certificate.clone(), ca()];
        let unlocked = SmimeIdentity::unlock(&certificates, &locked, "geheim").unwrap();
        assert_eq!(unlocked.certificate, alice.certificate);
        assert!(SmimeIdentity::unlock(&certificates, &locked, "falsch").is_err());
    }

    #[test]
    fn encrypts_and_decrypts() {
        let alice = alice();
        let bob = SmimeIdentity::from_pkcs12(BOB_P12, &crate::crypto::test_password("bob")).unwrap();
        let message = b"Content-Type: text/plain\r\n\r\nHallo Bob\r\n";
        let encrypted = encrypt(message, &[&bob.certificate, &alice.certificate]).unwrap();
        assert_eq!(kind(&encrypted), Kind::Enveloped);
        assert_eq!(decrypt(&encrypted, &[&bob]).unwrap(), message);
        assert_eq!(decrypt(&encrypted, &[&alice]).unwrap(), message);
        let stranger = SmimeIdentity::from_pkcs12(ALICE_P12, &crate::crypto::test_password("alice")).unwrap();
        let only_bob = encrypt(message, &[&bob.certificate]).unwrap();
        assert!(decrypt(&only_bob, &[&stranger]).is_err());
    }

    #[test]
    fn signs_and_verifies() {
        let alice = alice();
        let data = b"Content-Type: text/plain\r\n\r\nUnterschrieben\r\n";
        let signature = alice.sign_detached(data).unwrap();
        assert_eq!(kind(&signature), Kind::Signed);

        let ca = ca();
        let verified = verify(&signature, Some(data), &[&ca]).unwrap();
        assert!(verified.status.signed_by("alice@example.org"), "{:?}", verified.status);
        assert_eq!(verified.certificates[0], alice.certificate);
        // Without trusting the test CA the signature is fine, the signer unknown.
        let untrusted = verify(&signature, Some(data), &[]).unwrap();
        assert!(matches!(untrusted.status, SignatureStatus::Untrusted { .. }), "{:?}", untrusted.status);
        assert_eq!(verify(&signature, Some(b"changed"), &[&ca]).unwrap().status, SignatureStatus::Bad);
    }

    #[test]
    fn parses_pem_certificates() {
        let certificates = SmimeCertificate::parse_all(&[BOB, CA].concat()).unwrap();
        assert_eq!(certificates.len(), 2);
        assert!(certificates[0].has_email("BOB@example.org"));
    }
}
