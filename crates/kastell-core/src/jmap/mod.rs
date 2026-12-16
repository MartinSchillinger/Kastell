//! A small, typed JMAP client (RFC 8620 core, RFC 8621 mail).
//!
//! Only what Kastell uses is modelled. Further data types (calendars,
//! contacts, Sieve) are added as the app needs them.

mod client;
mod mailbox;
mod session;

pub use client::{Credentials, JmapClient, MethodCall, MethodResponse};
pub use mailbox::{Mailbox, MailboxRole, sort_for_display};
pub use session::{Session, SessionAccount};

/// Capability URIs used by Kastell.
pub mod capability {
    pub const CORE: &str = "urn:ietf:params:jmap:core";
    pub const MAIL: &str = "urn:ietf:params:jmap:mail";
    pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
    pub const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
    pub const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
    pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
    pub const VACATION: &str = "urn:ietf:params:jmap:vacationresponse";
}
