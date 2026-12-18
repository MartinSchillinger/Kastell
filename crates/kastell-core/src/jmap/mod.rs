//! A small, typed JMAP client (RFC 8620 core, RFC 8621 mail, RFC 9610
//! contacts, RFC 8984 calendars, RFC 9661 Sieve).
//!
//! Only what Kastell uses is modelled. Further data types (calendars,
//! contacts, Sieve) are added as the app needs them.

mod calendar;
mod client;
mod contact;
mod email;
mod filters;
mod invitation;
mod mailbox;
mod push;
mod security;
mod session;
mod storage;
mod submission;

pub use calendar::{
    Calendar, CalendarChange, CalendarRights, Event, EventChanges, EventDraft, Occurrence, Repeat, ShareRights,
    default_calendar, parse_local,
};
pub(crate) use client::require_secure;
pub use client::{Credentials, EmailChanges, JmapClient, MethodCall, MethodResponse};
pub use contact::{
    AddressBook, AddressBookRights, Contact, ContactChanges, ContactDraft, ContactEmail, ContactPhone, Label,
    address_book_rights, default_address_book, read_address_book_rights,
};
pub use email::{Address, BodyPart, BodyValue, Email, EmailPage, Thread, format_addresses, keyword};
pub use filters::{
    FileInto, Filters, Rule, RuleField, RuleMailbox, SCRIPT_NAME, Vacation, parse_script, parse_vacation, script,
    script_with,
};
pub use invitation::{Invitation, Method, Reply, invitation_part};
pub use mailbox::{Mailbox, MailboxRole, MailboxShare, sort_for_display, tree as mailbox_tree};
pub use push::{PushTransport, SseEvent, SseParser, StateChange};
pub use security::{AppPassword, NewAppPassword};
pub use session::{Session, SessionAccount};
pub use storage::{NEARLY_FULL, Quota, StorageEncryption};
pub use submission::{Identity, SentMessage, UploadedBlob};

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
    /// Stalwart's own objects, such as account settings.
    pub const STALWART: &str = "urn:stalwart:jmap";
}
