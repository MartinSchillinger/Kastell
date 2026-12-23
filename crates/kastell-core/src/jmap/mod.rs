//! A small, typed JMAP client (RFC 8620 core, RFC 8621 mail, RFC 9610
//! contacts, RFC 8984 calendars, RFC 9661 Sieve).
//!
//! Only what Kastell uses is modelled. Further data types (calendars,
//! contacts, Sieve) are added as the app needs them.

mod calendar;
mod client;
mod contact;
mod files;
mod filters;
mod invitation;
#[cfg(test)]
mod limit_tests;
mod push;
mod security;
mod session;
mod storage;
mod submission;

pub use crate::model::{NEARLY_FULL, Quota};
pub(crate) use client::require_secure;
pub use client::{Credentials, EmailChanges, JmapClient, MethodCall, MethodResponse};
pub use contact::{address_book_rights, read_address_book_rights};
pub use files::FileChanges;
pub use push::{PushTransport, SseEvent, SseParser, StateChange};
pub use security::{AppPassword, NewAppPassword};
pub use session::{Session, SessionAccount};
pub use storage::StorageEncryption;

// The data types moved to `crate::model`; these keep the old paths working.
pub use crate::model::*;

/// Capability URIs used by Kastell.
pub mod capability {
    pub const CORE: &str = "urn:ietf:params:jmap:core";
    pub const MAIL: &str = "urn:ietf:params:jmap:mail";
    /// Sharing mailboxes with other users (RFC 9670).
    pub const MAIL_SHARE: &str = "urn:ietf:params:jmap:mail:share";
    pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
    pub const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
    pub const CALENDARS_PARSE: &str = "urn:ietf:params:jmap:calendars:parse";
    pub const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
    pub const PRINCIPALS: &str = "urn:ietf:params:jmap:principals";
    pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
    pub const WEBSOCKET: &str = "urn:ietf:params:jmap:websocket";
    pub const VACATION: &str = "urn:ietf:params:jmap:vacationresponse";
    pub const QUOTA: &str = "urn:ietf:params:jmap:quota";
    pub const FILENODE: &str = "urn:ietf:params:jmap:filenode";
    pub const BLOB: &str = "urn:ietf:params:jmap:blob";
    /// Stalwart's own objects, such as account settings.
    pub const STALWART: &str = "urn:stalwart:jmap";
}
