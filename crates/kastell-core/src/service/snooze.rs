//! Putting conversations of the inbox aside until a chosen time.
//!
//! No server Kastell speaks to brings a message back by itself: JMAP and IMAP
//! have only an expired draft for it, Microsoft Graph and Gmail offer nothing
//! to other programs. So the messages stay in the inbox on the server, where
//! every other program goes on showing them, and Kastell leaves them out of
//! its own lists until the time has come. Nothing can get lost that way, and
//! nothing depends on Kastell running again.
//!
//! What was put aside are the messages the user knew. An answer that arrives
//! meanwhile ends it: the conversation is in the inbox again.

use std::collections::BTreeSet;
use std::time::Duration;

use jiff::{
    Timestamp, ToSpan, ZonedDateTime,
    civil::{DateTime, Weekday},
};

use super::*;
use crate::list_view::ReturnedEntry;
use crate::store::Snoozed;

/// The longest wait between two looks at the clock. The computer may have
/// slept, or be in another time zone.
const LOOK_AT_CLOCK: Duration = Duration::from_secs(30);

/// How many messages with the same subject are looked at to find one again.
const FIND_AGAIN: usize = 50;

/// How long a conversation that came back keeps its place. After that it
/// stands where its messages were received, and nobody asks the server about
/// it any more.
const KEEP_PLACE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The hour of the morning and of the evening that is suggested.
const MORNING: i8 = 8;
const EVENING: i8 = 18;

/// A time Kastell suggests to bring a conversation back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeSuggestion {
    ThisEvening,
    Tomorrow,
    Weekend,
    NextWeek,
}

/// The times to suggest when the clock shows `now`, the next one first. None
/// is there twice: on Sunday "tomorrow" is next week already.
pub fn snooze_suggestions(now: DateTime) -> Vec<(SnoozeSuggestion, DateTime)> {
    let evening = now.date().at(EVENING, 0, 0, 0);
    let mut suggestions = Vec::new();
    // An evening that is about to begin is not later.
    if now.checked_add(1.hour()).is_ok_and(|soon| soon <= evening) {
        suggestions.push((SnoozeSuggestion::ThisEvening, evening));
    }
    // From Friday on, the weekend is tomorrow, now or over.
    let weekend = i64::from(now.weekday().until(Weekday::Saturday));
    let next_week = match now.weekday().until(Weekday::Monday) {
        0 => 7,
        days => i64::from(days),
    };
    for (suggestion, days) in [
        (SnoozeSuggestion::Tomorrow, Some(1)),
        (SnoozeSuggestion::Weekend, Some(weekend).filter(|days| (2..6).contains(days))),
        (SnoozeSuggestion::NextWeek, Some(next_week).filter(|days| *days > 1)),
    ] {
        if let Some(day) = days.and_then(|days| now.date().checked_add(days.days()).ok()) {
            suggestions.push((suggestion, day.at(MORNING, 0, 0, 0)));
        }
    }
    suggestions
}

/// What snoozing changed, for [`Kastell::undo_snooze`].
#[derive(Debug, Clone)]
pub struct SnoozeChange {
    pub account: AccountId,
    before: Vec<Snoozed>,
    after: Vec<String>,
}

/// An email without its body.
fn summary(mut email: Email) -> Email {
    email.text_body.clear();
    email.html_body.clear();
    email.attachments.clear();
    email.body_values.clear();
    email.autocrypt = None;
    email.receipt_to = None;
    email.return_path = None;
    email
}

fn received(email: &Email) -> Timestamp {
    email.received_at.parse().unwrap_or(Timestamp::MIN)
}

/// The messages of a snoozed conversation after the server said what its
/// `members` in the inbox are. `None` ends it: the conversation left the
/// inbox, or has a message the user did not put aside.
fn after_check(snoozed: &Snoozed, members: &[&Email]) -> Option<Vec<Email>> {
    let newest = received(snoozed.latest());
    let known = |email: &Email| {
        snoozed.holds(email)
            // Older messages that were not loaded yet when it was put aside.
            || !snoozed.complete && received(email) < newest
    };
    let any_left = members.iter().any(|email| snoozed.holds(email));
    if !any_left || !members.iter().all(|email| known(email)) {
        return None;
    }
    let mut messages: Vec<Email> = members.iter().map(|&email| summary(email.clone())).collect();
    messages.sort_by_key(received);
    Some(messages)
}

impl Store {
    /// The snoozed conversations if `mailbox` is the inbox they belong to.
    fn snoozed_in(&self, account: AccountId, mailbox: &str) -> Result<Vec<Snoozed>> {
        let list = self.snoozed(Some(account))?;
        if list.is_empty() || self.inbox(account)?.as_deref() != Some(mailbox) {
            return Ok(Vec::new());
        }
        Ok(list)
    }

    /// Brings the messages up to date with the cache: some may have been read
    /// or flagged.
    fn refresh_snoozed(&self, snoozed: &mut Snoozed) -> Result<()> {
        for message in &mut snoozed.messages {
            if let Some(cached) = self.email(snoozed.account, &message.id)? {
                *message = summary(cached);
            }
        }
        Ok(())
    }

    fn snoozed_entries(&self, snoozed: &Snoozed, grouped: bool) -> Result<Vec<ListingEntry>> {
        if !grouped {
            let entry = |email: &Email| ListingEntry { email: email.clone(), thread_size: 1 };
            return Ok(snoozed.messages.iter().map(entry).collect());
        }
        let thread_size = self.thread_size(snoozed.account, snoozed.thread_id())?.max(snoozed.messages.len());
        Ok(vec![ListingEntry { email: snoozed.latest().clone(), thread_size }])
    }
}

impl Kastell {
    /// Puts conversations of the inbox aside until the clock shows `until`,
    /// or changes that time. It is saved when this returns, also without a
    /// connection. [`Self::check_snoozed`] should follow soon.
    pub fn snooze(&self, account: &Account, thread_ids: &[String], until: DateTime) -> Result<SnoozeChange> {
        let store = self.store();
        let inbox = store.inbox(account.id)?.ok_or(Error::NotInInbox)?;
        let known = store.snoozed(Some(account.id))?;
        let mut new = Vec::new();
        for thread in thread_ids {
            let mut messages: Vec<Email> = store.thread_in(account.id, thread, &inbox)?;
            if messages.is_empty() {
                // Its entry knows the messages, whatever became of the cache.
                let entry = known.iter().find(|snoozed| snoozed.thread_id() == thread);
                messages = entry.map(|snoozed| snoozed.messages.clone()).ok_or(Error::NotInInbox)?;
            }
            new.push(Snoozed {
                id: uuid::Uuid::new_v4().to_string(),
                account: account.id,
                until,
                returned_at: None,
                announced: false,
                complete: false,
                lost: false,
                messages: messages.into_iter().map(summary).collect(),
            });
        }
        let after = new.iter().map(|snoozed| snoozed.id.clone()).collect();
        let before = store.change_snoozed(Some(account.id), |list| {
            let replaced = |old: &mut Snoozed| new.iter().any(|new| old.messages.iter().any(|m| new.holds(m)));
            let before = list.extract_if(.., replaced).collect();
            list.extend(new.clone());
            before
        })?;
        self.snoozed_changed.notify_one();
        Ok(SnoozeChange { account: account.id, before, after })
    }

    /// Takes back what [`Self::snooze`] did.
    pub fn undo_snooze(&self, change: &SnoozeChange) -> Result<()> {
        self.store().change_snoozed(Some(change.account), |list| {
            let changed = list.iter().any(|snoozed| change.after.contains(&snoozed.id));
            list.retain(|snoozed| !change.after.contains(&snoozed.id));
            // Not if the conversation left the inbox meanwhile.
            if changed {
                list.extend(change.before.iter().cloned());
            }
        })?;
        self.snoozed_changed.notify_one();
        Ok(())
    }

    /// Brings snoozed conversations back to the top of the inbox now.
    pub fn return_now(&self, account: AccountId, thread_ids: &[String]) -> Result<()> {
        self.store().change_snoozed(Some(account), |list| {
            for snoozed in list.iter_mut().filter(|s| s.is_waiting() && thread_ids.iter().any(|t| t == s.thread_id())) {
                snoozed.returned_at = Some(Timestamp::now());
                // The user knows.
                snoozed.announced = true;
            }
        })
    }

    /// The conversations of an account that are out of sight, the next one
    /// to come back first.
    pub fn snoozed(&self, account: AccountId) -> Result<Vec<Snoozed>> {
        let store = self.reads();
        let mut list = store.snoozed(Some(account))?;
        list.retain(Snoozed::is_waiting);
        for snoozed in &mut list {
            store.refresh_snoozed(snoozed)?;
        }
        list.sort_by_key(|snoozed| snoozed.until);
        Ok(list)
    }

    /// The list entry of a snoozed conversation.
    pub fn snoozed_entry(&self, snoozed: &Snoozed) -> Result<ListingEntry> {
        let entries = self.reads().snoozed_entries(snoozed, true)?;
        Ok(entries.into_iter().next().expect("one entry for the conversation"))
    }

    /// Takes what is snoozed out of a list of a folder, and returns the ids of
    /// those messages. Every list the user sees goes through here, except
    /// search results: those show everything.
    pub fn hide_snoozed(&self, account: AccountId, mailbox: &str, list: &mut Vec<ListingEntry>) -> Result<Vec<String>> {
        let mut snoozed = self.reads().snoozed_in(account, mailbox)?;
        snoozed.retain(Snoozed::is_waiting);
        let hidden = list.extract_if(.., |entry| snoozed.iter().any(|snoozed| snoozed.holds(&entry.email)));
        Ok(hidden.map(|entry| entry.email.id).collect())
    }

    /// How many entries [`Self::hide_snoozed`] may take out of a list, so
    /// that it can ask for as many more.
    pub fn snoozed_count(&self, account: AccountId, mailbox: &str) -> Result<usize> {
        let list = self.reads().snoozed_in(account, mailbox)?;
        Ok(list.iter().filter(|snoozed| snoozed.is_waiting()).map(|snoozed| snoozed.messages.len()).sum())
    }

    /// The conversations of a folder (or their messages, when the list shows
    /// every message on its own) that came back, the last one first.
    pub fn returned(&self, account: AccountId, mailbox: &str, grouped: bool) -> Result<Vec<ReturnedEntry>> {
        let store = self.reads();
        let mut returned = Vec::new();
        for mut snoozed in store.snoozed_in(account, mailbox)? {
            let Some(at) = snoozed.returned_at else { continue };
            store.refresh_snoozed(&mut snoozed)?;
            let entries = store.snoozed_entries(&snoozed, grouped)?.into_iter().rev();
            returned.extend(entries.map(|entry| ReturnedEntry { entry, at, until: snoozed.until }));
        }
        returned.sort_by_key(|entry| std::cmp::Reverse(entry.at));
        Ok(returned)
    }

    /// The folders without the unread messages that are snoozed: the server
    /// counts them, but the user does not find them in the inbox.
    pub(super) fn without_snoozed_unread(
        &self,
        account: AccountId,
        mut mailboxes: Vec<Mailbox>,
    ) -> Result<Vec<Mailbox>> {
        if let Some(inbox) = mailboxes.iter_mut().find(|m| m.role == Some(MailboxRole::Inbox)) {
            let messages = self.snoozed(account)?.into_iter().flat_map(|snoozed| snoozed.messages);
            let unread = messages.filter(Email::is_unread).count() as u64;
            inbox.unread_emails = inbox.unread_emails.saturating_sub(unread);
        }
        Ok(mailboxes)
    }

    /// Asks the server what became of the snoozed conversations: they may
    /// have been answered, moved or deleted. Returns whether that ended any,
    /// so that lists have to be loaded again.
    pub async fn check_snoozed(&self, account: &Account) -> Result<bool> {
        self.forget_old_returns(account.id, Timestamp::now())?;
        let known = self.reads().snoozed(Some(account.id))?;
        let inbox = self.reads().inbox(account.id)?;
        let (Some(inbox), false) = (inbox, known.is_empty()) else { return Ok(false) };
        self.snoozed_unchecked.lock().expect("unchecked snoozes").insert(account.id);
        let mail = self.mail(account).await?;
        let mut threads: Vec<BTreeSet<String>> = Vec::new();
        for snoozed in &known {
            threads.push(match snoozed.lost {
                true => self.find_again(&*mail, &inbox, snoozed).await?,
                false => self.threads_of(snoozed)?,
            });
        }
        let all: Vec<String> = threads.iter().flatten().collect::<BTreeSet<_>>().into_iter().cloned().collect();
        let members = self.or_reload(account, mail.thread_members_in(&all, &inbox).await).await?;
        self.save_emails(account.id, &members, false).await?;
        let ended = self.store().change_snoozed(Some(account.id), |list| {
            let before = list.len();
            for (known, threads) in known.iter().zip(&threads) {
                // Changed meanwhile, for example to another time, or not found.
                let Some(at) = list.iter().position(|snoozed| snoozed == known) else { continue };
                if known.lost && threads.is_empty() {
                    continue;
                }
                let members: Vec<&Email> = members.iter().filter(|email| threads.contains(&email.thread_id)).collect();
                match after_check(known, &members) {
                    Some(messages) => {
                        let snoozed = &mut list[at];
                        (snoozed.messages, snoozed.complete, snoozed.lost) = (messages, true, false);
                    }
                    None => {
                        list.remove(at);
                    }
                }
            }
            list.len() != before
        })?;
        self.snoozed_unchecked.lock().expect("unchecked snoozes").remove(&account.id);
        Ok(ended)
    }

    fn forget_old_returns(&self, account: AccountId, now: Timestamp) -> Result<()> {
        let old = |snoozed: &Snoozed| {
            snoozed.announced
                && snoozed.returned_at.is_some_and(|at| now.duration_since(at).unsigned_abs() > KEEP_PLACE)
        };
        if self.reads().snoozed(Some(account))?.iter().any(old) {
            self.store().change_snoozed(Some(account), |list| list.retain(|snoozed| !old(snoozed)))?;
        }
        Ok(())
    }

    /// The conversations the messages belong to. A JMAP server may put them
    /// into another one when it learns more about them.
    fn threads_of(&self, snoozed: &Snoozed) -> Result<BTreeSet<String>> {
        let store = self.reads();
        let mut threads = BTreeSet::from([snoozed.thread_id().to_owned()]);
        for message in &snoozed.messages {
            threads.extend(store.email(snoozed.account, &message.id)?.map(|email| email.thread_id));
        }
        Ok(threads)
    }

    /// Finds the messages again by their Message-ID after the account moved
    /// to another protocol.
    async fn find_again(&self, mail: &dyn MailBackend, inbox: &str, snoozed: &Snoozed) -> Result<BTreeSet<String>> {
        let subject = snoozed.latest().subject.clone().unwrap_or_default();
        let mut found = self.reads().listing(snoozed.account, inbox, 500)?;
        if !found.iter().any(|entry| snoozed.holds(&entry.email)) && !subject.trim().is_empty() {
            let page = mail.search(&subject, FIND_AGAIN).await?;
            found = page.emails.into_iter().map(|email| ListingEntry { email, thread_size: 1 }).collect();
        }
        let same = found.into_iter().filter(|entry| snoozed.holds(&entry.email));
        Ok(same.map(|entry| entry.email.thread_id).collect())
    }

    /// Whether the server has not confirmed yet what is snoozed, or could not
    /// be asked the last time.
    pub(crate) fn has_unchecked_snoozed(&self, account: AccountId) -> Result<bool> {
        if self.snoozed_unchecked.lock().expect("unchecked snoozes").contains(&account) {
            return Ok(true);
        }
        Ok(self.reads().snoozed(Some(account))?.iter().any(|snoozed| !snoozed.complete || snoozed.lost))
    }

    /// The accounts with conversations whose time has come.
    pub(crate) fn due_snoozed(&self, now: &ZonedDateTime) -> Result<BTreeSet<AccountId>> {
        let list = self.reads().snoozed(None)?;
        Ok(list.iter().filter(|s| s.is_waiting() && s.until <= now.datetime()).map(|s| s.account).collect())
    }

    /// Brings the conversations of an account back whose time has come.
    pub(crate) fn return_due(&self, account: AccountId, now: &ZonedDateTime) -> Result<bool> {
        self.store().change_snoozed(Some(account), |list| {
            let mut any = false;
            for snoozed in list.iter_mut().filter(|s| s.is_waiting() && s.until <= now.datetime()) {
                snoozed.returned_at = Some(now.timestamp());
                any = true;
            }
            any
        })
    }

    /// Waits until the next conversation may be due.
    pub(crate) async fn wait_for_snoozed(&self) {
        let now = ZonedDateTime::now();
        // An error shows again, and is logged, when the list is read next.
        let list = self.reads().snoozed(None).unwrap_or_default();
        let next = list
            .iter()
            .filter(|s| s.is_waiting())
            .filter_map(|s| s.until.to_zoned_datetime(now.time_zone().clone()).ok());
        let wait = next.min().map(|next| Duration::try_from(next.duration_since(&now)).unwrap_or_default());
        tokio::select! {
            () = tokio::time::sleep(wait.unwrap_or(LOOK_AT_CLOCK).min(LOOK_AT_CLOCK)) => {}
            () = self.snoozed_changed.notified() => {}
        }
    }

    /// The conversations that came back and that the user has not heard
    /// about yet. Each is returned once.
    pub fn take_returned(&self) -> Result<Vec<Snoozed>> {
        let new = |snoozed: &Snoozed| !snoozed.is_waiting() && !snoozed.announced;
        if !self.reads().snoozed(None)?.iter().any(new) {
            return Ok(Vec::new());
        }
        self.store().change_snoozed(None, |list| {
            let new = list.iter_mut().filter(|snoozed| new(snoozed));
            new.map(|snoozed| {
                snoozed.announced = true;
                snoozed.clone()
            })
            .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::mail::tests::imap_kastell;
    use super::*;
    use crate::backend::imap::test_server::{Folder, TestServer};
    use crate::secrets::{MemoryStore, SecretKind, SecretStore};
    use crate::sync::{SyncEngine, SyncEvent};

    const LATER: &str = "2099-12-28T08:00:00";

    fn at(text: &str) -> DateTime {
        text.parse().unwrap()
    }

    fn threads(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|&id| id.to_owned()).collect()
    }

    /// Kastell with the conversations a (two messages) and b in the inbox.
    async fn inbox() -> (TestServer, Kastell, Account) {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| {
            inbox.add("a", Some("a@example.org"), &[]);
            inbox.add_answer("Re: a", "a2@example.org", "References: <a@example.org>");
            inbox.add("b", Some("b@example.org"), &["\\Seen"]);
        });
        let (kastell, account) = imap_kastell(&server).await;
        kastell.sync_listing(&account, "INBOX", 50).await.unwrap();
        (server, kastell, account)
    }

    /// The subjects the user sees in the inbox.
    async fn shown(kastell: &Kastell, account: &Account) -> Vec<String> {
        let mut list = kastell.sync_listing(account, "INBOX", 50).await.unwrap();
        kastell.hide_snoozed(account.id, "INBOX", &mut list).unwrap();
        list.into_iter().filter_map(|entry| entry.email.subject).collect()
    }

    fn unread(kastell: &Kastell, account: &Account) -> u64 {
        let folders = kastell.cached_mailboxes(account.id).unwrap();
        folders.iter().find(|m| m.role == Some(MailboxRole::Inbox)).unwrap().unread_emails
    }

    #[test]
    fn suggests_times_that_are_still_to_come() {
        use SnoozeSuggestion::*;
        let suggested = |now: &str| {
            let list = snooze_suggestions(at(now)).into_iter();
            list.map(|(suggestion, at)| (suggestion, at.strftime("%d. %H").to_string())).collect::<Vec<_>>()
        };
        let expect =
            |list: &[(SnoozeSuggestion, &str)]| list.iter().map(|(s, at)| (*s, (*at).to_owned())).collect::<Vec<_>>();
        // The 21st is a Monday.
        for (now, expected) in [
            (
                "2026-12-21T09:00",
                &[(ThisEvening, "21. 18"), (Tomorrow, "22. 08"), (Weekend, "26. 08"), (NextWeek, "28. 08")][..],
            ),
            ("2026-12-24T17:30", &[(Tomorrow, "25. 08"), (Weekend, "26. 08"), (NextWeek, "28. 08")]),
            ("2026-12-25T17:00", &[(ThisEvening, "25. 18"), (Tomorrow, "26. 08"), (NextWeek, "28. 08")]),
            ("2026-12-26T20:00", &[(Tomorrow, "27. 08"), (NextWeek, "28. 08")]),
            ("2026-12-27T20:00", &[(Tomorrow, "28. 08")]),
        ] {
            assert_eq!(suggested(now), expect(expected), "{now}");
        }
    }

    #[tokio::test]
    async fn stays_out_of_sight_until_its_time() {
        let (server, kastell, account) = inbox().await;
        kastell.sync_mailboxes(&account).await.unwrap();
        assert_eq!(unread(&kastell, &account), 2);
        kastell.snooze(&account, &threads(&["a@example.org"]), at("2026-12-28T08:00:00")).unwrap();
        assert!(!kastell.check_snoozed(&account).await.unwrap(), "nothing about it changed");
        assert_eq!(shown(&kastell, &account).await, ["b"]);
        assert_eq!(kastell.snoozed_count(account.id, "INBOX").unwrap(), 2);
        assert_eq!((unread(&kastell, &account), kastell.snoozed(account.id).unwrap().len()), (0, 1));
        assert_eq!(server.subjects("INBOX"), ["a", "Re: a", "b"], "nothing changed on the server");
        assert!(kastell.returned(account.id, "INBOX", true).unwrap().is_empty());

        // The clock decides, whatever the time zone is.
        let clock = |text: &str| text.parse::<ZonedDateTime>().unwrap();
        for before in ["2026-12-28T07:59:59+01:00[Europe/Berlin]", "2026-12-28T07:59:59-05:00[America/New_York]"] {
            assert!(kastell.due_snoozed(&clock(before)).unwrap().is_empty());
            assert!(!kastell.return_due(account.id, &clock(before)).unwrap());
        }
        let now = clock("2026-12-28T08:00:00-05:00[America/New_York]");
        assert_eq!(kastell.due_snoozed(&now).unwrap(), BTreeSet::from([account.id]));
        assert!(kastell.return_due(account.id, &now).unwrap());
        assert!(!kastell.return_due(account.id, &now).unwrap(), "only once");
        assert_eq!(shown(&kastell, &account).await.len(), 2);
        let returned = kastell.returned(account.id, "INBOX", true).unwrap();
        assert_eq!((returned.len(), returned[0].at, returned[0].entry.thread_size), (1, now.timestamp(), 2));
        assert_eq!(returned[0].entry.email.subject.as_deref(), Some("Re: a"));
        assert_eq!(kastell.returned(account.id, "INBOX", false).unwrap().len(), 2);
        assert!(kastell.returned(account.id, "Archive", true).unwrap().is_empty());
        assert_eq!(unread(&kastell, &account), 2);

        assert_eq!(kastell.take_returned().unwrap().len(), 1);
        assert!(kastell.take_returned().unwrap().is_empty(), "the user heard about it");
        for (days, left) in [(29, 1), (31, 0)] {
            kastell.forget_old_returns(account.id, now.timestamp() + (days * 24).hours()).unwrap();
            assert_eq!(kastell.returned(account.id, "INBOX", true).unwrap().len(), left, "after {days} days");
        }
    }

    #[tokio::test]
    async fn an_answer_brings_the_conversation_back() {
        let (server, kastell, account) = inbox().await;
        kastell.snooze(&account, &threads(&["a@example.org", "b@example.org"]), at(LATER)).unwrap();
        assert!(!kastell.check_snoozed(&account).await.unwrap());
        // Here and elsewhere: what the user writes is no answer in the inbox.
        server.change("Sent", |sent| sent.add_answer("Re: b", "b2@example.org", "References: <b@example.org>"));
        assert!(!kastell.check_snoozed(&account).await.unwrap());
        server.change("INBOX", |inbox| {
            inbox.add_answer("Re: Re: a", "a3@example.org", "References: <a@example.org>");
        });
        assert_eq!(shown(&kastell, &account).await, ["Re: Re: a"], "at once, before Kastell looks closer");
        assert!(kastell.check_snoozed(&account).await.unwrap());
        let left = kastell.snoozed(account.id).unwrap();
        assert_eq!(left.iter().map(Snoozed::thread_id).collect::<Vec<_>>(), ["b@example.org"]);
    }

    #[tokio::test]
    async fn what_another_program_moved_or_deleted_does_not_come_back() {
        let (server, kastell, account) = inbox().await;
        kastell.snooze(&account, &threads(&["a@example.org", "b@example.org"]), at(LATER)).unwrap();
        kastell.check_snoozed(&account).await.unwrap();
        // Only one message of the conversation is deleted.
        server.change("INBOX", |inbox| drop(inbox.mails.remove(0)));
        let b = server.change("INBOX", |inbox| inbox.mails.remove(1));
        server.change("Archive", |archive| archive.push(b.raw.clone(), b.flags.clone()));
        assert!(kastell.check_snoozed(&account).await.unwrap());
        let left = kastell.snoozed(account.id).unwrap();
        assert_eq!((left.len(), left[0].messages.len(), left[0].thread_id()), (1, 1, "a@example.org"));
    }

    /// Moved away and back, a message has another id on IMAP.
    #[tokio::test]
    async fn a_new_id_changes_nothing() {
        let (server, kastell, account) = inbox().await;
        kastell.snooze(&account, &threads(&["b@example.org"]), at(LATER)).unwrap();
        let b = server.change("INBOX", |inbox| inbox.mails.remove(2));
        server.change("INBOX", |inbox| inbox.push(b.raw, b.flags));
        assert_eq!(shown(&kastell, &account).await, ["Re: a"]);
        assert!(!kastell.check_snoozed(&account).await.unwrap());
        assert_eq!(shown(&kastell, &account).await, ["Re: a"]);
    }

    /// Moving or deleting it in Kastell ends it, too.
    #[tokio::test]
    async fn archiving_ends_it() {
        let (server, kastell, account) = inbox().await;
        kastell.snooze(&account, &threads(&["a@example.org", "b@example.org"]), at(LATER)).unwrap();
        kastell.move_threads(&account, &threads(&["b@example.org"]), "INBOX", "Archive").await.unwrap();
        assert_eq!(server.subjects("Archive"), ["b"]);
        assert_eq!(kastell.snoozed(account.id).unwrap().len(), 1);
        // Asked for by someone who does not know yet.
        kastell.snooze(&account, &threads(&["b@example.org"]), at(LATER)).unwrap();
        assert!(kastell.check_snoozed(&account).await.unwrap());
        assert_eq!(kastell.snoozed(account.id).unwrap().len(), 1);
        assert!(kastell.snooze(&account, &threads(&["unknown"]), at(LATER)).is_err());
    }

    #[tokio::test]
    async fn the_time_can_be_changed_and_undone() {
        let (_server, kastell, account) = inbox().await;
        let a = threads(&["a@example.org"]);
        let first = kastell.snooze(&account, &a, at(LATER)).unwrap();
        let second = kastell.snooze(&account, &a, at("2099-12-30T08:00:00")).unwrap();
        let until = || kastell.snoozed(account.id).unwrap().iter().map(|s| s.until.to_string()).collect::<Vec<_>>();
        assert_eq!(until(), ["2099-12-30T08:00:00"]);
        kastell.undo_snooze(&second).unwrap();
        assert_eq!(until(), [LATER]);
        kastell.undo_snooze(&second).unwrap();
        assert_eq!(until(), [LATER], "only once");
        kastell.undo_snooze(&first).unwrap();
        assert!(until().is_empty() && shown(&kastell, &account).await.len() == 2);

        kastell.snooze(&account, &a, at(LATER)).unwrap();
        kastell.return_now(account.id, &a).unwrap();
        assert!(until().is_empty() && kastell.take_returned().unwrap().is_empty());
        assert_eq!(kastell.returned(account.id, "INBOX", true).unwrap().len(), 1);
    }

    /// Of a long conversation only the newest message may be known here. The
    /// older ones are no answers.
    #[tokio::test]
    async fn older_messages_are_put_aside_too() {
        let (_server, kastell, account) = inbox().await;
        kastell.open_thread(&account, "a@example.org").await.unwrap();
        let old = kastell.store().thread_in(account.id, "a@example.org", "INBOX").unwrap();
        assert_eq!(old.len(), 2);
        let make = |complete, received: [&str; 3]| {
            let mut messages: Vec<Email> = vec![old[0].clone(), old[1].clone(), old[1].clone()];
            for (at, (message, received)) in messages.iter_mut().zip(received).enumerate() {
                (message.id, message.message_id) = (format!("m{at}"), None);
                message.received_at = received.to_owned();
            }
            let known = Snoozed {
                id: "1".into(),
                account: account.id,
                until: at(LATER),
                returned_at: None,
                announced: false,
                complete,
                lost: false,
                messages: vec![messages[1].clone()],
            };
            after_check(&known, &messages.iter().collect::<Vec<_>>()).map(|messages| messages.len())
        };
        let (old, known) = ("2026-12-01T10:00:00Z", "2026-12-02T10:00:00Z");
        assert_eq!(make(false, [old, known, old]), Some(3));
        assert_eq!(make(false, [old, known, "2026-12-03T10:00:00Z"]), None, "an answer");
        assert_eq!(make(false, [old, known, known]), None, "perhaps an answer");
        assert_eq!(make(true, [old, known, old]), None, "a message that was not there before");
    }

    /// Nothing is lost when the account moves to another protocol, where
    /// every id is another one.
    #[tokio::test]
    async fn finds_messages_again_after_the_ids_changed() {
        let (server, kastell, account) = inbox().await;
        kastell.snooze(&account, &threads(&["a@example.org", "b@example.org"]), at(LATER)).unwrap();
        kastell.check_snoozed(&account).await.unwrap();
        kastell
            .store()
            .change_snoozed(None, |list| {
                for message in list.iter_mut().flat_map(|snoozed| &mut snoozed.messages) {
                    (message.id, message.thread_id) = ("other".into(), format!("other {}", message.thread_id));
                }
            })
            .unwrap();
        kastell.store().clear_server_cache(account.id).unwrap();
        kastell.sync_mailboxes(&account).await.unwrap();
        assert!(kastell.has_unchecked_snoozed(account.id).unwrap());
        assert!(!kastell.check_snoozed(&account).await.unwrap());
        assert!(!kastell.has_unchecked_snoozed(account.id).unwrap());
        let snoozed = kastell.snoozed(account.id).unwrap();
        assert_eq!(snoozed.iter().map(Snoozed::thread_id).collect::<Vec<_>>(), ["a@example.org", "b@example.org"]);
        assert_eq!(snoozed[0].messages.len(), 2);
        server.state().folders.insert("INBOX".into(), Folder::new(2));
        assert!(kastell.check_snoozed(&account).await.unwrap(), "now they are gone");
    }

    /// Kastell was not running, and there is no connection at the next start.
    #[tokio::test]
    async fn comes_back_at_the_next_start_without_a_connection() {
        let (engine, core, account) = comes_back_at_the_next_start("http://127.0.0.1:1").await;
        let mut events = engine.subscribe();
        // One that is due soon is not kept waiting until the next look.
        let soon = ZonedDateTime::now().datetime();
        core.snooze(&account, &threads(&["later"]), soon).unwrap();
        let returned = async { while !matches!(events.recv().await.unwrap(), SyncEvent::Returned { .. }) {} };
        tokio::time::timeout(Duration::from_secs(20), returned).await.expect("it comes back");
    }

    #[tokio::test]
    async fn comes_back_although_the_server_does_not_answer() {
        let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        comes_back_at_the_next_start(&format!("http://{}", silent.local_addr().unwrap())).await;
    }

    async fn comes_back_at_the_next_start(server: &str) -> (Arc<SyncEngine>, Arc<Kastell>, Account) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kastell.db");
        let account = crate::service::outbox::tests::account(server);
        let secrets = Arc::new(MemoryStore::default());
        let tokens = r#"{"access_token": "at-1", "refresh_token": null, "expires_at": null}"#;
        secrets.set(account.id, SecretKind::OAuthTokens, tokens).unwrap();
        let kastell = |store| Kastell::new(reqwest::Client::new(), store, secrets.clone());
        {
            let store = Store::open(&path).unwrap();
            store.save_account(&account).unwrap();
            let inbox: Mailbox =
                serde_json::from_value(serde_json::json!({"id": "in", "name": "Inbox", "role": "inbox"})).unwrap();
            store.replace_mailboxes(account.id, &[inbox]).unwrap();
            let email = |id: &str| -> Email {
                serde_json::from_value(serde_json::json!({
                    "id": id, "threadId": id, "mailboxIds": {"in": true}, "receivedAt": "2026-12-20T10:00:00Z"
                }))
                .unwrap()
            };
            store.save_emails(account.id, &[email("due"), email("later")], false).unwrap();
            let kastell = kastell(store);
            kastell.snooze(&account, &threads(&["due"]), at("2020-01-01T08:00:00")).unwrap();
            kastell.snooze(&account, &threads(&["later"]), at(LATER)).unwrap();
        }
        let core = Arc::new(kastell(Store::open(&path).unwrap()));
        let engine = SyncEngine::new(core.clone(), tokio::runtime::Handle::current());
        let mut events = engine.subscribe();
        let returned = async {
            while !matches!(events.recv().await.unwrap(), SyncEvent::Returned { account: id } if id == account.id) {}
        };
        tokio::time::timeout(Duration::from_secs(30), returned).await.expect("it comes back");
        let back = core.take_returned().unwrap();
        assert_eq!(back.iter().map(Snoozed::thread_id).collect::<Vec<_>>(), ["due"]);
        assert_eq!(core.snoozed(account.id).unwrap().len(), 1);

        (engine, core, account)
    }

    /// A round of the sync ends what another program ended.
    #[tokio::test]
    async fn the_sync_follows_other_programs() {
        let (server, kastell, account) = inbox().await;
        kastell.sync_changes(&account).await.unwrap();
        kastell.snooze(&account, &threads(&["b@example.org"]), at(LATER)).unwrap();
        let core = Arc::new(kastell);
        let engine = SyncEngine::new(core.clone(), tokio::runtime::Handle::current());
        let mut events = engine.subscribe();
        let mut round = async || {
            let mail = async {
                loop {
                    if let SyncEvent::Mail { changed, .. } = events.recv().await.unwrap() {
                        return changed;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(20), mail).await.expect("a round")
        };
        engine.start(&account);
        round().await;
        assert!(!core.has_unchecked_snoozed(account.id).unwrap() && core.snoozed(account.id).unwrap().len() == 1);
        server.change("INBOX", |inbox| drop(inbox.mails.remove(2)));
        engine.sync_now(account.id);
        assert!(round().await, "the list is loaded again");
        assert!(core.snoozed(account.id).unwrap().is_empty());
    }
}
