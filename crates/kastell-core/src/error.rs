use thiserror::Error;

/// Errors produced by the Kastell core.
#[derive(Debug, Error)]
pub enum Error {
    #[error("invalid email address: {0}")]
    InvalidEmail(String),

    #[error("no JMAP server found for {0}")]
    ServerNotFound(String),

    #[error("authentication failed")]
    Unauthorized,

    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("unexpected HTTP status {status} from {url}")]
    HttpStatus { status: u16, url: String },

    #[error("invalid URL: {0}")]
    Url(#[from] url::ParseError),

    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("JMAP error {kind}: {description}")]
    Jmap { kind: String, description: String },

    #[error("server does not support {0}")]
    MissingCapability(String),

    #[error("the message was not sent and stays in drafts as {draft_id}: {source}")]
    NotSent { draft_id: String, source: Box<Error> },

    #[error("the account has no {0} mailbox")]
    MissingMailbox(String),

    #[error("OAuth error: {0}")]
    OAuth(String),

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("keychain error: {0}")]
    Secrets(String),

    #[error("encryption error: {0}")]
    Crypto(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("IMAP error: {0}")]
    Imap(String),

    #[error("SMTP error: {0}")]
    Smtp(String),

    #[error("CalDAV/CardDAV error: {0}")]
    Dav(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
