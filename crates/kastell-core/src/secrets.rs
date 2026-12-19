//! Secret storage. Passwords and OAuth tokens never touch the database.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::account::AccountId;
use crate::{Error, Result};

/// What kind of secret is stored for an account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    Password,
    /// JSON-serialised [`crate::oauth::Tokens`].
    OAuthTokens,
    /// JSON-serialised [`crate::oauth::Tokens`] for the calendars and
    /// contacts of an account with its own sign-in for them (Google).
    DavOAuthTokens,
    /// The passphrase that locks the account's OpenPGP secret keys.
    OpenPgpPassphrase,
    /// The SMTP password, where SMTP signs in apart from IMAP.
    SmtpPassword,
}

impl SecretKind {
    fn key(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::OAuthTokens => "oauth-tokens",
            Self::DavOAuthTokens => "dav-oauth-tokens",
            Self::OpenPgpPassphrase => "openpgp-passphrase",
            Self::SmtpPassword => "smtp-password",
        }
    }
}

/// Stores secrets per account.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>>;
    fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()>;
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()>;

    /// Deletes every secret of an account.
    fn delete_all(&self, account: AccountId) -> Result<()> {
        for kind in [
            SecretKind::Password,
            SecretKind::OAuthTokens,
            SecretKind::DavOAuthTokens,
            SecretKind::OpenPgpPassphrase,
            SecretKind::SmtpPassword,
        ] {
            self.delete(account, kind)?;
        }
        Ok(())
    }
}

/// The operating system keychain (macOS Keychain, Windows Credential
/// Manager, Secret Service on Linux).
pub struct KeychainStore {
    service: String,
}

impl KeychainStore {
    pub fn new() -> Self {
        Self { service: "de.kastell.mail".into() }
    }

    fn entry(&self, account: AccountId, kind: SecretKind) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, &format!("{account}/{}", kind.key()))
            .map_err(|e| Error::Secrets(e.to_string()))
    }
}

impl Default for KeychainStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretStore for KeychainStore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>> {
        match self.entry(account, kind)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }

    fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
        self.entry(account, kind)?.set_password(secret).map_err(|e| Error::Secrets(e.to_string()))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        match self.entry(account, kind)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }
}

/// Keeps secrets in memory only. For tests.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<(AccountId, SecretKind), String>>);

impl SecretStore for MemoryStore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>> {
        Ok(self.0.lock().expect("poisoned").get(&(account, kind)).cloned())
    }

    fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
        self.0.lock().expect("poisoned").insert((account, kind), secret.to_owned());
        Ok(())
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        self.0.lock().expect("poisoned").remove(&(account, kind));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_keeps_accounts_and_kinds_apart() {
        let store = MemoryStore::default();
        let (a, b) = (AccountId::new(), AccountId::new());
        store.set(a, SecretKind::Password, "pa").unwrap();
        store.set(b, SecretKind::Password, "pb").unwrap();
        store.set(a, SecretKind::OAuthTokens, "ta").unwrap();
        assert_eq!(store.get(a, SecretKind::Password).unwrap().as_deref(), Some("pa"));
        assert_eq!(store.get(b, SecretKind::Password).unwrap().as_deref(), Some("pb"));
        assert_eq!(store.get(b, SecretKind::OAuthTokens).unwrap(), None);

        store.delete_all(a).unwrap();
        assert_eq!(store.get(a, SecretKind::Password).unwrap(), None);
        assert_eq!(store.get(a, SecretKind::OAuthTokens).unwrap(), None);
        assert_eq!(store.get(b, SecretKind::Password).unwrap().as_deref(), Some("pb"));
    }
}
