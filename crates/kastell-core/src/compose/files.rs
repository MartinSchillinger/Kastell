//! The files behind the attachments of drafts, as far as Kastell has them
//! in memory: those for servers without a place for loose files (IMAP and
//! Microsoft Graph), and those of encrypted messages.
//!
//! A file belongs to the drafts that name it. Every copy of a draft (the
//! compose pane's, that of a save under way, the one "Undo send" goes back
//! to) shares it, and it goes from memory with the last of them. So nobody
//! has to say when a file is no longer needed, and none goes too early.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{Attachment, Draft};
use crate::account::AccountId;

/// The prefix of blob ids of files that no server has.
const PREFIX: &str = "upload:";

#[derive(Default)]
struct Content {
    data: OnceLock<Vec<u8>>,
    /// The blob on the account's server made from this file.
    on_server: Mutex<Option<String>>,
}

/// The content of an attachment, if it is in memory. Copies share it, also
/// when it is filled later.
#[derive(Clone, Default)]
pub struct AttachmentFile(Arc<Content>);

impl AttachmentFile {
    pub fn content(&self) -> Option<&[u8]> {
        self.0.data.get().map(Vec::as_slice)
    }

    /// Keeps the content for every copy of the attachment, unless it is
    /// there already.
    pub(crate) fn fill(&self, data: Vec<u8>) {
        self.0.data.get_or_init(|| data);
    }

    pub(crate) fn server_copy(&self) -> Option<String> {
        self.0.on_server.lock().expect("server copy").clone()
    }

    pub(crate) fn set_server_copy(&self, blob_id: Option<String>) {
        *self.0.on_server.lock().expect("server copy") = blob_id;
    }
}

/// The blob id says which content it is; whether it is in memory makes no
/// difference.
impl PartialEq for AttachmentFile {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for AttachmentFile {}

impl std::fmt::Debug for AttachmentFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AttachmentFile({:?} bytes)", self.content().map(<[u8]>::len))
    }
}

impl Attachment {
    /// A file that only this device has, with an id of its own.
    pub fn from_data(data: Vec<u8>, name: impl Into<String>, media_type: impl Into<String>) -> Self {
        let blob_id = format!("{PREFIX}{}", uuid::Uuid::new_v4());
        let attachment = Self::new(blob_id, name, media_type, data.len() as u64);
        attachment.file.fill(data);
        attachment
    }
}

impl Draft {
    /// Gives the attachments the content of `files` with the same ids.
    pub fn take_files(&mut self, files: Vec<Attachment>) {
        for given in files {
            for attachment in self.attachments.iter_mut().filter(|a| a.blob_id == given.blob_id) {
                attachment.file = given.file.clone();
            }
        }
    }
}

/// Whether no server can have the file.
pub(crate) fn is_only_here(blob_id: &str) -> bool {
    blob_id.starts_with(PREFIX)
}

/// The files drafts have in memory, so that a draft read from the database
/// or opened again finds them. It keeps none of them there itself.
#[derive(Default)]
pub(crate) struct OpenFiles(Mutex<HashMap<(AccountId, String), Weak<Content>>>);

impl OpenFiles {
    /// Lets a draft share the files other copies of it have.
    pub fn share(&self, account: AccountId, draft: &mut Draft) {
        let mut open = self.0.lock().expect("open files");
        open.retain(|_, file| file.strong_count() > 0);
        for attachment in &mut draft.attachments {
            // Ids for blobs are not unique among accounts.
            let id = (account, attachment.blob_id.clone());
            match open.get(&id).and_then(Weak::upgrade).map(AttachmentFile) {
                Some(shared) if shared.content().is_some() || attachment.file.content().is_none() => {
                    attachment.file = shared;
                }
                _ => {
                    open.insert(id, Arc::downgrade(&attachment.file.0));
                }
            }
        }
    }

    /// How many bytes of files are in memory.
    pub fn bytes(&self) -> u64 {
        let open = self.0.lock().expect("open files");
        let files = open.values().filter_map(Weak::upgrade).map(AttachmentFile);
        files.filter_map(|file| file.content().map(|data| data.len() as u64)).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(attachments: Vec<Attachment>) -> Draft {
        Draft { attachments, ..Draft::default() }
    }

    #[test]
    fn a_file_goes_with_its_last_draft() {
        let (open, account) = (OpenFiles::default(), AccountId::new());
        let mut first = draft(vec![Attachment::from_data(vec![1; 10], "a", "text/plain")]);
        open.share(account, &mut first);
        // As from the database: the id is all it has.
        let stored: Draft = serde_json::from_str(&serde_json::to_string(&first).unwrap()).unwrap();
        assert_eq!((&stored, stored.attachments[0].file.content()), (&first, None));
        let mut second = stored.clone();
        open.share(account, &mut second);
        assert_eq!(second.attachments[0].file.content(), Some(&[1; 10][..]));
        drop(first);
        assert_eq!(open.bytes(), 10);
        drop(second);
        assert_eq!(open.bytes(), 0);
        let mut late = stored;
        open.share(account, &mut late);
        assert_eq!(late.attachments[0].file.content(), None);
    }

    /// IMAP servers count their messages, so two accounts may well have the
    /// same id for different files.
    #[test]
    fn accounts_do_not_share_files() {
        let open = OpenFiles::default();
        let named = || draft(vec![Attachment::new("1:7.1.INBOX", "a", "text/plain", 1)]);
        let (mut ada, mut bea, bea_account) = (named(), named(), AccountId::new());
        open.share(AccountId::new(), &mut ada);
        ada.attachments[0].file.fill(vec![1]);
        open.share(bea_account, &mut bea);
        assert_eq!(bea.attachments[0].file.content(), None);
        // Filled later, it is there for the copies made before.
        let copy = bea.clone();
        bea.attachments[0].file.fill(vec![2]);
        assert_eq!(copy.attachments[0].file.content(), Some(&[2][..]));
    }
}
