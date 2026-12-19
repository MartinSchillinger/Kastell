//! Sender identities, uploaded attachments and sent messages.

use serde::{Deserialize, Serialize};

use super::Address;

/// A sender identity (RFC 8621, section 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub reply_to: Option<Vec<Address>>,
    #[serde(default)]
    pub bcc: Option<Vec<Address>>,
    #[serde(default)]
    pub text_signature: Option<String>,
    #[serde(default)]
    pub html_signature: Option<String>,
    #[serde(default)]
    pub may_delete: bool,
}

impl Identity {
    /// The `From` address for messages sent with this identity.
    pub fn address(&self) -> Address {
        let name = Some(self.name.trim()).filter(|n| !n.is_empty()).map(str::to_owned);
        Address { name, email: self.email.clone() }
    }
}

/// A blob stored on the server by an upload (RFC 8620, section 6.1).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedBlob {
    pub blob_id: String,
    #[serde(rename = "type")]
    pub media_type: String,
    pub size: u64,
}

/// A message handed to the server for sending, still in its undo window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentMessage {
    pub email_id: String,
    pub submission_id: String,
    /// When the server will actually send it (RFC 3339), if it said.
    pub send_at: Option<String>,
}
