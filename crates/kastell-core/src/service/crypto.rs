//! OpenPGP and S/MIME: keys, certificates, signing, encryption and
//! reading protected mail.

use super::*;

impl Kastell {
    /// Remembers the keys senders announce in their Autocrypt headers.
    /// Failures only mean a key is not learned.
    pub(super) fn learn_autocrypt(&self, emails: &[Email]) {
        for email in emails {
            let Some(certificate) = crate::crypto::autocrypt::announced(email) else { continue };
            let sender: Vec<String> = email.sender().map(|sender| sender.email.clone()).into_iter().collect();
            if let Err(error) = self.keyring(|keyring| keyring.learn(&certificate, KeySource::Autocrypt, &sender)) {
                tracing::warn!(%error, "could not store an Autocrypt key");
            }
        }
    }

    /// Remembers the OpenPGP keys stored in contact cards, for the
    /// addresses on the card (or in the key, if the card has none).
    pub(super) fn learn_contact_keys(&self, contacts: &[Contact]) {
        for contact in contacts {
            let on_card: Vec<String> = contact.emails().into_iter().map(|email| email.address).collect();
            for certificate in contact.crypto_keys().iter().flat_map(|data| Certificate::parse_all(data)).flatten() {
                let emails = if on_card.is_empty() { certificate.emails() } else { on_card.clone() };
                if let Err(error) = self.keyring(|keyring| keyring.learn(&certificate, KeySource::Contact, &emails)) {
                    tracing::warn!(%error, "could not store a contact's key");
                }
            }
        }
    }

    /// Looks up keys for addresses in their domains' Web Key Directories
    /// and returns the addresses a key was found for.
    pub async fn lookup_keys(&self, emails: &[String]) -> Result<Vec<String>> {
        let mut found = Vec::new();
        for email in emails {
            if let Some(certificate) = crate::crypto::wkd::lookup(&self.http, email).await? {
                self.keyring(|keyring| keyring.learn(&certificate, KeySource::Wkd, std::slice::from_ref(email)))?;
                found.push(email.clone());
            }
        }
        Ok(found)
    }

    pub(super) fn keyring<T>(&self, then: impl FnOnce(&Keyring<'_>) -> Result<T>) -> Result<T> {
        let store = self.store();
        then(&Keyring::new(&store, self.secrets.as_ref()))
    }

    /// The keys for looking something up, which does not wait for a sync.
    fn known_keys<T>(&self, then: impl FnOnce(&Keyring<'_>) -> Result<T>) -> Result<T> {
        let reads = self.reads();
        then(&Keyring::new(&reads, self.secrets.as_ref()))
    }

    /// The certificate of the account's OpenPGP key in use, if it has one.
    pub fn openpgp_key(&self, account: AccountId) -> Result<Option<Certificate>> {
        self.known_keys(|keyring| Ok(keyring.signing_key(account)?.map(|key| key.key.certificate())))
    }

    /// Creates a new OpenPGP key for the account's address. Others see the
    /// name in it, so it is the sender name, not what the user calls the
    /// account.
    pub async fn create_openpgp_key(&self, account: &Account) -> Result<Certificate> {
        let email = account.email.to_string();
        let identities = self.identities(account).await?;
        let sender = identities.iter().find(|i| i.email.eq_ignore_ascii_case(&email));
        let name = sender.map(|i| i.name.trim()).filter(|name| *name != email).unwrap_or_default();
        self.keyring(|keyring| keyring.create_key(account.id, name, &email))
    }

    /// Imports a secret key backup that `passphrase` unlocks.
    pub fn import_openpgp_key(&self, account: AccountId, data: &[u8], passphrase: &str) -> Result<Certificate> {
        self.keyring(|keyring| keyring.import_secret_key(account, data, passphrase))
    }

    /// A backup of the key in use, locked with `passphrase`.
    pub fn export_openpgp_key(&self, account: AccountId, passphrase: &str) -> Result<String> {
        self.keyring(|keyring| {
            let key = keyring.signing_key(account)?.ok_or_else(|| Error::Crypto("no OpenPGP key".into()))?;
            keyring.export_secret_key(account, &key.key.fingerprint(), passphrase)
        })
    }

    /// Removes the key in use. Older keys of the account remain.
    pub fn remove_openpgp_key(&self, account: AccountId, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| {
            keyring.remove_secret_key(fingerprint)?;
            // Without the secret key, the own certificate is just clutter.
            if keyring.secret_keys(account)?.iter().all(|key| key.key.fingerprint() != fingerprint) {
                keyring.remove_certificate(fingerprint)?;
            }
            Ok(())
        })
    }

    /// Imports the public keys of correspondents from a file.
    pub fn import_certificates(&self, data: &[u8]) -> Result<Vec<Certificate>> {
        self.keyring(|keyring| keyring.import_certificates(data, KeySource::Import))
    }

    /// Every known public key, most recently updated first.
    pub fn certificates(&self) -> Result<Vec<Certificate>> {
        self.known_keys(|keyring| keyring.certificates())
    }

    /// Every known public key with where it came from.
    pub fn certificates_with_source(&self) -> Result<Vec<(Certificate, KeySource)>> {
        self.known_keys(|keyring| keyring.certificates_with_source())
    }

    /// Removes a public key and returns what [`Self::put_back_certificate`]
    /// needs, or `None` if there is none.
    pub fn remove_certificate(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.keyring(|keyring| keyring.remove_certificate(fingerprint))
    }

    /// Brings back a public key or S/MIME certificate that was removed, with
    /// where it came from and whether the user trusts it.
    pub fn put_back_certificate(&self, removed: &Removed) -> Result<()> {
        self.keyring(|keyring| keyring.put_back(removed))
    }

    /// The recipients of a draft that have no public key (or, for S/MIME,
    /// certificate) to encrypt to.
    pub fn missing_certificates(&self, draft: &Draft) -> Result<Vec<String>> {
        let emails = draft.recipients().map(|a| a.email.as_str());
        if draft.smime {
            return self.known_keys(|keyring| keyring.missing_smime_certificates(emails));
        }
        self.known_keys(|keyring| keyring.missing_certificates(emails))
    }

    /// The certificate of the account's S/MIME identity in use, if it has one.
    pub fn smime_identity(&self, account: AccountId) -> Result<Option<SmimeCertificate>> {
        self.known_keys(|keyring| Ok(keyring.smime_identity_certificates(account)?.into_iter().next()))
    }

    /// Imports the account's S/MIME certificate and key from a PKCS #12 file.
    pub fn import_smime_identity(&self, account: AccountId, data: &[u8], password: &str) -> Result<SmimeCertificate> {
        self.keyring(|keyring| keyring.import_smime_identity(account, data, password))
    }

    pub fn remove_smime_identity(&self, fingerprint: &str) -> Result<()> {
        self.keyring(|keyring| keyring.remove_smime_identity(fingerprint))
    }

    /// Every known S/MIME certificate of others, with its source and
    /// whether it is a CA the user trusts.
    pub fn smime_certificates(&self) -> Result<Vec<(SmimeCertificate, KeySource, bool)>> {
        self.known_keys(|keyring| keyring.smime_certificates())
    }

    /// Imports certificates of correspondents, or CAs to trust.
    pub fn import_smime_certificates(&self, data: &[u8]) -> Result<Vec<SmimeCertificate>> {
        self.keyring(|keyring| keyring.import_smime_certificates(data))
    }

    /// See [`Self::remove_certificate`].
    pub fn remove_smime_certificate(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.keyring(|keyring| keyring.remove_smime_certificate(fingerprint))
    }

    /// The Autocrypt header for a message from the account's key, if it has
    /// one and the sender is the account's address.
    pub(super) fn autocrypt_header(&self, account: &Account, draft: &Draft) -> Option<String> {
        let from = draft.from.as_ref()?;
        let key = self.openpgp_key(account.id).ok()??;
        key.has_email(&from.email).then(|| crate::crypto::autocrypt::header(&from.email, &key).ok()).flatten()
    }

    /// What a message built locally contains, with its attachments.
    async fn mime_content(&self, account: &Account, draft: &Draft) -> Result<Content> {
        let mut attachments = Vec::new();
        for attachment in &draft.attachments {
            let data = match attachment.file.content() {
                Some(data) => data.to_vec(),
                None => {
                    let mail = self.mail(account).await?;
                    let data = mail.download(&attachment.blob_id, &attachment.media_type, &attachment.name).await?;
                    // Not again for every save of the draft.
                    attachment.file.fill(data.clone());
                    data
                }
            };
            attachments.push(MimeAttachment {
                name: attachment.name.clone(),
                media_type: attachment.media_type.clone(),
                data,
            });
        }
        Ok(Content { text: draft.body.clone(), html: draft.html.clone(), attachments })
    }

    /// A draft of an encrypted message for the server: only the account's
    /// own key opens it, and the recipients' keys need not be known yet.
    pub(super) async fn encrypted_draft(&self, account: &Account, draft: &Draft) -> Result<Vec<u8>> {
        let no_key = || Error::Crypto("no key of your own to encrypt the draft with".into());
        // Drafts say nothing about the own key; that is for the message.
        let envelope = Envelope { autocrypt: None, ..draft.mime_envelope() };
        let bcc: Vec<_> = draft.bcc.iter().map(|a| pgp_mime::Mailbox::new(a.name.as_deref(), &a.email)).collect();
        if draft.smime {
            let own = self.smime_identity(account.id)?.ok_or_else(no_key)?;
            let content = self.mime_content(account, draft).await?;
            let protection = Protection::SmimeEncrypt { recipients: &[&own], signer: None };
            return pgp_mime::build_with_bcc(&envelope, &content, protection, &bcc);
        }
        let own = self.openpgp_key(account.id)?.ok_or_else(no_key)?;
        let content = self.mime_content(account, draft).await?;
        let protection = Protection::Encrypt { recipients: &[&own], signer: None };
        pgp_mime::build_with_bcc(&envelope, &content, protection, &bcc)
    }

    /// The signed or encrypted message as it goes out, built locally.
    pub(super) async fn protected_message(&self, account: &Account, draft: &Draft) -> Result<Vec<u8>> {
        let from = draft.from.as_ref().ok_or_else(|| Error::Crypto("a message needs a sender".into()))?;
        let envelope = draft.mime_envelope();
        let content = self.mime_content(account, draft).await?;
        if draft.smime {
            return self.keyring(|keyring| smime_message(keyring, account, draft, from, &envelope, &content));
        }
        self.keyring(|keyring| {
            let signer = keyring.signing_key(account.id)?;
            if draft.encrypt {
                let mut recipients = Vec::new();
                let mut missing = Vec::new();
                for address in draft.recipients().chain(std::iter::once(from)) {
                    match keyring.certificate_for(&address.email)? {
                        Some(certificate) => recipients.push(certificate),
                        None if std::ptr::eq(address, from) => {}
                        None => missing.push(address.email.clone()),
                    }
                }
                if !missing.is_empty() {
                    return Err(Error::Crypto(format!("no public key for {}", missing.join(", "))));
                }
                if let Some(own) = &signer {
                    recipients.push(own.key.certificate());
                }
                let mut seen = std::collections::HashSet::new();
                recipients.retain(|certificate| seen.insert(certificate.fingerprint()));
                let recipients: Vec<&Certificate> = recipients.iter().collect();
                let signer = signer.as_ref().filter(|_| draft.sign).map(UnlockedKey::as_pair);
                pgp_mime::build(&envelope, &content, Protection::Encrypt { recipients: &recipients, signer })
            } else {
                let signer = signer.ok_or_else(|| Error::Crypto("no OpenPGP key to sign with".into()))?;
                pgp_mime::build(
                    &envelope,
                    &content,
                    Protection::Sign { key: &signer.key, passphrase: &signer.passphrase },
                )
            }
        })
    }

    /// Opens a signed or encrypted email: decrypts it with the account's
    /// keys and checks its signature, also against the sender. `None` if the
    /// email is not protected.
    /// The result is not cached, so decrypted content never reaches the disk.
    pub async fn open_protected(&self, account: &Account, email: &Email) -> Result<Option<Opened>> {
        if !crate::crypto::looks_protected(email) {
            return Ok(None);
        }
        let raw = self.mail(account).await?.download(&email.blob_id, "message/rfc822", "message.eml").await?;
        self.keyring(|keyring| {
            let keys = keyring.secret_keys(account.id)?;
            let pgp: Vec<_> = keys.iter().map(UnlockedKey::as_pair).collect();
            let known = keyring.certificates()?;
            let known: Vec<_> = known.iter().collect();
            let identities = keyring.smime_identities(account.id)?;
            let smime: Vec<_> = identities.iter().collect();
            let trusted = keyring.trusted_cas()?;
            let trusted: Vec<_> = trusted.iter().collect();
            let keys = pgp_mime::Keys { pgp: &pgp, known: &known, smime: &smime, trusted: &trusted };
            let Some(mut opened) = pgp_mime::open_with(&raw, &keys)? else { return Ok(None) };
            let sender = email.sender().map(|sender| sender.email.as_str());
            opened.signature = keyring.judge(opened.signature, sender, &opened.certificates)?;
            // A signed S/MIME message brings the sender's certificate.
            if let Err(error) = keyring.learn_smime(&opened.signature, &opened.certificates) {
                tracing::warn!(%error, "could not store an S/MIME certificate");
            }
            Ok(Some(opened))
        })
    }
}

/// Builds an S/MIME signed or encrypted message. Encrypted mail also goes
/// to the sender's own certificate, so it stays readable in Sent.
fn smime_message(
    keyring: &Keyring<'_>,
    account: &Account,
    draft: &Draft,
    from: &Address,
    envelope: &Envelope,
    content: &Content,
) -> Result<Vec<u8>> {
    let identity = keyring.smime_identities(account.id)?.into_iter().next();
    if !draft.encrypt {
        let identity = identity.ok_or_else(|| Error::Crypto("no S/MIME certificate to sign with".into()))?;
        return pgp_mime::build(envelope, content, Protection::SmimeSign { identity: &identity });
    }
    let mut recipients = Vec::new();
    let mut missing = Vec::new();
    for address in draft.recipients() {
        match keyring.smime_certificate_for(&address.email)? {
            Some(certificate) => recipients.push(certificate),
            None => missing.push(address.email.clone()),
        }
    }
    if !missing.is_empty() {
        return Err(Error::Crypto(format!("no S/MIME certificate for {}", missing.join(", "))));
    }
    match &identity {
        Some(identity) => recipients.push(identity.certificate.clone()),
        None => recipients.extend(keyring.smime_certificate_for(&from.email)?),
    }
    let mut seen = std::collections::HashSet::new();
    recipients.retain(|certificate| seen.insert(certificate.fingerprint()));
    let recipients: Vec<&SmimeCertificate> = recipients.iter().collect();
    let signer = identity.as_ref().filter(|_| draft.sign);
    pgp_mime::build(envelope, content, Protection::SmimeEncrypt { recipients: &recipients, signer })
}
