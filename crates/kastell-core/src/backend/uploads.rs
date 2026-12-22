//! Attachments of drafts that no server has: those for servers without a
//! place for loose files (IMAP and Microsoft Graph), and those of encrypted
//! messages.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::imap::convert::parse_blob_id;
use crate::account::AccountId;
use crate::compose::Draft;
use crate::model::UploadedBlob;

/// The prefix of blob ids of uploaded attachments.
const PREFIX: &str = "upload:";

/// Files Kastell keeps for this session, by blob id. All backends share
/// them, so that they outlive a connection.
#[derive(Clone, Default)]
pub struct Uploads {
    files: Arc<Mutex<HashMap<String, Arc<[u8]>>>>,
    /// The blobs on the servers of accounts made from these files.
    on_server: Arc<Mutex<HashMap<(AccountId, String), String>>>,
}

impl Uploads {
    fn files(&self) -> MutexGuard<'_, HashMap<String, Arc<[u8]>>> {
        self.files.lock().expect("uploads")
    }

    /// Takes a file and gives it an id.
    pub fn add(&self, data: Vec<u8>, media_type: &str) -> UploadedBlob {
        let blob_id = format!("{PREFIX}{}", uuid::Uuid::new_v4());
        let size = data.len() as u64;
        self.keep(&blob_id, data);
        UploadedBlob { blob_id, media_type: media_type.to_owned(), size }
    }

    pub fn keep(&self, blob_id: &str, data: Vec<u8>) {
        self.files().insert(blob_id.to_owned(), data.into());
    }

    pub fn get(&self, blob_id: &str) -> Option<Arc<[u8]>> {
        self.files().get(blob_id).cloned()
    }

    /// Keeps the content of a server's blob, so that it is not downloaded
    /// for every save of a draft.
    pub fn keep_download(&self, account: AccountId, blob_id: &str, data: &[u8]) {
        self.keep(&format!("{account}/{blob_id}"), data.to_vec());
    }

    /// The content of a blob, if this session has it already.
    pub fn content(&self, account: AccountId, blob_id: &str) -> Option<Arc<[u8]>> {
        self.get(blob_id).or_else(|| self.get(&format!("{account}/{blob_id}")))
    }

    /// The blob an account's server has for a file of this session.
    pub fn server_copy(&self, account: AccountId, blob_id: &str) -> Option<String> {
        self.on_server.lock().expect("uploads").get(&(account, blob_id.to_owned())).cloned()
    }

    pub fn set_server_copy(&self, account: AccountId, blob_id: &str, on_server: String) {
        self.on_server.lock().expect("uploads").insert((account, blob_id.to_owned()), on_server);
    }

    /// Servers delete blobs that no message uses after a while: after a
    /// failure, the files are uploaded again.
    pub fn forget_server_copies(&self, account: AccountId) {
        self.on_server.lock().expect("uploads").retain(|(owner, _), _| *owner != account);
    }

    /// Whether only this session can have the file, and no server.
    pub fn is_upload(blob_id: &str) -> bool {
        blob_id.starts_with(PREFIX)
    }

    /// Keeps a file of a draft that is about to be saved again if it comes
    /// from the draft's old copy: that one is deleted, and the draft goes
    /// on naming the file by it.
    pub fn keep_from_old_copy(&self, draft: &Draft, blob_id: &str, data: &[u8]) {
        if draft.saved_as.as_deref().is_some_and(|old| parse_blob_id(blob_id).0 == old) {
            self.keep(blob_id, data.to_vec());
        }
    }
}
