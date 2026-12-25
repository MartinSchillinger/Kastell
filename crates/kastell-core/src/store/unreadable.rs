//! Entries of the database this Kastell cannot read, for example because a
//! newer version wrote them. One of them must not hide all the others: it is
//! left out, and the user hears about it.
//!
//! What the server has too is fetched again (see
//! [`Kastell::refetch_unreadable`](crate::service::Kastell::refetch_unreadable)).
//! What only this device has stays in the database as it is.

use std::collections::BTreeSet;
use std::sync::Mutex;

use rusqlite::{Params, params};
use serde::de::DeserializeOwned;
use tokio::sync::watch;

use super::Store;
use crate::Result;
use crate::account::AccountId;

/// What an unreadable entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DataKind {
    Accounts,
    Drafts,
    /// Requests of AI assistants that wait for an answer.
    Requests,
    Certificates,
    /// When snoozed messages come back.
    Snoozed,
    Folders,
    Messages,
    Contacts,
    Calendars,
    Files,
}

impl DataKind {
    /// Whether the server has it too, so that it can be fetched again.
    pub fn is_on_server(self) -> bool {
        match self {
            Self::Accounts | Self::Drafts | Self::Requests | Self::Certificates | Self::Snoozed => false,
            Self::Folders | Self::Messages | Self::Contacts | Self::Calendars | Self::Files => true,
        }
    }
}

/// The caches of what the server has. A row is found by account and id.
const CACHES: &[(&str, DataKind)] = &[
    ("mailboxes", DataKind::Folders),
    ("emails", DataKind::Messages),
    ("contacts", DataKind::Contacts),
    ("address_books", DataKind::Contacts),
    ("calendars", DataKind::Calendars),
    ("events", DataKind::Calendars),
    ("files", DataKind::Files),
];

/// A row of one of the [`CACHES`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CacheRow {
    table: &'static str,
    account: String,
    id: String,
}

/// What was found so far. A second connection to the same database shares it.
#[derive(Debug)]
pub(crate) struct Unreadable {
    /// The kinds found since Kastell started.
    kinds: watch::Sender<BTreeSet<DataKind>>,
    rows: Mutex<Rows>,
    /// Counts the rows to fetch again, to wake who waits for them.
    waiting: watch::Sender<usize>,
}

#[derive(Debug, Default)]
struct Rows {
    /// To be fetched again.
    waiting: BTreeSet<CacheRow>,
    /// Every row found. One that stays unreadable is fetched only once.
    known: BTreeSet<CacheRow>,
}

impl Default for Unreadable {
    fn default() -> Self {
        Self { kinds: watch::Sender::new(BTreeSet::new()), rows: Mutex::default(), waiting: watch::Sender::new(0) }
    }
}

impl Unreadable {
    fn note(&self, kind: DataKind, error: &str) {
        // Some of these are read every few seconds: once in the log is enough.
        if self.kinds.send_if_modified(|kinds| kinds.insert(kind)) {
            tracing::warn!(?kind, error, "an entry of the database cannot be read");
        }
    }

    fn note_cached(&self, row: CacheRow, kind: DataKind, error: &str) {
        let mut rows = self.rows.lock().expect("unreadable rows");
        if rows.known.insert(row.clone()) {
            self.note(kind, error);
            rows.waiting.insert(row);
            self.waiting.send_modify(|count| *count += 1);
        }
    }

    pub(crate) fn kinds(&self) -> watch::Receiver<BTreeSet<DataKind>> {
        self.kinds.subscribe()
    }

    /// The rows of an account that were not fetched again yet. Each is
    /// returned once.
    pub(crate) fn take(&self, account: AccountId) -> Vec<CacheRow> {
        let account = account.to_string();
        self.rows.lock().expect("unreadable rows").waiting.extract_if(.., |row| row.account == account).collect()
    }

    /// Waits until there is something for [`Self::take`].
    pub(crate) async fn found(&self, account: AccountId) {
        let account = account.to_string();
        let mut waiting = self.waiting.subscribe();
        while !self.rows.lock().expect("unreadable rows").waiting.iter().any(|row| row.account == account) {
            if waiting.changed().await.is_err() {
                return;
            }
        }
    }
}

impl Store {
    /// The rows of an account in one of the [`CACHES`]; `sql` selects `id`
    /// and `data` and takes the account. Unreadable ones are left out.
    pub(super) fn cached_rows<T: DeserializeOwned>(
        &self,
        table: &'static str,
        account: AccountId,
        sql: &str,
    ) -> Result<Vec<T>> {
        let account = account.to_string();
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map([&account], id_and_data)?;
        let mut list = Vec::new();
        for row in rows {
            let (id, data) = row?;
            list.extend(self.cached(table, &account, &id, data));
        }
        Ok(list)
    }

    /// Reads one row of one of the [`CACHES`]; `None` if that is not possible.
    pub(super) fn cached<T: DeserializeOwned>(
        &self,
        table: &'static str,
        account: &str,
        id: &str,
        data: Data,
    ) -> Option<T> {
        parse(data)
            .inspect_err(|error| {
                let kind = CACHES.iter().find(|(name, _)| *name == table).expect("a cache").1;
                let row = CacheRow { table, account: account.to_owned(), id: id.to_owned() };
                self.unreadable.note_cached(row, kind, error);
            })
            .ok()
    }

    /// The rows of a table that only this device has; `sql` selects `id`
    /// and `data`. Unreadable ones are left out.
    pub(super) fn local_rows<T: DeserializeOwned>(
        &self,
        kind: DataKind,
        sql: &str,
        params: impl Params,
    ) -> Result<Vec<T>> {
        let mut statement = self.conn.prepare(sql)?;
        let rows = statement.query_map(params, id_and_data)?;
        let mut list = Vec::new();
        for row in rows {
            list.extend(self.local(kind, row?.1));
        }
        Ok(list)
    }

    /// Reads one value that only this device has; `None` if that is not
    /// possible.
    pub(super) fn local<T: DeserializeOwned>(&self, kind: DataKind, data: Data) -> Option<T> {
        parse(data).inspect_err(|error| self.unreadable.note(kind, error)).ok()
    }

    /// Forgets cached rows, so that the next sync fetches them again. That
    /// takes a whole new start for calendars, contacts and files, since
    /// their syncs only ask for what changed.
    pub(crate) fn forget_cached(&self, account: AccountId, rows: &[CacheRow]) -> Result<()> {
        let tx = self.write()?;
        for row in rows {
            tx.execute(
                &format!("DELETE FROM {} WHERE account_id = ?1 AND id = ?2", row.table),
                params![row.account, row.id],
            )?;
        }
        if rows.iter().any(|row| !matches!(row.table, "mailboxes" | "emails")) {
            tx.execute(
                "DELETE FROM sync_state WHERE account_id = ?1 AND data_type NOT LIKE 'x:%' AND data_type <> 'Email'",
                [account.to_string()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

/// The JSON of a row, or why it is not even text.
pub(super) type Data = std::result::Result<String, String>;

fn parse<T: DeserializeOwned>(data: Data) -> std::result::Result<T, String> {
    serde_json::from_str(&data?).map_err(|error| error.to_string())
}

/// The JSON in a column.
pub(super) fn data(row: &rusqlite::Row<'_>, column: usize) -> Data {
    row.get(column).map_err(|error| error.to_string())
}

fn id_and_data(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Data)> {
    Ok((row.get(0)?, data(row, 1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Account, AuthMethod, EmailAddress};
    use crate::compose::Draft;
    use crate::model::{Contact, Email, EmailPage, Mailbox};
    use serde_json::json;

    fn account(email: &str) -> Account {
        Account::jmap(
            EmailAddress::parse(email).unwrap(),
            "https://mail.example.org/jmap".parse().unwrap(),
            AuthMethod::Password { username: email.into() },
        )
    }

    fn email(id: &str) -> Email {
        serde_json::from_value(json!({
            "id": id, "threadId": format!("t-{id}"), "mailboxIds": {"in": true},
            "keywords": {"$pinned": true}, "receivedAt": "2026-12-23T10:00:00Z", "subject": format!("Rechnung {id}"),
        }))
        .unwrap()
    }

    fn contact(id: &str) -> Contact {
        serde_json::from_value(json!({"id": id, "addressBookIds": {"b": true}, "name": {"full": id}})).unwrap()
    }

    fn kinds(store: &Store) -> Vec<DataKind> {
        store.unreadable.kinds().borrow().iter().copied().collect()
    }

    /// `x'ff'` is not even text.
    fn break_row(store: &Store, table: &str, id: &str, value: &str) {
        let changed = store.conn.execute(&format!("UPDATE {table} SET data = {value} WHERE id = ?1"), [id]).unwrap();
        assert_eq!(changed, 1, "{table}");
    }

    #[test]
    fn one_broken_entry_does_not_hide_the_others() {
        for value in ["'{\"future\": true}'", "''", "x'ff'"] {
            let store = Store::open_in_memory().unwrap();
            let a = account("a@example.org");
            store.save_account(&a).unwrap();
            let folder = |id: &str| -> Mailbox { serde_json::from_value(json!({"id": id, "name": id})).unwrap() };
            store.replace_mailboxes(a.id, &[folder("in"), folder("out")]).unwrap();
            store.save_contacts(a.id, &[contact("c1"), contact("c2")]).unwrap();
            let emails = [email("e1"), email("e2")];
            let page = EmailPage {
                emails: emails.to_vec(),
                thread_sizes: Default::default(),
                position: 0,
                total: None,
                query_state: String::new(),
            };
            store.save_page(a.id, "in", &page).unwrap();
            assert!(kinds(&store).is_empty());

            for (table, id) in [("mailboxes", "out"), ("contacts", "c1"), ("emails", "e1")] {
                break_row(&store, table, id, value);
            }
            assert_eq!(store.mailboxes(a.id).unwrap().len(), 1);
            assert_eq!(store.contacts(a.id).unwrap().len(), 1);
            assert_eq!(store.all_contacts().unwrap().len(), 1);
            assert_eq!(store.listing(a.id, "in", 10).unwrap().len(), 1);
            assert_eq!(store.pinned(a.id, "in").unwrap().len(), 1);
            assert_eq!(store.email(a.id, "e1").unwrap(), None, "as if it was not cached");
            assert!(store.thread(a.id, "t-e1").unwrap().is_empty());
            let query = crate::search::Query::parse("Rechnung");
            assert_eq!(store.search_emails(&query, None, 10).unwrap().len(), 1);
            store.update_email(a.id, "e1", |_| panic!("nothing to update")).unwrap();
            assert_eq!(kinds(&store), [DataKind::Folders, DataKind::Messages, DataKind::Contacts]);

            // The server's copy takes the place of a broken one.
            store.save_emails(a.id, &[email("e1")], false).unwrap();
            assert_eq!(store.listing(a.id, "in", 10).unwrap().len(), 2);
        }
    }

    #[test]
    fn a_broken_body_does_not_stop_the_list_from_updating() {
        let store = Store::open_in_memory().unwrap();
        let a = account("a@example.org");
        store.save_account(&a).unwrap();
        store.save_emails(a.id, &[email("e1")], true).unwrap();
        break_row(&store, "emails", "e1", "'{'");
        store.save_emails(a.id, &[email("e1")], false).unwrap();
        assert!(store.email(a.id, "e1").unwrap().is_some());
        assert!(store.thread(a.id, "t-e1").unwrap().is_empty(), "its body has to be fetched again");
    }

    #[test]
    fn what_only_this_device_has_is_left_out_but_never_deleted() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        store.save_account(&a).unwrap();
        store.save_account(&b).unwrap();
        for id in ["d1", "d2"] {
            store.save_local_draft(id, b.id, &Draft::default(), &[]).unwrap();
        }
        store.conn.execute("UPDATE local_drafts SET draft = '[]' WHERE id = 'd1'", []).unwrap();
        break_row(&store, "accounts", &a.id.to_string(), "'{}'");
        assert_eq!(store.accounts().unwrap(), std::slice::from_ref(&b));
        assert_eq!(store.local_drafts().unwrap().iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["d2"]);
        assert_eq!(kinds(&store), [DataKind::Accounts, DataKind::Drafts]);
        assert!(store.unreadable.take(a.id).is_empty() && store.unreadable.take(b.id).is_empty());
        let left: i64 = store.conn.query_row("SELECT count(*) FROM local_drafts", [], |row| row.get(0)).unwrap();
        assert_eq!(left, 2);
    }

    #[tokio::test]
    async fn broken_cache_entries_are_fetched_again_once() {
        let store = Store::open_in_memory().unwrap();
        let (a, b) = (account("a@example.org"), account("b@example.org"));
        for account in [&a, &b] {
            store.save_account(account).unwrap();
            store.save_contacts(account.id, &[contact("c1"), contact("c2")]).unwrap();
            for state in ["Email", "ContactCard", "x:EncryptionAtRest"] {
                store.set_sync_state(account.id, state, Some("s1")).unwrap();
            }
        }
        store
            .conn
            .execute("UPDATE contacts SET data = '{' WHERE id = 'c1' AND account_id = ?1", [a.id.to_string()])
            .unwrap();
        assert_eq!(store.contacts(b.id).unwrap().len(), 2);
        assert_eq!(store.contacts(a.id).unwrap().len(), 1);
        tokio::time::timeout(std::time::Duration::from_secs(5), store.unreadable.found(a.id)).await.unwrap();
        assert!(store.unreadable.take(b.id).is_empty());
        let rows = store.unreadable.take(a.id);
        store.forget_cached(a.id, &rows).unwrap();
        let left: i64 = store
            .conn
            .query_row("SELECT count(*) FROM contacts WHERE account_id = ?1", [a.id.to_string()], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 1);
        let state = |account: &Account, key| store.sync_state(account.id, key).unwrap();
        assert_eq!(state(&a, "ContactCard"), None, "the next sync fetches every contact");
        assert!(state(&a, "Email").is_some() && state(&a, "x:EncryptionAtRest").is_some());
        assert!(state(&b, "ContactCard").is_some());

        // If it comes back just as unreadable, that is not tried forever.
        store.save_contacts(a.id, &[contact("c1")]).unwrap();
        store.conn.execute("UPDATE contacts SET data = '{' WHERE id = 'c1'", []).unwrap();
        assert_eq!(store.contacts(a.id).unwrap().len(), 1);
        assert!(store.unreadable.take(a.id).is_empty());
    }
}
