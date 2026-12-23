//! Drafts that are not on their server yet.

use rusqlite::{OptionalExtension, Row, params};

use super::outbox::account_id;
use super::{DataKind, Store, unreadable};
use crate::Result;
use crate::account::AccountId;
use crate::compose::{Attachment, Draft};

/// A draft as this device has it, newer than what the server has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDraft {
    pub id: String,
    pub account: AccountId,
    pub draft: Draft,
    /// Grows with every change.
    pub revision: i64,
}

type Columns = (String, String, String, i64);

fn columns(row: &Row<'_>) -> rusqlite::Result<Columns> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}

fn local_draft((id, account, draft, revision): Columns) -> Result<LocalDraft> {
    Ok(LocalDraft { id, account: account_id(&account)?, draft: serde_json::from_str(&draft)?, revision })
}

impl Store {
    /// Saves a draft on this device, with the attachments in `files` that
    /// are in memory; those saved before stay.
    pub fn save_local_draft(&self, id: &str, account: AccountId, draft: &Draft, files: &[&Attachment]) -> Result<()> {
        let tx = self.write()?;
        tx.execute(
            "INSERT INTO local_drafts (id, account_id, draft, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET draft = ?3, updated_at = ?4, revision = revision + 1",
            params![id, account.to_string(), serde_json::to_string(draft)?, jiff::Timestamp::now().as_millisecond()],
        )?;
        for file in files {
            let Some(data) = file.file.content() else { continue };
            tx.execute(
                "INSERT OR IGNORE INTO local_draft_files (draft_id, blob_id, data) VALUES (?1, ?2, ?3)",
                params![id, file.blob_id, data],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The content of an attachment saved with a draft.
    pub fn local_draft_file(&self, id: &str, blob_id: &str) -> Result<Option<Vec<u8>>> {
        let sql = "SELECT data FROM local_draft_files WHERE draft_id = ?1 AND blob_id = ?2";
        Ok(self.conn.query_row(sql, [id, blob_id], |row| row.get(0)).optional()?)
    }

    /// The ids of the attachments saved with a draft.
    pub fn local_draft_file_ids(&self, id: &str) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare("SELECT blob_id FROM local_draft_files WHERE draft_id = ?1")?;
        Ok(statement.query_map([id], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn local_draft(&self, id: &str) -> Result<Option<LocalDraft>> {
        self.conn
            .query_row("SELECT id, account_id, draft, revision FROM local_drafts WHERE id = ?1", [id], columns)
            .optional()?
            .map(local_draft)
            .transpose()
    }

    /// Every draft kept on this device that can be read, the newest first.
    pub fn local_drafts(&self) -> Result<Vec<LocalDraft>> {
        let mut statement =
            self.conn.prepare("SELECT id, account_id, draft, revision FROM local_drafts ORDER BY updated_at DESC")?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?, unreadable::data(row, 2), row.get(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut drafts = Vec::new();
        for (id, account, draft, revision) in rows {
            let Some(draft) = self.local(DataKind::Drafts, draft) else { continue };
            drafts.push(LocalDraft { id, account: account_id(&account)?, draft, revision });
        }
        Ok(drafts)
    }

    /// The server has `revision` of a draft now, as `saved_as`. If that is
    /// still the latest, the draft need not stay on this device; returns
    /// whether that is so.
    pub fn local_draft_uploaded(&self, id: &str, revision: i64, saved_as: &str) -> Result<bool> {
        let tx = self.write()?;
        let current =
            tx.execute("DELETE FROM local_drafts WHERE id = ?1 AND revision = ?2", params![id, revision])? > 0;
        if !current {
            tx.execute(
                "UPDATE local_drafts SET draft = json_set(draft, '$.saved_as', ?2) WHERE id = ?1",
                params![id, saved_as],
            )?;
        }
        tx.commit()?;
        Ok(current)
    }

    pub fn delete_local_draft(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM local_drafts WHERE id = ?1", [id])?;
        Ok(())
    }
}
