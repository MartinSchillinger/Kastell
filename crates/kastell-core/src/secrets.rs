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

/// Runs a keychain call outside the async runtime. On Linux the keychain
/// is the Secret Service on D-Bus, whose client blocks on a runtime of its
/// own; started from a Tokio worker thread, that panics. A short-lived
/// thread of its own avoids it; elsewhere the call runs where it is.
fn off_runtime<T: Send>(call: impl FnOnce() -> T + Send) -> T {
    if tokio::runtime::Handle::try_current().is_err() {
        return call();
    }
    std::thread::scope(|scope| scope.spawn(call).join().expect("keychain call panicked"))
}

impl SecretStore for KeychainStore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>> {
        off_runtime(|| match self.entry(account, kind)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secrets(e.to_string())),
        })
    }

    fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
        off_runtime(|| self.entry(account, kind)?.set_password(secret).map_err(|e| Error::Secrets(e.to_string())))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        off_runtime(|| match self.entry(account, kind)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Secrets(e.to_string())),
        })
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
mod keychain_tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn keychain_calls_leave_the_runtime() {
        let on_worker = off_runtime(|| tokio::runtime::Handle::try_current().is_ok());
        assert!(!on_worker, "the call ran on a thread without the runtime");
    }

    #[test]
    fn keychain_calls_run_in_place_without_a_runtime() {
        let here = std::thread::current().id();
        assert_eq!(off_runtime(|| std::thread::current().id()), here);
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
