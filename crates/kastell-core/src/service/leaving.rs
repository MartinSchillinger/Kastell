//! Messages on their way out of a folder.
//!
//! The mail list hides conversations as soon as the user deletes, moves or
//! reports them, while the server is still busy with it. A list the server
//! answers meanwhile holds them still. What is noted here is left out of
//! such lists, so that nothing the user got rid of flashes up again.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::*;

/// How long a message stays hidden that a list started after the change
/// still holds. Some servers (Microsoft among them) may answer from an older
/// state for a moment; after that the server is right.
const LATE: Duration = Duration::from_secs(30);

/// How long a finished change is remembered: longer than any list that
/// was asked for before it takes to arrive.
const REMEMBER: Duration = Duration::from_secs(10 * 60);

/// The conversations that leave folders right now or did a moment ago.
#[derive(Default)]
pub(super) struct Leaving {
    changes: Vec<Change>,
    next: u64,
}

/// Conversations that leave a folder together.
struct Change {
    id: u64,
    account: AccountId,
    from: String,
    threads: Vec<String>,
    /// The messages the server moves, once they are known. From then on
    /// only they are hidden: a new answer in the conversation is not.
    messages: Option<HashSet<String>>,
    /// When the server confirmed the change.
    done: Option<Instant>,
    /// A list started after that no longer held the messages.
    seen_gone: bool,
}

impl Change {
    fn is_from(&self, account: AccountId, mailbox: &str) -> bool {
        self.account == account && self.from == mailbox
    }

    fn concerns(&self, email: &Email) -> bool {
        match &self.messages {
            Some(messages) => messages.contains(&email.id),
            None => self.threads.contains(&email.thread_id),
        }
    }

    /// Whether a list asked for at `asked` may hold the messages although
    /// they are leaving.
    fn hides(&self, asked: Instant) -> bool {
        match self.done {
            None => true,
            Some(done) if asked < done => true,
            Some(done) => !self.seen_gone && asked - done < LATE,
        }
    }
}

impl Leaving {
    fn begin(&mut self, account: AccountId, from: &str, threads: &[String]) -> u64 {
        self.changes.retain(|c| c.done.is_none_or(|done| done.elapsed() < REMEMBER));
        self.next += 1;
        self.changes.push(Change {
            id: self.next,
            account,
            from: from.to_owned(),
            threads: threads.to_vec(),
            messages: None,
            done: None,
            seen_gone: false,
        });
        self.next
    }

    /// Notes which messages of the conversations the server moves.
    fn found(&mut self, account: AccountId, from: &str, threads: &[String], messages: &[Email]) {
        for change in &mut self.changes {
            if change.done.is_none() && change.is_from(account, from) && change.threads == threads {
                change.messages = Some(messages.iter().map(|e| e.id.clone()).collect());
            }
        }
    }

    /// Messages were put into `mailbox`: nothing hides them there any more.
    fn arrived(&mut self, account: AccountId, mailbox: &str, messages: &[Email]) {
        for change in self.changes.iter_mut().filter(|c| c.is_from(account, mailbox) && c.done.is_some()) {
            if let Some(leaving) = &mut change.messages {
                leaving.retain(|id| !messages.iter().any(|e| e.id == *id));
            }
        }
    }
}

/// A change to conversations that leave a folder, until the server is done
/// with it. Dropped without [`LeavingFolder::done`] (the change failed), it
/// no longer hides them.
pub struct LeavingFolder {
    leaving: Arc<Mutex<Leaving>>,
    id: u64,
    _working: Counted,
}

impl LeavingFolder {
    /// The server made the change.
    pub fn done(self) {
        let mut leaving = self.leaving.lock().expect("leaving mutex");
        if let Some(change) = leaving.changes.iter_mut().find(|c| c.id == self.id) {
            change.done = Some(Instant::now());
        }
    }
}

impl Drop for LeavingFolder {
    fn drop(&mut self) {
        // A poisoned lock means that Kastell is ending anyway.
        if let Ok(mut leaving) = self.leaving.lock() {
            leaving.changes.retain(|c| c.id != self.id || c.done.is_some());
        }
    }
}

impl Kastell {
    fn leaving(&self) -> MutexGuard<'_, Leaving> {
        self.leaving.lock().expect("leaving mutex")
    }

    /// Notes that conversations are about to leave a folder. Until the
    /// change is done or failed, [`Self::without_leaving`] hides them.
    pub fn begin_leaving(&self, account: AccountId, from: &str, thread_ids: &[String]) -> LeavingFolder {
        let id = self.leaving().begin(account, from, thread_ids);
        LeavingFolder { leaving: self.leaving.clone(), id, _working: self.changing_mail.begin() }
    }

    /// See [`Leaving::found`].
    pub(super) fn found_leaving(&self, account: AccountId, from: &str, thread_ids: &[String], messages: &[Email]) {
        self.leaving().found(account, from, thread_ids, messages);
    }

    /// See [`Leaving::arrived`].
    pub(super) fn arrived(&self, account: AccountId, mailbox: &str, messages: &[Email]) {
        self.leaving().arrived(account, mailbox, messages);
    }

    /// A list of a folder (or search results, without `mailbox`) as it was
    /// asked for at `asked`, without the messages that are leaving.
    pub fn without_leaving(
        &self,
        account: AccountId,
        mailbox: Option<&str>,
        asked: Instant,
        mut list: Vec<ListingEntry>,
    ) -> Vec<ListingEntry> {
        let leaving = self.leaving();
        list.retain(|entry| {
            !leaving.changes.iter().any(|change| {
                change.account == account
                    && mailbox.map_or_else(|| entry.email.is_in(&change.from), |mailbox| change.from == mailbox)
                    && change.concerns(&entry.email)
                    && change.hides(asked)
            })
        });
        list
    }

    /// Notes what a complete list of a folder from the server, asked for at
    /// `asked`, no longer holds. If it comes back later, it is shown.
    pub fn note_gone(&self, account: AccountId, mailbox: &str, asked: Instant, list: &[ListingEntry]) {
        for change in self.leaving().changes.iter_mut().filter(|c| c.is_from(account, mailbox)) {
            if change.done.is_some_and(|done| asked >= done) && !list.iter().any(|e| change.concerns(&e.email)) {
                change.seen_gone = true;
            }
        }
    }

    /// How many conversations a list of the folder may hold too many, so
    /// that it can ask for as many more.
    pub fn leaving_count(&self, account: AccountId, mailbox: &str) -> usize {
        let asked = Instant::now();
        let leaving = self.leaving();
        leaving.changes.iter().filter(|c| c.is_from(account, mailbox) && c.hides(asked)).map(|c| c.threads.len()).sum()
    }

    /// Whether the server is still busy with conversations that leave
    /// folders of the account.
    pub fn is_leaving(&self, account: AccountId) -> bool {
        self.leaving().changes.iter().any(|c| c.account == account && c.done.is_none())
    }

    /// Whether messages are being moved, deleted or brought back right now.
    pub fn mail_changes_busy(&self) -> bool {
        self.changing_mail.is_busy()
    }

    /// Kastell is about to quit: waits, at most `limit`, for changes to
    /// messages. After that the messages may still be as they were.
    pub async fn finish_mail_changes(&self, limit: Duration) {
        let finished = async {
            while self.mail_changes_busy() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        if tokio::time::timeout(limit, finished).await.is_err() {
            tracing::warn!("quitting while messages are still being moved");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemoryStore;

    fn kastell() -> (Kastell, AccountId) {
        let store = Store::open_in_memory().unwrap();
        (Kastell::new(reqwest::Client::new(), store, Arc::new(MemoryStore::default())), AccountId::new())
    }

    fn email(id: &str, thread: &str, mailbox: &str) -> Email {
        serde_json::from_value(serde_json::json!({"id": id, "threadId": thread, "mailboxIds": {mailbox: true}}))
            .unwrap()
    }

    fn list(emails: &[Email]) -> Vec<ListingEntry> {
        emails.iter().map(|email| ListingEntry { email: email.clone(), thread_size: 1 }).collect()
    }

    fn ids(list: Vec<ListingEntry>) -> Vec<String> {
        list.into_iter().map(|e| e.email.id).collect()
    }

    #[test]
    fn what_leaves_is_hidden_until_the_server_is_right() {
        let (kastell, account) = kastell();
        let inbox = list(&[email("a1", "a", "in"), email("b1", "b", "in")]);
        let shown = |asked| ids(kastell.without_leaving(account, Some("in"), asked, inbox.clone()));
        let before = Instant::now();
        assert_eq!(shown(before), ["a1", "b1"]);

        let threads = ["a".to_owned()];
        let change = kastell.begin_leaving(account, "in", &threads);
        kastell.found_leaving(account, "in", &threads, &[email("a1", "a", "in")]);
        assert_eq!(shown(Instant::now()), ["b1"]);
        assert_eq!(kastell.leaving_count(account, "in"), 1);
        assert!(kastell.is_leaving(account) && kastell.mail_changes_busy());
        // Only there: other folders, accounts and search results in them.
        assert_eq!(kastell.leaving_count(account, "other"), 0);
        assert_eq!(kastell.without_leaving(account, Some("other"), before, inbox.clone()).len(), 2);
        assert_eq!(kastell.without_leaving(AccountId::new(), Some("in"), before, inbox.clone()).len(), 2);
        assert_eq!(kastell.without_leaving(account, None, before, inbox.clone()).len(), 1);
        assert_eq!(kastell.without_leaving(account, None, before, list(&[email("a1", "a", "trash")])).len(), 1);

        change.done();
        assert!(!kastell.is_leaving(account) && !kastell.mail_changes_busy());
        assert_eq!(shown(before), ["b1"], "a list that was on its way");
        let after = Instant::now();
        assert_eq!(shown(after), ["b1"], "a server that answers from an older state");
        assert_eq!(shown(after + LATE), ["a1", "b1"], "the server insists");

        // Once it was gone, it is shown when it comes back, for example
        // because another device moved it.
        kastell.note_gone(account, "in", after, &inbox);
        assert_eq!(shown(after), ["b1"], "that list still held it");
        kastell.note_gone(account, "in", before, &[]);
        assert_eq!(shown(after), ["b1"], "that list was too old to tell");
        kastell.note_gone(account, "in", after, &[]);
        assert_eq!(shown(after), ["a1", "b1"]);
        assert_eq!(shown(before), ["b1"], "older lists stay wrong");
    }

    #[test]
    fn a_failed_change_hides_nothing() {
        let (kastell, account) = kastell();
        let inbox = list(&[email("a1", "a", "in")]);
        let change = kastell.begin_leaving(account, "in", &["a".to_owned()]);
        assert!(kastell.without_leaving(account, Some("in"), Instant::now(), inbox.clone()).is_empty());
        drop(change);
        assert_eq!(kastell.without_leaving(account, Some("in"), Instant::now(), inbox).len(), 1);
        assert!(!kastell.mail_changes_busy());
    }

    /// An answer that arrives while its conversation is being deleted was
    /// not deleted. The user must see it.
    #[test]
    fn a_new_answer_is_shown() {
        let (kastell, account) = kastell();
        let threads = ["a".to_owned()];
        let change = kastell.begin_leaving(account, "in", &threads);
        kastell.found_leaving(account, "in", &threads, &[email("a1", "a", "in")]);
        let answer = list(&[email("a2", "a", "in")]);
        assert_eq!(ids(kastell.without_leaving(account, Some("in"), Instant::now(), answer.clone())), ["a2"]);
        change.done();
        assert_eq!(ids(kastell.without_leaving(account, Some("in"), Instant::now(), answer)), ["a2"]);
    }

    #[test]
    fn what_was_put_back_is_shown() {
        let (kastell, account) = kastell();
        let threads = ["a".to_owned()];
        let message = email("a1", "a", "in");
        let change = kastell.begin_leaving(account, "in", &threads);
        kastell.found_leaving(account, "in", &threads, std::slice::from_ref(&message));
        change.done();
        kastell.arrived(account, "in", std::slice::from_ref(&message));
        assert_eq!(kastell.without_leaving(account, Some("in"), Instant::now(), list(&[message])).len(), 1);
    }
}
