//! Local SQLite database: configured accounts and the caches of mail,
//! contacts and calendars.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::Result;
use crate::account::{Account, AccountId};
use crate::mcp::{Access, Request, RequestStatus};
use crate::model::{AddressBook, Calendar, Contact, Email, EmailPage, Event, Mailbox, sort_for_display};

mod drafts;
mod migrate;
mod outbox;

pub use drafts::LocalDraft;
pub use outbox::{OutboxEntry, SendProblem, Undelivered};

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
];

/// The schema version that added the search index; older databases are
/// indexed once when they reach it.
const SEARCH_INDEX_VERSION: usize = 11;

pub struct Store {
    conn: Connection,
    /// The database file, so that [`Store::reader`] can open a second
    /// connection to it. `None` in memory.
    path: Option<std::path::PathBuf>,
}

/// What `emails.has_body` says: only the summary is cached …
const BODY_NONE: i64 = 0;
/// … the whole message, as the reader shows it …
const BODY_WHOLE: i64 = 1;
/// … or its text for the search index, perhaps without all its parts.
const BODY_TEXT: i64 = 2;

/// Where Kastell keeps its database. The desktop app and the MCP server
/// use the same file.
pub fn default_path() -> std::path::PathBuf {
    std::env::var_os("KASTELL_DB")
        .map(Into::into)
        .unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Kastell").join("kastell.db"))
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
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
        Ok(Some(Self { conn, path: None }))
    }

    fn init(conn: Connection, path: Option<std::path::PathBuf>) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate::prepare(&conn, path.as_deref())?;
        // The desktop app and the MCP server share the database file.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self { conn, path })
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
        let tx = self.write()?;
        Self::put_account(&tx, account)?;
        tx.commit()?;
        Ok(())
    }

    /// Saves a changed account, but leaves it the name it has now: whoever
    /// changed it may have read it before the user renamed it. Returns the
    /// account as saved.
    pub fn save_account_keeping_name(&self, account: &Account) -> Result<Account> {
        let tx = self.write()?;
        let mut account = account.clone();
        if let Some(current) = self.account(account.id)? {
            account.display_name = current.display_name;
        }
        Self::put_account(&tx, &account)?;
        tx.commit()?;
        Ok(account)
    }

    /// Renames an account and changes nothing else about it (see
    /// [`Account::set_name`]). Returns the account as saved, or `None` if
    /// it is gone.
    pub fn rename_account(&self, id: AccountId, name: &str) -> Result<Option<Account>> {
        let tx = self.write()?;
        let Some(mut account) = self.account(id)? else { return Ok(None) };
        account.set_name(name);
        Self::put_account(&tx, &account)?;
        tx.commit()?;
        Ok(Some(account))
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
    /// about it and can try again.
    pub fn delete_account(&self, id: AccountId) -> Result<()> {
        if let Some(path) = &self.path {
            migrate::remove_backups(path, |_| true)?;
        }
        self.conn.execute("DELETE FROM accounts WHERE id = ?1", [id.to_string()])?;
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
        for table in
            ["emails", "mailbox_listing", "mailboxes", "events", "calendars", "contacts", "address_books", "files"]
        {
            tx.execute(&format!("DELETE FROM {table} WHERE account_id = ?1"), [&id])?;
        }
        tx.execute("DELETE FROM sync_state WHERE account_id = ?1 AND data_type NOT LIKE 'x:%'", [&id])?;
        // The ids of their copies in drafts count no longer.
        tx.execute(
            "UPDATE outbox SET state = 'failed', raw = NULL WHERE account_id = ?1 AND state = 'waiting'",
            [&id],
        )?;
        tx.execute("UPDATE local_drafts SET draft = json_set(draft, '$.saved_as', NULL) WHERE account_id = ?1", [&id])?;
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
        for email in emails {
            let mut email = email.clone();
            let mut level = level;
            if level == BODY_NONE {
                let cached: Option<(String, i64)> = tx
                    .query_row(
                        "SELECT data, has_body FROM emails WHERE account_id = ?1 AND id = ?2 AND has_body <> 0",
                        params![account.to_string(), email.id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()?;
                if let Some((cached, cached_level)) = cached {
                    level = cached_level;
                    let cached: Email = serde_json::from_str(&cached)?;
                    email.bcc = cached.bcc;
                    email.text_body = cached.text_body;
                    email.html_body = cached.html_body;
                    email.attachments = cached.attachments;
                    email.body_values = cached.body_values;
                }
            }
            let has_body = if level == BODY_NONE && !email.body_values.is_empty() { BODY_WHOLE } else { level };
            let rowid: i64 = tx.query_row(
                "INSERT INTO emails (account_id, id, thread_id, received_at, has_body, data)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(account_id, id) DO UPDATE SET thread_id = excluded.thread_id,
                     received_at = excluded.received_at, has_body = excluded.has_body, data = excluded.data
                 RETURNING rowid",
                params![
                    account.to_string(),
                    email.id,
                    email.thread_id,
                    email.received_at,
                    has_body,
                    serde_json::to_string(&email)?
                ],
                |row| row.get(0),
            )?;
            index_email(&tx, rowid, &email)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Stores one page of a mailbox listing. A page at position 0 replaces
    /// the whole cached listing; later pages replace their range.
    pub fn save_page(&self, account: AccountId, mailbox_id: &str, page: &EmailPage) -> Result<()> {
        self.save_emails(account, &page.emails, false)?;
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
            "SELECT e.data, l.thread_size FROM mailbox_listing l
             JOIN emails e ON e.account_id = l.account_id AND e.id = l.email_id
             WHERE l.account_id = ?1 AND l.mailbox_id = ?2 ORDER BY l.position LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(params![account.to_string(), mailbox_id, i64::try_from(limit).unwrap_or(i64::MAX)], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })?;
        let mut entries = Vec::new();
        for row in rows {
            let (data, size) = row?;
            entries.push(ListingEntry {
                email: serde_json::from_str(&data)?,
                thread_size: usize::try_from(size).unwrap_or(1),
            });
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
        let mut stmt =
            self.conn.prepare("SELECT data FROM mcp_requests WHERE status = 'pending' ORDER BY created_at")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        Ok(list)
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
    /// view, after they were moved away or deleted.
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
        tx.commit()?;
        Ok(())
    }

    /// The cached emails of a conversation with bodies, oldest first. Empty
    /// if any message of it has not been opened yet.
    pub fn thread(&self, account: AccountId, thread_id: &str) -> Result<Vec<Email>> {
        let mut stmt = self.conn.prepare(
            "SELECT data, has_body FROM emails WHERE account_id = ?1 AND thread_id = ?2 ORDER BY received_at, id",
        )?;
        let rows =
            stmt.query_map(params![account.to_string(), thread_id], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
        let mut emails = Vec::new();
        for row in rows {
            let (data, has_body): (String, i64) = row?;
            if has_body != BODY_WHOLE {
                return Ok(Vec::new());
            }
            emails.push(serde_json::from_str(&data)?);
        }
        Ok(emails)
    }

    /// The cached pinned messages of a mailbox, newest first, each with
    /// how many messages of its conversation are cached.
    pub fn pinned(&self, account: AccountId, mailbox_id: &str) -> Result<Vec<ListingEntry>> {
        let mut stmt = self.conn.prepare(
            "SELECT e.data, (SELECT COUNT(*) FROM emails t WHERE t.account_id = e.account_id AND t.thread_id = e.thread_id)
             FROM emails e WHERE e.account_id = ?1 AND json_extract(e.data, '$.keywords.\"$pinned\"') = 1
             ORDER BY e.received_at DESC, e.id DESC",
        )?;
        let rows =
            stmt.query_map(params![account.to_string()], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        let mut entries = Vec::new();
        for row in rows {
            let (data, size) = row?;
            let email: Email = serde_json::from_str(&data)?;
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

    /// A cached email, with or without its body.
    pub fn email(&self, account: AccountId, email_id: &str) -> Result<Option<Email>> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM emails WHERE account_id = ?1 AND id = ?2",
                params![account.to_string(), email_id],
                |row| row.get(0),
            )
            .optional()?;
        data.map(|data| Ok(serde_json::from_str(&data)?)).transpose()
    }

    /// Updates a cached email in place, for example after marking it read.
    pub fn update_email(&self, account: AccountId, email_id: &str, update: impl FnOnce(&mut Email)) -> Result<()> {
        let data: Option<(String, i64)> = self
            .conn
            .query_row(
                "SELECT data, has_body FROM emails WHERE account_id = ?1 AND id = ?2",
                params![account.to_string(), email_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((data, has_body)) = data {
            let mut email: Email = serde_json::from_str(&data)?;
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
        use rusqlite::types::Value;
        if query.is_empty() {
            return Ok(Vec::new());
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
            if accounts.is_empty() {
                return Ok(Vec::new());
            }
            let mut list = Vec::new();
            for account in accounts {
                values.push(Value::Text(account.to_string()));
                list.push(format!("?{}", values.len()));
            }
            conditions.push(format!("e.account_id IN ({})", list.join(", ")));
        }
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
        let sql = format!(
            "SELECT e.account_id, e.data FROM email_search s JOIN emails e ON e.rowid = s.rowid
             WHERE {} ORDER BY e.received_at DESC, e.rowid DESC LIMIT ?{}",
            conditions.join(" AND "),
            values.len()
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values), |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut hits = Vec::new();
        for row in rows {
            let (account, data) = row?;
            let Ok(uuid) = account.parse() else { continue };
            hits.push(SearchHit { account: AccountId(uuid), email: serde_json::from_str(&data)? });
        }
        Ok(hits)
    }

    /// Ids of cached emails received at or after `since` (RFC 3339) that
    /// have no body yet, newest first: the ones the background indexer fetches.
    pub fn emails_without_body(&self, account: AccountId, since: &str, limit: usize) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM emails WHERE account_id = ?1 AND has_body = 0 AND received_at >= ?2
             ORDER BY received_at DESC LIMIT ?3",
        )?;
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
        let mut stmt = self.conn.prepare("SELECT data FROM files WHERE account_id = ?1")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut files = Vec::new();
        for data in rows {
            files.push(serde_json::from_str(&data?)?);
        }
        Ok(files)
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
        let mut stmt = self
            .conn
            .prepare("SELECT data FROM address_books WHERE account_id = ?1 ORDER BY owner != '', owner, rowid")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        Ok(list)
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
        let mut stmt = self.conn.prepare("SELECT data FROM contacts WHERE account_id = ?1 ORDER BY sort_key, id")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        Ok(list)
    }

    /// Cached contacts of every account.
    pub fn all_contacts(&self) -> Result<Vec<Contact>> {
        let mut stmt = self.conn.prepare("SELECT data FROM contacts ORDER BY sort_key, id")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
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
        let mut stmt =
            self.conn.prepare("SELECT data FROM calendars WHERE account_id = ?1 ORDER BY owner != '', owner, rowid")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        Ok(list)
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
        let mut stmt = self.conn.prepare("SELECT data FROM events WHERE account_id = ?1 ORDER BY id")?;
        let rows = stmt.query_map([account.to_string()], |row| row.get::<_, String>(0))?;
        let mut list = Vec::new();
        for data in rows {
            list.push(serde_json::from_str(&data?)?);
        }
        Ok(list)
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
        let map = |row: &rusqlite::Row<'_>| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get(3)?))
        };
        let rows = if condition.is_empty() { stmt.query_map([], map)? } else { stmt.query_map([param], map)? };
        let mut certificates = Vec::new();
        for row in rows {
            let (fingerprint, armored, emails, source) = row?;
            certificates.push(StoredCertificate {
                fingerprint,
                armored,
                emails: serde_json::from_str(&emails)?,
                source,
            });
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

    pub fn delete_certificate(&self, fingerprint: &str) -> Result<()> {
        self.conn.execute("DELETE FROM openpgp_certificates WHERE fingerprint = ?1", [fingerprint])?;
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
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?, row.get(3)?, row.get(4)?))
        })?;
        let mut certificates = Vec::new();
        for row in rows {
            let (fingerprint, pem, emails, source, trusted) = row?;
            certificates.push(StoredSmimeCertificate {
                fingerprint,
                pem,
                emails: serde_json::from_str(&emails)?,
                source,
                trusted,
            });
        }
        Ok(certificates)
    }

    pub fn delete_smime_certificate(&self, fingerprint: &str) -> Result<()> {
        self.conn.execute("DELETE FROM smime_certificates WHERE fingerprint = ?1", [fingerprint])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        changed.sync.poll_minutes = 5;
        let saved = store.save_account_keeping_name(&changed).unwrap();
        assert_eq!((saved.display_name.as_str(), saved.sync.poll_minutes), ("Arbeit", 5));
        assert_eq!(store.account(old.id).unwrap(), Some(saved));

        let renamed = store.rename_account(old.id, " ").unwrap().unwrap();
        assert_eq!((renamed.display_name.as_str(), renamed.sync.poll_minutes), ("martin@example.org", 5));
        assert_eq!(store.accounts().unwrap(), vec![renamed]);

        store.delete_account(old.id).unwrap();
        assert_eq!(store.rename_account(old.id, "Arbeit").unwrap(), None, "a removed account stays removed");
        assert!(store.accounts().unwrap().is_empty());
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
        store.delete_certificate("A").unwrap();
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
