//! Local SQLite database: configured accounts and the caches of mail,
//! contacts and calendars.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::account::{Account, AccountId};
use crate::mcp::{Access, Request, RequestStatus};
use crate::model::{
    AddressBook, Calendar, Contact, Email, EmailPage, Event, Mailbox, RenamedMailboxes, sort_for_display,
};
use crate::{Result, private_file};

mod drafts;
mod migrate;
mod outbox;
mod receipts;
mod snoozed;
mod unreadable;

pub use drafts::LocalDraft;
pub use outbox::{OutboxEntry, SendProblem, Undelivered};
pub use receipts::ReceiptState;
pub use snoozed::Snoozed;
pub use unreadable::DataKind;
pub(crate) use unreadable::Unreadable;

/// Schema migrations. Index `i` upgrades the database to version `i + 1`.
const MIGRATIONS: &[&str] = &[
    "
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
",
    "
    CREATE TABLE emails (
        account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id          TEXT NOT NULL,
        thread_id   TEXT NOT NULL,
        received_at TEXT NOT NULL,
        has_body    INTEGER NOT NULL,
        data        TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
    CREATE INDEX emails_by_thread ON emails (account_id, thread_id);
    CREATE TABLE mailbox_listing (
        account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        mailbox_id  TEXT NOT NULL,
        position    INTEGER NOT NULL,
        email_id    TEXT NOT NULL,
        thread_size INTEGER NOT NULL,
        PRIMARY KEY (account_id, mailbox_id, position)
    );
",
    "
    CREATE TABLE sync_state (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        data_type  TEXT NOT NULL,
        state      TEXT NOT NULL,
        PRIMARY KEY (account_id, data_type)
    );
",
    "
    CREATE TABLE mcp_access (
        account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
        level      TEXT NOT NULL
    );
    CREATE TABLE mcp_requests (
        id         TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        status     TEXT NOT NULL,
        data       TEXT NOT NULL
    );
",
    "
    CREATE TABLE address_books (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
    CREATE TABLE contacts (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        sort_key   TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
    CREATE INDEX contacts_by_name ON contacts (account_id, sort_key);
",
    "
    CREATE TABLE calendars (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
    CREATE TABLE events (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
",
    "
    CREATE TABLE openpgp_secret_keys (
        fingerprint TEXT PRIMARY KEY,
        account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        armored     TEXT NOT NULL,
        created     INTEGER NOT NULL
    );
    CREATE TABLE openpgp_certificates (
        fingerprint TEXT PRIMARY KEY,
        armored     TEXT NOT NULL,
        emails      TEXT NOT NULL,
        source      TEXT NOT NULL,
        updated     INTEGER NOT NULL
    );
",
    "
    CREATE TABLE smime_identities (
        fingerprint  TEXT PRIMARY KEY,
        account_id   TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        certificates TEXT NOT NULL,
        locked_key   TEXT NOT NULL,
        created      INTEGER NOT NULL
    );
    CREATE TABLE smime_certificates (
        fingerprint TEXT PRIMARY KEY,
        pem         TEXT NOT NULL,
        emails      TEXT NOT NULL,
        source      TEXT NOT NULL,
        trusted     INTEGER NOT NULL,
        updated     INTEGER NOT NULL
    );
",
    "
    ALTER TABLE calendars ADD COLUMN owner TEXT NOT NULL DEFAULT '';
    ALTER TABLE events ADD COLUMN owner TEXT NOT NULL DEFAULT '';
",
    "
    ALTER TABLE address_books ADD COLUMN owner TEXT NOT NULL DEFAULT '';
    ALTER TABLE contacts ADD COLUMN owner TEXT NOT NULL DEFAULT '';
",
    // The full-text index of the email cache (see `crate::search`). Its
    // rowids are those of `emails`; the trigger keeps deletions in step,
    // also when an account is removed. Filled from Rust after migrating.
    "
    CREATE VIRTUAL TABLE email_search USING fts5(
        subject, sender, recipients, body, attachments,
        tokenize = 'trigram remove_diacritics 1'
    );
    CREATE TRIGGER emails_search_delete AFTER DELETE ON emails BEGIN
        DELETE FROM email_search WHERE rowid = old.rowid;
    END;
",
    // Sender identities of accounts whose server keeps none (IMAP).
    "
    CREATE TABLE local_identities (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
",
    // The folders and files of the account's file storage (JMAP FileNode),
    // without their content.
    "
    CREATE TABLE files (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        id         TEXT NOT NULL,
        data       TEXT NOT NULL,
        PRIMARY KEY (account_id, id)
    );
",
    // For which addresses a key counts, and who said so. A key can name any
    // address in its user ids, so what they say is not enough. Keys that
    // came along with mail or from a directory and name several addresses
    // are linked again the next time they are seen. S/MIME certificates
    // from messages were stored without checking them, and are learned
    // again from the next signed message.
    "
    CREATE TABLE openpgp_key_addresses (
        fingerprint TEXT NOT NULL REFERENCES openpgp_certificates(fingerprint) ON DELETE CASCADE,
        email       TEXT NOT NULL,
        source      TEXT NOT NULL,
        added       INTEGER NOT NULL,
        PRIMARY KEY (fingerprint, email)
    );
    CREATE INDEX openpgp_key_addresses_by_email ON openpgp_key_addresses (email);
    INSERT OR IGNORE INTO openpgp_key_addresses (fingerprint, email, source, added)
        SELECT c.fingerprint, address.value, c.source, c.updated
        FROM openpgp_certificates c, json_each(c.emails) address
        WHERE c.source IN ('own', 'import', 'contact') OR json_array_length(c.emails) = 1;
    DELETE FROM smime_certificates WHERE source = 'message';
",
    // Messages Kastell holds back for "Undo send", where the server cannot.
    // The message itself goes once Kastell gave up on it: a copy is in
    // drafts.
    "
    CREATE TABLE outbox (
        id         TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        subject    TEXT NOT NULL,
        copy       TEXT NOT NULL,
        envelope   TEXT NOT NULL,
        raw        BLOB,
        send_at    INTEGER NOT NULL,
        state      TEXT NOT NULL DEFAULT 'waiting',
        claimed_at INTEGER,
        attempts   INTEGER NOT NULL DEFAULT 0,
        details    TEXT,
        reported   INTEGER NOT NULL DEFAULT 0
    );
",
    // Drafts whose latest text is not on the server yet, with the
    // attachments that only this device has.
    "
    CREATE TABLE local_drafts (
        id         TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        draft      TEXT NOT NULL,
        revision   INTEGER NOT NULL DEFAULT 1,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE local_draft_files (
        draft_id TEXT NOT NULL REFERENCES local_drafts(id) ON DELETE CASCADE,
        blob_id  TEXT NOT NULL,
        data     BLOB NOT NULL,
        PRIMARY KEY (draft_id, blob_id)
    );
",
    // Until here an account without a level was open for reading. It stays
    // that way; new accounts start closed.
    "
    INSERT OR IGNORE INTO mcp_access (account_id, level) SELECT id, 'read' FROM accounts;
",
    // Finds the messages without text, the pinned ones and those whose
    // body takes much space without going through all of them. The
    // conditions have to stay word for word as in the queries.
    "
    ALTER TABLE emails ADD COLUMN body_saved_at INTEGER;
    CREATE INDEX emails_without_body ON emails (account_id, received_at) WHERE has_body = 0;
    CREATE INDEX emails_pinned ON emails (account_id, received_at)
        WHERE CASE WHEN json_valid(data) THEN json_extract(data, '$.keywords.\"$pinned\"') = 1 END;
    CREATE INDEX emails_with_large_body ON emails (account_id, received_at)
        WHERE has_body IN (1, 2) AND octet_length(data) > 8192;
",
    // The places the user gave folders, where the server keeps no order.
    "
    CREATE TABLE mailbox_order (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        mailbox_id TEXT NOT NULL,
        place      INTEGER NOT NULL,
        PRIMARY KEY (account_id, mailbox_id)
    );
",
    // Conversations the user put aside until a chosen time. They stay in the
    // inbox on the server; only this device knows about the time.
    "
    CREATE TABLE snoozed (
        id         TEXT PRIMARY KEY,
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        data       TEXT NOT NULL
    );
",
    // Accounts whose secrets may still be in the keychain although the
    // account is gone, or was never saved.
    "
    CREATE TABLE left_secrets (
        account_id TEXT PRIMARY KEY
    );
",
    // The sender identities a server had when it was last asked, to write
    // without a connection.
    "
    CREATE TABLE server_identities (
        account_id TEXT PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
        data       TEXT NOT NULL
    );
",
    // The read receipts messages asked for: sent, or not wanted.
    "
    CREATE TABLE receipts (
        account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        message    TEXT NOT NULL,
        state      TEXT NOT NULL,
        at         INTEGER NOT NULL,
        PRIMARY KEY (account_id, message)
    );
",
];

/// The schema version that added the search index; older databases are
/// indexed once when they reach it.
const SEARCH_INDEX_VERSION: usize = 11;

pub struct Store {
    conn: Connection,
    /// The database file, so that [`Store::reader`] can open a second
    /// connection to it. `None` in memory.
    path: Option<std::path::PathBuf>,
    /// Entries that cannot be read.
    unreadable: std::sync::Arc<Unreadable>,
}

/// What `emails.has_body` says: only the summary is cached …
const BODY_NONE: i64 = 0;
/// … the whole message, as the reader shows it …
const BODY_WHOLE: i64 = 1;
/// … its text for the search index, perhaps without all its parts …
const BODY_TEXT: i64 = 2;
/// … or only its text: the rest was removed to save space.
const BODY_TRIMMED: i64 = 3;

// Queries with an index of their own (see `MIGRATIONS`). SQLite only uses it
// when the condition is the same as there.
const PINNED: &str = "SELECT e.id, e.data,
        (SELECT COUNT(*) FROM emails t WHERE t.account_id = e.account_id AND t.thread_id = e.thread_id)
    FROM emails e WHERE e.account_id = ?1
        AND CASE WHEN json_valid(e.data) THEN json_extract(e.data, '$.keywords.\"$pinned\"') = 1 END
    ORDER BY e.received_at DESC, e.id DESC";
const WITHOUT_BODY: &str = "SELECT id FROM emails WHERE account_id = ?1 AND has_body = 0 AND received_at >= ?2
    ORDER BY received_at DESC LIMIT ?3";
const LARGE_BODIES: &str = "SELECT rowid, id, data FROM emails WHERE account_id = ?1 AND received_at < ?2
        AND has_body IN (1, 2) AND octet_length(data) > 8192
        AND (body_saved_at IS NULL OR body_saved_at < ?3)
    ORDER BY received_at LIMIT ?4";

/// Where Kastell keeps its database. The desktop app and the MCP server
/// use the same file.
pub fn default_path() -> std::path::PathBuf {
    std::env::var_os("KASTELL_DB")
        .map(Into::into)
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Kastell").join("kastell.db"))
}

/// Lets only the user read the database, new or already there, and what
/// SQLite keeps next to it. SQLite gives new files of that kind the
/// permissions of the database.
fn keep_private(path: &Path) {
    let protect = || {
        // The MCP server may create it at the same moment, so what is in the
        // file stays.
        private_file::open(path)?;
        for end in ["", "-wal", "-shm"] {
            let mut name = path.as_os_str().to_owned();
            name.push(end);
            match private_file::protect(Path::new(&name)) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                done => done?,
            }
        }
        Ok::<_, std::io::Error>(())
    };
    // Some drives have no permissions. The database works there all the same,
    // and if it does not, opening it says why.
    if let Err(error) = protect() {
        tracing::warn!(%error, "could not keep the database from other users of this computer");
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        keep_private(path);
        Self::init(Connection::open(path)?, Some(path.to_owned()))
    }

    /// The database file; `None` in memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    /// A second, read-only connection to the same database file, for reads
    /// that should not wait while a large sync writes (WAL lets readers
    /// and one writer work at the same time). `None` for a database in
    /// memory, which has nothing to share.
    pub fn reader(&self) -> Result<Option<Self>> {
        let Some(path) = &self.path else { return Ok(None) };
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "query_only", true)?;
        Ok(Some(Self { conn, path: None, unreadable: self.unreadable.clone() }))
    }

    fn init(conn: Connection, path: Option<std::path::PathBuf>) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate::prepare(&conn, path.as_deref())?;
        // The desktop app and the MCP server share the database file.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self { conn, path, unreadable: Default::default() })
    }

    /// The entries that could not be read since Kastell started.
    pub(crate) fn unreadable(&self) -> std::sync::Arc<Unreadable> {
        self.unreadable.clone()
    }

    #[cfg(test)]
    pub(crate) fn schema_version(&self) -> Result<usize> {
        let version: i64 = self.conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        Ok(usize::try_from(version).unwrap_or(0))
    }

    /// All accounts in sidebar order.
    pub fn accounts(&self) -> Result<Vec<Account>> {
        self.local_rows(DataKind::Accounts, "SELECT id, data FROM accounts ORDER BY position, rowid", [])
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
        let tx = self.write()?;
        Self::put_account(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// Saves a changed account, but leaves it the name and the settings
    /// it has now: whoever changed it may have read it before the user
    /// changed those. Returns the account as saved.
    pub fn save_account_keeping_settings(&self, account: &Account) -> Result<Account> {
        let tx = self.write()?;
        let mut account = account.clone();
        if let Some(current) = self.account(account.id)? {
            account.display_name = current.display_name;
            account.sync = current.sync;
            account.receipts = current.receipts;
        }
        Self::put_account(&tx, &account)?;
        tx.commit()?;
        Ok(account)
    }

    /// Runs a `change` of an account on what is saved now, and saves nothing
    /// if that fails. Returns the account as saved, or `None` if it is gone.
    pub fn change_account(
        &self,
        id: AccountId,
        change: impl FnOnce(&mut Account) -> Result<()>,
    ) -> Result<Option<Account>> {
        let tx = self.write()?;
        let Some(mut account) = self.account(id)? else { return Ok(None) };
        change(&mut account)?;
        Self::put_account(&tx, &account)?;
        tx.commit()?;
        Ok(Some(account))
    }

    /// Renames an account and changes nothing else about it (see
    /// [`Account::set_name`]).
    pub fn rename_account(&self, id: AccountId, name: &str) -> Result<Option<Account>> {
        self.change_account(id, |account| {
            account.set_name(name);
            Ok(())
        })
    }

    /// Moves an account in the order of [`Self::accounts`]: in front of
    /// `before`, or to the end. Returns `false` and changes nothing if one
    /// of the two is gone.
    pub fn move_account(&self, id: AccountId, before: Option<AccountId>) -> Result<bool> {
        let tx = self.write()?;
        // Only the ids: an account that cannot be read keeps its place, too.
        let mut ids = tx
            .prepare("SELECT id FROM accounts ORDER BY position, rowid")?
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let find = |ids: &[String], id: AccountId| ids.iter().position(|other| *other == id.to_string());
        let Some(from) = find(&ids, id) else { return Ok(false) };
        if before == Some(id) {
            return Ok(true);
        }
        let moved = ids.remove(from);
        let to = match before {
            Some(before) => match find(&ids, before) {
                Some(to) => to,
                None => return Ok(false),
            },
            None => ids.len(),
        };
        ids.insert(to, moved);
        for (position, id) in ids.iter().enumerate() {
            let position = i64::try_from(position).unwrap_or(i64::MAX);
            tx.execute("UPDATE accounts SET position = ?2 WHERE id = ?1", params![id, position])?;
        }
        tx.commit()?;
        Ok(true)
    }

    fn put_account(tx: &Transaction<'_>, account: &Account) -> Result<()> {
        let data = serde_json::to_string(account)?;
        tx.execute(
            "INSERT INTO accounts (id, position, data)
             VALUES (?1, (SELECT COALESCE(MAX(position), -1) + 1 FROM accounts), ?2)
             ON CONFLICT(id) DO UPDATE SET data = excluded.data",
            params![account.id.to_string(), data],
        )?;
        // Written down, because an older `kastell-mcp` on the same database
        // takes a missing level for permission to read.
        tx.execute(
            "INSERT OR IGNORE INTO mcp_access (account_id, level) VALUES (?1, ?2)",
            params![account.id.to_string(), Access::default().as_str()],
        )?;
        Ok(())
    }

    /// Removes an account and its cached data, also from the copy an update
    /// of the database left. That goes first: if it fails, the user hears
    /// about it and can try again. Its secrets are noted as left over, see
    /// [`Self::left_secrets`].
    pub fn delete_account(&self, id: AccountId) -> Result<()> {
        if let Some(path) = &self.path {
            migrate::remove_backups(path, |_| true)?;
        }
        let tx = self.write()?;
        tx.execute("INSERT OR IGNORE INTO left_secrets (account_id) VALUES (?1)", [id.to_string()])?;
        tx.execute("DELETE FROM accounts WHERE id = ?1", [id.to_string()])?;
        tx.commit()?;
        Ok(())
    }

    /// Notes that the keychain may hold secrets of an account that is not
    /// saved yet.
    pub fn note_left_secrets(&self, id: AccountId) -> Result<()> {
        self.conn.execute("INSERT OR IGNORE INTO left_secrets (account_id) VALUES (?1)", [id.to_string()])?;
        Ok(())
    }

    /// The accounts that do not exist, but may still have secrets in the
    /// keychain.
    pub fn left_secrets(&self) -> Result<Vec<AccountId>> {
        // Those of accounts that were saved in the end are in use.
        self.conn.execute("DELETE FROM left_secrets WHERE account_id IN (SELECT id FROM accounts)", [])?;
        let mut stmt = self.conn.prepare("SELECT account_id FROM left_secrets")?;
        let ids = stmt.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(ids.iter().filter_map(|id| id.parse().ok().map(AccountId)).collect())
    }

    /// The secrets of this account are gone from the keychain.
    pub fn forget_left_secrets(&self, id: AccountId) -> Result<()> {
        self.conn.execute("DELETE FROM left_secrets WHERE account_id = ?1", [id.to_string()])?;
        Ok(())
    }

    /// Forgets everything an account's server sent: folders, messages,
    /// calendars, events, address books, cards, files and where their
    /// syncs stood. Keeps the account, its keys, its sender identities and
    /// Kastell's own notes on the server (`x:` sync states), for a new
    /// start after the account moved to another protocol.
    pub fn clear_server_cache(&self, account: AccountId) -> Result<()> {
        let tx = self.write()?;
        let id = account.to_string();
        for table in [
            "emails",
            "mailbox_listing",
            "mailboxes",
            "mailbox_order",
            "server_identities",
            "events",
            "calendars",
            "contacts",
            "address_books",
            "files",
        ] {
            tx.execute(&format!("DELETE FROM {table} WHERE account_id = ?1"), [&id])?;
        }
        tx.execute("DELETE FROM sync_state WHERE account_id = ?1 AND data_type NOT LIKE 'x:%'", [&id])?;
        // The ids of their copies in drafts count no longer.
        tx.execute(
            "UPDATE outbox SET state = 'failed', raw = NULL WHERE account_id = ?1 AND state = 'waiting'",
            [&id],
        )?;
        tx.execute(
            "UPDATE local_drafts SET draft = json_set(draft, '$.saved_as', NULL)
             WHERE account_id = ?1 AND json_valid(draft)",
            [&id],
        )?;
        self.change_snoozed_in_transaction(Some(account), |list| list.iter_mut().for_each(|s| s.lost = true))?;
        tx.commit()?;
        Ok(())
    }

    /// A transaction that takes the write lock at once. The desktop app, the
    /// MCP server and, for a moment during updates, a second Kastell share
    /// the file: a transaction that reads first and writes later fails at
    /// once with "database is locked" when another one wrote in between,
    /// while one that starts as a writer waits its turn (`busy_timeout`).
    fn write(&self) -> Result<Transaction<'_>> {
        Ok(Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?)
    }

    /// Replaces the cached mailboxes of an account.
    pub fn replace_mailboxes(&self, account: AccountId, mailboxes: &[Mailbox]) -> Result<()> {
        let tx = self.write()?;
        write_mailboxes(&tx, account, mailboxes)?;
        tx.commit()?;
        Ok(())
    }

    /// Changes the cached mailboxes after the user renamed or moved one:
    /// `ids` got new ids, and `order` are the places to remember where the
    /// server does not (`None` for the usual one).
    pub fn change_mailboxes(
        &self,
        account: AccountId,
        ids: &RenamedMailboxes,
        order: &[(String, Option<u32>)],
        change: impl FnOnce(&mut Vec<Mailbox>),
    ) -> Result<()> {
        let tx = self.write()?;
        let mut mailboxes = self.mailboxes(account)?;
        crate::model::mailbox::rename_ids(&mut mailboxes, ids);
        change(&mut mailboxes);
        write_mailboxes(&tx, account, &mailboxes)?;

        let mut places = self.mailbox_order(account)?;
        for (old, new) in ids {
            if let Some(place) = places.remove(old) {
                places.insert(new.clone(), place);
            }
        }
        for (id, place) in order {
            match place {
                Some(place) => places.insert(id.clone(), *place),
                None => places.remove(id),
            };
        }
        tx.execute("DELETE FROM mailbox_order WHERE account_id = ?1", [account.to_string()])?;
        for (id, place) in places {
            tx.execute(
                "INSERT INTO mailbox_order (account_id, mailbox_id, place) VALUES (?1, ?2, ?3)",
                params![account.to_string(), id, place],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The places the user gave folders, where the server keeps no order.
    fn mailbox_order(&self, account: AccountId) -> Result<BTreeMap<String, u32>> {
        let mut statement = self.conn.prepare("SELECT mailbox_id, place FROM mailbox_order WHERE account_id = ?1")?;
        let places = statement.query_map([account.to_string()], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(places.collect::<rusqlite::Result<_>>()?)
    }

    /// Cached mailboxes of an account, sorted for display.
    pub fn mailboxes(&self, account: AccountId) -> Result<Vec<Mailbox>> {
        let mut list: Vec<Mailbox> =
            self.cached_rows("mailboxes", account, "SELECT id, data FROM mailboxes WHERE account_id = ?1")?;
        let places = self.mailbox_order(account)?;
        for mailbox in &mut list {
            if let Some(place) = places.get(&mailbox.id) {
                mailbox.placed = Some(*place);
            }
        }
        sort_for_display(&mut list);
        Ok(list)
    }
}

fn write_mailboxes(tx: &Transaction<'_>, account: AccountId, mailboxes: &[Mailbox]) -> Result<()> {
    tx.execute("DELETE FROM mailboxes WHERE account_id = ?1", [account.to_string()])?;
    let mut insert = tx.prepare("INSERT INTO mailboxes (account_id, id, data) VALUES (?1, ?2, ?3)")?;
    for mailbox in mailboxes {
        insert.execute(params![account.to_string(), mailbox.id, serde_json::to_string(mailbox)?])?;
    }
    Ok(())
}

/// A cached conversation entry of a mailbox listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingEntry {
    pub email: Email,
    pub thread_size: usize,
}

impl Store {
    /// Stores emails. Bodies already cached are kept when the new copy is
    /// only a summary, so list refreshes do not throw away opened messages.
    pub fn save_emails(&self, account: AccountId, emails: &[Email], with_body: bool) -> Result<()> {
        self.save_emails_as(account, emails, if with_body { BODY_WHOLE } else { BODY_NONE })
    }

    /// Stores emails whose text is there for the search index, but which
    /// may lack parts (large attachments): searchable, but not shown from
    /// the cache.
    pub fn save_indexed_emails(&self, account: AccountId, emails: &[Email]) -> Result<()> {
        self.save_emails_as(account, emails, BODY_TEXT)
    }

    fn save_emails_as(&self, account: AccountId, emails: &[Email], level: i64) -> Result<()> {
        let tx = self.write()?;
        let fetched = level == BODY_WHOLE;
        for email in emails {
            let mut email = email.clone();
            let mut level = level;
            let cached = tx
                .query_row(
                    "SELECT data, has_body FROM emails WHERE account_id = ?1 AND id = ?2",
                    params![account.to_string(), email.id],
                    |row| Ok((unreadable::data(row, 0), row.get::<_, i64>(1)?)),
                )
                .optional()?;
            // A body that cannot be read is fetched again when it is needed.
            let cached = cached.and_then(|(data, cached_level)| {
                let cached = self.cached::<Email>("emails", &account.to_string(), &email.id, data)?;
                Some((cached, cached_level))
            });
            if level == BODY_NONE
                && let Some((cached, cached_level)) = &cached
                && *cached_level != BODY_NONE
            {
                level = *cached_level;
                email.bcc = cached.bcc.clone();
                email.text_body = cached.text_body.clone();
                email.html_body = cached.html_body.clone();
                email.attachments = cached.attachments.clone();
                email.body_values = cached.body_values.clone();
            }
            let has_body = if level == BODY_NONE && !email.body_values.is_empty() { BODY_WHOLE } else { level };
            // Most of what a sync brings is known already.
            if !fetched && cached.as_ref().is_some_and(|(cached, level)| *cached == email && *level == has_body) {
                continue;
            }
            let rowid: i64 = tx.query_row(
                "INSERT INTO emails (account_id, id, thread_id, received_at, has_body, data, body_saved_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(account_id, id) DO UPDATE SET thread_id = excluded.thread_id,
                     received_at = excluded.received_at, has_body = excluded.has_body, data = excluded.data,
                     body_saved_at = coalesce(excluded.body_saved_at, body_saved_at)
                 RETURNING rowid",
                params![
                    account.to_string(),
                    email.id,
                    email.thread_id,
                    email.received_at,
                    has_body,
                    serde_json::to_string(&email)?,
                    fetched.then(now_secs)
                ],
                |row| row.get(0),
            )?;
            // The index takes far longer than the rest. Marking a message as
            // read or moving it does not change what it is found by.
            if cached.is_none_or(|(cached, _)| !crate::search::is_same_text(&cached, &email)) {
                index_email(&tx, rowid, &email)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Makes room: of messages received before `received` (RFC 3339) whose
    /// body was saved before `saved` (Unix time), keeps only the summary and
    /// the text, so that the search still finds them. The server has the
    /// rest when they are opened. At most `limit` at a time, the oldest
    /// first; returns how many.
    pub fn trim_bodies(&self, account: AccountId, received: &str, saved: i64, limit: usize) -> Result<usize> {
        let account = account.to_string();
        let tx = self.write()?;
        let large: Vec<(i64, String, unreadable::Data)> = tx
            .prepare(LARGE_BODIES)?
            .query_map(params![account, received, saved, i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
                Ok((row.get(0)?, row.get(1)?, unreadable::data(row, 2)))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut trimmed = 0;
        for (rowid, id, data) in large {
            // One that cannot be read is fetched again anyway.
            let Some(mut email) = self.cached::<Email>("emails", &account, &id, data) else { continue };
            // What the search index has stays as it is: this is the same text.
            email.keep_only_text();
            tx.execute(
                "UPDATE emails SET has_body = ?2, data = ?3 WHERE rowid = ?1",
                params![rowid, BODY_TRIMMED, serde_json::to_string(&email)?],
            )?;
            trimmed += 1;
        }
        tx.commit()?;
        Ok(trimmed)
    }

    /// As if every body was saved long ago.
    #[cfg(test)]
    pub(crate) fn make_bodies_old(&self) {
        self.conn.execute("UPDATE emails SET body_saved_at = 1", []).unwrap();
    }

    /// Stores one page of a mailbox listing. A page at position 0 replaces
    /// the whole cached listing; later pages replace their range.
    pub fn save_page(&self, account: AccountId, mailbox_id: &str, page: &EmailPage) -> Result<()> {
        self.save_emails(account, &page.emails, false)?;
        self.save_listing(account, mailbox_id, page)
    }

    /// The part of [`Self::save_page`] after the messages: which ones the
    /// listing shows, and where.
    pub fn save_listing(&self, account: AccountId, mailbox_id: &str, page: &EmailPage) -> Result<()> {
        let tx = self.write()?;
        let start = i64::try_from(page.position).unwrap_or(i64::MAX);
        tx.execute(
            "DELETE FROM mailbox_listing WHERE account_id = ?1 AND mailbox_id = ?2 AND position >= ?3",
            params![account.to_string(), mailbox_id, start],
        )?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO mailbox_listing (account_id, mailbox_id, position, email_id, thread_size)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (offset, email) in page.emails.iter().enumerate() {
                let size = page.thread_sizes.get(&email.thread_id).copied().unwrap_or(1);
                insert.execute(params![
                    account.to_string(),
                    mailbox_id,
                    start + i64::try_from(offset).unwrap_or(0),
                    email.id,
                    i64::try_from(size).unwrap_or(1)
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The cached listing of a mailbox, newest first.
    pub fn listing(&self, account: AccountId, mailbox_id: &str, limit: usize) -> Result<Vec<ListingEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.data, l.thread_size FROM mailbox_listing l
             JOIN emails e ON e.account_id = l.account_id AND e.id = l.email_id
             WHERE l.account_id = ?1 AND l.mailbox_id = ?2 ORDER BY l.position LIMIT ?3",
        )?;
        let account = account.to_string();
        let rows = stmt.query_map(params![account, mailbox_id, i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
            Ok((row.get::<_, String>(0)?, unreadable::data(row, 1), row.get::<_, i64>(2)?))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (id, data, size) = row?;
            if let Some(email) = self.cached("emails", &account, &id, data) {
                entries.push(ListingEntry { email, thread_size: usize::try_from(size).unwrap_or(1) });
            }
        }
        Ok(entries)
    }

    /// How AI assistants may use an account through MCP. Not at all
    /// unless set.
    pub fn mcp_access(&self, account: AccountId) -> Result<Access> {
        let level: Option<String> = self
            .conn
            .query_row("SELECT level FROM mcp_access WHERE account_id = ?1", [account.to_string()], |row| row.get(0))
            .optional()?;
        Ok(level.and_then(|l| Access::parse(&l)).unwrap_or_default())
    }

    pub fn set_mcp_access(&self, account: AccountId, access: Access) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mcp_access (account_id, level) VALUES (?1, ?2)
             ON CONFLICT(account_id) DO UPDATE SET level = excluded.level",
            params![account.to_string(), access.as_str()],
        )?;
        Ok(())
    }

    pub fn save_mcp_request(&self, request: &Request) -> Result<()> {
        self.conn.execute(
            "INSERT INTO mcp_requests (id, account_id, created_at, status, data) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET status = excluded.status, data = excluded.data",
            params![
                request.id,
                request.account.to_string(),
                request.created_at,
                request.status.as_str(),
                serde_json::to_string(request)?
            ],
        )?;
        Ok(())
    }

    pub fn mcp_request(&self, id: &str) -> Result<Option<Request>> {
        let row: Option<(String, String)> = self
            .conn
            .query_row("SELECT data, status FROM mcp_requests WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((data, status)) = row else { return Ok(None) };
        let mut request: Request = serde_json::from_str(&data)?;
        request.status = RequestStatus::parse(&status).unwrap_or(request.status);
        Ok(Some(request))
    }

    /// Requests waiting for the user's decision, oldest first.
    pub fn pending_mcp_requests(&self) -> Result<Vec<Request>> {
        self.local_rows(
            DataKind::Requests,
            "SELECT id, data FROM mcp_requests WHERE status = 'pending' ORDER BY created_at",
            [],
        )
    }

    /// Records a decision unless the request was already decided.
    /// Returns whether it changed anything.
    pub fn decide_mcp_request(&self, id: &str, status: RequestStatus) -> Result<bool> {
        let Some(mut request) = self.mcp_request(id)? else { return Ok(false) };
        if request.status != RequestStatus::Pending {
            return Ok(false);
        }
        request.status = status;
        // The answer stays for the assistant; nobody needs the message again.
        if let crate::mcp::Action::Send { text, .. } = &mut request.action {
            *text = None;
        }
        let changed = self.conn.execute(
            "UPDATE mcp_requests SET status = ?2, data = ?3 WHERE id = ?1 AND status = 'pending'",
            params![id, status.as_str(), serde_json::to_string(&request)?],
        )?;
        Ok(changed > 0)
    }

    /// The last synced JMAP state of a data type such as `Email`.
    pub fn sync_state(&self, account: AccountId, data_type: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row(
                "SELECT state FROM sync_state WHERE account_id = ?1 AND data_type = ?2",
                params![account.to_string(), data_type],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn set_sync_state(&self, account: AccountId, data_type: &str, state: Option<&str>) -> Result<()> {
        match state {
            Some(state) => self.conn.execute(
                "INSERT INTO sync_state (account_id, data_type, state) VALUES (?1, ?2, ?3)
                 ON CONFLICT(account_id, data_type) DO UPDATE SET state = excluded.state",
                params![account.to_string(), data_type, state],
            )?,
            None => self.conn.execute(
                "DELETE FROM sync_state WHERE account_id = ?1 AND data_type = ?2",
                params![account.to_string(), data_type],
            )?,
        };
        Ok(())
    }

    /// The ids of all cached messages of an account.
    pub fn email_ids(&self, account: AccountId) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare("SELECT id FROM emails WHERE account_id = ?1")?;
        Ok(stmt.query_map([account.to_string()], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Forgets emails that were deleted on the server.
    pub fn delete_emails(&self, account: AccountId, email_ids: &[String]) -> Result<()> {
        let tx = self.write()?;
        for id in email_ids {
            tx.execute(
                "DELETE FROM mailbox_listing WHERE account_id = ?1 AND email_id = ?2",
                params![account.to_string(), id],
            )?;
            tx.execute("DELETE FROM emails WHERE account_id = ?1 AND id = ?2", params![account.to_string(), id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Removes conversations from the cached lists of a mailbox, in every
    /// view, after they were moved away or deleted. Those that left the inbox
    /// do not come back to it at a chosen time any more.
    pub fn remove_from_listing(&self, account: AccountId, mailbox_id: &str, thread_ids: &[String]) -> Result<()> {
        let tx = self.write()?;
        let views = crate::list_view::view_prefix(mailbox_id);
        for thread in thread_ids {
            tx.execute(
                "DELETE FROM mailbox_listing WHERE account_id = ?1
                     AND (mailbox_id = ?2 OR substr(mailbox_id, 1, length(?4)) = ?4)
                     AND email_id IN (SELECT id FROM emails WHERE account_id = ?1 AND thread_id = ?3)",
                params![account.to_string(), mailbox_id, thread, views],
            )?;
        }
        if self.inbox(account)?.as_deref() == Some(mailbox_id) {
            self.change_snoozed_in_transaction(Some(account), |list| {
                list.retain(|snoozed| !thread_ids.iter().any(|thread| thread == snoozed.thread_id()));
            })?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The cached emails of a conversation with bodies, oldest first. Empty
    /// if any message of it has not been opened yet, or cannot be read.
    pub fn thread(&self, account: AccountId, thread_id: &str) -> Result<Vec<Email>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, data, has_body FROM emails WHERE account_id = ?1 AND thread_id = ?2 ORDER BY received_at, id",
        )?;
        let account = account.to_string();
        let rows = stmt.query_map(params![account, thread_id], |row| {
            Ok((row.get::<_, String>(0)?, unreadable::data(row, 1), row.get::<_, i64>(2)?))
        })?;
        let mut emails = Vec::new();
        for row in rows {
            let (id, data, has_body) = row?;
            if has_body != BODY_WHOLE {
                return Ok(Vec::new());
            }
            match self.cached("emails", &account, &id, data) {
                Some(email) => emails.push(email),
                // Not without this one: the server has the whole conversation.
                None => return Ok(Vec::new()),
            }
        }
        Ok(emails)
    }

    /// The cached pinned messages of a mailbox, newest first, each with
    /// how many messages of its conversation are cached.
    pub fn pinned(&self, account: AccountId, mailbox_id: &str) -> Result<Vec<ListingEntry>> {
        let mut stmt = self.conn.prepare(PINNED)?;
        let account = account.to_string();
        let rows = stmt.query_map([&account], |row| {
            Ok((row.get::<_, String>(0)?, unreadable::data(row, 1), row.get::<_, i64>(2)?))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (id, data, size) = row?;
            let Some(email) = self.cached::<Email>("emails", &account, &id, data) else { continue };
            if email.is_in(mailbox_id) {
                entries.push(ListingEntry { email, thread_size: usize::try_from(size).unwrap_or(1).max(1) });
            }
        }
        Ok(entries)
    }

    /// How many messages of a conversation are cached.
    pub fn thread_size(&self, account: AccountId, thread_id: &str) -> Result<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM emails WHERE account_id = ?1 AND thread_id = ?2",
            params![account.to_string(), thread_id],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// A cached email, with or without its body. `None` if it is not there
    /// or cannot be read: the server has it.
    pub fn email(&self, account: AccountId, email_id: &str) -> Result<Option<Email>> {
        let account = account.to_string();
        let data = self
            .conn
            .query_row("SELECT data FROM emails WHERE account_id = ?1 AND id = ?2", params![account, email_id], |row| {
                Ok(unreadable::data(row, 0))
            })
            .optional()?;
        Ok(data.and_then(|data| self.cached("emails", &account, email_id, data)))
    }

    /// Updates a cached email in place, for example after marking it read.
    pub fn update_email(&self, account: AccountId, email_id: &str, update: impl FnOnce(&mut Email)) -> Result<()> {
        let data = self
            .conn
            .query_row(
                "SELECT data, has_body FROM emails WHERE account_id = ?1 AND id = ?2",
                params![account.to_string(), email_id],
                |row| Ok((unreadable::data(row, 0), row.get::<_, i64>(1)?)),
            )
            .optional()?;
        if let Some((data, has_body)) = data
            && let Some(mut email) = self.cached::<Email>("emails", &account.to_string(), email_id, data)
        {
            update(&mut email);
            self.save_emails_as(account, &[email], has_body)?;
        }
        Ok(())
    }
}

/// Writes the searchable text of a cached email into the index.
fn index_email(conn: &Connection, rowid: i64, email: &Email) -> Result<()> {
    let doc = crate::search::Document::of(email);
    conn.execute("DELETE FROM email_search WHERE rowid = ?1", [rowid])?;
    conn.execute(
        "INSERT INTO email_search (rowid, subject, sender, recipients, body, attachments)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![rowid, doc.subject, doc.sender, doc.recipients, doc.body, doc.attachments],
    )?;
    Ok(())
}

/// Indexes every cached email, after the index was added.
fn index_all(conn: &Connection) -> Result<()> {
    conn.execute("DELETE FROM email_search", [])?;
    let mut stmt = conn.prepare("SELECT rowid, data FROM emails")?;
    let rows = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
    for row in rows {
        let (rowid, data) = row?;
        // An entry this version cannot read is left out of the index.
        if let Ok(email) = serde_json::from_str::<Email>(&data) {
            index_email(conn, rowid, &email)?;
        }
    }
    Ok(())
}

/// A cached email found by [`Store::search_emails`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub account: AccountId,
    pub email: Email,
}

/// The condition for emails that match `query` in the `accounts`, or in all
/// of them, and its values. `None` if nothing can match.
fn matching(query: &crate::search::Query, accounts: Option<&[AccountId]>) -> Option<(String, Vec<Value>)> {
    if query.is_empty() || accounts.is_some_and(<[_]>::is_empty) {
        return None;
    }
    let mut conditions = Vec::new();
    let mut values: Vec<Value> = Vec::new();
    if let Some(fts) = query.fts() {
        values.push(Value::Text(fts));
        conditions.push(format!("email_search MATCH ?{}", values.len()));
    }
    for term in query.short_terms() {
        values.push(Value::Text(term.like_pattern()));
        let n = values.len();
        let fields = match term.field {
            Some(field) => vec![field],
            None => crate::search::Field::ALL.to_vec(),
        };
        let any: Vec<String> = fields.iter().map(|f| format!("s.{} LIKE ?{n} ESCAPE '\\'", f.column())).collect();
        conditions.push(format!("({})", any.join(" OR ")));
    }
    if let Some(accounts) = accounts {
        let mut list = Vec::new();
        for account in accounts {
            values.push(Value::Text(account.to_string()));
            list.push(format!("?{}", values.len()));
        }
        conditions.push(format!("e.account_id IN ({})", list.join(", ")));
    }
    Some((conditions.join(" AND "), values))
}

/// The full-text index.
impl Store {
    /// Cached emails that match `query`, newest first, at most `limit`.
    /// `accounts` narrows the search; `None` searches every account.
    pub fn search_emails(
        &self,
        query: &crate::search::Query,
        accounts: Option<&[AccountId]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>> {
        let Some((conditions, mut values)) = matching(query, accounts) else { return Ok(Vec::new()) };
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.account_id, e.id, e.data FROM email_search s JOIN emails e ON e.rowid = s.rowid
             WHERE {conditions} ORDER BY e.received_at DESC, e.rowid DESC LIMIT ?{}",
            values.len()
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, unreadable::data(row, 2)))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (account, id, data) = row?;
            let Ok(uuid) = account.parse() else { continue };
            if let Some(email) = self.cached("emails", &account, &id, data) {
                hits.push(SearchHit { account: AccountId(uuid), email });
            }
        }
        Ok(hits)
    }

    /// How many cached conversations of each of the `accounts` have an email
    /// that matches `query`. Accounts without one are left out.
    pub fn count_matches(
        &self,
        query: &crate::search::Query,
        accounts: &[AccountId],
    ) -> Result<BTreeMap<AccountId, usize>> {
        let Some((conditions, values)) = matching(query, Some(accounts)) else { return Ok(BTreeMap::new()) };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.account_id, COUNT(DISTINCT e.thread_id) FROM email_search s JOIN emails e ON e.rowid = s.rowid
             WHERE {conditions} GROUP BY e.account_id"
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let (account, count) = row?;
            if let Ok(uuid) = account.parse() {
                counts.insert(AccountId(uuid), usize::try_from(count).unwrap_or_default());
            }
        }
        Ok(counts)
    }

    /// Ids of cached emails received at or after `since` (RFC 3339) that
    /// have no body yet, newest first: the ones the background indexer fetches.
    pub fn emails_without_body(&self, account: AccountId, since: &str, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(WITHOUT_BODY)?;
        let rows = stmt
            .query_map(params![account.to_string(), since, i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
                row.get::<_, String>(0)
            })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

/// Sender identities kept on this device.
impl Store {
    /// The local identities of an account, in the order they were added.
    pub fn local_identities(&self, account: AccountId) -> Result<Vec<crate::model::Identity>> {
        let mut stmt = self.conn.prepare("SELECT data FROM local_identities WHERE account_id = ?1 ORDER BY rowid")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut identities = Vec::new();
        for data in rows {
            identities.push(serde_json::from_str(&data?)?);
        }
        Ok(identities)
    }

    /// The sender identities the server of an account had last.
    pub fn server_identities(&self, account: AccountId) -> Result<Vec<crate::model::Identity>> {
        let sql = "SELECT data FROM server_identities WHERE account_id = ?1";
        let data: Option<String> = self.conn.query_row(sql, [account.to_string()], |row| row.get(0)).optional()?;
        Ok(data.map(|data| serde_json::from_str(&data)).transpose()?.unwrap_or_default())
    }

    pub fn save_server_identities(&self, account: AccountId, identities: &[crate::model::Identity]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO server_identities (account_id, data) VALUES (?1, ?2)
             ON CONFLICT (account_id) DO UPDATE SET data = excluded.data",
            params![account.to_string(), serde_json::to_string(identities)?],
        )?;
        Ok(())
    }

    /// Adds a local identity or updates it in place.
    pub fn save_local_identity(&self, account: AccountId, identity: &crate::model::Identity) -> Result<()> {
        self.conn.execute(
            "INSERT INTO local_identities (account_id, id, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(account_id, id) DO UPDATE SET data = excluded.data",
            params![account.to_string(), identity.id, serde_json::to_string(identity)?],
        )?;
        Ok(())
    }

    pub fn delete_local_identity(&self, account: AccountId, id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM local_identities WHERE account_id = ?1 AND id = ?2",
            params![account.to_string(), id],
        )?;
        Ok(())
    }
}

/// The file storage cache: names, folders and sizes, not the content.
impl Store {
    pub fn files(&self, account: AccountId) -> Result<Vec<crate::model::FileNode>> {
        self.cached_rows("files", account, "SELECT id, data FROM files WHERE account_id = ?1")
    }

    /// Replaces all cached nodes of an account.
    pub fn replace_files(&self, account: AccountId, files: &[crate::model::FileNode]) -> Result<()> {
        let tx = self.write()?;
        tx.execute("DELETE FROM files WHERE account_id = ?1", [account.to_string()])?;
        Self::insert_files(&tx, account, files)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds or updates nodes and forgets others, as changes report them.
    pub fn update_files(
        &self,
        account: AccountId,
        changed: &[crate::model::FileNode],
        destroyed: &[String],
    ) -> Result<()> {
        let tx = self.write()?;
        Self::insert_files(&tx, account, changed)?;
        {
            let mut delete = tx.prepare("DELETE FROM files WHERE account_id = ?1 AND id = ?2")?;
            for id in destroyed {
                delete.execute(params![account.to_string(), id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn insert_files(tx: &Transaction<'_>, account: AccountId, files: &[crate::model::FileNode]) -> Result<()> {
        let mut insert = tx.prepare(
            "INSERT INTO files (account_id, id, data) VALUES (?1, ?2, ?3)
             ON CONFLICT(account_id, id) DO UPDATE SET data = excluded.data",
        )?;
        for file in files {
            insert.execute(params![account.to_string(), file.id, serde_json::to_string(file)?])?;
        }
        Ok(())
    }
}

/// The contacts cache.
impl Store {
    /// Replaces the cached address books of one owner: the user's own
    /// (`owner` empty) or those someone shares.
    pub fn replace_address_books(&self, account: AccountId, owner: &str, books: &[AddressBook]) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "DELETE FROM address_books WHERE account_id = ?1 AND owner = ?2",
            params![account.to_string(), owner],
        )?;
        {
            let mut insert =
                tx.prepare("INSERT INTO address_books (account_id, id, owner, data) VALUES (?1, ?2, ?3, ?4)")?;
            for book in books {
                let key = owned_key(owner, &book.id);
                insert.execute(params![account.to_string(), key, owner, serde_json::to_string(book)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets the address books and contacts of owners who no longer
    /// share any.
    pub fn keep_contact_owners(&self, account: AccountId, owners: &[String]) -> Result<()> {
        self.keep_owners(&["address_books", "contacts"], account, owners)
    }

    /// Cached address books, the user's own first, each owner's in the
    /// order the server gave them.
    pub fn address_books(&self, account: AccountId) -> Result<Vec<AddressBook>> {
        self.cached_rows(
            "address_books",
            account,
            "SELECT id, data FROM address_books WHERE account_id = ?1 ORDER BY owner != '', owner, rowid",
        )
    }

    /// Replaces every cached contact of one owner.
    pub fn replace_contacts(&self, account: AccountId, owner: &str, contacts: &[Contact]) -> Result<()> {
        let tx = self.write()?;
        tx.execute("DELETE FROM contacts WHERE account_id = ?1 AND owner = ?2", params![account.to_string(), owner])?;
        tx.commit()?;
        self.save_contacts(account, contacts)
    }

    /// Adds or updates cached contacts; each one's owner comes with it.
    pub fn save_contacts(&self, account: AccountId, contacts: &[Contact]) -> Result<()> {
        let tx = self.write()?;
        {
            let mut upsert = tx.prepare(
                "INSERT INTO contacts (account_id, id, owner, sort_key, data) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(account_id, id) DO UPDATE SET sort_key = excluded.sort_key, data = excluded.data",
            )?;
            for contact in contacts {
                upsert.execute(params![
                    account.to_string(),
                    owned_key(&contact.owner, &contact.id),
                    contact.owner,
                    contact.sort_key(),
                    serde_json::to_string(contact)?
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_contacts(&self, account: AccountId, owner: &str, ids: &[String]) -> Result<()> {
        let tx = self.write()?;
        for id in ids {
            tx.execute(
                "DELETE FROM contacts WHERE account_id = ?1 AND id = ?2",
                params![account.to_string(), owned_key(owner, id)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Cached contacts of an account, by surname and given name.
    pub fn contacts(&self, account: AccountId) -> Result<Vec<Contact>> {
        self.cached_rows(
            "contacts",
            account,
            "SELECT id, data FROM contacts WHERE account_id = ?1 ORDER BY sort_key, id",
        )
    }

    /// Cached contacts of every account.
    pub fn all_contacts(&self) -> Result<Vec<Contact>> {
        let mut stmt = self.conn.prepare("SELECT account_id, id, data FROM contacts ORDER BY sort_key, id")?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, unreadable::data(row, 2))))?;
        let mut list = Vec::new();
        for row in rows {
            let (account, id, data) = row?;
            list.extend(self.cached::<Contact>("contacts", &account, &id, data));
        }
        Ok(list)
    }
}

/// The calendar cache.
impl Store {
    /// Replaces the cached calendars of one owner: the user's own (`owner`
    /// empty) or those another user shares.
    pub fn replace_calendars(&self, account: AccountId, owner: &str, calendars: &[Calendar]) -> Result<()> {
        let tx = self.write()?;
        tx.execute("DELETE FROM calendars WHERE account_id = ?1 AND owner = ?2", params![account.to_string(), owner])?;
        {
            let mut insert =
                tx.prepare("INSERT INTO calendars (account_id, id, owner, data) VALUES (?1, ?2, ?3, ?4)")?;
            for calendar in calendars {
                let key = owned_key(owner, &calendar.id);
                insert.execute(params![account.to_string(), key, owner, serde_json::to_string(calendar)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Forgets the calendars and events of owners who no longer share any.
    pub fn keep_calendar_owners(&self, account: AccountId, owners: &[String]) -> Result<()> {
        self.keep_owners(&["calendars", "events"], account, owners)
    }

    /// Deletes the rows of owners not in `owners` from the tables.
    fn keep_owners(&self, tables: &[&str], account: AccountId, owners: &[String]) -> Result<()> {
        let tx = self.write()?;
        for table in tables {
            let mut stmt = tx.prepare(&format!("SELECT DISTINCT owner FROM {table} WHERE account_id = ?1"))?;
            let stored: Vec<String> =
                stmt.query_map([account.to_string()], |row| row.get(0))?.collect::<std::result::Result<_, _>>()?;
            for owner in stored.iter().filter(|o| !o.is_empty() && !owners.contains(o)) {
                tx.execute(
                    &format!("DELETE FROM {table} WHERE account_id = ?1 AND owner = ?2"),
                    params![account.to_string(), owner],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Cached calendars of every owner, the user's own first, each in the
    /// order the server gave them.
    pub fn calendars(&self, account: AccountId) -> Result<Vec<Calendar>> {
        self.cached_rows(
            "calendars",
            account,
            "SELECT id, data FROM calendars WHERE account_id = ?1 ORDER BY owner != '', owner, rowid",
        )
    }

    pub fn replace_events(&self, account: AccountId, owner: &str, events: &[Event]) -> Result<()> {
        let tx = self.write()?;
        tx.execute("DELETE FROM events WHERE account_id = ?1 AND owner = ?2", params![account.to_string(), owner])?;
        tx.commit()?;
        self.save_events(account, events)
    }

    /// Adds or updates events; each one's owner comes with it.
    pub fn save_events(&self, account: AccountId, events: &[Event]) -> Result<()> {
        let tx = self.write()?;
        {
            let mut upsert = tx.prepare(
                "INSERT INTO events (account_id, id, owner, data) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(account_id, id) DO UPDATE SET data = excluded.data",
            )?;
            for event in events {
                let key = owned_key(&event.owner, &event.id);
                upsert.execute(params![account.to_string(), key, event.owner, serde_json::to_string(event)?])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_events(&self, account: AccountId, owner: &str, ids: &[String]) -> Result<()> {
        let tx = self.write()?;
        for id in ids {
            tx.execute(
                "DELETE FROM events WHERE account_id = ?1 AND id = ?2",
                params![account.to_string(), owned_key(owner, id)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Every cached event of an account. Recurring events are stored once;
    /// [`Event::occurrences`] expands them.
    pub fn events(&self, account: AccountId) -> Result<Vec<Event>> {
        self.cached_rows("events", account, "SELECT id, data FROM events WHERE account_id = ?1 ORDER BY id")
    }
}

/// The key a calendar or event is cached under: its id, after the owner's
/// account for shared ones, since ids repeat between accounts.
fn owned_key(owner: &str, id: &str) -> String {
    if owner.is_empty() { id.to_owned() } else { format!("{owner}/{id}") }
}

/// A secret OpenPGP key as stored: armored and locked with its passphrase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSecretKey {
    pub fingerprint: String,
    pub account: AccountId,
    pub armored: String,
}

/// An S/MIME certificate of the user with its key, locked like OpenPGP keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSmimeIdentity {
    pub fingerprint: String,
    pub account: AccountId,
    /// PEM: the user's certificate first, then the chain.
    pub certificates: String,
    /// The private key as encrypted PKCS #8 (PEM).
    pub locked_key: String,
}

/// An S/MIME certificate of a correspondent, or a CA the user trusts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSmimeCertificate {
    pub fingerprint: String,
    pub pem: String,
    pub emails: Vec<String>,
    pub source: String,
    /// A CA the user chose to trust.
    pub trusted: bool,
}

/// A certificate (public key) of a correspondent or of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCertificate {
    pub fingerprint: String,
    pub armored: String,
    /// Lower-cased addresses from the user ids.
    pub emails: Vec<String>,
    /// Where it came from, such as `own`, `import`, `contact`, `autocrypt` or `wkd`.
    pub source: String,
}

/// A certificate as the database had it before it was removed, for
/// [`Store::put_back`].
#[derive(Debug, Clone, PartialEq)]
pub struct Removed(Vec<RemovedRow>);

#[derive(Debug, Clone, PartialEq)]
struct RemovedRow {
    table: &'static str,
    columns: &'static str,
    values: Vec<rusqlite::types::Value>,
}

/// An address a certificate counts for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyAddress {
    pub fingerprint: String,
    /// Lower case.
    pub email: String,
    /// Who says that the key belongs to the address, like
    /// [`StoredCertificate::source`].
    pub source: String,
}

fn now_secs() -> i64 {
    jiff::Timestamp::now().as_second()
}

impl Store {
    /// Adds a secret key of an account. The newest key signs and receives mail.
    pub fn save_secret_key(&self, key: &StoredSecretKey) -> Result<()> {
        self.conn.execute(
            "INSERT INTO openpgp_secret_keys (fingerprint, account_id, armored, created) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(fingerprint) DO UPDATE SET account_id = excluded.account_id, armored = excluded.armored,
                 created = excluded.created",
            params![key.fingerprint, key.account.to_string(), key.armored, now_secs()],
        )?;
        Ok(())
    }

    /// The secret keys of an account, newest first.
    pub fn secret_keys(&self, account: AccountId) -> Result<Vec<StoredSecretKey>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint, armored FROM openpgp_secret_keys WHERE account_id = ?1
             ORDER BY created DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([account.to_string()], |row| {
            Ok(StoredSecretKey { fingerprint: row.get(0)?, account, armored: row.get(1)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_secret_key(&self, fingerprint: &str) -> Result<()> {
        self.conn.execute("DELETE FROM openpgp_secret_keys WHERE fingerprint = ?1", [fingerprint])?;
        Ok(())
    }

    /// Adds or replaces a certificate.
    pub fn save_certificate(&self, certificate: &StoredCertificate) -> Result<()> {
        self.conn.execute(
            "INSERT INTO openpgp_certificates (fingerprint, armored, emails, source, updated)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(fingerprint) DO UPDATE SET armored = excluded.armored, emails = excluded.emails,
                 source = excluded.source, updated = excluded.updated",
            params![
                certificate.fingerprint,
                certificate.armored,
                serde_json::to_string(&certificate.emails)?,
                certificate.source,
                now_secs()
            ],
        )?;
        Ok(())
    }

    fn certificates_where(&self, condition: &str, param: &str) -> Result<Vec<StoredCertificate>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT fingerprint, armored, emails, source FROM openpgp_certificates {condition}
             ORDER BY updated DESC, rowid DESC"
        ))?;
        let map = |row: &rusqlite::Row<'_>| Ok((row.get(0)?, row.get(1)?, unreadable::data(row, 2), row.get(3)?));
        let rows = if condition.is_empty() { stmt.query_map([], map)? } else { stmt.query_map([param], map)? };
        let mut certificates = Vec::new();
        for row in rows {
            let (fingerprint, armored, emails, source) = row?;
            let Some(emails) = self.local(DataKind::Certificates, emails) else { continue };
            certificates.push(StoredCertificate { fingerprint, armored, emails, source });
        }
        Ok(certificates)
    }

    /// Every stored certificate, most recently updated first.
    pub fn certificates(&self) -> Result<Vec<StoredCertificate>> {
        self.certificates_where("", "")
    }

    /// Lets a certificate count for an address, as the last one added.
    pub fn save_key_address(&self, address: &KeyAddress) -> Result<()> {
        self.conn.execute(
            "INSERT INTO openpgp_key_addresses (fingerprint, email, source, added) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(fingerprint, email) DO UPDATE SET source = excluded.source,
                 added = excluded.added",
            params![address.fingerprint, address.email.to_lowercase(), address.source, now_secs()],
        )?;
        Ok(())
    }

    /// The certificates that count for an address, in the order they were
    /// added.
    pub fn key_addresses(&self, email: &str) -> Result<Vec<KeyAddress>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint, email, source FROM openpgp_key_addresses WHERE email = ?1 ORDER BY added, rowid",
        )?;
        let rows = stmt.query_map([email.to_lowercase()], |row| {
            Ok(KeyAddress { fingerprint: row.get(0)?, email: row.get(1)?, source: row.get(2)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn certificate(&self, fingerprint: &str) -> Result<Option<StoredCertificate>> {
        Ok(self.certificates_where("WHERE fingerprint = ?1", fingerprint)?.into_iter().next())
    }

    /// Deletes a certificate and returns everything [`Self::put_back`]
    /// needs, or `None` if there is none.
    pub fn take_openpgp(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.take(
            fingerprint,
            [
                ("openpgp_certificates", "rowid, fingerprint, armored, emails, source, updated"),
                ("openpgp_key_addresses", "rowid, fingerprint, email, source, added"),
            ],
        )
    }

    /// The same for an S/MIME certificate.
    pub fn take_smime(&self, fingerprint: &str) -> Result<Option<Removed>> {
        self.take(fingerprint, [("smime_certificates", "rowid, fingerprint, pem, emails, source, trusted, updated")])
    }

    /// The first table is the one the others belong to.
    fn take<const N: usize>(
        &self,
        fingerprint: &str,
        tables: [(&'static str, &'static str); N],
    ) -> Result<Option<Removed>> {
        let tx = self.write()?;
        let mut rows = Vec::new();
        for (table, columns) in tables {
            let mut stmt = tx.prepare(&format!("SELECT {columns} FROM {table} WHERE fingerprint = ?1"))?;
            let count = stmt.column_count();
            let found = stmt.query_map([fingerprint], |row| (0..count).map(|i| row.get(i)).collect())?;
            for values in found {
                rows.push(RemovedRow { table, columns, values: values? });
            }
        }
        let deleted = tx.execute(&format!("DELETE FROM {} WHERE fingerprint = ?1", tables[0].0), [fingerprint])?;
        tx.commit()?;
        Ok((deleted > 0).then_some(Removed(rows)))
    }

    /// Puts back what was removed, with its source, trust and order. If the
    /// certificate was learned again meanwhile, what the user had wins.
    pub fn put_back(&self, removed: &Removed) -> Result<()> {
        let tx = self.write()?;
        for RemovedRow { table, columns, values } in &removed.0 {
            let places = vec!["?"; values.len() - 1].join(", ");
            let (or_replace, on_conflict) = if *table == "openpgp_key_addresses" {
                ("OR REPLACE", String::new())
            } else {
                // Replacing the certificate would delete its addresses.
                let set: Vec<_> = columns.split(", ").skip(1).map(|c| format!("{c} = excluded.{c}")).collect();
                ("", format!("ON CONFLICT(fingerprint) DO UPDATE SET {}", set.join(", ")))
            };
            tx.execute(
                &format!(
                    // The row says which of two came first in the same
                    // second. A new one may have taken its number.
                    "INSERT {or_replace} INTO {table} ({columns})
                     VALUES ((SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM {table} WHERE rowid = ?1)), {places})
                     {on_conflict}"
                ),
                rusqlite::params_from_iter(values),
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Adds an S/MIME identity (certificate and locked key) of an account.
    pub fn save_smime_identity(&self, identity: &StoredSmimeIdentity) -> Result<()> {
        self.conn.execute(
            "INSERT INTO smime_identities (fingerprint, account_id, certificates, locked_key, created)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(fingerprint) DO UPDATE SET account_id = excluded.account_id,
                 certificates = excluded.certificates, locked_key = excluded.locked_key, created = excluded.created",
            params![
                identity.fingerprint,
                identity.account.to_string(),
                identity.certificates,
                identity.locked_key,
                now_secs()
            ],
        )?;
        Ok(())
    }

    /// The S/MIME identities of an account, newest first.
    pub fn smime_identities(&self, account: AccountId) -> Result<Vec<StoredSmimeIdentity>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint, certificates, locked_key FROM smime_identities WHERE account_id = ?1
             ORDER BY created DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([account.to_string()], |row| {
            Ok(StoredSmimeIdentity {
                fingerprint: row.get(0)?,
                account,
                certificates: row.get(1)?,
                locked_key: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_smime_identity(&self, fingerprint: &str) -> Result<()> {
        self.conn.execute("DELETE FROM smime_identities WHERE fingerprint = ?1", [fingerprint])?;
        Ok(())
    }

    /// Adds or replaces an S/MIME certificate of a correspondent or a CA.
    pub fn save_smime_certificate(&self, certificate: &StoredSmimeCertificate) -> Result<()> {
        self.conn.execute(
            "INSERT INTO smime_certificates (fingerprint, pem, emails, source, trusted, updated)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(fingerprint) DO UPDATE SET pem = excluded.pem, emails = excluded.emails,
                 source = excluded.source, trusted = excluded.trusted, updated = excluded.updated",
            params![
                certificate.fingerprint,
                certificate.pem,
                serde_json::to_string(&certificate.emails)?,
                certificate.source,
                certificate.trusted,
                now_secs()
            ],
        )?;
        Ok(())
    }

    /// Every stored S/MIME certificate, most recently updated first.
    pub fn smime_certificates(&self) -> Result<Vec<StoredSmimeCertificate>> {
        let mut stmt = self.conn.prepare(
            "SELECT fingerprint, pem, emails, source, trusted FROM smime_certificates
             ORDER BY updated DESC, rowid DESC",
        )?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, unreadable::data(row, 2), row.get(3)?, row.get(4)?)))?;
        let mut certificates = Vec::new();
        for row in rows {
            let (fingerprint, pem, emails, source, trusted) = row?;
            let Some(emails) = self.local(DataKind::Certificates, emails) else { continue };
            certificates.push(StoredSmimeCertificate { fingerprint, pem, emails, source, trusted });
        }
        Ok(certificates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::SyncSettings;
    use crate::account::{AuthMethod, EmailAddress};
    use crate::model::MailboxRole;

    fn account(email: &str) -> Account {
        Account::jmap(
            EmailAddress::parse(email).unwrap(),
            url::Url::parse("https://mail.example.org/.well-known/jmap").unwrap(),
            AuthMethod::Password { username: email.into() },
        )
    }

    fn mailbox(id: &str, name: &str, role: Option<MailboxRole>) -> Mailbox {
        serde_json::from_value(serde_json::json!({"id": id, "name": name, "role": role})).unwrap()
    }

    /// Takes back a migration, for a database as an older Kastell left it.
    const UNDO_BODY_INDEXES: &str = "DROP INDEX emails_without_body; DROP INDEX emails_pinned;
        DROP INDEX emails_with_large_body; ALTER TABLE emails DROP COLUMN body_saved_at;
        DROP TABLE mailbox_order; DROP TABLE snoozed; DROP TABLE left_secrets; DROP TABLE server_identities;
        DROP TABLE receipts;";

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

    /// Views keep a copy of the account for a while. Neither side may undo
    /// what the other saved in the meantime.
    #[test]
    fn renaming_and_other_changes_do_not_undo_each_other() {
        let store = Store::open_in_memory().unwrap();
        let old = account("martin@example.org");
        store.save_account(&old).unwrap();

        let renamed = store.rename_account(old.id, "Arbeit").unwrap().unwrap();
        assert_eq!(renamed.display_name, "Arbeit");
        let mut changed = old.clone();
        changed.app_password_id = Some("a".into());
        let sync = SyncSettings { push: false, poll_minutes: 5 };
        let slower = |account: &mut Account| {
            account.sync = sync;
            Ok(())
        };
        assert_eq!(store.change_account(old.id, slower).unwrap().unwrap().sync, sync);
        let saved = store.save_account_keeping_settings(&changed).unwrap();
        assert_eq!((saved.display_name.as_str(), saved.sync), ("Arbeit", sync));
        assert_eq!(saved.app_password_id.as_deref(), Some("a"));
        assert_eq!(store.account(old.id).unwrap(), Some(saved));

        let renamed = store.rename_account(old.id, " ").unwrap().unwrap();
        assert_eq!((renamed.display_name.as_str(), renamed.sync.poll_minutes), ("martin@example.org", 5));
        assert_eq!(store.accounts().unwrap(), vec![renamed]);

        store.delete_account(old.id).unwrap();
        assert_eq!(store.rename_account(old.id, "Arbeit").unwrap(), None, "a removed account stays removed");
        assert!(store.accounts().unwrap().is_empty());
    }

    #[test]
    fn accounts_can_be_put_in_another_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let store = Store::open(&path).unwrap();
        let [a, b, c] = ["a@example.org", "b@example.org", "c@example.org"].map(|address| {
            let account = account(address);
            store.save_account(&account).unwrap();
            account.id
        });
        let order = |store: &Store| store.accounts().unwrap().iter().map(|a| a.id).collect::<Vec<_>>();
        assert!(store.move_account(c, Some(a)).unwrap());
        assert_eq!(order(&store), [c, a, b]);
        assert!(store.move_account(c, Some(b)).unwrap());
        assert_eq!(order(&store), [a, c, b]);
        assert!(store.move_account(a, None).unwrap());
        assert_eq!(order(&store), [c, b, a]);
        assert!(store.move_account(b, Some(b)).unwrap());
        assert_eq!(order(&store), [c, b, a], "in front of itself is where it is");

        // Changes of an account leave it at its place, new ones go last.
        store.rename_account(b, "Arbeit").unwrap();
        let new = account("new@example.org");
        store.save_account(&new).unwrap();
        assert_eq!(order(&Store::open(&path).unwrap()), [c, b, a, new.id], "after a restart, too");

        store.delete_account(b).unwrap();
        assert!(!store.move_account(b, None).unwrap(), "a removed account stays removed");
        assert!(!store.move_account(c, Some(b)).unwrap());
        assert_eq!(order(&store), [c, a, new.id]);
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

    fn email(id: &str, thread: &str, received: &str, body: Option<&str>) -> Email {
        let mut value = serde_json::json!({"id": id, "threadId": thread, "receivedAt": received, "subject": id});
        if let Some(body) = body {
            value["textBody"] = serde_json::json!([{"partId": "1", "type": "text/plain"}]);
            value["bodyValues"] = serde_json::json!({"1": {"value": body}});
        }
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn the_reader_sees_saved_mail_and_does_not_wait_for_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("kastell.db")).unwrap();
        assert!(Store::open_in_memory().unwrap().reader().unwrap().is_none());
        let reader = store.reader().unwrap().expect("a file database has a reader");
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        store.save_page(acc.id, "inbox", &page(0, vec![email("e1", "t1", "1", None)])).unwrap();
        assert_eq!(reader.listing(acc.id, "inbox", 10).unwrap().len(), 1);
        assert_eq!(reader.accounts().unwrap().len(), 1);

        // A write in progress (as during a large sync) does not hold up a read.
        let tx = Transaction::new_unchecked(&store.conn, TransactionBehavior::Immediate).unwrap();
        tx.execute("DELETE FROM mailbox_listing", []).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(reader.listing(acc.id, "inbox", 10).unwrap().len(), 1, "reads see the last commit");
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drop(tx);
        assert!(reader.save_account(&acc).is_err(), "the reader cannot write");
    }

    /// How long the database is busy with a large mailbox: run with
    /// `cargo test -p kastell-core --release measure_large_mailbox -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn measure_large_mailbox() {
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("kastell.db")).unwrap();
        let acc = account("big@example.org");
        store.save_account(&acc).unwrap();
        let text = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(40);
        let total = 20_000;
        let mut slowest = std::time::Duration::ZERO;
        let started = Instant::now();
        for batch in 0..total / 500 {
            let emails: Vec<Email> = (0..500)
                .map(|i| {
                    let n = batch * 500 + i;
                    email(
                        &format!("e{n}"),
                        &format!("t{}", n / 3),
                        &format!("2026-01-01T00:{:02}:00Z", n % 60),
                        Some(&text),
                    )
                })
                .collect();
            let at = Instant::now();
            store.save_emails(acc.id, &emails, true).unwrap();
            slowest = slowest.max(at.elapsed());
        }
        eprintln!("saved {total} emails with bodies in {:?}; slowest batch of 500: {slowest:?}", started.elapsed());
        let at = Instant::now();
        let emails: Vec<Email> = (0..100).map(|n| email(&format!("e{n}"), "t", "2026", None)).collect();
        store.save_page(acc.id, "inbox", &page(0, emails)).unwrap();
        eprintln!("one listing page of 100: {:?}", at.elapsed());
        let at = Instant::now();
        let listing = store.listing(acc.id, "inbox", 100).unwrap();
        eprintln!("reading the listing ({}): {:?}", listing.len(), at.elapsed());
        let at = Instant::now();
        let found = store.search_emails(&crate::search::Query::parse("consectetur"), None, 100).unwrap();
        eprintln!("local search ({} hits): {:?}", found.len(), at.elapsed());
    }

    fn page(position: u64, emails: Vec<Email>) -> EmailPage {
        let thread_sizes = emails.iter().map(|e| (e.thread_id.clone(), 2)).collect();
        EmailPage { emails, thread_sizes, position, total: None, query_state: "s".into() }
    }

    #[test]
    fn caches_listing_pages() {
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        let first = page(0, vec![email("e3", "t3", "3", None), email("e2", "t2", "2", None)]);
        store.save_page(acc.id, "inbox", &first).unwrap();
        store.save_page(acc.id, "inbox", &page(2, vec![email("e1", "t1", "1", None)])).unwrap();

        let listing = store.listing(acc.id, "inbox", 10).unwrap();
        let ids: Vec<_> = listing.iter().map(|e| e.email.id.as_str()).collect();
        assert_eq!(ids, ["e3", "e2", "e1"]);
        assert_eq!(listing[0].thread_size, 2);
        assert_eq!(store.listing(acc.id, "inbox", 2).unwrap().len(), 2);
        assert!(store.listing(acc.id, "other", 10).unwrap().is_empty());

        store.remove_from_listing(acc.id, "inbox", &["t2".into()]).unwrap();
        let ids: Vec<_> = store.listing(acc.id, "inbox", 10).unwrap().into_iter().map(|e| e.email.id).collect();
        assert_eq!(ids, ["e3", "e1"]);

        // A fresh first page replaces everything after it.
        store.save_page(acc.id, "inbox", &page(0, vec![email("e4", "t4", "4", None)])).unwrap();
        assert_eq!(store.listing(acc.id, "inbox", 10).unwrap().len(), 1);
    }

    #[test]
    fn moved_conversations_leave_every_cached_view_of_the_mailbox() {
        use crate::list_view::{ListOptions, QuickFilter};
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        let unread = ListOptions { filter: QuickFilter::Unread, grouped: true }.cache_key("inbox").unwrap();
        let other = ListOptions { filter: QuickFilter::Unread, grouped: true }.cache_key("inbox2").unwrap();
        let emails = vec![email("e2", "t2", "2", None), email("e1", "t1", "1", None)];
        for key in ["inbox", unread.as_str(), other.as_str()] {
            store.save_page(acc.id, key, &page(0, emails.clone())).unwrap();
        }
        store.remove_from_listing(acc.id, "inbox", &["t2".into()]).unwrap();
        let ids = |key: &str| -> Vec<String> {
            store.listing(acc.id, key, 10).unwrap().into_iter().map(|e| e.email.id).collect()
        };
        assert_eq!(ids("inbox"), ["e1"]);
        assert_eq!(ids(&unread), ["e1"]);
        assert_eq!(ids(&other), ["e2", "e1"], "another mailbox whose id starts the same stays");
    }

    #[test]
    fn database_lives_in_a_kastell_folder() {
        if std::env::var_os("KASTELL_DB").is_none() {
            assert!(default_path().ends_with("Kastell/kastell.db"));
        }
    }

    #[test]
    fn keeps_mcp_access_and_requests() {
        use crate::mcp::{Access, Action, Request, RequestStatus};
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        assert_eq!(store.mcp_access(acc.id).unwrap(), Access::Off, "closed by default");
        let level: String = store.conn.query_row("SELECT level FROM mcp_access", [], |row| row.get(0)).unwrap();
        assert_eq!(level, "off", "older versions have to see it as well");
        store.set_mcp_access(acc.id, Access::Draft).unwrap();
        store.save_account(&acc).unwrap();
        assert_eq!(store.mcp_access(acc.id).unwrap(), Access::Draft, "saving the account again changes nothing");

        let request =
            Request::new(acc.id, Action::Delete { thread_id: "t".into(), mailbox_id: "m".into(), subject: "s".into() });
        store.save_mcp_request(&request).unwrap();
        assert_eq!(store.pending_mcp_requests().unwrap(), vec![request.clone()]);
        assert!(store.decide_mcp_request(&request.id, RequestStatus::Approved).unwrap());
        assert!(!store.decide_mcp_request(&request.id, RequestStatus::Denied).unwrap(), "decided only once");
        assert_eq!(store.mcp_request(&request.id).unwrap().unwrap().status, RequestStatus::Approved);
        assert!(store.pending_mcp_requests().unwrap().is_empty());

        let send = Request::new(
            acc.id,
            Action::Send {
                draft_id: "d".into(),
                to: vec![],
                subject: "s".into(),
                text: Some("Private words".into()),
                attachments: vec![],
            },
        );
        store.save_mcp_request(&send).unwrap();
        assert_eq!(store.pending_mcp_requests().unwrap(), vec![send.clone()]);
        assert!(store.decide_mcp_request(&send.id, RequestStatus::Denied).unwrap());
        let kept = store.mcp_request(&send.id).unwrap().unwrap();
        assert!(matches!(kept.action, Action::Send { text: None, .. }), "the text goes once it was decided");

        store.delete_account(acc.id).unwrap();
        assert!(store.mcp_request(&request.id).unwrap().is_none(), "removed with the account");
    }

    #[test]
    fn accounts_open_to_assistants_stay_open_when_upgrading() {
        use crate::mcp::Access;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let (never_set, closed) = (account("a@example.org"), account("b@example.org"));
        {
            let store = Store::open(&path).unwrap();
            store.save_account(&never_set).unwrap();
            store.save_account(&closed).unwrap();
            // As the version before left it.
            store.conn.execute("DELETE FROM mcp_access WHERE account_id = ?1", [never_set.id.to_string()]).unwrap();
            let writes_it_down = MIGRATIONS.iter().position(|m| m.contains("SELECT id, 'read' FROM accounts")).unwrap();
            store.conn.execute_batch(UNDO_BODY_INDEXES).unwrap();
            store.conn.pragma_update(None, "user_version", i64::try_from(writes_it_down).unwrap()).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.mcp_access(never_set.id).unwrap(), Access::Read);
        assert_eq!(store.mcp_access(closed.id).unwrap(), Access::Off);
    }

    #[test]
    fn keeps_sync_states_and_deletes_emails() {
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        assert_eq!(store.sync_state(acc.id, "Email").unwrap(), None);
        store.set_sync_state(acc.id, "Email", Some("s1")).unwrap();
        store.set_sync_state(acc.id, "Email", Some("s2")).unwrap();
        assert_eq!(store.sync_state(acc.id, "Email").unwrap().as_deref(), Some("s2"));
        store.set_sync_state(acc.id, "Email", None).unwrap();
        assert_eq!(store.sync_state(acc.id, "Email").unwrap(), None);

        store
            .save_page(acc.id, "inbox", &page(0, vec![email("e1", "t1", "1", None), email("e2", "t2", "2", None)]))
            .unwrap();
        store.delete_emails(acc.id, &["e1".into()]).unwrap();
        let ids: Vec<_> = store.listing(acc.id, "inbox", 10).unwrap().into_iter().map(|e| e.email.id).collect();
        assert_eq!(ids, ["e2"]);
    }

    #[test]
    fn clearing_the_server_cache_keeps_the_account() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        for acc in [&a, &b] {
            store.save_account(acc).unwrap();
            store.replace_mailboxes(acc.id, &[mailbox("1", "Inbox", Some(MailboxRole::Inbox))]).unwrap();
            store.save_page(acc.id, "1", &page(0, vec![email("e1", "t1", "1", Some("Hallo"))])).unwrap();
            store.set_sync_state(acc.id, "Email", Some("s1")).unwrap();
            store.set_sync_state(acc.id, "x:EncryptionAtRest", Some("key")).unwrap();
        }
        store.clear_server_cache(a.id).unwrap();

        assert_eq!(store.account(a.id).unwrap().unwrap(), a);
        assert!(store.mailboxes(a.id).unwrap().is_empty());
        assert!(store.listing(a.id, "1", 10).unwrap().is_empty());
        assert_eq!(store.sync_state(a.id, "Email").unwrap(), None);
        assert_eq!(store.sync_state(a.id, "x:EncryptionAtRest").unwrap().as_deref(), Some("key"));
        // The other account keeps everything.
        assert_eq!(store.mailboxes(b.id).unwrap().len(), 1);
        assert_eq!(store.listing(b.id, "1", 10).unwrap().len(), 1);
        assert_eq!(store.sync_state(b.id, "Email").unwrap().as_deref(), Some("s1"));
    }

    #[test]
    fn keeps_bodies_when_summaries_refresh() {
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        store.save_emails(acc.id, &[email("e1", "t", "1", Some("Hallo"))], true).unwrap();
        store.save_emails(acc.id, &[email("e2", "t", "2", None)], false).unwrap();
        assert!(store.thread(acc.id, "t").unwrap().is_empty(), "e2 has no body yet");

        store.save_emails(acc.id, &[email("e2", "t", "2", Some("Antwort"))], true).unwrap();
        let mut summary = email("e1", "t", "1", None);
        summary.keywords.insert("$seen".into(), true);
        store.save_emails(acc.id, &[summary], false).unwrap();

        let thread = store.thread(acc.id, "t").unwrap();
        assert_eq!(thread.len(), 2);
        assert_eq!(thread[0].text().as_deref(), Some("Hallo"), "body kept");
        assert!(!thread[0].is_unread(), "summary fields updated");

        store.update_email(acc.id, "e2", |e| e.subject = Some("neu".into())).unwrap();
        assert_eq!(store.thread(acc.id, "t").unwrap()[1].subject.as_deref(), Some("neu"));
    }

    #[test]
    fn known_messages_are_not_written_or_indexed_again() {
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        let date = "2026-01-02T00:00:00Z";
        store.save_emails(acc.id, &[indexed("1", "t", date, "Rechnung", Some("Zahlung"))], true).unwrap();
        let writes = || store.conn.total_changes();

        let before = writes();
        let summary = indexed("1", "t", date, "Rechnung", None);
        store.save_emails(acc.id, std::slice::from_ref(&summary), false).unwrap();
        assert_eq!(writes(), before, "nothing new, nothing written");

        // Read elsewhere: one row, and the index stays as it is.
        let mut read = summary.clone();
        read.keywords.insert("$seen".into(), true);
        store.save_emails(acc.id, &[read], false).unwrap();
        assert_eq!(writes(), before + 1);
        assert!(!store.email(acc.id, "1").unwrap().unwrap().is_unread());
        assert_eq!(found(&store, "Zahlung", None), ["1"]);

        // What it is found by did change.
        store.save_emails(acc.id, &[indexed("1", "t", date, "Mahnung", None)], false).unwrap();
        assert_eq!(found(&store, "Mahnung", None), ["1"]);
        assert_eq!(found(&store, "Zahlung", None), ["1"]);
        assert!(found(&store, "Rechnung", None).is_empty());
    }

    /// A message with `text` and much HTML around it.
    fn newsletter(id: &str, received: &str, text: &str) -> Email {
        let mut email = email(id, id, received, None);
        let part = serde_json::json!({"partId": "h", "type": "text/html"});
        email.html_body = vec![serde_json::from_value(part).unwrap()];
        let html = format!("<div style=\"{}\">{text}</div>", "margin:0;".repeat(2000));
        email.body_values =
            [("h".to_owned(), serde_json::from_value(serde_json::json!({"value": html})).unwrap())].into();
        email
    }

    #[test]
    fn old_bodies_make_room_and_are_still_found() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        let (old, new) = ("2024-01-01T00:00:00Z", "2026-01-01T00:00:00Z");
        let mails = [newsletter("old", old, "Wintermantel"), newsletter("new", new, "Sommerhut")];
        store.save_emails(a.id, &mails, true).unwrap();
        store.save_emails(a.id, &[email("small", "small", old, Some("Kurzer Gruß"))], true).unwrap();
        store.save_emails(b.id, &[newsletter("other", old, "Wintermantel")], true).unwrap();
        let size = |id: &str| -> i64 {
            store.conn.query_row("SELECT octet_length(data) FROM emails WHERE id = ?1", [id], |row| row.get(0)).unwrap()
        };
        let before = size("old");
        let later = now_secs() + 60;

        assert_eq!(store.trim_bodies(a.id, "2025-01-01T00:00:00Z", now_secs() - 60, 10).unwrap(), 0, "just opened");
        assert_eq!(store.trim_bodies(a.id, "2025-01-01T00:00:00Z", later, 10).unwrap(), 1);
        assert_eq!(store.trim_bodies(a.id, "2025-01-01T00:00:00Z", later, 10).unwrap(), 0, "only once");
        assert!(size("old") * 10 < before, "{} of {before}", size("old"));
        assert!(store.thread(a.id, "old").unwrap().is_empty(), "the reader asks the server for the whole message");
        for (id, account) in [("new", &a), ("small", &a), ("other", &b)] {
            assert_eq!(store.thread(account.id, id).unwrap().len(), 1, "{id} stays");
        }
        assert_eq!(found(&store, "Wintermantel", Some(&[a.id])), ["old"]);
        assert!(store.emails_without_body(a.id, "2020", 10).unwrap().is_empty(), "nobody fetches it again for that");

        // Also after a sync wrote it again, with another subject.
        let mut summary = email("old", "old", old, None);
        summary.subject = Some("Neuer Betreff".into());
        store.save_emails(a.id, &[summary], false).unwrap();
        assert_eq!(found(&store, "Wintermantel", Some(&[a.id])), ["old"]);
        assert!(store.thread(a.id, "old").unwrap().is_empty());

        // Opened again, it is whole again.
        store.save_emails(a.id, &mails[..1], true).unwrap();
        assert_eq!(store.thread(a.id, "old").unwrap(), mails[..1]);
        assert_eq!(found(&store, "Wintermantel", Some(&[a.id])), ["old"]);
    }

    /// Without the indexes these go through every message of the account.
    #[test]
    fn rare_messages_are_found_through_an_index() {
        let store = Store::open_in_memory().unwrap();
        let plan = |sql: &str| -> String {
            let mut statement = store.conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            for n in 1..=statement.parameter_count() {
                statement.raw_bind_parameter(n, 1).unwrap();
            }
            let mut rows = statement.raw_query();
            let mut plan = String::new();
            while let Some(row) = rows.next().unwrap() {
                plan += &(row.get::<_, String>(3).unwrap() + "; ");
            }
            plan
        };
        for (sql, index) in
            [(PINNED, "emails_pinned"), (WITHOUT_BODY, "emails_without_body"), (LARGE_BODIES, "emails_with_large_body")]
        {
            let plan = plan(sql);
            assert!(plan.contains(index), "{index}: {plan}");
            assert!(!plan.contains("TEMP B-TREE") || sql == PINNED, "{index} is in order: {plan}");
        }
    }

    #[test]
    fn indexed_texts_are_searchable_but_not_shown_from_the_cache() {
        let store = Store::open_in_memory().unwrap();
        let acc = account("a@example.org");
        store.save_account(&acc).unwrap();
        store.save_emails(acc.id, &[email("e1", "t", "2026-01-02T00:00:00Z", None)], false).unwrap();
        assert_eq!(store.emails_without_body(acc.id, "2026-01-01T00:00:00Z", 10).unwrap(), ["e1"]);

        store.save_indexed_emails(acc.id, &[email("e1", "t", "2026-01-02T00:00:00Z", Some("Rechnung"))]).unwrap();
        assert!(store.emails_without_body(acc.id, "2026-01-01T00:00:00Z", 10).unwrap().is_empty(), "fetched once");
        assert!(store.thread(acc.id, "t").unwrap().is_empty(), "perhaps without its attachments");
        let query = crate::search::Query::parse("rechnung");
        assert_eq!(store.search_emails(&query, None, 10).unwrap().len(), 1);

        // A list refresh keeps the text, and so does a changed flag.
        store.save_emails(acc.id, &[email("e1", "t", "2026-01-02T00:00:00Z", None)], false).unwrap();
        store.update_email(acc.id, "e1", |e| e.subject = Some("neu".into())).unwrap();
        assert!(store.emails_without_body(acc.id, "2026-01-01T00:00:00Z", 10).unwrap().is_empty());
        assert!(store.thread(acc.id, "t").unwrap().is_empty());
        assert_eq!(store.search_emails(&query, None, 10).unwrap().len(), 1);

        // Opened, it comes whole.
        store.save_emails(acc.id, &[email("e1", "t", "2026-01-02T00:00:00Z", Some("Rechnung"))], true).unwrap();
        assert_eq!(store.thread(acc.id, "t").unwrap().len(), 1);
    }

    fn contact(id: &str, given: &str, surname: &str) -> Contact {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": {"components": [{"kind": "given", "value": given}, {"kind": "surname", "value": surname}]}
        }))
        .unwrap()
    }

    #[test]
    fn caches_contacts_sorted_by_surname() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        let book: AddressBook = serde_json::from_value(serde_json::json!({"id": "b1", "name": "Privat"})).unwrap();
        store.replace_address_books(a.id, "", std::slice::from_ref(&book)).unwrap();
        assert_eq!(store.address_books(a.id).unwrap(), [book]);

        store.replace_contacts(a.id, "", &[contact("1", "Zoe", "Adler"), contact("2", "Anna", "Zander")]).unwrap();
        store.save_contacts(b.id, &[contact("1", "Bob", "Meier")]).unwrap();
        let names = |list: Vec<Contact>| list.iter().map(Contact::display_name).collect::<Vec<_>>();
        assert_eq!(names(store.contacts(a.id).unwrap()), ["Zoe Adler", "Anna Zander"]);
        assert_eq!(names(store.all_contacts().unwrap()), ["Zoe Adler", "Bob Meier", "Anna Zander"]);

        // Updates replace the card, deletes remove it, replacing starts over.
        store.save_contacts(a.id, &[contact("2", "Anna", "Bauer")]).unwrap();
        assert_eq!(names(store.contacts(a.id).unwrap()), ["Zoe Adler", "Anna Bauer"]);
        store.delete_contacts(a.id, "", &["1".into()]).unwrap();
        assert_eq!(names(store.contacts(a.id).unwrap()), ["Anna Bauer"]);
        store.replace_contacts(a.id, "", &[contact("3", "Carl", "Clausen")]).unwrap();
        assert_eq!(names(store.contacts(a.id).unwrap()), ["Carl Clausen"]);

        store.delete_account(a.id).unwrap();
        assert!(store.contacts(a.id).unwrap().is_empty());
        assert!(store.address_books(a.id).unwrap().is_empty());
        assert_eq!(names(store.all_contacts().unwrap()), ["Bob Meier"]);
    }

    #[test]
    fn caches_calendars_and_events() {
        let store = Store::open_in_memory().unwrap();
        let a = account("a@example.org");
        store.save_account(&a).unwrap();
        let calendar: Calendar = serde_json::from_value(serde_json::json!({"id": "c1", "name": "Privat"})).unwrap();
        store.replace_calendars(a.id, "", std::slice::from_ref(&calendar)).unwrap();
        assert_eq!(store.calendars(a.id).unwrap(), std::slice::from_ref(&calendar));
        let event = |id: &str, title: &str| -> Event {
            serde_json::from_value(serde_json::json!({"id": id, "title": title})).unwrap()
        };
        store.replace_events(a.id, "", &[event("1", "A"), event("2", "B")]).unwrap();
        store.save_events(a.id, &[event("2", "B2")]).unwrap();
        store.delete_events(a.id, "", &["1".into()]).unwrap();
        let titles: Vec<String> = store.events(a.id).unwrap().iter().map(Event::title).collect();
        assert_eq!(titles, ["B2"]);

        // Another user's shared calendar and event may reuse the same ids.
        let shared = Calendar { owner: "u2".into(), owner_name: "bea@example.org".into(), ..calendar.clone() };
        store.replace_calendars(a.id, "u2", std::slice::from_ref(&shared)).unwrap();
        let theirs = Event { owner: "u2".into(), ..event("2", "Bea") };
        store.save_events(a.id, std::slice::from_ref(&theirs)).unwrap();
        assert_eq!(store.calendars(a.id).unwrap(), [calendar.clone(), shared]);
        let titles: Vec<String> = store.events(a.id).unwrap().iter().map(Event::title).collect();
        assert_eq!(titles, ["B2", "Bea"]);
        assert_eq!(store.events(a.id).unwrap()[1].owner, "u2");
        // Unshared: their data goes, the user's own stays.
        store.keep_calendar_owners(a.id, &[]).unwrap();
        assert_eq!(store.calendars(a.id).unwrap(), [calendar]);
        let titles: Vec<String> = store.events(a.id).unwrap().iter().map(Event::title).collect();
        assert_eq!(titles, ["B2"]);
        store.delete_account(a.id).unwrap();
        assert!(store.events(a.id).unwrap().is_empty());
        assert!(store.calendars(a.id).unwrap().is_empty());
    }

    fn indexed(id: &str, thread: &str, received: &str, subject: &str, body: Option<&str>) -> Email {
        let mut email = email(id, thread, received, body);
        email.subject = Some(subject.into());
        email.preview = "Vorschau".into();
        email.from =
            Some(vec![crate::model::Address { name: Some("Jürgen Groß".into()), email: "j@example.org".into() }]);
        email
    }

    fn found(store: &Store, text: &str, accounts: Option<&[AccountId]>) -> Vec<String> {
        let query = crate::search::Query::parse(text);
        store.search_emails(&query, accounts, 50).unwrap().into_iter().map(|h| h.email.id).collect()
    }

    #[test]
    fn searches_the_cache_of_all_accounts() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        store
            .save_emails(
                a.id,
                &[
                    indexed("1", "t1", "2026-01-01T00:00:00Z", "Ihre Rechnungsadresse", None),
                    indexed("2", "t2", "2026-02-01T00:00:00Z", "Grüße", Some("Die Straße ist gesperrt")),
                ],
                false,
            )
            .unwrap();
        store.save_emails(b.id, &[indexed("3", "t3", "2026-03-01T00:00:00Z", "Müller & Co", None)], false).unwrap();

        // Parts of compound words, umlauts with and without dots, ß as ss.
        assert_eq!(found(&store, "adresse", None), ["1"]);
        assert_eq!(found(&store, "muller", None), ["3"]);
        assert_eq!(found(&store, "Mueller", None), ["3"]);
        assert_eq!(found(&store, "MÜLLER", None), ["3"]);
        assert_eq!(found(&store, "strasse", None), ["2"]);
        assert_eq!(found(&store, "Straße gesperrt", None), ["2"]);
        // Every word must match; the newest comes first.
        assert_eq!(found(&store, "von:jürgen", None), ["3", "2", "1"]);
        assert_eq!(found(&store, "von:gross Grüße", None), ["2"]);
        assert!(found(&store, "betreff:jürgen", None).is_empty());
        // Short words without trigrams, and narrowing to accounts.
        assert_eq!(found(&store, "Co", None), ["3"]);
        assert_eq!(found(&store, "von:jürgen", Some(&[a.id])), ["2", "1"]);
        assert!(found(&store, "von:jürgen", Some(&[])).is_empty());

        // Bodies fetched later are indexed; deleted mail leaves the index.
        store
            .save_emails(
                a.id,
                &[indexed("1", "t1", "2026-01-01T00:00:00Z", "Ihre Rechnungsadresse", Some("Kontonummer"))],
                true,
            )
            .unwrap();
        assert_eq!(found(&store, "kontonummer", None), ["1"]);
        store.delete_emails(a.id, &["1".into()]).unwrap();
        assert!(found(&store, "kontonummer", None).is_empty());
        store.delete_account(b.id).unwrap();
        assert!(found(&store, "muller", None).is_empty());
        assert_eq!(store.emails_without_body(a.id, "2026-01-01T00:00:00Z", 10).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn indexes_existing_mail_when_upgrading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let a = account("a@example.org");
        {
            let store = Store::open(&path).unwrap();
            store.save_account(&a).unwrap();
            store
                .save_emails(a.id, &[indexed("1", "t1", "2026-01-01T00:00:00Z", "Steuererklärung", None)], false)
                .unwrap();
            // Back to the version before the index, as an older Kastell left it.
            store
                .conn
                .execute_batch(
                    "DROP TRIGGER emails_search_delete; DROP TABLE email_search; DROP TABLE local_identities;
                     DROP TABLE files; DROP TABLE openpgp_key_addresses; DROP TABLE outbox; DROP TABLE local_draft_files; DROP TABLE local_drafts;",
                )
                .unwrap();
            store.conn.execute_batch(UNDO_BODY_INDEXES).unwrap();
            store.conn.pragma_update(None, "user_version", 10).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(found(&store, "erklärung", None), ["1"]);
    }

    #[test]
    fn links_known_keys_to_addresses_when_upgrading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        {
            let store = Store::open(&path).unwrap();
            let key = |fingerprint: &str, source: &str, emails: &[&str]| StoredCertificate {
                fingerprint: fingerprint.into(),
                armored: String::new(),
                emails: emails.iter().map(|e| (*e).to_owned()).collect(),
                source: source.into(),
            };
            store.save_certificate(&key("A", "import", &["a@example.org", "b@example.org"])).unwrap();
            store.save_certificate(&key("B", "autocrypt", &["b@example.org"])).unwrap();
            store.save_certificate(&key("C", "autocrypt", &["b@example.org", "c@example.org"])).unwrap();
            for (fingerprint, source) in [("S", "import"), ("T", "message")] {
                let (fingerprint, source) = (fingerprint.to_owned(), source.to_owned());
                let certificate =
                    StoredSmimeCertificate { fingerprint, pem: String::new(), emails: vec![], source, trusted: false };
                store.save_smime_certificate(&certificate).unwrap();
            }
            store.conn.execute_batch("DROP TABLE openpgp_key_addresses; DROP TABLE outbox; DROP TABLE local_draft_files; DROP TABLE local_drafts;").unwrap();
            store.conn.execute_batch(UNDO_BODY_INDEXES).unwrap();
            store.conn.pragma_update(None, "user_version", 13).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let known = |email: &str| -> Vec<(String, String)> {
            store.key_addresses(email).unwrap().into_iter().map(|a| (a.fingerprint, a.source)).collect()
        };
        assert_eq!(known("A@example.org"), [("A".into(), "import".into())]);
        assert_eq!(known("b@example.org"), [("A".into(), "import".into()), ("B".into(), "autocrypt".into())]);
        assert!(known("c@example.org").is_empty(), "it only says so itself");
        assert_eq!(store.certificates().unwrap().len(), 3);
        let smime: Vec<_> = store.smime_certificates().unwrap().into_iter().map(|c| c.fingerprint).collect();
        assert_eq!(smime, ["S"]);
        store.take_openpgp("A").unwrap();
        assert!(store.key_addresses("a@example.org").unwrap().is_empty());
    }

    #[test]
    fn caches_files_per_account() {
        use crate::model::{FileKind, FileNode};
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        let node = |id: &str, name: &str| FileNode {
            id: id.into(),
            kind: FileKind::File,
            name: name.into(),
            ..FileNode::default()
        };
        store.replace_files(a.id, &[node("1", "a.txt"), node("2", "b.txt")]).unwrap();
        store.replace_files(b.id, &[node("1", "other.txt")]).unwrap();
        store.update_files(a.id, &[node("2", "B.txt"), node("3", "c.txt")], &["1".into()]).unwrap();
        let mut names: Vec<_> = store.files(a.id).unwrap().into_iter().map(|f| f.name).collect();
        names.sort();
        assert_eq!(names, ["B.txt", "c.txt"]);
        assert_eq!(store.files(b.id).unwrap().len(), 1);
    }

    #[test]
    fn keeps_local_identities_per_account() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        let identity = |id: &str, email: &str| -> crate::model::Identity {
            serde_json::from_value(serde_json::json!({"id": id, "email": email})).unwrap()
        };
        store.save_local_identity(a.id, &identity("1", "a@example.org")).unwrap();
        store.save_local_identity(a.id, &identity("2", "alias@example.org")).unwrap();
        store.save_local_identity(b.id, &identity("1", "b@example.org")).unwrap();
        let mut renamed = identity("1", "a@example.org");
        renamed.name = "Ada".into();
        store.save_local_identity(a.id, &renamed).unwrap();
        let ids: Vec<_> = store.local_identities(a.id).unwrap().into_iter().map(|i| (i.id, i.name)).collect();
        assert_eq!(ids, [("1".into(), "Ada".into()), ("2".into(), String::new())], "updates keep the order");
        store.delete_local_identity(a.id, "2").unwrap();
        assert_eq!(store.local_identities(a.id).unwrap().len(), 1);
        store.delete_account(b.id).unwrap();
        assert!(store.local_identities(b.id).unwrap().is_empty());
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
