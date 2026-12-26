//! Messages Kastell holds back for "Undo send" itself, until they are sent.

use rusqlite::{OptionalExtension, params};

use super::Store;
use crate::Result;
use crate::account::AccountId;
use crate::backend::HeldMessage;

/// A message that waits to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub id: String,
    pub account: AccountId,
    pub subject: String,
    pub message: HeldMessage,
    /// When it is sent, or tried again (Unix milliseconds).
    pub send_at: i64,
    /// How often the server was not reached.
    pub attempts: u32,
}

/// What became of a message that could not be sent as planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendProblem {
    /// The server cannot be reached; Kastell keeps trying.
    Delayed,
    /// It was not sent. It is still in drafts.
    Failed,
    /// Nobody knows whether it was sent. It is still in drafts.
    Unclear,
}

/// A message the user should hear about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Undelivered {
    pub account: AccountId,
    pub subject: String,
    pub problem: SendProblem,
    /// What the server said, if anything.
    pub details: String,
}

pub(super) fn account_id(text: &str) -> Result<AccountId> {
    let id = uuid::Uuid::parse_str(text)
        .map_err(|e| crate::Error::Database(rusqlite::Error::ToSqlConversionFailure(Box::new(e))))?;
    Ok(AccountId(id))
}

impl Store {
    pub fn add_to_outbox(&self, entry: &OutboxEntry) -> Result<()> {
        self.conn.execute(
            "INSERT INTO outbox (id, account_id, subject, copy, envelope, raw, send_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                entry.id,
                entry.account.to_string(),
                entry.subject,
                entry.message.copy,
                entry.message.envelope,
                entry.message.raw,
                entry.send_at
            ],
        )?;
        Ok(())
    }

    /// Takes a message back before it is sent; `false` if it is too late.
    pub fn take_back(&self, id: &str) -> Result<bool> {
        Ok(self.conn.execute("DELETE FROM outbox WHERE id = ?1 AND state = 'waiting'", [id])? > 0)
    }

    /// The messages to send by `now`.
    pub fn due_in_outbox(&self, now: i64) -> Result<Vec<String>> {
        let mut statement =
            self.conn.prepare("SELECT id FROM outbox WHERE state = 'waiting' AND send_at <= ?1 ORDER BY send_at")?;
        Ok(statement.query_map([now], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// When the next message is to be sent.
    pub fn next_in_outbox(&self) -> Result<Option<i64>> {
        Ok(self.conn.query_row("SELECT min(send_at) FROM outbox WHERE state = 'waiting'", [], |row| row.get(0))?)
    }

    /// Marks a waiting message as being sent and returns it. `None` if it
    /// was taken back, or another Kastell on the same database has it.
    pub fn claim_in_outbox(&self, id: &str, now: i64) -> Result<Option<OutboxEntry>> {
        // If it cannot be read, it stays waiting.
        let tx = self.write()?;
        let claimed = tx.execute(
            "UPDATE outbox SET state = 'sending', claimed_at = ?2 WHERE id = ?1 AND state = 'waiting'",
            params![id, now],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        let row = tx
            .query_row(
                "SELECT account_id, subject, copy, envelope, raw, send_at, attempts FROM outbox WHERE id = ?1",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get(1)?,
                        HeldMessage { copy: row.get(2)?, envelope: row.get(3)?, raw: row.get(4)? },
                        row.get(5)?,
                        row.get(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((account, subject, message, send_at, attempts)) = row else { return Ok(None) };
        let account = account_id(&account)?;
        tx.commit()?;
        Ok(Some(OutboxEntry { id: id.to_owned(), account, subject, message, send_at, attempts }))
    }

    pub fn remove_from_outbox(&self, id: &str) -> Result<()> {
        self.conn.execute("DELETE FROM outbox WHERE id = ?1", [id])?;
        Ok(())
    }

    /// The server was not reached: tries again at `send_at`.
    pub fn retry_in_outbox(&self, id: &str, send_at: i64, details: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET state = 'waiting', send_at = ?2, attempts = attempts + 1, details = ?3 WHERE id = ?1",
            params![id, send_at, details],
        )?;
        Ok(())
    }

    /// Notes a message that goes to the server right now, without waiting
    /// here first.
    pub fn note_sending(&self, id: &str, account: AccountId, subject: &str, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO outbox (id, account_id, subject, copy, envelope, send_at, state, claimed_at)
             VALUES (?1, ?2, ?3, '', '', ?4, 'sending', ?4)",
            params![id, account.to_string(), subject, now],
        )?;
        Ok(())
    }

    /// Gives up on a message; it stays until the user has heard of it.
    pub fn give_up_in_outbox(&self, id: &str, unclear: bool, details: &str) -> Result<()> {
        let state = if unclear { "unclear" } else { "failed" };
        self.conn.execute(
            "UPDATE outbox SET state = ?2, details = ?3, raw = NULL WHERE id = ?1",
            params![id, state, details],
        )?;
        Ok(())
    }

    /// Messages whose sending began before `before` and never ended, as
    /// after a crash. Nobody knows whether they were sent.
    pub fn interrupted_in_outbox(&self, before: i64) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare("SELECT id FROM outbox WHERE state = 'sending' AND claimed_at < ?1")?;
        Ok(statement.query_map([before], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Sends messages that wait for their undo time now.
    pub fn end_undo_time(&self, now: i64) -> Result<()> {
        self.conn.execute(
            "UPDATE outbox SET send_at = ?1 WHERE state = 'waiting' AND attempts = 0 AND send_at > ?1",
            [now],
        )?;
        Ok(())
    }

    /// Tries the delayed messages of an account again now; `true` if there
    /// are any.
    pub fn retry_delayed(&self, account: AccountId, now: i64) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE outbox SET send_at = ?2 WHERE account_id = ?1 AND state = 'waiting' AND attempts > 0",
            params![account.to_string(), now],
        )?;
        Ok(changed > 0)
    }

    /// Whether messages wait for their first try.
    pub fn waits_for_undo_time(&self) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox WHERE state = 'waiting' AND attempts = 0)",
            [],
            |row| row.get(0),
        )?)
    }

    /// The messages the user has not heard about yet; each is returned once
    /// for every problem.
    pub fn take_undelivered(&self) -> Result<Vec<Undelivered>> {
        let tx = self.write()?;
        let rows: Vec<(String, String, String, String)> = tx
            .prepare(
                "SELECT account_id, subject, state, coalesce(details, '') FROM outbox
                 WHERE state IN ('failed', 'unclear') OR state = 'waiting' AND attempts > 0 AND NOT reported
                 ORDER BY send_at",
            )?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;
        tx.execute("DELETE FROM outbox WHERE state IN ('failed', 'unclear')", [])?;
        tx.execute("UPDATE outbox SET reported = 1 WHERE state = 'waiting' AND attempts > 0", [])?;
        tx.commit()?;
        rows.into_iter()
            .map(|(account, subject, state, details)| {
                let problem = match state.as_str() {
                    "failed" => SendProblem::Failed,
                    "unclear" => SendProblem::Unclear,
                    _ => SendProblem::Delayed,
                };
                Ok(Undelivered { account: account_id(&account)?, subject, problem, details })
            })
            .collect()
    }
}
