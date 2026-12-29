//! UI-independent core of the Kastell mail client.
//!
//! The core knows nothing about any user interface. The desktop app and
//! `kastell-mcp` build on top of it, and both may use one database at once.
//!
//! * [`service`] is where to start: [`service::Kastell`] is what the apps
//!   call. It joins the parts below and decides between them.
//! * [`sync`] keeps every account in step with its server and reports what
//!   changed.
//!
//! What is kept on the device:
//!
//! * [`account`] and [`store`] hold the configured accounts, the cache of
//!   what the servers have, and what waits to be sent.
//! * [`secrets`] keeps passwords and tokens in the operating system keychain.
//! * [`private_file`] writes files that only the user may read.
//!
//! Finding a server and signing in:
//!
//! * [`discovery`] finds the servers and sign-in methods for an address, with
//!   [`mail_settings`], [`pacc`] and [`provider`] for services other than JMAP.
//! * [`oauth`] signs in with the browser (authorization code with PKCE and a
//!   loopback redirect); [`google`] and [`microsoft`] know those services.
//! * [`totp`] makes the one-time codes for two-factor authentication.
//!
//! Talking to servers:
//!
//! * [`backend`] is the interface every mail protocol implements: JMAP, IMAP
//!   with SMTP, and Microsoft Graph.
//! * [`jmap`] is a small typed JMAP client (RFC 8620, RFC 8621), also for
//!   calendars, contacts, files and filters; [`dav`] is CalDAV and CardDAV.
//! * [`http`] builds HTTP clients with time limits.
//!
//! Messages:
//!
//! * [`model`] holds the types all protocols share.
//! * [`compose`] and [`richtext`] make messages; [`mailto`] reads links.
//! * [`html`] makes the HTML of messages safe to show.
//! * [`crypto`] signs, encrypts and decrypts with OpenPGP and S/MIME.
//! * [`list_view`] and [`search`] sort, group and find messages.
//! * [`receipt`] reads requests for read receipts and answers them.
//! * [`source`] shows the headers and the raw text of a message.
//! * [`print`] lays out what is printed and hands it to the web browser.
//!
//! * [`mcp`] is what AI assistants may do through `kastell-mcp`.

pub mod account;
pub mod backend;
pub mod compose;
pub mod crypto;
pub mod dav;
pub mod discovery;
pub mod error;
pub mod google;
pub mod html;
pub mod http;
pub mod jmap;
pub mod list_view;
pub mod mail_settings;
pub mod mailto;
pub mod mcp;
pub mod microsoft;
pub mod model;
pub mod oauth;
pub mod pacc;
pub mod print;
pub mod private_file;
pub mod provider;
pub mod receipt;
pub mod richtext;
pub mod search;
pub mod secrets;
pub mod service;
pub mod source;
pub mod store;
pub mod sync;
pub mod totp;

pub use error::{DatabaseProblem, Error, NotAllowed, Result};
