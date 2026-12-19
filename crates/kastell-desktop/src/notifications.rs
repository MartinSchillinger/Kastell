//! System notifications for new mail.
//!
//! A message that arrives unread in the inbox is announced with the sender
//! and the subject. Many at once are summed up in one notification. A click
//! opens the conversation (see `MainWindow::open_notification`).

use gpui_kit::{App, SharedString, SystemNotification};
use kastell_core::account::Account;
use kastell_core::model::{Email, Mailbox, MailboxRole, keyword};

use crate::i18n::{t, t_args};

/// More new messages than this are announced together.
pub const MAX_SINGLE: usize = 3;

/// Shows system notifications for new unread mail in the account's inbox.
pub fn announce(account: &Account, mailboxes: &[Mailbox], created: &[Email], cx: &mut App) {
    let Some(inbox) = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)) else { return };
    let arrivals = arrivals(created, &inbox.id);
    if arrivals.is_empty() {
        return;
    }
    // Without these lines a log could not tell a notification the system
    // swallowed from one Kastell never showed.
    tracing::info!(account = %account.id, count = arrivals.len(), "announcing new mail");
    for notification in notifications(account, &arrivals, cx) {
        cx.show_system_notification(notification);
    }
}

/// The new messages worth a notification: unread, in the inbox, no drafts.
pub fn arrivals<'a>(created: &'a [Email], inbox: &str) -> Vec<&'a Email> {
    created
        .iter()
        .filter(|e| e.is_in(inbox))
        .filter(|e| !e.keywords.get(keyword::SEEN).copied().unwrap_or(false))
        .filter(|e| !e.keywords.get(keyword::DRAFT).copied().unwrap_or(false))
        .collect()
}

/// The tag of the test notification from the settings.
pub const TEST_TAG: &str = "test";

/// A notification to try out whether the system shows Kastell's
/// notifications at all.
pub fn show_test(cx: &mut App) {
    tracing::info!("showing a test notification");
    let notification = SystemNotification {
        tag: TEST_TAG.into(),
        title: t(cx, "notify-test-title"),
        body: t(cx, "notify-test-body"),
        actions: Vec::new(),
    };
    cx.show_system_notification(notification);
}

/// The tag of a notification: which account, and which conversation (empty
/// for a summary).
pub fn tag(account: &Account, thread_id: &str) -> SharedString {
    format!("mail:{}:{thread_id}", account.id).into()
}

/// The account id (as text) and conversation of a tag, if it is one of ours.
pub fn parse_tag(tag: &str) -> Option<(&str, &str)> {
    tag.strip_prefix("mail:")?.split_once(':')
}

/// The notifications for new messages of one account.
pub fn notifications(account: &Account, arrivals: &[&Email], cx: &App) -> Vec<SystemNotification> {
    if arrivals.len() > MAX_SINGLE {
        let count = arrivals.len().to_string();
        return vec![SystemNotification {
            tag: tag(account, ""),
            title: t_args(cx, "notify-many", &[("count", &count)]),
            body: account.email.to_string().into(),
            actions: Vec::new(),
        }];
    }
    arrivals
        .iter()
        .map(|email| {
            let sender = email
                .sender()
                .map(|a| a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.email.clone()))
                .unwrap_or_default();
            let subject = email.subject.clone().filter(|s| !s.trim().is_empty());
            SystemNotification {
                tag: tag(account, &email.thread_id),
                title: if sender.is_empty() { t(cx, "notify-new") } else { sender.into() },
                body: subject.map_or_else(|| t(cx, "list-no-subject"), SharedString::from),
                actions: Vec::new(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(id: &str, mailbox: &str, keywords: &[&str]) -> Email {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "blobId": "b",
            "threadId": format!("t{id}"),
            "mailboxIds": {mailbox: true},
            "keywords": keywords.iter().map(|k| (k.to_string(), serde_json::json!(true))).collect::<serde_json::Map<_, _>>(),
            "size": 1,
            "receivedAt": "2026-12-17T10:00:00Z",
        }))
        .unwrap()
    }

    #[test]
    fn only_unread_inbox_mail_is_announced() {
        let created = vec![
            email("1", "inbox", &[]),
            email("2", "inbox", &["$seen"]),
            email("3", "archive", &[]),
            email("4", "inbox", &["$draft"]),
            email("5", "inbox", &["$flagged"]),
        ];
        let ids: Vec<&str> = arrivals(&created, "inbox").iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["1", "5"]);
    }

    #[test]
    fn tags_name_account_and_conversation() {
        assert_eq!(parse_tag("mail:abc-1:t42"), Some(("abc-1", "t42")));
        assert_eq!(parse_tag("mail:abc-1:"), Some(("abc-1", "")));
        assert_eq!(parse_tag("update:1"), None);
    }
}
