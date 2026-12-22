//! Tells the user about messages that could not be sent as planned. Kastell
//! sends mail after the undo time, when the compose pane is long gone, so
//! the news comes as a message in the window or, while Kastell runs without
//! one, as a system notification.

use gpui_kit::{App, SharedString, SystemNotification};
use kastell_core::store::{SendProblem, Undelivered};

use crate::i18n::{t, t_args};
use crate::state::AppState;
use crate::toast;

/// Shows what the user has not heard about yet in the main window.
pub fn show(cx: &mut App) {
    for message in take(cx) {
        let text = text(&message, cx);
        match message.problem {
            SendProblem::Delayed => toast::notice(text, cx),
            SendProblem::Failed | SendProblem::Unclear => toast::error(text, cx),
        }
    }
}

/// Shows it as system notifications, while there is no window.
pub fn notify(cx: &mut App) {
    for message in take(cx) {
        let notification = SystemNotification {
            tag: format!("unsent:{}", message.subject).into(),
            title: t(cx, "unsent-title"),
            body: text(&message, cx),
            actions: Vec::new(),
        };
        crate::notifications::show(notification, cx);
    }
}

fn take(cx: &mut App) -> Vec<Undelivered> {
    let core = cx.global::<AppState>().core.clone();
    core.take_undelivered().unwrap_or_else(|error| {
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
