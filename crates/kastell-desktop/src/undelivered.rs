//! Tells the user about messages that could not be sent as planned. Kastell
//! sends mail after the undo time, when the compose pane is long gone, so
//! the news comes as a message in the window or, while Kastell runs without
//! one, as a system notification.

use gpui_kit::{App, SharedString, SystemNotification};
use kastell_core::Error;
use kastell_core::account::AccountId;
use kastell_core::store::{SendProblem, Undelivered};

use crate::i18n::{t, t_args};
use crate::state::AppState;
use crate::toast;

/// Shows what the user has not heard about yet in the main window.
pub fn show(cx: &mut App) {
    for message in take(cx) {
        show_one(&message, cx);
    }
}

fn show_one(message: &Undelivered, cx: &mut App) {
    let text = text(message, cx);
    match message.problem {
        SendProblem::Delayed => toast::notice(text, cx),
        SendProblem::Failed | SendProblem::Unclear => toast::error(text, cx),
    }
}

/// Shows it as system notifications, while there is no window.
pub fn notify(cx: &mut App) {
    for message in take(cx) {
        notify_one(&message, cx);
    }
}

fn notify_one(message: &Undelivered, cx: &mut App) {
    let notification = SystemNotification {
        tag: format!("unsent:{}", message.subject).into(),
        title: t(cx, "unsent-title"),
        body: text(message, cx),
        actions: Vec::new(),
    };
    crate::notifications::show(notification, cx);
}

/// Sending failed after the window with the compose pane was closed. The
/// core keeps a note of that, except when the pane was still there as it
/// failed and went before it could show the error.
pub fn failed_without_pane(account: AccountId, subject: &str, error: &Error, cx: &mut App) {
    let mut messages = take(cx);
    if !messages.iter().any(|message| message.account == account && message.subject == subject) {
        let details = toast::error_text(error, cx).to_string();
        messages.push(Undelivered { account, subject: subject.to_owned(), problem: SendProblem::Failed, details });
    }
    let has_window = !cx.windows().is_empty();
    for message in &messages {
        if has_window { show_one(message, cx) } else { notify_one(message, cx) }
    }
}

fn take(cx: &mut App) -> Vec<Undelivered> {
    let core = cx.global::<AppState>().core.clone();
    core.outbox().take_undelivered().unwrap_or_else(|error| {
        toast::core_error("reading which messages were not sent", &error, cx);
        Vec::new()
    })
}

fn text(message: &Undelivered, cx: &App) -> SharedString {
    let subject = match message.subject.trim() {
        "" => t(cx, "list-no-subject").to_string(),
        subject => subject.to_owned(),
    };
    match message.problem {
        SendProblem::Delayed => t_args(cx, "unsent-delayed", &[("subject", &subject)]),
        SendProblem::Failed => t_args(cx, "unsent-failed", &[("subject", &subject), ("details", &message.details)]),
        SendProblem::Unclear => t_args(cx, "unsent-unclear", &[("subject", &subject)]),
    }
}
