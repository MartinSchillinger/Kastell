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
    pub(crate) fn key(self) -> &'static str {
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

    /// Deletes every secret of an account. One that stays does not keep the
    /// others.
    fn delete_all(&self, account: AccountId) -> Result<()> {
        let kinds = [
            SecretKind::Password,
            SecretKind::OAuthTokens,
            SecretKind::DavOAuthTokens,
            SecretKind::OpenPgpPassphrase,
            SecretKind::SmtpPassword,
        ];
        kinds.map(|kind| self.delete(account, kind)).into_iter().collect()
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

    fn entry(&self, name: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, name).map_err(|e| Error::Secrets(e.to_string()))
    }
}

impl Slots for KeychainStore {
    fn read(&self, name: &str) -> Result<Option<String>> {
        match self.entry(name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }

    fn write(&self, name: &str, value: &str) -> Result<()> {
        self.entry(name)?.set_password(value).map_err(|e| Error::Secrets(e.to_string()))
    }

    fn remove(&self, name: &str) -> Result<()> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(Error::Secrets(e.to_string())),
        }
    }
}

/// Named slots of a keychain, each holding one short string.
trait Slots {
    fn read(&self, name: &str) -> Result<Option<String>>;
    fn write(&self, name: &str, value: &str) -> Result<()>;
    fn remove(&self, name: &str) -> Result<()>;
}

/// The most UTF-16 code units Kastell puts into one keychain slot. Windows
/// Credential Manager takes at most 2560 bytes, which is 1280 UTF-16 units;
/// a Microsoft token set is several times that.
const SLOT_UNITS: usize = 1200;

/// What the first slot holds when a secret is split over several.
const PARTS_MARKER: &str = "kastell-parts:";

fn slot_name(account: AccountId, kind: SecretKind) -> String {
    format!("{account}/{}", kind.key())
}

fn part_name(name: &str, part: usize) -> String {
    format!("{name}#{part}")
}

/// How many extra slots a stored secret occupies.
fn parts_of(head: &str) -> usize {
    head.strip_prefix(PARTS_MARKER).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// Splits a secret at character boundaries into pieces that fit a slot.
fn pieces(secret: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (at, c) in secret.char_indices() {
        if units + c.len_utf16() > SLOT_UNITS {
            pieces.push(&secret[start..at]);
            (start, units) = (at, 0);
        }
        units += c.len_utf16();
    }
    pieces.push(&secret[start..]);
    pieces
}

fn read_secret(slots: &impl Slots, name: &str) -> Result<Option<String>> {
    let Some(head) = slots.read(name)? else { return Ok(None) };
    let parts = parts_of(&head);
    if parts == 0 {
        return Ok(Some(head));
    }
    let mut secret = String::new();
    for part in 1..=parts {
        match slots.read(&part_name(name, part))? {
            Some(piece) => secret.push_str(&piece),
            None => return Err(Error::Secrets(format!("part {part} of {parts} is missing"))),
        }
    }
    Ok(Some(secret))
}

fn write_secret(slots: &impl Slots, name: &str, secret: &str) -> Result<()> {
    let before = slots.read(name)?.map_or(0, |head| parts_of(&head));
    let pieces = pieces(secret);
    let parts = if pieces.len() == 1 && !secret.starts_with(PARTS_MARKER) { 0 } else { pieces.len() };
    if parts == 0 {
        slots.write(name, secret)?;
    } else {
        for (part, piece) in pieces.iter().enumerate() {
            slots.write(&part_name(name, part + 1), piece)?;
        }
        slots.write(name, &format!("{PARTS_MARKER}{parts}"))?;
    }
    for part in parts + 1..=before {
        slots.remove(&part_name(name, part))?;
    }
    Ok(())
}

fn delete_secret(slots: &impl Slots, name: &str) -> Result<()> {
    let parts = slots.read(name)?.map_or(0, |head| parts_of(&head));
    slots.remove(name)?;
    for part in 1..=parts {
        slots.remove(&part_name(name, part))?;
    }
    Ok(())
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
        off_runtime(|| read_secret(self, &slot_name(account, kind)))
    }

    fn set(&self, account: AccountId, kind: SecretKind, secret: &str) -> Result<()> {
        off_runtime(|| write_secret(self, &slot_name(account, kind), secret))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<()> {
        off_runtime(|| delete_secret(self, &slot_name(account, kind)))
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

    /// A keychain that refuses what Windows refuses.
    #[derive(Default)]
    struct Small(Mutex<HashMap<String, String>>);

    impl Slots for Small {
        fn read(&self, name: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<()> {
            if value.encode_utf16().count() * 2 > 2560 {
                return Err(Error::Secrets("longer than the platform limit".into()));
            }
            self.0.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<()> {
            self.0.lock().unwrap().remove(name);
            Ok(())
        }
    }

    #[test]
    fn long_secrets_are_split_over_several_slots() {
        let slots = Small::default();
        let long: String = (0..9000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        write_secret(&slots, "a/oauth-tokens", &long).unwrap();
        assert_eq!(slots.0.lock().unwrap().len(), 9);
        assert_eq!(read_secret(&slots, "a/oauth-tokens").unwrap().as_deref(), Some(long.as_str()));

        // A shorter secret takes the place of the parts.
        write_secret(&slots, "a/oauth-tokens", "short").unwrap();
        assert_eq!(slots.0.lock().unwrap().len(), 1);
        assert_eq!(read_secret(&slots, "a/oauth-tokens").unwrap().as_deref(), Some("short"));

        write_secret(&slots, "a/oauth-tokens", &long).unwrap();
        delete_secret(&slots, "a/oauth-tokens").unwrap();
        assert!(slots.0.lock().unwrap().is_empty());
        assert_eq!(read_secret(&slots, "a/oauth-tokens").unwrap(), None);
    }

    #[test]
    fn pieces_keep_characters_whole() {
        let wide = "ü😀".repeat(1000);
        let pieces = pieces(&wide);
        assert!(pieces.len() > 1);
        assert!(pieces.iter().all(|p| p.encode_utf16().count() <= SLOT_UNITS));
        assert_eq!(pieces.concat(), wide);
        // A secret that looks like the marker is still stored as parts.
        let slots = Small::default();
        write_secret(&slots, "b", "kastell-parts:3").unwrap();
        assert_eq!(read_secret(&slots, "b").unwrap().as_deref(), Some("kastell-parts:3"));
    }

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
