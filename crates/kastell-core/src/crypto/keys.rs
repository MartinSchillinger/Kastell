//! Where OpenPGP keys live.
//!
//! Secret keys are stored in the local database, locked with a random
//! passphrase per account that only the operating system keychain holds.
//! Keys imported with a passphrase of their own are re-locked with it, so
//! nothing has to be typed when reading or sending mail. Certificates of
//! correspondents are stored as they are.

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;

use super::SignatureStatus;
use super::openpgp::{Certificate, SecretKey};
use super::smime::{SmimeCertificate, SmimeIdentity};
use crate::account::AccountId;
use crate::secrets::{SecretKind, SecretStore};
use crate::store::{
    KeyAddress, Removed, Store, StoredCertificate, StoredSecretKey, StoredSmimeCertificate, StoredSmimeIdentity,
};
use crate::{Error, Result};

/// Where a certificate came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Derived from one of the user's secret keys.
    Own,
    /// Imported by the user from a file.
    Import,
    /// Found in a contact card.
    Contact,
    /// Sent along in an Autocrypt header.
    Autocrypt,
    /// Looked up with the Web Key Directory.
    Wkd,
    /// Taken from a signed message.
    Message,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Own => "own",
            Self::Import => "import",
            Self::Contact => "contact",
            Self::Autocrypt => "autocrypt",
            Self::Wkd => "wkd",
            Self::Message => "message",
        }
    }

    /// Which key wins when several are known for an address: the user's
    /// own choices first, then the more trustworthy sources.
    fn rank(self) -> u8 {
        match self {
            Self::Own => 0,
            Self::Import => 1,
            Self::Contact => 2,
            Self::Wkd => 3,
            Self::Autocrypt => 4,
            Self::Message => 5,
        }
    }

    /// Whether someone other than the key's owner vouches for it: the user,
    /// or the domain of the address.
    fn is_verified(self) -> bool {
        matches!(self, Self::Own | Self::Import | Self::Contact | Self::Wkd)
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Own, Self::Import, Self::Contact, Self::Autocrypt, Self::Wkd, Self::Message]
            .into_iter()
            .find(|source| source.as_str() == value)
    }
}

/// A secret key that is ready to use, with the passphrase that unlocks it.
#[derive(Debug, Clone)]
pub struct UnlockedKey {
    pub key: SecretKey,
    pub passphrase: String,
}

impl UnlockedKey {
    pub fn as_pair(&self) -> (&SecretKey, &str) {
        (&self.key, &self.passphrase)
    }
}

/// The user's keys and the certificates of correspondents.
pub struct Keyring<'a> {
    store: &'a Store,
    secrets: &'a dyn SecretStore,
}

impl<'a> Keyring<'a> {
    pub fn new(store: &'a Store, secrets: &'a dyn SecretStore) -> Self {
        Self { store, secrets }
    }

    /// The account's passphrase, created on first use.
    fn passphrase(&self, account: AccountId) -> Result<String> {
        if let Some(passphrase) = self.secrets.get(account, SecretKind::OpenPgpPassphrase)? {
            return Ok(passphrase);
        }
        let bytes: [u8; 32] = rand::random();
        let passphrase = STANDARD_NO_PAD.encode(bytes);
        self.secrets.set(account, SecretKind::OpenPgpPassphrase, &passphrase)?;
        Ok(passphrase)
    }

    fn keep(&self, account: AccountId, key: &SecretKey) -> Result<()> {
        self.store.save_secret_key(&StoredSecretKey {
            fingerprint: key.fingerprint(),
            account,
            armored: key.armored()?,
        })?;
        self.add_certificate(&key.certificate(), Source::Own)
    }

    /// Creates a new key for the account and makes it the one in use.
    pub fn create_key(&self, account: AccountId, name: &str, email: &str) -> Result<Certificate> {
        let key = SecretKey::generate(name, email, &self.passphrase(account)?)?;
        self.keep(account, &key)?;
        Ok(key.certificate())
    }

    /// Imports a secret key (for example a GnuPG or Thunderbird backup)
    /// that is locked with `passphrase`, and makes it the one in use.
    pub fn import_secret_key(&self, account: AccountId, data: &[u8], passphrase: &str) -> Result<Certificate> {
        let mut key = SecretKey::parse(data)?;
        if !key.unlocks_with(passphrase) {
            return Err(Error::Crypto("the passphrase does not unlock this key".into()));
        }
        key.change_passphrase(passphrase, &self.passphrase(account)?)?;
        self.keep(account, &key)?;
        Ok(key.certificate())
    }

    /// Exports a secret key as a backup, locked with a passphrase the user
    /// chooses.
    pub fn export_secret_key(&self, account: AccountId, fingerprint: &str, passphrase: &str) -> Result<String> {
        if passphrase.is_empty() {
            return Err(Error::Crypto("a backup needs a passphrase".into()));
        }
        let mut unlocked = self
            .secret_keys(account)?
            .into_iter()
            .find(|unlocked| unlocked.key.fingerprint() == fingerprint)
            .ok_or_else(|| Error::Crypto(format!("no secret key {fingerprint}")))?;
        unlocked.key.change_passphrase(&unlocked.passphrase, passphrase)?;
        unlocked.key.armored()
    }

    /// The account's secret keys, newest (the one in use) first.
    pub fn secret_keys(&self, account: AccountId) -> Result<Vec<UnlockedKey>> {
        let stored = self.store.secret_keys(account)?;
        if stored.is_empty() {
            return Ok(Vec::new());
        }
        let passphrase = self.passphrase(account)?;
        stored
            .iter()
            .map(|stored| {
                Ok(UnlockedKey { key: SecretKey::parse(stored.armored.as_bytes())?, passphrase: passphrase.clone() })
            })
            .collect()
    }

    /// The key that signs the account's mail.
    pub fn signing_key(&self, account: AccountId) -> Result<Option<UnlockedKey>> {
        Ok(self.secret_keys(account)?.into_iter().next())
    }

    /// Removes a secret key. Mail encrypted to it can no longer be read.
    pub fn remove_secret_key(&self, fingerprint: &str) -> Result<()> {
        self.store.delete_secret_key(fingerprint)
    }

    /// Stores a certificate the user chose. It counts for every address it
    /// names.
    pub fn add_certificate(&self, certificate: &Certificate, source: Source) -> Result<()> {
        self.store_certificate(certificate, source, &certificate.emails())
    }

    /// Stores a certificate for some of the addresses it names. Of several
    /// sources, the more trustworthy one stays.
    fn store_certificate(&self, certificate: &Certificate, source: Source, emails: &[String]) -> Result<()> {
        let known_better = |known: &str| Source::parse(known).is_some_and(|known: Source| known.rank() < source.rank());
        let fingerprint = certificate.fingerprint();
        let known = self.store.certificate(&fingerprint)?;
        let mut certificate = certificate.clone();
        if let Some(Ok(known)) = known.as_ref().map(|known| Certificate::parse(known.armored.as_bytes())) {
            certificate.keep_revocations(&known);
        }
        self.store.save_certificate(&StoredCertificate {
            fingerprint: fingerprint.clone(),
            armored: certificate.armored()?,
            emails: certificate.emails(),
            source: match known {
                Some(known) if known_better(&known.source) => known.source,
                _ => source.as_str().to_owned(),
            },
        })?;
        for email in emails.iter().filter(|email| certificate.has_email(email)) {
            let known = self.store.key_addresses(email)?.into_iter().find(|known| known.fingerprint == fingerprint);
            // Seeing a key again doesn't make it newer, unless someone
            // vouches for it (see `certificate_for`).
            if known.is_some_and(|k| known_better(&k.source) || k.source == source.as_str() && !source.is_verified()) {
                continue;
            }
            self.store.save_key_address(&KeyAddress {
                fingerprint: fingerprint.clone(),
                email: email.to_lowercase(),
                source: source.as_str().to_owned(),
            })?;
        }
        Ok(())
    }

    /// Imports every certificate in `data` and returns them.
    pub fn import_certificates(&self, data: &[u8], source: Source) -> Result<Vec<Certificate>> {
        let certificates = Certificate::parse_all(data)?;
        for certificate in &certificates {
            self.add_certificate(certificate, source)?;
        }
        Ok(certificates)
    }

    fn parse_stored(stored: Vec<StoredCertificate>) -> Vec<Certificate> {
        stored.iter().filter_map(|stored| Certificate::parse(stored.armored.as_bytes()).ok()).collect()
    }

    /// Every known certificate with where it came from, most recently
    /// updated first.
    pub fn certificates_with_source(&self) -> Result<Vec<(Certificate, Source)>> {
        Ok(self
            .store
            .certificates()?
            .iter()
            .filter_map(|stored| {
                let certificate = Certificate::parse(stored.armored.as_bytes()).ok()?;
                Some((certificate, Source::parse(&stored.source).unwrap_or(Source::Import)))
            })
            .collect())
    }

    /// Every known certificate, for checking signatures.
    pub fn certificates(&self) -> Result<Vec<Certificate>> {
        Ok(Self::parse_stored(self.store.certificates()?))
    }

    /// The certificate to encrypt to for an address, if there is one that
    /// can encrypt.
    pub fn certificate_for(&self, email: &str) -> Result<Option<Certificate>> {
        let known = self.store.key_addresses(email)?;
        let mut known: Vec<_> = known
            .into_iter()
            .enumerate()
            .filter_map(|(added, known)| Some((Source::parse(&known.source)?, added, known.fingerprint)))
            .collect();
        // Of the user's own choices and lookups, the newest wins. Of the
        // keys that came along with mail, the first one stays: anyone can
        // send another one under the same address.
        known.sort_by_key(|(source, added, _)| {
            (source.rank(), if source.is_verified() { usize::MAX - added } else { *added })
        });
        for (_, _, fingerprint) in known {
            let Some(stored) = self.store.certificate(&fingerprint)? else { continue };
            if let Ok(certificate) = Certificate::parse(stored.armored.as_bytes())
                && certificate.has_email(email)
                && certificate.can_encrypt()
            {
                return Ok(Some(certificate));
            }
        }
        Ok(None)
    }

    /// Stores a certificate learned in passing (Autocrypt, WKD, a contact)
    /// for the addresses it was found under, whatever other addresses it
    /// names. Tells whether it was new.
    pub fn learn(&self, certificate: &Certificate, source: Source, emails: &[String]) -> Result<bool> {
        let known = self.store.certificate(&certificate.fingerprint())?.is_some();
        self.store_certificate(certificate, source, emails)?;
        Ok(!known)
    }

    /// What a signature is worth for a message from `sender`: whether the
    /// signer is the sender, and whether the key is known to be theirs.
    /// `certificates` are those of an S/MIME signature.
    pub fn judge(
        &self,
        status: SignatureStatus,
        sender: Option<&str>,
        certificates: &[SmimeCertificate],
    ) -> Result<SignatureStatus> {
        let SignatureStatus::Valid { fingerprint, mut emails } = status else { return Ok(status) };
        let sender = sender.unwrap_or_default().to_lowercase();
        let Some(position) = emails.iter().position(|email| *email == sender) else {
            return Ok(SignatureStatus::OtherSigner { fingerprint, emails });
        };
        // The address that counts comes first.
        emails.swap(0, position);
        // For S/MIME, an authority has checked the address. An OpenPGP
        // signature may sit inside an S/MIME message, so the signer counts.
        if certificates.iter().any(|certificate| certificate.fingerprint() == fingerprint) {
            return Ok(SignatureStatus::Valid { fingerprint, emails });
        }
        let verified = self
            .store
            .key_addresses(&sender)?
            .iter()
            .filter(|known| known.fingerprint == fingerprint)
            .any(|known| Source::parse(&known.source).is_some_and(Source::is_verified));
        if verified {
            return Ok(SignatureStatus::Valid { fingerprint, emails });
        }
        Ok(match self.certificate_for(&sender)? {
            Some(known) if known.fingerprint() != fingerprint => SignatureStatus::ChangedKey { fingerprint, emails },
            _ => SignatureStatus::Unverified { fingerprint, emails },
        })
    }

    /// The addresses that have no usable certificate.
    pub fn missing_certificates<'e>(&self, emails: impl IntoIterator<Item = &'e str>) -> Result<Vec<String>> {
        let mut missing = Vec::new();
        for email in emails {
            if self.certificate_for(email)?.is_none() {
                missing.push(email.to_owned());
            }
        }
        Ok(missing)
    }

    /// Removes a certificate and returns what [`Self::put_back`] needs, or
    /// `None` if there is none.
    pub fn take_openpgp(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.store.take_openpgp(fingerprint)
    }

    /// Brings a removed certificate of either kind back as it was.
    pub fn put_back(&self, removed: &Removed) -> Result<()> {
        self.store.put_back(removed)
    }

    // S/MIME. The private key is locked with the same keychain passphrase.

    /// Imports the user's S/MIME certificate and key from a PKCS #12 file
    /// and makes it the one in use. CAs in the file are not trusted by this.
    pub fn import_smime_identity(&self, account: AccountId, data: &[u8], password: &str) -> Result<SmimeCertificate> {
        let identity = SmimeIdentity::from_pkcs12(data, password)?;
        let certificates: String =
            std::iter::once(&identity.certificate).chain(&identity.chain).map(SmimeCertificate::pem).collect();
        self.store.save_smime_identity(&StoredSmimeIdentity {
            fingerprint: identity.certificate.fingerprint(),
            account,
            certificates,
            locked_key: identity.locked_key(&self.passphrase(account)?)?,
        })?;
        self.add_smime_certificate(&identity.certificate, Source::Own, false)?;
        Ok(identity.certificate)
    }

    /// The account's S/MIME identities, newest (the one in use) first.
    pub fn smime_identities(&self, account: AccountId) -> Result<Vec<SmimeIdentity>> {
        let stored = self.store.smime_identities(account)?;
        if stored.is_empty() {
            return Ok(Vec::new());
        }
        let passphrase = self.passphrase(account)?;
        stored
            .iter()
            .map(|stored| {
                let certificates = SmimeCertificate::parse_all(stored.certificates.as_bytes())?;
                SmimeIdentity::unlock(&certificates, &stored.locked_key, &passphrase)
            })
            .collect()
    }

    /// The certificates of the account's identities, without unlocking keys.
    pub fn smime_identity_certificates(&self, account: AccountId) -> Result<Vec<SmimeCertificate>> {
        Ok(self
            .store
            .smime_identities(account)?
            .iter()
            .filter_map(|stored| SmimeCertificate::parse_all(stored.certificates.as_bytes()).ok()?.into_iter().next())
            .collect())
    }

    pub fn remove_smime_identity(&self, fingerprint: &str) -> Result<()> {
        self.store.delete_smime_identity(fingerprint)
    }

    /// Stores an S/MIME certificate. An existing one keeps its source unless
    /// the user imported the new one.
    fn add_smime_certificate(&self, certificate: &SmimeCertificate, source: Source, trusted: bool) -> Result<()> {
        let fingerprint = certificate.fingerprint();
        let existing = self.store.smime_certificates()?.into_iter().find(|c| c.fingerprint == fingerprint);
        let (source, trusted) = match existing {
            Some(existing) if source != Source::Import && source != Source::Own => {
                (existing.source, existing.trusted || trusted)
            }
            _ => (source.as_str().to_owned(), trusted),
        };
        self.store.save_smime_certificate(&StoredSmimeCertificate {
            fingerprint,
            pem: certificate.pem(),
            emails: certificate.emails(),
            source,
            trusted,
        })
    }

    /// Imports certificates (PEM or DER) from a file. CA certificates the
    /// user imports are trusted for checking signatures.
    pub fn import_smime_certificates(&self, data: &[u8]) -> Result<Vec<SmimeCertificate>> {
        let certificates = SmimeCertificate::parse_all(data)?;
        for certificate in &certificates {
            self.add_smime_certificate(certificate, Source::Import, certificate.is_ca())?;
        }
        Ok(certificates)
    }

    /// Remembers the signer's certificate of a message, so that mail to
    /// them can be encrypted: only if a trusted authority issued it to the
    /// sender (see [`Self::judge`]). Anyone can make a certificate that
    /// names someone else.
    pub fn learn_smime(&self, signature: &SignatureStatus, certificates: &[SmimeCertificate]) -> Result<()> {
        let SignatureStatus::Valid { fingerprint, .. } = signature else { return Ok(()) };
        for certificate in certificates.iter().filter(|c| c.fingerprint() == *fingerprint && !c.is_ca()) {
            self.add_smime_certificate(certificate, Source::Message, false)?;
        }
        Ok(())
    }

    /// Every stored S/MIME certificate with its source and whether it is a
    /// trusted CA, most recently updated first.
    pub fn smime_certificates(&self) -> Result<Vec<(SmimeCertificate, Source, bool)>> {
        Ok(self
            .store
            .smime_certificates()?
            .iter()
            .filter_map(|stored| {
                let certificate = SmimeCertificate::parse_all(stored.pem.as_bytes()).ok()?.into_iter().next()?;
                Some((certificate, Source::parse(&stored.source).unwrap_or(Source::Import), stored.trusted))
            })
            .collect())
    }

    /// The CAs the user trusts on top of the Mozilla roots.
    pub fn trusted_cas(&self) -> Result<Vec<SmimeCertificate>> {
        Ok(self.smime_certificates()?.into_iter().filter(|(_, _, trusted)| *trusted).map(|(c, _, _)| c).collect())
    }

    /// The S/MIME certificate to encrypt to for an address.
    pub fn smime_certificate_for(&self, email: &str) -> Result<Option<SmimeCertificate>> {
        let mut candidates: Vec<(SmimeCertificate, Source)> = self
            .smime_certificates()?
            .into_iter()
            .filter(|(c, _, _)| c.has_email(email) && c.can_encrypt() && !c.is_ca())
            .map(|(c, source, _)| (c, source))
            .collect();
        candidates.sort_by_key(|(_, source)| source.rank());
        Ok(candidates.into_iter().next().map(|(c, _)| c))
    }

    /// The addresses that have no S/MIME certificate to encrypt to.
    pub fn missing_smime_certificates<'e>(&self, emails: impl IntoIterator<Item = &'e str>) -> Result<Vec<String>> {
        let mut missing = Vec::new();
        for email in emails {
            if self.smime_certificate_for(email)?.is_none() {
                missing.push(email.to_owned());
            }
        }
        Ok(missing)
    }

    /// See [`Self::take_openpgp`].
    pub fn take_smime(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.store.take_smime(fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Account, AuthMethod, EmailAddress};
    use crate::crypto::{openpgp, pgp_mime};
    use crate::secrets::MemoryStore;

    fn setup() -> (Store, MemoryStore, AccountId) {
        let store = Store::open_in_memory().unwrap();
        let account = Account::jmap(
            EmailAddress::parse("alice@example.org").unwrap(),
            "https://mail.example.org/.well-known/jmap".parse().unwrap(),
            AuthMethod::Password { username: "alice@example.org".into() },
        );
        store.save_account(&account).unwrap();
        (store, MemoryStore::default(), account.id)
    }

    #[test]
    fn creates_keys_locked_with_a_keychain_passphrase() {
        let (store, secrets, account) = setup();
        let keyring = Keyring::new(&store, &secrets);
        assert!(keyring.signing_key(account).unwrap().is_none());

        let cert = keyring.create_key(account, "Alice", "alice@example.org").unwrap();
        let passphrase = secrets.get(account, SecretKind::OpenPgpPassphrase).unwrap().unwrap();
        assert!(passphrase.len() >= 40);

        // The database only holds the locked key.
        let stored = store.secret_keys(account).unwrap();
        assert_eq!(stored.len(), 1);
        let locked = SecretKey::parse(stored[0].armored.as_bytes()).unwrap();
        assert!(!locked.unlocks_with(""));
        assert!(locked.unlocks_with(&passphrase));

        let signing = keyring.signing_key(account).unwrap().unwrap();
        assert_eq!(signing.key.fingerprint(), cert.fingerprint());
        assert!(signing.key.unlocks_with(&signing.passphrase));

        // The own certificate is known, so the user can encrypt to themselves.
        assert_eq!(keyring.certificate_for("ALICE@example.org").unwrap().unwrap().fingerprint(), cert.fingerprint());
        assert_eq!(store.certificate(&cert.fingerprint()).unwrap().unwrap().source, "own");
    }

    #[test]
    fn imports_and_exports_secret_keys() {
        let (store, secrets, account) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let backup = SecretKey::generate("Alice", "alice@example.org", "my own passphrase").unwrap();
        let armored = backup.armored().unwrap();

        assert!(keyring.import_secret_key(account, armored.as_bytes(), "wrong").is_err());
        let cert = keyring.import_secret_key(account, armored.as_bytes(), "my own passphrase").unwrap();
        assert_eq!(cert.fingerprint(), backup.fingerprint());

        // Re-locked with the keychain passphrase.
        let signing = keyring.signing_key(account).unwrap().unwrap();
        assert_ne!(signing.passphrase, "my own passphrase");
        assert!(signing.key.unlocks_with(&signing.passphrase));

        // A backup needs a passphrase and is locked with it.
        assert!(keyring.export_secret_key(account, &cert.fingerprint(), "").is_err());
        let exported = keyring.export_secret_key(account, &cert.fingerprint(), "backup-pw").unwrap();
        let exported = SecretKey::parse(exported.as_bytes()).unwrap();
        assert!(exported.unlocks_with("backup-pw"));
        assert!(keyring.export_secret_key(account, "0000", "x").is_err());

        // The newest key signs; older keys still decrypt.
        let old = keyring.signing_key(account).unwrap().unwrap();
        let message = openpgp::encrypt(b"old mail", &[&old.key.certificate()], None).unwrap();
        let new = keyring.create_key(account, "Alice", "alice@example.org").unwrap();
        let keys = keyring.secret_keys(account).unwrap();
        assert_eq!(keys[0].key.fingerprint(), new.fingerprint());
        let pairs: Vec<_> = keys.iter().map(UnlockedKey::as_pair).collect();
        assert_eq!(openpgp::decrypt(message.as_bytes(), &pairs, &[]).unwrap().data, b"old mail");

        keyring.remove_secret_key(&new.fingerprint()).unwrap();
        assert_eq!(keyring.secret_keys(account).unwrap().len(), 1);
    }

    #[test]
    fn finds_certificates_by_address() {
        let (store, secrets, _) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let bob = SecretKey::generate("Bob", "Bob@Example.org", "pw").unwrap().certificate();
        let carol = SecretKey::generate("Carol", "carol@example.org", "pw").unwrap().certificate();
        let both = format!("{}\n{}", bob.armored().unwrap(), carol.armored().unwrap());
        assert_eq!(keyring.import_certificates(both.as_bytes(), Source::Import).unwrap().len(), 2);

        assert_eq!(keyring.certificate_for("bob@example.org").unwrap().unwrap().fingerprint(), bob.fingerprint());
        assert!(keyring.certificate_for("ob@example.org").unwrap().is_none());
        assert_eq!(
            keyring.missing_certificates(["bob@example.org", "dave@example.org"]).unwrap(),
            ["dave@example.org"]
        );
        assert_eq!(keyring.certificates().unwrap().len(), 2);

        // Seeing the key again through Autocrypt keeps the user's import.
        keyring.add_certificate(&bob, Source::Autocrypt).unwrap();
        assert_eq!(store.certificate(&bob.fingerprint()).unwrap().unwrap().source, "import");

        // A key Bob announced himself does not push aside the imported one.
        let announced = SecretKey::generate("Bob", "bob@example.org", "pw").unwrap().certificate();
        let address = ["bob@example.org".to_owned()];
        assert!(keyring.learn(&announced, Source::Autocrypt, &address).unwrap());
        assert!(!keyring.learn(&announced, Source::Autocrypt, &address).unwrap());
        assert_eq!(keyring.certificate_for("bob@example.org").unwrap().unwrap().fingerprint(), bob.fingerprint());

        keyring.take_openpgp(&bob.fingerprint()).unwrap();
        assert_eq!(keyring.certificate_for("bob@example.org").unwrap().unwrap().fingerprint(), announced.fingerprint());
        keyring.take_openpgp(&announced.fingerprint()).unwrap();
        assert!(keyring.certificate_for("bob@example.org").unwrap().is_none());
        assert!(keyring.import_certificates(b"nonsense", Source::Import).is_err());
    }

    fn with_two_addresses(first: &str, second: &str) -> Certificate {
        SecretKey::generate_for_two(first, second, "pw").unwrap().certificate()
    }

    #[test]
    fn a_learned_key_counts_only_for_the_address_it_came_from() {
        let (store, secrets, _) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let mallory = with_two_addresses("boss@company.example", "mallory@evil.example");
        for source in [Source::Autocrypt, Source::Wkd] {
            keyring.learn(&mallory, source, &["mallory@evil.example".into()]).unwrap();
            assert!(keyring.certificate_for("mallory@evil.example").unwrap().is_some());
            assert!(keyring.certificate_for("boss@company.example").unwrap().is_none());
        }

        // A trusted source for one address says nothing about another.
        keyring.learn(&mallory, Source::Autocrypt, &["boss@company.example".into()]).unwrap();
        let valid = SignatureStatus::valid(&mallory);
        let judge = |sender: &str| keyring.judge(valid.clone(), Some(sender), &[]).unwrap();
        assert!(matches!(judge("mallory@evil.example"), SignatureStatus::Valid { .. }));
        assert!(matches!(judge("boss@company.example"), SignatureStatus::Unverified { .. }));

        // Neither does an S/MIME certificate next to an OpenPGP signature.
        let other = SmimeCertificate::parse_all(include_bytes!("testdata/bob.pem")).unwrap();
        let judged = keyring.judge(valid.clone(), Some("boss@company.example"), &other).unwrap();
        assert!(matches!(judged, SignatureStatus::Unverified { .. }));

        // An address the key doesn't name is never linked to it.
        keyring.learn(&mallory, Source::Contact, &["carol@company.example".into()]).unwrap();
        assert!(keyring.certificate_for("carol@company.example").unwrap().is_none());

        // The user may vouch for the whole key.
        keyring.add_certificate(&mallory, Source::Import).unwrap();
        assert!(matches!(judge("boss@company.example"), SignatureStatus::Valid { .. }));
    }

    /// A copy of the key from before must not bring it back.
    #[test]
    fn a_revoked_key_stays_revoked() {
        use pgp::packet::{RevocationCode, SignatureType};
        let (store, secrets, _) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let ada = SecretKey::generate("Ada", "ada@example.org", "x").unwrap();
        let before = ada.certificate();
        keyring.add_certificate(&before, Source::Import).unwrap();
        for kind in [SignatureType::SubkeyRevocation, SignatureType::KeyRevocation] {
            let revoked = ada.revoked(kind, RevocationCode::KeyCompromised, "x");
            keyring.learn(&revoked, Source::Wkd, &revoked.emails()).unwrap();
            assert!(keyring.certificate_for("ada@example.org").unwrap().is_none());
            keyring.learn(&before, Source::Autocrypt, &before.emails()).unwrap();
            keyring.add_certificate(&before, Source::Import).unwrap();
            assert!(keyring.certificate_for("ada@example.org").unwrap().is_none(), "{kind:?}");
        }
        assert!(keyring.certificates().unwrap()[0].is_revoked());
    }

    #[test]
    fn a_second_key_sent_along_does_not_replace_the_first() {
        let (store, secrets, _) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let address = ["bob@example.org".to_owned()];
        let new_key = || SecretKey::generate("Bob", &address[0], "pw").unwrap().certificate();
        let (first, second, published) = (new_key(), new_key(), new_key());
        let current = || keyring.certificate_for(&address[0]).unwrap().unwrap().fingerprint();
        let judge =
            |key: &Certificate| keyring.judge(SignatureStatus::valid(key), Some("Bob@example.org"), &[]).unwrap();

        keyring.learn(&first, Source::Autocrypt, &address).unwrap();
        assert!(matches!(judge(&first), SignatureStatus::Unverified { .. }));
        keyring.learn(&second, Source::Autocrypt, &address).unwrap();
        assert_eq!(current(), first.fingerprint());
        assert!(matches!(judge(&second), SignatureStatus::ChangedKey { .. }));
        assert!(matches!(judge(&first), SignatureStatus::Unverified { .. }));

        // The user can accept the change by removing the old key, and take
        // that back, even if another message brought it again meanwhile.
        for again in [false, true] {
            let removed = keyring.take_openpgp(&first.fingerprint()).unwrap().unwrap();
            assert_eq!(keyring.take_openpgp(&first.fingerprint()).unwrap(), None);
            assert_eq!(current(), second.fingerprint());
            assert!(matches!(judge(&second), SignatureStatus::Unverified { .. }));
            if again {
                keyring.learn(&first, Source::Autocrypt, &address).unwrap();
            }
            keyring.put_back(&removed).unwrap();
            assert_eq!(current(), first.fingerprint());
            assert!(matches!(judge(&second), SignatureStatus::ChangedKey { .. }));
        }
        keyring.take_openpgp(&first.fingerprint()).unwrap();

        // The domain's directory goes before keys sent along.
        keyring.learn(&published, Source::Wkd, &address).unwrap();
        assert_eq!(current(), published.fingerprint());
        assert!(matches!(judge(&published), SignatureStatus::Valid { .. }));
    }

    #[test]
    fn compares_the_signer_with_the_sender() {
        let (store, secrets, _) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let key = with_two_addresses("bob@example.org", "robert@example.org");
        keyring.add_certificate(&key, Source::Import).unwrap();
        let judge = |sender| keyring.judge(SignatureStatus::valid(&key), sender, &[]).unwrap();
        let SignatureStatus::Valid { emails, .. } = judge(Some("Robert@example.org")) else { panic!() };
        assert_eq!(emails[0], "robert@example.org", "the sender's address is named first");
        assert!(matches!(judge(Some("carol@example.org")), SignatureStatus::OtherSigner { .. }));
        assert!(matches!(judge(None), SignatureStatus::OtherSigner { .. }));
        assert_eq!(keyring.judge(SignatureStatus::Bad, Some("bob@example.org"), &[]).unwrap(), SignatureStatus::Bad);
    }

    #[test]
    fn removing_the_account_removes_its_keys() {
        let (store, secrets, account) = setup();
        let keyring = Keyring::new(&store, &secrets);
        keyring.create_key(account, "Alice", "alice@example.org").unwrap();
        store.delete_account(account).unwrap();
        secrets.delete_all(account).unwrap();
        assert!(store.secret_keys(account).unwrap().is_empty());
        assert!(secrets.get(account, SecretKind::OpenPgpPassphrase).unwrap().is_none());
    }

    #[test]
    fn sends_and_reads_through_the_keyring() {
        let (store, secrets, account) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let own = keyring.create_key(account, "Alice", "alice@example.org").unwrap();
        let signer = keyring.signing_key(account).unwrap().unwrap();
        let recipients = [&own];
        let raw = pgp_mime::build(
            &pgp_mime::Envelope { subject: "Notiz".into(), message_id: "n@example.org".into(), ..Default::default() },
            &pgp_mime::Content { text: "an mich".into(), ..Default::default() },
            pgp_mime::Protection::Encrypt { recipients: &recipients, signer: Some(signer.as_pair()) },
        )
        .unwrap();
        let keys = keyring.secret_keys(account).unwrap();
        let pairs: Vec<_> = keys.iter().map(UnlockedKey::as_pair).collect();
        let known = keyring.certificates().unwrap();
        let known: Vec<_> = known.iter().collect();
        let opened = pgp_mime::open(&raw, &pairs, &known).unwrap().unwrap();
        assert_eq!(opened.subject.as_deref(), Some("Notiz"));
        assert!(opened.signature.signed_by("alice@example.org"));
    }

    #[test]
    fn keeps_smime_identities_and_certificates() {
        let (store, secrets, account) = setup();
        let keyring = Keyring::new(&store, &secrets);
        let p12 = include_bytes!("testdata/alice.p12");
        assert!(keyring.import_smime_identity(account, p12, &crate::crypto::test_password("bob")).is_err());
        let certificate = keyring.import_smime_identity(account, p12, &crate::crypto::test_password("alice")).unwrap();
        assert_eq!(certificate.emails(), ["alice@example.org"]);

        // Only the locked key is in the database.
        let stored = store.smime_identities(account).unwrap();
        assert!(stored[0].locked_key.contains("ENCRYPTED PRIVATE KEY"));
        let identities = keyring.smime_identities(account).unwrap();
        assert_eq!(identities[0].certificate, certificate);
        assert_eq!(identities[0].chain.len(), 1, "the CA came along");
        assert_eq!(keyring.smime_identity_certificates(account).unwrap(), std::slice::from_ref(&certificate));
        assert_eq!(keyring.smime_certificate_for("alice@example.org").unwrap(), Some(certificate.clone()));
        assert!(keyring.trusted_cas().unwrap().is_empty(), "importing a .p12 trusts no CA");

        // Bob's certificate arrives with a signed message; the CA is imported by hand.
        let bob = SmimeCertificate::parse_all(include_bytes!("testdata/bob.pem")).unwrap();
        let ca = SmimeCertificate::parse_all(include_bytes!("testdata/ca.pem")).unwrap();
        assert_eq!(keyring.missing_smime_certificates(["bob@example.org"]).unwrap(), ["bob@example.org"]);
        let signed = SignatureStatus::Valid { fingerprint: bob[0].fingerprint(), emails: bob[0].emails() };
        let certificates = [bob[0].clone(), ca[0].clone()];
        // Not from a stranger's certificate, nor from one sent by someone else.
        let untrusted = SignatureStatus::Untrusted { fingerprint: bob[0].fingerprint(), emails: bob[0].emails() };
        for (status, sender) in [(untrusted, "bob@example.org"), (signed.clone(), "mallory@example.org")] {
            let judged = keyring.judge(status, Some(sender), &certificates).unwrap();
            keyring.learn_smime(&judged, &certificates).unwrap();
            assert!(keyring.smime_certificate_for("bob@example.org").unwrap().is_none(), "{judged:?}");
        }
        let judged = keyring.judge(signed.clone(), Some("Bob@Example.org"), &certificates).unwrap();
        assert_eq!(judged, signed);
        keyring.learn_smime(&judged, &certificates).unwrap();
        assert_eq!(keyring.smime_certificate_for("BOB@example.org").unwrap(), Some(bob[0].clone()));
        assert!(keyring.missing_smime_certificates(["bob@example.org"]).unwrap().is_empty());
        assert_eq!(keyring.smime_certificates().unwrap().len(), 2, "the CA from a message is not kept");
        keyring.import_smime_certificates(include_bytes!("testdata/ca.pem")).unwrap();
        assert_eq!(keyring.trusted_cas().unwrap(), ca);

        let all = keyring.smime_certificates().unwrap();
        let removed = keyring.take_smime(&ca[0].fingerprint()).unwrap().unwrap();
        assert!(keyring.trusted_cas().unwrap().is_empty());
        keyring.put_back(&removed).unwrap();
        assert_eq!(keyring.smime_certificates().unwrap(), all, "with its trust");
        keyring.take_smime(&bob[0].fingerprint()).unwrap();
        assert!(keyring.smime_certificate_for("bob@example.org").unwrap().is_none());
        keyring.remove_smime_identity(&certificate.fingerprint()).unwrap();
        assert!(keyring.smime_identities(account).unwrap().is_empty());
    }
}
