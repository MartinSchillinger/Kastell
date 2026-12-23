//! Kastell without a window: while the tray icon is there, closing the
//! window leaves this running. It listens to the sync engine, which keeps
//! running either way, announces new mail with system notifications and
//! keeps the tray's unread count current. Opening the window again ends it;
//! the window does the same work while it is open.

use gpui_kit::{App, AppContext, Context, Entity, Global, Task};
use kastell_core::account::Account;
use kastell_core::sync::SyncEvent;

use crate::notifications;
use crate::state::AppState;
use crate::{tray, undelivered};

pub struct Background {
    accounts: Vec<Account>,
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
            notifications::background_failed(&error, cx);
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
        Self { accounts, _listener: listener }
    }

    /// New mail: announce it and update the unread count.
    fn on_sync_event(&mut self, event: SyncEvent, cx: &mut Context<Self>) {
        if let SyncEvent::Undelivered { .. } = event {
            undelivered::notify(cx);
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
