//! UI-independent core of the Kastell mail client.
//!
//! The core knows nothing about any user interface. The desktop app (and later
//! native mobile apps via an FFI layer) build on top of it.
//!
//! * [`discovery`] finds the JMAP server and the supported sign-in methods for
//!   an email address.
//! * [`oauth`] implements the OAuth 2.0 authorization code flow with PKCE and a
//!   loopback redirect (RFC 7636, RFC 8252), plus dynamic client registration.
//! * [`backend`] is the interface every mail protocol implements; JMAP is the
//!   first one.
//! * [`jmap`] is a small typed JMAP client (RFC 8620, RFC 8621).
//! * [`account`] and [`store`] hold the configured accounts and the local cache.
//! * [`crypto`] signs, encrypts and decrypts mail with OpenPGP.
//! * [`sync`] keeps every account in step with its server and reports what
//!   changed.
//! * [`print`] lays out what is printed and hands it to the web browser.
//! * [`secrets`] keeps passwords and tokens in the operating system keychain.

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
pub mod richtext;
pub mod search;
pub mod secrets;
pub mod service;
pub mod source;
pub mod store;
pub mod sync;
pub mod totp;

pub use error::{DatabaseProblem, Error, NotAllowed, Result};
