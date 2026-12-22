//! Rules for AI assistants that use Kastell through MCP.
//!
//! The MCP server (crate `kastell-mcp`) and the desktop app share these
//! settings through the database: how far each account is open to
//! assistants, and the requests to send or delete that wait for the user's
//! confirmation in Kastell.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::account::AccountId;

/// What assistants may do with an account.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    /// The account is invisible to assistants. The user opens it.
    #[default]
    Off,
    /// Read mailboxes and messages, search.
    Read,
    /// Also write drafts. Sending and deleting additionally need the user's
    /// confirmation in Kastell, every time.
    Draft,
}

impl Access {
    pub const ALL: [Access; 3] = [Access::Off, Access::Read, Access::Draft];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Read => "read",
            Self::Draft => "draft",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.as_str() == value)
    }

    pub fn can_read(self) -> bool {
        self != Self::Off
    }

    pub fn can_write(self) -> bool {
        self == Self::Draft
    }
}

/// An action an assistant asked for that the user must confirm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Send a saved draft. `text` is what the recipients will read, `None`
    /// when an older `kastell-mcp` asked and did not say.
    Send {
        draft_id: String,
        to: Vec<String>,
        subject: String,
        #[serde(default)]
        text: Option<String>,
        /// The names of the attached files.
        #[serde(default)]
        attachments: Vec<String>,
    },
    /// Move a conversation to the trash.
    Delete { thread_id: String, mailbox_id: String, subject: String },
    /// Add an event to a calendar. `when` is the start as people read it.
    CreateEvent { calendar: String, title: String, when: String },
    /// Delete an event (for a recurring one, the whole series).
    DeleteEvent { event_id: String, title: String, when: String },
    /// Change an event. `title` and `when` are as they will be afterwards.
    UpdateEvent { event_id: String, title: String, when: String },
    /// Move an event (for a recurring one, the whole series) to the
    /// calendar `calendar` of the account `to` (an address), which may be
    /// another account.
    MoveEvent { event_id: String, title: String, calendar: String, to: String },
    /// Answer a meeting invitation; the server tells the organizer.
    /// `answer` is "accepted", "tentative" or "declined".
    AnswerInvitation { message_id: String, title: String, answer: String },
    /// Delete a folder; its messages go to the trash.
    DeleteMailbox { mailbox_id: String, name: String },
    /// Throw a saved draft away.
    DiscardDraft { draft_id: String, subject: String },
    /// Delete a contact.
    DeleteContact { contact_id: String, name: String },
    /// Turn the vacation reply on (with this subject) or off.
    SetVacation { enabled: bool, subject: String },
    /// Replace the filter rules Kastell keeps on the server with `count` rules.
    SetFilters { count: usize },
    /// Delete files or folders of the file storage.
    DeleteFiles { names: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestStatus {
    Pending,
    Approved,
    Denied,
    /// Nobody decided in time.
    Expired,
}

impl RequestStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Pending, Self::Approved, Self::Denied, Self::Expired].into_iter().find(|s| s.as_str() == value)
    }
}

/// How long a request waits for the user before it expires.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub account: AccountId,
    /// Seconds since the Unix epoch.
    pub created_at: i64,
    pub status: RequestStatus,
    pub action: Action,
}

impl Request {
    pub fn new(account: AccountId, action: Action) -> Self {
        let created_at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            account,
            created_at: i64::try_from(created_at).unwrap_or(i64::MAX),
            status: RequestStatus::Pending,
            action,
        }
    }

    /// True once nobody can still be waiting for the answer, for example
    /// because the MCP server that asked was stopped.
    pub fn is_stale(&self, now: SystemTime) -> bool {
        let now = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let age = i64::try_from(now).unwrap_or(i64::MAX).saturating_sub(self.created_at);
        age > i64::try_from(REQUEST_TIMEOUT.as_secs()).unwrap_or(i64::MAX) + 5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_are_closed_until_the_user_opens_them() {
        assert_eq!(Access::default(), Access::Off);
        assert!(Access::Read.can_read() && !Access::Read.can_write());
        assert!(!Access::Off.can_read());
        assert!(Access::Draft.can_write());
        for access in Access::ALL {
            assert_eq!(Access::parse(access.as_str()), Some(access));
        }
        assert_eq!(Access::parse("write"), None);
    }

    #[test]
    fn requests_round_trip() {
        let request = Request::new(
            AccountId::new(),
            Action::Send {
                draft_id: "d".into(),
                to: vec!["a@b.c".into()],
                subject: "Hi".into(),
                text: Some("Hello".into()),
                attachments: vec!["a.pdf".into()],
            },
        );
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains("\"type\":\"send\""));
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), request);
        assert_eq!(RequestStatus::parse("approved"), Some(RequestStatus::Approved));

        let old: Action = serde_json::from_str(r#"{"type":"send","draft_id":"d","to":[],"subject":"Hi"}"#).unwrap();
        assert!(matches!(old, Action::Send { text: None, attachments, .. } if attachments.is_empty()));

        let action = Action::SetVacation { enabled: true, subject: "Weg".into() };
        let json = serde_json::to_string(&action).unwrap();
        assert!(json.contains("\"type\":\"set_vacation\""), "{json}");
        assert_eq!(serde_json::from_str::<Action>(&json).unwrap(), action);
    }

    #[test]
    fn requests_go_stale_after_the_timeout() {
        let request = Request::new(
            AccountId::new(),
            Action::Delete { thread_id: "t".into(), mailbox_id: "a".into(), subject: "Hi".into() },
        );
        let now = SystemTime::now();
        assert!(!request.is_stale(now));
        assert!(!request.is_stale(now + REQUEST_TIMEOUT));
        assert!(request.is_stale(now + REQUEST_TIMEOUT + Duration::from_secs(10)));
    }
}
