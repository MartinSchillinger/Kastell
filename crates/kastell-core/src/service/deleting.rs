//! Deleting conversations, and bringing them back from the trash.

use super::*;
use crate::backend::imap::convert::MessageRef;
use crate::model::RenamedMailboxes;

/// What became of conversations that were deleted.
#[derive(Debug, Clone)]
pub enum Deleted {
    /// They are in the trash and can be brought back.
    ToTrash(Trashed),
    /// So many messages were deleted for good.
    ForGood(usize),
}

impl Deleted {
    /// How many messages were deleted.
    pub fn count(&self) -> usize {
        match self {
            Self::ToTrash(trashed) => trashed.messages.len(),
            Self::ForGood(count) => *count,
        }
    }
}

/// Messages that were moved to the trash together.
#[derive(Debug, Clone)]
pub struct Trashed {
    from: String,
    trash: String,
    messages: Vec<TrashedMessage>,
}

#[derive(Debug, Clone)]
struct TrashedMessage {
    /// Its id before it was moved.
    id: String,
    thread_id: String,
    message_id: Option<Vec<String>>,
}

impl TrashedMessage {
    /// Whether an IMAP server gave the message a new id in the trash. The
    /// id names the folder there.
    fn has_new_id(&self) -> bool {
        MessageRef::parse(&self.id).is_some()
    }

    fn can_be_found(&self) -> bool {
        !self.has_new_id() || self.message_id.as_ref().is_some_and(|ids| !ids.is_empty())
    }
}

impl Trashed {
    /// Whether [`Kastell::restore`] can find any of the messages again. On
    /// IMAP that takes a Message-ID, which nearly every message has.
    pub fn can_be_restored(&self) -> bool {
        self.messages.iter().any(TrashedMessage::can_be_found)
    }

    /// How many messages were moved.
    pub fn count(&self) -> usize {
        self.messages.len()
    }

    /// The folders may have new ids, after they or one above them were moved
    /// or renamed.
    pub fn follow(&mut self, ids: &RenamedMailboxes) {
        for folder in [&mut self.from, &mut self.trash] {
            if let Some(new) = ids.get(folder) {
                folder.clone_from(new);
            }
        }
    }

    /// The deleted messages among those in `folder`.
    fn find(&self, folder: &str, messages: &[Email]) -> Vec<Email> {
        let mut found: Vec<Email> = Vec::new();
        for message in self.messages.iter().filter(|m| m.can_be_found()) {
            let free = messages.iter().filter(|e| e.is_in(folder) && !found.iter().any(|f| f.id == e.id));
            let same = if message.has_new_id() {
                // There may be an older copy. The one that was moved last has
                // the highest number.
                free.filter(|e| e.message_id == message.message_id)
                    .max_by_key(|e| MessageRef::parse(&e.id).map(|id| id.uid))
            } else {
                free.into_iter().find(|e| e.id == message.id)
            };
            found.extend(same.cloned());
        }
        found
    }
}

impl Kastell {
    /// Moves conversations to the trash. In the trash they are deleted for good.
    pub async fn delete_threads(&self, account: &Account, thread_ids: &[String], from: &str) -> Result<Deleted> {
        let trash = self.mailbox_with_role(account, MailboxRole::Trash).await?;
        if from != trash {
            let moved = self.move_members(account, thread_ids, from, &trash).await?;
            let messages = moved
                .into_iter()
                .map(|e| TrashedMessage { id: e.id, thread_id: e.thread_id, message_id: e.message_id })
                .collect();
            return Ok(Deleted::ToTrash(Trashed { from: from.to_owned(), trash, messages }));
        }
        let mail = self.mail(account).await?;
        let destroyed = async {
            let members = mail.thread_members_in(thread_ids, &trash).await?;
            self.found_leaving(account.id, from, thread_ids, &members);
            let ids: Vec<String> = members.into_iter().map(|e| e.id).collect();
            mail.destroy_emails(&ids).await?;
            Ok(ids.len())
        };
        let count = self.or_reload(account, destroyed.await).await?;
        self.store().remove_from_listing(account.id, from, thread_ids)?;
        Ok(Deleted::ForGood(count))
    }

    /// Brings messages back from the trash to the folder they were deleted
    /// from. Returns how many are there again: fewer than were deleted if
    /// some are no longer in the trash. After an error it can be tried again.
    pub async fn restore(&self, account: &Account, trashed: &Trashed) -> Result<usize> {
        let _working = self.changing_mail.begin();
        let mut thread_ids: Vec<String> = trashed.messages.iter().map(|m| m.thread_id.clone()).collect();
        thread_ids.sort();
        thread_ids.dedup();
        let mail = self.mail(account).await?;
        let restored = async {
            let in_trash = mail.thread_members_in(&thread_ids, &trashed.trash).await?;
            let found = trashed.find(&trashed.trash, &in_trash);
            let mut back = found.len();
            if back < trashed.messages.len() {
                // Another device or an attempt that was cut off may have
                // brought some back already.
                let members = mail.thread_members_in(&thread_ids, &trashed.from).await?;
                back += trashed.find(&trashed.from, &members).len();
            }
            mail.move_emails(&found, &trashed.trash, &trashed.from).await?;
            Ok((found, in_trash.len(), back))
        };
        let (found, in_trash, back) = self.or_reload(account, restored.await).await?;
        self.arrived(account.id, &trashed.from, &found);
        // The trash may have had more of the conversations before.
        if found.len() == in_trash {
            self.store().remove_from_listing(account.id, &trashed.trash, &thread_ids)?;
        }
        Ok(back.min(trashed.count()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::mail::tests::imap_kastell;
    use super::*;
    use crate::backend::imap::test_server::{Folder, TestServer};

    async fn delete(kastell: &Kastell, account: &Account, threads: &[&str]) -> Trashed {
        let threads: Vec<String> = threads.iter().map(|&t| t.to_owned()).collect();
        match kastell.delete_threads(account, &threads, "INBOX").await.unwrap() {
            Deleted::ToTrash(trashed) => trashed,
            Deleted::ForGood(_) => panic!("not deleted from the trash"),
        }
    }

    /// IMAP gives a message a new id in the trash. What was in the trash
    /// before stays there, even an answer in the same conversation.
    #[tokio::test]
    async fn brings_back_only_what_was_deleted() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| {
            inbox.add("a", Some("a@example.org"), &[]);
            inbox.add_answer("Re: a", "a2@example.org", "References: <a@example.org>");
            inbox.add("b", Some("b@example.org"), &[]);
            inbox.add("c", Some("c@example.org"), &[]);
        });
        server.change("Trash", |trash| {
            trash.add("older copy", Some("b@example.org"), &[]);
            trash.add_answer("older answer", "a0@example.org", "References: <a@example.org>");
        });
        let (kastell, account) = imap_kastell(&server).await;
        let trashed = delete(&kastell, &account, &["a@example.org", "b@example.org"]).await;
        assert_eq!((trashed.count(), trashed.can_be_restored()), (3, true));
        assert_eq!(server.subjects("INBOX"), ["c"]);

        assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 3);
        let mut inbox = server.subjects("INBOX");
        inbox.sort();
        assert_eq!(inbox, ["Re: a", "a", "b", "c"]);
        assert_eq!(server.subjects("Trash"), ["older copy", "older answer"]);
    }

    #[tokio::test]
    async fn says_how_many_are_no_longer_in_the_trash() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| {
            inbox.add("a", Some("a@example.org"), &[]);
            inbox.add("b", Some("b@example.org"), &[]);
        });
        let (kastell, account) = imap_kastell(&server).await;
        let trashed = delete(&kastell, &account, &["a@example.org", "b@example.org"]).await;
        // Another device deleted one of them for good.
        server.change("Trash", |trash| trash.mails.retain(|mail| !mail.raw.contains("<a@example.org>")));
        assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 1);
        assert_eq!(server.subjects("INBOX"), ["b"]);
        assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 1, "it is back already");
        assert_eq!(server.subjects("INBOX"), ["b"]);
    }

    /// On IMAP a folder that was renamed or moved has a new id.
    #[tokio::test]
    async fn brings_messages_back_to_a_renamed_folder() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.state().folders.insert("Work".into(), Folder::new(7));
        server.change("Work", |work| work.add("a", Some("a@example.org"), &[]));
        let (kastell, account) = imap_kastell(&server).await;
        let threads = ["a@example.org".to_owned()];
        let deleted = kastell.delete_threads(&account, &threads, "Work").await.unwrap();
        let Deleted::ToTrash(mut trashed) = deleted else { panic!("deleted for good") };
        let renamed = kastell.rename_mailbox(&account, "Work", "Job").await.unwrap();
        trashed.follow(&renamed.ids);
        assert_eq!(kastell.restore(&account, &trashed).await.unwrap(), 1);
        assert_eq!(server.subjects("Job"), ["a"]);
    }

    #[tokio::test]
    async fn offers_nothing_it_cannot_do() {
        let server = TestServer::start("UIDPLUS MOVE").await;
        server.change("INBOX", |inbox| inbox.add("no id", None, &[]));
        let (kastell, account) = imap_kastell(&server).await;
        let list = kastell.sync_listing(&account, "INBOX", 50).await.unwrap();
        let trashed = delete(&kastell, &account, &[&list[0].email.thread_id]).await;
        assert_eq!((trashed.count(), trashed.can_be_restored()), (1, false));

        let list = kastell.sync_listing(&account, "Trash", 50).await.unwrap();
        let threads = [list[0].email.thread_id.clone()];
        let deleted = kastell.delete_threads(&account, &threads, "Trash").await.unwrap();
        assert!(matches!(deleted, Deleted::ForGood(1)), "{deleted:?}");
    }
}
