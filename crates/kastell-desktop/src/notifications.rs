//! System notifications for new mail.
//!
//! A message that arrives unread in the inbox is announced with the sender
//! and the subject. Many at once are summed up in one notification. A click
//! opens the conversation (see `MainWindow::open_notification`).
//!
//! The notification for a single message has buttons for the quick actions
//! chosen in the settings. They work on that message alone, without opening
//! the window, except for the replies.

use std::collections::HashSet;

use gpui_kit::{
    App, AsyncApp, Global, SharedString, SystemNotification, SystemNotificationAction, SystemNotificationResponse, Task,
};
use kastell_core::account::{Account, AccountId};
use kastell_core::model::{Email, Mailbox, MailboxRole, keyword};
use kastell_core::service::MessageAction;
use kastell_core::store::Snoozed;
use kastell_core::sync::SyncPart;
use kastell_core::{Error, Result};

use crate::i18n::{t, t_args};
use crate::list_settings::{QuickAction, QuickActions};
use crate::mail_view::ReplyKind;
use crate::state::AppState;
use crate::toast;

/// More new messages than this are announced together.
pub const MAX_SINGLE: usize = 3;

/// As many buttons as every system shows side by side with readable labels.
pub const MAX_BUTTONS: usize = 3;

/// Whether notifications can have buttons here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Buttons {
    Shown,
    /// The desktop's notification service (Linux) shows none.
    NotOnThisDesktop,
    /// Kastell does not offer them on this system yet (macOS).
    NotYet,
}

impl Global for Buttons {}

impl Default for Buttons {
    fn default() -> Self {
        if cfg!(target_os = "macos") { Buttons::NotYet } else { Buttons::Shown }
    }
}

pub fn buttons(cx: &App) -> Buttons {
    cx.try_global::<Buttons>().copied().unwrap_or_default()
}

/// Whether the notification service reads markup in the text of a
/// notification. It is text from strangers and must stay text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadsMarkup(pub bool);

impl Global for ReadsMarkup {}

impl Default for ReadsMarkup {
    /// On Linux most services do. Until the service has answered, a stray
    /// `&amp;` does less harm than a link to somewhere.
    fn default() -> Self {
        Self(cfg!(any(target_os = "linux", target_os = "freebsd")))
    }
}

/// The notifications with buttons that may still be shown, and the buttons
/// Kastell is carrying out right now.
#[derive(Default)]
struct Open {
    tags: HashSet<SharedString>,
    working: tokio::sync::watch::Sender<usize>,
}

impl Global for Open {}

/// Shows a notification, and remembers it if it has buttons. Every
/// notification of Kastell goes through here.
pub(crate) fn show(mut notification: SystemNotification, cx: &mut App) {
    if cx.try_global::<ReadsMarkup>().copied().unwrap_or_default().0 {
        notification.body = without_markup(&notification.body).into();
    }
    let tag = notification.tag.clone();
    let tags = &mut cx.default_global::<Open>().tags;
    // It replaces the one with the same tag.
    if notification.actions.is_empty() {
        tags.remove(&tag)
    } else {
        tags.insert(tag)
    };
    cx.show_system_notification(notification);
}

/// Writes text so that a service that reads markup shows it as it is.
fn without_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Takes back the notifications with buttons, where the system allows it
/// (not on Linux). `None` if there are none.
pub fn withdraw(cx: &mut App) -> Option<Task<()>> {
    let tags = std::mem::take(&mut cx.default_global::<Open>().tags);
    let tasks: Vec<Task<()>> = tags.iter().map(|tag| cx.dismiss_system_notification(tag)).collect();
    (!tasks.is_empty()).then(|| {
        cx.spawn(async move |_| {
            for task in tasks {
                task.await;
            }
        })
    })
}

/// Whether a pressed button is still being carried out.
pub fn is_working(cx: &App) -> bool {
    cx.try_global::<Open>().is_some_and(|open| *open.working.borrow() > 0)
}

/// Waits until every pressed button is carried out.
pub fn finished(cx: &AsyncApp) -> impl Future<Output = ()> + use<> {
    let mut working = cx.update(|cx| cx.default_global::<Open>().working.subscribe());
    async move {
        // An error means that Kastell is ending anyway.
        let _ = working.wait_for(|working| *working == 0).await;
    }
}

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
    let actions = offered(mailboxes, cx);
    for notification in notifications(account, &arrivals, &actions, cx) {
        show(notification, cx);
    }
}

/// Shows system notifications for conversations that were snoozed and are
/// back in the inbox.
pub fn announce_returned(returned: &[Snoozed], cx: &mut App) {
    if returned.is_empty() {
        return;
    }
    tracing::info!(count = returned.len(), "announcing snoozed mail");
    if returned.len() > MAX_SINGLE {
        let count = returned.len().to_string();
        let title = t_args(cx, "notify-returned-many", &[("count", &count)]);
        // A click opens the inbox of the first.
        let (tag, body) = (tag(returned[0].account, ""), t(cx, "notify-returned-many-body"));
        return show(SystemNotification { tag, title, body, actions: Vec::new() }, cx);
    }
    for snoozed in returned {
        let email = snoozed.latest();
        // Without the folders there are no buttons, but still the news.
        let mailboxes = cx.global::<AppState>().core.cached_mailboxes(snoozed.account).unwrap_or_default();
        let actions = offered(&mailboxes, cx);
        let sender = sender(email);
        let notification = SystemNotification {
            tag: tag(snoozed.account, &email.thread_id),
            title: match sender.is_empty() {
                true => t_args(cx, "notify-returned-many", &[("count", "1")]),
                false => t_args(cx, "notify-returned", &[("sender", &sender)]),
            },
            body: subject(email, cx),
            actions: actions.iter().map(|action| button(*action, &email.id, cx)).collect(),
        };
        show(notification, cx);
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
        actions: chosen(cx).into_iter().map(|action| button(action, "", cx)).collect(),
    };
    show(notification, cx);
}

/// The tag of a notification: which account, and which conversation (empty
/// for a summary).
pub fn tag(account: AccountId, thread_id: &str) -> SharedString {
    format!("mail:{account}:{thread_id}").into()
}

/// The account id (as text) and conversation of a tag, if it is one of ours.
pub fn parse_tag(tag: &str) -> Option<(&str, &str)> {
    tag.strip_prefix("mail:")?.split_once(':')
}

/// The quick actions the user wants on notifications, if there can be any.
fn chosen(cx: &App) -> Vec<QuickAction> {
    match buttons(cx) {
        Buttons::Shown => crate::closing::notification_actions(cx).iter().take(MAX_BUTTONS).collect(),
        Buttons::NotOnThisDesktop | Buttons::NotYet => Vec::new(),
    }
}

/// The chosen quick actions that work in an account with these folders.
fn offered(mailboxes: &[Mailbox], cx: &App) -> Vec<QuickAction> {
    chosen(cx)
        .into_iter()
        .filter(|action| match work(*action) {
            Work::Answer(_) => true,
            Work::Change(action) => action.is_available(mailboxes),
        })
        .collect()
}

/// What a button does.
enum Work {
    /// Opens the window with an answer.
    Answer(ReplyKind),
    /// Changes the message in the background.
    Change(MessageAction),
}

fn work(action: QuickAction) -> Work {
    match action {
        QuickAction::Reply => Work::Answer(ReplyKind::Reply),
        QuickAction::ReplyAll => Work::Answer(ReplyKind::ReplyAll),
        QuickAction::Read => Work::Change(MessageAction::Read),
        QuickAction::Flag => Work::Change(MessageAction::Flag),
        QuickAction::Pin => Work::Change(MessageAction::Pin),
        QuickAction::Archive => Work::Change(MessageAction::Archive),
        QuickAction::Junk => Work::Change(MessageAction::Junk),
        QuickAction::Delete => Work::Change(MessageAction::Delete),
    }
}

/// The name of an action in the settings. A new message is unread, so its
/// button only marks it as read.
pub fn label_key(action: QuickAction) -> &'static str {
    match action {
        QuickAction::Read => "selection-read",
        other => other.label_key(),
    }
}

/// The button for an action on one message. Its label is short: three have
/// to fit side by side.
fn button(action: QuickAction, email_id: &str, cx: &App) -> SystemNotificationAction {
    let key = match action {
        QuickAction::Read => "notify-action-read",
        QuickAction::Junk => "notify-action-junk",
        other => other.label_key(),
    };
    SystemNotificationAction { id: format!("{}:{email_id}", action.as_str()).into(), label: t(cx, key) }
}

/// The action and message of a pressed button.
fn parse_button(id: &str) -> Option<(QuickAction, &str)> {
    let (action, email_id) = id.split_once(':')?;
    Some((QuickAction::parse(action)?, email_id))
}

/// The user clicked a notification or one of its buttons.
pub fn respond(response: &SystemNotificationResponse, cx: &mut App) {
    let tag = response.tag.clone();
    // The system takes away a notification that was used.
    cx.default_global::<Open>().tags.remove(&tag);
    let Some((action, email_id)) = response.action_id.as_deref().and_then(parse_button) else {
        crate::with_main_window(cx, move |main, window, cx| main.open_notification(&tag, window, cx));
        return;
    };
    if tag == TEST_TAG {
        crate::with_main_window(cx, move |_, _, cx| {
            let label = t(cx, label_key(action));
            toast::success(t_args(cx, "notify-test-pressed", &[("action", &label)]), cx);
        });
        return;
    }
    let email_id = email_id.to_owned();
    match work(action) {
        Work::Answer(kind) => crate::with_main_window(cx, move |main, window, cx| {
            main.answer_notification(&tag, email_id, kind, window, cx);
        }),
        Work::Change(change) => run(tag, email_id, action, change, cx),
    }
}

/// Changes a message in the background, with or without a window.
fn run(tag: SharedString, email_id: String, action: QuickAction, change: MessageAction, cx: &mut App) {
    let Some((account, thread)) = parse_tag(&tag) else { return };
    let (account, thread) = (account.to_owned(), thread.to_owned());
    tracing::info!(account, action = action.as_str(), "button on a notification pressed");
    cx.default_global::<Open>().working.send_modify(|working| *working += 1);
    let state = cx.global::<AppState>().clone();
    let core = state.core.clone();
    let id = email_id.clone();
    let task = state.run(async move {
        let accounts = core.accounts()?;
        // The account was removed since: its mail is not Kastell's any more.
        let account = accounts.into_iter().find(|a| a.id.to_string() == account).ok_or(Error::NotInInbox)?;
        core.act_on_message(&account, &thread, &id, change).await?;
        Ok(account.id)
    });
    cx.spawn(async move |cx| {
        let result: Result<AccountId> = task.await;
        cx.update(|cx| {
            match result {
                // The list and the unread count follow from the sync.
                Ok(account) => state.sync.request(account, SyncPart::Mail),
                Err(error) => failed(tag, &email_id, action, &error, cx),
            }
            cx.default_global::<Open>().working.send_modify(|working| *working -= 1);
        });
    })
    .detach();
}

/// Says that a button did not work. The notification is gone and the user
/// may not be looking at Kastell, or it may have no window: then a new
/// notification says so.
fn failed(tag: SharedString, email_id: &str, action: QuickAction, error: &Error, cx: &mut App) {
    tracing::warn!(%error, ?error, action = action.as_str(), "button on a notification failed");
    let label = t(cx, label_key(action));
    let title = t_args(cx, "notify-failed", &[("action", &label)]);
    let details = toast::error_text(error, cx);
    let known = parse_tag(&tag).and_then(|(account, _)| {
        let core = &cx.global::<AppState>().core;
        let account = core.accounts().ok()?.into_iter().find(|a| a.id.to_string() == account)?;
        // Only makes the text more helpful; the error is shown either way.
        core.cached_email(account.id, email_id).ok()?
    });
    let body: SharedString = match known {
        Some(email) => format!("{}: {details}", subject(&email, cx)).into(),
        None => details,
    };
    toast::error(format!("{title} {body}"), cx);
    if cx.active_window().is_none() {
        show(SystemNotification { tag, title, body, actions: Vec::new() }, cx);
    }
}

/// Without a window, nothing can be announced, for an account or at all:
/// says so, since otherwise it looks as if no mail came in.
pub fn background_failed(what: impl std::fmt::Display, body: SharedString, cx: &mut App) {
    let title = t(cx, "notify-background-failed");
    show(SystemNotification { tag: format!("background:{what}").into(), title, body, actions: Vec::new() }, cx);
}

/// The name of the sender, else the address.
fn sender(email: &Email) -> String {
    let sender = email.sender();
    sender
        .map(|a| a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.email.clone()))
        .unwrap_or_default()
}

pub(crate) fn subject(email: &Email, cx: &App) -> SharedString {
    let subject = email.subject.clone().filter(|s| !s.trim().is_empty());
    subject.map_or_else(|| t(cx, "list-no-subject"), SharedString::from)
}

/// The notifications for new messages of one account, with buttons for
/// `actions` on those for a single message.
pub fn notifications(
    account: &Account,
    arrivals: &[&Email],
    actions: &[QuickAction],
    cx: &App,
) -> Vec<SystemNotification> {
    if arrivals.len() > MAX_SINGLE {
        let count = arrivals.len().to_string();
        return vec![SystemNotification {
            tag: tag(account.id, ""),
            title: t_args(cx, "notify-many", &[("count", &count)]),
            body: account.email.to_string().into(),
            actions: Vec::new(),
        }];
    }
    arrivals
        .iter()
        .map(|email| {
            let sender = sender(email);
            SystemNotification {
                tag: tag(account.id, &email.thread_id),
                title: if sender.is_empty() { t(cx, "notify-new") } else { sender.into() },
                body: subject(email, cx),
                actions: actions.iter().map(|action| button(*action, &email.id, cx)).collect(),
            }
        })
        .collect()
}

/// The buttons a new user gets.
pub fn default_actions() -> QuickActions {
    QuickActions::new([QuickAction::Read, QuickAction::Archive, QuickAction::Delete])
}

/// Asks the desktop's notification service what it can do. Some that show no
/// buttons would show the labels in other ways, or not show the notification
/// at all; some read markup in the text.
#[cfg(target_os = "linux")]
pub fn ask_service(cx: &mut App) {
    let (sender, answer) = tokio::sync::oneshot::channel();
    // On a thread of its own: the service may take its time to start.
    let asking = std::thread::Builder::new().name("notification-service".into()).spawn(move || {
        let _ = sender.send(notify_rust::get_capabilities());
    });
    if let Err(error) = asking {
        tracing::warn!(%error, "could not ask about notifications");
        return;
    }
    cx.spawn(async move |cx| match answer.await {
        Ok(Ok(capabilities)) => {
            tracing::info!(?capabilities, "notification service");
            let can = |what: &str| capabilities.iter().any(|c| c == what);
            cx.update(|cx| {
                if !can("actions") {
                    cx.set_global(Buttons::NotOnThisDesktop);
                }
                cx.set_global(ReadsMarkup(can("body-markup")));
            });
        }
        // Without a service there are no notifications either; the test in
        // the settings shows that.
        Ok(Err(error)) => tracing::info!(%error, "no notification service"),
        Err(_) => {}
    })
    .detach();
}

/// Windows always shows buttons, and macOS has none yet. Neither reads
/// markup.
#[cfg(not(target_os = "linux"))]
pub fn ask_service(_cx: &mut App) {}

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

    #[test]
    fn buttons_name_action_and_message() {
        assert_eq!(parse_button("read:m1"), Some((QuickAction::Read, "m1")));
        // IMAP ids hold the folder's name.
        assert_eq!(parse_button("delete:a:b:7"), Some((QuickAction::Delete, "a:b:7")));
        assert_eq!(parse_button("explode:m1"), None);
        assert_eq!(parse_button("read"), None);
    }
}
