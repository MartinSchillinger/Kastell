//! Kastell without a window: while the tray icon is there, closing the
//! window leaves this running. It listens for push changes of every account,
//! announces new mail with system notifications and keeps the tray's unread
//! count current. Opening the window again ends it; the window does the same
//! work while it is open.

use gpui_kit::{App, AppContext, Context, Entity, Global, Task};
use kastell_core::account::{Account, AccountId};

use crate::notifications;
use crate::state::AppState;
use crate::tray;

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
        let accounts = state.core.accounts().unwrap_or_default();
        let (push, mut changes) = tokio::sync::mpsc::unbounded_channel::<AccountId>();
        for account in &accounts {
            let core = state.core.clone();
            let account = account.clone();
            let push = push.clone();
            drop(state.run(async move { core.watch(account, push).await }));
        }
        let listener = cx.spawn(async move |this, cx| {
            // The channel's sender lives in the watchers; keep one here too
            // so that the loop ends only with this entity.
            let _push = push;
            while let Some(first) = changes.recv().await {
                let mut ids = vec![first];
                while let Ok(next) = changes.try_recv() {
                    if !ids.contains(&next) {
                        ids.push(next);
                    }
                }
                for id in ids {
                    if this.update(cx, |this, cx| this.on_remote_change(id, cx)).is_err() {
                        return;
                    }
                }
            }
        });
        Self { accounts, _listener: listener }
    }

    /// Something changed on the server: fetch it, announce new mail and
    /// update the unread count.
    fn on_remote_change(&mut self, id: AccountId, cx: &mut Context<Self>) {
        let Some(account) = self.accounts.iter().find(|a| a.id == id).cloned() else { return };
        let state = cx.global::<AppState>().clone();
        let core = state.core.clone();
        let task = state.run(async move {
            let created = core.sync_changes(&account).await.map(|o| o.created);
            let mailboxes = core.sync_mailboxes(&account).await;
            (account, created, mailboxes)
        });
        cx.spawn(async move |_, cx| {
            let (account, created, mailboxes) = task.await;
            cx.update(|cx| {
                let mailboxes = match mailboxes {
                    Ok(mailboxes) => mailboxes,
                    Err(error) => {
                        tracing::warn!(%error, "mailbox sync failed in the background");
                        return;
                    }
                };
                tray::set_mailboxes(account.id, &mailboxes, cx);
                match created {
                    Ok(created) => notifications::announce(&account, &mailboxes, &created, cx),
                    Err(error) => tracing::warn!(%error, "delta sync failed in the background"),
                }
            });
        })
        .detach();
    }
}
