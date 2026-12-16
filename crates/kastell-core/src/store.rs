//! Local SQLite database: configured accounts and the mail cache.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};

use crate::Result;
use crate::account::{Account, AccountId};
use crate::jmap::{Mailbox, sort_for_display};

/// Schema migrations. Index `i` upgrades the database to version `i + 1`.
const MIGRATIONS: &[&str] = &["
    CREATE TABLE accounts (
        id       TEXT PRIMARY KEY,
        position INTEGER NOT NULL,
        data     TEXT NOT NULL
    );
    CREATE TABLE mailboxes (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
"];

pub struct Store {
    conn: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        for (index, migration) in MIGRATIONS.iter().enumerate().skip(usize::try_from(version).unwrap_or(0)) {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(migration)?;
            tx.pragma_update(None, "user_version", i64::try_from(index + 1).unwrap_or(i64::MAX))?;
            tx.commit()?;
        }
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<usize> {
        let version: i64 = self.conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        Ok(usize::try_from(version).unwrap_or(0))
    }

    /// All accounts in sidebar order.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare("SELECT data FROM accounts ORDER BY position, rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut accounts = Vec::new();
        for data in rows {
            accounts.push(serde_json::from_str(&data?)?);
        }
        Ok(accounts)
    }

    pub fn account(&self, id: AccountId) -> Result<Option<Account>> {
        let data: Option<String> = self
            .conn
            .query_row("SELECT data FROM accounts WHERE id = ?1", [id.to_string()], |row| row.get(0))
            .optional()?;
        Ok(data.map(|d| serde_json::from_str(&d)).transpose()?)
    }

    /// Inserts a new account at the end, or updates an existing one in place.
    pub fn save_account(&self, account: &Account) -> Result<()> {
        let data = serde_json::to_string(account)?;
        self.conn.execute(
            "INSERT INTO accounts (id, position, data)
             VALUES (?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM accounts), ?2)
             ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            params![account.id.to_string(), data],
        )?;
        Ok(())
    }

    /// Removes an account and its cached data.
    pub fn delete_account(&self, id: AccountId) -> Result<()> {
        self.conn.execute("DELETE FROM accounts WHERE id = ?1", [id.to_string()])?;
        Ok(())
    }

    /// Replaces the cached mailboxes of an account.
    pub fn replace_mailboxes(&self, account: AccountId, mailboxes: &[Mailbox]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM mailboxes WHERE account_id = ?1", [account.to_string()])?;
        {
            let mut insert = tx.prepare("INSERT INTO mailboxes (account_id, id, data) VALUES (?1, ?2, ?3)")?;
            for mailbox in mailboxes {
                insert.execute(params![account.to_string(), mailbox.id, serde_json::to_string(mailbox)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Cached mailboxes of an account, sorted for display.
    pub fn mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>> {
        let mut stmt = self.conn.prepare("SELECT data FROM mailboxes WHERE account_id = ?1")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        sort_for_display(&mut list);
        Ok(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{AuthMethod, EmailAddress};
    use crate::jmap::MailboxRole;

    fn account(email: &str) -> Account {
        Account::new(
            EmailAddress::parse(email).unwrap(),
            url::Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            AuthMethod::Password { username: email.into() },
        )
    }

    fn mailbox(id: &str, name: &str, role: Option<MailboxRole>) -> Mailbox {
        serde_json::from_value(serde_json::json!({"id": id, "name": name, "role": role})).unwrap()
    }

    #[test]
    fn migrates_to_latest_version() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn keeps_multiple_accounts_in_order() {
        let store = Store::open_in_memory().unwrap();
        let (a, b, c) = (account("a@example.org"), account("b@example.org"), account("c@example.org"));
        for acc in [&a, &b, &c] {
            store.save_account(acc).unwrap();
        }
        let mut renamed = b.clone();
        renamed.display_name = "Arbeit".into();
        store.save_account(&renamed).unwrap();

        let all = store.accounts().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[1].display_name, "Arbeit", "update keeps the position");
        assert_eq!(store.account(c.id).unwrap().unwrap(), c);

        store.delete_account(a.id).unwrap();
        assert_eq!(store.accounts().unwrap().len(), 2);
        assert_eq!(store.account(a.id).unwrap(), None);
    }

    #[test]
    fn caches_mailboxes_per_account_and_cascades_on_delete() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        store
            .replace_mailboxes(a.id, &[mailbox("2", "Projekte", None), mailbox("1", "Inbox", Some(MailboxRole::Inbox))])
            .unwrap();
        store.replace_mailboxes(b.id, &[mailbox("1", "Inbox", Some(MailboxRole::Inbox))]).unwrap();

        let names: Vec<_> = store.mailboxes(a.id).unwrap().into_iter().map(|m| m.name).collect();
        assert_eq!(names, ["Inbox", "Projekte"]);

        store.replace_mailboxes(a.id, &[mailbox("9", "Neu", None)]).unwrap();
        assert_eq!(store.mailboxes(a.id).unwrap().len(), 1);

        store.delete_account(b.id).unwrap();
        assert!(store.mailboxes(b.id).unwrap().is_empty());
    }

    #[test]
    fn persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/kastell.db");
        let acc = account("a@example.org");
        Store::open(&path).unwrap().save_account(&acc).unwrap();
        let reopened = Store::open(&path).unwrap();
        assert_eq!(reopened.accounts().unwrap(), vec![acc]);
        assert_eq!(reopened.schema_version().unwrap(), MIGRATIONS.len());
    }
}
