//! Short messages in the corner of the window: errors and confirmations.
//!
//! Every view reports through here, so they all look the same and every
//! error also ends up in the log file. A message goes to the active Kastell
//! window, or to the main window when no Kastell window is active. Errors
//! stay until they are closed; confirmations go away on their own. While
//! Kastell runs only in the tray, errors wait for the window.

use gpui_kit::component::WindowExt;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AsyncApp, SharedString};

use kastell_core::account::Account;

use crate::i18n::{t, t_args};

/// Groups equal messages, so the same error is shown once.
struct ToastKey;

/// Shows an error and logs it.
pub fn error(text: impl Into<SharedString>, cx: &mut App) {
    let text = text.into();
    tracing::warn!(message = %text, "error shown to the user");
    push_lasting(text, cx, Notification::error);
}

/// Shows a core error in the user's language and logs it with details.
pub fn core_error(context: &str, error: &kastell_core::Error, cx: &mut App) {
    tracing::warn!(%error, ?error, context, "operation failed");
    let text = error_text(error, cx);
    push_lasting(text, cx, Notification::error);
}

/// Like [`core_error`], and says which account it happened in where the user
/// may not know.
pub fn account_error(context: &str, account: Option<&Account>, error: &kastell_core::Error, cx: &mut App) {
    let Some(account) = account else { return core_error(context, error, cx) };
    tracing::warn!(%error, ?error, context, "operation failed");
    let details = error_text(error, cx);
    let text = t_args(cx, "error-account", &[("account", &account.display_name), ("details", &details)]);
    push_lasting(text, cx, Notification::error);
}

/// Confirms that something worked.
pub fn success(text: impl Into<SharedString>, cx: &mut App) {
    let text = text.into();
    tracing::info!(message = %text, "success shown to the user");
    push(Notification::success(text), cx);
}

/// News that is no error but should not be missed: it stays until closed.
pub fn notice(text: impl Into<SharedString>, cx: &mut App) {
    let text = text.into();
    push_lasting(text, cx, Notification::warning);
}

/// A hint that needs no action.
pub fn info(text: impl Into<SharedString>, cx: &mut App) {
    push(Notification::info(text.into()), cx);
}

/// Shows a message that must not be missed: without a window, it waits for
/// the next one.
fn push_lasting(text: SharedString, cx: &mut App, make: fn(SharedString) -> Notification) {
    let note = make(text.clone()).id1::<ToastKey>(text.clone()).autohide(false);
    push_or(note, cx, move |cx| crate::when_window_opens(cx, move |cx| push_lasting(text, cx, make)));
}

/// Shows a message that is of no use later. Without a window it is dropped.
fn push(note: Notification, cx: &mut App) {
    push_or(note, cx, |_| tracing::debug!("no window for a toast"));
}

/// Waits until the current update is over, since the window may be busy
/// with it, and shows the message there, or does `without` if there is none.
fn push_or(note: Notification, cx: &mut App, without: impl FnOnce(&mut App) + 'static) {
    cx.defer(move |cx| {
        let main = cx.try_global::<crate::MainWindowHandle>().and_then(|h| h.0.as_ref().map(|(handle, _)| *handle));
        let handle = cx.active_window().or(main).or_else(|| cx.windows().first().copied());
        let shown =
            handle.is_some_and(|handle| handle.update(cx, |_, window, cx| window.push_notification(note, cx)).is_ok());
        if !shown {
            without(cx);
        }
    });
}

/// A core error in words the user can act on.
pub fn error_text(error: &kastell_core::Error, cx: &App) -> SharedString {
    use kastell_core::{DatabaseProblem, Error};
    match error {
        Error::Unauthorized => t(cx, "error-unauthorized"),
        Error::DavUnauthorized => t(cx, "error-dav-unauthorized"),
        Error::SecondFactorRequired => t(cx, "error-second-factor"),
        Error::Insecure(host) => t_args(cx, "error-insecure", &[("host", host)]),
        Error::Http(http) if http.is_connect() || http.is_timeout() => t(cx, "error-offline"),
        Error::Io(io) if unreachable_server(io) => t(cx, "error-offline"),
        Error::Io(io) if io.kind() == std::io::ErrorKind::StorageFull => t(cx, "error-disk-full"),
        Error::HttpStatus { status: 403, .. } => t(cx, "error-forbidden"),
        Error::HttpStatus { status: 429, .. } => t(cx, "error-too-many-requests"),
        Error::HttpStatus { status: status @ 500..=599, .. } => {
            t_args(cx, "error-server-trouble", &[("number", &status.to_string())])
        }
        Error::Jmap { kind, description } if kind == "forbidden" => with_details(t(cx, "error-forbidden"), description),
        Error::Jmap { kind, .. } if kind == "mailboxHasChild" => t(cx, "not-allowed-subfolders"),
        Error::NotAllowed(reason) => t(cx, not_allowed_key(*reason)),
        Error::Database(_) => match error.database_problem() {
            Some(DatabaseProblem::Busy) => t(cx, "error-database-busy"),
            Some(DatabaseProblem::DiskFull) => t(cx, "error-disk-full"),
            Some(DatabaseProblem::Damaged) => t(cx, "error-database-damaged"),
            None => t_args(cx, "error-generic", &[("details", &error.to_string())]),
        },
        Error::DatabaseTooNew { .. } => t(cx, "error-database-too-new"),
        Error::UnreadableRules => t(cx, "error-unreadable-rules"),
        Error::ChangedElsewhere => t(cx, "error-changed-elsewhere"),
        Error::NotSent { source, .. } => t_args(cx, "error-send", &[("details", &error_text(source, cx))]),
        Error::NotMoved { source, .. } => {
            t_args(cx, "calendar-error-move-delete", &[("details", &error_text(source, cx))])
        }
        Error::PartlyDone { done, total, source } => t_args(
            cx,
            "error-partly-done",
            &[("done", &done.to_string()), ("total", &total.to_string()), ("details", &error_text(source, cx))],
        ),
        Error::NotInInbox => t(cx, "error-not-in-inbox"),
        Error::Crashed => t(cx, "error-crashed"),
        Error::FolderRecreated(_) => t(cx, "error-folder-recreated"),
        other => t_args(cx, "error-generic", &[("details", &other.to_string())]),
    }
}

/// Adds what the server said, if it said anything.
fn with_details(text: SharedString, details: &str) -> SharedString {
    match details.trim() {
        "" => text,
        details => format!("{text} {details}").into(),
    }
}

fn not_allowed_key(reason: kastell_core::NotAllowed) -> &'static str {
    use kastell_core::NotAllowed::*;
    match reason {
        OwnAppPassword => "not-allowed-own-app-password",
        SystemFolder => "not-allowed-system-folder",
        HasSubfolders => "not-allowed-subfolders",
        FolderIntoItself => "not-allowed-folder-into-itself",
        FolderIntoTrash => "not-allowed-folder-into-trash",
        FolderNameTaken => "not-allowed-folder-name-taken",
        MoveFolderHere => "not-allowed-move-folder-here",
        OwnAddress => "not-allowed-own-address",
        ForeignFolder => "not-allowed-foreign-folder",
        NoWritableCalendar => "not-allowed-no-calendar",
        NoWritableAddressBook => "not-allowed-no-address-book",
        NotInvited => "not-allowed-not-invited",
    }
}

/// Whether a mail server did not answer at all, the way IMAP and SMTP
/// connections say so.
fn unreachable_server(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(
        error.kind(),
        TimedOut | ConnectionRefused | ConnectionReset | ConnectionAborted | HostUnreachable | NetworkUnreachable
    )
}

/// Shows that `key` failed, with the error in the user's words, and logs it.
/// `key` is a translation with a `details` argument.
pub fn failed(key: &str, error: &kastell_core::Error, cx: &mut App) {
    tracing::warn!(%error, ?error, key, "operation failed");
    let details = error_text(error, cx);
    let text = t_args(cx, key, &[("details", &details)]);
    push_lasting(text, cx, Notification::error);
}

/// What the user chose in a dialog of the system; `None` if they closed it.
/// If the dialog could not open, they hear why.
pub async fn chosen<T>(
    dialog: impl Future<Output = Result<gpui_kit::Result<Option<T>>, impl std::fmt::Display>>,
    cx: &mut AsyncApp,
) -> Option<T> {
    let error = match dialog.await {
        Ok(Ok(chosen)) => return chosen,
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    };
    cx.update(|cx| self::error(t_args(cx, "file-dialog-failed", &[("details", &error)]), cx));
    None
}

/// Something from the local database. If it cannot be read, the user hears
/// about it, since what is missing then looks as if it did not exist.
pub fn stored<T>(result: kastell_core::Result<T>, cx: &mut App) -> Option<T> {
    result.map_err(|error| failed("error-stored", &error, cx)).ok()
}

/// The text for a banner where something could not be loaded; logs the error.
pub fn load_failed(error: &kastell_core::Error, cx: &App) -> SharedString {
    tracing::warn!(%error, ?error, "loading failed");
    t_args(cx, "error-load", &[("details", &error_text(error, cx))])
}
