//! Attachments of drafts, for servers without a place for loose files
//! (IMAP and Microsoft Graph).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use super::imap::convert::parse_blob_id;
use crate::compose::Draft;
use crate::model::UploadedBlob;

/// The prefix of blob ids of uploaded attachments.
const PREFIX: &str = "upload:";

/// Files Kastell keeps for this session, by blob id. All backends share
/// them, so that they outlive a connection.
#[derive(Clone, Default)]
pub struct Uploads(Arc<Mutex<HashMap<String, Arc<[u8]>>>>);

impl Uploads {
    fn files(&self) -> MutexGuard<'_, HashMap<String, Arc<[u8]>>> {
        self.0.lock().expect("uploads")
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
