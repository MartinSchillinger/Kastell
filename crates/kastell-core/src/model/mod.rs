//! The data Kastell works with, whatever protocol an account speaks:
//! folders, messages, events, contacts, filter rules and sender
//! identities.
//!
//! The types follow the JMAP data model (RFC 8621 mail, RFC 8984
//! JSCalendar, RFC 9553 JSContact), which was designed as a neutral model
//! of mail; IMAP, CalDAV, CardDAV and ManageSieve map onto it. Ids are
//! opaque strings each backend chooses.

pub(crate) mod calendar;
pub(crate) mod contact;
pub(crate) mod email;
pub(crate) mod file;
pub(crate) mod filters;
pub(crate) mod invitation;
pub(crate) mod mailbox;
pub(crate) mod storage;
pub(crate) mod submission;

pub use calendar::{
    Calendar, CalendarChange, CalendarRights, Event, EventChanges, EventDraft, Occurrence, Repeat, SERIES_RULES,
    ShareRights, default_calendar, parse_local,
};
pub use contact::{
    AddressBook, AddressBookRights, Contact, ContactChanges, ContactDraft, ContactEmail, ContactPhone, Label,
    default_address_book,
};
pub use email::{Address, BodyPart, BodyValue, Email, EmailPage, Thread, format_addresses, keyword};
pub use file::{FileKind, FileNode, OnExists, file_path, sort_files};
pub use filters::{
    FileInto, Filters, Includes, Rule, RuleField, RuleMailbox, SCRIPT_NAME, Vacation, can_be_included, parse_includes,
    parse_script, parse_vacation, script, script_with,
};
pub use invitation::{Invitation, Method, Reply, invitation_part};
pub use mailbox::{
    Mailbox, MailboxPlace, MailboxRole, MailboxShare, MailboxSpot, RenamedMailboxes, check_place,
    children as mailbox_children, is_below, place as place_mailbox, sort_for_display, tree as mailbox_tree,
};
pub use storage::{NEARLY_FULL, Quota};
pub use submission::{Identity, SentMessage, UploadedBlob};
