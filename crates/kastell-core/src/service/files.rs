//! The account's file storage on the server (JMAP FileNode): the folders
//! and files are cached without their content and kept up to date through
//! changes, like mail. Content is fetched when a file is opened, saved or
//! attached.

use std::path::Path;

use super::*;
use crate::model::{FileNode, OnExists};

/// The sync state key of the file storage.
const FILES_STATE: &str = "FileNode";

impl Kastell {
    /// Whether the account has file storage on its server: JMAP accounts
    /// whose server offers it (Stalwart does). Folders other users share
    /// have none of their own.
    pub async fn has_files(&self, account: &Account) -> Result<bool> {
        if !account.is_jmap() || account.is_shared() {
            return Ok(false);
        }
        Ok(self.connect(account).await?.has_files())
    }

    /// The cached folders and files of an account.
    pub fn cached_files(&self, account: AccountId) -> Result<Vec<FileNode>> {
        self.reads().files(account)
    }

    /// Brings the cached folders and files up to date and returns whether
    /// anything changed.
    pub async fn sync_files(&self, account: &Account) -> Result<bool> {
        let client = self.connect(account).await?;
        let Some(mut state) = self.store().sync_state(account.id, FILES_STATE)? else {
            let (files, state) = client.all_files().await?;
            let store = self.store();
            store.replace_files(account.id, &files)?;
            store.set_sync_state(account.id, FILES_STATE, Some(&state))?;
            return Ok(true);
        };
        let mut changed = false;
        loop {
            let changes = match client.file_changes(&state, 500).await {
                Err(Error::Jmap { kind, .. }) if kind == "cannotCalculateChanges" => {
                    self.store().set_sync_state(account.id, FILES_STATE, None)?;
                    return Box::pin(self.sync_files(account)).await;
                }
                other => other?,
            };
            {
                let store = self.store();
                store.update_files(account.id, &changes.changed, &changes.destroyed)?;
                store.set_sync_state(account.id, FILES_STATE, Some(&changes.new_state))?;
            }
            changed |= !changes.changed.is_empty() || !changes.destroyed.is_empty();
            state = changes.new_state;
            if !changes.has_more {
                return Ok(changed);
            }
        }
    }

    /// Creates a folder in `parent` (`None` at the top).
    pub async fn create_file_folder(&self, account: &Account, parent: Option<&str>, name: &str) -> Result<FileNode> {
        let folder = self.connect(account).await?.create_folder(parent, name.trim()).await?;
        self.sync_files(account).await?;
        Ok(folder)
    }

    /// Stores `data` as a file named `name` in `parent`.
    pub async fn upload_file(
        &self,
        account: &Account,
        parent: Option<&str>,
        name: &str,
        data: Vec<u8>,
        on_exists: OnExists,
    ) -> Result<FileNode> {
        let media_type = media_type_for(name).to_owned();
        let client = self.connect(account).await?;
        let blob = client.upload_file_content(data, &media_type).await?;
        let file = client.create_file(parent, name, &blob.blob_id, &media_type, on_exists).await?;
        self.sync_files(account).await?;
        Ok(file)
    }

    /// Stores a file from this computer in `parent`, under its own name.
    pub async fn upload_file_from(
        &self,
        account: &Account,
        parent: Option<&str>,
        path: &Path,
        on_exists: OnExists,
    ) -> Result<FileNode> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::Io(std::io::Error::other("the file has no name")))?
            .to_owned();
        let data = tokio::fs::read(path).await?;
        self.upload_file(account, parent, &name, data, on_exists).await
    }

    /// Gives a file or folder a new name.
    pub async fn rename_file(&self, account: &Account, id: &str, name: &str) -> Result<()> {
        self.connect(account).await?.update_file(id, Some(name.trim()), None).await?;
        self.sync_files(account).await.map(|_| ())
    }

    /// Moves files and folders into `parent` (`None` for the top).
    pub async fn move_files(&self, account: &Account, ids: &[String], parent: Option<&str>) -> Result<()> {
        let client = self.connect(account).await?;
        for id in ids {
            if Some(id.as_str()) != parent {
                client.update_file(id, None, Some(parent)).await?;
            }
        }
        self.sync_files(account).await.map(|_| ())
    }

    /// Deletes files and folders, folders with everything in them.
    pub async fn delete_files(&self, account: &Account, ids: &[String]) -> Result<()> {
        self.connect(account).await?.delete_files(ids).await?;
        self.sync_files(account).await.map(|_| ())
    }

    /// Files and folders whose name or content contains `text`, as the
    /// server finds them (Stalwart also reads PDF and office files).
    pub async fn search_files(&self, account: &Account, text: &str, limit: usize) -> Result<Vec<FileNode>> {
        let client = self.connect(account).await?;
        let ids = client.search_files(text.trim(), limit).await?;
        let cached = self.cached_files(account.id)?;
        let missing: Vec<String> = ids.iter().filter(|id| !cached.iter().any(|f| &f.id == *id)).cloned().collect();
        let fetched = client.files(&missing).await?;
        Ok(ids.iter().filter_map(|id| cached.iter().chain(fetched.iter()).find(|f| &f.id == id).cloned()).collect())
    }

    /// The content of a file.
    pub async fn file_content(&self, account: &Account, file: &FileNode) -> Result<Vec<u8>> {
        self.connect(account).await?.file_content(file).await
    }

    /// Writes the content of a file to `path` on this computer.
    pub async fn download_file(&self, account: &Account, file: &FileNode, path: &Path) -> Result<()> {
        self.connect(account).await?.download_file(file, path).await
    }

    /// Stores an attachment of a message as a file in `parent`, on the
    /// server, without downloading it: the blob stays where it is.
    pub async fn save_attachment_to_files(
        &self,
        account: &Account,
        attachment: &Attachment,
        parent: Option<&str>,
    ) -> Result<FileNode> {
        let client = self.connect(account).await?;
        let name = if attachment.name.trim().is_empty() { "Anhang" } else { attachment.name.trim() };
        let file =
            client.create_file(parent, name, &attachment.blob_id, &attachment.media_type, OnExists::Rename).await?;
        self.sync_files(account).await?;
        Ok(file)
    }

    /// A file of the storage as an attachment for a draft of the same
    /// account: its content is not downloaded or uploaded again.
    pub fn file_as_attachment(&self, file: &FileNode) -> Result<Attachment> {
        let blob_id = file.blob_id.clone().ok_or_else(|| Error::Jmap {
            kind: "notFound".into(),
            description: format!("{} is a folder", file.name),
        })?;
        Ok(Attachment { blob_id, name: file.name.clone(), media_type: file.media_type().to_owned(), size: file.size })
    }
}
