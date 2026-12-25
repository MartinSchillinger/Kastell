//! Conversations the user put aside until a chosen time.
//!
//! On the server they stay in the inbox. The entries here are all there is
//! of the chosen times, so they do not count as a cache.

use jiff::{Timestamp, civil::DateTime};
use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::{DataKind, Store, unreadable};
use crate::Result;
use crate::account::AccountId;
use crate::model::{Email, MailboxRole};

/// A conversation of the inbox that is out of sight until a chosen time, or
/// that came back at that time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snoozed {
    pub id: String,
    pub account: AccountId,
    /// What the clock shows when it comes back. Without a time zone, so that
    /// eight o'clock stays eight o'clock wherever the user is by then.
    pub until: DateTime,
    /// When it came back; `None` while it is out of sight.
    #[serde(default)]
    pub returned_at: Option<Timestamp>,
    /// Whether the user has heard that it is back.
    #[serde(default)]
    pub announced: bool,
    /// Whether the server confirmed that `messages` are all there were.
    #[serde(default)]
    pub(crate) complete: bool,
    /// The account moved to another protocol: the ids mean nothing there, and
    /// the messages have to be found again.
    #[serde(default)]
    pub(crate) lost: bool,
    /// Its messages in the inbox as summaries, oldest first; never empty.
    pub messages: Vec<Email>,
}

impl Snoozed {
    /// Whether it is out of sight.
    pub fn is_waiting(&self) -> bool {
        self.returned_at.is_none()
    }

    pub fn latest(&self) -> &Email {
        self.messages.last().expect("a snoozed conversation has messages")
    }

    pub fn thread_id(&self) -> &str {
        &self.latest().thread_id
    }

    /// Whether a message is one of its messages, and not a new answer.
    pub fn holds(&self, email: &Email) -> bool {
        self.messages.iter().any(|known| same_message(known, email))
    }
}

/// Whether two emails are the same message. An IMAP server gives it another
/// id when another program moves it away and back.
pub(crate) fn same_message(a: &Email, b: &Email) -> bool {
    let has_message_id = a.message_id.as_ref().is_some_and(|ids| !ids.is_empty());
    a.id == b.id || has_message_id && a.message_id == b.message_id
}

impl Store {
    /// The snoozed conversations of an account, or of all.
    pub fn snoozed(&self, account: Option<AccountId>) -> Result<Vec<Snoozed>> {
        let mut list: Vec<Snoozed> = self.local_rows(
            DataKind::Snoozed,
            "SELECT id, data FROM snoozed WHERE ?1 IS NULL OR account_id = ?1 ORDER BY rowid",
            [account.map(|id| id.to_string())],
        )?;
        list.retain(|snoozed| !snoozed.messages.is_empty());
        Ok(list)
    }

    /// Changes the list of snoozed conversations of an account, or of all.
    pub fn change_snoozed<T>(
        &self,
        account: Option<AccountId>,
        change: impl FnOnce(&mut Vec<Snoozed>) -> T,
    ) -> Result<T> {
        let tx = self.write()?;
        let result = self.change_snoozed_in_transaction(account, change)?;
        tx.commit()?;
        Ok(result)
    }

    /// Like [`Self::change_snoozed`], as part of a transaction of the caller.
    pub(super) fn change_snoozed_in_transaction<T>(
        &self,
        account: Option<AccountId>,
        change: impl FnOnce(&mut Vec<Snoozed>) -> T,
    ) -> Result<T> {
        let before = self.snoozed(account)?;
        let mut after = before.clone();
        let result = change(&mut after);
        for gone in before.iter().filter(|old| !after.iter().any(|new| new.id == old.id)) {
            self.conn.execute("DELETE FROM snoozed WHERE id = ?1", [&gone.id])?;
        }
        for new in after.iter().filter(|new| !before.contains(new)) {
            self.conn.execute(
                "INSERT INTO snoozed (id, account_id, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT(id) DO UPDATE SET data = excluded.data",
                params![new.id, new.account.to_string(), serde_json::to_string(new)?],
            )?;
        }
        Ok(result)
    }

    /// The id of the account's inbox, once its folders are known.
    pub fn inbox(&self, account: AccountId) -> Result<Option<String>> {
        let inbox = self.mailboxes(account)?.into_iter().find(|m| m.role == Some(MailboxRole::Inbox));
        Ok(inbox.map(|m| m.id))
    }

    /// The cached messages of a conversation that are in a mailbox, oldest
    /// first.
    pub fn thread_in(&self, account: AccountId, thread_id: &str, mailbox_id: &str) -> Result<Vec<Email>> {
        let mut statement = self
            .conn
            .prepare("SELECT id, data FROM emails WHERE account_id = ?1 AND thread_id = ?2 ORDER BY received_at, id")?;
        let account = account.to_string();
        let rows = statement
            .query_map(params![account, thread_id], |row| Ok((row.get::<_, String>(0)?, unreadable::data(row, 1))))?;
        let mut emails = Vec::new();
        for row in rows {
            let (id, data) = row?;
            emails.extend(self.cached::<Email>("emails", &account, &id, data).filter(|e| e.is_in(mailbox_id)));
        }
        Ok(emails)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::{Account, AuthMethod, EmailAddress};
    use crate::model::Mailbox;

    pub(crate) fn email(id: &str, thread: &str, message_id: Option<&str>) -> Email {
        serde_json::from_value(serde_json::json!({
            "id": id, "threadId": thread, "messageId": message_id.map(|id| vec![id]), "mailboxIds": {"in": true},
            "receivedAt": "2026-12-20T10:00:00Z", "subject": id
        }))
        .unwrap()
    }

    fn store() -> (Store, AccountId) {
        let store = Store::open_in_memory().unwrap();
        let email = EmailAddress::parse("ada@example.org").unwrap();
        let url = "https://mail.example.org/jmap/session".parse().unwrap();
        let account = Account::jmap(email, url, AuthMethod::Password { username: "ada".into() });
        store.save_account(&account).unwrap();
        let folder = |id: &str, role: &str| -> Mailbox {
            serde_json::from_value(serde_json::json!({"id": id, "name": id, "role": role})).unwrap()
        };
        store.replace_mailboxes(account.id, &[folder("in", "inbox"), folder("ar", "archive")]).unwrap();
        (store, account.id)
    }

    fn snoozed(account: AccountId, id: &str, email: Email) -> Snoozed {
        Snoozed {
            id: id.into(),
            account,
            until: "2026-12-28T08:00:00".parse().unwrap(),
            returned_at: None,
            announced: false,
            complete: true,
            lost: false,
            messages: vec![email],
        }
    }

    #[test]
    fn a_conversation_that_leaves_the_inbox_does_not_come_back() {
        let (store, account) = store();
        let entries = [snoozed(account, "1", email("a", "t1", None)), snoozed(account, "2", email("b", "t2", None))];
        store.change_snoozed(Some(account), |list| list.extend(entries.clone())).unwrap();
        assert_eq!(store.snoozed(Some(account)).unwrap(), entries);
        store.remove_from_listing(account, "ar", &["t1".into()]).unwrap();
        assert_eq!(store.snoozed(None).unwrap().len(), 2, "it left another folder");
        store.remove_from_listing(account, "in", &["t1".into()]).unwrap();
        assert_eq!(store.snoozed(None).unwrap(), entries[1..]);
        assert!(store.snoozed(Some(AccountId::new())).unwrap().is_empty());
    }

    /// The times are not on the server.
    #[test]
    fn times_survive_an_empty_cache_but_not_the_account() {
        let (store, account) = store();
        store.change_snoozed(None, |list| list.push(snoozed(account, "1", email("a", "t1", None)))).unwrap();
        store.clear_server_cache(account).unwrap();
        let kept = store.snoozed(None).unwrap();
        assert!(kept.len() == 1 && kept[0].lost && kept[0].until.to_string() == "2026-12-28T08:00:00");
        store.delete_account(account).unwrap();
        assert!(store.snoozed(None).unwrap().is_empty());
    }

    #[test]
    fn a_message_is_the_same_after_it_was_moved_away_and_back() {
        let entry = snoozed(AccountId::new(), "1", email("INBOX/1", "t", Some("a@example.org")));
        assert!(entry.holds(&email("INBOX/9", "t", Some("a@example.org"))));
        assert!(!entry.holds(&email("INBOX/9", "t", Some("answer@example.org"))));
        let without = snoozed(AccountId::new(), "1", email("INBOX/1", "t", None));
        assert!(without.holds(&email("INBOX/1", "t", None)));
        assert!(!without.holds(&email("INBOX/2", "t", None)), "two messages without an id are not the same");
    }
}
