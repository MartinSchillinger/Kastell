//! Account security on the server: app passwords, two-factor sign-in,
//! the password, storage limits and encryption of stored mail.

use super::*;

impl Kastell {
    /// Whether the account's server lets the user manage app passwords and
    /// two-factor sign-in from Kastell (Stalwart 1.0+ over JMAP).
    pub async fn supports_account_security(&self, account: &Account) -> Result<bool> {
        if !account.features().account_security {
            return Ok(false);
        }
        Ok(self.connect(account).await?.supports_account_security())
    }

    /// The account's app passwords, oldest first.
    pub async fn app_passwords(&self, account: &Account) -> Result<Vec<AppPassword>> {
        self.connect(account).await?.app_passwords().await
    }

    /// Creates an app password for another program. Its secret is in the
    /// answer and nowhere else.
    pub async fn create_app_password(
        &self,
        account: &Account,
        description: &str,
        expires_at: Option<&str>,
    ) -> Result<NewAppPassword> {
        self.connect(account).await?.create_app_password(description.trim(), expires_at).await
    }

    /// Revokes an app password. The one Kastell signs in with stays.
    pub async fn delete_app_password(&self, account: &Account, id: &str) -> Result<()> {
        if account.app_password_id.as_deref() == Some(id) {
            return Err(Error::Jmap { kind: "forbidden".into(), description: "Kastell signs in with it".into() });
        }
        self.connect(account).await?.delete_app_password(id).await
    }

    /// Whether signing in to the account needs a one-time code.
    pub async fn two_factor_enabled(&self, account: &Account) -> Result<bool> {
        self.connect(account).await?.two_factor_enabled().await
    }

    /// Turns on two-factor sign-in with `secret`, once `code` shows that the
    /// user's authenticator app has it. `password` is the account's real
    /// password, which the server asks for.
    ///
    /// An account that signs in to Kastell with that password would be
    /// locked out afterwards, so Kastell first makes an app password for
    /// itself (named `device`) and signs in with that from then on. Returns
    /// the account as it is saved now.
    pub async fn enable_two_factor(
        &self,
        account: &Account,
        password: &str,
        secret: &crate::totp::Secret,
        code: &str,
        device: &str,
    ) -> Result<Account> {
        if !secret.verify(code, crate::totp::now()) {
            return Err(Error::InvalidCode);
        }
        self.check_password(account, password).await?;
        let mut account = account.clone();
        if let AuthMethod::Password { username } = &account.auth {
            let created = self.connect(&account).await?.create_app_password(device, None).await?;
            let credentials = Credentials::Basic { username: username.clone(), password: created.secret.clone() };
            // Make sure the new password works before the old one is replaced.
            JmapClient::connect(self.http.clone(), jmap_session(&account)?, credentials).await?;
            self.secrets.set(account.id, SecretKind::Password, &created.secret)?;
            account.app_password_id = Some(created.password.id);
            account = self.store().save_account_keeping_name(&account)?;
            self.forget_connections(account.id);
        }
        let url = secret.url(account.email.domain(), &account.email.to_string());
        self.connect(&account).await?.enable_two_factor(password, &url).await?;
        Ok(account)
    }

    /// Turns two-factor sign-in off. Kastell keeps signing in with its app
    /// password, if it has one.
    pub async fn disable_two_factor(&self, account: &Account, password: &str, code: &str) -> Result<()> {
        let code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
        self.connect(account).await?.disable_two_factor(password, &code).await
    }

    /// Replaces the password Kastell signs in with, for example with an app
    /// password after two-factor sign-in was turned on elsewhere. Checked
    /// with the server before it is kept.
    pub async fn replace_password(&self, account: &Account, password: &str) -> Result<()> {
        let AuthMethod::Password { username } = &account.auth else {
            return Err(Error::MissingCapability("password sign-in".into()));
        };
        if account.is_jmap() {
            let credentials = Credentials::Basic { username: username.clone(), password: password.into() };
            JmapClient::connect(self.http.clone(), jmap_session(account)?, credentials).await?;
        }
        let old = self.secrets.get(account.id, SecretKind::Password)?;
        self.secrets.set(account.id, SecretKind::Password, password)?;
        self.forget_connections(account.id);
        if !account.is_jmap()
            && let Err(error) = self.check_connection(account).await
        {
            // IMAP or DAV: the new password did not work; keep the old one.
            if let Some(old) = old {
                self.secrets.set(account.id, SecretKind::Password, &old)?;
            }
            self.forget_connections(account.id);
            return Err(error);
        }
        Ok(())
    }

    /// Checks the account's real password with the server, which refuses
    /// it once two-factor sign-in is on (that is reported as such).
    pub(super) async fn check_password(&self, account: &Account, password: &str) -> Result<()> {
        let username = match &account.auth {
            AuthMethod::Password { username } => username.clone(),
            AuthMethod::OAuth { .. } => account.email.to_string(),
        };
        let credentials = Credentials::Basic { username, password: password.into() };
        JmapClient::connect(self.http.clone(), jmap_session(account)?, credentials).await.map(|_| ())
    }

    /// The storage limits of the account: `None` if the server cannot tell,
    /// empty if it sets none.
    pub async fn quotas(&self, account: &Account) -> Result<Option<Vec<Quota>>> {
        if !account.has_mail() {
            return Ok(None);
        }
        self.mail(account).await?.quotas().await
    }

    /// Whether the server stores the account's mail encrypted, and whether
    /// it stopped although Kastell had turned it on.
    pub async fn storage_encryption(&self, account: &Account) -> Result<StorageEncryption> {
        let state = self.connect(account).await?.storage_encryption().await?;
        Ok(match state {
            StorageEncryption::Disabled if self.storage_key(account)?.is_some() => StorageEncryption::TurnedOff,
            other => other,
        })
    }

    /// The key Kastell turned on encryption at rest with, if it did.
    pub fn storage_key(&self, account: &Account) -> Result<Option<StorageKey>> {
        Ok(self.store().sync_state(account.id, STORAGE_KEY_STATE)?.as_deref().and_then(StorageKey::parse))
    }

    /// Turns encryption at rest on again with the key Kastell used before.
    pub async fn restore_storage_encryption(&self, account: &Account) -> Result<()> {
        let key = self
            .storage_key(account)?
            .ok_or_else(|| Error::Crypto("Kastell never turned on encryption at rest".into()))?;
        self.enable_storage_encryption(account, key).await
    }

    /// Lets the server encrypt the mail it stores for the account with the
    /// account's own public key: the OpenPGP key, or the S/MIME certificate.
    /// Only Kastell, with the secret key, can read that mail afterwards.
    pub async fn enable_storage_encryption(&self, account: &Account, key: StorageKey) -> Result<()> {
        let (public, fingerprint) = match key {
            StorageKey::OpenPgp => {
                let certificate = self
                    .openpgp_key(account.id)?
                    .ok_or_else(|| Error::Crypto("the account has no OpenPGP key".into()))?;
                (certificate.armored()?, certificate.fingerprint())
            }
            StorageKey::Smime => {
                let certificate = self
                    .smime_identity(account.id)?
                    .ok_or_else(|| Error::Crypto("the account has no S/MIME certificate".into()))?;
                (certificate.pem(), certificate.fingerprint())
            }
        };
        let description = format!("Kastell ({})", account.email);
        self.connect(account).await?.enable_storage_encryption(&public, &fingerprint, &description).await?;
        self.store().set_sync_state(account.id, STORAGE_KEY_STATE, Some(key.as_str()))
    }

    /// Stops encrypting newly stored mail; encrypted mail stays encrypted.
    pub async fn disable_storage_encryption(&self, account: &Account) -> Result<()> {
        self.connect(account).await?.disable_storage_encryption().await?;
        self.store().set_sync_state(account.id, STORAGE_KEY_STATE, None)
    }
}
