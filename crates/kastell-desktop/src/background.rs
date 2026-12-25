//! Kastell without a window: while the tray icon is there, closing the
//! window leaves this running. It listens to the sync engine, which keeps
//! running either way, announces new mail with system notifications and
//! keeps the tray's unread count current. Opening the window again ends it;
//! the window does the same work while it is open.

use std::collections::HashSet;

use gpui_kit::{App, AppContext, Context, Entity, Global, Task};
use kastell_core::account::{Account, AccountId};
use kastell_core::sync::SyncEvent;

use crate::main_window::{account_problem, sign_in_problem};
use crate::notifications;
use crate::state::AppState;
use crate::{toast, tray, undelivered};

pub struct Background {
    accounts: Vec<Account>,
    /// Accounts that cannot sign in, which the user has heard about.
    signed_out: HashSet<AccountId>,
    _listener: Task<()>,
}

struct Running(Option<Entity<Background>>);

impl Global for Running {}

/// Whether Kastell runs without its window now.
pub fn is_running(cx: &App) -> bool {
    cx.try_global::<Running>().is_some_and(|r| r.0.is_some())
}

/// Keeps Kastell's mail work going after its window closed.
pub fn start(cx: &mut App) {
    if is_running(cx) {
        return;
    }
    let entity = cx.new(Background::new);
    cx.set_global(Running(Some(entity)));
}

/// The window is back and takes over.
pub fn stop(cx: &mut App) {
    if is_running(cx) {
        // Dropping the entity ends its tasks and, with them, its push connections.
        cx.set_global(Running(None));
    }
}

impl Background {
    fn new(cx: &mut Context<Self>) -> Self {
        let state = cx.global::<AppState>().clone();
        let accounts = state.core.accounts().unwrap_or_else(|error| {
            // There is no window to show it in: a notification says that no
            // new mail will be announced.
            tracing::error!(%error, "could not read the accounts");
            let details = toast::error_text(&error, cx);
            notifications::background_failed("accounts", details, cx);
            Vec::new()
        });
        // The sync engine keeps running without the window; make sure it
        // knows every account, and listen to what it finds.
        for account in &accounts {
            state.sync.start(account);
        }
        // Subscribed first, so that nothing that happens meanwhile is missed.
        let mut events = state.sync.subscribe();
        undelivered::notify(cx);
        announce_returned(cx);
        let listener = cx.spawn(async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(event) => event,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                };
                if this.update(cx, |this, cx| this.on_sync_event(event, cx)).is_err() {
                    return;
                }
            }
        });
        Self { accounts, signed_out: HashSet::new(), _listener: listener }
    }

    /// New mail: announce it and update the unread count. An account that
    /// cannot sign in gets no new mail, which the user would not notice.
    fn on_sync_event(&mut self, event: SyncEvent, cx: &mut Context<Self>) {
        if let SyncEvent::Undelivered { .. } = event {
            undelivered::notify(cx);
            return;
        }
        if let SyncEvent::Returned { account } = event {
            // The error is announced: nothing else says that mail is back.
            match cx.global::<AppState>().core.cached_mailboxes(account) {
                Ok(mailboxes) => tray::set_mailboxes(account, &mailboxes, cx),
                Err(error) => returned_failed(&error, cx),
            }
            announce_returned(cx);
            return;
        }
        if let SyncEvent::Finished { account: id, errors, .. } = &event {
            match (sign_in_problem(errors), self.accounts.iter().find(|a| a.id == *id)) {
                (Some(error), Some(account)) => {
                    if self.signed_out.insert(*id) {
                        notifications::background_failed(*id, account_problem(account, error, cx), cx);
                    }
                }
                _ if errors.is_empty() => {
                    self.signed_out.remove(id);
                }
                _ => {}
            }
            return;
        }
        let SyncEvent::Mail { account: id, mailboxes, created, announce, .. } = event else { return };
        let Some(account) = self.accounts.iter().find(|a| a.id == id) else { return };
        tray::set_mailboxes(id, &mailboxes, cx);
        if announce {
            notifications::announce(account, &mailboxes, &created, cx);
        }
    }
}

/// Tells the user which snoozed messages are back in the inbox.
fn announce_returned(cx: &mut App) {
    match cx.global::<AppState>().core.take_returned() {
        Ok(returned) => notifications::announce_returned(&returned, cx),
        Err(error) => returned_failed(&error, cx),
    }
}

fn returned_failed(error: &kastell_core::Error, cx: &mut App) {
    tracing::error!(%error, "could not read what is snoozed");
    let details = toast::error_text(error, cx);
    notifications::background_failed("snoozed", details, cx);
}
