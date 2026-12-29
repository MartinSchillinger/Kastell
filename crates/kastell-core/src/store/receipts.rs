//! What became of the read receipts messages asked for.
//!
//! The server keeps that too where it can (`$MDNSent`), but not every IMAP
//! server takes such a flag, and a receipt must not go out twice.

use rusqlite::{OptionalExtension, params};

use super::Store;
use crate::Result;
use crate::account::AccountId;

/// What became of a request for a read receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptState {
    /// It is being sent since this time, in milliseconds.
    Sending(i64),
    Sent,
    /// The user does not want to send it.
    Declined,
    /// It could not be sent, or nobody knows whether it was. Only the user
    /// may try it again.
    Failed,
}

impl ReceiptState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sending(_) => "sending",
            Self::Sent => "sent",
            Self::Declined => "declined",
            Self::Failed => "failed",
        }
    }
}

impl Store {
    /// What became of the receipt for a message, by its message id.
    pub fn receipt(&self, account: AccountId, message: &str) -> Result<Option<ReceiptState>> {
        let row = self
            .conn
            .query_row(
                "SELECT state, at FROM receipts WHERE account_id = ?1 AND message = ?2",
                params![account.to_string(), message],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        Ok(row.map(|(state, at)| match state.as_str() {
            "sending" => ReceiptState::Sending(at),
            "sent" => ReceiptState::Sent,
            "declined" => ReceiptState::Declined,
            _ => ReceiptState::Failed,
        }))
    }

    pub fn set_receipt(&self, account: AccountId, message: &str, state: ReceiptState, now: i64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO receipts (account_id, message, state, at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(account_id, message) DO UPDATE SET state = excluded.state, at = excluded.at",
            params![account.to_string(), message, state.as_str(), now],
        )?;
        Ok(())
    }

    /// Notes that the receipt for a message is being sent, if `may_send`
    /// agrees to what became of it so far. Returns whether it did: another
    /// Kastell on the same database may have been faster.
    pub fn claim_receipt(
        &self,
        account: AccountId,
        message: &str,
        now: i64,
        may_send: impl FnOnce(Option<ReceiptState>) -> bool,
    ) -> Result<bool> {
        let tx = self.write()?;
        let may_send = may_send(self.receipt(account, message)?);
        if may_send {
            self.set_receipt(account, message, ReceiptState::Sending(now), now)?;
        }
        tx.commit()?;
        Ok(may_send)
    }
}
