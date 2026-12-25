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

    /// The separate sign-in for calendars and contacts (Google) no longer
    /// works: it was revoked or ran out. The user signs in again.
    #[error("the sign-in for calendars and contacts has expired")]
    DavUnauthorized,

    /// The server wants a one-time code on top of the password (HTTP 402,
    /// Stalwart with two-factor authentication). Mail clients sign in with
    /// an app password instead.
    #[error("the server asks for a one-time code (two-factor authentication); use an app password")]
    SecondFactorRequired,

    /// A one-time code did not match the secret it was checked against.
    #[error("the one-time code is not right")]
    InvalidCode,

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

    /// Kastell itself refuses it, whatever the protocol of the account.
    #[error("not allowed: {0}")]
    NotAllowed(NotAllowed),

    #[error("server does not support {0}")]
    MissingCapability(String),

    #[error("the message was not sent and stays in drafts as {draft_id}: {source}")]
    NotSent { draft_id: String, source: Box<Error> },

    /// Undoing came too late.
    #[error("the message has already been sent")]
    AlreadySent,

    /// An event moved to another account was created there as `copy_id`,
    /// but the original could not be deleted: it is now in both places.
    #[error("the event was copied but is still in its old calendar: {source}")]
    NotMoved { copy_id: String, source: Box<Error> },

    /// Something was changed or deleted on another device since Kastell
    /// read it. Nothing was written. Of events and contacts, the cache has
    /// the current version now.
    #[error("it was changed on another device meanwhile; nothing was overwritten")]
    ChangedElsewhere,

    /// Kastell's script on the server holds rules or a vacation reply this
    /// version cannot read, perhaps those of a newer one. Nothing was
    /// changed.
    #[error("Kastell's rules on the server cannot be read, perhaps a newer version wrote them; nothing was changed")]
    UnreadableRules,

    /// An IMAP folder was deleted and created again (or moved to another
    /// server) since Kastell read it, so the ids of its messages may now
    /// belong to others. Nothing was changed. Holds the folder's id.
    #[error("the folder {0} was created again on the server meanwhile; nothing was changed, list it again")]
    FolderRecreated(String),

    /// A change to many objects stopped halfway or was refused for some:
    /// `done` of `total` are changed. `source` is the first error.
    #[error("only {done} of {total} were changed: {source}")]
    PartlyDone { done: usize, total: usize, source: Box<Error> },

    #[error("the account has no {0} mailbox")]
    MissingMailbox(String),

    /// A message the user acted on from a notification was deleted or
    /// moved in the meantime. Nothing was changed.
    #[error("the message is no longer in the inbox")]
    NotInInbox,

    #[error("OAuth error: {0}")]
    OAuth(String),

    /// A newer Kastell has changed the database since. This one leaves it
    /// alone, because it could damage what it does not know.
    #[error(
        "the database is from a newer version of Kastell (format {found}, this one knows {known}); \
         please update Kastell"
    )]
    DatabaseTooNew { found: usize, known: usize },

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

    /// A folder of the file storage already holds a file or folder of
    /// this name.
    #[error("there is already a file named {name} here")]
    FileExists { name: String, existing_id: String },

    /// Microsoft Graph refused a request.
    #[error("Microsoft Graph error {code}: {message}")]
    Graph { code: String, message: String },

    /// The organisation of a Microsoft account lets only its admins allow
    /// apps. `url` is the page where an admin does that for Kastell.
    #[error("an administrator of the organisation must allow Kastell first: {url}")]
    AdminConsentRequired { url: String },

    /// Passwords and tokens only go over encrypted connections.
    #[error("refusing to send credentials over an unencrypted connection to {0}")]
    Insecure(String),

    /// A bug in Kastell ended the work halfway. The log and a crash report
    /// say where.
    #[error("Kastell ran into an internal error")]
    Crashed,
}

/// Why Kastell does not do something, without asking the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NotAllowed {
    #[error("Kastell signs in with this app password")]
    OwnAppPassword,
    #[error("the inbox, trash and other system folders stay as they are")]
    SystemFolder,
    #[error("the folder has subfolders; delete them first")]
    HasSubfolders,
    #[error("a folder cannot be moved into itself")]
    FolderIntoItself,
    #[error("folders are not moved into trash or spam, where servers delete what is old; delete the folder instead")]
    FolderIntoTrash,
    #[error("there is already a folder with this name")]
    FolderNameTaken,
    #[error("the server does not let the user move this folder there")]
    MoveFolderHere,
    #[error("the account's own address stays")]
    OwnAddress,
    #[error("the folder belongs to another user")]
    ForeignFolder,
    #[error("there is no calendar that may be written")]
    NoWritableCalendar,
    #[error("there is no address book that may be written")]
    NoWritableAddressBook,
    #[error("the invitation is not addressed to this account")]
    NotInvited,
}

/// Troubles with the database the user can do something about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseProblem {
    /// Another program holds it.
    Busy,
    DiskFull,
    /// The file is no database any more.
    Damaged,
}

impl Error {
    /// What is wrong with the database, if this error is about one of the
    /// known troubles.
    pub fn database_problem(&self) -> Option<DatabaseProblem> {
        use rusqlite::ErrorCode;
        let Self::Database(error) = self else { return None };
        match error.sqlite_error_code()? {
            ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => Some(DatabaseProblem::Busy),
            ErrorCode::DiskFull => Some(DatabaseProblem::DiskFull),
            ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase => Some(DatabaseProblem::Damaged),
            _ => None,
        }
    }

    /// The error for an unexpected HTTP status of a request to `url`.
    pub fn from_status(status: u16, url: impl Into<String>) -> Self {
        let url = url.into();
        tracing::warn!(status, %url, "unexpected HTTP status");
        match status {
            402 => Self::SecondFactorRequired,
            _ => Self::HttpStatus { status, url },
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
