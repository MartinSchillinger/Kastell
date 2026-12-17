//! Where OpenPGP keys live.
//!
//! Secret keys are stored in the local database, locked with a random
//! passphrase per account that only the operating system keychain holds.
//! Keys imported with a passphrase of their own are re-locked with it, so
//! nothing has to be typed when reading or sending mail. Certificates of
//! correspondents are stored as they are.

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;

use super::openpgp::{Certificate, SecretKey};
use crate::account::AccountId;
use crate::secrets::{SecretKind, SecretStore};
use crate::store::{Store, StoredCertificate, StoredSecretKey};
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

    /// Stores a certificate. An existing one keeps its source unless the
    /// user imported the new one.
    pub fn add_certificate(&self, certificate: &Certificate, source: Source) -> Result<()> {
        let fingerprint = certificate.fingerprint();
        let source = match self.store.certificate(&fingerprint)? {
            Some(existing) if source != Source::Import && source != Source::Own => existing.source,
            _ => source.as_str().to_owned(),
        };
        self.store.save_certificate(&StoredCertificate {
            fingerprint,
            armored: certificate.armored()?,
            emails: certificate.emails(),
            source,
        })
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
        let mut stored = self.store.certificates_for(email)?;
        // Stable: within a source, the most recently updated stays first.
        stored.sort_by_key(|stored| Source::parse(&stored.source).map_or(u8::MAX, Source::rank));
        Ok(Self::parse_stored(stored)
            .into_iter()
            .find(|certificate| certificate.has_email(email) && certificate.can_encrypt()))
    }

    /// Stores a certificate learned in passing (Autocrypt, WKD, a contact)
    /// and tells whether it was new.
    pub fn learn(&self, certificate: &Certificate, source: Source) -> Result<bool> {
        let known = self.store.certificate(&certificate.fingerprint())?.is_some();
        self.add_certificate(certificate, source)?;
        Ok(!known)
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

    pub fn remove_certificate(&self, fingerprint: &str) -> Result<()> {
        self.store.delete_certificate(fingerprint)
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
        let account = Account::new(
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
        assert!(keyring.learn(&announced, Source::Autocrypt).unwrap());
        assert!(!keyring.learn(&announced, Source::Autocrypt).unwrap());
        assert_eq!(keyring.certificate_for("bob@example.org").unwrap().unwrap().fingerprint(), bob.fingerprint());

        keyring.remove_certificate(&bob.fingerprint()).unwrap();
        assert_eq!(keyring.certificate_for("bob@example.org").unwrap().unwrap().fingerprint(), announced.fingerprint());
        keyring.remove_certificate(&announced.fingerprint()).unwrap();
        assert!(keyring.certificate_for("bob@example.org").unwrap().is_none());
        assert!(keyring.import_certificates(b"nonsense", Source::Import).is_err());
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
}
